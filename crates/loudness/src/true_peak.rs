//! The BS.1770-4 Annex 2 true-peak interpolator: 8x oversampling, one channel.

const TAPS: usize = 24;
/// The in-between phases; phase 0 is the input sample itself.
const PHASES: usize = 7;
/// `PHASES` padded to a vector's width, so the rows are stored tap-major.
const LANES: usize = 8;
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

/// Kaiser-windowed-sinc weights of the in-between phases (an eighth to
/// seven eighths between two samples), cutoff at the input's
/// Nyquist; each row sums to 1.
pub(crate) fn interpolation_rows<const TAPS: usize, const PHASES: usize>() -> [[f32; TAPS]; PHASES]
{
    let centre = TAPS / 2 - 1;
    let mut rows = [[0.0; TAPS]; PHASES];
    let half = (TAPS / 2) as f64;
    let norm = bessel_i0(KAISER_BETA);
    for (p, row) in rows.iter_mut().enumerate() {
        let frac = (p + 1) as f64 / (PHASES + 1) as f64;
        let mut weights = [0.0f64; TAPS];
        for (t, w) in weights.iter_mut().enumerate() {
            let d = t as f64 - centre as f64 - frac;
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

/// Finds the highest magnitude of the signal 8x oversampled. No
/// allocation after `new`, so a limiter's detector may call it per sample.
///
/// The output for the sample centred in the window arrives
/// [`TruePeak::GROUP_DELAY_FRAMES`] frames after that sample went in: the
/// interpolator needs the 12 samples after it.
#[derive(Clone)]
pub struct TruePeak {
    /// Tap-major: `columns[t][p]` is tap `t` of in-between phase `p` (lane
    /// `PHASES` is padding), so one tap updates every phase's sum at once.
    columns: [[f32; LANES]; TAPS],
    /// The last `TAPS` input samples twice over, so the window is always one
    /// contiguous slice and nothing shifts.
    ring: [f32; 2 * TAPS],
    /// Where the next sample goes; the window starts here, oldest first.
    next: usize,
}

impl Default for TruePeak {
    fn default() -> Self {
        Self::new()
    }
}

impl TruePeak {
    /// Frames between a sample entering and its eight phases being read.
    pub const GROUP_DELAY_FRAMES: usize = TAPS / 2;

    pub fn new() -> Self {
        let rows = interpolation_rows::<TAPS, PHASES>();
        let mut columns = [[0.0; LANES]; TAPS];
        for (p, row) in rows.iter().enumerate() {
            for (t, &w) in row.iter().enumerate() {
                columns[t][p] = w;
            }
        }
        Self {
            columns,
            ring: [0.0; 2 * TAPS],
            next: 0,
        }
    }

    /// Feeds one sample; returns the largest magnitude among the eight
    /// phases around the sample fed `GROUP_DELAY_FRAMES` ago (phase 0 is
    /// that sample, read; the others are convolved).
    #[inline]
    pub fn push(&mut self, sample: f32) -> f32 {
        self.ring[self.next] = sample;
        self.ring[self.next + TAPS] = sample;
        self.next = (self.next + 1) % TAPS;
        let window = &self.ring[self.next..self.next + TAPS];
        // Each phase adds its taps oldest first, as a plain dot product
        // would: the same bits, seven sums in one pass.
        let mut sums = [0.0f32; LANES];
        for (x, column) in window.iter().zip(&self.columns) {
            for (sum, w) in sums.iter_mut().zip(column) {
                *sum += x * w;
            }
        }
        sums.iter()
            .fold(window[CENTRE].abs(), |peak, v| peak.max(v.abs()))
    }

    /// Feeds a block; returns the largest value `push` gave. Bit for bit
    /// the same as feeding the samples one by one.
    pub fn process(&mut self, block: &[f32]) -> f32 {
        block.iter().fold(0.0, |peak, &s| peak.max(self.push(s)))
    }

    /// Forgets the history (as if only silence had come before).
    pub fn reset(&mut self) {
        self.ring = [0.0; 2 * TAPS];
        self.next = 0;
    }
}
