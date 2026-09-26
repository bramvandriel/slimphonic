//! Mechanics noise layers (plan 4.5). Phase 1 has the pick's: a nail
//! scrape of band-passed pink noise (2-6 kHz, 2 ms attack, 3-8 ms long),
//! triggered by the onset of pick-string contact — causal, so it follows
//! the physical pluck rather than the note-on. Deterministic: each burst
//! draws from the voice's own seeded RNG.

use crate::xorshift::XorShift64Star;

/// Scrape attack (plan 4.5).
const ATTACK_S: f64 = 0.002;
/// Band edges of the scrape (Hz).
const BAND_LO_HZ: f64 = 2_000.0;
const BAND_HI_HZ: f64 = 6_000.0;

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
        let w = 2.0 * std::f64::consts::PI * centre_hz.min(0.4 * sample_rate) / sample_rate;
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

/// One voice's scrape generator.
#[derive(Clone, Copy, Debug)]
pub struct Scrape {
    rng: XorShift64Star,
    /// Paul Kellet's economy pink filter state.
    pink: [f64; 3],
    /// Two band-pass sections: one is too shallow to keep pink noise's
    /// low end out of a 2-6 kHz band.
    band: [BandPass; 2],
    level: f64,
    t: f64,
    attack: f64,
    length: f64,
    k: f64,
}

impl Scrape {
    pub fn new(sample_rate: f64) -> Self {
        let centre = (BAND_LO_HZ * BAND_HI_HZ).sqrt();
        Self {
            rng: XorShift64Star::new(1),
            pink: [0.0; 3],
            band: [BandPass::new(centre, centre / (BAND_HI_HZ - BAND_LO_HZ), sample_rate); 2],
            level: 0.0,
            t: f64::INFINITY,
            attack: ATTACK_S,
            length: 0.005,
            k: 1.0 / sample_rate,
        }
    }

    /// Starts a burst: `peak` in the caller's units (the instrument uses
    /// newtons, a force-like send), `length` 3-8 ms, noise from `seed`.
    pub fn trigger(&mut self, peak: f64, length: f64, seed: u64) {
        self.rng = XorShift64Star::new(seed);
        // The filters stop ticking between bursts: start each one from
        // rest, or a burst depends on whichever burst this slot played
        // last (and a reseeded render is not reproducible).
        self.pink = [0.0; 3];
        for b in &mut self.band {
            b.clear();
        }
        self.level = peak;
        self.length = length.max(2.0 * ATTACK_S);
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
        let white = self.rng.next_bipolar();
        let p = &mut self.pink;
        p[0] = 0.99765 * p[0] + white * 0.099_046;
        p[1] = 0.963 * p[1] + white * 0.296_516_4;
        p[2] = 0.57 * p[2] + white * 1.052_691_3;
        let pink = p[0] + p[1] + p[2] + white * 0.1848;
        let env = if self.t < self.attack {
            self.t / self.attack
        } else {
            // Raised-cosine fall over the rest of the burst.
            let x = (self.t - self.attack) / (self.length - self.attack);
            0.5 * (1.0 + (std::f64::consts::PI * x).cos())
        };
        self.t += self.k;
        let first = self.band[0].tick(pink);
        let banded = self.band[1].tick(first);
        self.level * env * banded
    }
}

/// Scrape length from the pick's stiffness: a floppy pick drags longer
/// (8 ms at 200 N/m) than a stiff one (3 ms at 5000 N/m), log in between.
pub fn scrape_length(pick_stiffness: f64) -> f64 {
    let t = ((pick_stiffness.clamp(200.0, 5_000.0) / 200.0).ln() / 25f64.ln()).clamp(0.0, 1.0);
    0.008 - 0.005 * t
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let band = crate::analysis::dtft_magnitude(&a[..after], 3_500.0, fs);
        let low = crate::analysis::dtft_magnitude(&a[..after], 300.0, fs);
        assert!(band > 5.0 * low, "band {band} low {low}");
    }
}
