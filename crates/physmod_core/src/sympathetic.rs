//! Placed sympathetic strings' tuning (plan 6.1): the 12-tone just table
//! with an octave or a typed `p/q`, *Follow* (Root, or the lowest held
//! note after a 10 ms settle), the *Tempered <-> Just* blend and the 30 ms
//! glide every retune takes. Pure arithmetic plus the per-slot glide
//! state; the instrument drives the engine with it.

use crate::params;
use crate::units;

/// A retune (Follow, Root, the blend, a ratio) glides over this long.
pub const GLIDE_S: f64 = 0.03;
/// *Follow = Lowest* waits this long after the last note-on or -off, so a
/// chord's staggered note-ons make one glide, not several chirps.
pub const FOLLOW_SETTLE_S: f64 = 0.01;

/// The ratio a slot's pills (or its typed `p/q`, when p >= 1) choose.
pub fn ratio(pill: usize, octave: usize, p: f64, q: f64) -> f64 {
    let (p, q) = (p.round(), q.round().max(1.0));
    if p >= 1.0 {
        return p / q;
    }
    let (n, d) = params::JUST_RATIOS[pill.min(params::JUST_RATIOS.len() - 1)];
    let octave = [0.5, 1.0, 2.0, 4.0][octave.min(3)];
    n as f64 / d as f64 * octave
}

/// The pitch (Hz) a string at `ratio` above `base` (Hz) plays at blend
/// `blend`: the log-frequency interpolation between the nearest tempered
/// pitch (0) and the exact ratio (1). The tempered grid is the keyboard's,
/// A4 = 440 Hz moved by the instrument's Tuning (`tuning`, semitones).
pub fn blended(base: f64, ratio: f64, blend: f64, tuning: f64) -> f64 {
    let just = base * ratio;
    let semis = 12.0 * (just / 440.0).log2() - tuning;
    let tempered = units::midi_to_hz(69.0 + semis.round() + tuning);
    let blend = blend.clamp(0.0, 1.0);
    tempered * (just / tempered).powf(blend)
}

/// One slot's pitch state: where it plays (log Hz), where it is gliding
/// to, and the pitch the engine placed it at.
#[derive(Clone, Copy, Debug, Default)]
pub struct Glide {
    pub active: bool,
    pub log_f: f64,
    pub target: f64,
    step: f64,
    steps_left: u32,
    pub base_f0: f64,
}

impl Glide {
    /// A newly placed string, already at `f0`.
    pub fn start(f0: f64) -> Self {
        Self {
            active: true,
            log_f: f0.ln(),
            target: f0.ln(),
            step: 0.0,
            steps_left: 0,
            base_f0: f0,
        }
    }

    /// Still on its way to its target.
    pub fn is_gliding(&self) -> bool {
        self.steps_left > 0
    }

    /// Aims at `f` (Hz) over `steps` calls of [`Glide::advance`]; `true` if
    /// that is a new target.
    pub fn aim(&mut self, f: f64, steps: u32) -> bool {
        let target = f.ln();
        if (target - self.target).abs() < 1e-12 {
            return false;
        }
        self.target = target;
        self.steps_left = steps.max(1);
        self.step = (target - self.log_f) / self.steps_left as f64;
        true
    }

    /// One step of the glide; `Some(ratio to the placed pitch)` if the
    /// pitch moved.
    pub fn advance(&mut self) -> Option<f64> {
        if self.steps_left == 0 {
            return None;
        }
        self.steps_left -= 1;
        self.log_f = if self.steps_left == 0 {
            self.target
        } else {
            self.log_f + self.step
        };
        Some(self.log_f.exp() / self.base_f0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cents(a: f64, b: f64) -> f64 {
        1200.0 * (a / b).log2()
    }

    #[test]
    fn the_just_table_and_typed_ratios() {
        assert_eq!(ratio(7, 1, 0.0, 1.0), 1.5);
        assert_eq!(ratio(7, 2, 0.0, 1.0), 3.0);
        assert_eq!(ratio(0, 0, 0.0, 1.0), 0.5);
        assert_eq!(ratio(7, 1, 7.0, 4.0), 1.75);
    }

    /// Test 16's blend endpoints: blend 0 lands on the tempered pitch,
    /// blend 1 on the ratio, each within 0.5 cents; a 3/2 above C3 at
    /// blend 1 is ~2 cents sharp of the keyboard's G3 (plan 6.1).
    #[test]
    fn blend_endpoints() {
        let c3 = units::midi_to_hz(48.0);
        let g3 = units::midi_to_hz(55.0);
        assert!(cents(blended(c3, 1.5, 0.0, 0.0), g3).abs() < 0.5);
        let just = blended(c3, 1.5, 1.0, 0.0);
        assert!(cents(just, c3 * 1.5).abs() < 0.5);
        let sharp = cents(just, g3);
        assert!((1.5..2.5).contains(&sharp), "{sharp}");
        // A Tuning offset moves both grids together.
        let t = blended(units::midi_to_hz(48.3), 1.5, 0.0, 0.3);
        assert!(cents(t, units::midi_to_hz(55.3)).abs() < 0.5);
    }

    #[test]
    fn a_glide_reaches_its_target_in_the_given_steps() {
        let mut g = Glide::start(200.0);
        assert!(g.aim(400.0, 4));
        assert!(!g.aim(400.0, 4));
        let mut last = 1.0;
        for _ in 0..4 {
            last = g.advance().unwrap();
        }
        assert!((last - 2.0).abs() < 1e-12);
        assert_eq!(g.advance(), None);
    }
}
