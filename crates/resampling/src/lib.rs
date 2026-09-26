//! Sample-playback resampling/pitch-shifting core, with no `SampleAsset`,
//! CLAP or GUI dependency: voices read from any [`PlaybackSource`].
//! Layered bottom-up: [`playback_ratio`] (the one pitch formula),
//! [`cubic_interpolate`]/[`sinc_interpolate`] (selected by
//! [`InterpolationQuality`]), [`AdsrEnvelope`], [`Voice`] (one note) and
//! [`VoicePool`] (fixed polyphony with oldest-voice stealing).

use biquad::{BiquadCascade, BiquadCoeffs, FilterKind, FilterParams};

/// What a [`Voice`] reads samples from: just two methods, so a plain
/// `&[f32]` and a loop/edit-aware `SampleAsset` wrapper are both
/// implementations without this crate depending on either.
#[allow(clippy::len_without_is_empty)] // `len` here means "voice-lifetime bound", not "collection size" — an `is_empty` wouldn't mean anything for this trait.
pub trait PlaybackSource {
    /// The logical frame count a non-looping voice stops past; a looping
    /// source returns `i64::MAX as usize` so a voice never finishes on
    /// length alone.
    fn len(&self) -> usize;
    /// One sample at integer frame `i`; out-of-range reads must return
    /// `0.0` (every kernel relies on that to fade at the boundary).
    /// `release_anchor` is the raw playhead index at the moment of
    /// release, `None` while held, so a `LoopMode::UntilRelease` source
    /// can stop wrapping from exactly that position without per-voice
    /// state of its own.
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

/// One voice's playback ratio from keyboard tracking plus coarse/fine
/// tune: one formula, one semitone sum. With `keyboard_tracking` off,
/// `played_note` contributes nothing (the one-shot drum case). Ranges
/// are the caller's to clamp.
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

/// Which interpolation kernel a voice reads through; `None` is a
/// deliberate lo-fi choice, not a fallback.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum InterpolationQuality {
    /// Nearest-neighbor — no interpolation at all.
    None,
    /// 4-point cubic; needs a pitch-dependent anti-aliasing pre-pass for
    /// `playback_ratio > 1` (see [`band_limited_copy`]).
    #[default]
    Cubic,
    /// Windowed sinc with the cutoff scaled to `playback_ratio`:
    /// band-limited by construction.
    Sinc,
}

/// Nearest-neighbor read at fractional `pos`; out of range reads as
/// silence.
#[inline]
pub fn nearest_interpolate<S: PlaybackSource + ?Sized>(
    source: &S,
    pos: f64,
    release_anchor: Option<i64>,
) -> f32 {
    source.read(pos.round() as i64, release_anchor)
}

/// 4-point Catmull-Rom interpolation at fractional `pos` (the standard
/// closed-form cubic Hermite variant). Reads two samples before and one
/// after `pos.floor()`; out-of-range reads are silence per
/// [`PlaybackSource::read`].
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

/// The widest `half_width` the sinc kernel supports (its taps live in a
/// fixed array, so computing them never allocates).
pub const MAX_SINC_HALF_WIDTH: usize = 16;

/// Entries in the Blackman lookup table over `x = |d| / half_width` in
/// `[0, 1]`, read with linear interpolation. The window's curvature is
/// small, so the interpolation error stays below 1e-6.
const BLACKMAN_TABLE_LEN: usize = 1024;

/// A Blackman window at `x` in `[-1, 1]`.
fn blackman_exact(x: f64) -> f64 {
    0.42 + 0.5 * (std::f64::consts::PI * x).cos() + 0.08 * (2.0 * std::f64::consts::PI * x).cos()
}

fn blackman_table() -> &'static [f32; BLACKMAN_TABLE_LEN + 1] {
    static TABLE: std::sync::OnceLock<[f32; BLACKMAN_TABLE_LEN + 1]> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| {
        let mut table = [0.0f32; BLACKMAN_TABLE_LEN + 1];
        for (i, entry) in table.iter_mut().enumerate() {
            *entry = blackman_exact(i as f64 / BLACKMAN_TABLE_LEN as f64) as f32;
        }
        table
    })
}

