//! The detector's small pieces, each testable alone.

use crate::{DEADBAND_DB, DETAIL_EPS_DB, FLOOR_DB, HOP, REF_DB};

/// The range of the Transient length (the slow follower's attack time), in ms.
pub const TRANSIENT_MS_RANGE: (f32, f32) = (2.0, 30.0);

/// A transient length forced into its range; NaN counts as 3 ms.
fn sane_transient_ms(ms: f32) -> f32 {
    if ms.is_nan() {
        3.0
    } else {
        ms.clamp(TRANSIENT_MS_RANGE.0, TRANSIENT_MS_RANGE.1)
    }
}

/// A one-pole RMS on the squared signal, read as dB once per `HOP` samples. The hop
/// counter lives here, so blocks and segments of any length (even under `HOP`) keep the
/// cadence.
#[derive(Clone, Copy, Debug)]
pub struct LevelHop {
    mean_square: f32,
    k: f32,
    count: usize,
}

impl LevelHop {
    pub fn new(tau_ms: f32, sample_rate: f32) -> Self {
        let mut s = Self {
            mean_square: 0.0,
            k: 0.0,
            count: 0,
        };
        s.set_tau(tau_ms, sample_rate);
        s
    }

    pub fn set_tau(&mut self, tau_ms: f32, sample_rate: f32) {
        self.k = 1.0 - (-1000.0 / (tau_ms * sample_rate)).exp();
    }

    pub fn reset(&mut self) {
        self.mean_square = 0.0;
        self.count = 0;
    }

    /// Returns the level in dB (floor -120) on every `HOP`th sample.
    #[inline]
    pub fn push(&mut self, x: f32) -> Option<f32> {
        self.mean_square += self.k * (x * x - self.mean_square);
        self.count += 1;
        if self.count < HOP {
            return None;
        }
        self.count = 0;
        // Flush before denormals: a silent tail would otherwise decay into them.
        if self.mean_square < 1e-24 {
            self.mean_square = 0.0;
        }
        Some(10.0 * self.mean_square.max(1e-12).log10())
    }
}

/// A one-pole follower with separate rise and fall coefficients, run at hop rate on dB values.
#[derive(Clone, Copy, Debug)]
pub struct AsymOnePole {
    pub state: f32,
    rise: f32,
    fall: f32,
}

fn pole_coeff(ms: f32, hop_rate_hz: f32) -> f32 {
    (-1000.0 / (ms.max(1e-3) * hop_rate_hz)).exp()
}

impl AsymOnePole {
    pub fn new(attack_ms: f32, release_ms: f32, hop_rate_hz: f32) -> Self {
        let mut s = Self {
            state: 0.0,
            rise: 0.0,
            fall: 0.0,
        };
        s.set_times(attack_ms, release_ms, hop_rate_hz);
        s
    }

    pub fn set_times(&mut self, attack_ms: f32, release_ms: f32, hop_rate_hz: f32) {
        self.rise = pole_coeff(attack_ms, hop_rate_hz);
        self.fall = pole_coeff(release_ms, hop_rate_hz);
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let c = if x > self.state { self.rise } else { self.fall };
        self.state = x + c * (self.state - x);
        self.state
    }

    pub fn reset(&mut self) {
        self.state = 0.0;
    }

    /// Jumps to `x`, so the first measurement does not read as a rise from nothing.
    pub fn snap(&mut self, x: f32) {
        self.state = x;
    }
}

/// The most the fast follower may stand above the slow one. After silence the level before a
/// hit is the -120 dB floor, so the first hit's rise would be 39 dB against 18 dB for the
/// hits of a loop and hit the attack cap with distortion; 20 dB leaves every ordinary rise
/// untouched.
const MAX_RISE_DB: f32 = 20.0;

/// What one detector hop reports, both in dB and never negative.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Signals {
    pub attack_db: f32,
    pub sustain_db: f32,
}

/// One band's four followers: fast `f` over slow `s` (the attack), and a holding `h` over a
/// tracking `t` (the sustain).
#[derive(Clone, Copy, Debug)]
pub struct TransientDetector {
    f: AsymOnePole,
    s: AsymOnePole,
    t: AsymOnePole,
    h: AsymOnePole,
    primed: bool,
    /// Whether the attack pair runs; a band that takes its hits from another reads 0.
    attack: bool,
}

impl TransientDetector {
    pub fn new(fast_attack_ms: f32, transient_ms: f32, release_ms: f32, hop_rate_hz: f32) -> Self {
        let mut d = Self {
            f: AsymOnePole::new(1.0, 10.0, hop_rate_hz),
            s: AsymOnePole::new(1.0, 10.0, hop_rate_hz),
            t: AsymOnePole::new(1.0, 50.0, hop_rate_hz),
            h: AsymOnePole::new(1.0, 300.0, hop_rate_hz),
            primed: false,
            attack: true,
        };
        d.set_times(fast_attack_ms, transient_ms, release_ms, hop_rate_hz);
        d
    }

