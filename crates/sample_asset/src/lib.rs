//! `SampleAsset` and its non-destructive edit stack (phase 2), plus
//! loop points and crossfade looping (phase 3) — `plans/G.BetterSampler.md`.
//! This is the "shared core" that document's intro describes: not the
//! Sampler's own internal format, but the representation any
//! loaded-or-recorded audio asset in Slimphony uses, so a future
//! Recorder (section 8 of that plan) gets it for free.
//!
//! Layered bottom-up:
//! - [`SampleAsset`] — `channels`/`sample_rate`/raw interleaved `data`,
//!   kept forever untouched, plus [`SampleEdits`] applied at *read*
//!   time via [`SampleAsset::read_edited`] (never baked into `data`).
//! - [`LoopSettings`]/[`LoopMode`] + [`LoopedSampleSource`] — wraps a
//!   `SampleAsset` with loop-point wrapping and crossfade blending,
//!   implementing `resampling::PlaybackSource` so it plugs directly
//!   into `resampling::Voice`/`VoicePool` without that crate needing to
//!   know anything about loops or edits at all.
//! - [`snap_to_zero_crossing`] — the loop-point-editor quick action from
//!   section 4.

use resampling::PlaybackSource;

/// Which offline measurement `SampleEdits::normalize`'s cached gain
/// targets — see `plans/G.BetterSampler.md` section 3.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NormalizeMode {
    /// Scale so the loudest sample hits `target_dbfs` (a negative
    /// number, e.g. `-0.1` to stay just under full scale).
    Peak { target_dbfs: f32 },
    /// Scale so the RMS level hits `target_dbfs` — loudness-matching
    /// across a library of samples, which peak normalize alone can't
    /// achieve (peak level and perceived loudness aren't the same
    /// thing).
    Rms { target_dbfs: f32 },
}

/// Non-destructive edit metadata for a [`SampleAsset`] — every field
/// here is applied at read time by [`SampleAsset::read_edited`], never
/// baked into the asset's own `data`. Plain, directly-mutable fields
/// (matching `plans/G.BetterSampler.md` section 3's own struct shape,
/// e.g. for a GUI toggle to flip `reverse` directly) — call
/// [`SampleAsset::recompute_caches`] after changing anything here so
/// `dc_offset`/`normalize_gain` stay consistent with the new settings;
/// `reverse`/`swap_stereo` need no recompute (they're pure reindexing),
/// but it's harmless to call it after any edit unconditionally.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SampleEdits {
    pub reverse: bool,
    /// No-op if the asset is mono.
    pub swap_stereo: bool,
    pub remove_dc_offset: bool,
    /// Cached per-channel mean, measured once over the *raw* (channel 0,
    /// channel 1) data — reversing or swapping channels doesn't change
    /// either channel's own mean, so this stays valid across those two
    /// toggles without needing to be recomputed for them specifically.
    pub dc_offset: Option<(f32, f32)>,
    pub normalize: Option<NormalizeMode>,
    /// Cached gain for `normalize`, measured over the reverse/swap/DC-
    /// corrected (but not yet normalized) signal — see
    /// [`SampleAsset::recompute_caches`].
    pub normalize_gain: Option<f32>,
}

