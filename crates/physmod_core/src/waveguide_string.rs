//! The Eco-engine string (plan 4.4): a bidirectional digital waveguide
//! in f32 velocity waves, split at the exciter point, with everything
//! frequency-dependent lumped at the nut — Bank's two-parameter loss
//! filter, a 4-section dispersion allpass chain for stiffness, and a
//! first-order tuning allpass for the fractional loop length.
//!
//! Also the second polarisation and the sympathetic strings (plan 6.1,
//! 19.16), so every filter here is passive and has a storage function:
//! [`WaveguideString::energy`] makes the waveguide part of the network's
//! passivity check.
//!
//! Per sample: [`WaveguideString::begin`], then an exciter reads
//! [`WaveguideString::contact_port`] and calls
//! [`WaveguideString::apply_force`], then the node solve reads
//! [`WaveguideString::bridge_incoming`], then
//! [`WaveguideString::finish`] with the bridge velocity.

use std::f64::consts::PI;

use delay_line::{DelayLine, FirstOrderAllpass};

use crate::bridge::{ModalNode, ScalarPorts};
use crate::exciters::ContactPort;
use crate::fdtd_string::StringParams;
use crate::units::{self, LossRates};

/// Stiffness allpass sections (plan 4.4).
const DISPERSION_SECTIONS: usize = 4;
/// Highest partial the loss and dispersion designs match.
const MATCH_PARTIAL: f64 = 8.0;
/// Most negative loss-filter pole (the darkest loop it can make).
const MIN_LOSS_POLE: f64 = -0.95;
/// A held note's Damping/Brightness may move the loss filter's phase
/// delay at f0 by this much (samples) and still retune exactly: the line
/// lengths leave that room for the lossiest setting the knobs reach
/// (Damping 0.2 s, Brightness 0), capped here because a longer tuning
/// allpass sharpens the upper partials. Beyond it a held note goes
/// sharp by the remainder.
const RETUNE_HEADROOM_SAMPLES: f64 = 4.5;
/// The knobs' lossiest setting (Damping's minimum, s).
const LOSSIEST_T60_S: f64 = 0.2;

/// Phase delay of the whole dispersion chain with coefficient `a`.
fn chain_delay(a: f64, w: f64) -> f64 {
    DISPERSION_SECTIONS as f64 * FirstOrderAllpass::phase_delay(a, w)
}

/// `FirstOrderAllpass::phase_delay` from `w`'s sine and cosine, so the
/// loop's filters share one `sin_cos`.
fn allpass_delay(a: f64, w: f64, (s, c): (f64, f64)) -> f64 {
    -(f64::atan2(-s, a + c) - f64::atan2(-a * s, 1.0 + a * c)) / w
}

/// The dispersion chain's coefficient: its extra delay at `w1` over `wm`
/// is `needed`, and its delay at `w1` stays within `budget`. The delay
/// difference rises monotonically as `a` falls from 0, so a safeguarded
/// secant (Illinois regula falsi) on [-0.95, 0] converges in a few steps
/// instead of a 50-step bisection.
fn dispersion_coefficient(needed: f64, budget: f64, w1: f64, wm: f64) -> f64 {
    let excess = |a: f64| chain_delay(a, w1) - chain_delay(a, wm) - needed;
    let (mut lo, mut hi) = (-0.95f64, 0.0f64);
    let (mut f_lo, mut f_hi) = (excess(lo), excess(hi));
    let mut a = if f_lo <= 0.0 {
        lo // even the strongest chain falls short: use it
    } else {
        let mut a = hi;
        let mut side = 0i8;
        for _ in 0..12 {
            a = (lo * f_hi - hi * f_lo) / (f_hi - f_lo);
            let f = excess(a);
            if f.abs() < 1e-6 {
                break;
            }
            if f > 0.0 {
                lo = a;
                f_lo = f;
                if side == -1 {
                    f_hi *= 0.5;
                }
                side = -1;
            } else {
                hi = a;
                f_hi = f;
                if side == 1 {
                    f_lo *= 0.5;
                }
                side = 1;
            }
        }
        a
    };
    // The budget caps the chain's own delay at w1: Thiran's estimate for
    // the per-section delay, polished by the allpass's own solver.
    if chain_delay(a, w1) > budget {
        let per_section = (budget / DISPERSION_SECTIONS as f64).max(0.05);
        a = a.max(FirstOrderAllpass::coefficient_for_phase_delay(
            per_section,
            w1,
        ));
    }
    a
}

/// Bank's one-pole loss filter `H(z) = b / (1 + a z^-1)`, `b = g (1 + a)`.
#[derive(Clone, Copy, Debug, Default)]
struct LossFilter {
    b: f32,
    a: f32,
    y1: f32,
    /// Storage weight c in V = c y1^2, from the bounded-real condition.
    storage: f64,
}

