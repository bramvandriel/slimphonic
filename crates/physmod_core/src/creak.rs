//! *Strain* (plan 7, decided 7a): the wood creaking under load. A glued
//! joint that the body's slow flexing drags past its static friction
//! lets go in small slips, each one a knock into a low, loose joint
//! resonance (150-400 Hz, Q 4). Loud playing flexes the body enough to
//! creak; soft playing never does.
//!
//! Model, per sample:
//! - strain: the strings' force on the bridge (N) times the board's
//!   static compliance there (m/N), its static part blocked (one pole at
//!   `STATIC_BLOCK_HZ`), rectified and low-passed (two poles at 10 Hz):
//!   how far the vibration swings the board, its slow envelope, not its
//!   ringing. Static loads (the strings' tension, never modelled; a
//!   retired damper's pad holding its string deflected, which the engine
//!   lets go over seconds) set the joint, they don't work it: unblocked,
//!   a released chord's dampers bent an Upright board 2x further than
//!   the notes had, and it creaked for 9 s as they let go;
//! - load: how far that strain exceeds the knob's threshold, relative to
//!   it, `L = max(0, s / theta - 1)` (dimensionless);
//! - the joint: a unit-mass slider tied to the load by a unit spring,
//!   natural frequency `SLIP_HZ`, held by static friction `mu_s` and
//!   sliding against kinetic friction `mu_s / 2` (a two-level
//!   Coulomb curve, the simplest stick-slip law). Each stick phase draws
//!   its own `mu_s` from the instance's RNG (+-50 % around
//!   `STATIC_FRICTION`), so the slips come irregularly — the "stochastic
//!   onset" — yet reproducibly from a transport start;
//! - the joint's velocity, in units of its natural speed (a slip of the
//!   nominal grip peaks near `STATIC_FRICTION` in those units), drives
//!   its resonance (input scaled by 1 - r, so a steady drive at
//!   resonance gives unit gain); the resonance, relative to the nominal
//!   grip, times `CREAK_FORCE_N` is the force (N) into the body at the
//!   bridge point.
//!
//! Energy: the creak is an event source, not part of the passive
//! network. Its slider is driven kinematically by the load, and its
//! force into the body is bounded: a slip's speed is at most
//! (mu_s - mu_k) times the natural frequency, mu_s at most 1.5
//! `STATIC_FRICTION`, so the drive stays under 0.75 `STATIC_FRICTION` and
//! the force under `CREAK_FORCE_N` (the unit test checks the peak). It
//! reacts into the body only (plan 7), never into the strings. The load
//! is taken from the string side, not from the board's motion: the board
//! also carries the creak's own force, and a strain read off the board
//! fed the creak its own ringing back (a loop gain above 1 on a thin top,
//! creaking for good after the notes stopped). The body is one-way (the
//! strings never feel it), so with the strings' force as the input there
//! is no loop at all: once the strings fall quiet the load stops moving,
//! the slider sticks after at most a few slips back, and the joint rings
//! out at Q 4.

use std::f64::consts::PI;

use crate::xorshift::XorShift64Star;

/// The strain follower: two one-pole low-passes at this corner (Hz),
/// inside plan 7's "< 20 Hz". One pole at 20 Hz left the rectified ring's
/// ripple (a 200 Hz mode rectifies to 400 Hz) at ~5 % of the strain,
/// several times the joint's grip, and the joint buzzed at the ripple
/// instead of creaking: 1089 slips in a 2 s swell. Two poles at 10 Hz put
/// a 100 Hz ring's ripple 40 dB down.
const STRAIN_LP_HZ: f64 = 10.0;
/// The static-load blocker's corner (Hz): below the lowest body mode
/// (60 Hz) and the strings, far above a damper bias letting go (1 s).
const STATIC_BLOCK_HZ: f64 = 15.0;
/// The joint's natural frequency on its spring (Hz): a slip lasts half a
/// period, ~1 ms, a dry click.
const SLIP_HZ: f64 = 500.0;
/// Static friction (dimensionless load units): a load rise of 1 (strain
/// at twice the threshold) releases ~1 / (2 x 0.5 x 0.05) = 20 slips.
const STATIC_FRICTION: f64 = 0.05;
/// Kinetic friction as a share of the static.
const KINETIC_SHARE: f64 = 0.5;
/// How much each stick phase's static friction varies (+-).
const FRICTION_SPREAD: f64 = 0.5;
/// The joint resonance's Q: low, a knock rather than a tone.
const CREAK_Q: f64 = 4.0;
/// The creak's force scale (N): a slip of the nominal grip rings the
/// joint to about this. Voicing, set by ear-free measurement: a hammered
/// A2 at v127 with Strain 0.5 creaks about 25 dB under the note's peak
/// (`tests/rattle.rs`; at 0.025 N per unit of the raw resonance it sat
/// 64 dB under, inaudible). The bridge force of that note peaks at 2-4 N.
pub const CREAK_FORCE_N: f64 = 2.2;
/// The Strain knob's thresholds (m of low-passed static bend at the
/// bridge): knob 1 creaks from 0.3 um, knob 0.5 from 3 um; knob 0 is off.
/// Scaled to what the strings' force bends (`tests/rattle.rs`'s
/// `strain_survey`, hammered A1-A4 at defaults): Rounded 3.2-5.6 um at
/// v127 and 0.2-0.4 um at v30, Violin 0.9-1.5 um at v127, Upright (the
/// largest, softest board) 27-45 um at v127 and 2-3 um at v30.
const THRESHOLD_AT_ONE_M: f64 = 0.3e-6;
const THRESHOLD_DECADES: f64 = 2.0;
/// The joint's resonance at the default Size (Hz), moving with
/// 1 / sqrt(Size) inside plan 7's 150-400 Hz.
const CREAK_HZ_AT_1M: f64 = 275.0;
/// The instance RNG's seed (a transport start reseeds it).
const SEED: u64 = 0x6372_6561_6b21;