fn db_to_linear(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// A loaded-or-recorded audio asset: raw interleaved `data` at its own
/// native `sample_rate`, kept forever untouched, plus a non-destructive
/// [`SampleEdits`] stack applied at read time. See
/// `plans/G.BetterSampler.md` section 1.
#[derive(Clone, Debug)]
pub struct SampleAsset {
    pub channels: u16,
    pub sample_rate: u32,
    /// Interleaved, e.g. `[L0, R0, L1, R1, ...]` for stereo. Never
    /// mutated after construction — every edit in [`SampleEdits`] reads
    /// through this without ever writing back into it.
    data: Vec<f32>,
    pub edits: SampleEdits,
}

impl SampleAsset {
    pub fn new(channels: u16, sample_rate: u32, data: Vec<f32>) -> Self {
        Self {
            channels,
            sample_rate,
            data,
            edits: SampleEdits::default(),
        }
    }

    /// The number of frames (one frame == one sample per channel) —
    /// `data.len() / channels`. `0` if `channels == 0` (a degenerate
    /// asset with no data).
    pub fn frame_count(&self) -> usize {
        if self.channels == 0 {
            0
        } else {
            self.data.len() / self.channels as usize
        }
    }

    /// Read-only access to the untouched raw interleaved data — for
    /// callers building their own `PlaybackSource` (e.g. a future
    /// Recorder's live-monitoring path) that need the original signal
    /// directly rather than through [`Self::read_edited`].
    pub fn raw_data(&self) -> &[f32] {
        &self.data
    }

    /// Resets every entry in [`SampleEdits`] back to its default (no
    /// edits at all) — the "reset to original" affordance
    /// `plans/G.BetterSampler.md` section 3 requires the UI to expose.
    pub fn reset_edits(&mut self) {
        self.edits = SampleEdits::default();
    }

    /// Recomputes `edits.dc_offset`/`edits.normalize_gain` from the
    /// rest of `edits`' current settings — the one place the "compute
    /// once, cache it" contract from section 3 is implemented. Callers
    /// must call this after directly mutating `self.edits` (a GUI
    /// toggle, loading saved project state, ...); kept separate from
    /// field mutation itself so toggling `reverse`/`swap_stereo` (which
    /// need no cache) doesn't pay for a whole-buffer scan.
    pub fn recompute_caches(&mut self) {
        self.edits.dc_offset = if self.edits.remove_dc_offset {
            Some(self.measure_dc_offset())
        } else {
            None
        };
        self.edits.normalize_gain = self
            .edits
            .normalize
            .map(|mode| self.compute_normalize_gain(mode));
    }

    /// Mean sample value per channel (up to stereo — `plans/
    /// G.BetterSampler.md` section 3's own `dc_offset: Option<(f32,
    /// f32)>` shape), measured once over the whole *raw* buffer. An
    /// offline, one-shot measurement, not a running filter — the right
    /// tool for static, already-fully-available audio data (a running
    /// high-pass filter would introduce its own transient/edge
    /// artifacts on a short buffer that a plain mean subtraction
    /// doesn't).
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

    /// The signal as of every edit *except* normalize — reverse, swap
    /// stereo, and (if enabled) DC removal — at frame `frame`, channel
    /// `channel`. Out-of-range frames read as silence, same contract as
    /// [`resampling::PlaybackSource::read`] (this is exactly what a
    /// non-looping [`LoopedSampleSource`] delegates straight to).
    fn effective_before_normalize(&self, channel: usize, frame: i64) -> f32 {
        let n = self.frame_count() as i64;
        if frame < 0 || frame >= n || self.channels == 0 {
            return 0.0;
        }
        // A mono asset has only one real channel — a caller asking for
        // "channel 1" (e.g. a stereo output port's right channel, fed by
        // a mono sample) should read the same data channel 0 does, not
        // an out-of-range/shifted index into the interleaved buffer.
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
            if let Some(offset) = self.edits.dc_offset {
                v -= if src_channel == 0 { offset.0 } else { offset.1 };
            }
        }
        v
    }

    /// The fully edit-applied sample at frame `frame`, channel
    /// `channel` — reverse, swap stereo, DC removal, and normalize, in
    /// that order, all read from `self.edits` with **zero allocation
    /// and no whole-buffer scan** (safe to call from a real-time audio
    /// thread; the only whole-buffer work — measuring DC offset,
    /// computing normalize gain — happens once in
    /// [`Self::recompute_caches`], off the audio thread). Out-of-range
    /// frames read as silence.
    pub fn read_edited(&self, channel: usize, frame: i64) -> f32 {
        let v = self.effective_before_normalize(channel, frame);
        match self.edits.normalize_gain {
            Some(gain) => v * gain,
            None => v,
        }
    }

    /// Computes the gain `mode` implies, measured over
    /// [`Self::effective_before_normalize`] (i.e. after reverse/swap/DC
    /// removal, before normalize itself — normalizing the signal the
    /// user will actually hear with every *other* edit applied, not the
    /// raw file). A silent (or all-but-silent) signal returns unity gain
    /// rather than dividing by (near) zero and producing a huge,
    /// meaningless gain.
    fn compute_normalize_gain(&self, mode: NormalizeMode) -> f32 {
        let n = self.frame_count() as i64;
        let channels = self.channels as usize;
        if n == 0 || channels == 0 {
            return 1.0;
        }
        match mode {
            NormalizeMode::Peak { target_dbfs } => {
                let mut peak = 0.0f32;
                for frame in 0..n {
                    for ch in 0..channels {
                        peak = peak.max(self.effective_before_normalize(ch, frame).abs());
                    }
                }
                if peak < 1e-9 {
                    1.0
                } else {
                    db_to_linear(target_dbfs) / peak
                }
            }
            NormalizeMode::Rms { target_dbfs } => {
                let mut sum_sq = 0.0f64;
                let mut count = 0u64;
                for frame in 0..n {
                    for ch in 0..channels {
                        let v = self.effective_before_normalize(ch, frame) as f64;
                        sum_sq += v * v;
                        count += 1;
                    }
                }
                let rms = if count > 0 {
                    (sum_sq / count as f64).sqrt() as f32
                } else {
                    0.0
                };
                if rms < 1e-9 {
                    1.0
                } else {
                    db_to_linear(target_dbfs) / rms
                }
            }
        }
    }
}

