//! The damper object (plan 17B): a felt pad of mass m on a holding spring
//! above the string. Pressed, the key lowers the spring's anchor at the
//! press speed, so the pad lands at that speed and then rests just into
//! the string; until then it hangs a few millimetres clear. Its contact is
//! the hammer's one-sided power law with Hunt-Crossley loss (`Collision`),
//! so the damping, the release thump and the key-off noise all come from
//! the same physics as a strike. It starts each note lifted and is
//! pressed on note-off.

use super::{Collision, ContactPort};

/// Damper knobs in physical units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DamperParams {
    /// The pad's mass (kg), 2..10 g.
    pub mass: f64,
    /// The lever's speed as the pad touches down (m/s); before that
    /// the gap is crossed faster (`APPROACH_CRUISE`).
    pub speed: f64,
    /// Felt stiffness: the contact's force per metre of compression at
    /// 1 mm (N/m), felt 1e3 .. metal 1e5.
    pub stiffness: f64,
    /// Hunt-Crossley loss of the contact (s/m): how much of the string's
    /// motion the felt soaks up.
    pub damping: f64,
    /// The holding spring's strength, 1 = 0.4 N of press at rest: how
    /// firmly the pad stays on the string, so how fast the note stops.
    pub hold: f64,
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

/// The lever crosses the clear gap fast (the string may swing a few mm
/// under the lifted pad, so the gap stays), then slows to the landing
/// speed by a raised cosine over the last `APPROACH_SPAN` before the pad
/// touches: the bite is soon, the touch soft.
const APPROACH_CRUISE: f64 = 0.3;
const APPROACH_SPAN: f64 = 0.002;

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
    /// The holding spring's angular frequency sqrt(k / m), fixed per note.
    omega: f64,
    hold_stiffness: f64,
}

impl Damper {
    /// A new note's damper, lifted clear of the string.
    pub fn new(p: &DamperParams) -> Self {
        let mut contact = Collision::new(p.contact_stiffness(), FELT_ALPHA, p.damping);
        contact.start(-LIFT_GAP, -LIFT_GAP);
        Self {
            p: *p,
            y: LIFT_GAP,
            y_prev: LIFT_GAP,
            anchor: LIFT_GAP,
            goal: LIFT_GAP,
            contact,
            pressed: false,
            omega: (HOLD_STIFFNESS * p.hold / p.mass).sqrt(),
            hold_stiffness: HOLD_STIFFNESS * p.hold,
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
        let left = self.goal - self.anchor;
        let t = ((left.abs() - PRESS_DEPTH) / APPROACH_SPAN).clamp(0.0, 1.0);
        let blend = 0.5 * (1.0 - (std::f64::consts::PI * t).cos());
        let speed = self.p.speed + (APPROACH_CRUISE - self.p.speed) * blend;
        let step = left.clamp(-speed * k, speed * k);
        self.anchor += step;
        let anchor_velocity = step / k;
        let m = self.p.mass;
        let omega = self.omega;
        let v = (self.y - self.y_prev) / k;
        // The pad follows the anchor through a critically damped spring.
        let spring =
            -self.hold_stiffness * (self.y - self.anchor) - 2.0 * m * omega * (v - anchor_velocity);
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
