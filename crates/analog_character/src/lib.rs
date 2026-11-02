//! The small imperfections of analog circuits, as parts any instrument can
//! combine with its own numbers:
//!
//! - [`Feature`]: how strong one imperfection is at a Chaos amount 0..1.
//!   Zero up to its `start`, rising linearly to its `vintage` strength at
//!   [`VINTAGE_AT`] (a well-kept vintage instrument), then on to its
//!   `caricature` strength at 1 (one overdue for service).
//! - [`seed`]: one seed from a note's parts (note number, voice slot, a
//!   per-note counter the instrument resets on Stop), so playback, export
//!   and freeze always draw the same imperfections, while a repeated note
//!   still differs.
//! - [`Draws`]: seeded uniform draws.
//! - [`Drift`]: a slow random walk pulled back toward the centre (a
//!   discrete Ornstein-Uhlenbeck process), stepped every
//!   [`DRIFT_STEP_FRAMES`] samples and smoothed in between, as a circuit's
//!   temperature wanders. Its long-run spread is 1 (standard deviation),
//!   so a caller scales it by the feature's strength.
//!
//! Nothing here allocates; every part is `Copy`, made per note.

use xorshift::XorShift64Star;

/// The Chaos amount at which every feature reaches its vintage strength.
pub const VINTAGE_AT: f64 = 0.8;

/// Samples between a [`Drift`]'s random steps: the walk is far slower than
/// this (seconds), so a step per 64 samples, smoothed, is as good as one
/// per sample at a 64th of the draws.
pub const DRIFT_STEP_FRAMES: u32 = 64;

/// One imperfection's strength over the Chaos range.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Feature {
    /// Below this Chaos amount the feature is off.
    pub start: f64,
    /// Its strength at [`VINTAGE_AT`].
    pub vintage: f64,
    /// Its strength at Chaos 1.
    pub caricature: f64,
}

impl Feature {
    pub const fn new(start: f64, vintage: f64, caricature: f64) -> Self {
        Self {
            start,
            vintage,
            caricature,
        }
    }

    /// Its strength at Chaos `c`: 0 up to `start` (and for NaN), linear to
    /// `vintage` at [`VINTAGE_AT`], linear on to `caricature` at 1, held
    /// there above.
    pub fn at(&self, c: f64) -> f64 {
        if c.is_nan() || c <= self.start {
            0.0
        } else if c <= VINTAGE_AT {
            self.vintage * (c - self.start) / (VINTAGE_AT - self.start)
        } else {
            let t = ((c - VINTAGE_AT) / (1.0 - VINTAGE_AT)).min(1.0);
            self.vintage + (self.caricature - self.vintage) * t
        }
    }
}

/// splitmix64's finalizer: every input bit moves every output bit.
fn mix(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// One seed from a note's parts, in order (different orders differ).
pub fn seed(parts: &[u64]) -> u64 {
    parts
        .iter()
        .fold(0x5EED_A7A1_06C4_A8A5, |acc, &p| mix(acc ^ p))
}

/// Seeded uniform draws.
#[derive(Clone, Copy, Debug)]
pub struct Draws(XorShift64Star);

impl Default for Draws {
    fn default() -> Self {
        Self::new(0)
    }
}

impl Draws {
    pub fn new(seed: u64) -> Self {
        Self(XorShift64Star::new(mix(seed)))
    }

    /// Uniform in [-1, 1).
    #[inline]
    pub fn bipolar(&mut self) -> f64 {
        (self.0.next_u64() >> 11) as f64 * (2.0 / (1u64 << 53) as f64) - 1.0
    }

    /// A draw with spread (standard deviation) 1 and mean 0: the sum of two
    /// uniforms (a triangle, bounded at ±√6, unlike a Gaussian's tails,
    /// which would let one note in thousands go wildly off).
    #[inline]
    pub fn spread(&mut self) -> f64 {
        // Each uniform on [-1, 1) has variance 1/3; two give 2/3.
        const SCALE: f64 = 1.224_744_871_391_589; // √(3/2)
        (self.bipolar() + self.bipolar()) * SCALE
    }
}

/// A [`Drift`]'s speed at one sample rate.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DriftRate {
    /// How much of the walk each step keeps, e^(-step/τ).
    keep: f64,
    /// The fresh share each step adds, √(1 − keep²), so the spread stays 1.
    fresh: f64,
    /// The per-sample smoothing toward the walk (one step's time constant).
    smooth: f64,
}