/// A non-looping [`SampleAsset`] channel is itself a valid
/// [`PlaybackSource`] — the plain, `LoopMode::Off` case, with no extra
/// wrapper needed. `crates/resampling`'s tests use raw `&[f32]`
/// directly for this same purpose; this impl is what a real Sampler
/// voice reads through once edits (but not looping) matter.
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

/// See `plans/G.BetterSampler.md` section 4.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoopMode {
    Off,
    /// Loops `[start, end)` indefinitely, regardless of note-on/off —
    /// the voice's own amplitude envelope release is what ends the
    /// note, not the loop itself.
    Forward,
    /// Like `Forward`, but reverses direction at each boundary instead
    /// of jumping — often forgiving enough on its own that it doesn't
    /// need a crossfade (not applied by [`LoopedSampleSource`] for this
    /// mode in this pass; a future refinement per the plan's own
    /// "can still benefit from a short crossfade if not symmetric").
    PingPong,
    /// Loops `[start, end)` only while the note is held; once released,
    /// stops wrapping and continues linearly into whatever material
    /// follows `end` (the natural decay/release tail), if any.
    UntilRelease,
}

/// See `plans/G.BetterSampler.md` section 4. `start`/`end` are frame
/// indices into the (edit-applied) asset; `crossfade_len` is in frames,
/// `0` meaning no crossfade.
#[derive(Clone, Copy, Debug)]
pub struct LoopSettings {
    pub mode: LoopMode,
    pub start: usize,
    pub end: usize,
    pub crossfade_len: usize,
}

impl Default for LoopSettings {
    fn default() -> Self {
        Self {
            mode: LoopMode::Off,
            start: 0,
            end: 0,
            crossfade_len: 0,
        }
    }
}

/// Equal-power (constant-power) crossfade gains for fade position `t`
/// (clamped to `0.0..=1.0`; `0.0` = fully the outgoing signal, `1.0` =
/// fully the incoming one): `(cos(t*pi/2), sin(t*pi/2))`, which sum to
/// constant *power* (`cos^2 + sin^2 == 1`) rather than constant
/// amplitude — a linear crossfade of two correlated/similar signals
/// (which loop boundaries usually are) can dip in perceived loudness
/// mid-transition; this doesn't. `plans/G.BetterSampler.md` section 4.
pub fn equal_power_crossfade_gains(t: f32) -> (f32, f32) {
    let angle = t.clamp(0.0, 1.0) * std::f32::consts::FRAC_PI_2;
    (angle.cos(), angle.sin())
}