impl LossFilter {
    /// Matches the loop gains `g1` at `w1` and `gm` at `wm` (rad/sample).
    fn design(g1: f64, w1: f64, gm: f64, wm: f64) -> Self {
        let (c1, cm) = (w1.cos(), wm.cos());
        let (p1, pm) = (g1 * g1, gm * gm);
        let qa = p1 - pm;
        let qb = 2.0 * (p1 * c1 - pm * cm);
        let a = if qa.abs() < 1e-15 {
            0.0
        } else {
            let disc = (qb * qb - 4.0 * qa * qa).max(0.0).sqrt();
            let r1 = (-qb + disc) / (2.0 * qa);
            let r2 = (-qb - disc) / (2.0 * qa);
            // The roots multiply to 1: take the one inside the unit circle.
            // Past the matchable range (a very lossy, very dark loop) it
            // falls below -1; clamping keeps the lowpass instead of
            // dropping it (the first version fell back to a = 0).
            let inside = if r1.abs() <= r2.abs() { r1 } else { r2 };
            inside.clamp(MIN_LOSS_POLE, 0.0)
        };
        let g = (g1 * (1.0 + 2.0 * a * c1 + a * a).sqrt() / (1.0 + a)).min(1.0 - 1e-9);
        let b = g * (1.0 + a);
        // V(y) - V(s) <= x^2 - y^2 with V = c s^2 holds for 1 + c at the
        // vertex of -b^2 p^2 + p (1 + b^2 - a^2) - 1 (valid iff b + |a| <= 1).
        let p = (1.0 + b * b - a * a) / (2.0 * b * b);
        Self {
            b: b as f32,
            a: a as f32,
            y1: 0.0,
            storage: (p - 1.0).max(0.0),
        }
    }

    fn phase_delay(a: f64, w: f64) -> f64 {
        f64::atan2(-a * w.sin(), 1.0 + a * w.cos()) / w
    }

    #[inline]
    fn tick(&mut self, x: f32) -> f32 {
        let y = self.b * x - self.a * self.y1;
        self.y1 = if y.abs() < 1e-15 { 0.0 } else { y };
        y
    }

    fn energy(&self) -> f64 {
        self.storage * (self.y1 as f64).powi(2)
    }
}

/// A point where something touches the string: the waves arriving from
/// either side this sample, the force applied, and its displacement.
#[derive(Clone, Copy, Debug, Default)]
struct Junction {
    /// Arriving from the bridge side (travelling toward the nut).
    from_left: f32,
    /// Arriving from the nut side.
    from_right: f32,
    force: f64,
    u: f64,
    u_prev: f64,
}

impl Junction {
    fn clear(&mut self) {
        *self = Self::default();
    }
}

/// Most contact points on one string: the exciter, the damper and the
/// fret-buzz barrier (plan 17B, 19.13).
pub const MAX_JUNCTIONS: usize = 3;
const SEGMENTS: usize = MAX_JUNCTIONS + 1;

/// Which contact a junction serves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Contact {
    Exciter = 0,
    /// The damper's pad.
    Second = 1,
    /// The fret-buzz barrier near the nut.
    Third = 2,
}

/// The termination node at the nut (plan 17C): a finger or a fret holding
/// the string's end — a mass on a spring with the flesh's loss. Massless
/// (an open string) means a rigid nut and no node at all.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Termination {
    /// kg (> 0).
    pub mass: f64,
    /// N/m: the finger's flesh and, fretted, the fret under it.
    pub stiffness: f64,
    /// kg/s: the flesh's loss.
    pub resistance: f64,
}

pub struct WaveguideString {
    /// Segment i runs from junction i-1 (the bridge for i = 0) to
    /// junction i (the nut for the last one in use): `fwd[i]` carries the
    /// waves toward the nut, `back[i]` toward the bridge, `s[i]` samples.
    fwd: [DelayLine; SEGMENTS],
    back: [DelayLine; SEGMENTS],
    s: [usize; SEGMENTS],
    /// Junctions in use, bridge side first.
    count: usize,
    junctions: [Junction; MAX_JUNCTIONS],
    /// The junction each contact touches, if the string has it.
    roles: [Option<usize>; MAX_JUNCTIONS],
    loss: LossFilter,
    dispersion: [FirstOrderAllpass; DISPERSION_SECTIONS],
    tuning: FirstOrderAllpass,
    /// The nut's node, `None` for a rigid nut.
    termination: Option<ModalNode>,
    /// Its design, for the loop's tuning (`node_delay`).
    term: Option<Termination>,
    impedance: f64,
    /// 1 / (2 R) and 1 / (2 k): the junctions' and the node's divisors,
    /// worked out once per note.
    inv_2r: f64,
    inv_2k: f64,
    k: f64,
    at_bridge: f32,
    nut_out: f32,
    centred_contact: bool,
    tension: f64,
    length: f64,
    /// Each contact's actual scaled position after rounding.
    positions: [f64; MAX_JUNCTIONS],
    /// Loop design kept for runtime retuning (`set_loss`).
    w1: f64,
    wm: f64,
    match_partial: f64,
    a_disp: f64,
    lines: f64,
    /// Cached at design time for the per-sub-block retunes (plan 26
    /// item 7): the dispersion chain's delay and `lines_needed` at w1.
    chain_w1: f64,
    lines_w1: f64,
    /// The termination node's reflection delay at w1 (0 when rigid).
    node_w1: f64,
    /// Gains on the writes into each segment's lines: rho^s for a
    /// per-sample fade factor rho (1 except while fading).
    damping: [f32; SEGMENTS],
    /// Extra delay (samples, either sign) on the nut-side read: the held
    /// note's pitch change (bend, vibrato, Tuning), 0 at note-on.
    nut_delta: f64,
    /// The held pitch change `nut_delta` stands for (1 at note-on).
    pitch_ratio: f64,
    /// Samples of the nut-side line its stored energy counts:
    /// floor(s[last] + nut_delta).
    nut_window: usize,
    /// Work the fractional read did since the last `take_interp_work`.
    interp_work: f64,
}

