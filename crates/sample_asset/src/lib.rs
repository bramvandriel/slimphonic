//! `SampleAsset` and its non-destructive edit stack, plus loop points and
//! crossfade looping: the representation any loaded or recorded audio
//! asset uses. Layered bottom-up: [`SampleAsset`] (raw interleaved
//! `data`, never touched, plus [`SampleEdits`] applied at read time via
//! [`SampleAsset::read_edited`]), [`LoopSettings`]/[`LoopMode`] +
//! [`LoopedSampleSource`] (implementing `resampling::PlaybackSource`
//! with loop wrapping and crossfades), the zero-crossing search
//! ([`zero_crossing_near`], [`snap_to_zero_crossing`]), and the Slicer's
//! [`SliceTable`], and the project sample file name's `-<hash>` suffix ([`sample_stem_without_hash`]).
//! [`bake`] prepares a whole sample off the audio thread.

use resampling::PlaybackSource;

mod bake;
pub use bake::*;
mod sample_name;
pub use sample_name::*;
mod slice_table;
pub use slice_table::*;

/// Where [`NormalizeMode::Peak`] puts the loudest sample: just under full scale.
pub const NORMALIZE_PEAK_DBFS: f32 = -0.1;
/// Where [`NormalizeMode::Rms`] puts the RMS level.
pub const NORMALIZE_RMS_DBFS: f32 = -18.0;

/// Which measure of the sample Normalize brings to its target.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NormalizeMode {
    Peak,
    /// Loudness matching, which peak normalization can't do.
    Rms,
}

impl NormalizeMode {
    /// The mode of the Sampler's Normalize parameter: 0 Off, 1 Peak, 2 RMS.
    pub fn from_index(index: i32) -> Option<Self> {
        match index {
            1 => Some(Self::Peak),
            2 => Some(Self::Rms),
            _ => None,
        }
    }

    /// The gain that brings a sample of these measures to the target. A near-silent one
    /// returns unity rather than a huge gain.
    pub fn gain(self, measures: &Measures) -> f32 {
        let (level, target_dbfs) = match self {
            Self::Peak => (measures.peak, NORMALIZE_PEAK_DBFS),
            Self::Rms => (measures.rms, NORMALIZE_RMS_DBFS),
        };
        if level < 1e-9 {
            1.0
        } else {
            decibel::db_to_gain(target_dbfs) / level
        }
    }
}

/// The non-destructive edits of a [`SampleAsset`], applied at read time: the switches alone,
/// what they need measured is the asset's.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct SampleEdits {
    pub reverse: bool,
    /// No-op if the asset is mono.
    pub swap_stereo: bool,
    pub remove_dc_offset: bool,
    pub normalize: Option<NormalizeMode>,
}

/// What a scan of a whole sample finds.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Measures {
    /// Per channel (up to stereo) over the raw data; reversing or swapping doesn't change it.
    pub mean: (f32, f32),
    /// Of every channel, after Remove DC when that edit is on, before Normalize.
    pub peak: f32,
    pub rms: f32,
}

/// A loaded or recorded audio asset: raw interleaved `data` at its
/// native rate, never touched, plus a [`SampleEdits`] stack applied at
/// read time.
#[derive(Clone, Debug)]
pub struct SampleAsset {
    pub channels: u16,
    pub sample_rate: u32,
    /// Interleaved (`[L0, R0, L1, R1, ...]`); never mutated after
    /// construction.
    data: Vec<f32>,
    edits: SampleEdits,
    /// For the current edits; `None` until something needs them.
    measures: Option<Measures>,
    /// `edits.normalize`'s, from `measures`.
    normalize_gain: Option<f32>,
}

impl SampleAsset {
    pub fn new(channels: u16, sample_rate: u32, data: Vec<f32>) -> Self {
        Self {
            channels,
            sample_rate,
            data,
            edits: SampleEdits::default(),
            measures: None,
            normalize_gain: None,
        }
    }

    /// Frames (`data.len() / channels`); `0` if `channels == 0`. Thin
    /// wrapper over the free `safe_frame_count` below, which every
    /// free editing function in this file (`apply_gain_range` and
    /// friends) also routes through, rather than each repeating its own
    /// copy of the same guarded division.
    pub fn frame_count(&self) -> usize {
        safe_frame_count(self.data.len(), self.channels)
    }

    /// The untouched raw data, for a caller building its own
    /// `PlaybackSource`.
    pub fn raw_data(&self) -> &[f32] {
        &self.data
    }

    /// `raw_data`, taken out without a copy.
    pub fn into_raw_data(self) -> Vec<f32> {
        self.data
    }

    /// True when `read_edited` returns the raw data unchanged: nothing to apply at read time.
    pub fn edits_are_identity(&self) -> bool {
        let e = &self.edits;
        let swapped = e.swap_stereo && self.channels == 2;
        !e.reverse && !swapped && !e.remove_dc_offset && e.normalize.is_none()
    }

    /// Frames `first..first + len` of `channel` as a strided view of the raw data, when the
    /// edits are identity and the window lies inside the asset; the same frames
    /// `read_edited` returns. A mono asset's other channel is its only one.
    pub fn raw_window(&self, channel: usize, first: i64, len: usize) -> Option<(&[f32], usize)> {
        let frames = self.frame_count() as i64;
        let end = first.checked_add(len as i64)?;
        if first < 0 || end > frames || len == 0 || !self.edits_are_identity() {
            return None;
        }
        let stride = self.channels as usize;
        let channel = if stride == 1 { 0 } else { channel };
        if channel >= stride {
            return None;
        }
        let from = first as usize * stride + channel;
        let to = from + (len - 1) * stride + 1;
        Some((&self.data[from..to], stride))
    }

    /// Resets every edit to its default ("reset to original").
    pub fn reset_edits(&mut self) {
        self.set_edits(SampleEdits::default());
    }

    pub fn edits(&self) -> SampleEdits {
        self.edits
    }

    /// Sets the edits. Remove DC and Normalize scan the whole sample (never on the audio
    /// thread); setting the edits it already has does nothing.
    pub fn set_edits(&mut self, edits: SampleEdits) {
        if self.edits == edits {
            return;
        }
        self.edits = edits;
        self.measures = None;
        self.normalize_gain = None;
        if edits.remove_dc_offset || edits.normalize.is_some() {
            let measures = self.measures();
            self.normalize_gain = edits.normalize.map(|mode| mode.gain(&measures));
        }
    }

    /// The measures under the current edits, scanned once.
    pub fn measures(&mut self) -> Measures {
        if let Some(measures) = self.measures {
            return measures;
        }
        let mean = self.measure_dc_offset();
        // The scan below reads the signal less this mean when Remove DC is on.
        self.measures = Some(Measures {
            mean,
            ..Measures::default()
        });
        let (mut peak, mut sum_sq) = (0.0f32, 0.0f64);
        for frame in 0..self.frame_count() as i64 {
            for ch in 0..self.channels as usize {
                let v = self.effective_before_normalize(ch, frame);
                peak = peak.max(v.abs());
                sum_sq += v as f64 * v as f64;
            }
        }
        let count = (self.frame_count() * self.channels as usize).max(1);
        let rms = (sum_sq / count as f64).sqrt() as f32;
        let measures = Measures { mean, peak, rms };
        self.measures = Some(measures);
        measures
    }

    /// Mean sample value per channel (up to stereo) over the whole raw
    /// buffer: a one-shot measurement, since a running high-pass would add
    /// edge artifacts on a short buffer.
    fn measure_dc_offset(&self) -> (f32, f32) {
        let n = self.frame_count();
        if n == 0 || self.channels == 0 {
            return (0.0, 0.0);
        }
        let mut sums = [0.0f64; 2];
        let channels = self.channels as usize;
        for frame in 0..n {
            for (ch, sum) in sums.iter_mut().enumerate().take(channels.min(2)) {
                *sum += self.data[frame * channels + ch] as f64;
            }
        }
        let mean0 = (sums[0] / n as f64) as f32;
        let mean1 = if channels >= 2 {
            (sums[1] / n as f64) as f32
        } else {
            mean0
        };
        (mean0, mean1)
    }

