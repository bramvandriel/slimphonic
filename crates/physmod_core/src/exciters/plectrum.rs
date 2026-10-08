//! Plucking: the physical plectrum of plan 17A (FDTD and waveguide
//! junctions alike) and the Eco engine's raised-cosine pluck.

use super::{Collision, ContactPort};

/// Pick knobs in physical units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlectrumParams {
    /// *Protrusion*, m (0.5..6 mm): how far the pick reaches past the
    /// string, i.e. how much it must flex before it slips off.
    pub protrusion: f64,
    /// *Pick stiffness*, N/m (200..5000): the pick's flex spring.
    pub stiffness: f64,
    /// Hand speed across the string, m/s (from Strength).
    pub hand_velocity: f64,
    /// A fingertip instead of a pick (plan 17A's *Finger*): a heavier,
    /// soft flesh pad about 4 mm wide.
    pub finger: bool,
    /// The longest the release may take (s): a harpist's fingertip leaves
    /// a short treble string within a fraction of its period, where the
    /// pad's own roll-off (`release_time`'s law) would outlast it and take
    /// every partial over ~1 kHz. Infinite: the law alone.
    pub release_cap: f64,
}

/// What touches the string: the flexing part's mass (kg), the rounded
/// edge the string slides over while slipping off (m), and the contact's
/// power law (stiffness, exponent).
#[derive(Clone, Copy, Debug)]
struct Tip {
    mass: f64,
    radius: f64,
    contact_stiffness: f64,
    contact_alpha: f64,
}

/// A plastic pick's edge: 2 N at 0.1 mm, exponent 1.5, a 0.5 mm radius.
/// Softer than the plastic's bulk (a thin, rounded edge flexes locally);
/// the phase-0 value, ten times stiffer, made the Init pluck 28 %
/// brighter than the Eco pluck on the bridge pickup, heard as "steel
/// strings" in the blind A/B (plan 23.1).
const PICK_TIP: Tip = Tip {
    mass: 5e-4,
    radius: 5e-4,
    contact_stiffness: 2.0 / 1e-6, // 2 N / (0.1 mm)^1.5
    contact_alpha: 1.5,
};
/// A fingertip: the string rolls off a pad about 2 mm wide (a 1 mm
/// radius; 2 mm left the High tier's fourth partial 23 dB under the
/// fundamental at A3, now 12), flesh is ten times softer than a pick's edge and stiffens
/// faster as it compresses (exponent 2), and more of the finger moves.
/// The wide, soft release is what takes the top off the spectrum.
const FINGER_TIP: Tip = Tip {
    mass: 2e-3,
    radius: 1e-3,
    contact_stiffness: 0.2 / 1e-8, // 0.2 N at 0.1 mm
    contact_alpha: 2.0,
};
/// Where the hand starts, below the string (m).
const START_GAP: f64 = 5e-4;

impl PlectrumParams {
    fn tip(&self) -> Tip {
        if self.finger {
            FINGER_TIP
        } else {
            PICK_TIP
        }
    }

    /// Force at which the pick slips off: its flex spring at full
    /// protrusion.
    pub fn release_force(&self) -> f64 {
        self.stiffness * self.protrusion
    }

    /// How long the tip takes to slide over its own rounded edge once the
    /// flex force launches it sideways: s = a t^2 / 2 over the edge's
    /// radius with a = release force / tip mass. Stiffer pick -> shorter.
    pub fn release_time(&self) -> f64 {
        self.free_release_time().min(self.release_cap)
    }

    fn free_release_time(&self) -> f64 {
        let tip = self.tip();
        (2.0 * tip.radius * tip.mass / self.release_force().max(1e-9)).sqrt()
    }

    /// The edge the tip slides off over (m): the tip's radius, shrunk so
    /// the slide lasts `release_time` when the cap holds it short.
    fn edge_radius(&self) -> f64 {
        let free = self.free_release_time();
        let r = self.tip().radius;
        if free > 0.0 && self.release_cap < free {
            r * (self.release_cap / free).powi(2)
        } else {
            r
        }
    }
}

/// A pick tip (mass on the flex spring, driven by the hand) pushed
/// against the string through a one-sided contact. When the flex reaches
/// the protrusion the tip starts sliding off: the contact stiffness fades
/// with the sideways slide over the tip radius, so the release's
/// sharpness follows pick stiffness and protrusion instead of being a
/// step.
#[derive(Clone, Copy, Debug)]
pub struct Plectrum {
    p: PlectrumParams,
    tip: Tip,
    hand: f64,
    y: f64,
    y_prev: f64,
    contact: Collision,
    slide_time: Option<f64>,
    active: bool,
}

