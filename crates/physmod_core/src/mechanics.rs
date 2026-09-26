//! Mechanics noise layers (plan 4.5), all driven by the physics rather
//! than the note-on, and deterministic (each draws from a seeded RNG):
//! - the pick's nail scrape: band-passed pink noise (2-6 kHz, 2 ms
//!   attack, 3-8 ms long), fired by the onset of pick-string contact;
//! - the hammer's knock: a 1 ms click plus a short wooden resonance
//!   (300-800 Hz, ~20 ms), fired by each hammer-string contact;
//! - the bow's hair noise: band-limited noise (1-4 kHz) whose level the
//!   caller sets every sample from the bow's slip speed.

use crate::xorshift::XorShift64Star;

use std::f64::consts::PI;

/// Scrape attack (plan 4.5).
const SCRAPE_ATTACK_S: f64 = 0.002;
/// Band edges of the scrape and the bow noise (Hz).
const SCRAPE_BAND_HZ: (f64, f64) = (2_000.0, 6_000.0);
const BOW_BAND_HZ: (f64, f64) = (1_000.0, 4_000.0);
/// Hammer click length and knock decay to -60 dB (plan 4.5).
const CLICK_S: f64 = 0.001;
const KNOCK_T60_S: f64 = 0.02;
/// The knock's wood resonance spans this band, one frequency per strike.
const KNOCK_HZ: (f64, f64) = (300.0, 800.0);
/// The click's own share beside its resonance.
const CLICK_MIX: f64 = 0.3;

/// RBJ band-pass (constant 0 dB peak gain), f64.
#[derive(Clone, Copy, Debug, Default)]
struct BandPass {
    b0: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    x1: f64,
    x2: f64,
    y1: f64,
    y2: f64,
}

impl BandPass {
    fn new(centre_hz: f64, q: f64, sample_rate: f64) -> Self {
        // Clamp the centre below Nyquist for low host rates.
        let w = 2.0 * PI * centre_hz.min(0.4 * sample_rate) / sample_rate;
        let alpha = w.sin() / (2.0 * q);
        let a0 = 1.0 + alpha;
        Self {
            b0: alpha / a0,
            b2: -alpha / a0,
            a1: -2.0 * w.cos() / a0,
            a2: (1.0 - alpha) / a0,
            ..Default::default()
        }
    }

    fn clear(&mut self) {
        (self.x1, self.x2, self.y1, self.y2) = (0.0, 0.0, 0.0, 0.0);
    }

    #[inline]
    fn tick(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.b2 * self.x2 - self.a1 * self.y1 - self.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }
}

/// Pink noise through two band-pass sections (one is too shallow to keep
/// pink noise's low end out of a narrow band).
#[derive(Clone, Copy, Debug)]
struct BandNoise {
    rng: XorShift64Star,
    /// Paul Kellet's economy pink filter state.
    pink: [f64; 3],
    band: [BandPass; 2],
}

impl BandNoise {
    fn new((lo, hi): (f64, f64), sample_rate: f64) -> Self {
        let centre = (lo * hi).sqrt();
        Self {
            rng: XorShift64Star::new(1),
            pink: [0.0; 3],
            band: [BandPass::new(centre, centre / (hi - lo), sample_rate); 2],
        }
    }

    /// A fresh sequence from `seed`, the filters at rest: a burst never
    /// depends on the burst this slot played before (a reseeded render
    /// must reproduce).
    fn restart(&mut self, seed: u64) {
        self.rng = XorShift64Star::new(seed);
        self.pink = [0.0; 3];
        for b in &mut self.band {
            b.clear();
        }
    }

    #[inline]
    fn tick(&mut self) -> f64 {
        let white = self.rng.next_bipolar();
        let p = &mut self.pink;
        p[0] = 0.99765 * p[0] + white * 0.099_046;
        p[1] = 0.963 * p[1] + white * 0.296_516_4;
        p[2] = 0.57 * p[2] + white * 1.052_691_3;
        let pink = p[0] + p[1] + p[2] + white * 0.1848;
        let first = self.band[0].tick(pink);
        self.band[1].tick(first)
    }
}

