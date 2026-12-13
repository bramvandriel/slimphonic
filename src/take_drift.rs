//! Drift correction for takes on the no-JACK fallback
//! (`plans/20260927.JackAndRecordingRobustness.md` S7).
//!
//! A take's start maps onto its device's frames through one delta per
//! device (`take_timing`). Over a long take on a device whose clock runs
//! apart from the output's (`clock_drift`), one delta no longer covers
//! it: the take holds more or fewer frames than the song time it spans,
//! so its end lands late or early and two devices' takes slide apart.
//!
//! The fix keeps the delta for the start and moves the stop by the drift
//! measured meanwhile, so placement and length are exact, then resamples
//! the finished file to the output's clock once the take is complete, on
//! the writer thread ([`correct_take_file`]). Why after Stop rather than
//! while writing: the drift between start and stop is only known at the
//! stop, from the measured lines at both ends (their constant offsets
//! cancel, so it is good to a few frames however the reported latencies
//! wander), and a whole take resampled at its one measured ratio has no
//! seams.
//!
//! [`DeviceTakeMap`] is one device's map from output frames to input
//! frames while any take on it runs, shared by all of them: `input =
//! output + d(output)`, `d` piecewise linear through a knot at the first
//! take's start (the delta) and one per resolved stop. Takes recorded
//! together on one device therefore get the same window and the same
//! positions, sample for sample; a take punched in later reads its
//! overlap at exactly the same input positions too. A device measured as
//! not drifting (PipeWire's shared graph clock) never gets a knot, and
//! its takes are cut exactly as before, bit for bit.

use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use resampling::SincKernel;

use crate::clock_drift::{input_frame_at, relative_drift, DriftFit, RelativeDrift};
use crate::platform::fs::{write_atomic_with, Durability};

/// Drift accumulated over a take below this many frames is left alone:
/// a device locked to the output wanders by a few frames either way on
/// the measured lines (live: ±3 on a MOTU M4 under PipeWire).
pub(crate) const MIN_CORRECTED_FRAMES: f64 = 8.0;
/// Kernel half-width of the resampler, in input frames.
const HALF_TAPS: usize = 32;
/// Input frames past the last position a corrected take needs, for the
/// kernel's right half.
pub(crate) const KERNEL_MARGIN: u64 = HALF_TAPS as u64 + 1;

/// The measured offset between a device and the output at one output
/// frame, from their drift lines, and which timelines it came from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FitMark {
    /// Input frame minus output frame (plus a constant per device).
    offset: f64,
    out_epoch: u64,
    in_epoch: u64,
}

/// What the drift lines say about a device at one output frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct DriftReading {
    mark: FitMark,
    relative: Option<RelativeDrift>,
}

