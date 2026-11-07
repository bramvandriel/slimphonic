//! Clock drift between the output and each capture device
//! (`plans/20260927.JackAndRecordingRobustness.md` S7, the no-JACK
//! fallback only: a duplex JACK callback has one clock by construction).
//!
//! Two devices never run at exactly their nominal rate: each has its own
//! crystal, typically tens of ppm off. PipeWire usually slaves every
//! stream to one graph clock (relative drift 0); plain PulseAudio, or two
//! interfaces a server doesn't resample, drift apart, about 30 ms per 10
//! minutes at 50 ppm.
//!
//! Every stream's thread observes, once per block, a wall-clock time for
//! one of its frames. A [`DriftEstimator`] (owned by that thread,
//! allocation- and lock-free once built) turns those observations into a
//! straight line, frames against wall-clock time: robust to scheduling
//! jitter (each quarter second becomes one point, see [`Reduce`]), to the
//! odd late wakeup (outliers dropped from the fit), and to a broken
//! timeline (an xrun, a dropped capture block: a lasting jump starts a
//! new line, keeping the measured rate). It publishes the line as a
//! [`DriftFit`] through a [`DriftCell`] (`audio_backend::FrameTiming`
//! holds one per stream). Two fits give the relative rate
//! ([`relative_drift`]) and how an output frame maps onto the input
//! ([`input_frame_at`]), up to a constant per device.
//!
//! What is observed differs per side, measured on this machine: the
//! output's callback time plus cpal's reported latency is clean (the
//! moment each block is heard, from ALSA's own timestamps; a median per
//! point). A capture's read time minus libpulse's reported latency is
//! not: that latency is a sawtooth several milliseconds deep, and what
//! is left once the read's own lateness is taken out still wanders by a
//! few milliseconds. The read times alone are late by scheduling only,
//! never early, so their lower envelope (the earliest read per point) is
//! a clean line (0.15 ms spread against 1.5 ms), one fixed latency away
//! from the capture. Drift only needs the line's slope and how it moves;
//! where a take starts needs that constant too, which [`CaptureLatency`]
//! averages out of the reported latencies over minutes.

use std::sync::atomic::{fence, AtomicU64, Ordering};

/// Observations are reduced to one point per this much audio.
const BUCKET_SECONDS: f64 = 0.25;
/// Points in the sliding fit window: 2 minutes.
const WINDOW_POINTS: usize = 480;
/// Observations kept per bucket; more are ignored (only with blocks under
/// ~32 frames).
const MAX_BUCKET_OBSERVATIONS: usize = 512;
/// An observation this far off the line is a jump (or a wild outlier).
const JUMP_NS: f64 = 5_000_000.0;
/// Consecutive observations off the line on the same side that make a
/// new timeline; fewer are dropped as outliers. A stalled thread catching
/// up reads a few late blocks in a row, each less late, never this many.
const JUMP_CONFIRMATIONS: u32 = 8;
/// The window must span this long before its slope counts as measured.
const MIN_SLOPE_SPAN_SECONDS: f64 = 5.0;
/// ...and hold this many points.
const MIN_SLOPE_POINTS: usize = 8;
/// A point this many robust standard deviations off the first fit is
/// left out of the second.
const OUTLIER_SIGMAS: f64 = 4.0;
/// Relative drift below this is never corrected: what PipeWire's shared
/// graph clock gives is 0, and a measurement this small is noise.
pub const MIN_CORRECTED_PPM: f64 = 1.0;
/// ...nor drift within this many standard errors of 0.
const SIGNIFICANCE_SIGMAS: f64 = 4.0;

/// How a bucket's observations become one fit point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reduce {
    /// Their median: for timestamps whose error goes both ways (the
    /// output's).
    Median,
    /// Their earliest: for times that can only be late (a capture's read
    /// returning).
    LowerEnvelope,
}

/// One stream's frames on the wall clock (`live_events::now_ns`), as a
/// line: frame `f` was observed (heard, or read) at `wall_ns_at(f)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DriftFit {
    pub sample_rate: u32,
    /// The newest observed frame, and the line's wall time there.
    pub ref_frame: u64,
    pub ref_wall_ns: f64,
    /// Nanoseconds per frame beyond the nominal `1e9 / sample_rate`:
    /// positive for a clock slower than nominal.
    pub slope: f64,
    /// The slope's standard error.
    pub slope_stderr: f64,
    /// Whether the slope is measured: a window long enough, or the rate
    /// measured before the latest timeline jump.
    pub converged: bool,
    /// Bumped at every timeline jump: lines with different epochs don't
    /// connect.
    pub epoch: u64,
}