    /// The detector of a band whose hits are read elsewhere: its attack reads 0 and the attack
    /// pair is left idle.
    pub fn without_attack(mut self) -> Self {
        self.attack = false;
        self
    }

    /// `release_ms` is the Release knob: the hold's release; the attack pair fall at a tenth
    /// of it, kept within 10..100 ms.
    pub fn set_times(
        &mut self,
        fast_attack_ms: f32,
        transient_ms: f32,
        release_ms: f32,
        hop_rate_hz: f32,
    ) {
        let fs_release = (release_ms / 10.0).clamp(10.0, 100.0);
        self.f.set_times(fast_attack_ms, fs_release, hop_rate_hz);
        self.s
            .set_times(sane_transient_ms(transient_ms), fs_release, hop_rate_hz);
        self.t.set_times(1.0, 50.0, hop_rate_hz);
        self.h.set_times(1.0, release_ms, hop_rate_hz);
    }

    pub fn reset(&mut self) {
        self.f.reset();
        self.s.reset();
        self.t.reset();
        self.h.reset();
        self.primed = false;
    }

    /// One hop. The first hop after `reset` snaps every follower to the measured level (a
    /// start in silence reads the bound's 20 dB rise at the first hit). Under the floor the
    /// followers hold their values instead of sinking to -120 dB, so a hit after a break of
    /// any length rises from where the last sound left off.
    pub fn process_hop(&mut self, level_db: f32) -> Signals {
        if self.primed && level_db <= FLOOR_DB {
            return Signals::default();
        }
        if !self.primed {
            self.primed = true;
            for p in [&mut self.f, &mut self.s, &mut self.t, &mut self.h] {
                p.snap(level_db);
            }
        }
        let mut attack_db = 0.0;
        if self.attack {
            let f = self.f.process(level_db);
            let mut s = self.s.process(level_db);
            if s < f - MAX_RISE_DB {
                s = f - MAX_RISE_DB;
                self.s.snap(s);
            }
            attack_db = (f - s - DEADBAND_DB).max(0.0);
        }
        let t = self.t.process(level_db);
        let h = self.h.process(level_db);
        // Silence and noise floor are not shaped; the weight is smooth so a level crossing
        // the floor does not click.
        let w = floor_weight(level_db);
        Signals {
            attack_db: w * attack_db,
            sustain_db: w * (h - t - DEADBAND_DB).max(0.0),
        }
    }
}

