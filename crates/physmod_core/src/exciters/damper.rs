//! The damper object (plan 17B): a felt pad of mass m on a holding spring
//! above the string. Pressed, the key lowers the spring's anchor at the
//! press speed, so the pad lands at that speed and then rests just into
//! the string; until then it hangs a few millimetres clear. Its contact is
//! the hammer's one-sided power law with Hunt-Crossley loss (`Collision`),
//! so the damping, the release thump and the key-off noise all come from
//! the same physics as a strike. A Gated damper starts each note lifted and
//! is pressed on note-off; a Mute one rests on the string all along (palm
//! mute, sordino).

use super::{Collision, ContactPort};

/// Damper knobs in physical units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DamperParams {
    /// The pad's mass (kg), 2..40 g.
    pub mass: f64,
    /// How fast it lands on the string when pressed (m/s), 0.05..1.
    pub speed: f64,
    /// Felt stiffness: the contact's force per metre of compression at
    /// 1 mm (N/m), felt 1e3 .. metal 1e5.
    pub stiffness: f64,
    /// Hunt-Crossley loss of the contact (s/m): how much of the string's
    /// motion the felt soaks up.
    pub damping: f64,
    /// Mute: rests on the string from note-on; Gated: only after note-off.
    pub resting: bool,
}

/// Lifted, the pad hangs this far above the string (m).
const LIFT_GAP: f64 = 0.004;
/// Pressed, the holding spring aims this far into the string (m): with
/// `HOLD_STIFFNESS` that is the pad's resting force on the string.
const PRESS_DEPTH: f64 = 0.001;
/// The holding spring (N/m): 0.4 N of press at rest.
const HOLD_STIFFNESS: f64 = 400.0;
/// The felt's power law (compressed felt stiffens roughly quadratically).
const FELT_ALPHA: f64 = 2.0;

impl DamperParams {
    fn contact_stiffness(&self) -> f64 {
        self.stiffness * 1e-3 / 1e-3f64.powf(FELT_ALPHA)
    }
}

/// A damper pad: a mass on the holding spring (critically damped, so it
/// settles instead of bouncing), touching the string through the felt.
#[derive(Clone, Copy, Debug)]
pub struct Damper {
    p: DamperParams,
    /// Height of the pad's underside above the string's rest (m).
    y: f64,
    y_prev: f64,
    /// Where the lever holds the spring's other end, and where it is
    /// heading: the key moves it at the press speed.
    anchor: f64,
    goal: f64,
    contact: Collision,
    pressed: bool,
}

impl Damper {
    /// A new note's damper: resting on the string (Mute) or lifted.
    pub fn new(p: &DamperParams) -> Self {
        let (y, anchor) = if p.resting {
            (0.0, -PRESS_DEPTH)
        } else {
            (LIFT_GAP, LIFT_GAP)
        };
        let mut contact = Collision::new(p.contact_stiffness(), FELT_ALPHA, p.damping);
        contact.start(-y, -y);
        Self {
            p: *p,
            y,
            y_prev: y,
            anchor,
            goal: anchor,
            contact,
            pressed: p.resting,
        }
    }

    /// Note-off: the lever lowers the pad onto the string at the press
    /// speed, so it lands at about that speed (the release transient
    /// follows it) and then rests on the string with the holding force.
    pub fn press(&mut self) {
        self.pressed = true;
        self.goal = -PRESS_DEPTH;
    }

    pub fn is_pressed(&self) -> bool {
        self.pressed
    }

    /// One sample against the string's point at the pad; returns the
    /// contact force pushing the two apart (N): the string feels it
    /// downward.
    pub fn step(&mut self, port: &ContactPort, k: f64) -> f64 {
        let step = (self.goal - self.anchor).clamp(-self.p.speed * k, self.p.speed * k);
        self.anchor += step;
        let anchor_velocity = step / k;
        let m = self.p.mass;
        let omega = (HOLD_STIFFNESS / m).sqrt();
        let v = (self.y - self.y_prev) / k;
        // The pad follows the anchor through a critically damped spring.
        let spring =
            -HOLD_STIFFNESS * (self.y - self.anchor) - 2.0 * m * omega * (v - anchor_velocity);
        let y_free = 2.0 * self.y - self.y_prev + k * k * spring / m;
        let pad_compliance = k * k / m;
        // Compression: the string rising into the pad. The string moves by
        // -zeta_u f under the pad's push, the pad by +pad_compliance f.
        let f = self.contact.step(
            port.u_free - y_free,
            port.zeta_u + pad_compliance,
            1.0,
            k,
            port.centred,
        );
        self.y_prev = self.y;
        self.y = y_free + pad_compliance * f;
        f
    }
}