impl WaveguideString {
    /// Lines long enough for a 20 Hz loop at `f_int`; sized once.
    pub fn new(f_int: f64) -> Self {
        let cap = units::max_string_samples(f_int);
        Self {
            fwd: std::array::from_fn(|_| DelayLine::new(cap)),
            back: std::array::from_fn(|_| DelayLine::new(cap)),
            s: [1, 1, 0, 0],
            count: 1,
            junctions: [Junction::default(); MAX_JUNCTIONS],
            roles: [Some(0), None, None],
            loss: LossFilter::default(),
            dispersion: [FirstOrderAllpass::new(0.0); DISPERSION_SECTIONS],
            tuning: FirstOrderAllpass::new(0.0),
            termination: None,
            term: None,
            impedance: 1.0,
            inv_2r: 0.5,
            inv_2k: 0.5 * f_int,
            k: 1.0 / f_int,
            at_bridge: 0.0,
            nut_out: 0.0,
            centred_contact: false,
            tension: 1.0,
            length: 1.0,
            positions: [0.5; MAX_JUNCTIONS],
            w1: 0.1,
            wm: 0.8,
            match_partial: MATCH_PARTIAL,
            a_disp: 0.0,
            lines: 4.0,
            chain_w1: 0.0,
            lines_w1: 4.0,
            node_w1: 0.0,
            damping: [1.0; SEGMENTS],
            nut_delta: 0.0,
            pitch_ratio: 1.0,
            nut_window: 1,
            interp_work: 0.0,
        }
    }

    /// Note-on: designs the loop for `p` with the exciter's junction at
    /// scaled position `position` (0 = bridge), and clears the state.
    pub fn configure(&mut self, p: &StringParams, position: f64) {
        self.configure_contacts(p, position, None, None, None);
    }

    /// [`WaveguideString::configure`] with a second junction for another
    /// contact (a damper) at scaled position `second`.
    pub fn configure_with_second(&mut self, p: &StringParams, position: f64, second: Option<f64>) {
        self.configure_contacts(p, position, second, None, None);
    }