/// Searches outward from `from` (checking `from`, `from+1`, `from-1`,
/// `from+2`, `from-2`, ... up to `search_radius`) for the nearest frame
/// where consecutive samples on `channel` cross zero (opposite signs,
/// or land exactly on zero), reading through [`SampleAsset::read_edited`]
/// so it snaps to what the user actually sees/hears with current edits
/// applied. Returns `from` unchanged if nothing qualifies within range —
/// `plans/G.BetterSampler.md` section 4's "snap to nearest zero
/// crossing" quick action.
pub fn snap_to_zero_crossing(
    asset: &SampleAsset,
    channel: usize,
    from: usize,
    search_radius: usize,
) -> usize {
    let n = asset.frame_count() as i64;
    let crosses = |i: i64| -> bool {
        // Out-of-range reads are defined as silence (`read_edited`'s own
        // contract), which would otherwise look like a spurious "crosses
        // zero" at every buffer edge — require both taps to be genuinely
        // in range before treating a `0.0` as a real crossing.
        if i - 1 < 0 || i >= n {
            return false;
        }
        let a = asset.read_edited(channel, i - 1);
        let b = asset.read_edited(channel, i);
        a == 0.0 || b == 0.0 || a.signum() != b.signum()
    };
    if crosses(from as i64) {
        return from;
    }
    for r in 1..=search_radius as i64 {
        let hi = from as i64 + r;
        if hi >= 0 && crosses(hi) {
            return hi as usize;
        }
        let lo = from as i64 - r;
        if lo >= 0 && crosses(lo) {
            return lo as usize;
        }
    }
    from
}

/// Wraps a [`SampleAsset`] channel with loop-point wrapping and
/// crossfade blending, implementing [`PlaybackSource`] so it plugs
/// directly into `resampling::Voice`/`VoicePool`. See
/// `plans/G.BetterSampler.md` section 4.
///
/// For `LoopMode::Off`, behaves exactly like [`SampleAssetChannel`].
pub struct LoopedSampleSource<'a> {
    pub asset: &'a SampleAsset,
    pub channel: usize,
    pub loop_settings: LoopSettings,
}

impl LoopedSampleSource<'_> {
    fn loop_len(&self) -> i64 {
        (self.loop_settings.end as i64 - self.loop_settings.start as i64).max(1)
    }

    /// Maps a raw, ever-increasing frame index into `Forward` mode's
    /// actual read position: unchanged before the loop end is ever
    /// reached (so material before/through the loop region plays
    /// through normally on the first pass), then wrapped into
    /// `[start, end)` for every index at or past `end`.
    fn wrap_forward(&self, i: i64) -> i64 {
        let end = self.loop_settings.end as i64;
        if i < end {
            i
        } else {
            self.loop_settings.start as i64
                + (i - self.loop_settings.start as i64).rem_euclid(self.loop_len())
        }
    }

    fn read_forward_looped(&self, i: i64) -> f32 {
        let wrapped = self.wrap_forward(i);
        let ls = &self.loop_settings;
        let crossfade_len = ls.crossfade_len as i64;
        let end = ls.end as i64;
        if crossfade_len > 0 && wrapped >= end - crossfade_len && wrapped < end {
            // Approaching the loop end: blend the natural continuation
            // (the outgoing tail) with the corresponding position just
            // after loop start (the incoming head material this loop is
            // about to jump to) — section 4's primary click-prevention
            // tool, since a hard jump only guarantees matching
            // amplitude at a single instant, not slope/timbre.
            let into_fade = wrapped - (end - crossfade_len);
            let fade_pos = into_fade as f32 / crossfade_len as f32;
            let (gain_out, gain_in) = equal_power_crossfade_gains(fade_pos);
            let outgoing = self.asset.read_edited(self.channel, wrapped);
            let incoming = self
                .asset
                .read_edited(self.channel, ls.start as i64 + into_fade);
            outgoing * gain_out + incoming * gain_in
        } else {
            self.asset.read_edited(self.channel, wrapped)
        }
    }

    /// `n` distinct positions [start, end) form a triangle wave with
    /// period `2*(n-1)` — *not* `2*n`: the turnaround samples (`start`
    /// and `end-1`) each occur once per direction change, not once per
    /// direction *and* an extra repeated instant, or the reflection
    /// plays that boundary sample twice in a row (a brief, audible
    /// "held" duplicate) instead of reversing cleanly through it.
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

    fn read_pingpong_looped(&self, i: i64) -> f32 {
        self.asset.read_edited(self.channel, self.pingpong_index(i))
    }

    /// Resolves a raw, ever-increasing frame index (a voice's own
    /// playhead) to the actual frame index this source currently reads
    /// from, applying this source's own loop wrapping — the same
    /// resolution [`PlaybackSource::read`] uses internally, exposed
    /// separately so a caller that only wants "where is this at" (e.g. a
    /// GUI's waveform playhead marker) doesn't need to read audio to get
    /// it. During a `Forward`-mode crossfade this reports the outgoing
    /// (pre-crossfade) tail position rather than a blend of two indices
    /// — a reasonable simplification for a single visual marker.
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

