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
}

/// Mass of the flexing part of the pick (kg).
const TIP_MASS: f64 = 5e-4;
/// Rounded tip edge the string slides over while slipping off (m).
const TIP_RADIUS: f64 = 5e-4;
/// Pick-on-string contact: 20 N at 0.1 mm, exponent 1.5 (hard plastic
/// on a round string).
const CONTACT_ALPHA: f64 = 1.5;
const CONTACT_STIFFNESS: f64 = 20.0 / 1e-6; // 20 N / (0.1 mm)^1.5
/// Where the hand starts, below the string (m).
const START_GAP: f64 = 5e-4;

impl PlectrumParams {
    /// Force at which the pick slips off: its flex spring at full
    /// protrusion.
    pub fn release_force(&self) -> f64 {
        self.stiffness * self.protrusion
    }

    /// How long the tip takes to slide over its own rounded edge once the
    /// flex force launches it sideways: s = a t^2 / 2 over TIP_RADIUS
    /// with a = release force / tip mass. Stiffer pick -> shorter.
    pub fn release_time(&self) -> f64 {
        (2.0 * TIP_RADIUS * TIP_MASS / self.release_force().max(1e-9)).sqrt()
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
        let mut contact = Collision::new(CONTACT_STIFFNESS, CONTACT_ALPHA, 0.0);
        contact.start(y, y_prev);
        Self {
            p: *p,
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

    /// One sample; returns the force on the string (N, upward).
    pub fn step(&mut self, port: &ContactPort, k: f64) -> f64 {
        if !self.active {
            return 0.0;
        }
        let engagement = match self.slide_time {
            None => 1.0,
            Some(t) => {
                let accel = self.p.release_force() / TIP_MASS;
                let slide = 0.5 * accel * t * t;
                (1.0 - slide / TIP_RADIUS).max(0.0).powi(2)
            }
        };
        // Tip: flex spring to the hand plus critical-ish damping, so the
        // tip doesn't ring at its own resonance while pushing.
        let omega = (self.p.stiffness / TIP_MASS).sqrt();
        let damping = 0.5 * 2.0 * TIP_MASS * omega;
        let v_tip = (self.y - self.y_prev) / k;
        let spring =
            self.p.stiffness * (self.hand - self.y) + damping * (self.p.hand_velocity - v_tip);
        let y_free = 2.0 * self.y - self.y_prev + k * k * spring / TIP_MASS;
        let compliance = k * k / TIP_MASS;
        let f = self.contact.step(
            y_free - port.u_free,
            compliance + port.zeta_u,
            engagement,
            k,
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