fn floor_weight(level_db: f32) -> f32 {
    let x = ((level_db - FLOOR_DB) / 15.0).clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// Transpire-style non-linearity on the attack rise: small rises count for more, `REF_DB`
/// is unchanged, and the slope at zero stays bounded. `detail` in 0..1.
pub fn detail_curve(attack_db: f32, detail: f32) -> f32 {
    if detail <= 0.0 || attack_db <= 0.0 {
        return attack_db;
    }
    let ratio = (attack_db + DETAIL_EPS_DB) / (REF_DB + DETAIL_EPS_DB);
    attack_db * ratio.powf(-0.6 * detail)
}

/// Bends a stage gain inside its cap: `curve` in -1..1, 0 is identity, negative is sharper
/// (small gains grow fast, a long low tail), positive softer (a round knee).
pub fn bend(gain_db: f32, cap_db: f32, curve: f32) -> f32 {
    if curve == 0.0 {
        return gain_db;
    }
    bend_with(gain_db, cap_db, bend_exponent(curve))
}

/// The power `bend` raises the normalized gain to, for a nonzero `curve`; a caller that
/// bends every hop computes it once per knob move instead.
pub fn bend_exponent(curve: f32) -> f32 {
    (1.5 * curve).exp2()
}

/// `bend` with its exponent already worked out.
#[inline]
pub fn bend_with(gain_db: f32, cap_db: f32, exponent: f32) -> f32 {
    let x = (gain_db.abs() / cap_db).min(1.0);
    gain_db.signum() * cap_db * x.powf(exponent)
}

/// A band's linear gain: one target per hop, reached by a linear ramp over the next `HOP`
/// samples (the shape of the engine's block gain ramp), so no step reaches the multiply.
#[derive(Clone, Copy, Debug)]
pub struct BandGain {
    current: f32,
    step: f32,
}

impl Default for BandGain {
    fn default() -> Self {
        Self::new()
    }
}

impl BandGain {
    pub fn new() -> Self {
        Self {
            current: 1.0,
            step: 0.0,
        }
    }

    pub fn reset(&mut self) {
        *self = Self::new();
    }

    pub fn set_target(&mut self, target: f32) {
        self.step = (target - self.current) / HOP as f32;
    }

    #[cfg(test)]
    pub(crate) fn value(&self) -> f32 {
        self.current
    }

    #[inline]
    pub fn advance(&mut self) -> f32 {
        self.current += self.step;
        self.current
    }
}

#[cfg(test)]
mod block_tests {
    use super::*;

    const SR: f32 = 48_000.0;

    #[test]
    fn level_hop_reads_a_steady_sine_and_keeps_its_cadence_across_odd_segments() {
        let mut a = LevelHop::new(2.0, SR);
        let mut b = LevelHop::new(2.0, SR);
        let x: Vec<f32> = (0..4800).map(|i| (i as f32 * 0.1).sin()).collect();
        let whole: Vec<f32> = x.iter().filter_map(|&v| a.push(v)).collect();
        // Pushed in segments of 3 (shorter than HOP) the hops come out identical.
        let mut seg = Vec::new();
        for chunk in x.chunks(3) {
            for &v in chunk {
                if let Some(d) = b.push(v) {
                    seg.push(d);
                }
            }
        }
        assert_eq!(whole, seg);
        assert_eq!(whole.len(), 4800 / HOP);
        assert!((whole.last().unwrap() - (-3.01)).abs() < 0.3);
    }

    #[test]
    fn level_hop_floors_silence_at_minus_120() {
        let mut a = LevelHop::new(2.0, SR);
        let d = (0..HOP).filter_map(|_| a.push(0.0)).last().unwrap();
        assert_eq!(d, -120.0);
    }

    #[test]
    fn asym_one_pole_rises_and_falls_at_its_own_rates_and_snaps() {
        let hop_rate = SR / HOP as f32;
        let mut p = AsymOnePole::new(1.0, 100.0, hop_rate);
        p.snap(-20.0);
        assert_eq!(p.state, -20.0);
        let mut up = 0;
        while p.process(0.0) < -20.0 * (1.0 - 0.632) {
            up += 1;
        }
        // 1 ms is 6 hops of 167 us.
        assert!((5..=7).contains(&up), "{up}");
        let mut down = 0;
        let mut q = AsymOnePole::new(1.0, 100.0, hop_rate);
        q.snap(0.0);
        while q.process(-20.0) > -20.0 * 0.632 {
            down += 1;
        }
        assert!((550..=650).contains(&down), "{down}");
    }

    #[test]
    fn detail_curve_table() {
        assert_eq!(detail_curve(5.0, 0.0), 5.0);
        assert_eq!(detail_curve(0.0, 1.0), 0.0);
        assert!((detail_curve(12.0, 1.0) - 12.0).abs() < 1e-4);
        let three = detail_curve(3.0, 1.0);
        assert!((5.0..7.0).contains(&three), "{three}");
        // Bounded slope at zero and monotone.
        let slope = detail_curve(0.01, 1.0) / 0.01;
        assert!(slope < 4.0, "{slope}");
        let mut prev = 0.0;
        for i in 1..400 {
            let v = detail_curve(i as f32 * 0.1, 1.0);
            assert!(v > prev);
            prev = v;
        }
    }

    #[test]
    fn bend_is_identity_at_zero_monotone_and_inside_its_cap() {
        for g in [-24.0f32, -7.0, 0.0, 3.0, 15.0] {
            assert_eq!(bend(g, 24.0, 0.0), g);
        }
        for c in [-1.0f32, -0.5, 0.5, 1.0] {
            let mut prev = -100.0;
            for i in 0..=100 {
                let g = i as f32 * 0.15;
                let b = bend(g, 15.0, c);
                assert!(b >= prev && b <= 15.0 + 1e-4);
                prev = b;
            }
            assert!((bend(15.0, 15.0, c) - 15.0).abs() < 1e-4);
            assert!((bend(-15.0, 15.0, c) + 15.0).abs() < 1e-4);
        }
        // Negative is sharper (bigger) than soft for a mid gain.
        assert!(bend(5.0, 15.0, -1.0) > bend(5.0, 15.0, 1.0));
    }

    #[test]
    fn band_gain_ramps_linearly_and_lands_on_the_target() {
        let mut g = BandGain::new();
        g.set_target(2.0);
        let v: Vec<f32> = (0..HOP).map(|_| g.advance()).collect();
        assert!((v[HOP - 1] - 2.0).abs() < 1e-6);
        assert!(v
            .windows(2)
            .all(|w| (w[1] - w[0] - 1.0 / HOP as f32).abs() < 1e-6));
    }

    #[test]
    fn detector_snaps_on_the_first_hop_and_reports_a_rise() {
        let mut d = TransientDetector::new(1.0, 8.0, 300.0, SR / HOP as f32);
        assert_eq!(d.process_hop(-30.0), Signals::default());
        assert_eq!(d.process_hop(-30.0), Signals::default());
        let mut peak = 0.0f32;
        for _ in 0..30 {
            peak = peak.max(d.process_hop(-10.0).attack_db);
        }
        assert!(peak > 5.0, "{peak}");
        // Below the floor nothing is reported.
        let mut q = TransientDetector::new(1.0, 8.0, 300.0, SR / HOP as f32);
        q.process_hop(-110.0);
        for _ in 0..30 {
            assert_eq!(q.process_hop(-95.0), Signals::default());
        }
    }
}
