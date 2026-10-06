//! Rattles (plan 7, decided 7a): loose parts of the cabinet — a loose
//! brace end, a screw head, a trim strip — each a 1-DOF mass resting on
//! a felt-lined support of its own a small *Gap* above the soundboard at
//! (x, y). A soft note leaves it alone; once the board's upward swing at
//! that point exceeds the gap, the board strikes it, it flies under
//! gravity, lands back on its rest (or is struck again), and each strike
//! rings its *Tone* (a clink) into the mics.
//!
//! Units: the part's height z (m, up positive) is measured from the
//! board's rest plane, so it rests at z = gap; the board's displacement w
//! at (x, y) comes from the body bank in metres (`ModalBank::
//! displacement`). Compression against the board is w - z; against the
//! rest, gap - z. Both contacts are the hammer's power law, F = K
//! [eta]_+^alpha (1 + lambda eta_dot), with K from *Stiffness* (the force
//! at 0.1 mm compression) and alpha = *Edginess*, solved by the same
//! linearly-implicit collision (`exciters::Collision`): one division per
//! sample, no iteration.
//!
//! Coupling and energy. The board contact acts on both bodies: +F on the
//! part, -F on the board at (x, y), which enters mode i as a velocity
//! impulse -F k phi_i(x, y) / m_i ([`RattleCoupling`]). The part is a
//! centred-difference mass (discrete kinetic energy exact), the contact's
//! potential is carried exactly by the collision scheme (F times the
//! compression change is the change in psi^2 / 2), and Hunt-Crossley
//! only removes energy. The body bank is an exact rotation per mode, not
//! Bilbao's energy form, so the exchange with it is consistent to first
//! order in omega k; `tests/rattle.rs` checks an undriven body + rattle
//! never gains energy. Gravity is the one external force (it only ever
//! brings the part back to rest). The rest is part of the frame: its
//! reaction goes nowhere (the frame does not move), and landing on its
//! felt is quiet — only board strikes clink.
//!
//! The clink is the part's own ringing: a lightly damped resonator at
//! *Tone*, driven by the board contact's impulse per unit of the part's
//! mass (a velocity, m/s), heard with a fixed radiation weight.

use std::f64::consts::PI;

use crate::exciters::Collision;
use crate::modal_bank::MAX_MODES;

/// Standard gravity (m/s^2).
pub const GRAVITY: f64 = 9.81;
/// Most rattles (plan 7's 8, down to 4 since Bram's play test #10).
pub const MAX_RATTLES: usize = 4;
/// *Stiffness* is the contact force at this compression (m).
const STIFFNESS_REFERENCE_M: f64 = 1e-4;
/// Hunt-Crossley damping (s/m) of the board contact — wood on wood, a
/// strike at 0.1 m/s loses a few percent — and of the felt-lined rest,
/// which swallows a landing (at 0.1 m/s the dashpot term is half the
/// elastic force), so the part settles instead of bouncing on its rest.
const BOARD_HUNT_CROSSLEY: f64 = 0.5;
const REST_HUNT_CROSSLEY: f64 = 5.0;
/// The clink's Q: a part's own ring of ~40 ms at 2 kHz (T60 = 6.9 Q /
/// (2 pi f) ... Q 40 -> 44 ms at 2 kHz).
const CLINK_Q: f64 = 40.0;
/// The clink's radiation weight, re the body's modal velocities (whose
/// weights are 1 / (p q) for the breathing modes). Voicing: at 0.1 (a
/// mid-order non-breathing mode's weight) the default rattle under a
/// hammered A2 at v127 (1.2 kHz Tone) added a peak 42 dB under the
/// note's; 0.5 lifts it to 37 dB under (`tests/rattle.rs`). At a 4 kHz
/// Tone it stays 43 dB under: the default contact (10 N at 0.1 mm) is a
/// soft, ~1 ms pulse with little energy up there — Stiffness and
/// Edginess are what make a rattle bright. Voiced, not derived.
pub const CLINK_LISTEN: f64 = 0.5;
/// The felt holds a part that has come to rest on it: once it creeps
/// slower than `HOLD_SPEED` (m/s) within `HOLD_DISTANCE` (m) of its
/// resting height, with the board apart and its clink rung out (1e-12
/// m/s), it is set down in its equilibrium (`settle`'s state), which
/// the scheme keeps bit for bit from the second step on, so `step` can
/// skip it (`parked`). Without the hold, a landed part's last
/// nanometre of rocking (Hunt-Crossley damps it ~60 dB per 0.3 s, down
/// to rounding) kept it computing for seconds. The distance keeps a
/// part at the top of a flight (momentarily still) in the air; only
/// taken when it lowers the part's energy, so the hold is passive.
const HOLD_SPEED: f64 = 1e-6;
const HOLD_DISTANCE: f64 = 1e-8;