impl PlaybackSource for LoopedSampleSource<'_> {
    fn len(&self) -> usize {
        match self.loop_settings.mode {
            // A voice reading a looping source never "finishes" from
            // length alone — its own amplitude envelope reaching Idle
            // is what ends it (`resampling::Voice::is_finished`'s other
            // clause). `i64::MAX` avoids ever tripping the length check
            // while still being a safe, non-overflowing `usize`.
            LoopMode::Forward | LoopMode::PingPong | LoopMode::UntilRelease => i64::MAX as usize,
            LoopMode::Off => self.asset.frame_count(),
        }
    }

    fn read(&self, i: i64, release_anchor: Option<i64>) -> f32 {
        match self.loop_settings.mode {
            LoopMode::Off => self.asset.read_edited(self.channel, i),
            LoopMode::Forward => self.read_forward_looped(i),
            LoopMode::PingPong => self.read_pingpong_looped(i),
            LoopMode::UntilRelease => match release_anchor {
                None => self.read_forward_looped(i),
                // Stop wrapping: continue linearly from exactly the
                // wrapped position the voice was at when released, into
                // the sample's natural tail (or silence, once past the
                // asset's real end — `read_edited`'s own out-of-range
                // contract). `wrapped_index` does the same offset
                // arithmetic this branch used to inline directly.
                Some(_) => self
                    .asset
                    .read_edited(self.channel, self.wrapped_index(i, release_anchor)),
            },
        }
    }
}

// ============================================================
// Region-level destructive edits (`plans/I.RecorderAndWaveEditor.md`
// decision 1's simpler, Audacity-style alternative) — pure functions
// over an interleaved buffer, deliberately *not* folded into
// `SampleEdits`'s own non-destructive, read-time-applied model above.
// `SampleEdits` exists for a *live-playback* asset (the Sampler's own
// voices read through it every block, so "always compare against the
// untouched original" matters and none of its ops change frame count).
// A Recorder take is a one-shot "clean up my recording" buffer, never
// played back through a realtime voice while being edited — a plain
// destructive edit plus an in-memory undo stack (`ui/recorder_ui.rs`)
// is simpler and just as correct for that job, and sidesteps the much
// harder problem a non-destructive *length-changing* op list would
// raise (trim/delete/insert-silence all change `frame_count`, which
// `SampleEdits`'s read-time model has no index-remapping story for).
// These are still shared, reusable primitives — not Recorder-specific
// — should anything else ever want the same operations.
// ============================================================

/// Clamps and orders an arbitrary `(start, end)` frame pair against
/// `frame_count`, returning `None` if the resulting range is empty —
/// every region-edit function below starts with this so out-of-range or
/// crossed input never panics on a slice index.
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
    let channels = channels.max(1) as usize;
    let frame_count = data.len() / channels;
    let Some((start, end)) = clamp_range(start, end, frame_count) else {
        return;
    };
    let gain = db_to_linear(gain_db);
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

