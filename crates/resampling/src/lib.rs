//! Sample-playback resampling/pitch-shifting core — phase 1 of
//! `plans/G.BetterSampler.md`: the voice architecture, pitch-ratio
//! calculation, and interpolation engine the Sampler CLAP plugin (later
//! phases) will host. Deliberately has no `SampleAsset`, CLAP, or GUI
//! dependency at all — voices here read from a plain `&[f32]` sample
//! buffer, verified standalone (this module's own tests measure actual
//! aliasing behavior via FFT) before any of that exists, per that
//! plan's own phasing. `SampleAsset`'s non-destructive edit stack
//! (phase 2) becomes the thing that hands voices a `&[f32]` to read
//! from; this module never needs to know how that buffer was produced.
//!
//! Layered bottom-up:
//! - [`playback_ratio`] — the one pitch-ratio formula every note, tuned
//!   or keyboard-tracked, funnels through.
//! - [`cubic_interpolate`] / [`sinc_interpolate`] — the two
//!   interpolation kernels [`InterpolationQuality`] selects between.
//! - [`AdsrEnvelope`] — the baseline amplitude shaping every voice
//!   needs so note-off doesn't click.
//! - [`Voice`] — one triggered note: playhead, pitch ratio, envelope,
//!   and (for the cubic path only — the sinc kernel is band-limited by
//!   construction) a pitch-dependent anti-aliasing filter.
//! - [`VoicePool`] — fixed-capacity polyphony with oldest-voice
//!   stealing, and the `render` entry point that mixes every active
//!   voice into an output block.

use biquad::{BiquadCascade, BiquadCoeffs, FilterKind, FilterParams};

/// What a [`Voice`] reads samples from. Deliberately just two methods —
/// this crate never needs to know *how* a source produces a value at a
/// given integer frame index, only that it can. That's what lets
/// `crates/sample_asset` (phase 2 onward: `SampleAsset`'s non-destructive
/// edit stack, and phase 3's loop-point wrapping/crossfade) plug in
/// *without* this crate depending on it — a plain `&[f32]` (this crate's
/// own tests, and phase 1's spectrum harness) and a
/// loop/edit-aware `SampleAsset` wrapper are just two different
/// implementations of the same trait.
#[allow(clippy::len_without_is_empty)] // `len` here means "voice-lifetime bound", not "collection size" — an `is_empty` wouldn't mean anything for this trait.
pub trait PlaybackSource {
    /// The number of *logical* frames a non-looping voice should stop
    /// reading past. A looping source (phase 3) can legitimately return
    /// values for indices at or beyond this — `len` only gates when a
    /// voice's [`Voice::is_finished`] considers itself done, it isn't a
    /// hard bounds check `read` has to enforce itself. A source that
    /// loops indefinitely (until voice-stolen or its own envelope ends
    /// it) should return `i64::MAX as usize` here so a voice reading it
    /// never "finishes" on length alone.
    fn len(&self) -> usize;
    /// Reads one sample at integer frame index `i`. Out-of-range reads
    /// (negative, or past a non-looping source's own end) must return
    /// `0.0` — every interpolation kernel in this crate relies on that
    /// to fade a voice to silence at its source's boundary rather than
    /// needing its own bounds-check.
    ///
    /// `release_anchor` is `Some(raw_index)` once the voice reading this
    /// source has been released (the *raw, ever-increasing* index its
    /// playhead had reached at the exact moment of release), `None`
    /// while still held. A source with no release-sensitive behavior
    /// (plain playback, or a loop mode that keeps looping regardless of
    /// note-off) ignores it entirely; it exists so a `LoopMode::
    /// UntilRelease` source (`crates/sample_asset`) can stop wrapping
    /// and continue linearly into the sample's natural tail from
    /// exactly the position the voice was at when it was released,
    /// rather than needing its own mutable, per-voice state to remember
    /// that moment.
    fn read(&self, i: i64, release_anchor: Option<i64>) -> f32;
}

impl PlaybackSource for [f32] {
    fn len(&self) -> usize {
        <[f32]>::len(self)
    }

    fn read(&self, i: i64, _release_anchor: Option<i64>) -> f32 {
        if i < 0 || i as usize >= <[f32]>::len(self) {
            0.0
        } else {
            self[i as usize]
        }
    }
}

/// Computes one voice's playback ratio from keyboard tracking plus the
/// coarse/fine tune controls — see `plans/G.BetterSampler.md` section 2.
/// There is deliberately only this one formula: keyboard-tracked notes
/// and the manual tune knobs are not separate code paths, they're
/// different inputs to the same semitone sum.
///
/// - `played_note`/`root_key`: MIDI note numbers (0-127 range assumed,
///   not enforced — a caller feeding an out-of-range value gets a
///   numerically valid but musically meaningless ratio, same as any
///   other DSP core in this codebase).
/// - `keyboard_tracking`: when `false`, `played_note` contributes
///   nothing (every note plays at the same pitch, tunable only via
///   `coarse_semitones`/`fine_cents`) — the one-shot-drum-hit case.
/// - `coarse_semitones`: caller's responsibility to clamp to the
///   documented ±48 range; this function applies whatever it's given.
/// - `fine_cents`: likewise, documented ±100 range.
pub fn playback_ratio(
    played_note: i32,
    root_key: i32,
    keyboard_tracking: bool,
    coarse_semitones: f32,
    fine_cents: f32,
) -> f32 {
    let semitones_from_root = if keyboard_tracking {
        (played_note - root_key) as f32
    } else {
        0.0
    };
    let total_semitones = semitones_from_root + coarse_semitones + fine_cents / 100.0;
    2f32.powf(total_semitones / 12.0)
}

/// Which interpolation kernel a voice reads through. `None` is a
/// genuine creative choice (lo-fi/vintage-sampler character), not a
/// fallback — see `plans/G.BetterSampler.md` section 2.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum InterpolationQuality {
    /// Nearest-neighbor — no interpolation at all.
    None,
    /// 4-point cubic (Hermite/Catmull-Rom). Needs a pitch-dependent
    /// anti-aliasing filter on top for `playback_ratio > 1` (see
    /// [`Voice`]'s own anti-alias filter) since the kernel itself
    /// doesn't band-limit.
    #[default]
    Cubic,
    /// Windowed-sinc, cutoff scaled to `playback_ratio` — band-limited
    /// by construction, so no separate anti-aliasing filter is needed
    /// on top of it.
    Sinc,
}

/// Reads `source` at fractional position `pos` with plain
/// nearest-neighbor selection (rounds to the closest integer index).
/// Out-of-range positions read as silence rather than panicking or
/// clamping to an edge sample — a voice playing off the end of its
/// source should fade to silence, not repeat its last sample forever.
#[inline]
pub fn nearest_interpolate<S: PlaybackSource + ?Sized>(
    source: &S,
    pos: f64,
    release_anchor: Option<i64>,
) -> f32 {
    source.read(pos.round() as i64, release_anchor)
}

/// 4-point cubic (Catmull-Rom) interpolation at fractional position
/// `pos`. This is the standard closed-form cubic Hermite variant used
/// throughout the audio DSP literature for exactly this job (see e.g.
/// Olli Niemitalo's polynomial-interpolator survey, cited in
/// `plans/G.BetterSampler.md` section 2, for how this compares to
/// higher-order alternatives) — good quality per unit of CPU, cheap
/// enough to run on every voice unconditionally.
///
/// Reads two samples before and one sample after `pos.floor()`;
/// positions outside `source`'s bounds read as silence per
/// [`PlaybackSource::read`]'s own contract, so a voice playing off
/// either end of its source fades out rather than wrapping or repeating
/// an edge sample (unless `source` is itself a looping wrapper, in
/// which case that's its own concern, not this function's).
#[inline]
pub fn cubic_interpolate<S: PlaybackSource + ?Sized>(
    source: &S,
    pos: f64,
    release_anchor: Option<i64>,
) -> f32 {
    let i0 = pos.floor() as i64;
    let t = (pos - i0 as f64) as f32;

    let y0 = source.read(i0 - 1, release_anchor);
    let y1 = source.read(i0, release_anchor);
    let y2 = source.read(i0 + 1, release_anchor);
    let y3 = source.read(i0 + 2, release_anchor);

    let c0 = y1;
    let c1 = 0.5 * (y2 - y0);
    let c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
    let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);

    ((c3 * t + c2) * t + c1) * t + c0
}