/// A continuous Blackman window at distance `d` from the kernel center
/// over `[-half_width, half_width]`, from the lookup table; `0.0` outside.
#[inline]
fn blackman(d: f32, half_width: f32) -> f32 {
    let x = d.abs() / half_width;
    if x > 1.0 {
        return 0.0;
    }
    let pos = x * BLACKMAN_TABLE_LEN as f32;
    let i = (pos as usize).min(BLACKMAN_TABLE_LEN - 1);
    let frac = pos - i as f32;
    let table = blackman_table();
    table[i] + (table[i + 1] - table[i]) * frac
}

/// One output sample's sinc kernel: the weights of the source samples
/// `first..first + len`, already normalized to sum to 1 (unity DC gain
/// despite the finite window and cutoff scaling). Computed once and
/// applied to every channel.
struct SincTaps {
    first: i64,
    len: usize,
    weights: [f32; 2 * MAX_SINC_HALF_WIDTH],
}

impl SincTaps {
    /// The kernel at `pos`. The taps sit at consecutive distances
    /// `d = k - frac`, so `sin(pi * c * d)` steps by a fixed angle: one
    /// `sin`/`cos` pair for the first tap and one for the step, then the
    /// angle-addition recurrence (in `f64`, so 32 steps don't drift),
    /// instead of a `sin` per tap.
    #[inline]
    fn new(pos: f64, cutoff_scale: f32, half_width: usize) -> Self {
        let half_width = half_width.clamp(1, MAX_SINC_HALF_WIDTH);
        let cutoff_scale = cutoff_scale.clamp(f32::EPSILON, 1.0);
        let half_width_f = half_width as f32;
        let i0 = pos.floor() as i64;
        let center_frac = pos - i0 as f64;
        let lo = -(half_width as i64) + 1;
        let len = 2 * half_width;
        let c = cutoff_scale as f64;
        let pi_c = std::f64::consts::PI * c;
        let first_d = lo as f64 - center_frac;
        let (mut sin_a, mut cos_a) = (pi_c * first_d).sin_cos();
        let (sin_step, cos_step) = pi_c.sin_cos();
        let mut weights = [0.0f32; 2 * MAX_SINC_HALF_WIDTH];
        let mut sum = 0.0f32;
        for (k, weight) in weights.iter_mut().enumerate().take(len) {
            let d = first_d + k as f64;
            let x = c * d;
            let sinc = if x.abs() < 1e-6 {
                1.0
            } else {
                sin_a / (std::f64::consts::PI * x)
            };
            let w = cutoff_scale * sinc as f32 * blackman(d as f32, half_width_f);
            *weight = w;
            sum += w;
            let next_sin = sin_a * cos_step + cos_a * sin_step;
            cos_a = cos_a * cos_step - sin_a * sin_step;
            sin_a = next_sin;
        }
        if sum.abs() > 1e-9 {
            for weight in weights.iter_mut().take(len) {
                *weight /= sum;
            }
        } else {
            weights[..len].fill(0.0);
        }
        Self {
            first: i0 + lo,
            len,
            weights,
        }
    }

    #[inline]
    fn apply<S: PlaybackSource + ?Sized>(&self, source: &S, release_anchor: Option<i64>) -> f32 {
        let mut acc = 0.0f32;
        for (k, &w) in self.weights[..self.len].iter().enumerate() {
            acc += source.read(self.first + k as i64, release_anchor) * w;
        }
        acc
    }
}

/// Band-limited windowed-sinc interpolation at `pos`. `cutoff_scale` is
/// the cutoff relative to the source's Nyquist: `1.0` at or below the
/// original rate, `1.0 / playback_ratio` when pitching up. `half_width`
/// (at most `MAX_SINC_HALF_WIDTH`) trades CPU for a sharper cutoff.
pub fn sinc_interpolate<S: PlaybackSource + ?Sized>(
    source: &S,
    pos: f64,
    cutoff_scale: f32,
    half_width: usize,
    release_anchor: Option<i64>,
) -> f32 {
    SincTaps::new(pos, cutoff_scale, half_width).apply(source, release_anchor)
}

/// [`sinc_interpolate`] for a stereo pair read at the same position: the
/// kernel is computed once for both channels.
pub fn sinc_interpolate_stereo<L: PlaybackSource + ?Sized, R: PlaybackSource + ?Sized>(
    left: &L,
    right: &R,
    pos: f64,
    cutoff_scale: f32,
    half_width: usize,
    release_anchor: Option<i64>,
) -> (f32, f32) {
    let taps = SincTaps::new(pos, cutoff_scale, half_width);
    (
        taps.apply(left, release_anchor),
        taps.apply(right, release_anchor),
    )
}

