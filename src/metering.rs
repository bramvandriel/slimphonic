//! Allocation-free level metering: peak/RMS dBFS, A-weighted RMS, and a
//! simplified momentary LUFS (BS.1770 K-weighting + mean-square, no
//! gating or integration), plus VU ballistics. Peak dBFS uses the
//! amplitude convention (20·log10, -6 dB = half amplitude) so the
//! numbers match other DAWs. `dba_rms`/`lufs_momentary` have no meter
//! consumer yet, hence the blanket allow.
#![allow(dead_code)]

/// A general IIR filter, Direct Form II Transposed; `a[0]` is normalized
/// in `new`.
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

/// Multiplies two polynomials in ascending powers of z^-1.
fn poly_mul(a: &[f64], b: &[f64]) -> Vec<f64> {
    let mut out = vec![0.0; a.len() + b.len() - 1];
    for (i, &ai) in a.iter().enumerate() {
        for (j, &bj) in b.iter().enumerate() {
            out[i + j] += ai * bj;
        }
    }
    out
}

/// The analog A-weighting curve (IEC 61672-1): 4 zeros at s=0 and 6 real
/// poles, so the whole design stays in real arithmetic.
const A_WEIGHTING_F1: f64 = 20.598997057568145;
const A_WEIGHTING_F2: f64 = 107.65264864304628;
const A_WEIGHTING_F3: f64 = 737.8622307362899;
const A_WEIGHTING_F4: f64 = 12194.21714799801;

/// Digital A-weighting coefficients at `sample_rate` via the bilinear
/// transform. Overall gain is left arbitrary; `AWeighting::new`
/// calibrates 0dB at 1kHz empirically.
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

/// A running A-weighting filter, 0dB at 1kHz.
pub struct AWeighting {
    filter: IirFilter,
}