/// The reading at `out_frame`, when both lines exist at one rate.
pub(crate) fn reading(
    output: Option<DriftFit>,
    input: Option<DriftFit>,
    out_frame: u64,
) -> Option<DriftReading> {
    let (output, input) = (output?, input?);
    (output.sample_rate == input.sample_rate).then(|| DriftReading {
        mark: FitMark {
            offset: input_frame_at(&output, &input, out_frame) - out_frame as f64,
            out_epoch: output.epoch,
            in_epoch: input.epoch,
        },
        relative: relative_drift(&output, &input),
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Knot {
    out: u64,
    /// Input frame minus output frame here.
    d: f64,
    mark: Option<FitMark>,
}

/// Where a take's stop lands on its device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TakeStopFrame {
    /// Not drifting: one past the last input frame, as `take_timing`
    /// maps it.
    Plain(u64),
    /// Drifting: the input window must reach this far (the stop moved by
    /// the drift, plus the resampler's margin); the take is then
    /// resampled (`DeviceTakeMap::correction`).
    Corrected(u64),
}

/// See the module doc.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DeviceTakeMap {
    delta: i64,
    knots: Vec<Knot>,
    /// Set once a stop measured enough drift; from then on every stop on
    /// this map is corrected.
    drifting: bool,
}

impl DeviceTakeMap {
    /// The map from a first take starting at output frame `out_frame`,
    /// mapped through `delta` (`take_timing::device_delta`).
    pub(crate) fn new(out_frame: u64, delta: i64, reading: Option<DriftReading>) -> Self {
        Self {
            delta,
            knots: vec![Knot {
                out: out_frame,
                d: delta as f64,
                mark: reading.map(|r| r.mark),
            }],
            drifting: false,
        }
    }

    pub(crate) fn delta(&self) -> i64 {
        self.delta
    }

    /// `d` at `out` from the last knot and a reading there: the change in
    /// the measured offset when both come from the same timelines, else
    /// the measured relative rate over the distance.
    fn predict(&self, out: u64, reading: Option<DriftReading>) -> Option<f64> {
        let last = self.knots.last()?;
        let reading = reading?;
        match last.mark {
            Some(mark)
                if mark.out_epoch == reading.mark.out_epoch
                    && mark.in_epoch == reading.mark.in_epoch =>
            {
                Some(last.d + (reading.mark.offset - mark.offset))
            }
            _ => reading
                .relative
                .map(|r| last.d + r.ppm * 1e-6 * (out as f64 - last.out as f64)),
        }
    }

    /// `d` at `out` along the knots, extending the last segment (or the
    /// one knot) past them.
    fn d_at(&self, out: u64) -> f64 {
        let knots: Vec<(u64, f64)> = self.knots.iter().map(|k| (k.out, k.d)).collect();
        d_at(&knots, out as f64)
    }

    /// The input frame a further take on this device, starting at output
    /// frame `out`, starts from: `out + delta` unless clear drift has
    /// built up since the map began.
    pub(crate) fn start_frame(&self, out: u64, reading: Option<DriftReading>) -> u64 {
        let delta = self.delta as f64;
        let d = match self.predict(out, reading) {
            Some(d) if self.drifting || (d - delta).abs() >= MIN_CORRECTED_FRAMES => d,
            _ => delta,
        };
        (out as i64 + d.round() as i64).max(0) as u64
    }

    /// Resolves a stop at output frame `out` for every take on this
    /// device stopping there; the same answer however often it's asked.
    /// The first stop with clear drift (enough frames since the start,
    /// and a significant measured rate the same way) turns correction on.
    pub(crate) fn stop(&mut self, out: u64, reading: Option<DriftReading>) -> TakeStopFrame {
        let plain = TakeStopFrame::Plain((out as i64 + self.delta).max(0) as u64);
        let last = *self.knots.last().expect("a map has a knot");
        let d = if let Some(knot) = self.knots.iter().find(|k| k.out == out) {
            knot.d
        } else if out < last.out {
            self.d_at(out)
        } else {
            match self.predict(out, reading) {
                Some(d) => d,
                None if self.drifting => self.d_at(out),
                None => return plain,
            }
        };
        if !self.drifting {
            let accumulated = d - self.knots[0].d;
            let rate_agrees = reading
                .and_then(|r| r.relative)
                .is_some_and(|r| r.is_significant() && r.ppm.signum() == accumulated.signum());
            if accumulated.abs() < MIN_CORRECTED_FRAMES || !rate_agrees {
                return plain;
            }
            self.drifting = true;
        }
        if out > last.out {
            self.knots.push(Knot {
                out,
                d,
                mark: reading.map(|r| r.mark),
            });
        }
        let end = (out as f64 + d).ceil().max(0.0) as u64;
        TakeStopFrame::Corrected(end + KERNEL_MARGIN)
    }

    /// The resampling plan for a take that starts at output frame
    /// `out_start` (input frame `in_start`) and stops at `out_stop`,
    /// after `stop` returned `Corrected` for it.
    pub(crate) fn correction(
        &self,
        out_start: u64,
        in_start: u64,
        out_stop: u64,
    ) -> DriftCorrection {
        DriftCorrection {
            knots: self.knots.iter().map(|k| (k.out, k.d)).collect(),
            trim: Vec::new(),
            out_start,
            in_start,
            out_frames: out_stop.saturating_sub(out_start),
        }
    }
}

/// `d` at `out` through `knots` (in output order), extending the first
/// and last segments past them.
fn d_at(knots: &[(u64, f64)], out: f64) -> f64 {
    interpolate(knots.len(), |k| (knots[k].0 as f64, knots[k].1), out)
}

/// The piecewise-linear value at `x` through `n` knots `at(k)`, in order
/// of `x`, extending the first and last segments past them.
fn interpolate(n: usize, at: impl Fn(usize) -> (f64, f64), x: f64) -> f64 {
    match n {
        0 => 0.0,
        1 => at(0).1,
        n => {
            // The segment holding `x`, or the first/last one beyond.
            let seg = (1..n).find(|&k| x <= at(k).0).unwrap_or(n - 1);
            let ((x0, y0), (x1, y1)) = (at(seg - 1), at(seg));
            if x1 == x0 {
                return y1;
            }
            y0 + (y1 - y0) * ((x - x0) / (x1 - x0))
        }
    }
}

impl DeviceTakeMap {
    #[cfg(test)]
    pub(crate) fn is_drifting(&self) -> bool {
        self.drifting
    }
}

/// How one finished take is resampled onto the output's clock: output
/// frame `n` of the take (`out_start + k`) reads input position `n +
/// d(n)`, `d` through `knots`, relative to the take's first input frame
/// `in_start`. Under a phase lock's trim the take is also stretched to
/// the project time it covers (`with_trim`): file frame `k` is project
/// frame `k` of the take, read where the device clock had it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DriftCorrection {
    knots: Vec<(u64, f64)>,
    /// Knots `(project frames, trim gain)` from the take's start: the
    /// project time the take gained over the output's, by its length in
    /// project frames. Empty without a trim.
    trim: Vec<(f64, f64)>,
    out_start: u64,
    in_start: u64,
    /// The corrected file's frames: the take's output frames plus the
    /// trim's gain.
    pub(crate) out_frames: u64,
}