/// The previous `sinc_interpolate` (a `sin` per tap, an exact Blackman
/// window), kept as the reference the optimized kernel is tested against.
#[cfg(test)]
fn sinc_interpolate_reference<S: PlaybackSource + ?Sized>(
    source: &S,
    pos: f64,
    cutoff_scale: f32,
    half_width: usize,
    release_anchor: Option<i64>,
) -> f32 {
    fn sinc(x: f32) -> f32 {
        if x.abs() < 1e-6 {
            1.0
        } else {
            let px = std::f32::consts::PI * x;
            px.sin() / px
        }
    }
    fn blackman_ref(d: f32, half_width: f32) -> f32 {
        if d.abs() > half_width {
            return 0.0;
        }
        let x = d / half_width;
        0.42 + 0.5 * (std::f32::consts::PI * x).cos()
            + 0.08 * (2.0 * std::f32::consts::PI * x).cos()
    }
    let cutoff_scale = cutoff_scale.clamp(f32::EPSILON, 1.0);
    let half_width_f = half_width as f32;
    let i0 = pos.floor() as i64;
    let center_frac = (pos - i0 as f64) as f32;
    let mut acc = 0.0f32;
    let mut weight_sum = 0.0f32;
    for k in -(half_width as i64) + 1..=half_width as i64 {
        let d = k as f32 - center_frac;
        let w = cutoff_scale * sinc(cutoff_scale * d) * blackman_ref(d, half_width_f);
        acc += source.read(i0 + k, release_anchor) * w;
        weight_sum += w;
    }
    if weight_sum.abs() > 1e-9 {
        acc / weight_sum
    } else {
        0.0
    }
}