/// Linear fade across `[start, end)` — `FadeDirection::In` ramps from
/// `0.0` up to unity gain by `end`; `Out` ramps from unity down to
/// `0.0`. A linear (not equal-power) ramp is the right choice here
/// specifically because there's only ever one signal fading against
/// silence, not two overlapping signals the way `equal_power_crossfade_
/// gains` guards against (that function's own doc comment) — a linear
/// fade-to-silence has no "dip in the middle" problem to begin with.
pub fn apply_fade_range(
    data: &mut [f32],
    channels: u16,
    start: usize,
    end: usize,
    direction: FadeDirection,
) {
    let channels = channels.max(1) as usize;
    let frame_count = data.len() / channels;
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
    let channels = channels.max(1) as usize;
    let frame_count = data.len() / channels;
    let Some((start, end)) = clamp_range(start, end, frame_count) else {
        return;
    };
    for s in &mut data[start * channels..end * channels] {
        *s = 0.0;
    }
}

/// Reverses the frame order within `[start, end)` in place — samples
/// outside the range, and each frame's own channel order, are
/// untouched.
pub fn reverse_range(data: &mut [f32], channels: u16, start: usize, end: usize) {
    let channels = channels.max(1) as usize;
    let frame_count = data.len() / channels;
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
    let channels = channels.max(1) as usize;
    let frame_count = data.len() / channels;
    let Some((start, end)) = clamp_range(start, end, frame_count) else {
        return;
    };
    data.drain(start * channels..end * channels);
}

/// Keeps only `[start, end)`, discarding everything before and after —
/// the Recorder's own "Trim to Selection".
pub fn trim_to_range(data: &mut Vec<f32>, channels: u16, start: usize, end: usize) {
    let channels = channels.max(1) as usize;
    let frame_count = data.len() / channels;
    let Some((start, end)) = clamp_range(start, end, frame_count) else {
        data.clear();
        return;
    };
    *data = data[start * channels..end * channels].to_vec();
}