/// `sin(pi*x) / (pi*x)`, with the removable singularity at `x == 0`
/// handled explicitly (`sinc(0) == 1`).
#[inline]
fn sinc(x: f32) -> f32 {
    if x.abs() < 1e-6 {
        1.0
    } else {
        let px = std::f32::consts::PI * x;
        px.sin() / px
    }
}

/// Continuous (fractional-argument) Blackman window, evaluated at
/// distance `d` from the kernel center over a `[-half_width,
/// half_width]` span. The discrete Blackman window
/// (`0.42 - 0.5*cos(2*pi*n/(N-1)) + 0.08*cos(4*pi*n/(N-1))`) is defined
/// for integer taps `n`; this is the same shape re-expressed in terms
/// of distance from center so it can be evaluated at the fractional
/// offsets a resampling kernel actually needs. Returns `0.0` outside
/// the span.
#[inline]
fn blackman(d: f32, half_width: f32) -> f32 {
    if d.abs() > half_width {
        return 0.0;
    }
    let x = d / half_width; // -1..=1
    0.42 + 0.5 * (std::f32::consts::PI * x).cos() + 0.08 * (2.0 * std::f32::consts::PI * x).cos()
}

/// Band-limited windowed-sinc interpolation at fractional position
/// `pos`. `cutoff_scale` is the kernel's cutoff relative to the source
/// signal's own Nyquist — pass `1.0` for playback at or below the
/// source's original rate (no band-limiting needed beyond the sinc
/// kernel's own inherent one), or `1.0 / playback_ratio` when
/// `playback_ratio > 1.0` (pitching up), which is what actually makes
/// this "band-limited for the effective playback rate" rather than a
/// fixed filter — see `plans/G.BetterSampler.md` section 2. `half_width`
/// is the number of source samples considered on each side of `pos`;
/// larger values trade CPU for a sharper, more accurate cutoff.
///
/// This recomputes the kernel from scratch per output sample rather
/// than using a precomputed polyphase table — correct, and the right
/// tradeoff for phase 1's job of verifying the aliasing math is right
/// in a standalone test harness (see `mod tests` below), but a
/// real-time voice with many instances active would want a
/// precomputed/polyphase table instead; that optimization is
/// deliberately left for when this is actually wired into the CLAP
/// plugin (phase 4), not built speculatively here.
pub fn sinc_interpolate<S: PlaybackSource + ?Sized>(
    source: &S,
    pos: f64,
    cutoff_scale: f32,
    half_width: usize,
    release_anchor: Option<i64>,
) -> f32 {
    let cutoff_scale = cutoff_scale.clamp(f32::EPSILON, 1.0);
    let half_width_f = half_width as f32;
    let i0 = pos.floor() as i64;
    let center_frac = (pos - i0 as f64) as f32;

    let mut acc = 0.0f32;
    let mut weight_sum = 0.0f32;
    let lo = -(half_width as i64) + 1;
    let hi = half_width as i64;
    for k in lo..=hi {
        let d = k as f32 - center_frac; // distance from this tap to `pos`, in source samples
        let w = cutoff_scale * sinc(cutoff_scale * d) * blackman(d, half_width_f);
        acc += source.read(i0 + k, release_anchor) * w;
        weight_sum += w;
    }
    // Normalizing by the realized weight sum (rather than trusting the
    // kernel to already sum to exactly 1) keeps DC gain at unity
    // despite the window's finite width and the cutoff scaling —
    // without this, a heavily scaled-down cutoff (large pitch-up
    // ratios) would visibly lose level, not just high frequencies.
    if weight_sum.abs() > 1e-9 {
        acc / weight_sum
    } else {
        0.0
    }
}

/// AHDSR (Attack/Hold/Decay/Sustain/Release) amplitude envelope with a
/// per-stage "tension" curve — the baseline shaping every voice needs so
/// note-off doesn't click (`plans/G.BetterSampler.md` section 2: "a
/// sampler with no envelope at all clicks on every note-off"), but
/// ported directly from `plugins/common/adsr.h` (shared by every other
/// bundled CLAP instrument, TriadicSynth included) rather than a fresh,
/// simpler design: this exact curve shape is what Slimphony's own
/// generic instrument-editor GUI already assumes
/// (`ADSR_PARAM_NAMES`/`draw_adsr_knob_cluster` in `src/ui/widgets.rs`),
/// and it's what section 5's waveform editor needs to plot accurately
/// ("AHDSR-curve, incl. effect of tension"). No filter envelope, no
/// LFOs — still deliberately out of scope per section 2.
#[derive(Clone, Copy, Debug)]
pub struct AdsrParams {
    pub attack_secs: f32,
    /// `-1.0..=1.0`: `0` is linear, positive skews a stage's ramp to
    /// start slow and finish fast (concave), negative the reverse
    /// (convex). See [`envelope_curve`].
    pub attack_tension: f32,
    /// A flat plateau at full level for this long before decay starts —
    /// `0.0` (the common case) passes through in under a sample.
    pub hold_secs: f32,
    pub decay_secs: f32,
    pub decay_tension: f32,
    /// Level held during the Sustain stage, `0.0..=1.0`.
    pub sustain_level: f32,
    pub release_secs: f32,
    pub release_tension: f32,
}

impl Default for AdsrParams {
    fn default() -> Self {
        Self {
            attack_secs: 0.005,
            attack_tension: 0.0,
            hold_secs: 0.0,
            decay_secs: 0.05,
            decay_tension: 0.0,
            sustain_level: 1.0,
            release_secs: 0.05,
            release_tension: 0.0,
        }
    }
}

