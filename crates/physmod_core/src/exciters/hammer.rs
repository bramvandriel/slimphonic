//! Hammers: the physical lumped-mass hammer with a felt contact (FDTD
//! and waveguide junctions alike), and the Eco engine's commuted pulse.

use super::{Collision, ContactPort};

/// Hammer knobs in physical units (plan 4.3).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HammerParams {
    /// kg; the voicing law m_h(f0) is applied by the caller.
    pub mass: f64,
    /// Strike velocity, m/s (0.2..6 from Strength).
    pub velocity: f64,
    /// *Hardness*: contact force at 1 mm compression, N (20..400).
    pub force_at_1mm: f64,
    /// *Felt* 0 (hard) .. 1 (soft): alpha 2..3.5 and the Hunt-Crossley
    /// damping 0.05..0.5 s/m (plan 19.10).
    pub felt: f64,
}

impl HammerParams {
    pub fn alpha(&self) -> f64 {
        2.0 + 1.5 * self.felt.clamp(0.0, 1.0)
    }

    /// K = F_1mm / (1 mm)^alpha, well defined for every alpha.
    pub fn stiffness(&self) -> f64 {
        self.force_at_1mm / 1e-3f64.powf(self.alpha())
    }

    pub fn hunt_crossley(&self) -> f64 {
        0.05 + 0.45 * self.felt.clamp(0.0, 1.0)
    }

    /// Hertz-style peak compression and contact time for an impact on a
    /// rigid target, used to shape the Eco engine's commuted pulse so
    /// that the same knobs mean the same thing there.
    pub fn rigid_contact_time(&self) -> f64 {
        let a = self.alpha();
        let eta_max = ((a + 1.0) * self.mass * self.velocity.powi(2) / (2.0 * self.stiffness()))
            .powf(1.0 / (a + 1.0));
        2.94 * eta_max / self.velocity.max(1e-6)
    }
}

/// A free mass thrown at the string from below, one-sided contact. After
/// the strike it flies back and never returns (the piano's "below" mode;
/// the dulcimer's handle spring is phase 2).
#[derive(Clone, Copy, Debug)]
pub struct Hammer {
    mass: f64,
    y: f64,
    y_prev: f64,
    contact: Collision,
    struck: bool,
    active: bool,
}

/// How far below the string a hammer starts (m).
const START_GAP: f64 = 2e-4;
/// A hammer this far below the string after its strike is gone.
const RETIRE_GAP: f64 = 5e-3;

impl Hammer {
    pub fn new(p: &HammerParams, k: f64) -> Self {
        let y = -START_GAP;
        let mut contact = Collision::new(p.stiffness(), p.alpha(), p.hunt_crossley());
        contact.start(y, y - p.velocity * k);
        Self {
            mass: p.mass,
            y,
            y_prev: y - p.velocity * k,
            contact,
            struck: false,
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
        let y_free = 2.0 * self.y - self.y_prev;
        let hammer_compliance = k * k / self.mass;
        let f = self.contact.step(
            y_free - port.u_free,
            hammer_compliance + port.zeta_u,
            1.0,
            k,
        );
        let y_next = y_free - hammer_compliance * f;
        self.y_prev = self.y;
        self.y = y_next;
        if f > 0.0 {
            self.struck = true;
        }
        if self.struck && self.y < port.u_now - RETIRE_GAP && self.y < self.y_prev {
            self.active = false;
        }
        f
    }

    /// Kinetic plus contact energy (J).
    pub fn energy(&self, k: f64) -> f64 {
        let v = (self.y - self.y_prev) / k;
        0.5 * self.mass * v * v + self.contact.energy()
    }
}

/// The Eco hammer: a half-sine force pulse whose length and impulse
/// follow the same mass/velocity/hardness knobs through Hertz's
/// rigid-target contact law — a velocity-filtered impulse, since a
/// faster strike shortens the pulse (brighter) as well as scaling it.
#[derive(Clone, Copy, Debug)]
pub struct CommutedHammer {
    duration: f64,
    peak: f64,
    t: f64,
}

/// Fraction of the incoming momentum a felt hammer bounces back with.
const RESTITUTION: f64 = 0.5;

impl CommutedHammer {
    pub fn new(p: &HammerParams) -> Self {
        let duration = p.rigid_contact_time().clamp(2e-4, 8e-3);
        let impulse = p.mass * p.velocity * (1.0 + RESTITUTION);
        Self {
            duration,
            peak: impulse * std::f64::consts::PI / (2.0 * duration),
            t: 0.0,
        }
    }

    pub fn is_active(&self) -> bool {
        self.t < self.duration
    }

    pub fn step(&mut self, k: f64) -> f64 {
        let f = if self.t < self.duration {
            self.peak * (std::f64::consts::PI * self.t / self.duration).sin()
        } else {
            0.0
        };
        self.t += k;
        f
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A hammer hitting a fixed spring-mass "string" conserves energy
    /// without felt damping and loses some with it.
    #[test]
    fn collision_is_energy_consistent_on_a_rigid_mass_spring_target() {
        let k = 1.0 / 48_000.0;
        for felt_damping in [0.0, 0.3] {
            let p = HammerParams {
                mass: 0.008,
                velocity: 2.0,
                force_at_1mm: 60.0,
                felt: 0.5,
            };
            let mut h = Hammer::new(&p, k);
            h.contact.hunt_crossley = felt_damping;
            // Target: 20 g on a 4000 N/m spring (centred-difference).
            let (m, ks) = (0.02, 4000.0);
            let (mut u, mut u_prev) = (0.0f64, 0.0f64);
            let target_energy =
                |u: f64, up: f64| 0.5 * m * ((u - up) / k).powi(2) + 0.5 * ks * u * up;
            let e0 = h.energy(k) + target_energy(u, u_prev);
            for _ in 0..4800 {
                let u_free = 2.0 * u - u_prev - k * k * ks / m * u;
                let port = ContactPort {
                    u_free,
                    u_now: u,
                    u_prev,
                    zeta_u: k * k / m,
                    v_free: 0.0,
                    zeta_v: 0.0,
                };
                let f = h.step(&port, k);
                let u_next = u_free + k * k / m * f;
                u_prev = u;
                u = u_next;
            }
            let e1 = h.energy(k) + target_energy(u, u_prev);
            if felt_damping == 0.0 {
                assert!((e1 - e0).abs() < 1e-6 * e0, "lossless: {e0} -> {e1}");
            } else {
                assert!(e1 < e0 * 0.999, "felt should dissipate: {e0} -> {e1}");
            }
        }
    }
}
