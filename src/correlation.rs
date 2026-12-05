//! The stereo correlation reading: left against right over about 300 ms, from blocks of samples.

/// The correlation's window, as the time constant of its running sums.
const CORRELATION_SECONDS: f64 = 0.3;
/// Mean square under which a signal counts as silent (-80 dBFS).
pub(crate) const SILENCE_ENERGY: f64 = 1e-8;

pub(crate) fn mean_square(samples: &[f32]) -> f64 {
    // An empty slice gives NaN, which no threshold accepts.
    samples.iter().map(|&s| f64::from(s).powi(2)).sum::<f64>() / samples.len() as f64
}

/// Left against right over about 300 ms: exponentially decaying sums.
#[derive(Default)]
pub(crate) struct Correlation {
    ll: f64,
    rr: f64,
    lr: f64,
    /// -1..1; rests at the last value while either side is silent.
    pub(crate) value: f32,
    pub(crate) active: bool,
}

impl Correlation {
    /// Adds `left` and `right` after `elapsed` frames of audio since the last call.
    pub(crate) fn push(&mut self, left: &[f32], right: &[f32], elapsed: u64, sample_rate: u32) {
        let tau = CORRELATION_SECONDS * f64::from(sample_rate);
        let decay = (-(elapsed as f64) / tau).exp();
        for sum in [&mut self.ll, &mut self.rr, &mut self.lr] {
            *sum *= decay;
        }
        for (&l, &r) in left.iter().zip(right) {
            let (l, r) = (f64::from(l), f64::from(r));
            self.ll += l * l;
            self.rr += r * r;
            self.lr += l * r;
        }
        self.active = self.ll / tau > SILENCE_ENERGY && self.rr / tau > SILENCE_ENERGY;
        if self.active {
            self.value = (self.lr / (self.ll * self.rr).sqrt()).clamp(-1.0, 1.0) as f32;
        }
    }
}

#[cfg(test)]
mod tests;