impl DriftRate {
    /// A walk that forgets its past over `secs` (its time constant) at
    /// sample rate `fs`.
    pub fn new(secs: f64, fs: f64) -> Self {
        let step_secs = DRIFT_STEP_FRAMES as f64 / fs;
        let keep = (-step_secs / secs.max(step_secs)).exp();
        Self {
            keep,
            fresh: (1.0 - keep * keep).sqrt(),
            smooth: 1.0 - (-1.0 / DRIFT_STEP_FRAMES as f64).exp(),
        }
    }
}

/// A slow, mean-reverting random walk with spread 1 (see the crate doc).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Drift {
    /// What the caller reads: `walk`, smoothed per sample.
    level: f64,
    walk: f64,
    countdown: u32,
}

impl Drift {
    /// A walk already wandered somewhere, as a circuit that has been on a
    /// while: drawn from its long-run spread.
    pub fn start(draws: &mut Draws) -> Self {
        let walk = draws.spread();
        Self {
            level: walk,
            walk,
            countdown: DRIFT_STEP_FRAMES,
        }
    }

    /// Where it is now.
    #[inline]
    pub fn level(&self) -> f64 {
        self.level
    }

    /// One sample on; returns the new level.
    #[inline]
    pub fn next(&mut self, rate: &DriftRate, draws: &mut Draws) -> f64 {
        if self.countdown == 0 {
            self.countdown = DRIFT_STEP_FRAMES;
            self.walk = self.walk * rate.keep + draws.spread() * rate.fresh;
        }
        self.countdown -= 1;
        self.level += rate.smooth * (self.walk - self.level);
        self.level
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_feature_is_off_below_its_start_vintage_at_80_and_caricature_at_1() {
        let f = Feature::new(0.2, 1.0, 3.0);
        assert_eq!(f.at(0.0), 0.0);
        assert_eq!(f.at(0.2), 0.0);
        assert_eq!(f.at(f64::NAN), 0.0);
        assert!((f.at(0.5) - 0.5).abs() < 1e-12);
        assert!((f.at(VINTAGE_AT) - 1.0).abs() < 1e-12);
        assert!((f.at(0.9) - 2.0).abs() < 1e-12);
        assert!((f.at(1.0) - 3.0).abs() < 1e-12);
        assert!((f.at(1.5) - 3.0).abs() < 1e-12);
    }

    #[test]
    fn seeds_depend_on_every_part_and_their_order() {
        let a = seed(&[60, 3, 1]);
        assert_eq!(a, seed(&[60, 3, 1]));
        assert_ne!(a, seed(&[61, 3, 1]));
        assert_ne!(a, seed(&[60, 4, 1]));
        assert_ne!(a, seed(&[60, 3, 2]));
        assert_ne!(a, seed(&[3, 60, 1]));
    }

    #[test]
    fn draws_are_deterministic_bounded_and_spread_one() {
        let mut a = Draws::new(7);
        let mut b = Draws::new(7);
        let n = 200_000;
        let (mut sum, mut sq) = (0.0, 0.0);
        for _ in 0..n {
            let x = a.spread();
            assert_eq!(x.to_bits(), b.spread().to_bits());
            assert!(x.abs() <= 6f64.sqrt());
            sum += x;
            sq += x * x;
        }
        let mean = sum / n as f64;
        let sd = (sq / n as f64 - mean * mean).sqrt();
        assert!(mean.abs() < 0.01, "mean {mean}");
        assert!((sd - 1.0).abs() < 0.01, "sd {sd}");
        for _ in 0..10_000 {
            let x = a.bipolar();
            assert!((-1.0..1.0).contains(&x));
        }
    }

    /// The walk keeps a spread near 1 over a long run, is pulled back to
    /// the centre (its mean over a minute near 0), moves slowly (no step
    /// between samples bigger than a step's share), and repeats from a seed.
    #[test]
    fn drift_wanders_slowly_and_returns_to_the_centre() {
        let fs = 48_000.0;
        let rate = DriftRate::new(2.0, fs);
        let run = |seed: u64| {
            let mut draws = Draws::new(seed);
            let mut d = Drift::start(&mut draws);
            (0..(fs as usize * 120))
                .map(|_| d.next(&rate, &mut draws))
                .collect::<Vec<f64>>()
        };
        let x = run(11);
        assert_eq!(x, run(11));
        let n = x.len() as f64;
        let mean = x.iter().sum::<f64>() / n;
        let sd = (x.iter().map(|v| (v - mean) * (v - mean)).sum::<f64>() / n).sqrt();
        assert!(mean.abs() < 0.3, "mean {mean}");
        assert!((0.6..1.3).contains(&sd), "sd {sd}");
        let biggest_move = x
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f64::max);
        assert!(biggest_move < 0.02, "moved {biggest_move} in one sample");
    }
}