    /// The full note-on: the exciter at `position`, optional second
    /// (damper) and third (fret-buzz barrier) contacts, and the nut's
    /// termination node (`None`: rigid). No two contacts share a sample: a
    /// contact that would land on another's is moved one sample along, so
    /// each junction's solve stays independent — the waves between two
    /// junctions take at least a sample. A string too short to split (one
    /// of the top notes) drops the contacts that don't fit.
    pub fn configure_contacts(
        &mut self,
        p: &StringParams,
        position: f64,
        second: Option<f64>,
        third: Option<f64>,
        termination: Option<Termination>,
    ) {
        let fs = 1.0 / self.k;
        let f0 = p.f0.max(units::MIN_F0_HZ);
        let b = p.stiffness.max(0.0);
        let partial = |n: f64| n * f0 * (1.0 + b * n * n).sqrt() / (1.0 + b).sqrt();
        // Highest matched partial must sit below 0.45 fs.
        let mut m = MATCH_PARTIAL;
        while m > 2.0 && partial(m) > 0.45 * fs {
            m -= 1.0;
        }
        self.w1 = 2.0 * PI * partial(1.0) / fs;
        self.wm = 2.0 * PI * partial(m) / fs;
        self.match_partial = m;
        // The nut node's reflection delays the loop like a filter does:
        // the lines are tuned around it (review R2).
        self.impedance = p.wave_impedance();
        self.inv_2r = 0.5 / self.impedance;
        self.term = termination.filter(|t| t.mass > 0.0);
        self.node_w1 = self.node_delay(self.w1);
        self.loss = self.loss_design(&p.loss());
        let (w1, wm) = (self.w1, self.wm);
        let a_loss = self.loss.a as f64;
        let loss_delay = |w: f64| LossFilter::phase_delay(a_loss, w);

        // What the lines and nut filters supply at w1, and at partial m.
        let period = 2.0 * PI / w1 - self.node_w1;
        let period_m = 2.0 * PI * m / wm - self.node_delay(wm);
        let dispersion_needed = period - period_m - (loss_delay(w1) - loss_delay(wm));
        // The chain may not eat the loop: keep >= 4 samples of line and
        // the tuning allpass's minimum fraction.
        let budget = period - loss_delay(w1) - 4.6;
        let a_disp = if dispersion_needed > 0.0 {
            dispersion_coefficient(dispersion_needed, budget, w1, wm)
        } else {
            0.0
        };
        self.a_disp = a_disp;
        for ap in &mut self.dispersion {
            *ap = FirstOrderAllpass::new(a_disp as f32);
        }
        let needed = period - chain_delay(a_disp, w1) - loss_delay(w1);
        let lossiest = self.loss_design(&LossRates::from_t60(LOSSIEST_T60_S, 0.0));
        let headroom = (LossFilter::phase_delay(lossiest.a as f64, w1) - loss_delay(w1))
            .clamp(0.0, RETUNE_HEADROOM_SAMPLES);
        let lines = (2.0 * ((needed - headroom - 0.6) / 2.0).floor()).max(4.0);
        self.lines = lines;
        self.tuning = FirstOrderAllpass::new(FirstOrderAllpass::coefficient_for_phase_delay(
            needed - lines,
            w1,
        ) as f32);
        self.chain_w1 = chain_delay(a_disp, w1);
        self.lines_w1 = self.lines_needed(w1);

        // Place the contacts: each on its own sample of the half loop.
        let half = (lines / 2.0) as usize;
        let at = |x: f64| ((x * half as f64).round() as usize).clamp(1, half - 1);
        let mut taken: [Option<usize>; MAX_JUNCTIONS] = [Some(at(position)), None, None];
        for (role, x) in [(1, second), (2, third)] {
            let Some(x) = x else { continue };
            let used = |i: usize, t: &[Option<usize>]| t.contains(&Some(i));
            let mut i = at(x);
            // Nearest free sample, nut side first.
            let mut found = None;
            for d in 0..half {
                for c in [i + d, i.wrapping_sub(d)] {
                    if (1..half).contains(&c) && !used(c, &taken) {
                        found = Some(c);
                        break;
                    }
                }
                if found.is_some() {
                    break;
                }
            }
            if let Some(c) = found {
                i = c;
                taken[role] = Some(i);
            }
        }
        // Junctions in string order, and which contact each one serves.
        let mut order: [(usize, usize); MAX_JUNCTIONS] = [(usize::MAX, 0); MAX_JUNCTIONS];
        let mut count = 0;
        for (role, t) in taken.iter().enumerate() {
            if let Some(i) = *t {
                order[count] = (i, role);
                count += 1;
            }
        }
        order[..count].sort_unstable();
        self.count = count;
        self.roles = [None; MAX_JUNCTIONS];
        self.s = [0; SEGMENTS];
        let mut prev = 0;
        for (j, &(i, role)) in order[..count].iter().enumerate() {
            self.s[j] = i - prev;
            prev = i;
            self.roles[role] = Some(j);
            self.positions[role] = i as f64 / half as f64;
        }
        self.s[count] = half - prev;
        for role in 0..MAX_JUNCTIONS {
            if self.roles[role].is_none() {
                self.positions[role] = self.positions[0];
            }
        }

        self.termination = self
            .term
            .map(|t| ModalNode::lumped(t.mass, t.stiffness.max(0.0), t.resistance.max(0.0), fs));
        self.tension = p.tension;
        self.length = p.length();

        self.damping = [1.0; SEGMENTS];
        self.nut_delta = 0.0;
        self.pitch_ratio = 1.0;
        self.nut_window = self.s[count];
        self.interp_work = 0.0;
        for line in self.fwd.iter_mut().chain(self.back.iter_mut()) {
            line.reset();
        }
        for j in &mut self.junctions {
            j.clear();
        }
        self.at_bridge = 0.0;
        self.nut_out = 0.0;
    }

    /// Bank's loss filter for `loss` at this loop's matched partials.
    fn loss_design(&self, loss: &LossRates) -> LossFilter {
        let (w1, wm, m) = (self.w1, self.wm, self.match_partial);
        let fs = 1.0 / self.k;
        let (f1, fm) = (w1 * fs / (2.0 * PI), wm * fs / (2.0 * PI));
        // Loop gain per round trip (n / f_n seconds) at each partial.
        let g1 = (-loss.rate(1.0) / f1).exp();
        let gm = (-loss.rate(m) * m / fm).exp();
        LossFilter::design(g1, w1, gm, wm)
    }

    /// Runtime loss change on a held note (Damping, Brightness): redesigns
    /// the loss filter and retunes through the tuning allpass, keeping the
    /// lines and every filter's state. If the new loss filter's phase delay
    /// would need more retuning than the allpass can give, the pitch drifts
    /// by the remainder rather than the loop length jumping. The stored
    /// energy's definition changes with the coefficients: the caller
    /// accounts for it.
    pub fn set_loss(&mut self, loss: &LossRates) {
        let new = self.loss_design(loss);
        self.loss.b = new.b;
        self.loss.a = new.a;
        self.loss.storage = new.storage;
        let w1 = self.w1;
        let needed = 2.0 * PI / w1
            - self.node_w1
            - self.chain_w1
            - LossFilter::phase_delay(new.a as f64, w1);
        let fraction = (needed - self.lines).max(0.05);
        self.tuning
            .set_coefficient(FirstOrderAllpass::coefficient_for_phase_delay(fraction, w1) as f32);
        self.lines_w1 = self.lines_needed(w1);
        // The nut-side delay for a held pitch change depends on the
        // filters just redesigned.
        if self.pitch_ratio != 1.0 {
            self.set_pitch_ratio(self.pitch_ratio);
        }
    }