/// One rattle's knobs, in SI units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RattleParams {
    /// Mass (kg): *Weight* 1-50 g.
    pub mass_kg: f64,
    /// Clearance above the board at rest (m): *Gap* 0-0.2 mm.
    pub gap_m: f64,
    /// Contact force at 0.1 mm compression (N): *Stiffness* 1-100 N.
    pub force_at_01mm: f64,
    /// Power-law exponent: *Edginess* 1.5-3.
    pub alpha: f64,
    /// The clink's frequency (Hz): *Tone* 800 Hz-6 kHz.
    pub tone_hz: f64,
    /// Where it sits on the unit plate.
    pub x: f64,
    pub y: f64,
}

impl RattleParams {
    fn stiffness(&self) -> f64 {
        self.force_at_01mm / STIFFNESS_REFERENCE_M.powf(self.alpha)
    }

    /// How far the part sinks into its rest under its own weight (m):
    /// K sag^alpha = m g.
    fn sag(&self) -> f64 {
        (self.mass_kg * GRAVITY / self.stiffness()).powf(1.0 / self.alpha)
    }
}

/// How a rattle at (x, y) meets the body's modes (recomputed whenever the
/// body retunes or the rattle moves): its mode-shape values (for the
/// displacement readout), the velocity impulse per newton of downward
/// force on the board (`k phi_i g_i / m_i`, g_i the clamp's mute gain),
/// and the board's compliance there (m of next-sample displacement per N).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RattleCoupling {
    pub shape: [f32; MAX_MODES],
    pub impulse_per_newton: [f32; MAX_MODES],
    pub compliance: f64,
}

impl Default for RattleCoupling {
    fn default() -> Self {
        Self {
            shape: [0.0; MAX_MODES],
            impulse_per_newton: [0.0; MAX_MODES],
            compliance: 0.0,
        }
    }
}

/// One loose part.
#[derive(Clone, Copy, Debug)]
pub struct Rattle {
    params: RattleParams,
    pub coupling: RattleCoupling,
    k: f64,
    z: f64,
    z_prev: f64,
    board: Collision,
    rest: Collision,
    /// The clink's phasor (velocity, m/s), its rotation and decay.
    clink: (f64, f64),
    clink_rot: (f64, f64),
    clink_radius: f64,
    touching: bool,
    /// The largest board displacement it has seen at its point (m).
    board_peak: f64,
    /// Height of the rest's surface (m): the gap plus the part's own sag
    /// into its felt, so a resting part's underside sits exactly *Gap*
    /// over the board.
    rest_top: f64,
    impacts: u32,
    /// The last full step left the part, its rest contact and its clink
    /// exactly (bit for bit) where they were, with no board force: the
    /// part sits at the scheme's own fixed point on its rest, so while
    /// the board stays apart the rest's solve would only reproduce it
    /// (`step` skips it then).
    parked: bool,
    /// Set down by the felt's hold since its last strike (it then runs
    /// two more full steps to the fixed point; holding it again each of
    /// them would restart that).
    held: bool,
}

impl Rattle {
    /// A part at rest on its support.
    pub fn new(params: RattleParams, sample_rate: f64) -> Self {
        let mut r = Self {
            params,
            coupling: RattleCoupling::default(),
            k: 1.0 / sample_rate,
            z: 0.0,
            z_prev: 0.0,
            board: Collision::default(),
            rest: Collision::default(),
            clink: (0.0, 0.0),
            clink_rot: (1.0, 0.0),
            clink_radius: 0.0,
            touching: false,
            board_peak: 0.0,
            rest_top: 0.0,
            impacts: 0,
            parked: false,
            held: false,
        };
        r.set_params(params);
        r.settle();
        r
    }

    /// New knobs, keeping the part's motion (a knob move under a ringing
    /// body is a changed contact, not a restart).
    pub fn set_params(&mut self, params: RattleParams) {
        let stiffness = params.stiffness();
        self.board.stiffness = stiffness;
        self.board.alpha = params.alpha;
        self.board.hunt_crossley = BOARD_HUNT_CROSSLEY;
        self.rest.stiffness = stiffness;
        self.rest.alpha = params.alpha;
        self.rest.hunt_crossley = REST_HUNT_CROSSLEY;
        let fs = 1.0 / self.k;
        let f = params.tone_hz.clamp(20.0, 0.45 * fs);
        let w = 2.0 * PI * f / fs;
        self.clink_rot = (w.cos(), w.sin());
        self.clink_radius = (-PI * f / CLINK_Q / fs).exp();
        self.params = params;
        self.rest_top = params.gap_m + params.sag();
        self.parked = false;
        self.held = false;
    }