    /// The signal with every edit except normalize at `frame`/`channel`;
    /// out-of-range frames read as silence (the `PlaybackSource` contract).
    fn effective_before_normalize(&self, channel: usize, frame: i64) -> f32 {
        let n = self.frame_count() as i64;
        if frame < 0 || frame >= n || self.channels == 0 {
            return 0.0;
        }
        // A mono asset's "channel 1" reads channel 0, not an out-of-range
        // interleaved index.
        let channel = if self.channels == 1 { 0 } else { channel };
        let src_channel = if self.edits.swap_stereo && self.channels == 2 {
            1 - channel
        } else {
            channel
        };
        let src_frame = if self.edits.reverse {
            n - 1 - frame
        } else {
            frame
        };
        let idx = src_frame as usize * self.channels as usize + src_channel;
        let mut v = self.data[idx];
        if self.edits.remove_dc_offset {
            if let Some(Measures { mean, .. }) = self.measures {
                v -= if src_channel == 0 { mean.0 } else { mean.1 };
            }
        }
        v
    }

    /// The fully edit-applied sample at `frame`/`channel` (reverse, swap,
    /// DC, normalize, in that order) with zero allocation and no buffer
    /// scan: safe on the audio thread. The scans happen once in
    /// [`Self::set_edits`].
    pub fn read_edited(&self, channel: usize, frame: i64) -> f32 {
        let v = self.effective_before_normalize(channel, frame);
        match self.normalize_gain {
            Some(gain) => v * gain,
            None => v,
        }
    }
}

/// A non-looping [`SampleAsset`] channel as a [`PlaybackSource`]: the
/// `LoopMode::Off` case.
pub struct SampleAssetChannel<'a> {
    pub asset: &'a SampleAsset,
    pub channel: usize,
}

impl PlaybackSource for SampleAssetChannel<'_> {
    fn len(&self) -> usize {
        self.asset.frame_count()
    }

    fn read(&self, i: i64, _release_anchor: Option<i64>) -> f32 {
        self.asset.read_edited(self.channel, i)
    }
}

/// Loop points and crossfade settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoopMode {
    Off,
    /// Loops `[start, end)` indefinitely; the envelope's release ends the
    /// note.
    Forward,
    /// Reverses direction at each boundary, blending over the crossfade around each turn.
    PingPong,
    /// Loops only while held; once released, continues linearly into the
    /// material after `end`.
    UntilRelease,
}

/// `start`/`end` are frame indices into the edit-applied asset;
/// `crossfade_len` is in frames, `0` for none.
#[derive(Clone, Copy, Debug)]
pub struct LoopSettings {
    pub mode: LoopMode,
    pub start: usize,
    pub end: usize,
    pub crossfade_len: usize,
    /// First frame that is not played; `usize::MAX` means the asset end.
    pub play_end: usize,
}

impl LoopSettings {
    /// The frames Forward and UntilRelease fade in before loop start: the crossfade, at most what
    /// lies before loop start and less than the loop. The one limit the plugin, the source and the
    /// panel share.
    pub fn fade_len(&self) -> usize {
        let room = self.end.saturating_sub(self.start + 1);
        self.crossfade_len.min(self.start).min(room)
    }

    /// PingPong's blend at the `(start, end)` turn reaches this many frames to each side of it:
    /// half the crossfade, at most what lies outside the loop on that side and a quarter of the
    /// loop (the whole blend is at most half of it). `frame_count` bounds the audio past the end.
    pub fn turn_halves(&self, frame_count: usize) -> (usize, usize) {
        let quarter = self.end.saturating_sub(self.start) / 4;
        let half = |outside: usize| (self.crossfade_len / 2).min(outside).min(quarter);
        let past_end = self.play_end.min(frame_count).saturating_sub(self.end);
        (half(self.start), half(past_end))
    }
}

impl Default for LoopSettings {
    fn default() -> Self {
        Self {
            mode: LoopMode::Off,
            start: 0,
            end: 0,
            crossfade_len: 0,
            play_end: usize::MAX,
        }
    }
}

/// The region a note plays and the loop inside it, as fractions of the
/// edit-applied signal.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MarkerSet {
    pub play_start: f32,
    pub play_end: f32,
    pub loop_start: f32,
    pub loop_end: f32,
}

/// Frame range a note plays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlayRegion {
    pub start: usize,
    pub end: usize,
}

impl MarkerSet {
    fn fraction(v: f32, default: f32) -> f32 {
        if v.is_nan() {
            default
        } else {
            v.clamp(0.0, 1.0)
        }
    }

    /// Holds `play_start <= loop_start < loop_end <= play_end`, each pair a
    /// frame apart; the loop moves into the play region, never the reverse.
    pub fn clamped(self, frame_count: usize) -> Self {
        let n = frame_count.max(1) as f32;
        let gap = 1.0 / n;
        let play_start = Self::fraction(self.play_start, 0.0).min(1.0 - gap).max(0.0);
        let play_end = Self::fraction(self.play_end, 1.0).max((play_start + gap).min(1.0));
        let loop_start = Self::fraction(self.loop_start, 0.0)
            .max(play_start)
            .min((play_end - gap).max(play_start));
        let loop_end = Self::fraction(self.loop_end, 1.0)
            .min(play_end)
            .max((loop_start + gap).min(play_end));
        Self {
            play_start,
            play_end,
            loop_start,
            loop_end,
        }
    }

    /// The play region and the loop `(start, end)` in frames, on the clamped set.
    pub fn regions(self, frame_count: usize) -> (PlayRegion, (usize, usize)) {
        let m = self.clamped(frame_count);
        let f = |v: f32| ((v as f64 * frame_count as f64).round() as usize).min(frame_count);
        let play = PlayRegion {
            start: f(m.play_start),
            end: f(m.play_end),
        };
        let ls = f(m.loop_start).max(play.start);
        let le = f(m.loop_end).min(play.end).max(ls);
        (play, (ls, le))
    }
}

/// Equal-power crossfade gains for `t` (`0.0` outgoing, `1.0`
/// incoming): `(cos, sin)` of `t*pi/2`, constant power rather than
/// amplitude, so similar signals (loop boundaries) don't dip
/// mid-transition.
pub fn equal_power_crossfade_gains(t: f32) -> (f32, f32) {
    let angle = t.clamp(0.0, 1.0) * std::f32::consts::FRAC_PI_2;
    (angle.cos(), angle.sin())
}

/// Which way a zero-crossing search looks from its point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CrossingSearch {
    /// Each distance later first, then earlier: the nearest either way (a marker snap).
    Outward,
    /// Only earlier: a slice start never moves into its own attack.
    Backward,
}

/// The zero crossing nearest `from` in `samples` less `dc_offset` (0 for none), within
/// `window` frames the way `search` looks: a frame whose sample and the one before it
/// differ in sign, or either is zero. `from` when none is inside the window.
pub fn zero_crossing_near(
    samples: &[f32],
    dc_offset: f32,
    from: usize,
    window: usize,
    search: CrossingSearch,
) -> usize {
    crossing_near(
        samples.len() as i64,
        |i| samples[i as usize] - dc_offset,
        from,
        window,
        search,
    )
}

/// Searches outward from `from` (up to `search_radius`) for the nearest
/// zero crossing on `channel`, reading through [`SampleAsset::read_edited`]
/// so it snaps to what's heard. Returns `from` if none qualifies.
pub fn snap_to_zero_crossing(
    asset: &SampleAsset,
    channel: usize,
    from: usize,
    search_radius: usize,
) -> usize {
    crossing_near(
        asset.frame_count() as i64,
        |i| asset.read_edited(channel, i),
        from,
        search_radius,
        CrossingSearch::Outward,
    )
}

/// The one search behind [`zero_crossing_near`] and [`snap_to_zero_crossing`] over `n`
/// frames that `read` gives.
fn crossing_near(
    n: i64,
    read: impl Fn(i64) -> f32,
    from: usize,
    radius: usize,
    search: CrossingSearch,
) -> usize {
    let crosses = |i: i64| -> bool {
        // Out-of-range reads are silence, which would look like a crossing
        // at every edge; require both taps in range.
        if i - 1 < 0 || i >= n {
            return false;
        }
        let a = read(i - 1);
        let b = read(i);
        a == 0.0 || b == 0.0 || a.signum() != b.signum()
    };
    if crosses(from as i64) {
        return from;
    }
    for r in 1..=radius as i64 {
        let hi = from as i64 + r;
        if search == CrossingSearch::Outward && crosses(hi) {
            return hi as usize;
        }
        let lo = from as i64 - r;
        if lo >= 0 && crosses(lo) {
            return lo as usize;
        }
    }
    from
}