    /// [`WaveguideString::set_loss`], returning the change in stored
    /// energy it implies: only the loss and tuning filters' storage and
    /// the nut-side window move, so this is O(1) plus O(the window's
    /// change), not the O(loop) energy sum twice (plan 26 item 3: +26-87 %
    /// under Damping automation).
    pub fn set_loss_booked(&mut self, loss: &LossRates) -> f64 {
        let filters = |w: &Self| w.loss.energy() + w.tuning.storage();
        let before = filters(self);
        // With the ratio at 1, set_loss leaves the window alone; it is
        // then re-derived here, its move booked.
        let ratio = std::mem::replace(&mut self.pitch_ratio, 1.0);
        self.set_loss(loss);
        let mut work = self.impedance * self.k * (filters(self) - before);
        if ratio != 1.0 {
            work += self.set_pitch_ratio_booked(ratio).1;
        }
        work
    }

    /// The termination node's reflection delay (samples) at `w`, relative
    /// to a rigid nut's inversion: the phase of (D - R V) / (D + R V) for
    /// the node's own discrete scheme (`ModalNode::lumped`: D = m (z - 2 +
    /// 1/z) / k^2 + K (z + 1/z) / 2 + R_d (z - 1/z) / 2k, V = (z - 1/z) /
    /// 2k), R the string's impedance. A spring alone lengthens the loop; a
    /// mass above its resonance shortens it. 0 for a rigid nut.
    fn node_delay(&self, w: f64) -> f64 {
        self.node_delay_sc(w, w.sin_cos())
    }

    fn node_delay_sc(&self, w: f64, (s, c): (f64, f64)) -> f64 {
        let Some(t) = self.term else { return 0.0 };
        let k = self.k;
        let dr = t.mass * (2.0 * c - 2.0) / (k * k) + t.stiffness * c;
        let di = t.resistance * s / k;
        let rv = self.impedance * s / k;
        let (a, b) = (di - rv, di + rv);
        // arg((dr + i a) / (dr + i b)), one atan2 so it never wraps.
        let phase = f64::atan2(dr * (a - b), dr * dr + a * b);
        -phase / w
    }

    /// The loop's delay at `w` (rad/sample) that the lines must supply:
    /// one period minus the nut filters' phase delays there.
    fn lines_needed(&self, w: f64) -> f64 {
        let sc = w.sin_cos();
        let a_loss = self.loss.a as f64;
        2.0 * PI / w
            - self.node_delay_sc(w, sc)
            - DISPERSION_SECTIONS as f64 * allpass_delay(self.a_disp, w, sc)
            - f64::atan2(-a_loss * sc.0, 1.0 + a_loss * sc.1) / w
            - allpass_delay(self.tuning.coefficient() as f64, w, sc)
    }

    /// Retunes a held note to `ratio` times its note-on pitch (a bend,
    /// vibrato, a Tuning move) by lengthening or shortening the nut-side
    /// read, a fractional (Lagrange-3) delay — the filters stay as they
    /// are, so there is no zipper and the dispersion follows. The change
    /// in stored energy this implies is the caller's to book. Returns
    /// `true` if the ratio had to be clamped (an upward bend past what
    /// the nut side can shorten: it keeps 2 samples for the read).
    pub fn set_pitch_ratio(&mut self, ratio: f64) -> bool {
        let ratio = if ratio.is_finite() { ratio } else { 1.0 };
        let w = (self.w1 * ratio).clamp(1e-4, 0.9 * PI);
        let wanted = self.lines_needed(w) - self.lines_w1;
        let nut_side = self.s[self.count];
        let lowest = 2.0 - nut_side as f64;
        let highest = (units::max_string_samples(1.0 / self.k) - 3 - nut_side) as f64;
        let delta = wanted.clamp(lowest, highest);
        self.pitch_ratio = ratio;
        self.nut_delta = delta;
        self.nut_window = (nut_side as f64 + delta).floor() as usize;
        delta != wanted || w != self.w1 * ratio
    }

    /// The held pitch change the nut-side read stands for (1 at note-on).
    pub fn pitch_ratio(&self) -> f64 {
        self.pitch_ratio
    }

    /// [`WaveguideString::set_pitch_ratio`], returning (clamped, the change
    /// in stored energy it implies). Only the nut-side line's counted
    /// window moves, so the change is the samples entering or leaving it:
    /// O(the change), not O(the loop) (the phase-2a review: two full
    /// energy sums per voice per sub-block cost vibrato +50-90 %).
    pub fn set_pitch_ratio_booked(&mut self, ratio: f64) -> (bool, f64) {
        let old = self.nut_window;
        let clamped = self.set_pitch_ratio(ratio);
        let new = self.nut_window;
        let line = &self.fwd[self.count];
        let (lo, hi, sign) = if new >= old {
            (old, new, 1.0)
        } else {
            (new, old, -1.0)
        };
        let cap = line.capacity();
        let squares: f64 = (lo + 1..=hi.min(cap))
            .map(|d| (line.read_int(d) as f64).powi(2))
            .sum();
        (clamped, sign * self.impedance * self.k * squares)
    }

    /// Work (J) the fractional nut-side read did since the last call.
    pub fn take_interp_work(&mut self) -> f64 {
        std::mem::take(&mut self.interp_work)
    }

    /// Every wave loses a factor `rho` (<= 1) per sample in flight from
    /// now on: a passive fade whose time does not depend on the pitch
    /// (a stolen voice's 5 ms fade, plan 4.1). Each line is written once
    /// per passage, so a line of length n gets rho^n on its write.
    pub fn set_fade(&mut self, rho: f64) {
        let rho = rho.clamp(0.0, 1.0);
        self.damping = self.s.map(|n| rho.powi(n as i32) as f32);
    }

