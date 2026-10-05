//! Exciters (plan 4.3 / 17A). The physical ones — [`hammer::Hammer`],
//! [`plectrum::Plectrum`], [`bow::ElastoPlasticBow`] — solve against a
//! [`ContactPort`], the linear relation any string (FDTD or waveguide)
//! offers at its excitation point, so the same exciter code drives both
//! engines. The Eco ones ([`hammer::CommutedHammer`],
//! [`plectrum::RaisedCosinePluck`], [`bow::TableBow`]) are the plan's
//! cheap waveguide exciters.

pub mod barrier;
pub mod bow;
pub mod damper;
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
    /// How the point's displacement steps (see [`Collision::step`]):
    /// centred over two samples (`u_free` is u(n+1), `u_prev` u(n-1)) for
    /// an FDTD point, which has mass; one step at half samples (`u_free`
    /// is u(n+1/2), `u_now` u(n-1/2)) for a waveguide junction, which is
    /// massless — a centred integral of a pure dashpot has a growing
    /// computational mode that a stiff contact turns into on/off chatter
    /// every other sample.
    pub centred: bool,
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

    /// Seeds a contact already at rest under a steady compression `eta`:
    /// `psi` holds the potential's square root, sqrt(2 K eta^(alpha+1) /
    /// (alpha+1)), so the first step's force is K eta^alpha exactly (a
    /// part resting on its support starts in equilibrium, no settling
    /// bounce).
    pub fn start_at_rest(&mut self, eta: f64) {
        self.eta_now = eta;
        self.eta_prev = eta;
        self.psi = if eta > 0.0 {
            (2.0 * self.stiffness * eta.powf(self.alpha + 1.0) / (self.alpha + 1.0)).sqrt()
        } else {
            0.0
        };
    }

    /// Re-seeds `psi` from the present compression under the present law
    /// (after a stiffness or exponent change, or a moved surface): psi
    /// must equal sqrt(2 phi(eta)) for the scheme's energy to be the
    /// contact's — left stale (or zeroed) while compressed, decompressing
    /// would drive psi through zero and hand the bodies energy nobody put
    /// in. The re-seed itself is the knob's work: one bounded change.
    pub fn reseed(&mut self) {
        let eta = self.eta_now;
        self.psi = if eta > 0.0 {
            (2.0 * self.stiffness * eta.powf(self.alpha + 1.0) / (self.alpha + 1.0)).sqrt()
        } else {
            0.0
        };
    }

    /// The contact surface moved by `delta` toward the other body: both
    /// stored compressions grow by it (a rattle's rest raised by a Gap
    /// move).
    pub fn shift(&mut self, delta: f64) {
        self.eta_now += delta;
        self.eta_prev += delta;
    }

    /// Solves one sample. `eta_free` is the next compression with no
    /// contact force; `compliance` is how much a unit force reduces it
    /// (both bodies' responses summed). `scale` in [0, 1] fades the
    /// contact stiffness (a pick sliding off). Returns the force pushing
    /// the bodies apart (N).
    ///
    /// `centred` picks the time form, matching the struck point's (see
    /// [`ContactPort::centred`]): centred, `psi` moves by
    /// `g (eta(n+1) - eta(n-1)) / 2` and `F = g psi + g^2/4 (...)`; one
    /// step, `psi` moves by `g (eta_next - eta_now)` and
    /// `F = g (psi_new + psi_old) / 2`. Either way the force times the
    /// compression change is exactly the change in `psi^2 / 2`.
    pub fn step(
        &mut self,
        eta_free: f64,
        compliance: f64,
        scale: f64,
        k: f64,
        centred: bool,
    ) -> f64 {
        let eta = self.eta_now;
        let (reference, weight, span) = if centred {
            (self.eta_prev, 0.25, 2.0 * k)
        } else {
            (self.eta_now, 0.5, k)
        };
        let stiffness = self.stiffness * scale;
        let (g, hc) = if eta > 0.0 && stiffness > 0.0 {
            // One powf (plan 26 item 11): eta^alpha = (eta^((a-1)/2))^2 eta.
            let root = eta.powf((self.alpha - 1.0) / 2.0);
            let g = (stiffness * (self.alpha + 1.0) / 2.0).sqrt() * root;
            let hc = self.hunt_crossley * stiffness * root * root * eta / span;
            (g, hc)
        } else {
            (0.0, 0.0)
        };
        let solve = |coeff: f64| {
            (g * self.psi + coeff * (eta_free - reference)) / (1.0 + coeff * compliance)
        };
        let mut f = solve(weight * g * g + hc);
        if f < 0.0 && hc > 0.0 {
            // Hunt-Crossley would pull the bodies together on separation;
            // dropping the dashpot for this sample only removes damping.
            f = solve(weight * g * g);
        }
        let eta_next = eta_free - compliance * f;
        self.psi += 2.0 * weight * g * (eta_next - reference);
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

    /// Whether `other` holds the same state (psi and both compressions)
    /// bit for bit.
    pub fn same_state(&self, other: &Self) -> bool {
        self.psi.to_bits() == other.psi.to_bits()
            && self.eta_now.to_bits() == other.eta_now.to_bits()
            && self.eta_prev.to_bits() == other.eta_prev.to_bits()
    }
}