impl DriftFit {
    fn nominal_ns_per_frame(&self) -> f64 {
        1e9 / self.sample_rate.max(1) as f64
    }

    /// When frame `frame` was heard or captured.
    pub fn wall_ns_at(&self, frame: f64) -> f64 {
        self.ref_wall_ns
            + (frame - self.ref_frame as f64) * (self.nominal_ns_per_frame() + self.slope)
    }

    /// The (fractional) frame heard or captured at `wall_ns`.
    pub fn frame_at(&self, wall_ns: f64) -> f64 {
        self.ref_frame as f64
            + (wall_ns - self.ref_wall_ns) / (self.nominal_ns_per_frame() + self.slope)
    }

    /// The actual rate over the nominal one.
    pub fn rate_ratio(&self) -> f64 {
        let npf = self.nominal_ns_per_frame();
        npf / (npf + self.slope)
    }

    /// The rate's offset from nominal against the wall clock, in ppm.
    #[cfg(test)]
    pub fn ppm(&self) -> f64 {
        (self.rate_ratio() - 1.0) * 1e6
    }

    pub fn ppm_stderr(&self) -> f64 {
        self.slope_stderr / self.nominal_ns_per_frame() * 1e6
    }
}

/// An input's rate relative to the output's.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RelativeDrift {
    /// Input frames per output frame, minus 1, in ppm: positive for an
    /// input running faster than the output.
    pub ppm: f64,
    pub stderr_ppm: f64,
}

impl RelativeDrift {
    /// Input frames per output frame.
    #[cfg(test)]
    pub fn ratio(&self) -> f64 {
        1.0 + self.ppm * 1e-6
    }

    /// Worth correcting: clearly measured and clearly not 0.
    pub fn is_significant(&self) -> bool {
        self.ppm.abs() >= MIN_CORRECTED_PPM
            && self.ppm.abs() >= SIGNIFICANCE_SIGMAS * self.stderr_ppm
    }
}

/// `input`'s rate relative to `output`'s, once both are measured at the
/// same nominal rate.
pub fn relative_drift(output: &DriftFit, input: &DriftFit) -> Option<RelativeDrift> {
    (output.converged && input.converged && output.sample_rate == input.sample_rate).then(|| {
        RelativeDrift {
            ppm: (input.rate_ratio() / output.rate_ratio() - 1.0) * 1e6,
            stderr_ppm: output.ppm_stderr().hypot(input.ppm_stderr()),
        }
    })
}

/// The (fractional) input frame captured while output frame `out_frame`
/// was heard.
pub fn input_frame_at(output: &DriftFit, input: &DriftFit, out_frame: u64) -> f64 {
    input.frame_at(output.wall_ns_at(out_frame as f64))
}

/// Builds a [`DriftFit`] from per-block observations; see the module doc.
/// Owned by the stream's own thread: `observe` allocates, frees and locks
/// nothing.
pub struct DriftEstimator {
    sample_rate: u32,
    reduce: Reduce,
    bucket_frames: u64,
    /// The current timeline's first observation; points are relative to
    /// it, so the fit works on small numbers.
    base: Option<(u64, i64)>,
    /// The current bucket: first frame, and its observations (frame and
    /// `x`, the wall time less the frame's nominal time, both relative to
    /// `base`).
    bucket_start: u64,
    obs_frame: Box<[f64]>,
    obs_x: Box<[f64]>,
    obs_len: usize,
    /// Fit points, a ring of `(frame, x)`.
    points: Box<[(f64, f64)]>,
    head: usize,
    len: usize,
    /// Scratch for medians, allocated once.
    scratch: Box<[f64]>,
    /// The latest line in relative coordinates: x at `line_frame`, slope.
    line: Option<(f64, f64, f64)>,
    /// The last measured slope and its standard error, kept across a
    /// timeline jump.
    measured_slope: Option<(f64, f64)>,
    /// Consecutive observations off the line, and on which side.
    jumps: u32,
    jump_up: bool,
    epoch: u64,
}