impl AWeighting {
    pub fn new(sample_rate: f32) -> Self {
        let (b, a) = a_weighting_coeffs(sample_rate);
        let mut filter = IirFilter::new(b, a);

        // Empirical 0dB-at-1kHz calibration on a scratch copy.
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

/// A-weighted RMS in dB relative to full scale; not capped at 0.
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

/// BS.1770 K-weighting at `sample_rate`: a high shelf (the head's
/// acoustic effect) then a high-pass (RLB). BS.1770 publishes only 48kHz
/// coefficients; these are the analog-derived designs behind them (the
/// parameters libebur128 and pyloudnorm use), bilinear-transformed with
/// pre-warping, which reproduce the published 48kHz values.
fn k_weighting_coeffs(sample_rate: f32) -> [(Vec<f64>, Vec<f64>); 2] {
    use std::f64::consts::PI;
    let fs = sample_rate as f64;

    const SHELF_HZ: f64 = 1681.974450955533;
    const SHELF_GAIN_DB: f64 = 3.999843853973347;
    const SHELF_Q: f64 = 0.7071752369554196;
    let k = (PI * SHELF_HZ / fs).tan();
    let vh = 10f64.powf(SHELF_GAIN_DB / 20.0);
    let vb = vh.powf(0.4996667741545416);
    let a0 = 1.0 + k / SHELF_Q + k * k;
    let shelf = (
        vec![
            (vh + vb * k / SHELF_Q + k * k) / a0,
            2.0 * (k * k - vh) / a0,
            (vh - vb * k / SHELF_Q + k * k) / a0,
        ],
        vec![
            1.0,
            2.0 * (k * k - 1.0) / a0,
            (1.0 - k / SHELF_Q + k * k) / a0,
        ],
    );

    const HIGH_PASS_HZ: f64 = 38.13547087602444;
    const HIGH_PASS_Q: f64 = 0.5003270373238773;
    let k = (PI * HIGH_PASS_HZ / fs).tan();
    let a0 = 1.0 + k / HIGH_PASS_Q + k * k;
    let high_pass = (
        vec![1.0, -2.0, 1.0],
        vec![
            1.0,
            2.0 * (k * k - 1.0) / a0,
            (1.0 - k / HIGH_PASS_Q + k * k) / a0,
        ],
    );
    [shelf, high_pass]
}

/// A running K-weighting filter pair.
pub struct KWeighting {
    stage1: IirFilter,
    stage2: IirFilter,
}

impl KWeighting {
    pub fn new(sample_rate: f32) -> Self {
        let [(b1, a1), (b2, a2)] = k_weighting_coeffs(sample_rate);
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

/// Momentary LUFS of one channel's block (not full EBU R128).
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

/// Peak dBFS of the block (amplitude 1.0 = 0dB).
pub fn dbfs_peak(samples: &[f32]) -> f32 {
    let peak = samples.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
    to_db(peak)
}

/// Peak dBFS of one interleaved channel within `samples` (stride
/// `num_channels`, starting at `channel`); allocation-free, one pass.
/// `-inf` for an out-of-range channel.
pub fn dbfs_peak_channel(samples: &[f32], channel: usize, num_channels: usize) -> f32 {
    if num_channels == 0 || channel >= num_channels {
        return f32::NEG_INFINITY;
    }
    let peak = samples
        .iter()
        .skip(channel)
        .step_by(num_channels)
        .fold(0.0f32, |m, &s| m.max(s.abs()));
    to_db(peak)
}

/// RMS dBFS of the block.
pub fn dbfs_rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return f32::NEG_INFINITY;
    }
    let sum_sq: f32 = samples.iter().map(|&s| s * s).sum();
    to_db((sum_sq / samples.len() as f32).sqrt())
}

/// Mixer VU defaults: no hold, a smooth decay.
pub const VU_HOLD_SECONDS: f32 = 0.0;
pub const VU_DECAY_DB_PER_SECOND: f32 = 24.0;
/// Fully dark at -20dBFS, full at 0dBFS.
pub const VU_DARK_AT_DBFS: f32 = -20.0;
pub const VU_FULL_AT_DBFS: f32 = 0.0;
/// At or below this a level is genuine silence: the OKLCH tint at `t=0`
/// isn't exact black, so the meter needs a hard floor. Shared with the
/// Master chart's "-∞".
pub const VU_SILENT_AT_DBFS: f32 = -100.0;

/// Slow ballistics for the Master chart's numeric readout, so it's
/// readable at a glance.
pub const MASTER_CHART_READING_HOLD_SECONDS: f32 = 1.0;
pub const MASTER_CHART_READING_DECAY_DB_PER_SECOND: f32 = 6.0;
/// The Master chart's plotted line: rises at once, falls as a moving
/// average with this time constant, so a momentary dip doesn't jitter
/// the trace while a real drop still shows within a second.
pub const MASTER_CHART_RELEASE_SECONDS: f32 = 0.4;

/// Instant attack, exponential release: the value jumps up to any
/// higher input at once and, below that, eases down toward the input
/// as a first-order moving average with `release_seconds` as its time
/// constant. For a plotted level that should read calm, not a held peak
/// (that's `PeakHold`).
pub struct AsymmetricSmoother {
    release_seconds: f32,
    value: f32,
}

impl AsymmetricSmoother {
    pub fn new(release_seconds: f32) -> Self {
        Self {
            release_seconds,
            value: f32::NEG_INFINITY,
        }
    }

    /// Feeds one measurement and `dt_seconds`; returns the smoothed value.
    pub fn update(&mut self, input: f32, dt_seconds: f32) -> f32 {
        if !input.is_finite() {
            // Silence reads as -inf dB: fall toward the floor like any
            // other drop would, without poisoning the average.
            return self.update(f32::MIN / 2.0, dt_seconds);
        }
        if input >= self.value || !self.value.is_finite() {
            self.value = input;
        } else {
            let alpha = 1.0 - (-dt_seconds / self.release_seconds.max(1e-3)).exp();
            self.value += (input - self.value) * alpha;
        }
        self.value
    }

    pub fn reset(&mut self) {
        self.value = f32::NEG_INFINITY;
    }
}

#[cfg(test)]
mod asymmetric_smoother_tests {
    use super::*;

    #[test]
    fn jumps_up_at_once_and_eases_down() {
        let mut s = AsymmetricSmoother::new(0.5);
        assert_eq!(
            s.update(-20.0, 0.016),
            -20.0,
            "first reading is taken as is"
        );
        assert_eq!(s.update(-6.0, 0.016), -6.0, "a rise lands at once");
        let after_one_step = s.update(-30.0, 0.1);
        assert!(
            after_one_step < -6.0 && after_one_step > -30.0,
            "a drop eases: {after_one_step}"
        );
        // One time constant later it has covered ~63% of the drop.
        let mut v = after_one_step;
        for _ in 0..4 {
            v = s.update(-30.0, 0.1);
        }
        let covered = (-6.0 - v) / 24.0;
        assert!((covered - 0.63).abs() < 0.05, "covered {covered}");
        assert!(
            s.update(f32::NEG_INFINITY, 0.1) < v,
            "silence keeps falling"
        );
    }
}

/// The top bar's CPU light: a short hold, a fast decay.
pub const CPU_LOAD_HOLD_SECONDS: f32 = 0.2;
pub const CPU_LOAD_DECAY_PERCENT_PER_SECOND: f32 = 150.0;

/// VU ballistics: hold the peak for `hold_seconds`, then decay at
/// `decay_db_per_second`. Works in any "louder is bigger" unit.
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

    /// Feeds one measurement and `dt_seconds`; returns the held value.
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

/// How far back the CPU popup's per-plugin average looks.
pub const CPU_AVERAGE_WINDOW_SECONDS: f32 = 1.0;
/// The window's resolution: it is kept as this many equal time buckets,
/// plus the one filling now.
const AVERAGE_BUCKETS: usize = 32;

/// The time-weighted mean of a reading over the last `window` seconds,
/// fed once per GUI frame with that frame's reading and length. Until a
/// whole window has been fed it is the mean over what has been seen.
/// Fixed size: feeding it never allocates. The oldest whole bucket counts
/// only for the part still inside the window, so the span averaged is
/// exactly the window once full.
#[derive(Clone)]
pub struct WindowedAverage {
    bucket_seconds: f32,
    /// Reading x seconds, and seconds, per bucket; `current` is filling.
    sums: [f32; AVERAGE_BUCKETS + 1],
    spans: [f32; AVERAGE_BUCKETS + 1],
    current: usize,
    /// Whole buckets behind `current` holding data (up to `AVERAGE_BUCKETS`).
    whole: usize,
}

impl WindowedAverage {
    pub fn new(window_seconds: f32) -> Self {
        Self {
            bucket_seconds: window_seconds.max(1e-3) / AVERAGE_BUCKETS as f32,
            sums: [0.0; AVERAGE_BUCKETS + 1],
            spans: [0.0; AVERAGE_BUCKETS + 1],
            current: 0,
            whole: 0,
        }
    }

    /// Feeds `value`, held for `dt_seconds`; returns the mean over the
    /// window (`value` itself while nothing has been timed yet).
    pub fn update(&mut self, value: f32, dt_seconds: f32) -> f32 {
        let mut left = dt_seconds.max(0.0);
        while left > 0.0 {
            let room = self.bucket_seconds - self.spans[self.current];
            let take = left.min(room);
            self.sums[self.current] += value * take;
            self.spans[self.current] += take;
            left -= take;
            if self.spans[self.current] >= self.bucket_seconds * (1.0 - 1e-4) {
                self.current = (self.current + 1) % self.sums.len();
                self.sums[self.current] = 0.0;
                self.spans[self.current] = 0.0;
                self.whole = (self.whole + 1).min(AVERAGE_BUCKETS);
            }
        }
        self.mean().unwrap_or(value)
    }

    /// The mean so far, `None` before any time has been fed.
    pub fn mean(&self) -> Option<f32> {
        let n = self.sums.len();
        let (mut sum, mut span) = (self.sums[self.current], self.spans[self.current]);
        for back in 1..=self.whole {
            let i = (self.current + n - back) % n;
            // The oldest of a full window lies partly outside it by as much
            // as the current bucket has filled.
            let weight = if back == AVERAGE_BUCKETS {
                1.0 - self.spans[self.current] / self.bucket_seconds
            } else {
                1.0
            };
            sum += self.sums[i] * weight;
            span += self.spans[i] * weight;
        }
        (span > 0.0).then(|| sum / span)
    }

    /// Forgets everything: the window grows from nothing again.
    pub fn reset(&mut self) {
        self.sums = [0.0; AVERAGE_BUCKETS + 1];
        self.spans = [0.0; AVERAGE_BUCKETS + 1];
        self.current = 0;
        self.whole = 0;
    }
}

#[cfg(test)]
mod windowed_average_tests {
    use super::*;

    const FRAME: f32 = 1.0 / 60.0;

    fn feed(avg: &mut WindowedAverage, value: f32, seconds: f32) -> f32 {
        let frames = (seconds / FRAME).round() as usize;
        let mut last = value;
        for _ in 0..frames {
            last = avg.update(value, FRAME);
        }
        last
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.05
    }

    /// Half a second at 10 %, then 30 %: the mean over the last second.
    #[test]
    fn it_averages_a_series_over_the_last_second() {
        let mut avg = WindowedAverage::new(CPU_AVERAGE_WINDOW_SECONDS);
        assert!(close(feed(&mut avg, 10.0, 0.5), 10.0));
        // 0.5 s of 10 and 0.5 s of 30.
        assert!(close(feed(&mut avg, 30.0, 0.5), 20.0));
        // 0.25 s of 10 left in the window, 0.75 s of 30.
        let v = feed(&mut avg, 30.0, 0.25);
        assert!(close(v, 25.0), "{v}");
        // The 10s have left the window.
        assert!(close(feed(&mut avg, 30.0, 0.5), 30.0));
        // A spike of one frame moves a one-second mean by 1/60 of itself.
        let v = avg.update(90.0, FRAME);
        assert!(close(v, 31.0), "{v}");
    }

    /// Before a whole second has passed it is the mean of what was seen,
    /// not diluted by the empty rest of the window.
    #[test]
    fn the_window_grows_from_nothing() {
        let mut avg = WindowedAverage::new(CPU_AVERAGE_WINDOW_SECONDS);
        assert_eq!(avg.mean(), None);
        assert_eq!(avg.update(40.0, 0.0), 40.0, "no time yet: the reading");
        assert!(close(avg.update(40.0, FRAME), 40.0));
        assert!(close(avg.update(20.0, FRAME), 30.0));
        // A long frame counts for its length.
        let v = avg.update(10.0, 0.1);
        assert!(
            close(v, (40.0 * FRAME + 20.0 * FRAME + 1.0) / (2.0 * FRAME + 0.1)),
            "{v}"
        );
    }

    #[test]
    fn a_reset_forgets_everything() {
        let mut avg = WindowedAverage::new(CPU_AVERAGE_WINDOW_SECONDS);
        feed(&mut avg, 80.0, 2.0);
        avg.reset();
        assert_eq!(avg.mean(), None);
        assert!(close(avg.update(5.0, FRAME), 5.0));
    }
}

/// Maps dB to a 0..1 meter fraction, linear in dB between `dark_at_db`
/// and `full_at_db`; non-finite reads as 0.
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
    fn dbfs_peak_channel_reads_each_interleaved_channel_independently() {
        // L at half amplitude, R at full amplitude, interleaved.
        let l = sine(1000.0, 48000.0, 4800, 0.5);
        let r = sine(1000.0, 48000.0, 4800, 1.0);
        let interleaved: Vec<f32> = l.iter().zip(r.iter()).flat_map(|(&a, &b)| [a, b]).collect();
        let left_db = dbfs_peak_channel(&interleaved, 0, 2);
        let right_db = dbfs_peak_channel(&interleaved, 1, 2);
        assert!(
            (left_db - (-6.02)).abs() < 0.2,
            "expected the left channel alone to read ~-6dBFS, got {left_db}"
        );
        assert!(
            (right_db - 0.0).abs() < 0.1,
            "expected the right channel alone to read ~0dBFS, got {right_db}"
        );
    }

    #[test]
    fn dbfs_peak_channel_is_negative_infinity_for_an_out_of_range_channel() {
        let s = vec![1.0f32, 1.0, 1.0, 1.0];
        assert_eq!(dbfs_peak_channel(&s, 2, 2), f32::NEG_INFINITY);
        assert_eq!(dbfs_peak_channel(&s, 0, 0), f32::NEG_INFINITY);
    }

    #[test]
    fn dbfs_rms_of_a_sine_is_about_3db_below_its_peak() {
        // RMS of a sine is ~3.01dB below its peak.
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
        // The standard table attenuates 31.5Hz by ~39dB; generous margin.
        assert!(mid_db - low_db > 20.0, "expected 31.5Hz to read at least 20dB quieter than 1kHz under A-weighting, got low={low_db} mid={mid_db}");
    }

    #[test]
    fn lufs_of_full_scale_sine_is_in_a_sane_ballpark() {
        // A 0dBFS 1kHz sine is about -3 LUFS; a single-block estimate lands
        // nearby.
        let s = sine(1000.0, 48000.0, 48000, 1.0);
        let mut w = KWeighting::new(48000.0);
        let lufs = lufs_momentary(&s, &mut w);
        assert!(
            (-8.0..=0.0).contains(&lufs),
            "expected a plausible LUFS value for a 0dBFS 1kHz tone, got {lufs}"
        );
    }

    /// BS.1770-4's published 48kHz K-weighting coefficients (Table 1 and
    /// Table 2), (b, a) per stage.
    const BS1770_48K: [([f64; 3], [f64; 3]); 2] = [
        (
            [1.53512485958697, -2.69169618940638, 1.19839281085285],
            [1.0, -1.69065929318241, 0.73248077421585],
        ),
        ([1.0, -2.0, 1.0], [1.0, -1.99004745483398, 0.99007225036621]),
    ];

    /// Magnitude in dB at `freq` of biquad stages (b, a) at `fs`.
    fn magnitude_db<'a>(
        stages: impl IntoIterator<Item = (&'a [f64], &'a [f64])>,
        fs: f64,
        freq: f64,
    ) -> f64 {
        let w = -2.0 * std::f64::consts::PI * freq / fs;
        let eval = |c: &[f64]| {
            c.iter().enumerate().fold((0.0, 0.0), |(re, im), (n, &x)| {
                (re + x * (w * n as f64).cos(), im + x * (w * n as f64).sin())
            })
        };
        let mut db = 0.0;
        for (b, a) in stages {
            let (br, bi) = eval(b);
            let (ar, ai) = eval(a);
            db += 10.0 * ((br * br + bi * bi) / (ar * ar + ai * ai)).log10();
        }
        db
    }