/// Wraps a [`SampleAsset`] channel with loop wrapping and crossfade
/// blending as a [`PlaybackSource`]. `LoopMode::Off` behaves like
/// [`SampleAssetChannel`].
pub struct LoopedSampleSource<'a> {
    pub asset: &'a SampleAsset,
    pub channel: usize,
    pub loop_settings: LoopSettings,
}

impl LoopedSampleSource<'_> {
    fn loop_len(&self) -> i64 {
        (self.loop_settings.end as i64 - self.loop_settings.start as i64).max(1)
    }

    /// Maps a raw frame index to `Forward` mode's read position: unchanged
    /// before the loop end is first reached, then wrapped into
    /// `[start, end)`.
    fn wrap_forward(&self, i: i64) -> i64 {
        let end = self.loop_settings.end as i64;
        if i < end {
            i
        } else {
            self.loop_settings.start as i64
                + (i - self.loop_settings.start as i64).rem_euclid(self.loop_len())
        }
    }

    /// How far `at` is into the fade over the last frames of the loop (`0` before it, below `1`
    /// inside it).
    fn fade_pos(&self, at: i64) -> f32 {
        let x = self.loop_settings.fade_len() as i64;
        let into = at - (self.loop_settings.end as i64 - x);
        if into <= 0 || x == 0 {
            return 0.0;
        }
        into as f32 / x as f32
    }

    /// `at` with the audio one loop earlier faded in by `t` (see [`Self::fade_pos`]): the sound
    /// before loop start arrives exactly at loop start as the loop wraps, so no jump is left
    /// to hide.
    fn read_faded(&self, at: i64, t: f32) -> f32 {
        let plain = self.asset.read_edited(self.channel, at);
        if t <= 0.0 {
            return plain;
        }
        let (gain_out, gain_in) = equal_power_crossfade_gains(t);
        let earlier = self.asset.read_edited(self.channel, at - self.loop_len());
        plain * gain_out + earlier * gain_in
    }

    fn read_forward_looped(&self, i: i64) -> f32 {
        let wrapped = self.wrap_forward(i);
        self.read_faded(wrapped, self.fade_pos(wrapped))
    }

    /// A read after the release of `UntilRelease`: continues from the wrapped release position.
    /// A release inside the fade runs the fade back out at the rate it came in (mirrored around
    /// the release: the earlier audio fades out as the tail's gain returns to 1), so the output
    /// does not jump at the release, however few frames were left.
    fn read_released(&self, i: i64, anchor: i64) -> f32 {
        let at = self.wrapped_index(i, Some(anchor));
        let held_at = self.wrap_forward(anchor);
        self.read_faded(at, self.fade_pos(held_at - (at - held_at).abs()))
    }

    /// `n` positions form a triangle wave with period `2*(n-1)`, not
    /// `2*n`: otherwise the turnaround sample plays twice in a row (an
    /// audible held duplicate).
    fn pingpong_index(&self, i: i64) -> i64 {
        let ls = &self.loop_settings;
        let start = ls.start as i64;
        let end = ls.end as i64;
        if i < end {
            return i;
        }
        let n = self.loop_len();
        if n <= 1 {
            return start;
        }
        let period = 2 * (n - 1);
        let phase = (i - start).rem_euclid(period);
        let pos = if phase < n { phase } else { period - phase };
        start + pos
    }

    /// Around each turn the audio running on past it fades out while the mirrored audio fades in,
    /// linearly: both are the same sample at the turn, so the level holds (an equal-power law
    /// would bump 3 dB there). The first arrival at loop start has no turn and no blend.
    fn read_pingpong_looped(&self, i: i64) -> f32 {
        let ls = &self.loop_settings;
        let (start, end) = (ls.start as i64, ls.end as i64);
        let p = self.pingpong_index(i);
        // Far from both turns (the common case) nothing is blended.
        let reach = (ls.crossfade_len / 2) as i64;
        if p - start >= reach && end - 1 - p >= reach {
            return self.asset.read_edited(self.channel, p);
        }
        let (half_start, half_end) = ls.turn_halves(self.asset.frame_count());
        let (turn, outward, half) = if end - 1 - p < half_end as i64 {
            (end - 1, 1, half_end as i64)
        } else if i >= end && p - start < half_start as i64 {
            (start, -1, half_start as i64)
        } else {
            return self.asset.read_edited(self.channel, p);
        };
        let d = (p - turn).abs();
        // Equal at the turn (half each); the inside takes over fast, so a zero crossing there
        // does not cancel the two (a straight line fell up to 36 dB on a steady tone).
        let left = 1.0 - d as f32 / half as f32;
        let inside_gain = 1.0 - 0.5 * left * left * left;
        let outside = self.asset.read_edited(self.channel, turn + outward * d);
        self.asset.read_edited(self.channel, p) * inside_gain + outside * (1.0 - inside_gain)
    }

    /// Resolves a raw frame index to the frame actually read, with loop
    /// wrapping applied, for a GUI playhead marker. During a `Forward`
    /// crossfade this reports the outgoing tail position.
    pub fn wrapped_index(&self, i: i64, release_anchor: Option<i64>) -> i64 {
        match self.loop_settings.mode {
            LoopMode::Off => i,
            LoopMode::Forward => self.wrap_forward(i),
            LoopMode::PingPong => self.pingpong_index(i),
            LoopMode::UntilRelease => match release_anchor {
                None => self.wrap_forward(i),
                Some(anchor) => {
                    let anchor_wrapped = self.wrap_forward(anchor);
                    let offset = anchor - anchor_wrapped;
                    i - offset
                }
            },
        }
    }
}

impl LoopedSampleSource<'_> {
    /// The first frame this window must stay below to be read as a plain run of the asset:
    /// before the loop end less any crossfade, and inside the play region.
    fn straight_limit(&self) -> i64 {
        let ls = &self.loop_settings;
        let play_end = ls.play_end.min(i64::MAX as usize) as i64;
        match ls.mode {
            LoopMode::Off => play_end,
            LoopMode::Forward | LoopMode::UntilRelease => {
                play_end.min(ls.end as i64 - ls.fade_len() as i64)
            }
            LoopMode::PingPong => {
                let half_end = ls.turn_halves(self.asset.frame_count()).1;
                play_end.min(ls.end as i64 - half_end as i64)
            }
        }
    }
}

impl PlaybackSource for LoopedSampleSource<'_> {
    fn len(&self) -> usize {
        match self.loop_settings.mode {
            // A looping source never finishes on length; the envelope ends
            // the voice. `i64::MAX` is a safe `usize`.
            LoopMode::Forward | LoopMode::PingPong | LoopMode::UntilRelease => i64::MAX as usize,
            LoopMode::Off => self.loop_settings.play_end.min(self.asset.frame_count()),
        }
    }

    fn len_after_release(&self, anchor: i64) -> usize {
        match self.loop_settings.mode {
            // Released, the read runs on linearly from the wrapped anchor: it ends where that
            // run meets Play End.
            LoopMode::UntilRelease => {
                let end = self.loop_settings.play_end.min(self.asset.frame_count()) as i64;
                (end + anchor - self.wrap_forward(anchor)).max(0) as usize
            }
            _ => self.len(),
        }
    }

    fn contiguous(
        &self,
        first: i64,
        len: usize,
        release_anchor: Option<i64>,
    ) -> Option<(&[f32], usize)> {
        let (first, limit) = match (self.loop_settings.mode, release_anchor) {
            // Released: reads continue linearly from the wrapped release position.
            (LoopMode::UntilRelease, Some(anchor)) => {
                let play_end = self.loop_settings.play_end.min(i64::MAX as usize) as i64;
                let held_at = self.wrap_forward(anchor);
                let first = first - (anchor - held_at);
                // A release inside the fade runs it out up to the loop end.
                if self.fade_pos(2 * held_at - first) > 0.0 {
                    return None;
                }
                (first, play_end)
            }
            _ => (first, self.straight_limit()),
        };
        if first.checked_add(len as i64)? > limit {
            return None;
        }
        self.asset.raw_window(self.channel, first, len)
    }

    fn read(&self, i: i64, release_anchor: Option<i64>) -> f32 {
        let play_end = self.loop_settings.play_end.min(i64::MAX as usize) as i64;
        match self.loop_settings.mode {
            LoopMode::Off => {
                if i >= play_end {
                    return 0.0;
                }
                self.asset.read_edited(self.channel, i)
            }
            LoopMode::Forward => {
                if self.wrap_forward(i) >= play_end {
                    return 0.0;
                }
                self.read_forward_looped(i)
            }
            LoopMode::PingPong => {
                if self.pingpong_index(i) >= play_end {
                    return 0.0;
                }
                self.read_pingpong_looped(i)
            }
            LoopMode::UntilRelease => match release_anchor {
                None => {
                    if self.wrap_forward(i) >= play_end {
                        return 0.0;
                    }
                    self.read_forward_looped(i)
                }
                // Stop wrapping: continue linearly from the wrapped release
                // position into the natural tail, up to Play End.
                Some(anchor) => {
                    if self.wrapped_index(i, release_anchor) >= play_end {
                        return 0.0;
                    }
                    self.read_released(i, anchor)
                }
            },
        }
    }
}