impl DriftEstimator {
    pub fn new(sample_rate: u32, reduce: Reduce) -> Self {
        let sample_rate = sample_rate.max(1);
        Self {
            sample_rate,
            reduce,
            bucket_frames: ((sample_rate as f64 * BUCKET_SECONDS) as u64).max(1),
            base: None,
            bucket_start: 0,
            obs_frame: vec![0.0; MAX_BUCKET_OBSERVATIONS].into_boxed_slice(),
            obs_x: vec![0.0; MAX_BUCKET_OBSERVATIONS].into_boxed_slice(),
            obs_len: 0,
            points: vec![(0.0, 0.0); WINDOW_POINTS].into_boxed_slice(),
            head: 0,
            len: 0,
            scratch: vec![0.0; MAX_BUCKET_OBSERVATIONS.max(WINDOW_POINTS)].into_boxed_slice(),
            line: None,
            measured_slope: None,
            jumps: 0,
            jump_up: false,
            epoch: 0,
        }
    }

    fn ns_per_frame(&self) -> f64 {
        1e9 / self.sample_rate as f64
    }

    /// One block: frame `frame` was heard or captured at `wall_ns`.
    /// Returns a new fit when a bucket completed.
    pub fn observe(&mut self, frame: u64, wall_ns: i64) -> Option<DriftFit> {
        let (base_frame, base_wall) = match self.base {
            Some(base) if frame >= base.0 => base,
            _ => {
                self.start_timeline(frame, wall_ns);
                (frame, wall_ns)
            }
        };
        let f = (frame - base_frame) as f64;
        let x = (wall_ns - base_wall) as f64 - f * self.ns_per_frame();
        let predicted = match self.line {
            Some((line_frame, line_x, slope)) => Some(line_x + (f - line_frame) * slope),
            None => (self.obs_len > 0).then(|| self.obs_x[self.obs_len - 1]),
        };
        if let Some(off) = predicted.map(|p| x - p).filter(|off| off.abs() > JUMP_NS) {
            let up = off > 0.0;
            self.jumps = if self.jumps > 0 && self.jump_up == up {
                self.jumps + 1
            } else {
                1
            };
            self.jump_up = up;
            if self.jumps < JUMP_CONFIRMATIONS {
                return None;
            }
            self.start_timeline(frame, wall_ns);
            return self.observe(frame, wall_ns);
        }
        self.jumps = 0;
        if self.obs_len < MAX_BUCKET_OBSERVATIONS {
            self.obs_frame[self.obs_len] = f;
            self.obs_x[self.obs_len] = x;
            self.obs_len += 1;
        }
        if frame.saturating_sub(self.bucket_start) < self.bucket_frames {
            return None;
        }
        self.close_bucket();
        self.bucket_start = frame;
        self.refit();
        self.publish(frame)
    }

    /// The next observation starts a new timeline (the latency stepped);
    /// the measured slope stays. Allocates nothing.
    pub fn restart(&mut self) {
        if self.base.is_some() {
            self.epoch += 1;
        }
        self.base = None;
    }

    /// A new timeline from this observation on: the line restarts, the
    /// measured slope stays.
    fn start_timeline(&mut self, frame: u64, wall_ns: i64) {
        if self.base.is_some() {
            self.epoch += 1;
        }
        self.base = Some((frame, wall_ns));
        self.bucket_start = frame;
        self.obs_len = 0;
        self.len = 0;
        self.line = None;
        self.jumps = 0;
    }

    /// The bucket's observations as one point ([`Reduce`]): the earliest
    /// observation itself, or the median `x` at their mean frame, each `x`
    /// moved to that frame along the current slope first (which matters at
    /// hundreds of ppm over a quarter second).
    fn close_bucket(&mut self) {
        let n = self.obs_len;
        if n == 0 {
            return;
        }
        let point = match self.reduce {
            Reduce::LowerEnvelope => (0..n).map(|k| (self.obs_frame[k], self.obs_x[k])).fold(
                (0.0, f64::MAX),
                |best, p| if p.1 < best.1 { p } else { best },
            ),
            Reduce::Median => {
                let mean_f = self.obs_frame[..n].iter().sum::<f64>() / n as f64;
                let slope = self.line.map_or(0.0, |l| l.2);
                for k in 0..n {
                    self.scratch[k] = self.obs_x[k] - slope * (self.obs_frame[k] - mean_f);
                }
                (mean_f, median(&mut self.scratch[..n]))
            }
        };
        let at = (self.head + self.len) % WINDOW_POINTS;
        self.points[at] = point;
        if self.len < WINDOW_POINTS {
            self.len += 1;
        } else {
            self.head = (self.head + 1) % WINDOW_POINTS;
        }
        self.obs_len = 0;
    }

