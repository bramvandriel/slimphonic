//! Sample-playback resampling/pitch-shifting core, with no `SampleAsset`,
//! CLAP or GUI dependency: voices read from any [`PlaybackSource`].
//! Layered bottom-up: [`playback_ratio`] (the one pitch formula),
//! [`cubic_interpolate`]/[`sinc_interpolate`] (selected by
//! [`InterpolationQuality`]), [`AdsrEnvelope`], [`Voice`] (one note) and
//! [`VoicePool`] (fixed polyphony with oldest-voice stealing).
//!
//! [`batch`] is a different tool: the offline sample-rate converter for
//! Export, built on the same [`SincKernel`] the take drift correction uses.

pub mod batch;
#[cfg(test)]
mod bench;
#[cfg(test)]
mod expression_tests;
mod grains;
#[cfg(test)]
mod grains_tests;
mod keep_tempo;
#[cfg(test)]
mod keep_tempo_tests;
mod sinc_kernel;
#[cfg(test)]
mod voice_end_tests;

pub use batch::{convert, output_len, SampleRateConverter};
pub use grains::GrainReader;
pub use keep_tempo::{
    keep_tempo_latency, KeepTempoStretcher, KEEP_TEMPO_BLOCK_SECS, KEEP_TEMPO_MAX_PITCH,
    KEEP_TEMPO_VOICES,
};
pub use sinc_kernel::SincKernel;

use std::sync::Arc;

use biquad::{Biquad, BiquadCascade, BiquadCoeffs, FilterKind, FilterParams};
pub use note_expression::Kind as ExpressionKind;
use note_expression::{NoteExpressions, Tilt};

/// What a [`Voice`] reads samples from: just two methods, so a plain
/// `&[f32]` and a loop/edit-aware `SampleAsset` wrapper are both
/// implementations without this crate depending on either.
#[allow(clippy::len_without_is_empty)] // `len` here means "voice-lifetime bound", not "collection size" — an `is_empty` wouldn't mean anything for this trait.
pub trait PlaybackSource {
    /// The logical frame count a non-looping voice stops past; a looping
    /// source returns `i64::MAX as usize` so a voice never finishes on
    /// length alone.
    fn len(&self) -> usize;
    /// [`Self::len`] for a voice released at raw playhead `anchor`: a source that stops looping
    /// on release ends at its Play End from there, however long the envelope's Release.
    fn len_after_release(&self, _anchor: i64) -> usize {
        self.len()
    }
    /// One sample at integer frame `i`; out-of-range reads must return
    /// `0.0` (every kernel relies on that to fade at the boundary).
    /// `release_anchor` is the raw playhead index at the moment of
    /// release, `None` while held, so a `LoopMode::UntilRelease` source
    /// can stop wrapping from exactly that position without per-voice
    /// state of its own.
    fn read(&self, i: i64, release_anchor: Option<i64>) -> f32;
    /// The frames `first..first + len` as a strided view (`slice[k * stride]` is frame
    /// `first + k`) when every one of them reads straight from memory: in range, no loop
    /// wrap or crossfade, no read-time edit. `None` sends the caller to [`Self::read`].
    /// A `Some` must equal what `read` returns for those frames, bit for bit.
    fn contiguous(
        &self,
        _first: i64,
        _len: usize,
        _release_anchor: Option<i64>,
    ) -> Option<(&[f32], usize)> {
        None
    }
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