impl Plectrum {
    pub fn new(p: &PlectrumParams, k: f64) -> Self {
        let y = -START_GAP;
        let y_prev = y - p.hand_velocity * k;
        let tip = Tip {
            radius: p.edge_radius(),
            ..p.tip()
        };
        let mut contact = Collision::new(tip.contact_stiffness, tip.contact_alpha, 0.0);
        contact.start(y, y_prev);
        Self {
            p: *p,
            tip,
            hand: y,
            y,
            y_prev,
            contact,
            slide_time: None,
            active: true,
        }
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    /// The pick has flexed as far as it protrudes and is sliding off.
    pub fn is_sliding(&self) -> bool {
        self.slide_time.is_some()
    }

    /// One sample; returns the force on the string (N, upward).
    pub fn step(&mut self, port: &ContactPort, k: f64) -> f64 {
        if !self.active {
            return 0.0;
        }
        let engagement = match self.slide_time {
            None => 1.0,
            Some(t) => {
                let accel = self.p.release_force() / self.tip.mass;
                let slide = 0.5 * accel * t * t;
                // The contact carries a force ~ sqrt(stiffness): a cube
                // fades it as (1 - s)^1.5, ending with zero slope as the
                // edge rolls off the string, not with a corner (the square
                // phase 1 had made the Init pluck 5 % brighter again).
                (1.0 - slide / self.tip.radius).max(0.0).powi(3)
            }
        };
        // Tip: flex spring to the hand plus critical-ish damping, so the
        // tip doesn't ring at its own resonance while pushing.
        let mass = self.tip.mass;
        let omega = (self.p.stiffness / mass).sqrt();
        let damping = 0.5 * 2.0 * mass * omega;
        let v_tip = (self.y - self.y_prev) / k;
        let spring =
            self.p.stiffness * (self.hand - self.y) + damping * (self.p.hand_velocity - v_tip);
        let y_free = 2.0 * self.y - self.y_prev + k * k * spring / mass;
        let compliance = k * k / mass;
        let f = self.contact.step(
            y_free - port.u_free,
            compliance + port.zeta_u,
            engagement,
            k,
            port.centred,
        );
        self.y_prev = self.y;
        self.y = y_free - compliance * f;
        self.hand += self.p.hand_velocity * k;
        match self.slide_time {
            None if self.hand - self.y >= self.p.protrusion => self.slide_time = Some(0.0),
            Some(_) if engagement == 0.0 => self.active = false,
            Some(t) => self.slide_time = Some(t + k),
            None => {}
        }
        f
    }
}

/// The Eco pluck (plan 4.4): the same push-and-release, as a force
/// shape instead of a contact — a raised-cosine rise to the pick's
/// release force over the push, then a raised-cosine fall over the
/// release time. Same knobs, same release force as [`Plectrum`], so the
/// two engines' plucks agree in level.
#[derive(Clone, Copy, Debug)]
pub struct RaisedCosinePluck {
    force: f64,
    push: f64,
    release: f64,
    t: f64,
}

impl RaisedCosinePluck {
    /// `string_point_stiffness` is T / (L x (1 - x)), the string's static
    /// stiffness at the pluck point; it sets how far the hand travels
    /// (and so how long the push lasts) before the release force builds.
    pub fn new(p: &PlectrumParams, string_point_stiffness: f64) -> Self {
        let force = p.release_force();
        let travel = force / string_point_stiffness + p.protrusion + START_GAP;
        Self {
            force,
            push: (travel / p.hand_velocity.max(1e-3)).clamp(5e-4, 2e-2),
            release: p.release_time().max(2e-5),
            t: 0.0,
        }
    }

    pub fn is_active(&self) -> bool {
        self.t < self.push + self.release
    }

    pub fn step(&mut self, k: f64) -> f64 {
        use std::f64::consts::PI;
        let t = self.t;
        self.t += k;
        if t < self.push {
            self.force * 0.5 * (1.0 - (PI * t / self.push).cos())
        } else if t < self.push + self.release {
            self.force * 0.5 * (1.0 + (PI * (t - self.push) / self.release).cos())
        } else {
            0.0
        }
    }
}