/// Bends a linear ramp `t` (clamped to `0.0..=1.0`) into a power curve
/// via `tension` (clamped to `-1.0..=1.0`) — `plugins/common/adsr.h`'s
/// own `envelope_curve`, ported verbatim (`exponent = 2^(tension*3)`)
/// so every bundled instrument's envelope sounds and plots identically
/// regardless of which one (C or this crate) actually renders it.
#[inline]
pub fn envelope_curve(t: f32, tension: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let tension = tension.clamp(-1.0, 1.0);
    let exponent = 2f32.powf(tension * 3.0);
    t.powf(exponent)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum AdsrStage {
    Attack,
    Hold,
    Decay,
    Sustain,
    Release,
    /// Envelope has fully decayed to silence after Release — the voice
    /// that owns it is done and should be removed from its pool.
    Idle,
}

#[derive(Clone, Copy, Debug)]
pub struct AdsrEnvelope {
    params: AdsrParams,
    /// Seconds per sample (`1.0 / sample_rate`) — matches `adsr.h`'s own
    /// `env_advance(dt, ...)` taking elapsed time directly rather than a
    /// step-per-stage precomputation (needed here since a stage's
    /// *shape*, not just its endpoint, depends on elapsed time via
    /// [`envelope_curve`]).
    dt: f32,
    stage: AdsrStage,
    elapsed: f32,
    level: f32,
    /// The level `Release` started bending down from — captured once,
    /// same as `adsr.h`'s own `release_start_level`, so a note-off
    /// mid-Attack/Hold/Decay releases from wherever it actually was,
    /// not from `sustain_level`.
    release_start_level: f32,
}

impl AdsrEnvelope {
    pub fn new(params: AdsrParams, sample_rate: f32) -> Self {
        Self {
            params,
            dt: 1.0 / sample_rate.max(1.0),
            stage: AdsrStage::Attack,
            elapsed: 0.0,
            level: 0.0,
            release_start_level: 0.0,
        }
    }

    /// Moves the envelope into its Release stage from wherever it
    /// currently is — a note-off before Attack/Hold/Decay finished
    /// releases from the level reached so far, not from
    /// `sustain_level`, so there's no discontinuity.
    pub fn note_off(&mut self) {
        if self.stage != AdsrStage::Idle {
            self.release_start_level = self.level;
            self.stage = AdsrStage::Release;
            self.elapsed = 0.0;
        }
    }

    pub fn is_finished(&self) -> bool {
        self.stage == AdsrStage::Idle
    }

    /// Advances the envelope by one sample and returns its new level —
    /// `plugins/common/adsr.h`'s own `env_advance`, one `dt` at a time.
    #[inline]
    pub fn advance(&mut self) -> f32 {
        match self.stage {
            AdsrStage::Idle => {
                self.level = 0.0;
            }
            AdsrStage::Attack => {
                let attack_s = self.params.attack_secs.max(0.001);
                self.elapsed += self.dt;
                let t = (self.elapsed / attack_s).min(1.0);
                self.level = envelope_curve(t, self.params.attack_tension);
                if self.elapsed >= attack_s {
                    self.stage = AdsrStage::Hold;
                    self.elapsed = 0.0;
                }
            }
            AdsrStage::Hold => {
                self.level = 1.0;
                self.elapsed += self.dt;
                if self.elapsed >= self.params.hold_secs {
                    self.stage = AdsrStage::Decay;
                    self.elapsed = 0.0;
                }
            }
            AdsrStage::Decay => {
                let decay_s = self.params.decay_secs.max(0.001);
                let sustain = self.params.sustain_level.clamp(0.0, 1.0);
                self.elapsed += self.dt;
                let t = (self.elapsed / decay_s).min(1.0);
                let shaped = envelope_curve(t, self.params.decay_tension);
                self.level = 1.0 - shaped * (1.0 - sustain);
                if self.elapsed >= decay_s {
                    self.stage = AdsrStage::Sustain;
                    self.elapsed = 0.0;
                }
            }
            AdsrStage::Sustain => {
                self.level = self.params.sustain_level.clamp(0.0, 1.0);
            }
            AdsrStage::Release => {
                let release_s = self.params.release_secs.max(0.001);
                self.elapsed += self.dt;
                let t = (self.elapsed / release_s).min(1.0);
                let shaped = envelope_curve(t, self.params.release_tension);
                self.level = self.release_start_level * (1.0 - shaped);
                if self.elapsed >= release_s {
                    self.stage = AdsrStage::Idle;
                    self.level = 0.0;
                }
            }
        }
        self.level
    }
}

/// The pitch-dependent low-pass cutoff (Hz) the cubic path needs
/// applied to its source *before* interpolation for `playback_ratio >
/// 1.0` — see [`band_limited_copy`]'s doc comment for why this has to
/// happen as a pre-pass over the raw source, not as a filter on
/// [`Voice`]'s interpolated output. At or below the original rate,
/// there's nothing above the source's own Nyquist that could fold back,
/// so this just returns the source's own Nyquist (a practical no-op
/// cutoff).
pub fn anti_alias_cutoff_hz(playback_ratio: f32, sample_rate: f32) -> f32 {
    let nyquist = sample_rate / 2.0;
    if playback_ratio > 1.0 {
        (nyquist / playback_ratio).max(20.0)
    } else {
        nyquist * 0.999
    }
}

/// Runs every sample of a **finite** `source` through a 24dB/oct
/// (2-stage) Butterworth low-pass at `cutoff_hz`, returning an owned,
/// same-length copy — the cubic interpolation path's required
/// anti-aliasing pre-pass for `playback_ratio > 1.0`
/// (`plans/G.BetterSampler.md` section 2: cubic interpolation alone
/// doesn't band-limit, unlike the sinc path).
///
/// This **must** run over the source at its own native sample rate,
/// before interpolation ever reads it at sparse, pitch-shifted
/// positions — filtering *after* interpolating (this crate's first,
/// wrong attempt, caught by its own aliasing test) does essentially
/// nothing: once a too-high-frequency component has already been
/// sampled onto the coarser output grid, it's already aliased down to
/// some other, generally low, frequency, and a filter running on that
/// already-aliased sequence can't tell the fold-back apart from real
/// low-frequency content. This is exactly what [`sinc_interpolate`]
/// achieves in one step by weighting raw source taps directly with a
/// band-limited kernel; cubic just needs it done as a separate,
/// upfront pass instead.
///
/// Deliberately takes a plain, finite `source` rather than being
/// something [`Voice`]/[`VoicePool`] do internally: a looping source
/// (`crates/sample_asset`'s `LoopedSampleSource`) reports an
/// effectively infinite [`PlaybackSource::len`] for voice-lifetime
/// purposes, which this function must never be run over directly.
/// Callers filter the small, genuinely finite raw buffer *underneath*
/// the loop wrapper once (e.g. when a note is triggered, or once per
/// loaded sample if cached), then build the loop wrapper on top of the
/// filtered result — never the other way around.
pub fn band_limited_copy<S: PlaybackSource + ?Sized>(
    source: &S,
    cutoff_hz: f32,
    sample_rate: f32,
) -> Vec<f32> {
    let params = FilterParams {
        kind: FilterKind::LowPass,
        freq_hz: cutoff_hz,
        gain_db: 0.0,
        q: biquad::MAX_LOWPASS_HIGHPASS_Q,
    };
    let mut filter = BiquadCascade::new(BiquadCoeffs::from_params(&params, sample_rate), 2);
    (0..source.len() as i64)
        .map(|i| filter.process(source.read(i, None)))
        .collect()
}

pub struct Voice {
    /// MIDI note number this voice was triggered with — used by
    /// [`VoicePool::note_off`] to find the matching active voice(s).
    pub note: u8,
    /// Opaque caller-assigned id (e.g. a CLAP note id) — not
    /// interpreted here, just carried along so a future CLAP layer
    /// (phase 4) can correlate a `NOTE_END` back to the event that
    /// started this voice.
    pub note_id: i64,
    playhead: f64,
    playback_ratio: f32,
    envelope: AdsrEnvelope,
    /// The raw (unwrapped) playhead position, rounded to the nearest
    /// source frame, at the exact moment this voice was released —
    /// `None` while still held. Threaded through to
    /// [`PlaybackSource::read`] as its `release_anchor` parameter so a
    /// `LoopMode::UntilRelease` source can stop wrapping and continue
    /// linearly into the sample's tail from exactly this position,
    /// without needing any mutable state of its own.
    release_started_at: Option<i64>,
    /// Monotonic creation order, used by [`VoicePool`] to steal the
    /// *oldest* voice — the simplest correct voice-stealing policy
    /// (`plans/G.BetterSampler.md` section 2), not priority- or
    /// quietest-voice-based.
    age: u64,
    /// This voice's own fixed linear gain, applied on top of the
    /// envelope in [`Self::render`]/[`Self::render_stereo`] — set once
    /// at trigger time (typically from the incoming note's own
    /// velocity, `0.0..=1.0` per CLAP's own normalized convention) and
    /// never changed afterward; a real, no-op-preserving fix for a
    /// confirmed gap where neither bundled instrument built on this
    /// crate (`plugins/slimphony_sampler`, `plugins/slimphony_drumkit`)
    /// ever read the incoming note's velocity at all — every pad/key
    /// played back at the same fixed level no matter how hard it was
    /// struck. `1.0` (full velocity, i.e. no attenuation) reproduces
    /// every caller's previous behavior exactly.
    gain: f32,
}

impl Voice {
    #[allow(clippy::too_many_arguments)]
    fn new(
        note: u8,
        note_id: i64,
        playback_ratio: f32,
        envelope: AdsrEnvelope,
        age: u64,
        start_frame: f64,
        gain: f32,
    ) -> Self {
        Self {
            note,
            note_id,
            playhead: start_frame,
            playback_ratio,
            envelope,
            release_started_at: None,
            age,
            gain,
        }
    }

    pub fn is_finished(&self, source_len: usize) -> bool {
        self.envelope.is_finished() || self.playhead >= source_len as f64
    }

    /// This voice's own raw (unwrapped) playhead position, in source
    /// frames — a GUI-facing accessor (e.g. a CLAP plugin exposing "where
    /// is this voice right now" for a waveform view's playhead marker)
    /// has no other way to see it, since `render` never hands the
    /// playhead back out.
    pub fn playhead(&self) -> f64 {
        self.playhead
    }

    /// See [`Self::release_started_at`]'s own doc comment.
    pub fn release_started_at(&self) -> Option<i64> {
        self.release_started_at
    }

    /// Records this note-off's own playhead as [`Self::release_started_
    /// at`] (the first time this is called), independent of `gate` — a
    /// `LoopMode::UntilRelease` source needs to know *when* the key was
    /// released regardless of whether the envelope itself reacts to it,
    /// so it can stop wrapping and continue linearly into the sample's
    /// own tail. `gate` then additionally moves the envelope into its
    /// Release stage (see [`AdsrEnvelope::note_off`]) — skipped when a
    /// caller wants note-off to leave a voice playing at full level
    /// until the source itself naturally ends (`Voice::is_finished`'s
    /// own `self.playhead >= source_len` half), e.g. the Sampler's own
    /// "Envelope" toggle turned off, where a note-off must not choke
    /// the sample early.
    fn trigger_release(&mut self, gate: bool) {
        if self.release_started_at.is_none() {
            self.release_started_at = Some(self.playhead.round() as i64);
        }
        if gate {
            self.envelope.note_off();
        }
    }

    /// Renders `out.len()` samples from `source` into `out`, advancing
    /// the playhead and envelope, and **adding** into `out` (so a
    /// caller mixes multiple voices by rendering each in turn without
    /// zeroing between them). `quality` selects the interpolation
    /// kernel.
    ///
    /// For the cubic path with `playback_ratio > 1.0`, `source` must
    /// already be anti-alias-filtered — see [`band_limited_copy`]'s doc
    /// comment for why this crate can't safely do that internally for
    /// every kind of source (looping ones in particular), and build one
    /// with [`anti_alias_cutoff_hz`] + [`band_limited_copy`] before
    /// calling this if `quality` is [`InterpolationQuality::Cubic`] and
    /// `playback_ratio > 1.0`.
    pub fn render<S: PlaybackSource + ?Sized>(
        &mut self,
        source: &S,
        quality: InterpolationQuality,
        out: &mut [f32],
    ) {
        let cutoff_scale = self.cutoff_scale();
        for slot in out.iter_mut() {
            if self.is_finished(source.len()) {
                break;
            }
            let raw = Self::read_at(
                source,
                self.playhead,
                quality,
                cutoff_scale,
                self.release_started_at,
            );
            *slot += raw * self.envelope.advance() * self.gain;
            self.playhead += self.playback_ratio as f64;
        }
    }

    /// Stereo counterpart of [`Self::render`] — advances **one** shared
    /// playhead/envelope per output sample while reading `left`/`right`
    /// at that same position, writing into `out_l`/`out_r` respectively.
    ///
    /// This exists specifically so a caller never needs to call
    /// [`Self::render`] twice (once per channel) against the same voice:
    /// doing that would advance the playhead and envelope twice per
    /// output sample — once for each call — silently playing at roughly
    /// double speed with an envelope decaying twice as fast, since both
    /// are ordinary mutable side effects of rendering, not a pure
    /// "mix into this buffer" read. A stereo signal's left and right
    /// channels share one time axis; this is what keeps them sharing
    /// the one playhead that actually represents it.
    pub fn render_stereo<L: PlaybackSource + ?Sized, R: PlaybackSource + ?Sized>(
        &mut self,
        left: &L,
        right: &R,
        quality: InterpolationQuality,
        out_l: &mut [f32],
        out_r: &mut [f32],
    ) {
        let cutoff_scale = self.cutoff_scale();
        let n = out_l.len().min(out_r.len());
        for i in 0..n {
            if self.is_finished(left.len()) {
                break;
            }
            let raw_l = Self::read_at(
                left,
                self.playhead,
                quality,
                cutoff_scale,
                self.release_started_at,
            );
            let raw_r = Self::read_at(
                right,
                self.playhead,
                quality,
                cutoff_scale,
                self.release_started_at,
            );
            let env = self.envelope.advance();
            out_l[i] += raw_l * env * self.gain;
            out_r[i] += raw_r * env * self.gain;
            self.playhead += self.playback_ratio as f64;
        }
    }

    fn cutoff_scale(&self) -> f32 {
        if self.playback_ratio > 1.0 {
            1.0 / self.playback_ratio
        } else {
            1.0
        }
    }

    #[inline]
    fn read_at<S: PlaybackSource + ?Sized>(
        source: &S,
        pos: f64,
        quality: InterpolationQuality,
        cutoff_scale: f32,
        release_anchor: Option<i64>,
    ) -> f32 {
        match quality {
            InterpolationQuality::None => nearest_interpolate(source, pos, release_anchor),
            InterpolationQuality::Cubic => cubic_interpolate(source, pos, release_anchor),
            InterpolationQuality::Sinc => {
                sinc_interpolate(source, pos, cutoff_scale, 8, release_anchor)
            }
        }
    }
}

/// Fixed-capacity polyphony with oldest-voice stealing
/// (`plans/G.BetterSampler.md` section 2) — the simplest correct
/// policy, not priority- or quietest-voice-based.
pub struct VoicePool {
    voices: Vec<Voice>,
    capacity: usize,
    sample_rate: f32,
    next_age: u64,
}

impl VoicePool {
    pub fn new(capacity: usize, sample_rate: f32) -> Self {
        Self {
            voices: Vec::with_capacity(capacity),
            capacity,
            sample_rate,
            next_age: 0,
        }
    }

    pub fn active_voice_count(&self) -> usize {
        self.voices.len()
    }

    /// The highest `playback_ratio` among currently-active voices, or
    /// `None` if there are none — useful for a caller that needs to
    /// pick one shared anti-aliasing cutoff up front (via
    /// [`anti_alias_cutoff_hz`] + [`band_limited_copy`]) before
    /// rendering a block that mixes several simultaneously-pitched
    /// voices through the cubic path.
    pub fn max_active_playback_ratio(&self) -> Option<f32> {
        self.voices
            .iter()
            .map(|v| v.playback_ratio)
            .fold(None, |acc, r| Some(acc.map_or(r, |a: f32| a.max(r))))
    }

    /// The most recently triggered active voice's own raw playhead and
    /// release state (`(playhead, release_started_at)`), or `None` if no
    /// voices are active. Reports only the *newest* voice (highest
    /// [`Voice::age`]) — good enough to drive a single visual playhead
    /// indicator, not meant to represent every simultaneously-playing
    /// voice in a chord.
    pub fn newest_voice_playhead(&self) -> Option<(f64, Option<i64>)> {
        self.voices
            .iter()
            .max_by_key(|v| v.age)
            .map(|v| (v.playhead(), v.release_started_at()))
    }

    /// Triggers a new voice. If every voice slot is already in use,
    /// steals (removes, with no release tail — a hard cut, same as any
    /// oldest-voice-stealing sampler) the oldest one first. `gain` is a
    /// fixed linear multiplier for this one voice's whole lifetime —
    /// `1.0` for full, unattenuated playback; a caller triggering from a
    /// MIDI/CLAP note-on would typically pass its own normalized
    /// `0.0..=1.0` velocity straight through here (see [`Voice::gain`]'s
    /// own doc comment for the real gap this fixes).
    pub fn note_on(
        &mut self,
        note: u8,
        note_id: i64,
        playback_ratio: f32,
        envelope_params: AdsrParams,
        gain: f32,
    ) {
        self.note_on_at(note, note_id, playback_ratio, envelope_params, 0.0, gain);
    }

    /// Same as [`Self::note_on`], but the new voice's playhead starts at
    /// `start_frame` (a frame index into whatever source it will be
    /// rendered against) instead of `0.0` — what a Sample-track clip's
    /// own trim/mid-playback-catch-up needs (`plans/G.BetterSampler.md`
    /// section 6's `PARAM_START_OFFSET`-equivalent mechanism, ported
    /// from the old C Sampler's identical "Start Offset" param).
    #[allow(clippy::too_many_arguments)]
    pub fn note_on_at(
        &mut self,
        note: u8,
        note_id: i64,
        playback_ratio: f32,
        envelope_params: AdsrParams,
        start_frame: f64,
        gain: f32,
    ) {
        if self.voices.len() >= self.capacity {
            if let Some((steal_idx, _)) = self.voices.iter().enumerate().min_by_key(|(_, v)| v.age)
            {
                self.voices.remove(steal_idx);
            }
        }
        let envelope = AdsrEnvelope::new(envelope_params, self.sample_rate);
        let age = self.next_age;
        self.next_age += 1;
        self.voices.push(Voice::new(
            note,
            note_id,
            playback_ratio,
            envelope,
            age,
            start_frame,
            gain,
        ));
    }

    /// Releases every currently-active voice matching `note` (a voice
    /// already in Release, or already finished, is left alone). `gate`
    /// is forwarded to [`Voice::trigger_release`] — `true` for the
    /// normal, envelope-shaped release every caller used before this
    /// parameter existed; `false` still marks the release point (for
    /// `LoopMode::UntilRelease`) but leaves the voice playing at full
    /// level until its source naturally ends.
    pub fn note_off(&mut self, note: u8, gate: bool) {
        for voice in &mut self.voices {
            if voice.note == note {
                voice.trigger_release(gate);
            }
        }
    }

    /// Immediately removes every currently-active voice matching `note`
    /// — no release tail, same "hard cut" semantics `note_on_at`'s own
    /// capacity-stealing already uses for the oldest voice. This is what
    /// a choke group needs (e.g. a closed hi-hat choking an open one):
    /// `note_off`'s graceful release still lets the envelope's own
    /// release stage ring out, which is wrong for choke — the whole
    /// point is an abrupt stop, not a fast fade.
    pub fn choke(&mut self, note: u8) {
        self.voices.retain(|v| v.note != note);
    }

    /// Mixes every active voice into `out` (does **not** clear `out`
    /// first — a caller layering this pool over other audio should
    /// clear once, up front), reading from `source`, then drops any
    /// voice that finished (envelope reached Idle, or played off the
    /// end of `source`) during this block.
    pub fn render<S: PlaybackSource + ?Sized>(
        &mut self,
        source: &S,
        quality: InterpolationQuality,
        out: &mut [f32],
    ) {
        self.render_and_collect_finished(source, quality, out);
    }

    /// Same as [`Self::render`], but also returns `(note, note_id)` for
    /// every voice that finished during this call — what a CLAP layer
    /// (phase 4) needs to send `NOTE_END` back to the host for each one,
    /// per CLAP's cooperative voice-lifetime model. Plain [`Self::render`]
    /// is just this with the result discarded, for callers (this crate's
    /// own tests, anything not talking to a host) that don't care.
    pub fn render_and_collect_finished<S: PlaybackSource + ?Sized>(
        &mut self,
        source: &S,
        quality: InterpolationQuality,
        out: &mut [f32],
    ) -> Vec<(u8, i64)> {
        for voice in &mut self.voices {
            voice.render(source, quality, out);
        }
        self.drop_finished(source.len())
    }

    /// Stereo counterpart of [`Self::render`] — see
    /// [`Voice::render_stereo`]'s own doc comment for why this exists
    /// instead of just calling [`Self::render`] twice (once per
    /// channel): that would double-advance every voice's playhead and
    /// envelope.
    pub fn render_stereo<L: PlaybackSource + ?Sized, R: PlaybackSource + ?Sized>(
        &mut self,
        left: &L,
        right: &R,
        quality: InterpolationQuality,
        out_l: &mut [f32],
        out_r: &mut [f32],
    ) {
        self.render_stereo_and_collect_finished(left, right, quality, out_l, out_r);
    }

    /// Stereo counterpart of [`Self::render_and_collect_finished`].
    pub fn render_stereo_and_collect_finished<
        L: PlaybackSource + ?Sized,
        R: PlaybackSource + ?Sized,
    >(
        &mut self,
        left: &L,
        right: &R,
        quality: InterpolationQuality,
        out_l: &mut [f32],
        out_r: &mut [f32],
    ) -> Vec<(u8, i64)> {
        for voice in &mut self.voices {
            voice.render_stereo(left, right, quality, out_l, out_r);
        }
        self.drop_finished(left.len())
    }

    fn drop_finished(&mut self, source_len: usize) -> Vec<(u8, i64)> {
        let mut finished = Vec::new();
        self.voices.retain(|v| {
            let done = v.is_finished(source_len);
            if done {
                finished.push((v.note, v.note_id));
            }
            !done
        });
        finished
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    // --- playback_ratio -----------------------------------------------

    #[test]
    fn playback_ratio_root_key_is_unity() {
        assert!((playback_ratio(60, 60, true, 0.0, 0.0) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn playback_ratio_octave_up_doubles() {
        assert!((playback_ratio(72, 60, true, 0.0, 0.0) - 2.0).abs() < 1e-4);
    }

    #[test]
    fn playback_ratio_octave_down_halves() {
        assert!((playback_ratio(48, 60, true, 0.0, 0.0) - 0.5).abs() < 1e-4);
    }

    #[test]
    fn playback_ratio_ignores_note_when_tracking_disabled() {
        let with_tracking_off = playback_ratio(90, 60, false, 3.0, 0.0);
        let root_key_equivalent = playback_ratio(60, 60, true, 3.0, 0.0);
        assert!((with_tracking_off - root_key_equivalent).abs() < 1e-6);
    }

    #[test]
    fn playback_ratio_coarse_and_fine_combine() {
        // +12 semitones coarse, +100 cents fine == +13 semitones total.
        let combined = playback_ratio(60, 60, true, 12.0, 100.0);
        let direct = playback_ratio(73, 60, true, 0.0, 0.0);
        assert!((combined - direct).abs() < 1e-4);
    }

    // --- interpolation kernels: exactness on data they should reproduce exactly ---

    #[test]
    fn nearest_interpolate_reads_exact_samples() {
        let src = [0.0, 1.0, 2.0, 3.0];
        assert_eq!(nearest_interpolate(&src[..], 2.0, None), 2.0);
        assert_eq!(nearest_interpolate(&src[..], -1.0, None), 0.0);
        assert_eq!(nearest_interpolate(&src[..], 10.0, None), 0.0);
    }

    #[test]
    fn cubic_interpolate_reproduces_a_linear_ramp_exactly() {
        // Catmull-Rom is exact on any linear (and any lower-order)
        // input by construction — a strong, cheap correctness check
        // independent of the sinc/aliasing tests below.
        let src: Vec<f32> = (0..16).map(|i| i as f32 * 0.5).collect();
        for step in 0..30 {
            let pos = step as f64 * 0.1 + 2.0;
            let got = cubic_interpolate(&src[..], pos, None);
            let expected = pos as f32 * 0.5;
            assert!(
                (got - expected).abs() < 1e-3,
                "pos={pos} got={got} expected={expected}"
            );
        }
    }

    #[test]
    fn cubic_interpolate_matches_source_at_integer_positions() {
        let src = [0.0, 1.0, -1.0, 2.0, 0.5, -0.5];
        for i in 0..src.len() {
            let got = cubic_interpolate(&src[..], i as f64, None);
            assert!(
                (got - src[i]).abs() < 1e-5,
                "i={i} got={got} expected={}",
                src[i]
            );
        }
    }

    #[test]
    fn sinc_interpolate_matches_source_at_integer_positions() {
        let src = [0.0, 1.0, -1.0, 2.0, 0.5, -0.5, 0.3, -0.7, 1.2, -1.2];
        for i in 2..src.len() - 2 {
            // Only interior points: near the buffer edges, the kernel's
            // truncated window (zero-padded via `sample_at`) doesn't
            // reproduce the source exactly, same as any finite-support
            // FIR interpolator — expected, not a bug.
            let got = sinc_interpolate(&src[..], i as f64, 1.0, 8, None);
            assert!(
                (got - src[i]).abs() < 0.05,
                "i={i} got={got} expected={}",
                src[i]
            );
        }
    }

    // --- ADSR envelope ---------------------------------------------------

    #[test]
    fn envelope_curve_is_identity_at_zero_tension() {
        for i in 0..=10 {
            let t = i as f32 / 10.0;
            assert!((envelope_curve(t, 0.0) - t).abs() < 1e-5, "t={t}");
        }
    }

    #[test]
    fn envelope_curve_matches_adsr_h_formula_at_extremes() {
        // `plugins/common/adsr.h`: exponent = 2^(tension*3); at
        // tension=1, exponent=8 (t^8, strongly concave — stays low
        // longer, then shoots up); at tension=-1, exponent=1/8 (t^0.125,
        // strongly convex — rises fast, then eases in).
        assert!((envelope_curve(0.5, 1.0) - 0.5f32.powf(8.0)).abs() < 1e-4);
        assert!((envelope_curve(0.5, -1.0) - 0.5f32.powf(0.125)).abs() < 1e-4);
    }

    /// The full-curve counterpart to the extremes check above — every
    /// bundled instrument's envelope (Sampler here in Rust, TriadicSynth in
    /// C via `plugins/common/adsr.h`) needs to sound and plot
    /// identically, not just agree at two sample points. `adsr_h_
    /// envelope_curve` below is `adsr.h`'s own `envelope_curve` C
    /// function transcribed line-for-line as a second, independent
    /// implementation (not a call to the real header — this crate has
    /// no C build step) specifically so this test would catch a typo'd
    /// transcription the same way it'd catch a genuine formula drift:
    /// if `adsr.h`'s own math ever changes, this reference function
    /// must be updated to match (see that header's own doc comment,
    /// which points back here by name), and this test will fail until
    /// it is — the whole point being that a one-sided edit to either
    /// copy no longer "quietly" drifts.
    fn adsr_h_envelope_curve(t: f32, tension: f32) -> f32 {
        let tt = t.clamp(0.0, 1.0);
        let tens = tension.clamp(-1.0, 1.0);
        let exponent = 2.0f32.powf(tens * 3.0);
        tt.powf(exponent)
    }

    #[test]
    fn envelope_curve_matches_adsr_h_formula_across_the_whole_curve() {
        const T_STEPS: i32 = 21; // 0.0, 0.05, ..., 1.0
        const TENSION_STEPS: i32 = 21; // -1.0, -0.9, ..., 1.0
        for ti in 0..=T_STEPS {
            let t = ti as f32 / T_STEPS as f32;
            for si in 0..=TENSION_STEPS {
                let tension = -1.0 + 2.0 * si as f32 / TENSION_STEPS as f32;
                let got = envelope_curve(t, tension);
                let expected = adsr_h_envelope_curve(t, tension);
                assert!(
                    (got - expected).abs() < 1e-4,
                    "t={t} tension={tension}: got {got}, expected {expected} (adsr.h formula)"
                );
            }
        }
    }

    #[test]
    fn adsr_hold_stage_keeps_full_level_before_decay_starts() {
        let params = AdsrParams {
            attack_secs: 0.001,
            hold_secs: 0.01,
            decay_secs: 0.001,
            sustain_level: 0.0,
            ..Default::default()
        };
        let mut env = AdsrEnvelope::new(params, 1000.0);
        // 1 sample to finish Attack, then several more comfortably inside
        // the 10ms Hold plateau (1 sample = 1ms at this sample rate).
        for _ in 0..5 {
            let level = env.advance();
            assert!(
                (level - 1.0).abs() < 1e-4,
                "expected full level throughout Hold, got {level}"
            );
        }
    }

    #[test]
    fn adsr_reaches_full_level_after_attack_and_decay() {
        let params = AdsrParams {
            attack_secs: 0.01,
            decay_secs: 0.01,
            sustain_level: 0.6,
            release_secs: 0.02,
            ..Default::default()
        };
        let mut env = AdsrEnvelope::new(params, 1000.0);
        let mut level = 0.0;
        for _ in 0..40 {
            level = env.advance();
        }
        assert!(
            (level - 0.6).abs() < 0.01,
            "expected settled sustain ~0.6, got {level}"
        );
    }

    #[test]
    fn adsr_note_off_releases_to_silence_and_finishes() {
        let params = AdsrParams {
            attack_secs: 0.001,
            decay_secs: 0.001,
            sustain_level: 0.8,
            release_secs: 0.01,
            ..Default::default()
        };
        let mut env = AdsrEnvelope::new(params, 1000.0);
        for _ in 0..10 {
            env.advance();
        }
        env.note_off();
        let mut finished = false;
        for _ in 0..100 {
            env.advance();
            if env.is_finished() {
                finished = true;
                break;
            }
        }
        assert!(finished, "envelope never reached Idle after release");
    }

    #[test]
    fn adsr_note_off_before_attack_completes_has_no_discontinuity() {
        let params = AdsrParams {
            attack_secs: 1.0,
            decay_secs: 0.1,
            sustain_level: 0.8,
            release_secs: 0.1,
            ..Default::default()
        };
        let mut env = AdsrEnvelope::new(params, 1000.0);
        let mut last = 0.0;
        for _ in 0..5 {
            last = env.advance();
        }
        env.note_off();
        let next = env.advance();
        // Release starts from wherever Attack had gotten to, not from
        // sustain_level — so the very next sample shouldn't jump.
        assert!(
            (next - last).abs() < 0.05,
            "release introduced a jump: {last} -> {next}"
        );
    }

    // --- VoicePool: polyphony and stealing --------------------------------

    #[test]
    fn note_on_at_starts_the_voice_playhead_at_the_given_frame() {
        let source: Vec<f32> = (0..20).map(|i| i as f32).collect();
        let mut pool = VoicePool::new(1, 1000.0);
        let sustained = AdsrParams {
            attack_secs: 0.0,
            decay_secs: 0.0,
            sustain_level: 1.0,
            release_secs: 0.0,
            ..Default::default()
        };
        pool.note_on_at(60, 0, 1.0, sustained, 5.0, 1.0);
        let mut out = vec![0.0f32; 4];
        pool.render(&source[..], InterpolationQuality::None, &mut out);
        assert_eq!(out, vec![5.0, 6.0, 7.0, 8.0]);
    }

    #[test]
    fn choke_stops_a_voice_immediately_not_just_eventually() {
        // A constant, always-audible source (unlike a real sample that
        // could coincidentally read as 0.0) — silence after choke() is
        // unambiguous, not a lucky sample value.
        let source = [1.0f32; 20];
        let mut pool = VoicePool::new(4, 1000.0);
        let sustained = AdsrParams {
            attack_secs: 0.0,
            decay_secs: 0.0,
            sustain_level: 1.0,
            release_secs: 1.0,
            ..Default::default()
        };
        pool.note_on(60, 0, 1.0, sustained, 1.0);
        let mut warm_up = vec![0.0f32; 2];
        pool.render(&source[..], InterpolationQuality::None, &mut warm_up);
        assert!(
            warm_up.iter().all(|&s| s != 0.0),
            "sanity check: the voice should be audible before choking it"
        );

        pool.choke(60);
        assert_eq!(
            pool.active_voice_count(),
            0,
            "choke should remove the voice outright, not just start its release"
        );

        let mut out = vec![1.0f32; 4]; // pre-fill with a non-zero sentinel so a no-op render would be caught too
        out.fill(0.0);
        pool.render(&source[..], InterpolationQuality::None, &mut out);
        assert_eq!(out, vec![0.0, 0.0, 0.0, 0.0], "a choked voice must contribute nothing on the very next render, not fade out via its own release stage");
    }

    #[test]
    fn choke_only_removes_the_matching_note() {
        let mut pool = VoicePool::new(4, 1000.0);
        let sustained = AdsrParams {
            attack_secs: 0.0,
            decay_secs: 0.0,
            sustain_level: 1.0,
            release_secs: 1.0,
            ..Default::default()
        };
        pool.note_on(60, 0, 1.0, sustained, 1.0);
        pool.note_on(64, 1, 1.0, sustained, 1.0);
        pool.choke(60);
        assert_eq!(
            pool.active_voice_count(),
            1,
            "choking note 60 should leave note 64's own voice untouched"
        );
    }

    #[test]
    fn voice_pool_caps_polyphony_and_steals_oldest() {
        let mut pool = VoicePool::new(2, 48_000.0);
        pool.note_on(60, 0, 1.0, AdsrParams::default(), 1.0);
        pool.note_on(61, 1, 1.0, AdsrParams::default(), 1.0);
        assert_eq!(pool.active_voice_count(), 2);
        pool.note_on(62, 2, 1.0, AdsrParams::default(), 1.0);
        // Still capped at capacity, and the oldest (note 60) should be
        // the one that got stolen, leaving 61 and 62.
        assert_eq!(pool.active_voice_count(), 2);
        let notes: Vec<u8> = pool.voices.iter().map(|v| v.note).collect();
        assert!(!notes.contains(&60), "oldest voice should have been stolen");
        assert!(notes.contains(&61) && notes.contains(&62));
    }

    #[test]
    fn voice_pool_render_removes_finished_voices() {
        let mut pool = VoicePool::new(4, 1000.0);
        let params = AdsrParams {
            attack_secs: 0.0,
            decay_secs: 0.0,
            sustain_level: 1.0,
            release_secs: 0.001,
            ..Default::default()
        };
        pool.note_on(60, 0, 1.0, params, 1.0);
        pool.note_off(60, true);
        let source = vec![0.0f32; 100];
        let mut out = vec![0.0f32; 50];
        for _ in 0..10 {
            pool.render(&source[..], InterpolationQuality::Cubic, &mut out);
        }
        assert_eq!(
            pool.active_voice_count(),
            0,
            "voice should have finished its release and been dropped"
        );
    }

    #[test]
    fn voice_pool_note_off_without_gate_does_not_choke_the_voice() {
        // Same `release_secs` as `voice_pool_render_removes_finished_
        // voices` above (short enough that a *gated* note-off would
        // finish the voice within these same render calls) but `gate:
        // false` -- proves the Sampler's own "Envelope off" case (a
        // note-off must not choke the sample early, per the user's own
        // explicit ask) leaves the voice playing at full level past
        // note-off instead.
        let mut pool = VoicePool::new(4, 1000.0);
        let params = AdsrParams {
            attack_secs: 0.0,
            decay_secs: 0.0,
            sustain_level: 1.0,
            release_secs: 0.001,
            ..Default::default()
        };
        pool.note_on(60, 0, 1.0, params, 1.0);
        pool.note_off(60, false);
        // Long enough that the voice's own playhead can't reach the end
        // within these render calls -- isolates "did the ungated
        // release choke it" from "did it just run off the source".
        let source = vec![0.0f32; 1_000_000];
        let mut out = vec![0.0f32; 50];
        for _ in 0..10 {
            pool.render(&source[..], InterpolationQuality::Cubic, &mut out);
        }
        assert_eq!(
            pool.active_voice_count(),
            1,
            "an ungated note-off must not choke the voice -- it should keep playing at full level"
        );
    }

    #[test]
    fn voice_pool_note_off_without_gate_still_records_release_started_at() {
        // `gate: false` skips the envelope's own release, but a
        // `LoopMode::UntilRelease` source still needs to know *when*
        // the key lifted so it can stop wrapping -- that must keep
        // working regardless of whether the envelope itself reacts.
        let mut pool = VoicePool::new(4, 1000.0);
        let params = AdsrParams {
            attack_secs: 0.0,
            decay_secs: 0.0,
            sustain_level: 1.0,
            release_secs: 0.001,
            ..Default::default()
        };
        pool.note_on(60, 0, 1.0, params, 1.0);
        pool.note_off(60, false);
        let (_, released) = pool.newest_voice_playhead().unwrap();
        assert_eq!(
            released,
            Some(0),
            "release point must still be recorded even when the envelope itself isn't gated"
        );
    }

    #[test]
    fn render_stereo_advances_the_playhead_only_once_per_output_sample() {
        // A mono source, played through both stereo output channels at
        // once, should read the *same* sequence of samples on each
        // side — not advance twice as fast just because two output
        // buffers are being filled. This is a regression test for
        // exactly the mistake `render`+`render` (once per channel, same
        // voice) would make: double-advancing the shared playhead.
        let source: Vec<f32> = (0..20).map(|i| i as f32).collect();
        let mut pool = VoicePool::new(1, 1000.0);
        let sustained = AdsrParams {
            attack_secs: 0.0,
            decay_secs: 0.0,
            sustain_level: 1.0,
            release_secs: 0.0,
            ..Default::default()
        };
        pool.note_on(60, 0, 1.0, sustained, 1.0);
        let mut out_l = vec![0.0f32; 10];
        let mut out_r = vec![0.0f32; 10];
        pool.render_stereo(
            &source[..],
            &source[..],
            InterpolationQuality::None,
            &mut out_l,
            &mut out_r,
        );
        let expected: Vec<f32> = (0..10).map(|i| i as f32).collect();
        assert_eq!(out_l, expected);
        assert_eq!(out_r, expected);
    }

    #[test]
    fn max_active_playback_ratio_tracks_the_fastest_voice() {
        let mut pool = VoicePool::new(4, 1000.0);
        assert_eq!(pool.max_active_playback_ratio(), None);
        let params = AdsrParams::default();
        pool.note_on(60, 0, 1.2, params, 1.0);
        pool.note_on(61, 1, 3.5, params, 1.0);
        pool.note_on(62, 2, 0.5, params, 1.0);
        assert!((pool.max_active_playback_ratio().unwrap() - 3.5).abs() < 1e-6);
    }

    #[test]
    fn newest_voice_playhead_tracks_the_most_recently_triggered_voice() {
        let mut pool = VoicePool::new(4, 1000.0);
        assert_eq!(pool.newest_voice_playhead(), None);
        let params = AdsrParams {
            attack_secs: 0.0,
            decay_secs: 0.0,
            sustain_level: 1.0,
            release_secs: 0.0,
            ..Default::default()
        };
        pool.note_on(60, 0, 1.0, params, 1.0);
        let source = vec![0.0f32; 100];
        let mut out = vec![0.0f32; 10];
        pool.render(&source[..], InterpolationQuality::None, &mut out);
        let (first_playhead, released) = pool.newest_voice_playhead().unwrap();
        assert!((first_playhead - 10.0).abs() < 1e-6);
        assert_eq!(released, None);

        // A second, newer voice takes over as "newest".
        pool.note_on(64, 1, 1.0, params, 1.0);
        let (second_playhead, _) = pool.newest_voice_playhead().unwrap();
        assert_eq!(
            second_playhead, 0.0,
            "the just-triggered voice should now be reported, not the older one"
        );

        pool.note_off(64, true);
        let (_, released) = pool.newest_voice_playhead().unwrap();
        assert_eq!(released, Some(0));
    }

    #[test]
    fn render_and_collect_finished_reports_note_and_note_id() {
        let mut pool = VoicePool::new(4, 1000.0);
        let params = AdsrParams {
            attack_secs: 0.0,
            decay_secs: 0.0,
            sustain_level: 1.0,
            release_secs: 0.0001,
            ..Default::default()
        };
        pool.note_on(64, 42, 1.0, params, 1.0);
        pool.note_off(64, true);
        let source = vec![0.0f32; 100];
        let mut out = vec![0.0f32; 50];
        let mut all_finished = Vec::new();
        for _ in 0..10 {
            all_finished.extend(pool.render_and_collect_finished(
                &source[..],
                InterpolationQuality::Cubic,
                &mut out,
            ));
        }
        assert_eq!(all_finished, vec![(64u8, 42i64)]);
    }

    // --- Spectrum-inspection aliasing test (the phase-1 acceptance check) ---

    /// A `sin(2*pi*f*i/fs)` generator driven by complex rotation instead
    /// of evaluating `sin` of a large, ever-growing angle directly —
    /// same technique and same reasoning as `crates/biquad`'s own
    /// `SineGen`: rotation only ever multiplies by a fixed-magnitude
    /// step each sample, so it doesn't lose precision over a long run
    /// the way evaluating `sin(2*pi*f*t)` for large `t` does in `f32`.
    struct SineGen {
        re: f32,
        im: f32,
        step_re: f32,
        step_im: f32,
        sample_count: u32,
    }

    impl SineGen {
        fn new(freq_hz: f32, sample_rate: f32) -> Self {
            let (step_im, step_re) = (2.0 * PI * freq_hz / sample_rate).sin_cos();
            Self {
                re: 1.0,
                im: 0.0,
                step_re,
                step_im,
                sample_count: 0,
            }
        }

        fn fill(&mut self, out: &mut [f32]) {
            for slot in out.iter_mut() {
                *slot = self.im;
                let (re, im) = (self.re, self.im);
                self.re = re * self.step_re - im * self.step_im;
                self.im = re * self.step_im + im * self.step_re;
                self.sample_count += 1;
                if self.sample_count.is_multiple_of(256) {
                    let mag = (self.re * self.re + self.im * self.im).sqrt();
                    self.re /= mag;
                    self.im /= mag;
                }
            }
        }
    }

    /// Renders a pure `source_freq_hz` tone through a single voice at
    /// `playback_ratio`, then returns the peak of the output's magnitude
    /// spectrum (dB) via `fft::magnitude_spectrum_db`, skipping a small
    /// guard band around DC (where a filter's own settling, not
    /// aliasing, could otherwise show up).
    ///
    /// The test picks `source_freq_hz` and `playback_ratio` so that
    /// `source_freq_hz * playback_ratio` — the frequency this tone would
    /// need to land at post-shift — comfortably exceeds the output's own
    /// Nyquist. That frequency therefore has **no legitimate
    /// representation at all** in the output: a properly band-limited
    /// resampler should produce a near-silent block (that energy simply
    /// can't be represented and should be filtered away before it gets
    /// the chance to fold anywhere), while a non-band-limited one (plain
    /// nearest-neighbor) has nothing stopping it from aliasing that
    /// energy down to some spurious lower frequency at close to full
    /// amplitude. This sidesteps needing to predict *which* frequency a
    /// given interpolator's error aliases to (interpolation error isn't
    /// a clean linear operation, so that varies by method) — instead it
    /// just asks "how much energy survives *anywhere*," which is exactly
    /// the question that matters for whether the aliasing was actually
    /// suppressed.
    fn peak_spectrum_db_for_unrepresentable_pitch_up(
        source_freq_hz: f32,
        playback_ratio_value: f32,
        quality: InterpolationQuality,
        sample_rate: f32,
    ) -> f32 {
        const FFT_LEN: usize = 4096;
        // Generate enough source material that a voice playing at
        // `playback_ratio_value` still fills the whole analysis window
        // (a voice reading faster than 1:1 consumes source faster than
        // it produces output).
        let source_len = FFT_LEN * 3 + 64;
        let mut source = vec![0.0f32; source_len];
        SineGen::new(source_freq_hz, sample_rate).fill(&mut source);

        let mut pool = VoicePool::new(1, sample_rate);
        let sustained = AdsrParams {
            attack_secs: 0.0,
            decay_secs: 0.0,
            sustain_level: 1.0,
            release_secs: 0.0,
            ..Default::default()
        };
        pool.note_on(60, 0, playback_ratio_value, sustained, 1.0);

        // Cubic quality at ratio > 1 now requires the caller to
        // band-limit the source *before* rendering — see
        // `band_limited_copy`'s own doc comment for why `resampling`
        // can't safely do this internally for every kind of source.
        let filtered;
        let render_source: &[f32] =
            if quality == InterpolationQuality::Cubic && playback_ratio_value > 1.0 {
                let cutoff = anti_alias_cutoff_hz(playback_ratio_value, sample_rate);
                filtered = band_limited_copy(&source[..], cutoff, sample_rate);
                &filtered
            } else {
                &source
            };

        let mut out = vec![0.0f32; FFT_LEN];
        pool.render(render_source, quality, &mut out);

        let window = fft::hann_window(FFT_LEN);
        let spectrum = fft::magnitude_spectrum_db(&out, &window);
        let guard_bins = 4;
        spectrum[guard_bins..]
            .iter()
            .cloned()
            .fold(f32::NEG_INFINITY, f32::max)
    }

    /// Source tone just under the source's own Nyquist (valid on its
    /// own), and a ratio chosen so `SOURCE_FREQ * RATIO` (50kHz) lands
    /// far past the 48kHz output's own Nyquist (24kHz) — see
    /// `peak_spectrum_db_for_unrepresentable_pitch_up`'s own doc comment
    /// for why that makes "how much energy survives" the right measure.
    const ALIAS_TEST_SAMPLE_RATE: f32 = 48_000.0;
    const ALIAS_TEST_SOURCE_FREQ: f32 = 20_000.0;
    const ALIAS_TEST_RATIO: f32 = 2.5;

    #[test]
    fn nearest_neighbor_aliases_badly_at_high_pitch_ratio_negative_control() {
        // Proves the measurement itself is sensitive: nearest-neighbor
        // resampling has no anti-aliasing at all, so a source tone with
        // nowhere legitimate to go post-shift must still show up at
        // close to full scale *somewhere* in the spectrum, or this test
        // methodology isn't actually measuring aliasing.
        let peak = peak_spectrum_db_for_unrepresentable_pitch_up(
            ALIAS_TEST_SOURCE_FREQ,
            ALIAS_TEST_RATIO,
            InterpolationQuality::None,
            ALIAS_TEST_SAMPLE_RATE,
        );
        eprintln!("[None] peak={peak:.1}dB");
        assert!(peak > -6.0, "nearest-neighbor should show strong (near full-scale) aliased energy with no anti-aliasing at all, got {peak:.1}dB");
    }

    #[test]
    fn cubic_with_anti_alias_filter_suppresses_aliasing_at_high_pitch_ratio() {
        let none_peak = peak_spectrum_db_for_unrepresentable_pitch_up(
            ALIAS_TEST_SOURCE_FREQ,
            ALIAS_TEST_RATIO,
            InterpolationQuality::None,
            ALIAS_TEST_SAMPLE_RATE,
        );
        let cubic_peak = peak_spectrum_db_for_unrepresentable_pitch_up(
            ALIAS_TEST_SOURCE_FREQ,
            ALIAS_TEST_RATIO,
            InterpolationQuality::Cubic,
            ALIAS_TEST_SAMPLE_RATE,
        );
        eprintln!("[Cubic] peak={cubic_peak:.1}dB (nearest-neighbor peak was {none_peak:.1}dB)");
        assert!(
            cubic_peak < none_peak - 15.0,
            "cubic path's anti-aliasing filter should suppress this by at least 15dB relative to unfiltered nearest-neighbor; got cubic={cubic_peak:.1}dB vs none={none_peak:.1}dB"
        );
    }

    // --- release_anchor plumbing (what `crates/sample_asset`'s
    // `LoopMode::UntilRelease` will build on) ---------------------------

    /// A trivial looping source: wraps every read into `[0, LOOP_LEN)`
    /// unconditionally while `release_anchor` is `None`; once given a
    /// `Some(anchor)`, stops wrapping and reads linearly from
    /// `anchor`'s own wrapped position onward — exactly the contract
    /// `PlaybackSource::read`'s own doc comment describes for a
    /// `LoopMode::UntilRelease` source, minus the actual crossfade
    /// (irrelevant to what this test is checking: that `Voice`/
    /// `VoicePool` correctly capture and thread the anchor through, not
    /// that looping/crossfading itself is correct — that's
    /// `crates/sample_asset`'s own job).
    struct FakeForeverLoopingSource {
        loop_len: i64,
    }

    impl PlaybackSource for FakeForeverLoopingSource {
        fn len(&self) -> usize {
            i64::MAX as usize
        }

        fn read(&self, i: i64, release_anchor: Option<i64>) -> f32 {
            let wrap = |idx: i64| -> i64 { idx.rem_euclid(self.loop_len) };
            let wrapped = match release_anchor {
                None => wrap(i),
                Some(anchor) => {
                    let anchor_wrapped = wrap(anchor);
                    let offset = anchor - anchor_wrapped;
                    i - offset
                }
            };
            // A distinctive per-index value (not just 0/1) so a test can
            // tell exactly which underlying index got read back out.
            wrapped as f32
        }
    }

    #[test]
    fn forever_looping_source_never_finishes_on_length_alone() {
        let source = FakeForeverLoopingSource { loop_len: 8 };
        let mut pool = VoicePool::new(1, 1000.0);
        let sustained = AdsrParams {
            attack_secs: 0.0,
            decay_secs: 0.0,
            sustain_level: 1.0,
            release_secs: 0.0,
            ..Default::default()
        };
        pool.note_on(60, 0, 1.0, sustained, 1.0);
        let mut out = vec![0.0f32; 10_000];
        pool.render(&source, InterpolationQuality::None, &mut out);
        assert_eq!(
            pool.active_voice_count(),
            1,
            "a held, looping voice should never finish just from running past its loop length"
        );
    }

    #[test]
    fn release_anchor_is_captured_once_and_continues_linearly_past_it() {
        let source = FakeForeverLoopingSource { loop_len: 8 };
        let mut pool = VoicePool::new(1, 1000.0);
        // A release long enough that the envelope's own amplitude decay
        // over the handful of samples this test inspects is negligible
        // (this test is about `release_anchor` threading, not envelope
        // shape — that's the ADSR tests' job) — so `out2` should track
        // the fake source's raw index-as-value output almost exactly.
        let params = AdsrParams {
            attack_secs: 0.0,
            decay_secs: 0.0,
            sustain_level: 1.0,
            release_secs: 1000.0,
            ..Default::default()
        };
        pool.note_on(60, 0, 1.0, params, 1.0);

        // No release yet: reads keep wrapping into [0, 8) forever.
        let mut out = vec![0.0f32; 20];
        pool.render(&source, InterpolationQuality::None, &mut out);
        assert!(
            out.iter().all(|&v| (0.0..8.0).contains(&v)),
            "unreleased voice should stay wrapped inside the loop: {out:?}"
        );

        // Release right after those 20 samples (raw playhead is now
        // 20.0) and keep rendering: from here on, reads should continue
        // *linearly* from the wrapped position at the moment of
        // release (20 wraps to 4), not keep looping.
        pool.note_off(60, true);
        let mut out2 = vec![0.0f32; 10];
        pool.render(&source, InterpolationQuality::None, &mut out2);
        for (k, &got) in out2.iter().enumerate() {
            let expected = (4 + k) as f32;
            assert!((got - expected).abs() < 0.01, "sample {k}: post-release reads should continue linearly from the release-instant wrapped position, got {got} expected ~{expected}");
        }
    }

    #[test]
    fn sinc_suppresses_aliasing_at_high_pitch_ratio() {
        let none_peak = peak_spectrum_db_for_unrepresentable_pitch_up(
            ALIAS_TEST_SOURCE_FREQ,
            ALIAS_TEST_RATIO,
            InterpolationQuality::None,
            ALIAS_TEST_SAMPLE_RATE,
        );
        let sinc_peak = peak_spectrum_db_for_unrepresentable_pitch_up(
            ALIAS_TEST_SOURCE_FREQ,
            ALIAS_TEST_RATIO,
            InterpolationQuality::Sinc,
            ALIAS_TEST_SAMPLE_RATE,
        );
        eprintln!("[Sinc] peak={sinc_peak:.1}dB (nearest-neighbor peak was {none_peak:.1}dB)");
        assert!(
            sinc_peak < none_peak - 15.0,
            "sinc path should suppress this by at least 15dB relative to unfiltered nearest-neighbor; got sinc={sinc_peak:.1}dB vs none={none_peak:.1}dB"
        );
    }
}
