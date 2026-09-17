//! Fast, allocation-free level-metering primitives — the groundwork for
//! VU/peak meters on any channel or bus, requested ahead of the meters
//! themselves actually being wired into the UI. Everything here is plain
//! Rust, no external DSP crate: a handful of small, well-defined filters
//! and running-value trackers, each cheap enough to run on the audio
//! thread once per block.
//!
//! Two corrections to the request this was built from, worth recording
//! here since they shaped what's implemented:
//!
//! - **No FFT.** FFTW/KissFFT compute a *frequency spectrum* — needed for
//!   a spectrum analyzer or per-band EQ display, not for a level meter.
//!   dBFS, dB(A), and LUFS are all *time-domain* measures (they reduce a
//!   block of samples to a single loudness number); pulling in an FFT
//!   library for them would be unnecessary weight, working against this
//!   project's own "minimal dependencies" goal for zero benefit.
//! - **dBFS peak convention.** "-3 dBFS is a halving of the volume" is
//!   the *power* convention (10·log10); the near-universal convention
//!   for a digital peak meter is the *amplitude* one (20·log10), where
//!   -6 dBFS is half amplitude. Using anything else would make this
//!   DAW's numbers not match any other DAW's meters, so `dbfs_peak`/
//!   `dbfs_rms` below use the standard 20·log10 form.
//!
//! LUFS here is a **simplified, momentary** loudness estimate — the
//! ITU-R BS.1770 K-weighting pre-filter (hardcoded coefficients,
//! calibrated for 48kHz — see `k_weighting_coeffs_48k`) followed by
//! mean-square and the spec's -0.691 dB offset, applied to whatever
//! block is handed in. It does **not** implement BS.1770's gating or
//! multi-window (momentary/short-term/integrated) loudness — that's a
//! meaningfully bigger feature (buffering history, silence-gating,
//! relative/absolute thresholds) that can be layered on top of this same
//! K-weighting filter later if full EBU R128 compliance is ever actually
//! needed.
//!
//! `dbfs_peak` and `PeakHold` now drive the mixer's volume-knob VU
//! meters (`ui/mixer.rs`) — `dba_rms`/`AWeighting` and
//! `lufs_momentary`/`KWeighting` are still unconnected, kept for
//! whenever a meter wants a perceptually-weighted reading instead of a
//! plain peak; hence the blanket allow below rather than pruning them.
#![allow(dead_code)]

/// A general-purpose IIR filter (arbitrary order), run one sample at a
/// time via Direct Form II Transposed — the same structure both
/// `AWeighting` and `KWeighting` are built from. `b`/`a` are ascending
/// powers of z^-1 (`b[0]`/`a[0]` are the z^0 coefficients); `a[0]` need
/// not be pre-normalized to 1.0, `new` does that once up front.
struct IirFilter {
    b: Vec<f64>,
    a: Vec<f64>,
    state: Vec<f64>,
}

impl IirFilter {
    fn new(mut b: Vec<f64>, mut a: Vec<f64>) -> Self {
        let order = b.len().max(a.len()).saturating_sub(1);
        b.resize(order + 1, 0.0);
        a.resize(order + 1, 0.0);
        let a0 = a[0];
        for x in &mut b {
            *x /= a0;
        }
        for x in &mut a {
            *x /= a0;
        }
        Self {
            b,
            a,
            state: vec![0.0; order],
        }
    }

    fn process_sample(&mut self, x: f64) -> f64 {
        let order = self.state.len();
        let y = self.b[0] * x + self.state.first().copied().unwrap_or(0.0);
        for i in 0..order {
            let b_next = self.b.get(i + 1).copied().unwrap_or(0.0);
            let a_next = self.a.get(i + 1).copied().unwrap_or(0.0);
            let carry = self.state.get(i + 1).copied().unwrap_or(0.0);
            self.state[i] = b_next * x - a_next * y + carry;
        }
        y
    }

    fn reset(&mut self) {
        self.state.iter_mut().for_each(|s| *s = 0.0);
    }
}