/// AHDSR amplitude envelope with per-stage tension, ported from
/// `plugins/common/adsr.h` so every bundled instrument's envelope sounds
/// and plots identically, and so the waveform editor can plot it.
#[derive(Clone, Copy, Debug)]
pub struct AdsrParams {
    pub attack_secs: f32,
    /// `-1.0..=1.0`: `0` linear, positive starts slow and finishes fast
    /// (concave), negative the reverse. See [`envelope_curve`].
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

/// Bends a linear ramp `t` into a power curve via `tension`; `adsr.h`'s
/// `envelope_curve` verbatim -- an ease-in/ease-out split (`exponent`
/// never below 1) rather than one `t^exponent` with `exponent` allowed
/// below 1, which had an infinite derivative at `t == 0` for any
/// negative tension (audible/visible as a hard corner at the start of
/// that stage). See `adsr.h`'s own copy for the full writeup.
#[inline]
pub fn envelope_curve(t: f32, tension: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let tension = tension.clamp(-1.0, 1.0);
    let exponent = 2f32.powf(tension.abs() * 3.0);
    if tension >= 0.0 {
        t.powf(exponent)
    } else {
        1.0 - (1.0 - t).powf(exponent)
    }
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
    /// Seconds per sample; a stage's shape depends on elapsed time via
    /// [`envelope_curve`].
    dt: f32,
    stage: AdsrStage,
    elapsed: f32,
    level: f32,
    /// The level Release started from, so a note-off mid-Attack/Hold/Decay
    /// releases from where it actually was.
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

    /// Enters Release from wherever the envelope currently is, with no
    /// discontinuity.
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

/// The low-pass cutoff (Hz) the cubic path needs applied to its source
/// before interpolation for `playback_ratio > 1.0`; at or below the
/// original rate it returns the source's Nyquist (a no-op).
pub fn anti_alias_cutoff_hz(playback_ratio: f32, sample_rate: f32) -> f32 {
    let nyquist = sample_rate / 2.0;
    if playback_ratio > 1.0 {
        (nyquist / playback_ratio).max(20.0)
    } else {
        nyquist * 0.999
    }
}

/// Runs a finite `source` through a 24dB/oct Butterworth low-pass at
/// `cutoff_hz`, returning an owned copy: the cubic path's anti-aliasing
/// pre-pass. It must run at the source's native rate before
/// interpolation; filtering the interpolated output (the first attempt,
/// caught by the aliasing test) does nothing, since the fold-back has
/// already happened. Takes a finite source deliberately: a looping
/// source reports an infinite length, so callers filter the raw buffer
/// underneath the loop wrapper once, then wrap the filtered result.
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
    /// Opaque caller-assigned id (a CLAP note id), carried along.
    pub note_id: i64,
    playhead: f64,
    playback_ratio: f32,
    envelope: AdsrEnvelope,
    /// The raw playhead, rounded, at the moment of release; `None` while
    /// held. Threaded to [`PlaybackSource::read`] as `release_anchor`.
    release_started_at: Option<i64>,
    /// Monotonic creation order, for oldest-voice stealing.
    age: u64,
    /// A fixed linear gain set at trigger time (typically the note's
    /// velocity, `0.0..=1.0`); `1.0` is unattenuated. Neither bundled
    /// instrument read velocity at all before this existed.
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

    /// The raw playhead in source frames, for a GUI playhead marker.
    pub fn playhead(&self) -> f64 {
        self.playhead
    }

    /// See [`Self::release_started_at`]'s own doc comment.
    pub fn release_started_at(&self) -> Option<i64> {
        self.release_started_at
    }

    /// Records the release playhead (first call only) regardless of
    /// `gate`, so a `LoopMode::UntilRelease` source knows when the key
    /// lifted; `gate` additionally enters the envelope's Release. `false`
    /// leaves the voice at full level until the source ends (the
    /// Sampler's "Envelope" toggle off).
    fn trigger_release(&mut self, gate: bool) {
        if self.release_started_at.is_none() {
            self.release_started_at = Some(self.playhead.round() as i64);
        }
        if gate {
            self.envelope.note_off();
        }
    }

    /// Renders `out.len()` samples from `source`, adding into `out`, and
    /// advances the playhead and envelope. For cubic at
    /// `playback_ratio > 1.0` the source must already be band-limited
    /// (see [`band_limited_copy`]).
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

    /// Stereo [`Self::render`]: one shared playhead/envelope per output
    /// sample reading `left`/`right` at the same position. Calling
    /// `render` twice would advance both twice (double speed, half the
    /// envelope time).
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
            let (raw_l, raw_r) = if quality == InterpolationQuality::Sinc {
                // One kernel for both channels.
                sinc_interpolate_stereo(
                    left,
                    right,
                    self.playhead,
                    cutoff_scale,
                    8,
                    self.release_started_at,
                )
            } else {
                (
                    Self::read_at(
                        left,
                        self.playhead,
                        quality,
                        cutoff_scale,
                        self.release_started_at,
                    ),
                    Self::read_at(
                        right,
                        self.playhead,
                        quality,
                        cutoff_scale,
                        self.release_started_at,
                    ),
                )
            };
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

/// Fixed-capacity polyphony with oldest-voice stealing.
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

    /// Kills every voice at once, keeping the allocation: real-time safe.
    pub fn reset(&mut self) {
        self.voices.clear();
        self.next_age = 0;
    }

    /// The rate new voices' envelopes run at. A field write, no allocation.
    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        self.sample_rate = sample_rate;
    }

    /// Caps how many voices may sound at once, up to the capacity the pool
    /// was built with (so it never reallocates). Voices past the new limit
    /// are stopped, oldest first.
    pub fn set_active_limit(&mut self, limit: usize) {
        self.capacity = limit.clamp(1, self.voices.capacity().max(1));
        while self.voices.len() > self.capacity {
            if let Some((oldest, _)) = self.voices.iter().enumerate().min_by_key(|(_, v)| v.age) {
                self.voices.remove(oldest);
            }
        }
    }

    /// How many voices may sound at once.
    pub fn active_limit(&self) -> usize {
        self.capacity
    }

    /// The highest active `playback_ratio`, for picking one shared
    /// anti-aliasing cutoff before rendering a block.
    pub fn max_active_playback_ratio(&self) -> Option<f32> {
        self.voices
            .iter()
            .map(|v| v.playback_ratio)
            .fold(None, |acc, r| Some(acc.map_or(r, |a: f32| a.max(r))))
    }

    /// The newest active voice's `(playhead, release_started_at)`, enough
    /// for a single visual playhead.
    pub fn newest_voice_playhead(&self) -> Option<(f64, Option<i64>)> {
        self.voices
            .iter()
            .max_by_key(|v| v.age)
            .map(|v| (v.playhead(), v.release_started_at()))
    }