    fn k_weighting_db(w: &KWeighting, fs: f64, freq: f64) -> f64 {
        magnitude_db(
            [
                (&w.stage1.b[..], &w.stage1.a[..]),
                (&w.stage2.b[..], &w.stage2.a[..]),
            ],
            fs,
            freq,
        )
    }

    /// At 48kHz the design reproduces BS.1770's published coefficients.
    #[test]
    fn k_weighting_at_48k_matches_the_published_coefficients() {
        let w = KWeighting::new(48_000.0);
        for (stage, (b, a)) in [&w.stage1, &w.stage2].into_iter().zip(BS1770_48K) {
            for (got, want) in stage.b.iter().zip(b).chain(stage.a.iter().zip(a)) {
                assert!((got - want).abs() < 1e-9, "{got} vs published {want}");
            }
        }
    }

    /// At other rates the response matches the published 48kHz filter's
    /// at the same frequencies, across the high-pass, the shelf's
    /// transition and its plateau (a filter reusing the 48kHz
    /// coefficients is off by 0.17dB at 44.1kHz and 2.8dB at 96kHz, at
    /// 100Hz).
    #[test]
    fn k_weighting_response_follows_the_sample_rate() {
        let published = BS1770_48K.map(|(b, a)| (b.to_vec(), a.to_vec()));
        let reference = |freq: f64| {
            magnitude_db(
                published.iter().map(|(b, a)| (&b[..], &a[..])),
                48_000.0,
                freq,
            )
        };
        // Sanity-check the reference curve itself: -13.3dB at 20Hz (the
        // RLB high-pass), +0.7dB at 1kHz (why BS.1770 subtracts 0.691),
        // +4dB above the shelf.
        assert!((reference(20.0) + 13.28).abs() < 0.01);
        assert!((reference(1_000.0) - 0.698).abs() < 0.01);
        assert!((reference(10_000.0) - 4.04).abs() < 0.01);
        for fs in [44_100.0, 96_000.0] {
            let w = KWeighting::new(fs as f32);
            for freq in [
                20.0, 30.0, 50.0, 100.0, 500.0, 1_000.0, 2_000.0, 3_000.0, 5_000.0, 10_000.0,
            ] {
                let (got, want) = (k_weighting_db(&w, fs, freq), reference(freq));
                assert!(
                    (got - want).abs() < 0.05,
                    "{fs}Hz, {freq}Hz: {got:.3}dB, reference {want:.3}dB"
                );
            }
        }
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