    fn contiguous(
        &self,
        first: i64,
        len: usize,
        _release_anchor: Option<i64>,
    ) -> Option<(&[f32], usize)> {
        let end = first.checked_add(len as i64)?;
        (first >= 0 && end as u64 <= <[f32]>::len(self) as u64)
            .then(|| (&self[first as usize..end as usize], 1))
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
    cubic_interpolate_at(source, i0, t, release_anchor)
}

/// [`cubic_interpolate`] from the frame `i0` and the fraction `t` it floors `pos` into, for a
/// caller that has already worked them out (and may read the same frame of an equivalent place
/// in a looping source).
#[inline]
pub fn cubic_interpolate_at<S: PlaybackSource + ?Sized>(
    source: &S,
    i0: i64,
    t: f32,
    release_anchor: Option<i64>,
) -> f32 {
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

/// Rows (fractional positions) of a [`SincTable`], not counting the closing row at 1.0.
const SINC_PHASES: usize = 256;

/// Cutoff steps of a [`SincBank`]: 1.0 down to 1/16 (four octaves of pitch-up) in sixths of an octave.
const SINC_BANK_STEPS: usize = 25;
const SINC_BANK_STEPS_PER_OCTAVE: f32 = 6.0;

/// [`SincTaps`] precomputed for one cutoff: `SINC_PHASES + 1` rows of `2 * half_width`
/// normalised weights over the fractional position, read with linear interpolation between
/// two rows, so applying it needs no trig and no divide. Built from the exact window, with no
/// lazily initialised state, so building and using it never touch a `OnceLock`.
pub struct SincTable {
    half_width: usize,
    rows: Vec<f32>,
}

impl SincTable {
    fn new(cutoff_scale: f32, half_width: usize) -> Self {
        let half_width = half_width.clamp(1, MAX_SINC_HALF_WIDTH);
        let len = 2 * half_width;
        let c = cutoff_scale.clamp(f32::EPSILON, 1.0) as f64;
        let lo = -(half_width as i64) + 1;
        let mut rows = vec![0.0f32; (SINC_PHASES + 1) * len];
        for (p, row) in rows.chunks_exact_mut(len).enumerate() {
            let frac = p as f64 / SINC_PHASES as f64;
            let mut sum = 0.0f64;
            for (k, weight) in row.iter_mut().enumerate() {
                let d = (lo + k as i64) as f64 - frac;
                let x = c * d;
                let sinc = if x.abs() < 1e-9 {
                    1.0
                } else {
                    (std::f64::consts::PI * x).sin() / (std::f64::consts::PI * x)
                };
                let window = if d.abs() > half_width as f64 {
                    0.0
                } else {
                    blackman_exact(d / half_width as f64)
                };
                let w = c * sinc * window;
                *weight = w as f32;
                sum += w;
            }
            if sum.abs() > 1e-9 {
                for weight in row.iter_mut() {
                    *weight = (*weight as f64 / sum) as f32;
                }
            } else {
                row.fill(0.0);
            }
        }
        Self { half_width, rows }
    }

    /// The first source frame of the kernel at `pos`, and the two rows with their blend.
    #[inline]
    fn locate(&self, pos: f64) -> (i64, &[f32], &[f32], f32) {
        let len = 2 * self.half_width;
        let i0 = pos.floor() as i64;
        let phase = (pos - i0 as f64) * SINC_PHASES as f64;
        let row = (phase as usize).min(SINC_PHASES - 1);
        let t = (phase - row as f64) as f32;
        let a = &self.rows[row * len..(row + 1) * len];
        let b = &self.rows[(row + 1) * len..(row + 2) * len];
        (i0 - self.half_width as i64 + 1, a, b, t)
    }

    /// The two rows of weights around the fraction `frac` (0 to 1) and how far
    /// between them it lies, for a caller with its own loop: weight `k` is of
    /// the frame `k + 1 - half_width` from the position's.
    #[inline]
    pub fn weights(&self, frac: f64) -> (&[f32], &[f32], f32) {
        let (_, a, b, t) = self.locate(frac);
        (a, b, t)
    }

    /// The band-limited sample at `pos`; the table's counterpart of [`sinc_interpolate`].
    #[inline]
    pub fn interpolate<S: PlaybackSource + ?Sized>(
        &self,
        source: &S,
        pos: f64,
        release_anchor: Option<i64>,
    ) -> f32 {
        let (first, a, b, t) = self.locate(pos);
        let mut acc = 0.0f32;
        if let Some((samples, stride)) = source.contiguous(first, a.len(), release_anchor) {
            for (k, (&wa, &wb)) in a.iter().zip(b).enumerate() {
                acc += samples[k * stride] * (wa + (wb - wa) * t);
            }
            return acc;
        }
        for (k, (&wa, &wb)) in a.iter().zip(b).enumerate() {
            acc += source.read(first + k as i64, release_anchor) * (wa + (wb - wa) * t);
        }
        acc
    }

    /// [`Self::interpolate`] for a stereo pair at the same position, one row lookup for both.
    #[inline]
    pub fn interpolate_stereo<L: PlaybackSource + ?Sized, R: PlaybackSource + ?Sized>(
        &self,
        left: &L,
        right: &R,
        pos: f64,
        release_anchor: Option<i64>,
    ) -> (f32, f32) {
        let (first, a, b, t) = self.locate(pos);
        let (mut acc_l, mut acc_r) = (0.0f32, 0.0f32);
        if let (Some((l, ls)), Some((r, rs))) = (
            left.contiguous(first, a.len(), release_anchor),
            right.contiguous(first, a.len(), release_anchor),
        ) {
            for (k, (&wa, &wb)) in a.iter().zip(b).enumerate() {
                let w = wa + (wb - wa) * t;
                acc_l += l[k * ls] * w;
                acc_r += r[k * rs] * w;
            }
            return (acc_l, acc_r);
        }
        for (k, (&wa, &wb)) in a.iter().zip(b).enumerate() {
            let w = wa + (wb - wa) * t;
            let i = first + k as i64;
            acc_l += left.read(i, release_anchor) * w;
            acc_r += right.read(i, release_anchor) * w;
        }
        (acc_l, acc_r)
    }
}

/// One [`SincTable`] per cutoff in 1/6-octave steps from `1.0` down to `1/16` (the pitch-up
/// range of the Sampler's Coarse tune), built once off the audio thread.
pub struct SincBank {
    tables: Vec<SincTable>,
}

impl SincBank {
    pub fn new(half_width: usize) -> Self {
        let tables = (0..SINC_BANK_STEPS)
            .map(|i| {
                let cutoff = (-(i as f32) / SINC_BANK_STEPS_PER_OCTAVE).exp2();
                SincTable::new(cutoff, half_width)
            })
            .collect();
        Self { tables }
    }

    /// The table for the largest step at or below `cutoff_scale`: it never under-filters.
    /// Cutoffs above 1.0 pick the first table, below the last step the last.
    pub fn pick(&self, cutoff_scale: f32) -> &SincTable {
        let steps = -cutoff_scale.max(f32::EPSILON).log2() * SINC_BANK_STEPS_PER_OCTAVE;
        // The tolerance keeps a cutoff that is exactly a step (up to f32 rounding) on it.
        let index = ((steps - 1e-4).ceil().max(0.0) as usize).min(self.tables.len() - 1);
        &self.tables[index]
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

/// The shared AHDSR envelope (`crates/envelope`), re-exported so voice
/// users need only this crate.
pub use biquad::BiquadCoeffs as FilterSection;
pub use envelope::{
    decay_level, decay_stage_secs, envelope_curve, falling_stage_secs, release_factor,
    sfz_decay_to_stage_secs, stage_secs_to_sfz_decay, AdsrParams, Fall, MAX_TENSION,
};

/// An [`envelope::Envelope`] with its settings fixed at note-on and
/// advanced one sample at a time.
#[derive(Clone, Copy, Debug)]
pub struct AdsrEnvelope {
    params: AdsrParams,
    /// Seconds per sample.
    dt: f32,
    env: envelope::Envelope,
}

impl AdsrEnvelope {
    pub fn new(params: AdsrParams, sample_rate: f32) -> Self {
        Self {
            params,
            dt: 1.0 / sample_rate.max(1.0),
            env: envelope::Envelope::triggered(),
        }
    }

    /// Enters Release; see [`envelope::Envelope::release`].
    pub fn note_off(&mut self) {
        self.env.release();
    }

    pub fn is_finished(&self) -> bool {
        self.env.is_idle()
    }

    /// Advances the envelope by one sample and returns its new level.
    #[inline]
    pub fn advance(&mut self) -> f32 {
        self.env.advance(self.dt, &self.params)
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
        q: biquad::BUTTERWORTH_Q,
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
    /// A keep-tempo voice's pending release anchor: source frames the playhead still has to
    /// advance before `release_started_at` is taken. A distance, so a retime that wraps the
    /// playhead through a loop cannot move it; reset with the voice at every note-on.
    release_ahead: Option<f64>,
    /// Monotonic creation order, for oldest-voice stealing.
    age: u64,
    /// A fixed linear gain set at trigger time (typically the note's
    /// velocity, `0.0..=1.0`); `1.0` is unattenuated. Neither bundled
    /// instrument read velocity at all before this existed.
    gain: f32,
    /// A slice's own pitch as a ratio on top of `playback_ratio` ([`VoiceSpan::tune`]).
    slice_tune: f32,
    /// The note's own pan, tuning, pressure and brightness (note expressions), neutral until
    /// one arrives. Pan, pressure and brightness are read by the stereo render paths only;
    /// the tuning multiplies the ratio everywhere.
    expressions: NoteExpressions,
    /// Brightness as a tilt shelf; works only while `expressions` has a brightness set.
    tilt: Tilt,
    /// A linear gain ramp from 0 to 1 over `fade_len` frames, `fade_pos`
    /// of them done; `fade_pos >= fade_len` is no ramp.
    fade_len: u32,
    fade_pos: u32,
    /// A linear gain ramp from 1 to 0 over `fade_out_len` frames, after
    /// which the voice is finished; `fade_out_len == 0` is none.
    fade_out_len: u32,
    fade_out_pos: u32,
    /// Output frames still to wait before the voice starts (SFZ's
    /// `delay`): silent, playhead and envelope standing still.
    wait_frames: u32,
    /// Its own filters (an SFZ region's), applied to what it reads before
    /// the envelope; `None` is no filter, bit for bit as before.
    filter: Option<VoiceFilter>,
    /// Keys-keep-tempo state; `None` for a tape-style voice.
    kt: Option<keep_tempo::KeepTempoVoice>,
    /// Where the voice stops before the source does (a slice's end); `None` plays on.
    end: Option<VoiceEnd>,
    /// Whether a block has rendered it: a steal removes a voice nobody heard yet
    /// outright, since cutting nothing is silent and keeps its room for the new voice.
    heard: bool,
}

/// A voice's own end: silent at `frame` (a source frame), its level falling linearly to 0 over
/// the last `fade` output frames before it. The ramp follows the playhead's distance to the
/// end, so a retune or a retime keeps it landing on the end frame.
#[derive(Clone, Copy, Debug)]
struct VoiceEnd {
    frame: f64,
    fade: u32,
}

impl VoiceEnd {
    /// The source frames the fade covers at `ratio`.
    fn fade_span(&self, ratio: f32) -> f64 {
        self.fade as f64 * ratio as f64
    }

    /// The level at `playhead`: 1 before the fade, 0 at the end.
    #[inline]
    fn gain(&self, playhead: f64, ratio: f32) -> f32 {
        ((self.frame - playhead) / self.fade_span(ratio)).clamp(0.0, 1.0) as f32
    }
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
        expressions: (NoteExpressions, Tilt),
    ) -> Self {
        Self {
            note,
            note_id,
            playhead: start_frame,
            playback_ratio,
            envelope,
            release_started_at: None,
            release_ahead: None,
            age,
            gain,
            slice_tune: 1.0,
            expressions: expressions.0,
            tilt: expressions.1,
            fade_len: 0,
            fade_pos: 0,
            fade_out_len: 0,
            fade_out_pos: 0,
            wait_frames: 0,
            filter: None,
            kt: None,
            end: None,
            heard: false,
        }
    }

    /// Ramps the voice's level from silence up over the next `frames`
    /// output frames (hides a jump of the playhead).
    pub fn fade_in(&mut self, frames: usize) {
        self.fade_len = frames.min(u32::MAX as usize) as u32;
        self.fade_pos = 0;
    }

    /// Fades the voice out over the next `frames` output frames, then
    /// ends it; a fade already running keeps the shorter of the two.
    pub fn fade_out(&mut self, frames: usize) {
        let frames = frames.clamp(1, u32::MAX as usize) as u32;
        let left = self.fade_out_len.saturating_sub(self.fade_out_pos);
        if self.fade_out_len == 0 || frames < left {
            self.fade_out_len = frames;
            self.fade_out_pos = 0;
        }
    }

    /// How many of the next `frames` output frames the voice still waits
    /// out; counts them off.
    #[inline]
    fn take_wait(&mut self, frames: usize) -> usize {
        let wait = (self.wait_frames as usize).min(frames);
        self.wait_frames -= wait as u32;
        wait
    }

    /// The fade gain of this output frame; advances the ramps.
    #[inline]
    fn fade_gain(&mut self) -> f32 {
        let mut g = 1.0;
        if self.fade_pos < self.fade_len {
            g = self.fade_pos as f32 / self.fade_len as f32;
            self.fade_pos += 1;
        }
        if self.fade_out_len > 0 {
            g *= 1.0 - self.fade_out_pos as f32 / self.fade_out_len as f32;
            self.fade_out_pos = (self.fade_out_pos + 1).min(self.fade_out_len);
        }
        g
    }

    /// [`Self::fade_gain`] times the end's ramp, for a voice read at its playhead (a
    /// keep-tempo voice has no end). Without an end the same value, bit for bit.
    #[inline]
    fn frame_gain(&mut self) -> f32 {
        let fade = self.fade_gain();
        match self.end {
            Some(end) => fade * end.gain(self.playhead, self.ratio()),
            None => fade,
        }
    }

    /// Whether a fade-out is ending the voice.
    pub fn is_fading_out(&self) -> bool {
        self.fade_out_len > 0
    }

    /// Whether the voice is on its way out: a fade-out, or the fade before its end. What a
    /// steal and its limit do not count.
    fn is_ending(&self) -> bool {
        self.is_fading_out()
            || self
                .end
                .is_some_and(|end| end.frame - self.playhead < end.fade_span(self.ratio()))
    }

    /// Takes one note expression: at once, or, for a keep-tempo voice, when the audio it acts
    /// on sounds.
    fn express(&mut self, kind: ExpressionKind, value: f64) {
        match self.kt.as_mut().and_then(|kt| Some((kt.delay(kind)?, kt))) {
            Some((delay, kt)) => kt.delayed.push(delay, kind, value),
            None => self.expressions.set(kind, value),
        }
    }

    /// Whether a block has rendered output from the voice: a keep-tempo voice in its lead is
    /// still silent, so cutting it is no click.
    fn has_sounded(&self) -> bool {
        self.heard && self.kt.as_ref().is_none_or(|k| k.env_lead == 0)
    }

    /// Output frames left of the voice's fade-out (0 when it has none or is done).
    fn fade_out_left(&self) -> usize {
        self.fade_out_len.saturating_sub(self.fade_out_pos) as usize
    }

    fn faded_out(&self) -> bool {
        self.fade_out_len > 0 && self.fade_out_pos >= self.fade_out_len
    }

    /// The ratio the playhead advances by: the trigger's times a slice's pitch and the note's
    /// own tuning.
    fn ratio(&self) -> f32 {
        self.playback_ratio * self.slice_tune * self.expressions.tune_ratio()
    }

    pub fn is_finished(&self, source_len: usize) -> bool {
        self.played_out(source_len) || self.past_end()
    }

    /// [`Self::is_finished`] against what `source` lasts for this voice.
    fn finished_in<S: PlaybackSource + ?Sized>(&self, source: &S) -> bool {
        self.is_finished(self.source_len(source))
    }

    /// What `source` lasts for this voice: shorter once released, if it stops looping then.
    fn source_len<S: PlaybackSource + ?Sized>(&self, source: &S) -> usize {
        match self.release_started_at {
            Some(anchor) => source.len_after_release(anchor),
            None => source.len(),
        }
    }

    /// Finished by the envelope, a fade-out or the source, whatever its own end.
    #[inline]
    fn played_out(&self, source_len: usize) -> bool {
        match &self.kt {
            // The source ending is not the end: its tail is still in the stretcher.
            Some(kt) => self.envelope.is_finished() || kt.drain == Some(0) || self.faded_out(),
            None => {
                self.envelope.is_finished()
                    || self.playhead >= source_len as f64
                    || self.faded_out()
            }
        }
    }

    /// At or past its own end (only [`VoicePool::note_on_slice`] gives one, never to a
    /// keep-tempo voice).
    #[inline]
    fn past_end(&self) -> bool {
        self.end.is_some_and(|end| self.playhead >= end.frame)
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
    fn is_released(&self) -> bool {
        self.release_started_at.is_some() || self.release_ahead.is_some()
    }

    fn trigger_release(&mut self, gate: bool) {
        if self.release_started_at.is_none() && self.release_ahead.is_none() {
            // A keep-tempo voice has not yet read what the key press would have played by
            // now, so its anchor is that far ahead of the playhead.
            match &self.kt {
                Some(kt) => self.release_ahead = Some(kt.lag().max(0.0)),
                None => self.release_started_at = Some(self.playhead.round() as i64),
            }
        }
        if gate {
            match &mut self.kt {
                // The envelope runs `lead` frames behind the key, with the audio.
                Some(kt) => {
                    if kt.release_in.is_none() {
                        kt.release_in = Some(kt.lead);
                    }
                }
                None => self.envelope.note_off(),
            }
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
        bank: Option<&SincBank>,
        out: &mut [f32],
    ) {
        let cutoff_scale = self.cutoff_scale();
        let table = bank.map(|b| b.pick(cutoff_scale));
        let wait = self.take_wait(out.len());
        for slot in out[wait..].iter_mut() {
            if self.finished_in(source) {
                break;
            }
            let raw = match (quality, table) {
                (InterpolationQuality::Sinc, Some(table)) => {
                    table.interpolate(source, self.playhead, self.release_started_at)
                }
                _ => Self::read_at(
                    source,
                    self.playhead,
                    quality,
                    cutoff_scale,
                    self.release_started_at,
                ),
            };
            let raw = match &mut self.filter {
                Some(filter) => filter.process(raw, 0.0).0,
                None => raw,
            };
            *slot += raw * self.envelope.advance() * self.gain * self.frame_gain();
            self.playhead += self.ratio() as f64;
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
        bank: Option<&SincBank>,
        out_l: &mut [f32],
        out_r: &mut [f32],
    ) {
        let cutoff_scale = self.cutoff_scale();
        let table = bank.map(|b| b.pick(cutoff_scale));
        let n = out_l.len().min(out_r.len());
        let wait = self.take_wait(n);
        // Expressions only change between blocks (a host cuts its block at an event), so what
        // is neutral now stays so for this call: a plain voice skips all of it.
        let (gains_on, tilt_on) = (
            !self.expressions.gains_are_unity(),
            !self.expressions.brightness_is_neutral(),
        );
        if wait < n {
            self.expressions.begin_playing();
        }
        for i in wait..n {
            if self.finished_in(left) {
                break;
            }
            let (mut raw_l, mut raw_r) = self.read_pair(left, right, quality, table, cutoff_scale);
            (raw_l, raw_r) = match &mut self.filter {
                Some(filter) => filter.process(raw_l, raw_r),
                None => (raw_l, raw_r),
            };
            if tilt_on {
                self.expressions.next_brightness();
                (raw_l, raw_r) = self.tilt_frame(raw_l, raw_r);
            }
            let env = self.envelope.advance() * self.frame_gain();
            if gains_on {
                let (gain_l, gain_r) = self.expressions.next_gains();
                out_l[i] += raw_l * env * self.gain * gain_l;
                out_r[i] += raw_r * env * self.gain * gain_r;
            } else {
                out_l[i] += raw_l * env * self.gain;
                out_r[i] += raw_r * env * self.gain;
            }
            self.playhead += self.ratio() as f64;
        }
    }

    /// One frame through the brightness tilt. When the ramp lands on neutral the tilt is a
    /// pass-through, so the filter is cleared instead of fed: it is not fed while neutral, and
    /// would otherwise leave neutral again with old state.
    #[inline]
    fn tilt_frame(&mut self, left: f32, right: f32) -> (f32, f32) {
        if self.expressions.brightness_is_neutral() {
            self.tilt.reset();
            return (left, right);
        }
        self.tilt.process(left, right, self.expressions.tilt_gain())
    }

    /// Both channels at the playhead.
    #[inline]
    fn read_pair<L: PlaybackSource + ?Sized, R: PlaybackSource + ?Sized>(
        &self,
        left: &L,
        right: &R,
        quality: InterpolationQuality,
        table: Option<&SincTable>,
        cutoff_scale: f32,
    ) -> (f32, f32) {
        if let (InterpolationQuality::Sinc, Some(table)) = (quality, table) {
            table.interpolate_stereo(left, right, self.playhead, self.release_started_at)
        } else if quality == InterpolationQuality::Sinc {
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
        }
    }

    fn cutoff_scale(&self) -> f32 {
        if self.ratio() > 1.0 {
            1.0 / self.ratio()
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

/// The most filter sections a voice runs through: two six-pole filters and
/// three EQ bands (an SFZ region's `fil`, `fil2` and `eq1`..`eq3`).
pub const VOICE_FILTER_SECTIONS: usize = 9;

/// A voice's own filters: up to [`VOICE_FILTER_SECTIONS`] biquad sections
/// in series, the same coefficients on both channels, each with its own
/// state. Built off the audio thread or at a note-on; no allocation.
#[derive(Clone, Copy, Default)]
pub struct VoiceFilter {
    count: usize,
    left: [Biquad; VOICE_FILTER_SECTIONS],
    right: [Biquad; VOICE_FILTER_SECTIONS],
}

impl VoiceFilter {
    /// The sections in order; any past [`VOICE_FILTER_SECTIONS`] are left
    /// out.
    pub fn new(sections: &[BiquadCoeffs]) -> Self {
        let mut filter = Self::default();
        for (i, coeffs) in sections.iter().take(VOICE_FILTER_SECTIONS).enumerate() {
            filter.left[i] = Biquad::new(*coeffs);
            filter.right[i] = Biquad::new(*coeffs);
        }
        filter.count = sections.len().min(VOICE_FILTER_SECTIONS);
        filter
    }

    #[inline]
    fn process(&mut self, l: f32, r: f32) -> (f32, f32) {
        // f64 between the sections, so only the chain's two ends round.
        let (mut l, mut r) = (f64::from(l), f64::from(r));
        for i in 0..self.count {
            l = self.left[i].process_f64(l);
            r = self.right[i].process_f64(r);
        }
        (
            biquad::narrow_without_subnormals(l),
            biquad::narrow_without_subnormals(r),
        )
    }
}

/// The fade-in a retimed voice gets.
const RETIME_FADE_SECS: f32 = 0.005;

/// What a slice's note-on sets beyond [`VoicePool::note_on_at`], so one call starts the
/// voice whole, with no search for it afterwards.
#[derive(Clone, Copy, Debug)]
pub struct VoiceSpan {
    /// The source frame the playhead starts at.
    pub start_frame: f64,
    /// The source frame the voice is silent at and ends; `None` plays on to the source's end.
    pub end_frame: Option<f64>,
    /// Output frames of the fade down to `end_frame` (at least 1).
    pub end_fade_frames: usize,
    /// Output frames of the ramp up from silence at the start; 0 is none.
    pub fade_in_frames: usize,
    /// The note's own tuning as a ratio on top of the trigger's, as [`VoicePool::tune_newest`].
    pub tune: f32,
}

/// How long a steal or a lowered limit fades a voice out: short enough that the stolen voice
/// is gone at once to the ear, long enough that it does not click.
pub const STEAL_FADE_SECS: f32 = 0.002;

/// Fixed-capacity polyphony with oldest-voice stealing. A steal fades the stolen voice out over
/// [`STEAL_FADE_SECS`], in storage for twice the polyphony: at most the active limit sounds,
/// and the fading voices add to that only for their fade's length. Storage still fills when
/// more than the limit's worth of heard voices are stolen within one fade; then the oldest
/// fading voice is cut (the fallback, see `make_room`).
pub struct VoicePool {
    voices: Vec<Voice>,
    /// How many voices may sound at once.
    capacity: usize,
    /// The highest `capacity` may go: the polyphony the pool was built for.
    limit_max: usize,
    sample_rate: f32,
    /// What a new voice starts with: neutral expressions and the tilt's filter at the pool's
    /// rate (their coefficients are made here once, not at every note-on).
    neutral_expressions: (NoteExpressions, Tilt),
    next_age: u64,
    sinc_bank: Option<Arc<SincBank>>,
    /// Stretchers and scratch for keys-keep-tempo voices, once enabled.
    kt: Option<keep_tempo::KeepTempoPool>,
}

impl VoicePool {
    /// A pool for `capacity` sounding voices, with room for as many fading ones.
    pub fn new(capacity: usize, sample_rate: f32) -> Self {
        Self {
            voices: Vec::with_capacity(capacity.saturating_mul(2)),
            capacity,
            limit_max: capacity,
            sample_rate,
            neutral_expressions: (NoteExpressions::new(sample_rate), Tilt::new(sample_rate)),
            next_age: 0,
            sinc_bank: None,
            kt: None,
        }
    }

    /// The precomputed kernels Sinc voices read; without one they compute the kernel per
    /// sample. Set while the pool is not rendering (the Arc drops here, so not on the audio thread).
    pub fn set_sinc_bank(&mut self, bank: Option<Arc<SincBank>>) {
        self.sinc_bank = bank;
    }

    pub fn active_voice_count(&self) -> usize {
        self.voices.len()
    }

    /// Kills every voice at once, keeping the allocation: real-time safe.
    pub fn reset(&mut self) {
        while let Some(voice) = self.voices.pop() {
            Self::recycle(&mut self.kt, voice);
        }
        self.next_age = 0;
    }

    /// The rate new voices' envelopes run at. A field write, no allocation.
    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        self.sample_rate = sample_rate;
        self.neutral_expressions = (NoteExpressions::new(sample_rate), Tilt::new(sample_rate));
    }

    /// Caps how many voices may sound at once, up to the capacity the pool
    /// was built with (so it never reallocates). Voices past the new limit
    /// fade out, oldest first; only the voices not already fading count.
    pub fn set_active_limit(&mut self, limit: usize) {
        self.capacity = limit.clamp(1, self.limit_max.max(1));
        let frames = self.steal_fade_frames();
        // Each pass fades or removes one sounding voice: bounded by the storage.
        while self.sounding_count() > self.capacity {
            self.fade_oldest_sounding(frames);
        }
    }

    /// [`STEAL_FADE_SECS`] in output frames at the pool's rate.
    fn steal_fade_frames(&self) -> usize {
        (STEAL_FADE_SECS * self.sample_rate).round().max(1.0) as usize
    }

    /// The voices not on their way out.
    fn sounding_count(&self) -> usize {
        self.voices.iter().filter(|v| !v.is_ending()).count()
    }

    /// Fades the oldest voice not already ending over `frames`, or removes it if it has made
    /// no sound yet.
    fn fade_oldest_sounding(&mut self, frames: usize) {
        self.fade_oldest_sounding_where(frames, |_| true);
    }

    /// [`Self::fade_oldest_sounding`] for the oldest voice `eligible` accepts; whether there was
    /// one.
    fn fade_oldest_sounding_where(
        &mut self,
        frames: usize,
        eligible: impl Fn(&Voice) -> bool,
    ) -> bool {
        let oldest = (self.voices.iter().enumerate())
            .filter(|(_, v)| !v.is_ending() && eligible(v))
            .min_by_key(|(_, v)| v.age)
            .map(|(i, _)| i);
        let Some(i) = oldest else {
            return false;
        };
        if self.voices[i].has_sounded() {
            self.voices[i].fade_out(frames);
        } else {
            let voice = self.voices.remove(i);
            Self::recycle(&mut self.kt, voice);
        }
        true
    }

    /// Makes room for one more voice. Each step is one pass over the voices, so a block of
    /// many note-ons costs O(voices) per note-on.
    fn make_room(&mut self) {
        if self.sounding_count() >= self.capacity {
            self.fade_oldest_sounding(self.steal_fade_frames());
        }
        // The fallback when the storage is full anyway (more than the limit's worth of heard
        // voices stolen within one fade): the oldest fading voice is cut, the furthest down its
        // fade; if none fades, the oldest.
        if self.voices.len() >= self.voices.capacity() && !self.steal_oldest_where(Voice::is_ending)
        {
            self.steal_oldest();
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
            .map(|v| v.ratio())
            .fold(None, |acc, r| Some(acc.map_or(r, |a: f32| a.max(r))))
    }

    /// Moves every voice to the same musical place in a re-timed source.
    /// `resolve(raw frame, release anchor)` turns a raw playhead or anchor
    /// (a looping voice's runs past the end) into the frame the source
    /// really reads; `map(frame, here)` then takes that frame of the old source to the
    /// new one, `here` being the voice's own resolved playhead, so a source made of regions
    /// that map apart (a sample and its mirror) maps a voice's anchor and end by the region
    /// its playhead is in. A voice's anchor resolves without one. Each voice fades in
    /// over 5 ms to hide the jump (a stretched one does not: its stretcher windows it).
    /// No allocation.
    pub fn retime(
        &mut self,
        resolve: impl Fn(f64, Option<i64>) -> f64,
        map: impl Fn(f64, f64) -> f64,
    ) {
        let fade = (RETIME_FADE_SECS * self.sample_rate).round() as usize;
        for v in &mut self.voices {
            let here = resolve(v.playhead, v.release_started_at);
            let map = |frame: f64| map(frame, here);
            // Distances ahead of the playhead stretch with the map.
            let slope = map(here + 1.0) - map(here);
            v.playhead = map(here);
            v.release_started_at = v
                .release_started_at
                .map(|r| map(resolve(r as f64, None)).round() as i64);
            v.release_ahead = v.release_ahead.map(|d| d * slope);
            if let Some(kt) = v.kt.as_mut() {
                kt.lag_out *= slope;
                kt.lag_in *= slope;
            }
            // The same map: an end the map puts at or behind the playhead ends the voice at
            // the next render, at the silent first frame of the fade-in below.
            if let Some(end) = v.end.as_mut() {
                end.frame = map(resolve(end.frame, None));
            }
            // A stretcher's own windowing hides the jump.
            if !v.is_stretching() {
                v.fade_in(fade);
            }
        }
    }

    /// The newest active voice's `(playhead, release_started_at)`, enough
    /// for a single visual playhead.
    pub fn newest_voice_playhead(&self) -> Option<(f64, Option<i64>)> {
        self.voices
            .iter()
            .max_by_key(|v| v.age)
            .map(|v| (v.playhead(), v.release_started_at()))
    }

    /// Triggers a new voice, fading out the oldest sounding one when full.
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
        self.push_voice(
            note,
            note_id,
            playback_ratio,
            envelope_params,
            start_frame,
            gain,
        );
    }

    /// A slice's note-on: [`Self::note_on_at`] with `span`'s end, fade-in and tuning set on the
    /// new voice in the same call.
    pub fn note_on_slice(
        &mut self,
        note: u8,
        note_id: i64,
        playback_ratio: f32,
        envelope_params: AdsrParams,
        gain: f32,
        span: VoiceSpan,
    ) {
        let voice = self.push_voice(
            note,
            note_id,
            playback_ratio,
            envelope_params,
            span.start_frame,
            gain,
        );
        voice.end = span.end_frame.map(|frame| VoiceEnd {
            frame,
            fade: span.end_fade_frames.clamp(1, u32::MAX as usize) as u32,
        });
        if span.fade_in_frames > 0 {
            voice.fade_in(span.fade_in_frames);
        }
        voice.slice_tune = span.tune.max(0.0);
    }

    /// Makes room, then starts a voice; returns it.
    fn push_voice(
        &mut self,
        note: u8,
        note_id: i64,
        playback_ratio: f32,
        envelope_params: AdsrParams,
        start_frame: f64,
        gain: f32,
    ) -> &mut Voice {
        self.make_room();
        let envelope = AdsrEnvelope::new(envelope_params, self.sample_rate);
        let age = self.next_age;
        self.next_age += 1;
        let at = self.voices.len();
        self.voices.push(Voice::new(
            note,
            note_id,
            playback_ratio,
            envelope,
            age,
            start_frame,
            gain,
            self.neutral_expressions,
        ));
        &mut self.voices[at]
    }

    /// The newest voice of `note` takes one note expression at the host's value (pan 0..1,
    /// tuning in semitones, pressure and brightness 0..1; see
    /// [`note_expression::NoteExpressions::set`]): the expression a note-on is followed by
    /// retunes that hit and no older one still ringing. A field write, real-time safe.
    pub fn express_newest(&mut self, note: u8, kind: ExpressionKind, value: f64) {
        if let Some(voice) = self.newest_mut(note) {
            voice.express(kind, value);
        }
    }

    /// Every voice whose `(note, note_id)` `pick` accepts takes one note expression (a host's
    /// wildcard-addressed expression), as [`Self::express_newest`]. No allocation.
    pub fn express_where(
        &mut self,
        pick: impl Fn(u8, i64) -> bool,
        kind: ExpressionKind,
        value: f64,
    ) {
        for voice in &mut self.voices {
            if pick(voice.note, voice.note_id) {
                voice.express(kind, value);
            }
        }
    }

    /// The newest voice of `note` runs through `filter` from now on (an SFZ
    /// region's filters and EQ, set right after its note-on). A copy into
    /// the voice, real-time safe; a keys-keep-tempo voice ignores it.
    pub fn filter_newest(&mut self, note: u8, filter: VoiceFilter) {
        if let Some(voice) = self.newest_mut(note) {
            voice.filter = Some(filter);
        }
    }

    /// The newest voice of `note` waits `frames` output frames before it
    /// starts (SFZ's `delay`): silent, its playhead and envelope still. A
    /// field write, real-time safe.
    pub fn delay_newest(&mut self, note: u8, frames: usize) {
        if let Some(voice) = self.newest_mut(note) {
            voice.wait_frames = frames.min(u32::MAX as usize) as u32;
        }
    }

    fn newest_mut(&mut self, note: u8) -> Option<&mut Voice> {
        self.voices
            .iter_mut()
            .filter(|v| v.note == note)
            .max_by_key(|v| v.age)
    }

    /// Releases every active voice matching `note`; `gate` is forwarded to
    /// [`Voice::trigger_release`].
    pub fn note_off(&mut self, note: u8, gate: bool) {
        self.note_off_where(gate, |n, _| n == note);
    }

    /// Releases every voice whose `(note, note_id)` `pick` accepts (a host's
    /// wildcard note-off); `gate` as in [`Self::note_off`].
    pub fn note_off_where(&mut self, gate: bool, pick: impl Fn(u8, i64) -> bool) {
        for voice in &mut self.voices {
            if pick(voice.note, voice.note_id) {
                voice.trigger_release(gate);
            }
        }
    }

    /// How many voices have had their key released (their release point is
    /// recorded even where the envelope ignores a note-off).
    pub fn released_voice_count(&self) -> usize {
        self.voices.iter().filter(|v| v.is_released()).count()
    }

    /// Immediately removes every voice whose `(note, note_id)` `pick`
    /// accepts, appending each to `finished` while it has room (never
    /// growing it, so no allocation): a host's choke, whose voices still owe
    /// a note-end.
    pub fn choke_where(&mut self, pick: impl Fn(u8, i64) -> bool, finished: &mut Vec<(u8, i64)>) {
        let mut i = 0;
        while i < self.voices.len() {
            let v = &self.voices[i];
            if pick(v.note, v.note_id) {
                if finished.len() < finished.capacity() {
                    finished.push((v.note, v.note_id));
                }
                let voice = self.voices.remove(i);
                Self::recycle(&mut self.kt, voice);
            } else {
                i += 1;
            }
        }
    }

    /// Fades every voice of `note` out over `frames` output frames, then
    /// ends it: an exclusive group's silencing without a click. No
    /// allocation.
    pub fn fade_out(&mut self, note: u8, frames: usize) {
        self.fade_out_where(|n, _| n == note, frames);
    }

    /// Fades every voice out over `frames` output frames, then ends it (a Mono slice's cut).
    pub fn fade_out_all(&mut self, frames: usize) {
        self.fade_out_where(|_, _| true, frames);
    }

    /// Fades every voice whose `(note, note_id)` `pick` accepts out over `frames` output
    /// frames, then ends it: a wildcard note-off or a host's choke without a click. A voice
    /// already fading keeps the shorter fade ([`Voice::fade_out`]). No allocation.
    pub fn fade_out_where(&mut self, pick: impl Fn(u8, i64) -> bool, frames: usize) {
        for voice in &mut self.voices {
            if pick(voice.note, voice.note_id) {
                voice.fade_out(frames);
            }
        }
    }

    /// Whether any voice has its own end (a slice's, [`Self::note_on_slice`]) when `with_end`,
    /// or any has none when not: which kind of voice still sounds.
    pub fn any_voice_with_end(&self, with_end: bool) -> bool {
        self.voices.iter().any(|v| v.end.is_some() == with_end)
    }

    /// The voices with their own end whose playhead is at or past `frame`: those not fading
    /// out yet fade over `frames` output frames, a running fade is kept. Whether there are any,
    /// so a caller can keep their source alive until they are gone. No allocation.
    pub fn fade_out_ends_from(&mut self, frame: f64, frames: usize) -> bool {
        let mut any = false;
        for voice in &mut self.voices {
            if voice.end.is_some() && voice.playhead >= frame {
                any = true;
                if !voice.is_fading_out() {
                    voice.fade_out(frames);
                }
            }
        }
        any
    }

    /// Re-aims the voices with their own end at the end `own_end` gives for their note (`None`
    /// leaves one alone): a voice already at or past it fades out over `frames` output frames,
    /// any other now stops there with its normal end fade. Voices fading out are left. No
    /// allocation.
    pub fn retarget_ends(&mut self, own_end: impl Fn(u8) -> Option<f64>, frames: usize) {
        for voice in &mut self.voices {
            if voice.end.is_none() || voice.is_fading_out() {
                continue;
            }
            let Some(frame) = own_end(voice.note) else {
                continue;
            };
            if voice.playhead >= frame {
                voice.fade_out(frames);
            } else if let Some(end) = voice.end.as_mut() {
                end.frame = frame;
            }
        }
    }

    /// The caller's ids (`note_on`'s `note_id`) of `note`'s voices that are
    /// not fading out, in no particular order: what a voice limit counts.
    pub fn sounding_ids(&self, note: u8) -> impl Iterator<Item = i64> + '_ {
        self.voices
            .iter()
            .filter(move |v| v.note == note && !v.is_fading_out())
            .map(|v| v.note_id)
    }

    /// Fades the voices of `note` whose id `pick` accepts out over `frames`
    /// output frames, then ends them (a voice limit's steal). No allocation.
    pub fn fade_out_ids(&mut self, note: u8, pick: impl Fn(i64) -> bool, frames: usize) {
        self.fade_out_where(|n, id| n == note && pick(id), frames);
    }

    /// Immediately removes every voice matching `note`, no release tail:
    /// what a choke group needs (a closed hi-hat choking an open one).
    pub fn choke(&mut self, note: u8) {
        let mut i = 0;
        while i < self.voices.len() {
            if self.voices[i].note == note {
                let voice = self.voices.remove(i);
                Self::recycle(&mut self.kt, voice);
            } else {
                i += 1;
            }
        }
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
            voice.render(source, quality, self.sinc_bank.as_deref(), out);
        }
        self.drop_finished(source, None);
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
            voice.render(source, quality, self.sinc_bank.as_deref(), out);
        }
        self.drop_finished(source, Some(finished));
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
        self.render_voices_stereo(left, right, quality, out_l, out_r);
        self.drop_finished(left, None);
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
        self.render_voices_stereo(left, right, quality, out_l, out_r);
        self.drop_finished(left, Some(finished));
    }

    /// Drops the voices that finished, appending each one's
    /// `(note, note_id)` to `finished` if given, and marks the others heard
    /// (every render ends here). Never allocates for the pool itself;
    /// `finished` grows only past its capacity.
    fn drop_finished<S: PlaybackSource + ?Sized>(
        &mut self,
        source: &S,
        mut finished: Option<&mut Vec<(u8, i64)>>,
    ) {
        let mut i = 0;
        while i < self.voices.len() {
            let v = &mut self.voices[i];
            if v.finished_in(source) {
                if let Some(finished) = finished.as_mut() {
                    finished.push((v.note, v.note_id));
                }
                let voice = self.voices.remove(i);
                Self::recycle(&mut self.kt, voice);
            } else {
                v.heard = true;
                i += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The nine sections of a voice's chain against an f64 direct-form-I chain of the same
    /// coefficients: only the f32 audio at its two ends may differ.
    #[test]
    fn a_voice_filter_matches_an_f64_reference() {
        let rate = 48_000.0;
        let section = |kind, freq_hz, gain_db| {
            BiquadCoeffs::from_params(
                &FilterParams {
                    kind,
                    freq_hz,
                    gain_db,
                    q: biquad::BUTTERWORTH_Q,
                },
                rate,
            )
        };
        let sections = [
            section(FilterKind::HighPass, 20.0, 0.0),
            section(FilterKind::HighPass, 30.0, 0.0),
            section(FilterKind::LowShelf, 40.0, 6.0),
            section(FilterKind::Peaking, 30.0, 6.0),
            section(FilterKind::HighPass, 25.0, 0.0),
            section(FilterKind::LowPass, 8_000.0, 0.0),
            section(FilterKind::Peaking, 1_000.0, -4.0),
            section(FilterKind::HighShelf, 6_000.0, 3.0),
            section(FilterKind::LowPass, 12_000.0, 0.0),
        ];
        let mut filter = VoiceFilter::new(&sections);
        // Direct form I, f64: one x history and one y history per section.
        let mut history = [[0.0f64; 4]; VOICE_FILTER_SECTIONS];
        let mut noise = 0x2545_f491_4f6c_dd1du64;
        let (mut err, mut level) = (0.0f64, 0.0f64);
        for i in 0..rate as usize {
            noise ^= noise << 13;
            noise ^= noise >> 7;
            noise ^= noise << 17;
            let x = ((noise >> 11) as f64 / (1u64 << 53) as f64 - 0.5) as f32;
            let (out, _) = filter.process(x, x);
            let mut v = f64::from(x);
            for (c, h) in sections.iter().zip(&mut history) {
                let y = c.b0 * v + c.b1 * h[0] + c.b2 * h[1] - c.a1 * h[2] - c.a2 * h[3];
                *h = [v, h[0], y, h[2]];
                v = y;
            }
            if i >= 24_000 {
                err += (f64::from(out) - v).powi(2);
                level += f64::from(x).powi(2);
            }
        }
        let db = 10.0 * (err / level).log10();
        assert!(
            db <= -130.0,
            "the voice filter's error is {db:.1} dB re the input"
        );
    }

    #[test]
    fn a_voice_filter_filters_only_its_own_voice() {
        // A constant through a high-pass dies away; the plain voice holds.
        let source = vec![0.5f32; 4_800];
        let flat = AdsrParams {
            attack_secs: 0.0,
            decay_secs: 0.0,
            ..AdsrParams::default()
        };
        let high_pass = BiquadCoeffs::from_params(
            &FilterParams {
                kind: FilterKind::HighPass,
                freq_hz: 1_000.0,
                gain_db: 0.0,
                q: biquad::BUTTERWORTH_Q,
            },
            48_000.0,
        );
        let render = |filtered: bool| {
            let mut pool = VoicePool::new(2, 48_000.0);
            pool.note_on(0, 0, 1.0, flat, 1.0);
            if filtered {
                pool.filter_newest(0, VoiceFilter::new(&[high_pass]));
            }
            let (mut l, mut r) = (vec![0.0f32; 2_000], vec![0.0f32; 2_000]);
            pool.render_stereo(
                &source[..],
                &source[..],
                InterpolationQuality::Cubic,
                &mut l,
                &mut r,
            );
            l
        };
        let plain = render(false);
        let filtered = render(true);
        assert!(plain[1_999] > 0.49);
        assert!(filtered[1_999].abs() < 1e-3, "{}", filtered[1_999]);
    }

    #[test]
    fn a_delayed_voice_starts_later_and_plays_the_same() {
        let source: Vec<f32> = (0..500).map(|i| (i as f32 * 0.1).sin()).collect();
        let flat = AdsrParams {
            attack_secs: 0.0,
            decay_secs: 0.0,
            ..AdsrParams::default()
        };
        let render = |delay: usize| {
            let mut pool = VoicePool::new(2, 48_000.0);
            pool.note_on(0, 0, 1.0, flat, 1.0);
            pool.delay_newest(0, delay);
            let (mut l, mut r) = (vec![0.0f32; 700], vec![0.0f32; 700]);
            // Two blocks, so the wait spans a block boundary.
            pool.render_stereo(
                &source[..],
                &source[..],
                InterpolationQuality::Cubic,
                &mut l[..64],
                &mut r[..64],
            );
            pool.render_stereo(
                &source[..],
                &source[..],
                InterpolationQuality::Cubic,
                &mut l[64..],
                &mut r[64..],
            );
            l
        };
        let plain = render(0);
        let delayed = render(100);
        assert!(delayed[..100].iter().all(|v| *v == 0.0));
        assert_eq!(&delayed[100..600], &plain[..500]);
    }

    #[test]
    fn a_fade_out_ramps_to_silence_and_ends_the_voice() {
        let source = vec![1.0f32; 1000];
        let mut pool = VoicePool::new(2, 48_000.0);
        let flat = AdsrParams {
            delay_secs: 0.0,
            fall: Fall::Linear,
            attack_secs: 0.0,
            hold_secs: 0.0,
            decay_secs: 0.0,
            sustain_level: 1.0,
            ..AdsrParams::default()
        };
        pool.note_on(0, 0, 1.0, flat, 1.0);
        let mut warm = vec![0.0f32; 200];
        pool.render(&source[..], InterpolationQuality::None, &mut warm);
        pool.fade_out(0, 4);
        let mut out = vec![0.0f32; 8];
        pool.render(&source[..], InterpolationQuality::None, &mut out);
        let level = warm[199];
        let expected = [1.0, 0.75, 0.5, 0.25].map(|g| g * level);
        for (got, want) in out.iter().zip(expected) {
            assert!((got - want).abs() < 1e-6, "{out:?}");
        }
        assert!(out[4..].iter().all(|v| *v == 0.0), "{out:?}");
        assert_eq!(pool.active_voice_count(), 0);
    }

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

    #[test]
    fn retune_and_pan_touch_only_the_newest_voice_of_the_note() {
        let mut pool = VoicePool::new(4, 48_000.0);
        pool.note_on(0, 0, 1.0, AdsrParams::default(), 1.0);
        pool.note_on(0, 1, 1.0, AdsrParams::default(), 1.0);
        pool.note_on(5, 2, 1.0, AdsrParams::default(), 1.0);
        pool.express_newest(0, ExpressionKind::Tuning, 24.0);
        pool.express_newest(0, ExpressionKind::Tuning, 12.0);
        pool.express_newest(0, ExpressionKind::Pan, 0.875);
        let ratios: Vec<f32> = pool.voices.iter().map(|v| v.ratio()).collect();
        assert_eq!(ratios, [1.0, 2.0, 1.0], "a later tuning replaces the first");
        let pans: Vec<(f32, f32)> = pool
            .voices
            .iter_mut()
            .map(|v| v.expressions.next_gains())
            .collect();
        assert_eq!(
            pans,
            [(1.0, 1.0), (0.25, 1.0), (1.0, 1.0)],
            "the older hit and another note keep their own"
        );
    }

    #[test]
    fn express_where_reaches_every_voice_its_pick_accepts() {
        let mut pool = VoicePool::new(4, 48_000.0);
        pool.note_on(0, 0, 1.0, AdsrParams::default(), 1.0);
        pool.note_on(0, 1, 1.0, AdsrParams::default(), 1.0);
        pool.note_on(5, 2, 1.0, AdsrParams::default(), 1.0);
        pool.express_where(|n, _| n == 0, ExpressionKind::Tuning, 12.0);
        pool.express_where(|_, id| id == 2, ExpressionKind::Tuning, -12.0);
        let ratios: Vec<f32> = pool.voices.iter().map(|v| v.ratio()).collect();
        assert_eq!(ratios, [2.0, 2.0, 0.5]);
        assert_eq!(
            pool.max_active_playback_ratio(),
            Some(2.0),
            "the cutoff counts tuning"
        );
    }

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

    // --- VoicePool: polyphony and stealing --------------------------------

    #[test]
    fn note_on_at_starts_the_voice_playhead_at_the_given_frame() {
        let source: Vec<f32> = (0..20).map(|i| i as f32).collect();
        let mut pool = VoicePool::new(1, 1000.0);
        let sustained = AdsrParams {
            delay_secs: 0.0,
            fall: Fall::Linear,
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

    fn sustained_params() -> AdsrParams {
        AdsrParams {
            delay_secs: 0.0,
            fall: Fall::Linear,
            attack_secs: 0.0,
            decay_secs: 0.0,
            sustain_level: 1.0,
            release_secs: 0.0,
            ..Default::default()
        }
    }

    #[test]
    fn retime_moves_playheads_and_release_anchors() {
        let mut pool = VoicePool::new(2, 1000.0);
        pool.note_on_at(60, 0, 1.0, sustained_params(), 100.0, 1.0);
        pool.note_on_at(62, 1, 1.0, sustained_params(), 40.0, 1.0);
        pool.note_off(62, false);
        pool.retime(|f, _| f, |f, _| f * 0.5);
        let heads: Vec<(f64, Option<i64>)> = pool
            .voices
            .iter()
            .map(|v| (v.playhead(), v.release_started_at()))
            .collect();
        assert_eq!(heads, vec![(50.0, None), (20.0, Some(20))]);
    }

    #[test]
    fn retime_resolves_a_runaway_looping_playhead_before_mapping() {
        let mut pool = VoicePool::new(1, 1000.0);
        pool.note_on_at(60, 0, 1.0, sustained_params(), 250.0, 1.0);
        // The source loops over 0..100: raw 250 reads frame 50.
        pool.retime(|f, _| f.rem_euclid(100.0), |f, _| f * 2.0);
        assert_eq!(pool.voices[0].playhead(), 100.0);
    }

    #[test]
    fn a_retimed_voice_fades_in_over_5_ms() {
        let source = [1.0f32; 2000];
        let mut pool = VoicePool::new(1, 1000.0);
        pool.note_on_at(60, 0, 1.0, sustained_params(), 0.0, 1.0);
        pool.retime(|f, _| f, |f, _| f + 10.0);
        let mut out = vec![0.0f32; 10];
        pool.render(&source[..], InterpolationQuality::None, &mut out);
        // 5 ms at 1 kHz is 5 frames: 0, .2, .4, .6, .8, then full.
        let expected = [0.0, 0.2, 0.4, 0.6, 0.8, 1.0, 1.0, 1.0, 1.0, 1.0];
        for (o, e) in out.iter().zip(expected) {
            assert!((o - e).abs() < 1e-6, "{out:?}");
        }
    }

    #[test]
    fn choke_stops_a_voice_immediately_not_just_eventually() {
        // A constant, always-audible source, so silence after choke() is
        // unambiguous.
        let source = [1.0f32; 20];
        let mut pool = VoicePool::new(4, 1000.0);
        let sustained = AdsrParams {
            delay_secs: 0.0,
            fall: Fall::Linear,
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
            delay_secs: 0.0,
            fall: Fall::Linear,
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
    fn note_off_where_and_choke_where_pick_by_note_and_id() {
        let mut pool = VoicePool::new(4, 1000.0);
        let params = AdsrParams::default();
        pool.note_on(60, 1, 1.0, params, 1.0);
        pool.note_on(60, 2, 1.0, params, 1.0);
        pool.note_on(62, 3, 1.0, params, 1.0);
        pool.note_off_where(true, |note, id| note == 60 && id == 2);
        assert_eq!(pool.released_voice_count(), 1);
        let mut finished = Vec::with_capacity(8);
        pool.choke_where(|note, _| note == 60, &mut finished);
        finished.sort();
        assert_eq!(finished, vec![(60, 1), (60, 2)]);
        assert_eq!(pool.active_voice_count(), 1);
        // A full list drops the report, never grows.
        let mut full = Vec::with_capacity(1);
        full.push((0u8, 0i64));
        pool.choke_where(|_, _| true, &mut full);
        assert_eq!((full.len(), full.capacity()), (1, 1));
        assert_eq!(pool.active_voice_count(), 0);
    }

    #[test]
    fn voice_pool_render_removes_finished_voices() {
        let mut pool = VoicePool::new(4, 1000.0);
        let params = AdsrParams {
            delay_secs: 0.0,
            fall: Fall::Linear,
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
            delay_secs: 0.0,
            fall: Fall::Linear,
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
            delay_secs: 0.0,
            fall: Fall::Linear,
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
            delay_secs: 0.0,
            fall: Fall::Linear,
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
            delay_secs: 0.0,
            fall: Fall::Linear,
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
            delay_secs: 0.0,
            fall: Fall::Linear,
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
            delay_secs: 0.0,
            fall: Fall::Linear,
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
            delay_secs: 0.0,
            fall: Fall::Linear,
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
            delay_secs: 0.0,
            fall: Fall::Linear,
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

    #[global_allocator]
    static ALLOCATOR: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

    fn noise_buffer(seed: u32, len: usize) -> Vec<f32> {
        let mut seed = seed;
        (0..len)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                seed as f32 / u32::MAX as f32 * 2.0 - 1.0
            })
            .collect()
    }

    #[test]
    fn the_sinc_table_matches_the_reference_kernel_within_1e_4() {
        let mut seed = 0x1234_5679u32;
        let mut rand = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as f32 / u32::MAX as f32
        };
        let left = noise_buffer(11, 4096);
        let right = noise_buffer(12, 4096);
        let tables: Vec<(f32, SincTable)> = [1.0f32, 0.7, 0.4, 0.2, 0.0625]
            .iter()
            .map(|&c| (c, SincTable::new(c, 8)))
            .collect();
        let mut max_diff = 0.0f32;
        for _ in 0..20_000 {
            let pos = 20.0 + rand() as f64 * 4000.0;
            let (cutoff, table) = &tables[(rand() * 4.999) as usize];
            let reference_l = sinc_interpolate_reference(&left[..], pos, *cutoff, 8, None);
            let reference_r = sinc_interpolate_reference(&right[..], pos, *cutoff, 8, None);
            let mono = table.interpolate(&left[..], pos, None);
            let (l, r) = table.interpolate_stereo(&left[..], &right[..], pos, None);
            for diff in [mono - reference_l, l - reference_l, r - reference_r] {
                max_diff = max_diff.max(diff.abs());
            }
        }
        assert!(max_diff <= 1e-4, "max difference {max_diff}");
    }

    #[test]
    fn the_bank_picks_the_cutoff_rounded_down() {
        let bank = SincBank::new(8);
        let index = |t: &SincTable| bank.tables.iter().position(|x| std::ptr::eq(x, t)).unwrap();
        assert_eq!(index(bank.pick(1.0)), 0);
        assert_eq!(index(bank.pick(1.5)), 0);
        // Between steps 1 and 2 (0.891 and 0.794): the lower cutoff, step 2.
        assert_eq!(index(bank.pick(0.85)), 2);
        // Exactly a step stays on it.
        assert_eq!(index(bank.pick(0.5)), 6);
        assert_eq!(index(bank.pick(0.5001)), 6);
        assert_eq!(index(bank.pick(0.4999)), 7);
        assert_eq!(index(bank.pick(0.001)), SINC_BANK_STEPS - 1);
    }

    #[test]
    fn rendering_through_the_bank_allocates_nothing() {
        let source = noise_buffer(5, 48_000);
        let mut pool = VoicePool::new(16, 48_000.0);
        pool.set_sinc_bank(Some(Arc::new(SincBank::new(8))));
        for n in 0..16u8 {
            pool.note_on(
                40 + n * 3,
                n as i64,
                0.5 + n as f32 * 0.25,
                AdsrParams::default(),
                1.0,
            );
        }
        let mut out = vec![0.0f32; 64];
        let mut out_r = vec![0.0f32; 64];
        let events = || alloc_counter::thread_alloc_count() + alloc_counter::thread_free_count();
        let before = events();
        for _ in 0..16 {
            pool.render(&source[..], InterpolationQuality::Sinc, &mut out);
            pool.render_stereo(
                &source[..],
                &source[..],
                InterpolationQuality::Sinc,
                &mut out,
                &mut out_r,
            );
        }
        assert_eq!(events(), before);
        assert!(out.iter().any(|&v| v != 0.0));
    }

    /// A slice that hides its contiguous view, to force the per-read path.
    struct ReadOnly<'a>(&'a [f32]);

    impl PlaybackSource for ReadOnly<'_> {
        fn len(&self) -> usize {
            self.0.len()
        }

        fn read(&self, i: i64, release_anchor: Option<i64>) -> f32 {
            self.0.read(i, release_anchor)
        }
    }

    #[test]
    fn a_slice_source_takes_the_contiguous_path_bit_for_bit() {
        let left = noise_buffer(21, 600);
        let right = noise_buffer(22, 600);
        let bank = SincBank::new(8);
        let mut seed = 99u32;
        let mut rand = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as f32 / u32::MAX as f32
        };
        assert!(left[..].contiguous(0, 16, None).is_some());
        assert!(left[..].contiguous(-1, 16, None).is_none());
        assert!(left[..].contiguous(585, 16, None).is_none());
        for _ in 0..5000 {
            // Spans both edges so the fast and the fallback path both run.
            let pos = -12.0 + rand() as f64 * 624.0;
            let table = bank.pick(0.3 + rand() * 0.7);
            let fast = table.interpolate(&left[..], pos, None);
            let slow = table.interpolate(&ReadOnly(&left), pos, None);
            assert_eq!(fast.to_bits(), slow.to_bits(), "mono at {pos}");
            let fast = table.interpolate_stereo(&left[..], &right[..], pos, None);
            let slow = table.interpolate_stereo(&ReadOnly(&left), &ReadOnly(&right), pos, None);
            assert_eq!(fast.0.to_bits(), slow.0.to_bits(), "left at {pos}");
            assert_eq!(fast.1.to_bits(), slow.1.to_bits(), "right at {pos}");
        }
    }

    #[test]
    fn a_voice_without_a_bank_still_renders_sinc() {
        let source = noise_buffer(6, 8000);
        let mut pool = VoicePool::new(2, 48_000.0);
        pool.note_on(60, 0, 1.7, AdsrParams::default(), 1.0);
        let mut out = vec![0.0f32; 256];
        pool.render(&source[..], InterpolationQuality::Sinc, &mut out);
        let mut voice = Voice::new(
            60,
            0,
            1.7,
            AdsrEnvelope::new(AdsrParams::default(), 48_000.0),
            0,
            0.0,
            1.0,
            (NoteExpressions::new(48_000.0), Tilt::new(48_000.0)),
        );
        let mut expected = vec![0.0f32; 256];
        for slot in expected.iter_mut() {
            let raw = sinc_interpolate(&source[..], voice.playhead, 1.0 / 1.7, 8, None);
            *slot += raw * voice.envelope.advance() * voice.gain;
            voice.playhead += voice.ratio() as f64;
        }
        assert_eq!(out, expected);
    }
}