    fn point(&self, k: usize) -> (f64, f64) {
        self.points[(self.head + k) % WINDOW_POINTS]
    }

    /// Least squares over the window, then again without the points far
    /// off the first line.
    fn refit(&mut self) {
        let n = self.len;
        if n == 0 {
            return;
        }
        let newest = self.point(n - 1).0;
        let span = newest - self.point(0).0;
        let measured =
            n >= MIN_SLOPE_POINTS && span >= MIN_SLOPE_SPAN_SECONDS * self.sample_rate as f64;
        // A short window still fits its own slope (a slope of 0 would
        // bias the line's newest point by half the window's drift), it
        // just doesn't count as measured; after a jump, the rate measured
        // before holds until the new window is long enough.
        let fixed_slope = match self.measured_slope {
            _ if measured => None,
            Some((slope, _)) => Some(slope),
            None if n < 3 => Some(0.0),
            None => None,
        };
        let Some(first) = self.fit_points(newest, fixed_slope, None) else {
            return;
        };
        // Robust spread of the residuals: 1.4826 x their median absolute
        // value.
        for k in 0..n {
            let (f, x) = self.point(k);
            self.scratch[k] = (x - (first.0 + first.1 * (f - newest))).abs();
        }
        let sigma = 1.4826 * median(&mut self.scratch[..n]);
        let around = (sigma > 0.0).then_some((first.0, first.1, OUTLIER_SIGMAS * sigma));
        let (x0, slope, stderr) = self
            .fit_points(newest, fixed_slope, around)
            .unwrap_or(first);
        self.line = Some((newest, x0, slope));
        if measured {
            self.measured_slope = Some((slope, stderr));
        }
    }

    /// `(x at newest, slope, slope stderr)` over the points, or only those
    /// within `limit` of the line `around` = `(x at newest, slope,
    /// limit)`; with the slope fixed at `fixed_slope` if given.
    fn fit_points(
        &self,
        newest: f64,
        fixed_slope: Option<f64>,
        around: Option<(f64, f64, f64)>,
    ) -> Option<(f64, f64, f64)> {
        let keep = |f: f64, x: f64| match around {
            Some((x0, s, limit)) => (x - (x0 + s * (f - newest))).abs() <= limit,
            None => true,
        };
        let (mut n, mut sf, mut sx) = (0.0, 0.0, 0.0);
        for k in 0..self.len {
            let (f, x) = self.point(k);
            if keep(f, x) {
                n += 1.0;
                sf += f - newest;
                sx += x;
            }
        }
        if n == 0.0 {
            return None;
        }
        let (mf, mx) = (sf / n, sx / n);
        if let Some(slope) = fixed_slope {
            let stderr = self.measured_slope.map_or(0.0, |s| s.1);
            return Some((mx - slope * mf, slope, stderr));
        }
        let (mut sff, mut sfx) = (0.0, 0.0);
        for k in 0..self.len {
            let (f, x) = self.point(k);
            if keep(f, x) {
                let df = f - newest - mf;
                sff += df * df;
                sfx += df * (x - mx);
            }
        }
        if sff <= 0.0 {
            return Some((mx, 0.0, 0.0));
        }
        let slope = sfx / sff;
        let x0 = mx - slope * mf;
        let mut ssr = 0.0;
        for k in 0..self.len {
            let (f, x) = self.point(k);
            if keep(f, x) {
                let r = x - (x0 + slope * (f - newest));
                ssr += r * r;
            }
        }
        let stderr = if n > 2.0 {
            (ssr / (n - 2.0) / sff).sqrt()
        } else {
            0.0
        };
        Some((x0, slope, stderr))
    }

    /// The current timeline's line, at `frame`, and whether the latest
    /// observation was on it; `None` from a timeline jump until the new
    /// timeline's first point.
    pub fn line_at(&self, frame: u64) -> Option<(DriftFit, bool)> {
        self.publish(frame).map(|fit| (fit, self.jumps == 0))
    }

    fn publish(&self, frame: u64) -> Option<DriftFit> {
        let (base_frame, base_wall) = self.base?;
        let (line_frame, line_x, slope) = self.line?;
        let f = (frame - base_frame) as f64;
        let x = line_x + (f - line_frame) * slope;
        let (converged, slope_stderr) = match self.measured_slope {
            Some((_, stderr)) => (true, stderr),
            None => (false, 0.0),
        };
        Some(DriftFit {
            sample_rate: self.sample_rate,
            ref_frame: frame,
            ref_wall_ns: base_wall as f64 + x + f * self.ns_per_frame(),
            slope,
            slope_stderr,
            converged,
            epoch: self.epoch,
        })
    }
}