// Region-level destructive edits: pure functions over an interleaved
// buffer, deliberately not folded into `SampleEdits`'s read-time model.
// These are a one-shot cleanup, never played live while edited,
// so a destructive edit plus an undo stack is simpler and just as
// correct, and length-changing ops (trim/delete/insert) have no
// index-remapping story in the read-time model.

/// `data_len / channels` with a zero channel count read as 1, the one
/// place the editing functions below compute their frame count.
fn safe_frame_count(data_len: usize, channels: u16) -> usize {
    data_len / channels.max(1) as usize
}

/// Clamps and orders `(start, end)` against `frame_count`; `None` for an
/// empty range, so bad input never panics on a slice.
fn clamp_range(start: usize, end: usize, frame_count: usize) -> Option<(usize, usize)> {
    let start = start.min(frame_count);
    let end = end.min(frame_count);
    if end <= start {
        None
    } else {
        Some((start, end))
    }
}

/// Multiplies every sample in `[start, end)` (frame indices, every
/// channel) by `gain_db`, in place.
pub fn apply_gain_range(data: &mut [f32], channels: u16, start: usize, end: usize, gain_db: f32) {
    let frame_count = safe_frame_count(data.len(), channels);
    let channels = channels.max(1) as usize;
    let Some((start, end)) = clamp_range(start, end, frame_count) else {
        return;
    };
    let gain = decibel::db_to_gain(gain_db);
    for frame in &mut data[start * channels..end * channels] {
        *frame *= gain;
    }
}

/// Which end of the range fades from/to silence.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FadeDirection {
    In,
    Out,
}

/// Linear fade across `[start, end)`: `In` ramps 0 to unity, `Out` unity
/// to 0. Linear, not equal-power: one signal fading against silence has
/// no mid-fade dip.
pub fn apply_fade_range(
    data: &mut [f32],
    channels: u16,
    start: usize,
    end: usize,
    direction: FadeDirection,
) {
    let frame_count = safe_frame_count(data.len(), channels);
    let channels = channels.max(1) as usize;
    let Some((start, end)) = clamp_range(start, end, frame_count) else {
        return;
    };
    let span = (end - start).max(1) as f32;
    for (i, frame) in data[start * channels..end * channels]
        .chunks_mut(channels)
        .enumerate()
    {
        let t = i as f32 / span;
        let gain = if direction == FadeDirection::In {
            t
        } else {
            1.0 - t
        };
        for s in frame {
            *s *= gain;
        }
    }
}

/// Silences `[start, end)` in place — every sample becomes `0.0`.
pub fn silence_range(data: &mut [f32], channels: u16, start: usize, end: usize) {
    let frame_count = safe_frame_count(data.len(), channels);
    let channels = channels.max(1) as usize;
    let Some((start, end)) = clamp_range(start, end, frame_count) else {
        return;
    };
    for s in &mut data[start * channels..end * channels] {
        *s = 0.0;
    }
}

/// Reverses the frame order within `[start, end)` in place; channel
/// order is untouched.
pub fn reverse_range(data: &mut [f32], channels: u16, start: usize, end: usize) {
    let frame_count = safe_frame_count(data.len(), channels);
    let channels = channels.max(1) as usize;
    let Some((start, end)) = clamp_range(start, end, frame_count) else {
        return;
    };
    let region = &mut data[start * channels..end * channels];
    let frames = region.len() / channels;
    for i in 0..frames / 2 {
        let (lo, hi) = (i * channels, (frames - 1 - i) * channels);
        for c in 0..channels {
            region.swap(lo + c, hi + c);
        }
    }
}

/// Removes `[start, end)` entirely, splicing the remainder together —
/// shortens `data` by `(end - start) * channels` samples.
pub fn delete_range(data: &mut Vec<f32>, channels: u16, start: usize, end: usize) {
    let frame_count = safe_frame_count(data.len(), channels);
    let channels = channels.max(1) as usize;
    let Some((start, end)) = clamp_range(start, end, frame_count) else {
        return;
    };
    data.drain(start * channels..end * channels);
}

/// Keeps only `[start, end)`, discarding everything before and after —
/// the wave editor's "Trim to Selection".
pub fn trim_to_range(data: &mut Vec<f32>, channels: u16, start: usize, end: usize) {
    let frame_count = safe_frame_count(data.len(), channels);
    let channels = channels.max(1) as usize;
    let Some((start, end)) = clamp_range(start, end, frame_count) else {
        data.clear();
        return;
    };
    *data = data[start * channels..end * channels].to_vec();
}

/// Inserts `frames` frames of silence at `at` (clamped).
pub fn insert_silence(data: &mut Vec<f32>, channels: u16, at: usize, frames: usize) {
    let frame_count = safe_frame_count(data.len(), channels);
    let channels = channels.max(1) as usize;
    let at = at.min(frame_count);
    let silence = vec![0.0f32; frames * channels];
    data.splice(at * channels..at * channels, silence);
}

#[cfg(test)]
mod tests {
    use super::*;
    use resampling::{AdsrParams, InterpolationQuality, VoicePool};

    fn mono_asset(samples: &[f32], sample_rate: u32) -> SampleAsset {
        SampleAsset::new(1, sample_rate, samples.to_vec())
    }