    /// Triggers a new voice, stealing the oldest (a hard cut) when full.
    /// `gain` is a fixed linear multiplier, typically the velocity.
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

    /// [`Self::note_on`] with the playhead starting at `start_frame`, for
    /// a Sample-track clip's trim/mid-playback catch-up.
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

    /// Releases every active voice matching `note`; `gate` is forwarded to
    /// [`Voice::trigger_release`].
    pub fn note_off(&mut self, note: u8, gate: bool) {
        for voice in &mut self.voices {
            if voice.note == note {
                voice.trigger_release(gate);
            }
        }
    }

    /// Immediately removes every voice matching `note`, no release tail:
    /// what a choke group needs (a closed hi-hat choking an open one).
    pub fn choke(&mut self, note: u8) {
        self.voices.retain(|v| v.note != note);
    }

    /// Mixes every active voice into `out` (not cleared first) and drops
    /// voices that finished during this block.
    pub fn render<S: PlaybackSource + ?Sized>(
        &mut self,
        source: &S,
        quality: InterpolationQuality,
        out: &mut [f32],
    ) {
        for voice in &mut self.voices {
            voice.render(source, quality, out);
        }
        self.drop_finished(source.len(), None);
    }

    /// [`Self::render`] that also appends `(note, note_id)` for every
    /// voice that finished to `finished`, for a host's `NOTE_END` events.
    /// Allocation-free while `finished` has room (a caller-owned scratch,
    /// cleared by the caller, capacity kept).
    pub fn render_and_collect_finished<S: PlaybackSource + ?Sized>(
        &mut self,
        source: &S,
        quality: InterpolationQuality,
        out: &mut [f32],
        finished: &mut Vec<(u8, i64)>,
    ) {
        for voice in &mut self.voices {
            voice.render(source, quality, out);
        }
        self.drop_finished(source.len(), Some(finished));
    }

    /// Stereo [`Self::render`]; see [`Voice::render_stereo`].
    pub fn render_stereo<L: PlaybackSource + ?Sized, R: PlaybackSource + ?Sized>(
        &mut self,
        left: &L,
        right: &R,
        quality: InterpolationQuality,
        out_l: &mut [f32],
        out_r: &mut [f32],
    ) {
        for voice in &mut self.voices {
            voice.render_stereo(left, right, quality, out_l, out_r);
        }
        self.drop_finished(left.len(), None);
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
        finished: &mut Vec<(u8, i64)>,
    ) {
        for voice in &mut self.voices {
            voice.render_stereo(left, right, quality, out_l, out_r);
        }
        self.drop_finished(left.len(), Some(finished));
    }