/// Multiplies two polynomials given as ascending-power-of-z^-1
/// coefficient lists — used to build up the A-weighting filter's
/// numerator/denominator as a product of first-order factors, one per
/// analog pole/zero.
fn poly_mul(a: &[f64], b: &[f64]) -> Vec<f64> {
    let mut out = vec![0.0; a.len() + b.len() - 1];
    for (i, &ai) in a.iter().enumerate() {
        for (j, &bj) in b.iter().enumerate() {
            out[i + j] += ai * bj;
        }
    }
    out
}

/// The standard analog A-weighting curve (IEC 61672-1) has 4 zeros at
/// s=0 and 6 real poles — at `-2*pi*f1` (doubled), `-2*pi*f4` (doubled),
/// `-2*pi*f2`, and `-2*pi*f3`. Every pole/zero here is real (no complex
/// conjugate pairs), so the whole design — including the bilinear
/// transform down to a digital filter — only ever needs real-number
/// arithmetic.
const A_WEIGHTING_F1: f64 = 20.598997057568145;
const A_WEIGHTING_F2: f64 = 107.65264864304628;
const A_WEIGHTING_F3: f64 = 737.8622307362899;
const A_WEIGHTING_F4: f64 = 12194.21714799801;

/// Builds the digital A-weighting filter's `(b, a)` coefficients at
/// `sample_rate` via the bilinear transform (`s = -2*pi*f`, each analog
/// pole `p` mapping to `z = (2*fs + p) / (2*fs - p)`) — real poles in,
/// real digital poles out, no complex arithmetic needed. The bilinear
/// transform pads two implicit zeros at Nyquist (`z = -1`) to match the
/// numerator's order to the denominator's, which is expected/correct
/// for a strictly-proper analog filter (more poles than zeros), not an
/// omission.
///
/// The *overall gain* here is arbitrary (not analytically normalized to
/// 0dB at 1kHz) — `AWeighting::new` calibrates it empirically instead,
/// by measuring the filter's own response to a 1kHz test tone, which
/// sidesteps needing to evaluate the analog transfer function at a
/// complex frequency just to compute a normalization constant.
fn a_weighting_coeffs(sample_rate: f32) -> (Vec<f64>, Vec<f64>) {
    let fs = sample_rate as f64;
    let two_fs = 2.0 * fs;
    let pole_freqs_hz = [
        A_WEIGHTING_F1,
        A_WEIGHTING_F1,
        A_WEIGHTING_F4,
        A_WEIGHTING_F4,
        A_WEIGHTING_F2,
        A_WEIGHTING_F3,
    ];

    let mut denom = vec![1.0];
    for &f in &pole_freqs_hz {
        let p = -2.0 * std::f64::consts::PI * f;
        let p_digital = (two_fs + p) / (two_fs - p);
        denom = poly_mul(&denom, &[1.0, -p_digital]);
    }

    let mut numer = vec![1.0];
    for _ in 0..4 {
        numer = poly_mul(&numer, &[1.0, -1.0]); // 4 zeros at DC (z = 1)
    }
    for _ in 0..2 {
        numer = poly_mul(&numer, &[1.0, 1.0]); // 2 implicit zeros at Nyquist (z = -1)
    }
    (numer, denom)
}

/// A running A-weighting filter, calibrated to 0dB gain at 1kHz — feed
/// it samples one at a time via `process`, or a whole block via
/// `dba_rms`/`dba_peak`.
pub struct AWeighting {
    filter: IirFilter,
}

impl AWeighting {
    pub fn new(sample_rate: f32) -> Self {
        let (b, a) = a_weighting_coeffs(sample_rate);
        let mut filter = IirFilter::new(b, a);

        // Empirical 0dB-at-1kHz calibration: run a 1kHz test tone through
        // a scratch copy of the filter, drop the startup transient, and
        // rescale `b` so the steady-state RMS ratio comes out to 1.0.
        let test_len = (sample_rate * 0.05).max(64.0) as usize;
        let mut calib = IirFilter::new(filter.b.clone(), filter.a.clone());
        let mut in_sq = 0.0f64;
        let mut out_sq = 0.0f64;
        let settle = test_len / 4;
        for i in 0..test_len {
            let x = (2.0 * std::f64::consts::PI * 1000.0 * i as f64 / sample_rate as f64).sin();
            let y = calib.process_sample(x);
            if i >= settle {
                in_sq += x * x;
                out_sq += y * y;
            }
        }
        if out_sq > 0.0 {
            let ratio = (in_sq / out_sq).sqrt();
            for c in &mut filter.b {
                *c *= ratio;
            }
        }

        Self { filter }
    }