/// One voice's scrape generator.
#[derive(Clone, Copy, Debug)]
pub struct Scrape {
    noise: BandNoise,
    level: f64,
    t: f64,
    length: f64,
    k: f64,
}

impl Scrape {
    pub fn new(sample_rate: f64) -> Self {
        Self {
            noise: BandNoise::new(SCRAPE_BAND_HZ, sample_rate),
            level: 0.0,
            t: f64::INFINITY,
            length: 0.005,
            k: 1.0 / sample_rate,
        }
    }

    /// Starts a burst: `peak` in the caller's units (the instrument uses
    /// newtons, a force-like send), `length` 3-8 ms, noise from `seed`.
    pub fn trigger(&mut self, peak: f64, length: f64, seed: u64) {
        self.noise.restart(seed);
        self.level = peak;
        self.length = length.max(2.0 * SCRAPE_ATTACK_S);
        self.t = 0.0;
    }

    pub fn is_active(&self) -> bool {
        self.t < self.length
    }

    /// One sample of the burst (0 when idle).
    #[inline]
    pub fn tick(&mut self) -> f64 {
        if self.t >= self.length {
            return 0.0;
        }
        let env = if self.t < SCRAPE_ATTACK_S {
            self.t / SCRAPE_ATTACK_S
        } else {
            // Raised-cosine fall over the rest of the burst.
            let x = (self.t - SCRAPE_ATTACK_S) / (self.length - SCRAPE_ATTACK_S);
            0.5 * (1.0 + (PI * x).cos())
        };
        self.t += self.k;
        self.level * env * self.noise.tick()
    }
}

/// Scrape length from the pick's stiffness: a floppy pick drags longer
/// (8 ms at 200 N/m) than a stiff one (3 ms at 5000 N/m), log in between.
pub fn scrape_length(pick_stiffness: f64) -> f64 {
    let t = ((pick_stiffness.clamp(200.0, 5_000.0) / 200.0).ln() / 25f64.ln()).clamp(0.0, 1.0);
    0.008 - 0.005 * t
}

/// One voice's hammer knock: a 1 ms click of white noise under a
/// raised-cosine window, and the same click through a wooden resonance
/// ringing for ~20 ms (the hammer shank and the key's wood).
#[derive(Clone, Copy, Debug)]
pub struct Knock {
    rng: XorShift64Star,
    wood: BandPass,
    level: f64,
    t: f64,
    k: f64,
    sample_rate: f64,
}

impl Knock {
    pub fn new(sample_rate: f64) -> Self {
        Self {
            rng: XorShift64Star::new(1),
            wood: BandPass::new(500.0, 4.0, sample_rate),
            level: 0.0,
            t: f64::INFINITY,
            k: 1.0 / sample_rate,
            sample_rate,
        }
    }

    /// Starts a knock of `peak` (the caller's units), its resonance at a
    /// frequency drawn from `seed` inside 300-800 Hz.
    pub fn trigger(&mut self, peak: f64, seed: u64) {
        self.rng = XorShift64Star::new(seed);
        let u = 0.5 * (self.rng.next_bipolar() + 1.0);
        let f = KNOCK_HZ.0 * (KNOCK_HZ.1 / KNOCK_HZ.0).powf(u);
        // Q from the decay: amplitude falls e^(-pi f t / Q), -60 dB at T60.
        let q = PI * f * KNOCK_T60_S / crate::units::LN_1000;
        self.wood = BandPass::new(f, q, self.sample_rate);
        self.level = peak;
        self.t = 0.0;
    }

    pub fn is_active(&self) -> bool {
        self.t < CLICK_S + KNOCK_T60_S
    }

    #[inline]
    pub fn tick(&mut self) -> f64 {
        if !self.is_active() {
            return 0.0;
        }
        let click = if self.t < CLICK_S {
            0.5 * (1.0 - (2.0 * PI * self.t / CLICK_S).cos()) * self.rng.next_bipolar()
        } else {
            0.0
        };
        self.t += self.k;
        // The resonance gains ~Q over its input: normalise it back.
        let wood = self.wood.tick(click);
        self.level * (CLICK_MIX * click + wood)
    }
}