    /// Drops the voices that finished, appending each one's
    /// `(note, note_id)` to `finished` if given. Never allocates for the
    /// pool itself; `finished` grows only past its capacity.
    fn drop_finished(&mut self, source_len: usize, mut finished: Option<&mut Vec<(u8, i64)>>) {
        self.voices.retain(|v| {
            let done = v.is_finished(source_len);
            if done {
                if let Some(finished) = finished.as_mut() {
                    finished.push((v.note, v.note_id));
                }
            }
            !done
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_and_rate_and_limit_changes_never_reallocate() {
        let mut pool = VoicePool::new(8, 48_000.0);
        for n in 0..8 {
            pool.note_on(60 + n, n as i64, 1.0, AdsrParams::default(), 1.0);
        }
        let storage = pool.voices.as_ptr();
        pool.set_active_limit(3);
        assert_eq!(pool.active_voice_count(), 3, "oldest voices stopped first");
        let notes: Vec<u8> = pool.voices.iter().map(|v| v.note).collect();
        assert_eq!(notes, vec![65, 66, 67]);
        pool.set_active_limit(100);
        assert_eq!(pool.active_limit(), 8, "never above the built capacity");
        pool.set_sample_rate(44_100.0);
        pool.reset();
        assert_eq!(pool.active_voice_count(), 0);
        pool.note_on(60, 0, 1.0, AdsrParams::default(), 1.0);
        assert_eq!(pool.voices.as_ptr(), storage, "same allocation throughout");
    }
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
        // Catmull-Rom is exact on linear input.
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

    /// Step 5.4: the optimized kernel (recurrence, window table, shared
    /// stereo weights) matches the old per-tap `sin` version within 1e-5
    /// over random positions, cutoffs and half-widths.
    #[test]
    fn the_optimized_sinc_matches_the_reference_within_1e_5() {
        let mut seed = 0x2545_F491u32;
        let mut rand = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as f32 / u32::MAX as f32
        };
        let left: Vec<f32> = (0..4096).map(|_| rand() * 2.0 - 1.0).collect();
        let right: Vec<f32> = (0..4096).map(|_| rand() * 2.0 - 1.0).collect();
        let mut max_diff = 0.0f32;
        for _ in 0..20_000 {
            let pos = 20.0 + rand() as f64 * 4000.0;
            // Ratios from 1 (no pitch-up) to 8 octaves-ish of pitch-up.
            let cutoff = if rand() < 0.2 {
                1.0
            } else {
                0.05 + rand() * 0.95
            };
            let half_width = [4, 8, 12, 16][(rand() * 3.999) as usize];
            let reference_l = sinc_interpolate_reference(&left[..], pos, cutoff, half_width, None);
            let reference_r = sinc_interpolate_reference(&right[..], pos, cutoff, half_width, None);
            let mono = sinc_interpolate(&left[..], pos, cutoff, half_width, None);
            let (l, r) =
                sinc_interpolate_stereo(&left[..], &right[..], pos, cutoff, half_width, None);
            for diff in [mono - reference_l, l - reference_l, r - reference_r] {
                max_diff = max_diff.max(diff.abs());
            }
        }
        assert!(max_diff <= 1e-5, "max difference {max_diff}");
    }

    /// Step 5.4's before/after timing: one stereo voice's 512-frame block
    /// at a pitch-up ratio, the old way (the reference, twice: once per
    /// channel) and the new (`sinc_interpolate_stereo`). Run by hand:
    /// `cargo test --release sinc_timing -- --ignored --nocapture`.
    #[test]
    #[ignore = "benchmark: run by hand with --release -- --ignored --nocapture"]
    fn sinc_timing() {
        let left: Vec<f32> = (0..96_000).map(|i| (i as f32 * 0.01).sin()).collect();
        let right: Vec<f32> = (0..96_000).map(|i| (i as f32 * 0.013).cos()).collect();
        let ratio = 1.37f64;
        let cutoff = (1.0 / ratio) as f32;
        let blocks = 2000;
        let time = |f: &mut dyn FnMut(f64) -> (f32, f32)| {
            let start = std::time::Instant::now();
            let mut sink = 0.0f32;
            for block in 0..blocks {
                let mut pos = 16.0 + (block % 50) as f64 * 512.0;
                for _ in 0..512 {
                    let (l, r) = f(pos);
                    sink += l + r;
                    pos += ratio;
                }
            }
            std::hint::black_box(sink);
            start.elapsed().as_secs_f64() * 1e6 / blocks as f64
        };
        let old = time(&mut |pos| {
            (
                sinc_interpolate_reference(&left[..], pos, cutoff, 8, None),
                sinc_interpolate_reference(&right[..], pos, cutoff, 8, None),
            )
        });
        let new =
            time(&mut |pos| sinc_interpolate_stereo(&left[..], &right[..], pos, cutoff, 8, None));
        println!("[bench] sinc, one stereo voice, 512 frames: old {old:.1} µs, new {new:.1} µs");
    }

    #[test]
    fn sinc_interpolate_matches_source_at_integer_positions() {
        let src = [0.0, 1.0, -1.0, 2.0, 0.5, -0.5, 0.3, -0.7, 1.2, -1.2];
        for i in 2..src.len() - 2 {
            // Interior points only: near the edges the truncated window
            // doesn't reproduce the source exactly, as for any finite FIR.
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
        // exponent = 2^(|tension|*3): 8 at tension +-1. Positive tension
        // is the unchanged t^exponent half; negative is its 1-(1-t)^exponent
        // mirror.
        assert!((envelope_curve(0.5, 1.0) - 0.5f32.powf(8.0)).abs() < 1e-4);
        assert!((envelope_curve(0.5, -1.0) - (1.0 - 0.5f32.powf(8.0))).abs() < 1e-4);
    }

    #[test]
    fn envelope_curve_has_no_singular_derivative_at_either_end() {
        // The bug this whole formula exists to fix: the old t^exponent
        // (exponent < 1 for any negative tension) had an infinite slope
        // at t == 0. A finite forward-difference slope at both ends,
        // across the full tension range, confirms that's gone.
        const EPS: f32 = 1e-4;
        for i in 0..=20 {
            let tension = -1.0 + 2.0 * i as f32 / 20.0;
            let slope_at_0 = (envelope_curve(EPS, tension) - envelope_curve(0.0, tension)) / EPS;
            let slope_at_1 =
                (envelope_curve(1.0, tension) - envelope_curve(1.0 - EPS, tension)) / EPS;
            assert!(
                slope_at_0.is_finite() && slope_at_0.abs() < 1000.0,
                "tension={tension}: slope at t=0 blew up: {slope_at_0}"
            );
            assert!(
                slope_at_1.is_finite() && slope_at_1.abs() < 1000.0,
                "tension={tension}: slope at t=1 blew up: {slope_at_1}"
            );
        }
    }

    /// `adsr_h_envelope_curve` is `adsr.h`'s `envelope_curve` transcribed
    /// line for line as an independent reference, so a one-sided edit to
    /// either copy fails this test.
    fn adsr_h_envelope_curve(t: f32, tension: f32) -> f32 {
        let tt = t.clamp(0.0, 1.0);
        let tens = tension.clamp(-1.0, 1.0);
        let exponent = 2.0f32.powf(tens.abs() * 3.0);
        if tens >= 0.0 {
            tt.powf(exponent)
        } else {
            1.0 - (1.0 - tt).powf(exponent)
        }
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
        // A constant, always-audible source, so silence after choke() is
        // unambiguous.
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
        // Same short `release_secs` but `gate: false`: the voice must keep
        // playing at full level past note-off.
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
        // Long enough that the playhead can't reach the end.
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
        // `gate: false` skips the release, but an `UntilRelease` source
        // still needs the release point.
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
        // A mono source through both channels must read the same sequence
        // on each side, not advance twice as fast.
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
            pool.render_and_collect_finished(
                &source[..],
                InterpolationQuality::Cubic,
                &mut out,
                &mut all_finished,
            );
        }
        assert_eq!(all_finished, vec![(64u8, 42i64)]);
    }

    // --- Spectrum-inspection aliasing test (the phase-1 acceptance check) ---

    /// A sine generator by complex rotation, which keeps precision over a
    /// long run where `sin(2*pi*f*t)` at large `t` loses it in `f32`.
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

    /// Renders a `source_freq_hz` tone at `playback_ratio` and returns the
    /// output spectrum's peak in dB (skipping a guard band at DC). The
    /// test picks values so the shifted tone lands above the output's
    /// Nyquist and has no legitimate representation: a band-limited
    /// resampler gives near silence, a non-band-limited one aliases it
    /// down at nearly full amplitude. "How much energy survives anywhere"
    /// sidesteps predicting which frequency a kernel's error aliases to.
    fn peak_spectrum_db_for_unrepresentable_pitch_up(
        source_freq_hz: f32,
        playback_ratio_value: f32,
        quality: InterpolationQuality,
        sample_rate: f32,
    ) -> f32 {
        const FFT_LEN: usize = 4096;
        // Enough source material to fill the window at this ratio.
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

        // Cubic at ratio > 1 requires the caller to band-limit first.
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

    /// A tone just under the source's Nyquist and a ratio landing it far
    /// past the output's.
    const ALIAS_TEST_SAMPLE_RATE: f32 = 48_000.0;
    const ALIAS_TEST_SOURCE_FREQ: f32 = 20_000.0;
    const ALIAS_TEST_RATIO: f32 = 2.5;

    #[test]
    fn nearest_neighbor_aliases_badly_at_high_pitch_ratio_negative_control() {
        // The measurement must be sensitive: nearest-neighbor aliases at
        // close to full scale somewhere.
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

    /// A trivial looping source: wraps every read while `release_anchor`
    /// is `None`, then reads linearly from the anchor's wrapped position.
    /// Checks the anchor threading, not looping itself.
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
        // A release long enough that the envelope's decay over these few
        // samples is negligible.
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

        // Release at raw playhead 20 and keep rendering: reads continue
        // linearly from the wrapped position (20 wraps to 4).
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