/// The Strain knob (0..1) and Age (0..1) as a threshold (m), `None` off.
pub fn threshold(knob: f64, age: f64) -> Option<f64> {
    (knob > 0.0).then(|| {
        THRESHOLD_AT_ONE_M
            * 10f64.powf(THRESHOLD_DECADES * (1.0 - knob.min(1.0)))
            * (1.0 - 0.5 * age.clamp(0.0, 1.0))
    })
}

/// The joint's resonance for a body of `size_m` (Hz).
pub fn creak_hz(size_m: f64) -> f64 {
    (CREAK_HZ_AT_1M / size_m.max(0.1).sqrt()).clamp(150.0, 400.0)
}

pub struct Creak {
    k: f64,
    threshold: Option<f64>,
    strain: [f64; 2],
    strain_a: f64,
    /// The input's static part (m) and its follower's coefficient.
    static_bend: f64,
    static_a: f64,
    /// Slider position and velocity (load units, per second).
    x: f64,
    v: f64,
    stuck: bool,
    mu_s: f64,
    rng: XorShift64Star,
    res: (f64, f64),
    rot: (f64, f64),
    radius: f64,
    slips: u32,
}

impl Creak {
    pub fn new(sample_rate: f64) -> Self {
        let mut c = Self {
            k: 1.0 / sample_rate,
            threshold: None,
            strain: [0.0; 2],
            strain_a: (-2.0 * PI * STRAIN_LP_HZ / sample_rate).exp(),
            static_bend: 0.0,
            static_a: (-2.0 * PI * STATIC_BLOCK_HZ / sample_rate).exp(),
            x: 0.0,
            v: 0.0,
            stuck: true,
            mu_s: STATIC_FRICTION,
            rng: XorShift64Star::new(SEED),
            res: (0.0, 0.0),
            rot: (1.0, 0.0),
            radius: 0.0,
            slips: 0,
        };
        c.set(None, CREAK_HZ_AT_1M);
        c
    }

    /// The threshold (`None`: off) and the joint's resonance (Hz).
    pub fn set(&mut self, threshold: Option<f64>, hz: f64) {
        self.threshold = threshold;
        let fs = 1.0 / self.k;
        let w = 2.0 * PI * hz / fs;
        self.rot = (w.cos(), w.sin());
        self.radius = (-PI * hz / CREAK_Q / fs).exp();
    }

    pub fn is_on(&self) -> bool {
        self.threshold.is_some()
    }

    /// Nothing moving and nothing ringing.
    pub fn is_quiet(&self) -> bool {
        self.stuck && self.res.0.abs() + self.res.1.abs() < 1e-12
    }

    /// The low-passed strain (m) the joint feels now.
    pub fn strain(&self) -> f64 {
        self.strain[1]
    }

    /// Slips so far.
    pub fn slips(&self) -> u32 {
        self.slips
    }

    /// Back to rest, the RNG restarted (a reset or a transport start).
    pub fn reset(&mut self) {
        self.strain = [0.0; 2];
        self.static_bend = 0.0;
        self.x = 0.0;
        self.v = 0.0;
        self.stuck = true;
        self.rng = XorShift64Star::new(SEED);
        self.mu_s = STATIC_FRICTION;
        self.res = (0.0, 0.0);
    }

    /// Back to rest without touching the RNG (the instance going to
    /// sleep: nothing sounds, and the next slips continue the sequence a
    /// transport start began).
    pub fn rest(&mut self) {
        self.strain = [0.0; 2];
        self.static_bend = 0.0;
        self.x = 0.0;
        self.v = 0.0;
        self.stuck = true;
        self.res = (0.0, 0.0);
    }

    /// Restarts the RNG only (a transport start: the sound goes on).
    pub fn reseed(&mut self) {
        self.rng = XorShift64Star::new(SEED);
    }

