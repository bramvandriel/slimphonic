//! Exciters (plan 4.3 / 17A). The physical ones — [`hammer::Hammer`],
//! [`plectrum::Plectrum`], [`bow::ElastoPlasticBow`] — solve against a
//! [`ContactPort`], the linear relation any string (FDTD or waveguide)
//! offers at its excitation point, so the same exciter code drives both
//! engines. The Eco ones ([`hammer::CommutedHammer`],
//! [`plectrum::RaisedCosinePluck`], [`bow::TableBow`]) are the plan's
//! cheap waveguide exciters.

pub mod bow;
pub mod hammer;
pub mod plectrum;

/// What a string looks like from one point, for one sample: its next
/// displacement and velocity *without* the exciter's force, and how much
/// a force F (N, upward positive) changes them:
/// `u_next = u_free + zeta_u F`, `v = v_free + zeta_v F`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ContactPort {
    pub u_free: f64,
    pub u_now: f64,
    pub u_prev: f64,
    pub zeta_u: f64,
    /// Velocity at the point, centred in time for FDTD, the junction
    /// velocity for a waveguide.
    pub v_free: f64,
    pub zeta_v: f64,
}

/// One-sided power-law contact `F = K [eta]_+^alpha (1 + lambda eta_dot)`
/// solved with the linearly-implicit energy-quadratised scheme
/// (Ducceschi & Bilbao's non-iterative collision): the potential
/// `phi = K eta^(alpha+1) / (alpha+1)` is written as `psi^2 / 2`, `psi`
/// advanced alongside the state, which makes the force linear in the
/// unknown compression — one scalar division per sample, no Newton loop.
/// The Hunt-Crossley term is a dissipative dashpot scaled by the elastic
/// force, so it only ever removes energy.
#[derive(Clone, Copy, Debug, Default)]
pub struct Collision {
    pub stiffness: f64,
    pub alpha: f64,
    pub hunt_crossley: f64,
    psi: f64,
    eta_now: f64,
    eta_prev: f64,
}

impl Collision {
    pub fn new(stiffness: f64, alpha: f64, hunt_crossley: f64) -> Self {
        Self {
            stiffness,
            alpha,
            hunt_crossley,
            ..Default::default()
        }
    }

    /// Seeds the compression history (both time levels) before the first
    /// step.
    pub fn start(&mut self, eta_now: f64, eta_prev: f64) {
        self.eta_now = eta_now;
        self.eta_prev = eta_prev;
        self.psi = 0.0;
    }

    /// Solves one sample. `eta_free` is the next compression with no
    /// contact force; `compliance` is how much a unit force reduces it
    /// (both bodies' responses summed). `scale` in [0, 1] fades the
    /// contact stiffness (a pick sliding off). Returns the force pushing
    /// the bodies apart (N).
    pub fn step(&mut self, eta_free: f64, compliance: f64, scale: f64, k: f64) -> f64 {
        let eta = self.eta_now;
        let stiffness = self.stiffness * scale;
        let (g, hc) = if eta > 0.0 && stiffness > 0.0 {
            let g =
                (stiffness * (self.alpha + 1.0) / 2.0).sqrt() * eta.powf((self.alpha - 1.0) / 2.0);
            let hc = self.hunt_crossley * stiffness * eta.powf(self.alpha) / (2.0 * k);
            (g, hc)
        } else {
            (0.0, 0.0)
        };
        let solve = |coeff: f64| {
            (g * self.psi + coeff * (eta_free - self.eta_prev)) / (1.0 + coeff * compliance)
        };
        let mut f = solve(g * g / 4.0 + hc);
        if f < 0.0 && hc > 0.0 {
            // Hunt-Crossley would pull the bodies together on separation;
            // dropping the dashpot for this sample only removes damping.
            f = solve(g * g / 4.0);
        }
        let eta_next = eta_free - compliance * f;
        self.psi += g * (eta_next - self.eta_prev) / 2.0;
        if g == 0.0 && eta_next <= 0.0 {
            // Apart: drop any residual psi (only ever lowers the energy).
            self.psi = 0.0;
        }
        self.eta_prev = self.eta_now;
        self.eta_now = eta_next;
        f
    }

    /// Stored contact energy psi^2 / 2 (J).
    pub fn energy(&self) -> f64 {
        0.5 * self.psi * self.psi
    }

    pub fn compression(&self) -> f64 {
        self.eta_now
    }
}