impl DriftCorrection {
    /// The take's trim folded in (`TrimTrack::gain`): the one resampling
    /// pass then also lands it on the project's grid. Unchanged when the
    /// trim gained less than `MIN_CORRECTED_FRAMES`.
    pub(crate) fn with_trim(mut self, track: &TrimTrack) -> Self {
        let out_stop = self.out_start + self.out_frames;
        if let Some(trim) = track.gain(self.out_start, out_stop) {
            let gain = trim.last().map_or(0.0, |k| k.1);
            self.out_frames = (self.out_frames as f64 + gain).round().max(0.0) as u64;
            self.trim = trim;
        }
        self
    }

    /// Whether a trim's gain is folded in.
    pub(crate) fn corrects_trim(&self) -> bool {
        !self.trim.is_empty()
    }

    /// Whether the device's own drift is corrected too, not only the trim.
    pub(crate) fn corrects_device_drift(&self) -> bool {
        self.knots.len() > 1
    }

    /// The take's length in the output's frames, before the trim's gain.
    fn span(&self) -> u64 {
        let gain = self.trim.last().map_or(0.0, |k| k.1);
        (self.out_frames as f64 - gain).round().max(0.0) as u64
    }

    /// The trim's gain at project frame `k` of the take.
    fn gain_at(&self, k: f64) -> f64 {
        if self.trim.is_empty() {
            return 0.0;
        }
        interpolate(self.trim.len(), |i| self.trim[i], k)
    }

    /// The corrected file's frame for output frame `out_frame` as heard: the project frame it
    /// lies at, the output offset plus the trim's gain there (what `position` undoes). `None`
    /// before the take's start. At the take's stop this is `out_frames`.
    pub(crate) fn frame_of(&self, out_frame: u64) -> Option<u64> {
        let offset = out_frame.checked_sub(self.out_start)? as f64;
        if self.trim.is_empty() {
            return Some(offset as u64);
        }
        // Each knot is (project frame, gain): the output offset it lies at is project - gain.
        let project = interpolate(
            self.trim.len(),
            |i| (self.trim[i].0 - self.trim[i].1, self.trim[i].0),
            offset,
        );
        Some(project.round().max(0.0) as u64)
    }

    /// The input position file frame `frame - out_start` reads, split into a whole frame
    /// relative to the take's first input frame and a fraction. Computed
    /// from the absolute position, so two takes on one map read a shared
    /// output frame at bit-identical positions.
    fn position(&self, frame: u64) -> (i64, f64) {
        // The file frame at project frame `k` of the take is output frame `k - gain`: the
        // trim's displacement and the device's add on that one axis.
        let k = frame - self.out_start;
        let n = frame as f64 - self.gain_at(k as f64);
        let absolute = n + d_at(&self.knots, n);
        let whole = absolute.floor();
        (whole as i64 - self.in_start as i64, absolute - whole)
    }