    /// Wave impedance R = sqrt(T mu) (kg/s).
    pub fn impedance(&self) -> f64 {
        self.impedance
    }

    /// The exciter junction's actual scaled position after rounding.
    pub fn junction_position(&self) -> f64 {
        self.positions[Contact::Exciter as usize]
    }

    /// The second contact's actual scaled position after rounding (the
    /// exciter's when there is none).
    pub fn second_position(&self) -> f64 {
        self.positions[Contact::Second as usize]
    }

    /// Whether the string has a second junction.
    pub fn has_second(&self) -> bool {
        self.roles[Contact::Second as usize].is_some()
    }

    /// Whether the nut is a termination node (not rigid).
    pub fn has_termination(&self) -> bool {
        self.termination.is_some()
    }

    /// Static stiffness of the string at the exciter, T / (L x (1-x)).
    pub fn point_stiffness(&self) -> f64 {
        let x = self.junction_position().clamp(0.01, 0.99);
        self.tension / (self.length * x * (1.0 - x))
    }

    /// Reads the waves arriving at the bridge, the junctions and the nut,
    /// and runs the nut reflection.
    pub fn begin(&mut self) {
        let n = self.count;
        let s = self.s;
        self.at_bridge = self.back[0].read_int(s[0]);
        for j in 0..n {
            self.junctions[j].from_left = self.fwd[j].read_int(s[j]);
            self.junctions[j].from_right = self.back[j + 1].read_int(s[j + 1]);
        }
        let into_nut = if self.nut_delta == 0.0 {
            self.fwd[n].read_int(s[n])
        } else {
            // The line's stored energy counts the `nut_window` newest
            // samples; the read hands on an interpolated one instead of
            // the one leaving the window, and the difference is work the
            // guard is told about (the interpolator itself is passive).
            let y = self.fwd[n].read_lagrange3((s[n] as f64 + self.nut_delta) as f32);
            let leaving = self.fwd[n].read_int(self.nut_window);
            self.interp_work +=
                self.impedance * self.k * ((y as f64).powi(2) - (leaving as f64).powi(2));
            y
        };
        let mut x = self.loss.tick(into_nut);
        for ap in &mut self.dispersion {
            x = ap.tick(x);
        }
        let arriving = self.tuning.tick(x);
        self.nut_out = match &mut self.termination {
            // Rigid nut: velocity reflects inverted.
            None => -arriving,
            // A node at the nut, solved like a sympathetic string's node:
            // the string pushes it with R (2 v_in - v_n), and the wave it
            // sends back is v_n - v_in.
            Some(node) => {
                let (a, b) = node.predict();
                let (_, prev) = node.displacement();
                let mut ports = ScalarPorts::default();
                ports.add_wave(arriving as f64, self.impedance, prev, self.inv_2k);
                let (u, f) = ports.solve(a, b);
                node.commit(f);
                let v = (u - prev) * self.inv_2k;
                (v - arriving as f64) as f32
            }
        };
    }

    /// How the junctions' displacement steps for a contact: one step at
    /// half samples (the default; see [`ContactPort::centred`]), or
    /// centred, to pair with an FDTD primary whose port is centred (a
    /// second polarisation shares its exciter's stroke).
    pub fn set_centred_contact(&mut self, centred: bool) {
        self.centred_contact = centred;
    }

    /// Junction `j` as a contact partner. A junction is massless, a pure
    /// dashpot 2R, so its displacement is stepped once per sample at half
    /// samples, u(n+1/2) = u(n-1/2) + k v(n): a collision solved against
    /// it in the matching one-step form takes exactly the power f v(n) the
    /// junction receives, and there is no computational mode. (A centred
    /// integral, u(n+1) = u(n-1) + 2k v(n), matches the power too, but on
    /// a dashpot its odd/even mode grows, and a stiff pick contact
    /// chattered on and off every other sample; a forward one against a
    /// centred collision mismatched it, which a long, slow pick push
    /// accumulated into a pluck many times too loud.)
    fn port_at(&self, j: usize) -> ContactPort {
        let junction = &self.junctions[j];
        let w = junction.from_left as f64 + junction.from_right as f64;
        let zeta_v = self.inv_2r;
        if self.centred_contact {
            ContactPort {
                u_free: junction.u_prev + 2.0 * self.k * w,
                u_now: junction.u,
                u_prev: junction.u_prev,
                zeta_u: 2.0 * self.k * zeta_v,
                v_free: w,
                zeta_v,
                centred: true,
            }
        } else {
            ContactPort {
                u_free: junction.u + self.k * w,
                u_now: junction.u,
                u_prev: junction.u_prev,
                zeta_u: self.k * zeta_v,
                v_free: w,
                zeta_v,
                centred: false,
            }
        }
    }

    /// Contact `c`'s junction as a contact partner, if the string has it.
    pub fn port(&self, c: Contact) -> Option<ContactPort> {
        self.roles[c as usize].map(|j| self.port_at(j))
    }

    /// Force (N, upward) at contact `c`'s junction this sample;
    /// accumulates; ignored without one.
    pub fn apply(&mut self, c: Contact, f: f64) {
        if let Some(j) = self.roles[c as usize] {
            self.junctions[j].force += f;
        }
    }