    /// One sample: the strings' static bend at the bridge (m) in, the
    /// creak's force on the body there (N) out.
    #[inline]
    pub fn tick(&mut self, bend: f64) -> f64 {
        let Some(threshold) = self.threshold else {
            return 0.0;
        };
        self.static_bend = self.static_a * self.static_bend + (1.0 - self.static_a) * bend;
        let swing = bend - self.static_bend;
        let a = self.strain_a;
        self.strain[0] = a * self.strain[0] + (1.0 - a) * swing.abs();
        self.strain[1] = a * self.strain[1] + (1.0 - a) * self.strain[0];
        let load = (self.strain[1] / threshold - 1.0).max(0.0);
        let w2 = (2.0 * PI * SLIP_HZ).powi(2);
        let spring = w2 * (load - self.x);
        if self.stuck && spring.abs() > w2 * self.mu_s {
            self.stuck = false;
            self.slips += 1;
        }
        if !self.stuck {
            // Semi-implicit Euler: kinetic friction opposes the motion
            // (or, at the instant of breaking free, the spring).
            let dir = if self.v != 0.0 {
                self.v.signum()
            } else {
                spring.signum()
            };
            let friction = w2 * KINETIC_SHARE * self.mu_s * dir;
            let v_next = self.v + self.k * (spring - friction);
            if v_next * dir <= 0.0 {
                // Friction stopped it: stick again, with a fresh grip.
                self.v = 0.0;
                self.stuck = true;
                self.mu_s = STATIC_FRICTION * (1.0 + FRICTION_SPREAD * self.rng.next_bipolar());
            } else {
                self.v = v_next;
                self.x += self.k * self.v;
            }
        }
        // The joint resonance, driven by the slip velocity (load units
        // per second, scaled to the slider's natural speed).
        let drive = self.v / (2.0 * PI * SLIP_HZ);
        let (re, im) = (self.res.0 + drive * (1.0 - self.radius), self.res.1);
        let (c, s) = self.rot;
        self.res = (
            self.radius * (c * re - s * im),
            self.radius * (s * re + c * im),
        );
        if self.res.0.abs() + self.res.1.abs() < 1e-30 {
            self.res = (0.0, 0.0);
        }
        CREAK_FORCE_N * re / STATIC_FRICTION
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FS: f64 = 48_000.0;

    /// A strain swelling from 0 to `peak` over 50 ms, held, then decaying
    /// over 1 s: the slips and the peak force.
    fn swell(peak: f64, knob: f64) -> (u32, f64) {
        let mut c = Creak::new(FS);
        c.set(threshold(knob, 0.0), 275.0);
        let mut worst = 0.0f64;
        for n in 0..(2.0 * FS) as usize {
            let t = n as f64 / FS;
            let env = if t < 0.05 {
                t / 0.05
            } else {
                (-(t - 0.05)).exp()
            };
            // The body rings at 200 Hz inside that envelope.
            let w = peak * env * (2.0 * PI * 200.0 * t).sin();
            worst = worst.max(c.tick(w).abs());
        }
        (c.slips(), worst)
    }

    #[test]
    fn silent_below_the_threshold_and_creaks_above() {
        let theta = threshold(0.5, 0.0).unwrap();
        assert!((theta - 3e-6).abs() < 1e-15);
        let (quiet, f) = swell(0.5 * theta, 0.5);
        assert_eq!((quiet, f), (0, 0.0));
        let (loud, f) = swell(6.0 * theta, 0.5);
        println!("strain 6x the threshold: {loud} slips, peak force {f:.3} N");
        assert!(loud >= 10, "{loud}");
        assert!(f > 0.0 && f < CREAK_FORCE_N);
        assert_eq!(threshold(0.0, 1.0), None);
        let aged = threshold(0.5, 1.0).unwrap();
        assert!((aged / theta - 0.5).abs() < 1e-12);
    }

    #[test]
    fn slips_are_irregular_but_reproducible() {
        let run = || {
            let mut c = Creak::new(FS);
            c.set(threshold(1.0, 0.0), 275.0);
            let mut times = Vec::new();
            let mut last = 0;
            for n in 0..(2.0 * FS) as usize {
                let t = n as f64 / FS;
                c.tick(3e-5 * (1.0 - t / 2.0) * (2.0 * PI * 200.0 * t).sin());
                if c.slips() != last {
                    last = c.slips();
                    times.push(n);
                }
            }
            times
        };
        let (a, b) = (run(), run());
        assert_eq!(a, b);
        let gaps: Vec<usize> = a.windows(2).map(|w| w[1] - w[0]).collect();
        let (lo, hi) = (gaps.iter().min().unwrap(), gaps.iter().max().unwrap());
        println!("{} slips, gaps {lo}..{hi} samples", a.len());
        assert!(a.len() > 5 && hi > &(2 * lo), "{gaps:?}");
    }
}