    /// The take's device drift, input frames per output frame minus 1, in
    /// ppm (the trim is not in it).
    pub(crate) fn ppm(&self) -> f64 {
        let span = self.span();
        if span == 0 {
            return 0.0;
        }
        let end = (self.out_start + span) as f64;
        let (d0, d1) = (
            d_at(&self.knots, self.out_start as f64),
            d_at(&self.knots, end),
        );
        (d1 - d0) / span as f64 * 1e6
    }
}

/// The trim the phase lock applied during one take (Ableton Link or
/// Follow MIDI clock): under a trim `e` the song advances `1 + e` times as
/// fast as the output clock, so a take of `N` output frames covers
/// `N * (1 + e)` project frames and is stretched to that after Stop.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct TrimTrack {
    /// `(output frame, trim)`: the trim in force from that frame on.
    steps: Vec<(u64, f64)>,
}

impl TrimTrack {
    /// The trim in force from output frame `out_frame`; a repeat of the
    /// last one is nothing new.
    pub(crate) fn note(&mut self, out_frame: u64, trim: f64) {
        match self.steps.last() {
            Some(&(at, last)) if last == trim || out_frame < at => {}
            _ => self.steps.push((out_frame, trim)),
        }
    }

    /// The knots `(project frames, gain)` of the take from output frame
    /// `out_start` to `out_stop`, from its start: the gain is the trim
    /// integrated over the output frames so far, and a project frame is
    /// an output frame plus the gain. `None` when it never reaches
    /// `MIN_CORRECTED_FRAMES`, so a take recorded with no trim is left
    /// alone bit for bit.
    fn gain(&self, out_start: u64, out_stop: u64) -> Option<Vec<(f64, f64)>> {
        let mut trim = self.steps.first()?.1;
        let (mut at, mut gain) = (out_start, 0.0f64);
        let project = |at: u64, gain: f64| ((at - out_start) as f64 + gain, gain);
        let mut knots = vec![project(at, gain)];
        for &(step, next) in &self.steps {
            let step = step.clamp(out_start, out_stop);
            if step > at {
                gain += trim * (step - at) as f64;
                at = step;
                knots.push(project(at, gain));
            }
            trim = next;
        }
        gain += trim * (out_stop - at) as f64;
        knots.push(project(out_stop, gain));
        let reached = knots.iter().any(|k| k.1.abs() >= MIN_CORRECTED_FRAMES);
        reached.then_some(knots)
    }
}

/// The windowed-sinc kernel's settings: a Kaiser window (beta 9, about
/// -90 dB side lobes) on a sinc at the input's Nyquist. At fraction 0 it
/// is the identity, and the drift ratios here are within a fraction of a
/// per mille of 1, so nothing near Nyquist folds over.
const PHASES: usize = 1024;
const KAISER_BETA: f64 = 9.0;

/// Interleaved input frames read from a WAV file's data on demand, a
/// window at a time.
struct InputWindow<R> {
    reader: R,
    channels: usize,
    /// Frames `first..first + samples.len() / channels`.
    first: i64,
    samples: Vec<f32>,
    eof: bool,
    bytes: Vec<u8>,
}

impl<R: Read> InputWindow<R> {
    /// Makes sure frames up to (not including) `end` are loaded when the
    /// file has them, dropping those before `keep_from`.
    fn load(&mut self, keep_from: i64, end: i64) -> std::io::Result<()> {
        let drop = ((keep_from - self.first).max(0) as usize).min(self.frames());
        if drop > 0 && drop >= self.frames() / 2 {
            self.samples.drain(..drop * self.channels);
            self.first += drop as i64;
        }
        const CHUNK_FRAMES: usize = 1 << 15;
        while !self.eof && self.first + (self.frames() as i64) < end {
            self.bytes.resize(CHUNK_FRAMES * self.channels * 4, 0);
            let mut filled = 0;
            while filled < self.bytes.len() {
                let n = self.reader.read(&mut self.bytes[filled..])?;
                if n == 0 {
                    self.eof = true;
                    break;
                }
                filled += n;
            }
            let whole = filled / (4 * self.channels) * 4 * self.channels;
            self.samples.extend(
                self.bytes[..whole]
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|b| f32::from_le_bytes(*b)),
            );
        }
        Ok(())
    }

    fn frames(&self) -> usize {
        self.samples.len() / self.channels
    }

    /// The interleaved samples of the kernel's frames from `first_tap`,
    /// when all of them are loaded.
    fn taps(&self, first_tap: i64) -> Option<&[f32]> {
        let at = first_tap - self.first;
        let len = 2 * HALF_TAPS;
        (at >= 0 && at as usize + len <= self.frames()).then(|| {
            let from = at as usize * self.channels;
            &self.samples[from..from + len * self.channels]
        })
    }

    /// Frame `index`'s channel `channel`, silence outside the file.
    fn sample(&self, index: i64, channel: usize) -> f32 {
        let at = index - self.first;
        if at < 0 || at as usize >= self.frames() {
            return 0.0;
        }
        self.samples[at as usize * self.channels + channel]
    }
}

