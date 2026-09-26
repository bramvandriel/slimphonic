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
    /// Where the head goes after the strike (plan 17G, the *Rest* pill).
    pub rest: HammerRest,
}

/// *Rest* (plan 17G): what holds the hammer head after it strikes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HammerRest {
    /// A piano action: the head flies free and falls away, one strike.
    Piano,
    /// A dulcimer hammer: the head hangs on the handle's spring, resting
    /// [`DULCIMER_REST_GAP`] below the string, so a strike rebounds and
    /// swings back — bounces that die away.
    /// `period` is the spring's period (s), the *Bounce rate*.
    Dulcimer { period: f64 },
}

/// Where a dulcimer head hangs, this far below the string (plan 17G),
/// its sag under gravity included: close, as a player's loose wrist holds
/// it, so an ordinary strike (0.35 m/s at v100) swings back to the string.
/// At the old 10 mm (less the sag) only a 3 m/s strike ever returned, and
/// at instrument speeds the Rest pill did nothing.
pub const DULCIMER_REST_GAP: f64 = 0.0015;
/// The handle spring's damping ratio: a few bounces, not a buzz.
const HANDLE_DAMPING_RATIO: f64 = 0.04;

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

    /// The Eco pulse's length (s), clamped to what a sampled half-sine
    /// can show.
    fn pulse_duration(&self) -> f64 {
        self.rigid_contact_time().clamp(2e-4, 8e-3)
    }

    /// Peak force of that half-sine pulse (N): the strike's momentum
    /// change over its contact time. A size for things that follow the
    /// strike (the Mechanics knock), not the physical hammer's force.
    pub fn peak_force(&self) -> f64 {
        let impulse = self.mass * self.velocity * (1.0 + RESTITUTION);
        impulse * std::f64::consts::PI / (2.0 * self.pulse_duration())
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
    /// Dulcimer handle spring: angular frequency (0 = a piano's free
    /// head) and the head's equilibrium (its rest, sag included).
    omega: f64,
    equilibrium: f64,
    struck: bool,
    impacts: u32,
    was_touching: bool,
    age: f64,
    active: bool,
}

/// How far below the string a hammer starts (m).
const START_GAP: f64 = 2e-4;
/// A piano hammer this far below the string after its strike is gone.
const RETIRE_GAP: f64 = 5e-3;
/// A dulcimer head whose swing falls this far short of the string is
/// done bouncing (m).
const BOUNCE_MARGIN: f64 = 2e-4;
/// A bouncing head is retired after this long whatever it does (s).
const MAX_BOUNCE_S: f64 = 3.0;

impl Hammer {
    pub fn new(p: &HammerParams, k: f64) -> Self {
        let y = -START_GAP;
        let mut contact = Collision::new(p.stiffness(), p.alpha(), p.hunt_crossley());
        contact.start(y, y - p.velocity * k);
        let omega = match p.rest {
            HammerRest::Piano => 0.0,
            HammerRest::Dulcimer { period } => 2.0 * std::f64::consts::PI / period.max(0.01),
        };
        let equilibrium = if omega > 0.0 { -DULCIMER_REST_GAP } else { 0.0 };
        Self {
            mass: p.mass,
            y,
            y_prev: y - p.velocity * k,
            contact,
            omega,
            equilibrium,
            struck: false,
            impacts: 0,
            was_touching: false,
            age: 0.0,
            active: true,
        }
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    /// Separate contacts so far (one for a piano hammer; a dulcimer
    /// head's bounces each count).
    pub fn impacts(&self) -> u32 {
        self.impacts
    }

    /// One sample; returns the force on the string (N, upward).
    pub fn step(&mut self, port: &ContactPort, k: f64) -> f64 {
        if !self.active {
            return 0.0;
        }
        // The handle spring, its damping and gravity act on the head
        // explicitly (omega k << 1): an external force, so the contact
        // solve's energy balance with the string is untouched.
        let v = (self.y - self.y_prev) / k;
        let handle = if self.omega > 0.0 {
            let w = self.omega;
            -w * w * (self.y - self.equilibrium) - 2.0 * HANDLE_DAMPING_RATIO * w * v
        } else {
            0.0
        };
        let y_free = 2.0 * self.y - self.y_prev + k * k * handle;
        let hammer_compliance = k * k / self.mass;
        let f = self.contact.step(
            y_free - port.u_free,
            hammer_compliance + port.zeta_u,
            1.0,
            k,
            port.centred,
        );
        let y_next = y_free - hammer_compliance * f;
        self.y_prev = self.y;
        self.y = y_next;
        self.age += k;
        let touching = f > 0.0;
        if touching && !self.was_touching {
            self.impacts += 1;
        }
        self.was_touching = touching;
        self.struck |= touching;
        if !self.struck || touching {
            return f;
        }
        if self.omega == 0.0 {
            if self.y < port.u_now - RETIRE_GAP && self.y < self.y_prev {
                self.active = false;
            }
        } else {
            // The swing about equilibrium no longer reaches the string.
            let v = (self.y - self.y_prev) / k;
            let swing = ((self.y - self.equilibrium).powi(2) + (v / self.omega).powi(2)).sqrt();
            if self.equilibrium + swing < port.u_now - BOUNCE_MARGIN || self.age > MAX_BOUNCE_S {
                self.active = false;
            }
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
        Self {
            duration: p.pulse_duration(),
            peak: p.peak_force(),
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
                rest: HammerRest::Piano,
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
                    centred: true,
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