    /// Filters one sample, returning the A-weighted result.
    pub fn process(&mut self, sample: f32) -> f32 {
        self.filter.process_sample(sample as f64) as f32
    }

    pub fn reset(&mut self) {
        self.filter.reset();
    }
}

/// dB(A): A-weighted RMS level of `samples`, in dB relative to full
/// scale (same 0dB-at-amplitude-1.0 reference as `dbfs_rms` — the
/// A-weighting curve only reshapes the frequency response, it doesn't
/// change what "full scale" means). Not capped at 0dB: a plugin or
/// effect amplifying past unity can genuinely read positive.
pub fn dba_rms(samples: &[f32], weighting: &mut AWeighting) -> f32 {
    if samples.is_empty() {
        return f32::NEG_INFINITY;
    }
    let sum_sq: f64 = samples
        .iter()
        .map(|&s| (weighting.process(s) as f64).powi(2))
        .sum();
    to_db((sum_sq / samples.len() as f64).sqrt() as f32)
}

/// ITU-R BS.1770's K-weighting pre-filter — a high-shelf stage followed
/// by a high-pass stage. Coefficients are the spec's own published
/// values, calibrated for **48kHz**; used as-is regardless of the
/// engine's actual sample rate, since a proper per-rate re-derivation
/// (bilinear-transforming the underlying analog shelf/highpass design,
/// the same way `a_weighting_coeffs` does) isn't warranted for a
/// momentary-only, "good enough for a meter" estimate — see this
/// module's own doc comment.
fn k_weighting_coeffs_48k() -> [(Vec<f64>, Vec<f64>); 2] {
    let stage1 = (
        vec![1.53512485958697, -2.69169618940638, 1.19839281085285],
        vec![1.0, -1.69065929318241, 0.73248077421585],
    );
    let stage2 = (
        vec![1.0, -2.0, 1.0],
        vec![1.0, -1.99004745483398, 0.99007225036621],
    );
    [stage1, stage2]
}

/// A running K-weighting filter pair, for LUFS metering — see
/// `lufs_momentary`.
pub struct KWeighting {
    stage1: IirFilter,
    stage2: IirFilter,
}

impl KWeighting {
    /// `sample_rate` isn't used yet (see `k_weighting_coeffs_48k`'s own
    /// doc comment) — taken as a parameter anyway so a future per-rate
    /// re-derivation doesn't need to change every call site.
    pub fn new(_sample_rate: f32) -> Self {
        let [(b1, a1), (b2, a2)] = k_weighting_coeffs_48k();
        Self {
            stage1: IirFilter::new(b1, a1),
            stage2: IirFilter::new(b2, a2),
        }
    }

    pub fn process(&mut self, sample: f32) -> f32 {
        self.stage2
            .process_sample(self.stage1.process_sample(sample as f64)) as f32
    }

    pub fn reset(&mut self) {
        self.stage1.reset();
        self.stage2.reset();
    }
}

/// A simplified, momentary LUFS estimate for `samples` (one channel's
/// worth) — K-weight, mean-square, then BS.1770's own -0.691 dB offset.
/// Not full EBU R128 (no gating, no multi-window integration) — see this
/// module's own doc comment for what that would additionally take.
pub fn lufs_momentary(samples: &[f32], weighting: &mut KWeighting) -> f32 {
    if samples.is_empty() {
        return f32::NEG_INFINITY;
    }
    let mean_sq: f64 = samples
        .iter()
        .map(|&s| (weighting.process(s) as f64).powi(2))
        .sum::<f64>()
        / samples.len() as f64;
    if mean_sq <= 0.0 {
        return f32::NEG_INFINITY;
    }
    (-0.691 + 10.0 * mean_sq.log10()) as f32
}

