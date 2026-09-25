//! The f64 coupled-form (rotation) resonator the one-way modal banks are
//! built from (plan section 3: not `crates/biquad`, whose f32 DF2T loses
//! precision at 20 Hz / 192 kHz and zippers under modulation). The state
//! is a phasor rotated and scaled once per sample, so changing frequency
//! or decay between samples never changes the stored energy abruptly.
//! Unused by the phase-0 network (its node modes are two-way lumped
//! oscillators, see `bridge.rs`); the background bank and body use it
//! from phase 3.

use std::f64::consts::PI;

/// Magnitudes below this are flushed to zero at block end (plan 3:
/// portable denormal protection).
pub const DENORMAL_FLOOR: f64 = 1e-30;

#[derive(Clone, Copy, Debug, Default)]
pub struct Resonator {
    re: f64,
    im: f64,
    cos: f64,
    sin: f64,
    radius: f64,
}

impl Resonator {
    pub fn new(freq_hz: f64, t60_s: f64, sample_rate: f64) -> Self {
        let mut r = Self::default();
        r.set(freq_hz, t60_s, sample_rate);
        r
    }

    /// Retunes without touching the state (modulation-safe).
    pub fn set(&mut self, freq_hz: f64, t60_s: f64, sample_rate: f64) {
        let w = 2.0 * PI * freq_hz / sample_rate;
        self.cos = w.cos();
        self.sin = w.sin();
        self.radius = (-crate::units::LN_1000 / (t60_s.max(1e-4) * sample_rate)).exp();
    }

    /// Adds `input` to the real part, rotates, returns the imaginary
    /// part (a decaying sine for an impulse).
    #[inline]
    pub fn tick(&mut self, input: f64) -> f64 {
        let re = self.re + input;
        let im = self.im;
        self.re = self.radius * (self.cos * re - self.sin * im);
        self.im = self.radius * (self.sin * re + self.cos * im);
        self.im
    }

    pub fn flush_denormals(&mut self) {
        if self.re.abs() < DENORMAL_FLOOR {
            self.re = 0.0;
        }
        if self.im.abs() < DENORMAL_FLOOR {
            self.im = 0.0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rings_at_its_frequency_and_decays_by_its_t60() {
        let fs = 192_000.0;
        let mut r = Resonator::new(20.0, 1.0, fs);
        let mut crossings = 0;
        let mut prev = 0.0;
        let mut peak_late: f64 = 0.0;
        let first = r.tick(1.0);
        assert!(first > 0.0);
        for i in 1..fs as usize {
            let y = r.tick(0.0);
            if prev < 0.0 && y >= 0.0 {
                crossings += 1;
            }
            if i > fs as usize - 10_000 {
                peak_late = peak_late.max(y.abs());
            }
            prev = y;
        }
        assert!((crossings - 20i32).abs() <= 1);
        // The phasor starts at magnitude 1; after 1 s (the T60) the
        // peaks of the last 52 ms (0.95..1 s) lie between -57 and -60 dB.
        let db = 20.0 * peak_late.log10();
        assert!((-60.5..-56.5).contains(&db), "{db}");
    }
}
