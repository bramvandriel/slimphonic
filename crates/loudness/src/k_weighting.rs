//! BS.1770 K-weighting: the filter every loudness number is measured through.

/// A general IIR filter, Direct Form II Transposed; `a[0]` is normalized
/// in `new`.
pub struct IirFilter {
    b: Vec<f64>,
    a: Vec<f64>,
    state: Vec<f64>,
}

impl IirFilter {
    pub fn new(mut b: Vec<f64>, mut a: Vec<f64>) -> Self {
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

    /// Multiplies the filter's gain (its numerator) by `factor`.
    pub fn scale_gain(&mut self, factor: f64) {
        self.b.iter_mut().for_each(|c| *c *= factor);
    }

    /// The normalised `(b, a)` coefficients.
    pub fn coefficients(&self) -> (&[f64], &[f64]) {
        (&self.b, &self.a)
    }

    pub fn process_sample(&mut self, x: f64) -> f64 {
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

    pub fn reset(&mut self) {
        self.state.iter_mut().for_each(|s| *s = 0.0);
    }
}

/// BS.1770 K-weighting at `sample_rate`: `biquad::k_weighting_coeffs`, the
/// one design the Compressor's makeup also runs on, here as `Vec`s for the
/// f64-state [`IirFilter`].
pub fn k_weighting_coeffs(sample_rate: f32) -> [(Vec<f64>, Vec<f64>); 2] {
    biquad::k_weighting_coeffs(sample_rate as f64).map(|(b, a)| (b.to_vec(), a.to_vec()))
}

/// A running K-weighting filter pair.
pub struct KWeighting {
    pub(crate) stage1: IirFilter,
    pub(crate) stage2: IirFilter,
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