fn to_db(linear_amplitude: f32) -> f32 {
    if linear_amplitude <= 0.0 {
        f32::NEG_INFINITY
    } else {
        20.0 * linear_amplitude.log10()
    }
}

/// Peak (not RMS) dBFS of `samples` — the loudest single sample in the
/// block, relative to full scale (amplitude 1.0 = 0dB, standard digital
/// peak-meter convention — see this module's own doc comment on why
/// that's 20·log10, not 10·log10).
pub fn dbfs_peak(samples: &[f32]) -> f32 {
    let peak = samples.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
    to_db(peak)
}

/// RMS dBFS of `samples` — steadier and less spiky than `dbfs_peak`,
/// closer to perceived loudness for a sustained signal (though still not
/// a perceptual/loudness-weighted measure the way `dba_rms`/
/// `lufs_momentary` are).
pub fn dbfs_rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return f32::NEG_INFINITY;
    }
    let sum_sq: f32 = samples.iter().map(|&s| s * s).sum();
    to_db((sum_sq / samples.len() as f32).sqrt())
}

/// Defaults for the mixer's volume-knob VU meters (`ui/mixer.rs`): no
/// real hold (falls immediately once the signal quiets down, since
/// there's no separate numeric peak readout here to make readable — just
/// a knob's glow) and a smooth decay, fast enough to feel responsive
/// without flickering frame to frame.
pub const VU_HOLD_SECONDS: f32 = 0.0;
pub const VU_DECAY_DB_PER_SECOND: f32 = 24.0;
/// Where the knob-fill VU meters go fully dark / reach full brightness —
/// the user's own request: 0dBFS (or louder, capped) is full color,
/// -20dBFS is "totally dark again".
pub const VU_DARK_AT_DBFS: f32 = -20.0;
pub const VU_FULL_AT_DBFS: f32 = 0.0;
/// At or below this, a level reads as genuine silence rather than just
/// "quiet" — `VU_DARK_AT_DBFS` alone (-20dBFS) already drives
/// `vu_fraction` down to `0.0`, but `name_color::scale_lightness` at
/// `t=0.0` still leaves a barely-visible tint (OKLCH `L=0` with nonzero
/// chroma is out-of-gamut, so the round-trip back to sRGB doesn't land
/// on exact black — see that function's own regression test), which is
/// what the user's own report ("VU meters do not fade to full black")
/// was actually seeing. Same threshold the Master loudness chart
/// (`ui/mixer.rs`) already uses for its own "-∞" reading, reused here
/// rather than a second, independently-chosen number.
pub const VU_SILENT_AT_DBFS: f32 = -100.0;

/// Ballistics for the Master strip's loudness-chart numeric readout
/// (`ui/mixer.rs`'s `draw_master_loudness_chart`), much gentler than the
/// VU meter's own — the user's own report that the plain, per-frame
/// instantaneous reading was too jumpy to read at a glance. The chart's
/// scrolling *trace* stays instantaneous either way; only the number
/// drawn on top of it goes through this hold.
pub const MASTER_CHART_READING_HOLD_SECONDS: f32 = 1.0;
pub const MASTER_CHART_READING_DECAY_DB_PER_SECOND: f32 = 6.0;

/// Defaults for the top bar's CPU-load light (`ui/top_bar.rs`), fed
/// through this same `PeakHold` but in plain percent rather than dB — a
/// short hold (long enough that a brief spike is still visible for a
/// moment) followed by a fast decay (loud enough per second that the
/// light still reads as "current load", not a slow-fading average).
pub const CPU_LOAD_HOLD_SECONDS: f32 = 0.2;
pub const CPU_LOAD_DECAY_PERCENT_PER_SECOND: f32 = 150.0;

/// Classic VU-meter ballistics: holds at the loudest value seen for
/// `hold_seconds` after it's reached, then decays down at
/// `decay_db_per_second` until either a new (higher) peak arrives or it
/// settles at whatever floor `update` is fed. Works in dB (or any
/// already-logarithmic unit) — pass in `dbfs_peak`/`dba_rms`/
/// `lufs_momentary`'s own output each block.
#[derive(Clone)]
pub struct PeakHold {
    hold_seconds: f32,
    decay_db_per_second: f32,
    current_db: f32,
    time_since_peak: f32,
}