/// [`CaptureLatency`] averages over this many slots of
/// [`LATENCY_SLOT_SECONDS`]: two minutes, several periods of the
/// reported latency's slow wander (live, its one-second means swing by
/// 3 ms in a pattern that repeats every 25-30 s), and a sliding window,
/// so nothing older than two minutes counts.
const LATENCY_SLOTS: usize = 120;
const LATENCY_SLOT_SECONDS: f64 = 1.0;
/// A stream's first slots, what the server reports while it settles
/// (live: the first 10-20 s read 2-5 ms off, either way), are dropped
/// from the average once as many later ones are in.
const LATENCY_SETTLING_SLOTS: usize = 20;
/// A latency this far from the average is a garbled report, left out.
/// Never a real change: a device whose latency changes delivers its
/// frames at other times, which moves the read-time line instead.
const LATENCY_OUTLIER_NS: f64 = 50_000_000.0;

/// When a capture device's frames were captured, from its reads: the
/// read-time line (a [`DriftEstimator`] with [`Reduce::LowerEnvelope`])
/// less one constant latency, the long average of what the API reports.
///
/// Measured on this machine (libpulse on PipeWire), per read: the read
/// returns late against the line by a sawtooth of 0 to ~5 ms (the graph
/// delivers in its own quantum, not in the reads' blocks), and the
/// reported latency follows that lateness to a few tens of
/// microseconds, so `reported - lateness` is the latency from capture to
/// the line. That value wanders by several milliseconds over seconds,
/// differently per device, while the line itself stays within 0.15 ms:
/// the wander is the report's, not the audio's. So the line gives the
/// shape, the long average of `reported - lateness` the constant, and
/// the capture time of frame `f` is `line(f) - average`: steady, and the
/// same method on every device, so takes on different devices start
/// together.
///
/// Stream start: until the line has its first point (a quarter second)
/// there is no estimate ([`CaptureLatency::observe`] returns `None`, and
/// the caller uses the raw `read - reported` instead); after that, the
/// mean of every read so far, the best there is. A take locks its
/// device's mapping at its start (`take_drift::DeviceTakeMap`), so a
/// later, better estimate never moves a running take.
///
/// A read off the line (the deepest teeth of the sawtooth, a late
/// wakeup, or the first reads after a timeline break: an xrun, a dropped
/// capture block) is left out of the average; the line stands until the
/// estimator confirms a new timeline, then there is no estimate again
/// until that timeline's first point. The average carries over a break:
/// the device's latency didn't change. A reconnected device is a new
/// stream with a new estimator, starting over.
///
/// Owned by the capture thread: `observe` allocates, frees and locks
/// nothing.
pub struct CaptureLatency {
    slot_frames: f64,
    /// Completed slots, a ring of `(sum of latency × frames, frames)`.
    slots: [(f64, f64); LATENCY_SLOTS],
    head: usize,
    len: usize,
    /// Their total, recomputed as a slot completes.
    total: (f64, f64),
    /// The slot being filled.
    current: (f64, f64),
    /// Slots completed since the stream started.
    completed: usize,
}