    pub fn params(&self) -> &RattleParams {
        &self.params
    }

    /// New knobs from the panel (per sub-block). A change to the contact
    /// (Weight, Gap, Stiffness, Edginess) moves the rest or its spring
    /// under the part: a resting part is set down in its new equilibrium
    /// (silent: it only sounds through the board), a moving one keeps
    /// its motion and both contacts are re-seeded from their present
    /// compressions under the new law (`Collision::reseed`: the knob's
    /// work, one bounded change). Tone and position change nothing
    /// mechanical.
    pub fn retune(&mut self, params: RattleParams) {
        let old = self.params;
        let old_top = self.rest_top;
        let mechanical = old.mass_kg != params.mass_kg
            || old.gap_m != params.gap_m
            || old.force_at_01mm != params.force_at_01mm
            || old.alpha != params.alpha;
        let resting = !self.touching && (self.z - self.z_prev).abs() < 1e-9;
        self.set_params(params);
        if !mechanical {
            return;
        }
        if resting {
            let clink = self.clink;
            self.settle();
            self.clink = clink;
        } else {
            self.board.reseed();
            self.rest.shift(self.rest_top - old_top);
            self.rest.reseed();
        }
    }

    /// Puts a resting part in play over a board already displaced by `w`
    /// (m) at its point (a Rattles count raised under a ringing note):
    /// where the board is above the part's underside, the part is set on
    /// the board instead (touching, not overlapping) and at rest, and both
    /// contacts are seeded from the geometry, so it enters with no energy
    /// the scheme doesn't account for.
    pub fn place_over(&mut self, w: f64) {
        if w <= self.z {
            return;
        }
        self.z = w;
        self.z_prev = w;
        self.parked = false;
        self.board.start(0.0, 0.0);
        self.rest.start_at_rest(self.rest_top - w);
    }

    /// Back to rest on the support, sunk into it by its own weight (so it
    /// starts in equilibrium, with no settling bounce).
    pub fn settle(&mut self) {
        let p = &self.params;
        let sag = p.sag();
        self.z = p.gap_m;
        self.z_prev = self.z;
        self.board.start(-p.gap_m, -p.gap_m);
        self.rest.start_at_rest(sag);
        self.clink = (0.0, 0.0);
        self.touching = false;
        self.parked = false;
        self.held = false;
    }

    /// The felt's hold (`HOLD_SPEED`): the part set down in its
    /// equilibrium on the rest, the board's contact history kept, if that
    /// doesn't raise its energy.
    fn hold(&mut self) {
        let (z, z_prev, rest) = (self.z, self.z_prev, self.rest);
        let before = self.energy();
        self.z = self.params.gap_m;
        self.z_prev = self.z;
        self.rest.start_at_rest(self.params.sag());
        if self.energy() > before {
            (self.z, self.z_prev, self.rest) = (z, z_prev, rest);
        } else {
            self.clink = (0.0, 0.0);
            self.held = true;
        }
    }

    /// Board strikes so far.
    pub fn impacts(&self) -> u32 {
        self.impacts
    }

    /// Height above the board's rest plane (m).
    pub fn height(&self) -> f64 {
        self.z
    }

    /// The largest board displacement seen at its point (m, tests).
    pub fn board_peak(&self) -> f64 {
        self.board_peak
    }

    /// At its fixed point on the rest (see the field): `step` skips the
    /// rest's solve while the board stays apart.
    pub fn is_parked(&self) -> bool {
        self.parked
    }

    /// Forgets the fixed point, so the next step runs in full (tests: the
    /// skip must change nothing).
    #[doc(hidden)]
    pub fn unpark(&mut self) {
        self.parked = false;
    }

    /// Sitting on its rest and the clink rung out: nothing to compute
    /// unless the board comes within reach.
    pub fn is_resting(&self) -> bool {
        let still = (self.z - self.z_prev).abs() < 1e-12;
        still && !self.touching && self.clink.0.abs() + self.clink.1.abs() < 1e-9
    }

