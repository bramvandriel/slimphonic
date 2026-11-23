//! The BS.1770-4 Annex 2 true-peak interpolator: 4x oversampling, one channel.

const TAPS: usize = 16;
/// The in-between phases; phase 0 is the input sample itself.
const PHASES: usize = 3;
const KAISER_BETA: f64 = 8.0;
/// The tap the interpolator is centred on: `TAPS / 2 - 1` back from the newest.
const CENTRE: usize = TAPS / 2 - 1;

fn bessel_i0(x: f64) -> f64 {
    let (mut sum, mut term, mut k) = (1.0, 1.0, 1.0);
    let q = x * x / 4.0;
    loop {
        term *= q / (k * k);
        sum += term;
        if term < sum * 1e-17 {
            return sum;
        }
        k += 1.0;
    }
}

/// Kaiser-windowed-sinc weights of the three in-between phases (a quarter,
/// a half, three quarters between two samples), cutoff at the input's
/// Nyquist; each row sums to 1.
fn interpolation_rows() -> [[f32; TAPS]; PHASES] {
    let mut rows = [[0.0; TAPS]; PHASES];
    let half = (TAPS / 2) as f64;
    let norm = bessel_i0(KAISER_BETA);
    for (p, row) in rows.iter_mut().enumerate() {
        let frac = (p + 1) as f64 / 4.0;
        let mut weights = [0.0f64; TAPS];
        for (t, w) in weights.iter_mut().enumerate() {
            let d = t as f64 - CENTRE as f64 - frac;
            let sinc = (std::f64::consts::PI * d).sin() / (std::f64::consts::PI * d);
            let x = d / half;
            let window = if x.abs() >= 1.0 {
                0.0
            } else {
                bessel_i0(KAISER_BETA * (1.0 - x * x).sqrt()) / norm
            };
            *w = sinc * window;
        }
        let sum: f64 = weights.iter().sum();
        for (r, w) in row.iter_mut().zip(weights) {
            *r = (w / sum) as f32;
        }
    }
    rows
}

/// Finds the highest magnitude of the signal 4x oversampled. No
/// allocation after `new`, so a limiter's detector may call it per sample.
///
/// The output for the sample centred in the window arrives
/// [`TruePeak::GROUP_DELAY_FRAMES`] frames after that sample went in: the
/// interpolator needs the 8 samples after it.
#[derive(Clone)]
pub struct TruePeak {
    rows: [[f32; TAPS]; PHASES],
    /// The last `TAPS` input samples, oldest first.
    history: [f32; TAPS],
}

impl Default for TruePeak {
    fn default() -> Self {
        Self::new()
    }
}

impl TruePeak {
    /// Frames between a sample entering and its four phases being read.
    pub const GROUP_DELAY_FRAMES: usize = TAPS / 2;

    pub fn new() -> Self {
        Self {
            rows: interpolation_rows(),
            history: [0.0; TAPS],
        }
    }

    /// Feeds one sample; returns the largest magnitude among the four
    /// phases around the sample fed `GROUP_DELAY_FRAMES` ago (phase 0 is
    /// that sample, read; the others are convolved).
    #[inline]
    pub fn push(&mut self, sample: f32) -> f32 {
        let h = &mut self.history;
        h.copy_within(1.., 0);
        h[TAPS - 1] = sample;
        let mut peak = h[CENTRE].abs();
        for row in &self.rows {
            let v: f32 = h.iter().zip(row).map(|(x, w)| x * w).sum();
            peak = peak.max(v.abs());
        }
        peak
    }

    /// Feeds a block; returns the largest value `push` gave. Bit for bit
    /// the same as feeding the samples one by one.
    pub fn process(&mut self, block: &[f32]) -> f32 {
        block.iter().fold(0.0, |peak, &s| peak.max(self.push(s)))
    }

    /// Forgets the history (as if only silence had come before).
    pub fn reset(&mut self) {
        self.history = [0.0; TAPS];
    }
}