impl CaptureLatency {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            slot_frames: LATENCY_SLOT_SECONDS * sample_rate.max(1) as f64,
            slots: [(0.0, 0.0); LATENCY_SLOTS],
            head: 0,
            len: 0,
            total: (0.0, 0.0),
            current: (0.0, 0.0),
            completed: 0,
        }
    }

    /// One read of `frames` frames, ending at input frame `end`, returned
    /// at `read_ns` with `latency_ns` reported; `line` is the device's
    /// read-time line at `end` and whether this read was on it
    /// ([`DriftEstimator::line_at`]). Returns when input frame 0 was
    /// captured, as `capture(end) - end * nominal` (local, so drift since
    /// frame 0 doesn't enter it, like `audio_backend::FrameTiming`'s own
    /// value), or `None` without a line.
    pub fn observe(
        &mut self,
        line: Option<(DriftFit, bool)>,
        end: u64,
        read_ns: i64,
        latency_ns: i64,
        frames: u64,
    ) -> Option<i64> {
        let (fit, on_line) = line?;
        let line_ns = fit.wall_ns_at(end as f64);
        let latency = latency_ns as f64 - (read_ns as f64 - line_ns);
        let garbled = self
            .mean_ns()
            .is_some_and(|mean| (latency - mean).abs() > LATENCY_OUTLIER_NS);
        if on_line && !garbled {
            self.add(latency, frames.max(1));
        }
        let nominal = end as f64 * 1e9 / fit.sample_rate.max(1) as f64;
        Some((line_ns - self.mean_ns()? - nominal).round() as i64)
    }

    fn add(&mut self, latency: f64, frames: u64) {
        let frames = frames as f64;
        self.current.0 += latency * frames;
        self.current.1 += frames;
        if self.current.1 < self.slot_frames {
            return;
        }
        let at = (self.head + self.len) % LATENCY_SLOTS;
        self.slots[at] = self.current;
        if self.len < LATENCY_SLOTS {
            self.len += 1;
        } else {
            self.head = (self.head + 1) % LATENCY_SLOTS;
        }
        self.current = (0.0, 0.0);
        self.completed += 1;
        if self.completed == 2 * LATENCY_SETTLING_SLOTS {
            self.head = (self.head + LATENCY_SETTLING_SLOTS) % LATENCY_SLOTS;
            self.len -= LATENCY_SETTLING_SLOTS;
        }
        self.total = (0..self.len)
            .map(|k| self.slots[(self.head + k) % LATENCY_SLOTS])
            .fold((0.0, 0.0), |t, s| (t.0 + s.0, t.1 + s.1));
    }

    /// The averaged latency from capture to the read-time line, ns;
    /// `None` before the first read on a line.
    pub fn mean_ns(&self) -> Option<f64> {
        let frames = self.total.1 + self.current.1;
        (frames > 0.0).then(|| (self.total.0 + self.current.0) / frames)
    }
}

/// The median of `values` (reordering them), the mean of the middle two
/// for an even count. Allocation-free.
fn median(values: &mut [f64]) -> f64 {
    let n = values.len();
    let cmp = |a: &f64, b: &f64| a.total_cmp(b);
    let (_, upper, _) = values.select_nth_unstable_by(n / 2, cmp);
    let upper = *upper;
    if n % 2 == 1 {
        return upper;
    }
    let lower = values[..n / 2].iter().copied().fold(f64::MIN, f64::max);
    (lower + upper) / 2.0
}

const CELL_FIELDS: usize = 8;

/// The latest [`DriftFit`] behind a seqlock: one writer (the stream's
/// thread, plain atomic stores, never waits), any number of readers
/// (retrying while a write is in progress).
pub struct DriftCell {
    seq: AtomicU64,
    fields: [AtomicU64; CELL_FIELDS],
}

impl Default for DriftCell {
    fn default() -> Self {
        Self {
            seq: AtomicU64::new(0),
            fields: std::array::from_fn(|_| AtomicU64::new(0)),
        }
    }
}

impl std::fmt::Debug for DriftCell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.read().fmt(f)
    }
}

impl DriftCell {
    pub fn publish(&self, fit: &DriftFit) {
        let values = [
            1,
            fit.sample_rate as u64,
            fit.ref_frame,
            fit.ref_wall_ns.to_bits(),
            fit.slope.to_bits(),
            fit.slope_stderr.to_bits(),
            fit.converged as u64,
            fit.epoch,
        ];
        let seq = self.seq.load(Ordering::Relaxed);
        self.seq.store(seq + 1, Ordering::Relaxed);
        fence(Ordering::Release);
        for (field, value) in self.fields.iter().zip(values) {
            field.store(value, Ordering::Relaxed);
        }
        self.seq.store(seq + 2, Ordering::Release);
    }

    /// The latest fit; `None` before the first.
    pub fn read(&self) -> Option<DriftFit> {
        loop {
            let before = self.seq.load(Ordering::Acquire);
            if before % 2 == 1 {
                std::hint::spin_loop();
                continue;
            }
            let v: [u64; CELL_FIELDS] =
                std::array::from_fn(|i| self.fields[i].load(Ordering::Relaxed));
            fence(Ordering::Acquire);
            if self.seq.load(Ordering::Relaxed) != before {
                continue;
            }
            return (v[0] == 1).then(|| DriftFit {
                sample_rate: v[1] as u32,
                ref_frame: v[2],
                ref_wall_ns: f64::from_bits(v[3]),
                slope: f64::from_bits(v[4]),
                slope_stderr: f64::from_bits(v[5]),
                converged: v[6] != 0,
                epoch: v[7],
            });
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod live_tests;
#[cfg(test)]
pub(crate) mod tests;
