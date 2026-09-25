//! Half-band FIR decimators for oversampled voices (plan 4.1: 2x, then
//! 4x, stopband >= 80 dB). Kaiser-windowed half-band designs, computed
//! once at construction; every other tap is zero, so each stage costs
//! about a quarter of its length in multiplies per output sample.

use std::f64::consts::PI;

/// Audio band that must survive decimation untouched and unaliased.
pub const PASSBAND_HZ: f64 = 20_000.0;
/// Design target (a margin over the plan's 80 dB).
const STOPBAND_DB: f64 = 90.0;

/// Zeroth-order modified Bessel function, for the Kaiser window.
fn bessel_i0(x: f64) -> f64 {
    let mut sum = 1.0;
    let mut term = 1.0;
    let q = x * x / 4.0;
    for m in 1..60 {
        term *= q / (m * m) as f64;
        sum += term;
        if term < 1e-17 * sum {
            break;
        }
    }
    sum
}

/// One 2:1 stage.
#[derive(Clone, Debug)]
pub struct HalfbandStage {
    taps: Vec<f64>,
    history: Vec<f64>,
    pos: usize,
}

impl HalfbandStage {
    /// A stage at input rate `fs_in` keeping `0..PASSBAND_HZ` and killing
    /// everything that folds into it: the stopband starts at
    /// `fs_in / 2 - PASSBAND_HZ`.
    pub fn new(fs_in: f64) -> Self {
        let transition = (fs_in / 2.0 - 2.0 * PASSBAND_HZ).max(fs_in * 0.02) / fs_in;
        let beta = 0.1102 * (STOPBAND_DB - 8.7);
        let estimate = ((STOPBAND_DB - 7.95) / (14.36 * transition)).ceil() as usize + 1;
        // Half-band length 4m + 3 keeps the centre tap and an odd count.
        let m = estimate.saturating_sub(3).div_ceil(4);
        let len = 4 * m + 3;
        let centre = (len / 2) as f64;
        let i0_beta = bessel_i0(beta);
        let taps = (0..len)
            .map(|n| {
                let x = n as f64 - centre;
                let sinc = if x == 0.0 {
                    0.5
                } else {
                    (PI * x / 2.0).sin() / (PI * x)
                };
                let r = x / centre;
                sinc * bessel_i0(beta * (1.0 - r * r).max(0.0).sqrt()) / i0_beta
            })
            .collect::<Vec<_>>();
        Self {
            history: vec![0.0; len],
            taps,
            pos: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.taps.len()
    }

    pub fn is_empty(&self) -> bool {
        self.taps.is_empty()
    }

    /// Magnitude response at `f` (fraction of the input rate).
    pub fn response(&self, f: f64) -> f64 {
        let (mut re, mut im) = (0.0, 0.0);
        for (n, t) in self.taps.iter().enumerate() {
            let ph = -2.0 * PI * f * n as f64;
            re += t * ph.cos();
            im += t * ph.sin();
        }
        (re * re + im * im).sqrt()
    }

    fn push(&mut self, x: f64) {
        self.history[self.pos] = x;
        self.pos = (self.pos + 1) % self.history.len();
    }

    /// Takes two input samples, returns one output sample.
    pub fn process(&mut self, a: f64, b: f64) -> f64 {
        self.push(a);
        self.push(b);
        let len = self.history.len();
        let mut acc = 0.0;
        for (i, t) in self.taps.iter().enumerate() {
            if *t != 0.0 {
                // taps[0] meets the newest sample.
                acc += t * self.history[(self.pos + len - 1 - i) % len];
            }
        }
        acc
    }
}

/// A chain of stages decimating by 1, 2 or 4.
#[derive(Clone, Debug)]
pub struct Decimator {
    factor: usize,
    first: Option<HalfbandStage>,
    second: Option<HalfbandStage>,
}

impl Decimator {
    pub fn new(factor: usize, fs_out: f64) -> Self {
        assert!(matches!(factor, 1 | 2 | 4), "oversampling is 1, 2 or 4");
        let (first, second) = match factor {
            1 => (None, None),
            2 => (Some(HalfbandStage::new(2.0 * fs_out)), None),
            _ => (
                Some(HalfbandStage::new(4.0 * fs_out)),
                Some(HalfbandStage::new(2.0 * fs_out)),
            ),
        };
        Self {
            factor,
            first,
            second,
        }
    }

    pub fn factor(&self) -> usize {
        self.factor
    }

    /// `input.len() == factor`; returns one output sample.
    pub fn process(&mut self, input: &[f64]) -> f64 {
        match (&mut self.first, &mut self.second) {
            (None, _) => input[0],
            (Some(one), None) => one.process(input[0], input[1]),
            (Some(one), Some(two)) => {
                let a = one.process(input[0], input[1]);
                let b = one.process(input[2], input[3]);
                two.process(a, b)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Plan 11 test 7's separate unit test: stopband >= 80 dB over every
    /// band that folds into 0..20 kHz, flat passband.
    #[test]
    fn halfband_stages_reach_80_db_stopband() {
        for fs_out in [44_100.0, 48_000.0, 96_000.0] {
            for fs_in in [2.0 * fs_out, 4.0 * fs_out] {
                let stage = HalfbandStage::new(fs_in);
                let stop_start = (fs_in / 2.0 - PASSBAND_HZ) / fs_in;
                let mut worst = f64::NEG_INFINITY;
                for i in 0..=400 {
                    let f = stop_start + (0.5 - stop_start) * i as f64 / 400.0;
                    worst = worst.max(20.0 * stage.response(f).log10());
                }
                assert!(worst <= -80.0, "fs_in {fs_in}: stopband {worst} dB");
                for i in 0..=200 {
                    let f = PASSBAND_HZ / fs_in * i as f64 / 200.0;
                    let db = 20.0 * stage.response(f).log10();
                    assert!(db.abs() < 0.01, "fs_in {fs_in}: passband {db} dB at {f}");
                }
            }
        }
    }
}