    /// One sample against the board, whose next displacement at (x, y)
    /// without this rattle's force is `w_free` (m). Returns the contact
    /// force (N, pushing the part up and the board down) and the clink's
    /// velocity (m/s) this sample.
    #[inline]
    pub fn step(&mut self, w_free: f64) -> (f64, f64) {
        let k = self.k;
        let m = self.params.mass_kg;
        let own = k * k / m;
        self.board_peak = self.board_peak.max(w_free.abs());
        let z_free = 2.0 * self.z - self.z_prev - GRAVITY * k * k;
        // The board: compression w - z, both bodies yield.
        let f = self.board.step(
            w_free - z_free,
            self.coupling.compliance + own,
            1.0,
            k,
            true,
        );
        if self.parked && f == 0.0 {
            // Exact: with no board force the rest's solve starts from the
            // same state as last sample and so lands where it did, the
            // part stays put and the clink stays silent. The board's own
            // contact history above is kept, so a strike that comes
            // later is solved exactly as without the skip.
            return (0.0, 0.0);
        }
        let z_mid = z_free + own * f;
        // The rest (rigid, part of the frame): compression gap - z.
        let before = (self.z, self.z_prev, self.rest);
        let fr = self.rest.step(self.rest_top - z_mid, own, 1.0, k, true);
        let z_next = z_mid + own * fr;
        self.z_prev = self.z;
        self.z = z_next;
        let touching = f > 0.0;
        if touching && !self.touching {
            self.impacts += 1;
        }
        self.touching = touching;
        // The clink: the strike's impulse per unit mass into the part's
        // own mode, then one rotation.
        let (re, im) = (self.clink.0 + f * k / m, self.clink.1);
        let (c, s) = self.clink_rot;
        let out = re;
        self.clink = (
            self.clink_radius * (c * re - s * im),
            self.clink_radius * (s * re + c * im),
        );
        if self.clink.0.abs() + self.clink.1.abs() < 1e-30 {
            self.clink = (0.0, 0.0);
        }
        self.parked = f == 0.0
            && self.clink == (0.0, 0.0)
            && out == 0.0
            && self.z.to_bits() == before.0.to_bits()
            && self.z_prev.to_bits() == before.1.to_bits()
            && self.rest.same_state(&before.2);
        if f != 0.0 {
            self.held = false;
        } else if !self.parked
            && !self.held
            && (self.z - self.z_prev).abs() < HOLD_SPEED * k
            && (self.z - self.params.gap_m).abs() < HOLD_DISTANCE
            && self.clink.0.abs() + self.clink.1.abs() < 1e-12
        {
            self.hold();
        }
        (f, out)
    }

    /// Kinetic, potential (gravity, above the rest plane z = 0) and both
    /// contacts' stored energy (J).
    pub fn energy(&self) -> f64 {
        let v = (self.z - self.z_prev) / self.k;
        let m = self.params.mass_kg;
        0.5 * m * v * v
            + m * GRAVITY * 0.5 * (self.z + self.z_prev)
            + self.board.energy()
            + self.rest.energy()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params() -> RattleParams {
        RattleParams {
            mass_kg: 0.01,
            gap_m: 0.5e-3,
            force_at_01mm: 10.0,
            alpha: 2.0,
            tone_hz: 2_500.0,
            x: 0.5,
            y: 0.5,
        }
    }

    /// At rest it stays at rest: equilibrium on its support, no bounce, no
    /// clink, with a board that never reaches it.
    #[test]
    fn a_resting_rattle_stays_put() {
        let mut r = Rattle::new(params(), 48_000.0);
        let z0 = r.height();
        for _ in 0..48_000 {
            let (f, clink) = r.step(0.0);
            assert_eq!(f, 0.0);
            assert_eq!(clink, 0.0);
        }
        assert!((r.height() - z0).abs() < 1e-9, "{} -> {}", z0, r.height());
        assert_eq!(r.impacts(), 0);
    }

    /// A board swinging past the gap strikes it; below the gap, never.
    #[test]
    fn the_gap_decides() {
        for (amplitude, struck) in [(0.3e-3, false), (1.0e-3, true)] {
            let mut r = Rattle::new(params(), 48_000.0);
            r.coupling.compliance = 1e-9;
            let w = 2.0 * PI * 200.0 / 48_000.0;
            for n in 0..9_600 {
                r.step(amplitude * (w * n as f64).sin());
            }
            assert_eq!(r.impacts() > 0, struck, "{amplitude}: {}", r.impacts());
        }
    }

    /// Dropped from above its rest onto it, it never holds more energy
    /// than it was dropped with (free flight conserves the Verlet energy
    /// exactly; the contacts only store or dissipate), and it comes to
    /// rest.
    #[test]
    fn landing_on_the_rest_is_dissipative() {
        let mut r = Rattle::new(params(), 48_000.0);
        r.z += 2e-3;
        r.z_prev = r.z;
        let eta = r.rest_top - r.z;
        r.rest.start(eta, eta);
        let e0 = r.energy();
        let mut worst = e0;
        for _ in 0..96_000 {
            r.step(-1.0);
            worst = worst.max(r.energy());
        }
        let rest = Rattle::new(params(), 48_000.0).energy();
        println!(
            "dropped 2 mm: {e0:.3e} J -> {:.3e} J (rest {rest:.3e})",
            r.energy()
        );
        assert!(worst <= e0 * (1.0 + 1e-9), "{e0} -> max {worst}");
        assert!((r.energy() - rest).abs() < 0.01 * (e0 - rest));
    }
}