/// Resamples the take at `path` (a float WAV this app wrote, `channels`
/// at `sample_rate`) onto the output's clock per `correction`, into a new
/// file that then replaces it. `on_chunk` sees every written chunk
/// (interleaved), for the overview. Returns the frames written.
pub(crate) fn correct_take_file(
    path: &Path,
    channels: u8,
    sample_rate: u32,
    correction: &DriftCorrection,
    mut on_chunk: impl FnMut(&[f32]),
) -> std::io::Result<u64> {
    let mut file = std::fs::File::open(path)?;
    file.seek(SeekFrom::Start(wav_writer::WAV_HEADER_LEN))?;
    write_atomic_with(path, Durability::Synced, |tmp| {
        let mut out = wav_writer::WavFile::create(tmp, channels.max(1) as u16, sample_rate)?;
        let mut bytes = Vec::new();
        resample(BufReader::new(file), channels, correction, |chunk| {
            out.append_samples(chunk, &mut bytes)?;
            on_chunk(chunk);
            Ok(())
        })?;
        out.flush_header()
    })?;
    Ok(correction.out_frames)
}

/// The resampling itself: `reader` holds the take's interleaved
/// little-endian `f32` frames from its first input frame on; `emit` gets
/// the output in chunks.
fn resample(
    reader: impl Read,
    channels: u8,
    correction: &DriftCorrection,
    mut emit: impl FnMut(&[f32]) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let channels = channels.max(1) as usize;
    let mut window = InputWindow {
        reader,
        channels,
        first: 0,
        samples: Vec::new(),
        eof: false,
        bytes: Vec::new(),
    };
    let kernel = kernel();
    let mut weights = [0.0f32; 2 * HALF_TAPS];
    const CHUNK_FRAMES: usize = 4096;
    let mut chunk = Vec::with_capacity(CHUNK_FRAMES * channels);
    for k in 0..correction.out_frames {
        let (whole, frac) = correction.position(correction.out_start + k);
        let first_tap = whole - HALF_TAPS as i64 + 1;
        window.load(first_tap, first_tap + 2 * HALF_TAPS as i64)?;
        if frac == 0.0 {
            for c in 0..channels {
                chunk.push(window.sample(whole, c));
            }
        } else {
            kernel.weights(frac, &mut weights);
            match window.taps(first_tap) {
                // The usual case: every tap inside the file.
                Some(taps) => {
                    for c in 0..channels {
                        let acc: f32 = taps[c..]
                            .iter()
                            .step_by(channels)
                            .zip(&weights)
                            .map(|(s, w)| s * w)
                            .sum();
                        chunk.push(acc);
                    }
                }
                None => {
                    for c in 0..channels {
                        let mut acc = 0.0f32;
                        for (t, w) in weights.iter().enumerate() {
                            acc += window.sample(first_tap + t as i64, c) * w;
                        }
                        chunk.push(acc);
                    }
                }
            }
        }
        if chunk.len() >= CHUNK_FRAMES * channels {
            emit(&chunk)?;
            chunk.clear();
        }
    }
    if !chunk.is_empty() {
        emit(&chunk)?;
    }
    Ok(())
}

/// The kernel table, built once per process.
fn kernel() -> &'static SincKernel {
    static KERNEL: std::sync::OnceLock<SincKernel> = std::sync::OnceLock::new();
    KERNEL.get_or_init(|| SincKernel::new(1.0, HALF_TAPS, KAISER_BETA, PHASES))
}

#[cfg(test)]
mod tests;