    /// A looped source that hides its contiguous view, to force the per-read path.
    struct ReadOnly<'a>(LoopedSampleSource<'a>);

    impl PlaybackSource for ReadOnly<'_> {
        fn len(&self) -> usize {
            self.0.len()
        }

        fn read(&self, i: i64, release_anchor: Option<i64>) -> f32 {
            self.0.read(i, release_anchor)
        }
    }

    fn noise_asset(channels: u16, frames: usize, seed: u32) -> SampleAsset {
        let mut seed = seed;
        let data = (0..frames * channels as usize)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                seed as f32 / u32::MAX as f32 * 2.0 - 1.0
            })
            .collect();
        SampleAsset::new(channels, 48_000, data)
    }

    fn looped(asset: &SampleAsset, channel: usize, mode: LoopMode) -> LoopedSampleSource<'_> {
        LoopedSampleSource {
            asset,
            channel,
            loop_settings: LoopSettings {
                mode,
                start: 300,
                end: 1500,
                crossfade_len: 100,
                play_end: 1800,
            },
        }
    }

    #[test]
    fn the_slice_path_matches_the_read_path() {
        let bank = resampling::SincBank::new(8);
        let mut seed = 7u32;
        let mut rand = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as f32 / u32::MAX as f32
        };
        for channels in [1u16, 2] {
            let asset = noise_asset(channels, 2000, 5 + channels as u32);
            for mode in [
                LoopMode::Off,
                LoopMode::Forward,
                LoopMode::PingPong,
                LoopMode::UntilRelease,
            ] {
                let (l, r) = (looped(&asset, 0, mode), looped(&asset, 1, mode));
                let (slow_l, slow_r) = (
                    ReadOnly(looped(&asset, 0, mode)),
                    ReadOnly(looped(&asset, 1, mode)),
                );
                for _ in 0..3000 {
                    // Reaches past both ends, the loop seam and the play end.
                    let pos = -20.0 + rand() as f64 * 2100.0;
                    let anchor = (rand() < 0.4).then(|| (rand() * 1900.0) as i64);
                    let table = bank.pick(0.4 + rand() * 0.6);
                    let fast = table.interpolate_stereo(&l, &r, pos, anchor);
                    let slow = table.interpolate_stereo(&slow_l, &slow_r, pos, anchor);
                    assert!((fast.0 - slow.0).abs() <= 1e-6, "{mode:?} left at {pos}");
                    assert!((fast.1 - slow.1).abs() <= 1e-6, "{mode:?} right at {pos}");
                    let fast = table.interpolate(&l, pos, anchor);
                    let slow = table.interpolate(&slow_l, pos, anchor);
                    assert!((fast - slow).abs() <= 1e-6, "{mode:?} mono at {pos}");
                }
            }
        }
    }

    #[test]
    fn a_window_across_the_loop_seam_takes_the_read_path() {
        let asset = noise_asset(2, 2000, 3);
        let forward = looped(&asset, 0, LoopMode::Forward);
        // Loop end 1500, crossfade 100: frames from 1400 on are blended or wrapped.
        assert!(forward.contiguous(1384, 16, None).is_some());
        assert!(forward.contiguous(1385, 16, None).is_none());
        assert!(forward.contiguous(1490, 16, None).is_none());
        assert!(forward.contiguous(-1, 16, None).is_none());
        // Ping-Pong blends 50 frames before its end turn.
        let pingpong = looped(&asset, 0, LoopMode::PingPong);
        assert!(pingpong.contiguous(1434, 16, None).is_some());
        assert!(pingpong.contiguous(1435, 16, None).is_none());
        // Off ignores the loop but stops at the play end.
        let off = looped(&asset, 0, LoopMode::Off);
        assert!(off.contiguous(1784, 16, None).is_some());
        assert!(off.contiguous(1785, 16, None).is_none());
        // Edits that need read-time work forbid the view.
        let mut reversed = asset.clone();
        reversed.set_edits(SampleEdits {
            reverse: true,
            ..Default::default()
        });
        assert!(looped(&reversed, 0, LoopMode::Off)
            .contiguous(10, 16, None)
            .is_none());
    }

    #[test]
    fn a_baked_asset_reads_the_same_samples_as_the_edited_one() {
        let mut edited = noise_asset(2, 500, 9);
        let request = BakeRequest {
            edits: SampleEdits {
                reverse: true,
                swap_stereo: true,
                remove_dc_offset: true,
                normalize: Some(NormalizeMode::Peak),
            },
            ratio: 1.0,
            tune_cents: 0,
            keep_onsets: false,
            quick: false,
        };
        let samples = bake(edited.clone(), &request, &|| false).unwrap().samples;
        edited.set_edits(request.edits);
        assert!(!edited.edits_are_identity());
        let baked = SampleAsset::new(2, 48_000, samples);
        for channel in 0..2 {
            let (window, stride) = baked.raw_window(channel, 100, 16).unwrap();
            for k in 0..16 {
                assert_eq!(
                    window[k * stride],
                    edited.read_edited(channel, 100 + k as i64)
                );
            }
        }
    }

    // --- Region-level destructive edits ------------------------------

    #[test]
    fn trim_to_range_keeps_only_the_given_frames() {
        let mut data = vec![0.0, 1.0, 2.0, 3.0, 4.0];
        trim_to_range(&mut data, 1, 1, 3);
        assert_eq!(data, vec![1.0, 2.0]);
    }

    #[test]
    fn delete_range_splices_out_the_given_frames() {
        let mut data = vec![0.0, 1.0, 2.0, 3.0, 4.0];
        delete_range(&mut data, 1, 1, 3);
        assert_eq!(data, vec![0.0, 3.0, 4.0]);
    }

    #[test]
    fn silence_range_zeroes_only_the_given_frames() {
        let mut data = vec![1.0, 1.0, 1.0, 1.0];
        silence_range(&mut data, 1, 1, 3);
        assert_eq!(data, vec![1.0, 0.0, 0.0, 1.0]);
    }

    #[test]
    fn reverse_range_reverses_only_the_given_stereo_frames() {
        let mut data = vec![0.0, 0.0, 1.0, -1.0, 2.0, -2.0, 3.0, -3.0];
        reverse_range(&mut data, 2, 1, 3);
        assert_eq!(data, vec![0.0, 0.0, 2.0, -2.0, 1.0, -1.0, 3.0, -3.0]);
    }

    #[test]
    fn apply_gain_range_scales_only_the_given_frames() {
        let mut data = vec![1.0, 1.0, 1.0, 1.0];
        apply_gain_range(&mut data, 1, 1, 3, -6.0206);
        assert!((data[0] - 1.0).abs() < 1e-6);
        assert!(
            (data[1] - 0.5).abs() < 1e-3,
            "expected ~0.5, got {}",
            data[1]
        );
        assert!(
            (data[2] - 0.5).abs() < 1e-3,
            "expected ~0.5, got {}",
            data[2]
        );
        assert!((data[3] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn apply_fade_range_ramps_from_zero_to_unity_on_fade_in() {
        let mut data = vec![1.0; 4];
        apply_fade_range(&mut data, 1, 0, 4, FadeDirection::In);
        assert_eq!(data[0], 0.0, "fade-in should start at silence");
        assert!(
            data[1] < data[2] && data[2] < data[3],
            "should ramp up monotonically: {data:?}"
        );
    }

    #[test]
    fn insert_silence_lengthens_the_buffer_at_the_given_point() {
        let mut data = vec![1.0, 2.0];
        insert_silence(&mut data, 1, 1, 2);
        assert_eq!(data, vec![1.0, 0.0, 0.0, 2.0]);
    }

    #[test]
    fn region_edits_clamp_out_of_range_input_instead_of_panicking() {
        let mut data = vec![1.0, 2.0, 3.0];
        delete_range(&mut data, 1, 5, 10); // fully out of range -> no-op
        assert_eq!(data, vec![1.0, 2.0, 3.0]);
        silence_range(&mut data, 1, 2, 100); // clamps the end
        assert_eq!(data, vec![1.0, 2.0, 0.0]);
    }

    // --- SampleEdits: reverse / swap stereo -------------------------------

    #[test]
    fn reverse_reads_the_buffer_backwards() {
        let mut asset = mono_asset(&[0.0, 1.0, 2.0, 3.0], 1000);
        asset.edits.reverse = true;
        let got: Vec<f32> = (0..4).map(|i| asset.read_edited(0, i)).collect();
        assert_eq!(got, vec![3.0, 2.0, 1.0, 0.0]);
    }

    #[test]
    fn swap_stereo_swaps_channel_indices() {
        // Interleaved stereo: L=[10,20], R=[-10,-20].
        let mut asset = SampleAsset::new(2, 1000, vec![10.0, -10.0, 20.0, -20.0]);
        assert_eq!(asset.read_edited(0, 0), 10.0);
        assert_eq!(asset.read_edited(1, 0), -10.0);
        asset.edits.swap_stereo = true;
        assert_eq!(asset.read_edited(0, 0), -10.0);
        assert_eq!(asset.read_edited(1, 0), 10.0);
    }

    #[test]
    fn swap_stereo_is_a_no_op_on_mono() {
        let mut asset = mono_asset(&[1.0, 2.0, 3.0], 1000);
        asset.edits.swap_stereo = true;
        assert_eq!(asset.read_edited(0, 1), 2.0);
    }

    #[test]
    fn requesting_channel_1_on_a_mono_asset_duplicates_channel_0() {
        // A mono sample's right channel reads the same stream as channel 0.
        let asset = mono_asset(&[1.0, 2.0, 3.0], 1000);
        for frame in 0..3 {
            assert_eq!(asset.read_edited(1, frame), asset.read_edited(0, frame));
        }
    }

    #[test]
    fn out_of_range_reads_are_silent() {
        let asset = mono_asset(&[1.0, 2.0, 3.0], 1000);
        assert_eq!(asset.read_edited(0, -1), 0.0);
        assert_eq!(asset.read_edited(0, 100), 0.0);
    }

    // --- SampleEdits: DC offset removal ------------------------------------

    #[test]
    fn dc_offset_is_measured_as_exact_mean_and_removed() {
        let mut asset = mono_asset(&[1.0, 3.0, 5.0, 1.0], 1000); // mean == 2.5
        asset.set_edits(SampleEdits {
            remove_dc_offset: true,
            ..Default::default()
        });
        assert_eq!(asset.measures().mean, (2.5, 2.5));
        let got: Vec<f32> = (0..4).map(|i| asset.read_edited(0, i)).collect();
        assert_eq!(got, vec![-1.5, 0.5, 2.5, -1.5]);
    }

    #[test]
    fn dc_offset_cache_is_independent_of_reverse_and_swap() {
        // The per-channel mean doesn't change with reverse/swap.
        let mut asset = SampleAsset::new(2, 1000, vec![1.0, 5.0, 3.0, 7.0]); // ch0 mean=2, ch1 mean=6
        asset.set_edits(SampleEdits {
            remove_dc_offset: true,
            reverse: true,
            ..Default::default()
        });
        assert_eq!(asset.measures().mean, (2.0, 6.0));
    }

    // --- SampleEdits: normalize ---------------------------------------------

    fn normalized(mode: NormalizeMode) -> SampleEdits {
        SampleEdits {
            normalize: Some(mode),
            ..Default::default()
        }
    }

    #[test]
    fn peak_normalize_scales_to_target_dbfs() {
        let mut asset = mono_asset(&[0.25, -0.5, 0.4], 1000); // peak = 0.5
        asset.set_edits(normalized(NormalizeMode::Peak));
        // -0.1 dBFS is an amplitude of 0.98855.
        assert!((asset.normalize_gain.unwrap() - 2.0 * 0.98855).abs() < 1e-4);
        assert!((asset.read_edited(0, 1) - -0.98855).abs() < 1e-4);
    }

    #[test]
    fn rms_normalize_scales_to_target_rms() {
        // Constant-amplitude signal: RMS == the amplitude itself.
        let mut asset = mono_asset(&[0.1, -0.1, 0.1, -0.1], 1000);
        asset.set_edits(normalized(NormalizeMode::Rms));
        // -18 dBFS is an amplitude of 0.12589.
        assert!((asset.normalize_gain.unwrap() - 1.2589).abs() < 1e-3);
    }

    #[test]
    fn normalize_of_silence_does_not_blow_up_gain() {
        let mut asset = mono_asset(&[0.0, 0.0, 0.0], 1000);
        asset.set_edits(normalized(NormalizeMode::Peak));
        assert_eq!(asset.normalize_gain, Some(1.0));
    }

    #[test]
    fn normalize_is_computed_after_dc_removal() {
        // Peak normalizing must target the DC-removed peak (gain ~1.0), not
        // the raw peak.
        let mut asset = mono_asset(&[1.0, 2.0, 3.0], 1000); // mean = 2.0
        asset.set_edits(SampleEdits {
            remove_dc_offset: true,
            ..normalized(NormalizeMode::Peak)
        });
        assert!((asset.normalize_gain.unwrap() - 0.98855).abs() < 1e-3);
    }

    #[test]
    fn reset_edits_restores_original_reads() {
        let mut asset = mono_asset(&[1.0, 2.0, 4.0], 1000);
        asset.set_edits(SampleEdits {
            reverse: true,
            remove_dc_offset: true,
            ..Default::default()
        });
        assert_ne!(asset.read_edited(0, 0), 1.0);
        asset.reset_edits();
        assert_eq!(asset.read_edited(0, 0), 1.0);
        assert_eq!(asset.read_edited(0, 2), 4.0);
    }

    // --- zero-crossing snap --------------------------------------------------

    #[test]
    fn snap_to_zero_crossing_finds_a_sign_change() {
        let asset = mono_asset(&[1.0, 1.0, 1.0, -1.0, -1.0], 1000);
        // Starting at index 1 (no crossing there), the nearest crossing
        // is between index 2 (1.0) and 3 (-1.0) — snaps to 3.
        assert_eq!(snap_to_zero_crossing(&asset, 0, 1, 5), 3);
    }

    #[test]
    fn snap_to_zero_crossing_returns_from_unchanged_if_already_a_crossing() {
        let asset = mono_asset(&[1.0, -1.0, 1.0], 1000);
        assert_eq!(snap_to_zero_crossing(&asset, 0, 1, 5), 1);
    }

    #[test]
    fn snap_to_zero_crossing_returns_from_unchanged_if_none_in_range() {
        let asset = mono_asset(&[1.0, 1.0, 1.0, 1.0, 1.0], 1000);
        assert_eq!(snap_to_zero_crossing(&asset, 0, 2, 1), 2);
    }

    #[test]
    fn a_backward_search_never_returns_a_later_frame() {
        // Crossings at 3 and 8; from 6 the nearest is 8, but backward finds 3.
        let samples = [1.0, 1.0, 1.0, -1.0, -1.0, -1.0, -1.0, -1.0, 1.0, 1.0];
        let back = |from, window| {
            zero_crossing_near(&samples, 0.0, from, window, CrossingSearch::Backward)
        };
        assert_eq!(back(6, 5), 3);
        assert_eq!(
            zero_crossing_near(&samples, 0.0, 6, 5, CrossingSearch::Outward),
            8
        );
        let mut seed = 3u32;
        let noise: Vec<f32> = (0..2000)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed >> 8) as f32 / (1u32 << 23) as f32 - 1.0
            })
            .collect();
        for from in (0..2100).step_by(7) {
            let found = zero_crossing_near(&noise, 0.0, from, 144, CrossingSearch::Backward);
            assert!(found <= from, "{found} after {from}");
        }
    }

    #[test]
    fn no_crossing_inside_the_window_leaves_the_point_where_it_is() {
        let samples = [1.0, -1.0, -1.0, -1.0, -1.0, -1.0];
        // The crossing at 1 is four frames back from 5.
        let back = |window| zero_crossing_near(&samples, 0.0, 5, window, CrossingSearch::Backward);
        assert_eq!(back(3), 5);
        assert_eq!(back(4), 1);
        assert_eq!(back(0), 5);
    }

    #[test]
    fn the_dc_offset_is_removed_before_the_search() {
        // A wave around 0.5: no crossing of zero, but crossings of its offset.
        let samples = [0.8, 0.8, 0.2, 0.2, 0.8];
        let back = |dc| zero_crossing_near(&samples, dc, 4, 4, CrossingSearch::Backward);
        assert_eq!(back(0.0), 4);
        assert_eq!(back(0.5), 4, "4 itself crosses the offset");
        assert_eq!(
            zero_crossing_near(&samples, 0.5, 3, 4, CrossingSearch::Backward),
            2
        );
    }

    // --- equal-power crossfade -----------------------------------------------

    #[test]
    fn equal_power_crossfade_gains_sum_to_constant_power() {
        for i in 0..=10 {
            let t = i as f32 / 10.0;
            let (a, b) = equal_power_crossfade_gains(t);
            assert!((a * a + b * b - 1.0).abs() < 1e-5, "t={t} a={a} b={b}");
        }
    }

    #[test]
    fn equal_power_crossfade_gains_at_endpoints() {
        let (a0, b0) = equal_power_crossfade_gains(0.0);
        assert!((a0 - 1.0).abs() < 1e-5 && b0.abs() < 1e-5);
        let (a1, b1) = equal_power_crossfade_gains(1.0);
        assert!(a1.abs() < 1e-5 && (b1 - 1.0).abs() < 1e-5);
    }

    // --- LoopedSampleSource: Forward -----------------------------------------

    #[test]
    fn forward_loop_plays_prelude_once_then_wraps() {
        let asset = mono_asset(&[9.0, 10.0, 11.0, 12.0, 13.0], 1000); // prelude [0,2), loop [2,5)
        let source = LoopedSampleSource {
            asset: &asset,
            channel: 0,
            loop_settings: LoopSettings {
                mode: LoopMode::Forward,
                start: 2,
                end: 5,
                crossfade_len: 0,
                play_end: usize::MAX,
            },
        };
        let got: Vec<f32> = (0..9).map(|i| source.read(i, None)).collect();
        // 0,1 = prelude; 2,3,4 = first loop pass; 2,3,4 = second pass; 2 = third pass start
        assert_eq!(
            got,
            vec![9.0, 10.0, 11.0, 12.0, 13.0, 11.0, 12.0, 13.0, 11.0]
        );
    }

    #[test]
    fn forward_loop_never_finishes_on_length() {
        let asset = mono_asset(&[1.0], 1000);
        let source = LoopedSampleSource {
            asset: &asset,
            channel: 0,
            loop_settings: LoopSettings {
                mode: LoopMode::Forward,
                start: 0,
                end: 1,
                crossfade_len: 0,
                play_end: usize::MAX,
            },
        };
        assert_eq!(source.len(), i64::MAX as usize);
    }

    /// Two sines that never repeat over a loop, so a hard wrap is a step.
    fn two_sines() -> SampleAsset {
        let data: Vec<f32> = (0..4000)
            .map(|n| {
                let n = n as f32;
                (n * 0.1337).sin() * 0.6 + (n * 0.4711 + 1.0).sin() * 0.3
            })
            .collect();
        mono_asset(&data, 48_000)
    }

    fn sine_loop(
        asset: &SampleAsset,
        mode: LoopMode,
        start: usize,
        fade: usize,
    ) -> LoopedSampleSource<'_> {
        LoopedSampleSource {
            asset,
            channel: 0,
            loop_settings: LoopSettings {
                mode,
                start,
                end: start + 1500,
                crossfade_len: fade,
                play_end: usize::MAX,
            },
        }
    }

    fn largest_step(samples: impl Iterator<Item = f32>) -> f32 {
        let samples: Vec<f32> = samples.collect();
        samples
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f32::max)
    }

    #[test]
    fn a_crossfade_leaves_no_step_in_any_loop_mode() {
        let asset = two_sines();
        let plain = largest_step((0..4000).map(|i| asset.read_edited(0, i)));
        for mode in [
            LoopMode::Forward,
            LoopMode::PingPong,
            LoopMode::UntilRelease,
        ] {
            for fade in [200, 600] {
                let source = sine_loop(&asset, mode, 1000, fade);
                let step = largest_step((1200..1200 + 4 * 1500).map(|i| source.read(i, None)));
                assert!(
                    step <= 1.3 * plain,
                    "{mode:?} fade {fade}: {step} vs {plain}"
                );
            }
        }
        let hard = sine_loop(&asset, LoopMode::Forward, 1000, 0);
        let step = largest_step((1200..1200 + 4 * 1500).map(|i| hard.read(i, None)));
        assert!(
            step > 1.3 * plain,
            "a hard wrap has a step: {step} vs {plain}"
        );
    }

    #[test]
    fn the_fade_keeps_the_loops_period_and_is_limited_by_the_sound_before_loop_start() {
        let asset = two_sines();
        let source = sine_loop(&asset, LoopMode::Forward, 1000, 400);
        for i in 2600..2700 {
            assert_eq!(source.read(i, None), source.read(i + 1500, None));
        }
        let near_start = sine_loop(&asset, LoopMode::Forward, 50, 400);
        assert_eq!(near_start.loop_settings.fade_len(), 50);
        // Ping-Pong reaches only as far past the loop end as Play End allows.
        let cut = LoopSettings {
            play_end: 2510,
            ..source.loop_settings
        };
        assert_eq!(cut.turn_halves(4000), (200, 10));
        let at_zero = sine_loop(&asset, LoopMode::Forward, 0, 400);
        let none = sine_loop(&asset, LoopMode::Forward, 0, 0);
        for i in 0..4000 {
            assert_eq!(at_zero.read(i, None), none.read(i, None));
        }
    }

    #[test]
    fn a_ping_pong_turn_holds_the_level() {
        let asset = two_sines();
        let rms = |source: &LoopedSampleSource| {
            let sum: f32 = (1000..1000 + 3000)
                .map(|i| source.read(i, None).powi(2))
                .sum();
            (sum / 3000.0).sqrt()
        };
        let plain = rms(&sine_loop(&asset, LoopMode::PingPong, 1000, 0));
        let blended = rms(&sine_loop(&asset, LoopMode::PingPong, 1000, 600));
        assert!(
            (20.0 * (blended / plain).log10()).abs() < 1.0,
            "{blended} vs {plain}"
        );
        // The blend is really there, and mirror-symmetric about the turn at the last frame.
        let fade = sine_loop(&asset, LoopMode::PingPong, 1000, 600);
        let hard = sine_loop(&asset, LoopMode::PingPong, 1000, 0);
        assert_ne!(fade.read(2497, None), hard.read(2497, None));
        assert_eq!(fade.read(2499, None), hard.read(2499, None));
        assert_eq!(fade.read(2479, None), fade.read(2519, None));
    }

    #[test]
    fn a_ping_pong_turn_on_a_zero_crossing_keeps_the_level_of_a_steady_tone() {
        // A sine of period 40 with both turns on a zero crossing, where inside and outside
        // audio are opposite and a plain mix of them would cancel.
        let tone: Vec<f32> = (0..4000).map(|n| (n as f32 * 0.157_079_63).sin()).collect();
        let asset = mono_asset(&tone, 48_000);
        let mut source = sine_loop(&asset, LoopMode::PingPong, 1000, 400);
        source.loop_settings.end = 2501;
        // The window around the last frame's turn, the half-width 200 each side.
        let sum: f32 = (2300..2700).map(|i| source.read(i, None).powi(2)).sum();
        let db = 10.0 * (sum / 400.0 / 0.5).log10();
        assert!(db.abs() < 3.0, "{db} dB against the plain tone");
    }

    #[test]
    fn a_release_inside_the_fade_does_not_step() {
        let asset = two_sines();
        let plain = largest_step((0..4000).map(|i| asset.read_edited(0, i)));
        let source = sine_loop(&asset, LoopMode::UntilRelease, 1000, 400);
        // Let go 300 to 1 frames before the loop end, inside the 400 of the fade.
        for left in [300, 200, 50, 10, 1] {
            let anchor = 1000 + 1500 - left;
            let heard = (anchor - 300..anchor + 600)
                .map(|i| source.read(i, (i >= anchor).then_some(anchor)));
            assert!(largest_step(heard) <= 1.3 * plain, "{left} left");
        }
    }

    // --- LoopedSampleSource: PingPong -----------------------------------------

    #[test]
    fn pingpong_loop_reverses_direction_at_boundaries() {
        let asset = mono_asset(&[0.0, 1.0, 2.0, 3.0], 1000); // loop [0,4)
        let source = LoopedSampleSource {
            asset: &asset,
            channel: 0,
            loop_settings: LoopSettings {
                mode: LoopMode::PingPong,
                start: 0,
                end: 4,
                crossfade_len: 0,
                play_end: usize::MAX,
            },
        };
        let got: Vec<f32> = (0..12).map(|i| source.read(i, None)).collect();
        // Forward 0,1,2,3 then back 2,1,0 then forward 1,2,3 then back 2,1,0
        assert_eq!(
            got,
            vec![0.0, 1.0, 2.0, 3.0, 2.0, 1.0, 0.0, 1.0, 2.0, 3.0, 2.0, 1.0]
        );
    }

    // --- LoopedSampleSource: UntilRelease --------------------------------------

    #[test]
    fn until_release_loops_while_held_then_plays_the_tail() {
        // Loop region [0,3) = [10,20,30]; natural tail after it = [40,50].
        let asset = mono_asset(&[10.0, 20.0, 30.0, 40.0, 50.0], 1000);
        let ls = LoopSettings {
            mode: LoopMode::UntilRelease,
            start: 0,
            end: 3,
            crossfade_len: 0,
            play_end: usize::MAX,
        };
        let source = LoopedSampleSource {
            asset: &asset,
            channel: 0,
            loop_settings: ls,
        };

        // Held: keeps looping [10,20,30] indefinitely.
        let held: Vec<f32> = (0..7).map(|i| source.read(i, None)).collect();
        assert_eq!(held, vec![10.0, 20.0, 30.0, 10.0, 20.0, 30.0, 10.0]);

        // Released right at raw index 7 (wraps to loop-position 1, i.e.
        // "20"): should continue linearly from there into the tail.
        let anchor = 7i64;
        let after: Vec<f32> = (7..12).map(|i| source.read(i, Some(anchor))).collect();
        // index7->wrapped 1 (20), 8->2 (30), 9->3 (40, the real tail),
        // 10->4 (50), 11-> past the real end -> silence.
        assert_eq!(after, vec![20.0, 30.0, 40.0, 50.0, 0.0]);
    }

    // --- wrapped_index: what a GUI playhead marker would read ------------------

    #[test]
    fn wrapped_index_matches_forward_loop_reads() {
        let asset = mono_asset(&[9.0, 10.0, 11.0, 12.0, 13.0], 1000);
        let source = LoopedSampleSource {
            asset: &asset,
            channel: 0,
            loop_settings: LoopSettings {
                mode: LoopMode::Forward,
                start: 2,
                end: 5,
                crossfade_len: 0,
                play_end: usize::MAX,
            },
        };
        for i in 0..9 {
            assert_eq!(
                source.wrapped_index(i, None),
                source.wrap_forward(i),
                "i={i}"
            );
        }
    }

    #[test]
    fn wrapped_index_matches_pingpong_reads() {
        let asset = mono_asset(&[0.0, 1.0, 2.0, 3.0], 1000);
        let source = LoopedSampleSource {
            asset: &asset,
            channel: 0,
            loop_settings: LoopSettings {
                mode: LoopMode::PingPong,
                start: 0,
                end: 4,
                crossfade_len: 0,
                play_end: usize::MAX,
            },
        };
        let expected_values = [0.0, 1.0, 2.0, 3.0, 2.0, 1.0, 0.0, 1.0, 2.0, 3.0, 2.0, 1.0];
        for (i, &expected) in expected_values.iter().enumerate() {
            let idx = source.wrapped_index(i as i64, None);
            assert_eq!(asset.read_edited(0, idx), expected, "i={i}");
        }
    }

    #[test]
    fn wrapped_index_continues_linearly_after_release_in_until_release_mode() {
        let asset = mono_asset(&[10.0, 20.0, 30.0, 40.0, 50.0], 1000);
        let source = LoopedSampleSource {
            asset: &asset,
            channel: 0,
            loop_settings: LoopSettings {
                mode: LoopMode::UntilRelease,
                start: 0,
                end: 3,
                crossfade_len: 0,
                play_end: usize::MAX,
            },
        };
        let anchor = 7i64;
        let indices: Vec<i64> = (7..12)
            .map(|i| source.wrapped_index(i, Some(anchor)))
            .collect();
        assert_eq!(indices, vec![1, 2, 3, 4, 5]);
    }

    // --- End-to-end through resampling::VoicePool ------------------------------

    #[test]
    fn voice_pool_plays_a_forward_loop_indefinitely_while_held() {
        let asset = mono_asset(&[1.0, 2.0, 3.0, 4.0], 1000.0 as u32);
        let ls = LoopSettings {
            mode: LoopMode::Forward,
            start: 0,
            end: 4,
            crossfade_len: 0,
            play_end: usize::MAX,
        };
        let source = LoopedSampleSource {
            asset: &asset,
            channel: 0,
            loop_settings: ls,
        };

        let mut pool = VoicePool::new(1, 1000.0);
        let sustained = AdsrParams {
            delay_secs: 0.0,
            fall: resampling::Fall::Linear,
            attack_secs: 0.0,
            decay_secs: 0.0,
            sustain_level: 1.0,
            release_secs: 0.0,
            ..Default::default()
        };
        pool.note_on(60, 0, 1.0, sustained, 1.0);
        let mut out = vec![0.0f32; 100];
        pool.render(&source, InterpolationQuality::None, &mut out);
        assert_eq!(
            pool.active_voice_count(),
            1,
            "a held, looping voice should never finish on its own"
        );
        // Every rendered sample should be one of the loop's own values.
        assert!(
            out.iter().all(|&v| [1.0, 2.0, 3.0, 4.0].contains(&v)),
            "{out:?}"
        );
    }

    // --- MarkerSet and Play End ------------------------------------------------

    fn markers(ps: f32, pe: f32, ls: f32, le: f32) -> MarkerSet {
        MarkerSet {
            play_start: ps,
            play_end: pe,
            loop_start: ls,
            loop_end: le,
        }
    }

    #[test]
    fn marker_set_clamps_the_loop_inside_the_play_region() {
        let m = markers(0.25, 0.75, 0.0, 1.0).clamped(1000);
        assert_eq!((m.play_start, m.play_end), (0.25, 0.75));
        assert_eq!((m.loop_start, m.loop_end), (0.25, 0.75));
        let (play, (ls, le)) = markers(0.25, 0.75, 0.9, 0.95).regions(1000);
        assert_eq!((play.start, play.end), (250, 750));
        assert!(250 <= ls && ls < le && le <= 750);
    }

    #[test]
    fn marker_set_keeps_a_frame_between_each_pair() {
        for m in [
            markers(0.5, 0.5, 0.5, 0.5),
            markers(1.0, 0.0, 1.0, 0.0),
            markers(0.3, 0.9, 0.6, 0.6),
            markers(-3.0, 7.0, 2.0, -2.0),
        ] {
            let (play, (ls, le)) = m.regions(100);
            assert!(play.start < play.end, "{m:?}");
            assert!(play.start <= ls && ls < le && le <= play.end, "{m:?}");
        }
    }

    #[test]
    fn a_nan_marker_takes_its_default() {
        let m = markers(f32::NAN, f32::NAN, f32::NAN, f32::NAN).clamped(100);
        assert_eq!(m, markers(0.0, 1.0, 0.0, 1.0));
    }

    #[test]
    fn loop_off_ends_at_play_end() {
        let asset = mono_asset(&[1.0, 2.0, 3.0, 4.0, 5.0], 1000);
        let source = LoopedSampleSource {
            asset: &asset,
            channel: 0,
            loop_settings: LoopSettings {
                play_end: 3,
                ..LoopSettings::default()
            },
        };
        assert_eq!(source.len(), 3);
        let got: Vec<f32> = (0..5).map(|i| source.read(i, None)).collect();
        assert_eq!(got, vec![1.0, 2.0, 3.0, 0.0, 0.0]);
    }

    #[test]
    fn until_release_after_release_stops_at_play_end() {
        let asset = mono_asset(&[10.0, 20.0, 30.0, 40.0, 50.0], 1000);
        let source = LoopedSampleSource {
            asset: &asset,
            channel: 0,
            loop_settings: LoopSettings {
                mode: LoopMode::UntilRelease,
                start: 0,
                end: 3,
                crossfade_len: 0,
                play_end: 4,
            },
        };
        let after: Vec<f32> = (7..12).map(|i| source.read(i, Some(7))).collect();
        assert_eq!(after, vec![20.0, 30.0, 40.0, 0.0, 0.0]);
    }

    #[test]
    fn with_play_end_at_the_end_every_loop_mode_reads_as_before() {
        let samples: Vec<f32> = (0..40).map(|i| (i as f32 * 0.37).sin()).collect();
        let asset = mono_asset(&samples, 1000);
        for mode in [
            LoopMode::Off,
            LoopMode::Forward,
            LoopMode::PingPong,
            LoopMode::UntilRelease,
        ] {
            let base = LoopSettings {
                mode,
                start: 10,
                end: 30,
                crossfade_len: 4,
                play_end: usize::MAX,
            };
            let explicit = LoopSettings {
                play_end: 40,
                ..base
            };
            let a = LoopedSampleSource {
                asset: &asset,
                channel: 0,
                loop_settings: base,
            };
            let b = LoopedSampleSource {
                asset: &asset,
                channel: 0,
                loop_settings: explicit,
            };
            for i in 0..300 {
                for anchor in [None, Some(95)] {
                    assert_eq!(a.read(i, anchor), b.read(i, anchor), "{mode:?} {i}");
                }
                if mode == LoopMode::Off {
                    assert_eq!(a.read(i, None), asset.read_edited(0, i));
                }
            }
            assert_eq!(a.len(), b.len());
        }
    }
}
