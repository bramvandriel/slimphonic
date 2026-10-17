//! A Kaiser-windowed sinc, tabulated by fractional position: the one
//! band-limited interpolation kernel behind the take drift correction and
//! the batch converter ([`crate::batch`]).

/// `PHASES + 1` rows of `2 * half_taps` weights for fractional positions
/// `0..=1`, read with linear interpolation between rows. Tap `k` of a row
/// reads input frame `whole - half_taps + 1 + k`.
pub struct SincKernel {
    half_taps: usize,
    phases: usize,
    rows: Vec<f32>,
}

/// The modified Bessel function I0, by its power series.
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

impl SincKernel {
    /// A kernel with `half_taps` input frames either side, a Kaiser window
    /// of shape `beta` and `phases` table rows. `cutoff` is the sinc's
    /// corner as a fraction of the input's Nyquist (1.0 keeps all of it);
    /// each row is scaled to unity gain at DC.
    pub fn new(cutoff: f64, half_taps: usize, beta: f64, phases: usize) -> Self {
        let taps = 2 * half_taps;
        let norm = bessel_i0(beta);
        let mut rows = Vec::with_capacity((phases + 1) * taps);
        let mut row = vec![0.0f64; taps];
        for phase in 0..=phases {
            let frac = phase as f64 / phases as f64;
            for (k, w) in row.iter_mut().enumerate() {
                let d = k as f64 - (half_taps as f64 - 1.0) - frac;
                let arg = cutoff * d;
                let sinc = if arg.abs() < 1e-12 {
                    1.0
                } else {
                    (std::f64::consts::PI * arg).sin() / (std::f64::consts::PI * arg)
                };
                let x = d / half_taps as f64;
                let window = if x.abs() >= 1.0 {
                    0.0
                } else {
                    bessel_i0(beta * (1.0 - x * x).sqrt()) / norm
                };
                *w = sinc * window;
            }
            let sum: f64 = row.iter().sum();
            rows.extend(row.iter().map(|&w| (w / sum) as f32));
        }
        Self {
            half_taps,
            phases,
            rows,
        }
    }

    /// Input frames either side of the interpolation point.
    pub fn half_taps(&self) -> usize {
        self.half_taps
    }

    /// The weights at fraction `frac` in `0..1`, into `out` (`2 *
    /// half_taps` long).
    pub fn weights(&self, frac: f64, out: &mut [f32]) {
        let taps = 2 * self.half_taps;
        let pos = frac * self.phases as f64;
        let row = (pos as usize).min(self.phases - 1);
        let t = (pos - row as f64) as f32;
        let a = &self.rows[row * taps..(row + 1) * taps];
        let b = &self.rows[(row + 1) * taps..(row + 2) * taps];
        for k in 0..taps {
            out[k] = a[k] + (b[k] - a[k]) * t;
        }
    }
}