/// Inserts `frames` frames of silence at `at` (clamped to the buffer's
/// own current length) — lengthens `data` by `frames * channels`
/// samples.
pub fn insert_silence(data: &mut Vec<f32>, channels: u16, at: usize, frames: usize) {
    let channels = channels.max(1) as usize;
    let frame_count = data.len() / channels;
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
        asset.recompute_caches();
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
        asset.recompute_caches();
        assert_eq!(asset.read_edited(0, 0), -10.0);
        assert_eq!(asset.read_edited(1, 0), 10.0);
    }

    #[test]
    fn swap_stereo_is_a_no_op_on_mono() {
        let mut asset = mono_asset(&[1.0, 2.0, 3.0], 1000);
        asset.edits.swap_stereo = true;
        asset.recompute_caches();
        assert_eq!(asset.read_edited(0, 1), 2.0);
    }

    #[test]
    fn requesting_channel_1_on_a_mono_asset_duplicates_channel_0() {
        // A stereo output port's right channel, fed by a mono sample,
        // should read the identical stream channel 0 does — not a
        // shifted/out-of-range index into the interleaved (here: plain,
        // one-channel) buffer.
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
        asset.edits.remove_dc_offset = true;
        asset.recompute_caches();
        assert_eq!(asset.edits.dc_offset, Some((2.5, 2.5)));
        let got: Vec<f32> = (0..4).map(|i| asset.read_edited(0, i)).collect();
        assert_eq!(got, vec![-1.5, 0.5, 2.5, -1.5]);
    }

    #[test]
    fn dc_offset_cache_is_independent_of_reverse_and_swap() {
        // Per-channel mean shouldn't change whether or not reverse/swap
        // are also toggled — only the *order*/*channel assignment* of
        // reads should change, not the offset each channel had measured
        // for it.
        let mut asset = SampleAsset::new(2, 1000, vec![1.0, 5.0, 3.0, 7.0]); // ch0 mean=2, ch1 mean=6
        asset.edits.remove_dc_offset = true;
        asset.edits.reverse = true;
        asset.recompute_caches();
        assert_eq!(asset.edits.dc_offset, Some((2.0, 6.0)));
    }

    // --- SampleEdits: normalize ---------------------------------------------

    #[test]
    fn peak_normalize_scales_to_target_dbfs() {
        let mut asset = mono_asset(&[0.25, -0.5, 0.4], 1000); // peak = 0.5
        asset.edits.normalize = Some(NormalizeMode::Peak { target_dbfs: 0.0 }); // target amplitude 1.0
        asset.recompute_caches();
        assert!((asset.edits.normalize_gain.unwrap() - 2.0).abs() < 1e-4);
        assert!((asset.read_edited(0, 1) - -1.0).abs() < 1e-4);
    }

    #[test]
    fn rms_normalize_scales_to_target_rms() {
        // Constant-amplitude signal: RMS == the amplitude itself.
        let mut asset = mono_asset(&[0.1, -0.1, 0.1, -0.1], 1000);
        asset.edits.normalize = Some(NormalizeMode::Rms { target_dbfs: 0.0 });
        asset.recompute_caches();
        assert!((asset.edits.normalize_gain.unwrap() - 10.0).abs() < 1e-3);
    }

    #[test]
    fn normalize_of_silence_does_not_blow_up_gain() {
        let mut asset = mono_asset(&[0.0, 0.0, 0.0], 1000);
        asset.edits.normalize = Some(NormalizeMode::Peak { target_dbfs: 0.0 });
        asset.recompute_caches();
        assert_eq!(asset.edits.normalize_gain, Some(1.0));
    }

    #[test]
    fn normalize_is_computed_after_dc_removal() {
        // Raw peak (3.0) sits far from true zero (mean 2.0); DC-removed
        // peak is only 1.0 either side. Peak-normalizing to 0dBFS should
        // target the DC-removed peak (gain ~1.0), not the raw one
        // (which would under-use headroom).
        let mut asset = mono_asset(&[1.0, 2.0, 3.0], 1000); // mean = 2.0
        asset.edits.remove_dc_offset = true;
        asset.edits.normalize = Some(NormalizeMode::Peak { target_dbfs: 0.0 });
        asset.recompute_caches();
        assert!((asset.edits.normalize_gain.unwrap() - 1.0).abs() < 1e-3);
    }

    #[test]
    fn reset_edits_restores_original_reads() {
        let mut asset = mono_asset(&[1.0, 2.0, 4.0], 1000);
        asset.edits.reverse = true;
        asset.edits.remove_dc_offset = true;
        asset.recompute_caches();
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
            },
        };
        assert_eq!(source.len(), i64::MAX as usize);
    }

    #[test]
    fn forward_loop_crossfade_matches_hard_jump_at_start_and_end_of_fade_window() {
        let asset = mono_asset(&[100.0, 0.0, 1.0, 2.0, 3.0, 4.0, 5.0], 1000); // loop [1,7), crossfade 2
        let ls = LoopSettings {
            mode: LoopMode::Forward,
            start: 1,
            end: 7,
            crossfade_len: 2,
        };
        let source = LoopedSampleSource {
            asset: &asset,
            channel: 0,
            loop_settings: ls,
        };
        // Just before the fade window (index 4, value 3.0): unaffected.
        assert_eq!(source.read(4, None), 3.0);
        // At the very start of the fade window (index 5, fade_pos=0):
        // gain_out=1, gain_in=0 -> exactly the outgoing sample.
        assert!((source.read(5, None) - 4.0).abs() < 1e-4);
        // One before wrapping (index 6, fade_pos=0.5): a genuine blend,
        // strictly between the two raw candidate values.
        let blended = source.read(6, None);
        let outgoing = 5.0;
        let incoming = asset.read_edited(0, 1); // loop start's own value = 1.0
        assert!(
            blended > incoming.min(outgoing) && blended < incoming.max(outgoing),
            "blended={blended} should sit strictly between {incoming} and {outgoing}"
        );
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
        };
        let source = LoopedSampleSource {
            asset: &asset,
            channel: 0,
            loop_settings: ls,
        };

        let mut pool = VoicePool::new(1, 1000.0);
        let sustained = AdsrParams {
            attack_secs: 0.0,
            decay_secs: 0.0,
            sustain_level: 1.0,
            release_secs: 0.0,
            ..Default::default()
        };
        pool.note_on(60, 0, 1.0, sustained);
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
}