    /// The exciter's junction as a contact partner (see `port_at`).
    pub fn contact_port(&self) -> ContactPort {
        self.port(Contact::Exciter)
            .expect("the exciter always has a junction")
    }

    /// The second contact's junction, if the string has one.
    pub fn second_port(&self) -> Option<ContactPort> {
        self.port(Contact::Second)
    }

    /// Force (N, upward) at the exciter's junction this sample; accumulates.
    pub fn apply_force(&mut self, f: f64) {
        self.apply(Contact::Exciter, f);
    }

    /// Force (N, upward) at the second junction; ignored without one.
    pub fn apply_second_force(&mut self, f: f64) {
        self.apply(Contact::Second, f);
    }

    /// Velocity wave arriving at the bridge (m/s), for the node solve:
    /// the string pushes the node with R (2 v_in - v_b).
    pub fn bridge_incoming(&self) -> f64 {
        self.at_bridge as f64
    }

    /// Writes every line, given the bridge velocity the node solve found.
    pub fn finish(&mut self, v_bridge: f64) {
        let n = self.count;
        let g = self.damping;
        let inv_2r = self.inv_2r;
        self.fwd[0].write(g[0] * (v_bridge - self.at_bridge as f64) as f32);
        for j in 0..n {
            let junction = &self.junctions[j];
            let phi = junction.force * inv_2r;
            // (continuing toward the nut, continuing toward the bridge)
            let right = junction.from_left as f64 + phi;
            let left = junction.from_right as f64 + phi;
            self.back[j].write(g[j] * left as f32);
            self.fwd[j + 1].write(g[j + 1] * right as f32);
        }
        self.back[n].write(g[n] * self.nut_out);
        let (k, centred) = (self.k, self.centred_contact);
        for j in &mut self.junctions[..n] {
            let v = j.from_left as f64 + j.from_right as f64 + j.force * inv_2r;
            let next = if centred {
                j.u_prev + 2.0 * k * v
            } else {
                j.u + k * v
            };
            j.u_prev = j.u;
            j.u = next;
            j.force = 0.0;
        }
    }