/// The pedal's thump (plan 19.12): a CC64 transition knocks low (40-120
/// Hz band noise, 30 ms raised-cosine burst).
#[derive(Clone, Copy, Debug)]
pub struct Thump {
    noise: BandNoise,
    level: f64,
    t: f64,
    k: f64,
}

const THUMP_BAND_HZ: (f64, f64) = (40.0, 120.0);
const THUMP_S: f64 = 0.03;

impl Thump {
    pub fn new(sample_rate: f64) -> Self {
        Self {
            noise: BandNoise::new(THUMP_BAND_HZ, sample_rate),
            level: 0.0,
            t: f64::INFINITY,
            k: 1.0 / sample_rate,
        }
    }

    pub fn trigger(&mut self, peak: f64, seed: u64) {
        self.noise.restart(seed);
        self.level = peak;
        self.t = 0.0;
    }

    pub fn is_active(&self) -> bool {
        self.t < THUMP_S
    }

    #[inline]
    pub fn tick(&mut self) -> f64 {
        if !self.is_active() {
            return 0.0;
        }
        let env = 0.5 * (1.0 - (2.0 * PI * self.t / THUMP_S).cos());
        self.t += self.k;
        self.level * env * self.noise.tick()
    }
}

/// One voice's bow-hair noise: continuous band noise the caller scales
/// every sample (plan 4.5: loud in slip, quiet in stick).
#[derive(Clone, Copy, Debug)]
pub struct BowNoise {
    noise: BandNoise,
}

impl BowNoise {
    pub fn new(sample_rate: f64) -> Self {
        Self {
            noise: BandNoise::new(BOW_BAND_HZ, sample_rate),
        }
    }

    /// A new bow stroke: fresh noise from `seed`.
    pub fn restart(&mut self, seed: u64) {
        self.noise.restart(seed);
    }

    /// One sample at `level` (0 costs the filters' tick only).
    #[inline]
    pub fn tick(&mut self, level: f64) -> f64 {
        level * self.noise.tick()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::dtft_magnitude;

    #[test]
    fn a_burst_is_band_limited_short_and_deterministic() {
        let fs = 48_000.0;
        let render = || {
            let mut s = Scrape::new(fs);
            s.trigger(1.0, scrape_length(1500.0), 42);
            (0..960).map(|_| s.tick() as f32).collect::<Vec<_>>()
        };
        let a = render();
        assert_eq!(a, render());
        let len = scrape_length(1500.0);
        let after = (len * fs) as usize + 1;
        assert!(a[after..].iter().all(|v| *v == 0.0), "stops after {len} s");
        let peak = a.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(peak > 0.0);
        let band = dtft_magnitude(&a[..after], 3_500.0, fs);
        let low = dtft_magnitude(&a[..after], 300.0, fs);
        assert!(band > 5.0 * low, "band {band} low {low}");
    }

    /// A knock rings in the wood band for about its T60, then stops; it
    /// is reproducible from its seed, and a burst doesn't carry state
    /// into the next one.
    #[test]
    fn a_knock_is_short_woody_and_reproducible() {
        let fs = 48_000.0;
        let mut k = Knock::new(fs);
        let mut render = |seed| {
            k.trigger(1.0, seed);
            (0..2_400).map(|_| k.tick() as f32).collect::<Vec<_>>()
        };
        let a = render(7);
        let _ = render(8);
        assert_eq!(a, render(7));
        let stop = ((CLICK_S + KNOCK_T60_S) * fs) as usize + 1;
        assert!(a[stop..].iter().all(|v| *v == 0.0));
        let wood = (300..=800)
            .step_by(50)
            .map(|f| dtft_magnitude(&a[..stop], f as f64, fs))
            .fold(0.0f64, f64::max);
        let high = dtft_magnitude(&a[..stop], 8_000.0, fs);
        assert!(wood > 3.0 * high, "wood {wood} high {high}");
    }
}