impl PeakHold {
    pub fn new(hold_seconds: f32, decay_db_per_second: f32) -> Self {
        Self {
            hold_seconds,
            decay_db_per_second,
            current_db: f32::NEG_INFINITY,
            time_since_peak: 0.0,
        }
    }

    /// Feeds one new measurement (e.g. this block's `dbfs_peak`) and
    /// `dt_seconds` (this block's duration) forward, returning the held
    /// value to actually display.
    pub fn update(&mut self, input_db: f32, dt_seconds: f32) -> f32 {
        if input_db >= self.current_db {
            self.current_db = input_db;
            self.time_since_peak = 0.0;
        } else {
            self.time_since_peak += dt_seconds;
            if self.time_since_peak > self.hold_seconds {
                self.current_db =
                    (self.current_db - self.decay_db_per_second * dt_seconds).max(input_db);
            }
        }
        self.current_db
    }

    pub fn reset(&mut self) {
        self.current_db = f32::NEG_INFINITY;
        self.time_since_peak = 0.0;
    }
}

/// Maps a dB level to a `0.0..=1.0` "how full" fraction for a VU-style
/// meter — `0.0` at/below `dark_at_db`, `1.0` at/above `full_at_db`,
/// linear in dB in between. `level_db` being non-finite (silence reads
/// as `NEG_INFINITY` throughout this module) reads as `0.0`, same as any
/// level at or below `dark_at_db`.
pub fn vu_fraction(level_db: f32, dark_at_db: f32, full_at_db: f32) -> f32 {
    if !level_db.is_finite() || full_at_db <= dark_at_db {
        return 0.0;
    }
    ((level_db - dark_at_db) / (full_at_db - dark_at_db)).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(freq: f32, sample_rate: f32, len: usize, amplitude: f32) -> Vec<f32> {
        (0..len)
            .map(|i| amplitude * (2.0 * std::f32::consts::PI * freq * i as f32 / sample_rate).sin())
            .collect()
    }

    #[test]
    fn dbfs_peak_of_full_scale_sine_is_zero() {
        let s = sine(1000.0, 48000.0, 4800, 1.0);
        assert!(
            (dbfs_peak(&s) - 0.0).abs() < 0.1,
            "expected ~0dBFS, got {}",
            dbfs_peak(&s)
        );
    }

    #[test]
    fn dbfs_peak_of_half_amplitude_is_about_minus_6db() {
        let s = sine(1000.0, 48000.0, 4800, 0.5);
        let db = dbfs_peak(&s);
        assert!(
            (db - (-6.02)).abs() < 0.2,
            "expected ~-6.02dBFS for half amplitude, got {db}"
        );
    }

    #[test]
    fn dbfs_rms_of_a_sine_is_about_3db_below_its_peak() {
        // RMS of a sine = amplitude / sqrt(2), i.e. ~-3.01dB relative to
        // its own peak — a basic sanity check that dbfs_rms and
        // dbfs_peak agree with each other, not just with themselves.
        let s = sine(1000.0, 48000.0, 4800, 1.0);
        let diff = dbfs_peak(&s) - dbfs_rms(&s);
        assert!(
            (diff - 3.01).abs() < 0.1,
            "expected ~3.01dB peak-to-RMS gap for a sine, got {diff}"
        );
    }

    #[test]
    fn silence_is_negative_infinity_dbfs() {
        let s = vec![0.0f32; 100];
        assert_eq!(dbfs_peak(&s), f32::NEG_INFINITY);
        assert_eq!(dbfs_rms(&s), f32::NEG_INFINITY);
    }

    #[test]
    fn a_weighting_is_close_to_unity_at_1khz() {
        let sample_rate = 48000.0;
        let mut w = AWeighting::new(sample_rate);
        let s = sine(1000.0, sample_rate, 4800, 1.0);
        let db = dba_rms(&s, &mut w);
        let unweighted = dbfs_rms(&s);
        assert!((db - unweighted).abs() < 0.5, "expected A-weighting to be close to 0dB gain at 1kHz, got {db} vs unweighted {unweighted}");
    }

    #[test]
    fn a_weighting_attenuates_bass_much_more_than_a_1khz_tone() {
        let sample_rate = 48000.0;
        let low = sine(31.5, sample_rate, 9600, 1.0);
        let mid = sine(1000.0, sample_rate, 9600, 1.0);
        let mut w_low = AWeighting::new(sample_rate);
        let mut w_mid = AWeighting::new(sample_rate);
        let low_db = dba_rms(&low, &mut w_low);
        let mid_db = dba_rms(&mid, &mut w_mid);
        // The A-weighting curve attenuates 31.5Hz by roughly 39dB per
        // the standard table — leave generous margin, this is a
        // real-time-safe approximation, not a certified implementation.
        assert!(mid_db - low_db > 20.0, "expected 31.5Hz to read at least 20dB quieter than 1kHz under A-weighting, got low={low_db} mid={mid_db}");
    }

    #[test]
    fn lufs_of_full_scale_sine_is_in_a_sane_ballpark() {
        // A 0dBFS 1kHz sine's integrated loudness is well-known to land
        // around -3.01 LUFS (K-weighting is close to flat at 1kHz, and
        // -0.691 + 10*log10(0.5) ≈ -3.7); this is a momentary, single-
        // block estimate so it won't match that exactly, but it should
        // be in the right neighborhood, not off by an order of
        // magnitude.
        let s = sine(1000.0, 48000.0, 48000, 1.0);
        let mut w = KWeighting::new(48000.0);
        let lufs = lufs_momentary(&s, &mut w);
        assert!(
            (-8.0..=0.0).contains(&lufs),
            "expected a plausible LUFS value for a 0dBFS 1kHz tone, got {lufs}"
        );
    }

    #[test]
    fn silence_is_negative_infinity_lufs() {
        let s = vec![0.0f32; 100];
        let mut w = KWeighting::new(48000.0);
        assert_eq!(lufs_momentary(&s, &mut w), f32::NEG_INFINITY);
    }

    #[test]
    fn peak_hold_holds_then_decays() {
        let mut hold = PeakHold::new(0.5, 20.0);
        assert_eq!(hold.update(-10.0, 0.1), -10.0);
        // Quieter input arrives, still within the hold window — should
        // stay pinned at the peak.
        assert_eq!(hold.update(-30.0, 0.1), -10.0);
        assert_eq!(hold.update(-30.0, 0.3), -10.0);
        // Past the hold window now — should start decaying, but not
        // below the current input.
        let after_decay = hold.update(-30.0, 0.5);
        assert!(
            (-30.0..-10.0).contains(&after_decay),
            "expected a value decaying from -10 toward -30, got {after_decay}"
        );
    }

    #[test]
    fn peak_hold_jumps_up_immediately_on_a_new_higher_peak() {
        let mut hold = PeakHold::new(0.5, 20.0);
        hold.update(-20.0, 0.1);
        assert_eq!(
            hold.update(-5.0, 0.1),
            -5.0,
            "a louder peak should replace the held value immediately, not wait out the hold/decay"
        );
    }

    #[test]
    fn vu_fraction_maps_the_dark_to_full_range_onto_zero_to_one() {
        assert_eq!(vu_fraction(-20.0, -20.0, 0.0), 0.0);
        assert_eq!(vu_fraction(0.0, -20.0, 0.0), 1.0);
        assert!((vu_fraction(-10.0, -20.0, 0.0) - 0.5).abs() < 1e-6);
        // Capped, not extrapolated, past either end.
        assert_eq!(vu_fraction(5.0, -20.0, 0.0), 1.0);
        assert_eq!(vu_fraction(-40.0, -20.0, 0.0), 0.0);
    }

    #[test]
    fn vu_fraction_of_silence_is_zero() {
        assert_eq!(vu_fraction(f32::NEG_INFINITY, -20.0, 0.0), 0.0);
    }
}