    /// Stored energy (J): R k times the squared waves in flight plus the
    /// nut filters' storage functions, and the termination node's.
    pub fn energy(&self) -> f64 {
        let n = self.count;
        let mut waves = 0.0;
        for i in 0..n {
            waves += self.fwd[i].sum_of_squares(self.s[i]) + self.back[i].sum_of_squares(self.s[i]);
        }
        waves +=
            self.fwd[n].sum_of_squares(self.nut_window) + self.back[n].sum_of_squares(self.s[n]);
        let filters = self.loss.energy()
            + self.dispersion.iter().map(|ap| ap.storage()).sum::<f64>()
            + self.tuning.storage();
        let node = self.termination.as_ref().map_or(0.0, |t| t.energy());
        self.impedance * self.k * (waves + filters) + node
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(f0: f64, b: f64) -> StringParams {
        StringParams {
            f0,
            tension: 600.0,
            length_a4: 0.35,
            stiffness: b,
            t60: 4.0,
            brightness: 0.6,
            bend_range: 2.0,
        }
    }

    /// Rigid bridge (v_b = 0), an initial junction impulse: the loop's
    /// storage never grows, and it rings at f0.
    #[test]
    fn rigid_loop_is_passive() {
        let mut s = WaveguideString::new(48_000.0);
        s.configure(&params(220.0, 0.0005), 0.2);
        let mut last = f64::INFINITY;
        let mut window_peak = f64::INFINITY;
        for i in 0..48_000 {
            s.begin();
            if i < 10 {
                s.apply_force(0.1);
            }
            s.finish(0.0);
            let e = s.energy();
            // Per sample, only f32 rounding of the in-flight waves (zero
            // mean, ~1e-8 relative); the first version allowed 1e-6/sample,
            // i.e. ~5 %/s of systematic growth.
            if i >= 10 {
                assert!(e <= last * (1.0 + 1e-7), "sample {i}: {e} > {last}");
            }
            // No systematic growth: each 10 ms window's peak energy is
            // below the previous one's.
            if i >= 10 && i % 480 == 10 {
                assert!(e < window_peak, "sample {i}: {e} >= {window_peak}");
                window_peak = e;
            }
            last = e;
        }
    }

    /// The O(change) booking of a retune equals the full energy sum's
    /// change, up and down.
    #[test]
    fn a_booked_retune_matches_the_energy_change() {
        let mut s = WaveguideString::new(48_000.0);
        s.configure(&params(220.0, 0.0005), 0.2);
        for i in 0..2_000 {
            s.begin();
            if i < 10 {
                s.apply_force(0.1);
            }
            s.finish(0.0);
        }
        for ratio in [1.01, 0.97, 1.2, 0.8, 1.0] {
            let before = s.energy();
            let (_, booked) = s.set_pitch_ratio_booked(ratio);
            let actual = s.energy() - before;
            assert!(
                (booked - actual).abs() <= 1e-9 * before,
                "{ratio}: {booked} vs {actual}"
            );
        }
    }

    /// The O(1) booking of a loss change (plan 26 item 3) equals the full
    /// energy sum's change, held at a bent pitch and at rest pitch.
    #[test]
    fn a_booked_loss_change_matches_the_energy_change() {
        let mut s = WaveguideString::new(48_000.0);
        let p = params(220.0, 0.0005);
        s.configure(&p, 0.2);
        for i in 0..2_000 {
            s.begin();
            if i < 10 {
                s.apply_force(0.1);
            }
            s.finish(0.0);
        }
        for (ratio, t60, brightness) in [(1.0, 1.0, 0.3), (1.1, 8.0, 0.9), (0.9, 0.3, 0.1)] {
            s.set_pitch_ratio(ratio);
            let before = s.energy();
            let loss = StringParams {
                t60,
                brightness,
                ..p
            }
            .loss();
            let booked = s.set_loss_booked(&loss);
            let actual = s.energy() - before;
            assert!(
                (booked - actual).abs() <= 1e-9 * before,
                "{ratio} {t60}: {booked} vs {actual}"
            );
        }
    }

    /// Three contacts get three distinct junctions in string order (a
    /// collision moves one a sample along), and a rigid-bridge loop with a
    /// termination node at the nut and forces at all three stays passive.
    #[test]
    fn three_contacts_and_a_termination_stay_passive() {
        let mut s = WaveguideString::new(48_000.0);
        let term = Termination {
            mass: 0.004,
            stiffness: 3e5,
            resistance: 3.0,
        };
        s.configure_contacts(
            &params(110.0, 0.0005),
            0.2,
            Some(0.2),
            Some(0.9),
            Some(term),
        );
        assert!(s.has_termination());
        let ports = [Contact::Exciter, Contact::Second, Contact::Third].map(|c| s.port(c));
        assert!(ports.iter().all(|p| p.is_some()));
        assert!(s.second_position() != s.junction_position());
        let mut last = f64::INFINITY;
        for i in 0..48_000 {
            s.begin();
            if i < 10 {
                s.apply(Contact::Exciter, 0.1);
                s.apply(Contact::Second, -0.05);
                s.apply(Contact::Third, 0.02);
            }
            s.finish(0.0);
            let e = s.energy();
            if i >= 10 {
                assert!(e <= last * (1.0 + 1e-7), "sample {i}: {e} > {last}");
            }
            last = e;
        }
    }

    /// A runtime loss change tunes the loop like a fresh note-on with that
    /// loss would (the tuning allpass absorbs the loss filter's new phase
    /// delay).
    #[test]
    fn set_loss_retunes_instead_of_detuning() {
        let fs = 48_000.0;
        let f0 = 220.0;
        let (t60, brightness) = (0.5, 0.1);
        let pitch = |change: bool| {
            let mut s = WaveguideString::new(fs);
            let mut p = params(f0, 0.0005);
            if change {
                s.configure(&p, 0.2);
                s.set_loss(&LossRates::from_t60(t60, brightness));
            } else {
                p.t60 = t60;
                p.brightness = brightness;
                s.configure(&p, 0.2);
            }
            let mut out = vec![0.0f32; 24_000];
            for (i, o) in out.iter_mut().enumerate() {
                s.begin();
                if i < 10 {
                    s.apply_force(0.1);
                }
                *o = s.bridge_incoming() as f32;
                s.finish(0.0);
            }
            crate::analysis::peak_frequency(&out[2_000..], fs, f0, 0.02)
        };
        let (a, b) = (pitch(true), pitch(false));
        println!("set_loss {a:.3} Hz, fresh {b:.3} Hz");
        let cents = crate::units::cents(a / b).abs();
        assert!(cents < 1.0, "{cents} cents");
    }

    /// A held note retuned through the nut-side fractional read lands on
    /// the asked pitch, up and down, and with the read's booked work the
    /// rigid loop's energy never grows (the interpolator is passive).
    #[test]
    fn set_pitch_ratio_retunes_and_balances() {
        let fs = 48_000.0;
        let f0 = 220.0;
        for cents_asked in [-150.0, -20.0, 35.0, 200.0] {
            let mut s = WaveguideString::new(fs);
            s.configure(&params(f0, 0.0005), 0.2);
            let ratio = 2f64.powf(cents_asked / 1200.0);
            let mut out = vec![0.0f32; 24_000];
            let mut last = 0.0;
            for (i, o) in out.iter_mut().enumerate() {
                if i == 10 {
                    let before = s.energy();
                    assert!(!s.set_pitch_ratio(ratio));
                    last += s.energy() - before;
                }
                s.begin();
                if i < 10 {
                    s.apply_force(0.1);
                }
                *o = s.bridge_incoming() as f32;
                s.finish(0.0);
                let e = s.energy();
                if i > 10 {
                    let booked = s.take_interp_work();
                    assert!(
                        e - last <= booked + 1e-6 * e,
                        "{cents_asked}: sample {i} grew {} with {booked} booked",
                        e - last
                    );
                } else {
                    s.take_interp_work();
                }
                last = e;
            }
            let got = crate::analysis::peak_frequency(&out[2_000..], fs, f0 * ratio, 0.05);
            let error = crate::units::cents(got / (f0 * ratio));
            println!("asked {cents_asked:+} cents: got {error:+.2} cents off");
            assert!(error.abs() < 1.5, "{cents_asked}: {error}");
        }
    }
}
