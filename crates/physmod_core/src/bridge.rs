//! The bridge network (plan section 5): passive lumped nodes, strings
//! attached to them through energy-consistent ports, and lossless delay
//! segments joining nodes.
//!
//! A node is a set of mass-spring-damper modes plus a broadband
//! resistance, all driven by the same force, so their displacements add
//! (the modal driving-point admittance). The broadband element is a model
//! choice (plan 21.5): it stands for the dense radiating mode set, which
//! a piano's two-stage decay needs away from the node's own modes. Its
//! spring only holds the static load (corner [`BROADBAND_CORNER_HZ`]),
//! and it carries a tiny mass, R k / 2: with no mass the scheme's
//! even and odd samples decouple into a slowly decaying Nyquist
//! parasitic that nothing damps; with that mass the parasitic root is
//! exactly 0 (the element's inertia only matters above ~f_s / 3). Each mode uses Bilbao's energy-conserving
//! lumped-oscillator scheme (spring term averaged over n+1 and n-1), so
//! its next displacement is linear in the force: `q+ = a + b F`. Every
//! string port is linear in the node's next displacement too, so the
//! coupled solve is one closed-form scalar (or, for the main bridge's
//! two polarisations, 2x2) equation per sample.
//!
//! Node impedance is given as a ratio to the string wave impedance
//! (plan 19.1): each mode's resistance at its own resonance is
//! `ratio * R_s(f_mode)`, R_s the wave impedance of the excited string's
//! scale at that pitch, so a note close to a mode meets the same
//! string-to-bridge ratio anywhere in the compass (at A4 this is the
//! plan's "resistive part at A4").

use std::f64::consts::PI;

use delay_line::DelayLine;

use crate::units;

/// Most modes a node carries (plan: the template's 3-4 strongest).
pub const MAX_NODE_MODES: usize = 4;
/// Magnitudes below this are flushed to zero at block end (plan 3:
/// portable denormal protection).
pub const DENORMAL_FLOOR: f64 = 1e-30;
/// Below this the broadband resistance turns into a spring, so a static
/// force (a bow's mean drag) deflects the bridge instead of making it
/// creep away at constant speed.
pub const BROADBAND_CORNER_HZ: f64 = 5.0;
/// Longitudinal wave speed along the grain, the coupling path (plan 5).
pub const WOOD_WAVE_SPEED: f64 = 4000.0;

/// Cabinet shape templates, in the Shape pill's order (its stored
/// value is the index, so Grand, added last, leaves saved Upright /
/// Rounded / Violin patches as they were).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Template {
    Upright,
    Rounded,
    Violin,
    Grand,
    Harp,
}

/// A template's node: (frequency Hz, Q) of its strongest modes, the
/// modal impedance ratio, and the broadband dashpot's ratio.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NodeSpec {
    pub modes: &'static [(f64, f64)],
    pub ratio: f64,
    pub broadband_ratio: f64,
}

impl Template {
    /// Every template, in the Shape pill's order.
    pub const ALL: [Template; 5] = [
        Template::Upright,
        Template::Rounded,
        Template::Violin,
        Template::Grand,
        Template::Harp,
    ];
    pub const COUNT: usize = Self::ALL.len();

    /// The template at Shape pill index `i` (Rounded, the Init's, for
    /// anything out of range).
    pub fn from_index(i: i64) -> Template {
        usize::try_from(i)
            .ok()
            .and_then(|i| Self::ALL.get(i).copied())
            .unwrap_or(Template::Rounded)
    }

    /// Node modes from the research file's signature modes: violin A0 /
    /// B1- / B1+, guitar-like top/air pair plus dipoles, the upright's two
    /// lowest plate modes. The broadband resistance stands for the dense
    /// radiating mode set; it is what makes a piano's two-stage decay
    /// exist away from the node's own modes.
    ///
    /// Rounded (phase 4 unit 2): the air mode sits on the body's 110 Hz
    /// (was 100), and the broadband ratio is 2000:1 (was 3000:1), set by
    /// the two tests it trades between, measured on a sweep: test 29's
    /// 3-string hammered A3 needs >= 2x late / early (3000:1 gave 1.93x,
    /// 2000:1 gives 2.24x) and test 30's Init A4 needs T60 >= 2.5 s (FDTD
    /// 2.56 s, waveguide 2.65 s at 2000:1; 1800:1 fell to 2.49 s). The
    /// long dipole stays at 390 Hz, not the body's 400: at 400 its
    /// admittance drains A4 enough to cost test 30 0.2 s.
    pub fn node_spec(self) -> NodeSpec {
        match self {
            Template::Upright => NodeSpec {
                modes: &[(60.0, 10.0), (82.0, 12.0)],
                ratio: 300.0,
                broadband_ratio: 400.0,
            },
            Template::Rounded => NodeSpec {
                modes: &[(110.0, 15.0), (190.0, 20.0), (300.0, 20.0), (390.0, 20.0)],
                ratio: 130.0,
                broadband_ratio: 2000.0,
            },
            Template::Violin => NodeSpec {
                modes: &[(275.0, 20.0), (462.0, 20.0), (551.0, 25.0)],
                ratio: 45.0,
                broadband_ratio: 1350.0,
            },
            // Grand: the board's two lowest modes (`body::grand`; two,
            // as the Upright's, so a voice costs the same: a third node
            // mode cost 3 % on 16 held Eco notes). Its board is larger
            // and its bridge a heavier, capped beam than an upright's,
            // so the node is voiced a little stiffer (ratio and broadband
            // ~1.2x the Upright's: a longer sustain). Voicing, not a
            // measured mobility.
            Template::Grand => NodeSpec {
                modes: &[(49.0, 15.0), (67.0, 15.0)],
                ratio: 360.0,
                broadband_ratio: 480.0,
            },
            // Harp: the long narrow board's two lowest modes (`body::harp`,
            // 98 and 105 Hz, two like the Upright's and the Grand's so a
            // voice costs the same), a light board on a light neck: the
            // Upright's node, voiced a little softer than the Grand's.
            Template::Harp => NodeSpec {
                modes: &[(98.0, 15.0), (105.0, 15.0)],
                ratio: 300.0,
                broadband_ratio: 400.0,
            },
        }
    }

    /// How the strings' inharmonicity rises across the compass, B(f0) =
    /// B_A4 (f0 / 440)^slope (plan 19.5): an instrument-type property
    /// (Bram #9) — a piano's B rises steeply into the treble, a guitar's
    /// less, a violin's little.
    pub fn stiffness_slope(self) -> f64 {
        match self {
            Template::Upright => 0.9,
            Template::Rounded => 0.5,
            Template::Violin => 0.3,
            // A grand's longer bass strings are less inharmonic than an
            // upright's: B falls off faster toward the bass. (A shallower
            // slope, 0.8, made the bass stiffer than the Upright's, and on
            // Eco a stiff bass string costs more: 16 held notes +2.6 %.)
            Template::Grand => 1.0,
            // Gut and nylon strings: little inharmonicity, falling off to
            // the bass as a grand's does.
            Template::Harp => 0.8,
        }
    }

    /// Strings below this key are wound (plan 19.5: B x 0.3, damping x
    /// 1.3): an upright's below C3, a guitar's below A2, a violin none.
    pub fn wound_below(self) -> Option<f64> {
        match self {
            Template::Upright => Some(48.0),
            Template::Rounded => Some(45.0),
            Template::Violin => None,
            // A grand's bass bridge break: wound from about A2 down.
            Template::Grand => Some(45.0),
            // A concert harp's wound bass strings: the lowest octave and a
            // half.
            Template::Harp => Some(40.0),
        }
    }

    /// The violin's B1- mode, where the wolf lives (phrase 9).
    pub const VIOLIN_B1_MINUS_HZ: f64 = 462.0;
}

/// Scale of the strings a node is voiced against: tension and L_A4 of
/// the instrument's first excited string.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StringScale {
    pub tension: f64,
    pub length_a4: f64,
}

impl StringScale {
    pub fn impedance_at(&self, f: f64) -> f64 {
        units::wave_impedance(self.tension, units::string_length(f, self.length_a4), f)
    }
}

/// Oscillator slots per node: the modes plus the broadband element.
const NODE_SLOTS: usize = MAX_NODE_MODES + 1;

/// One lumped node: up to [`MAX_NODE_MODES`] modes plus the broadband
/// resistance (stored as one more, massless, oscillator).
#[derive(Clone, Copy, Debug, Default)]
pub struct ModalNode {
    count: usize,
    /// Modes in slots 0..modes; the broadband element, if any, in slot
    /// `modes`.
    modes: usize,
    broadband: bool,
    /// A slot that stands in for a mode the other side of a blend has and
    /// this node lacks (see [`ModalNode::blend`]).
    filler: [bool; NODE_SLOTS],
    mass: [f64; NODE_SLOTS],
    spring: [f64; NODE_SLOTS],
    resistance: [f64; NODE_SLOTS],
    inv_d: [f64; NODE_SLOTS],
    c1: [f64; NODE_SLOTS],
    c2: [f64; NODE_SLOTS],
    q: [f64; NODE_SLOTS],
    q_prev: [f64; NODE_SLOTS],
    predicted: [f64; NODE_SLOTS],
    k: f64,
    /// Total displacement at n and n-1.
    u: f64,
    u_prev: f64,
    velocity: f64,
    force: f64,
}

impl ModalNode {
    /// `mobility` scales every impedance down (plan: *Bridge mobility* /
    /// *Coupling*, 0.25..4x); `impedance_scale` scales it up (the second
    /// polarisation's stiffer port).
    pub fn from_spec(
        spec: &NodeSpec,
        scale: &StringScale,
        mobility: f64,
        impedance_scale: f64,
        f_int: f64,
    ) -> Self {
        let k = 1.0 / f_int;
        let z = impedance_scale / mobility.max(1e-6);
        let mut node = ModalNode {
            k,
            ..Default::default()
        };
        for &(f, q) in spec.modes.iter().take(MAX_NODE_MODES) {
            let resistance = spec.ratio * z * scale.impedance_at(f);
            let omega = 2.0 * PI * f;
            let mass = q * resistance / omega;
            // With the spring averaged over n+1 and n-1 the undamped
            // discrete resonance is K/m = 4 sin^2(w k/2) / (k^2 cos w k);
            // choosing K that way lands it exactly on f.
            let (sin, cos) = (omega * k / 2.0).sin_cos();
            let stiffness_per_mass = 4.0 * sin * sin / (k * k * (cos * cos - sin * sin));
            node.push_mode(mass, mass * stiffness_per_mass, resistance);
        }
        node.modes = node.count;
        let r_bb = spec.broadband_ratio * z * scale.impedance_at(440.0);
        node.push_mode(r_bb * k / 2.0, r_bb * 2.0 * PI * BROADBAND_CORNER_HZ, r_bb);
        node.broadband = true;
        node
    }

    /// A node between `from` and `to` (two [`ModalNode::from_spec`] nodes
    /// at one rate) at `t` in 0..1: each slot's mass, spring and
    /// resistance interpolated geometrically, so its frequency, Q and
    /// impedance glide on log scales (a template or Bridge mobility move,
    /// slewed by the engine). A mode only one side has is met on the other
    /// by a *filler*: the same mode at 10^6 times the impedance, whose
    /// displacement under the node's force is a millionth of the real
    /// one's, so it glides in or out of the node instead of appearing or
    /// vanishing (a vanishing mode would take its displacement with it: a
    /// step at the bridge). A filler is never scaled again, so repeated
    /// retargeting cannot run its impedance away.
    ///
    /// Passivity: each blended slot is a mass-spring-dashpot with positive
    /// m, K, R, so the node stays passive at every fixed t; changing t
    /// under motion is a parametric change that can move stored energy by
    /// the relative coefficient change per step (~1 % per 32-sample step
    /// over a 50 ms glide), bounded, and the per-voice guards see it.
    pub fn blend(from: &ModalNode, to: &ModalNode, t: f64) -> ModalNode {
        const FILLER_IMPEDANCE: f64 = 1e6;
        let t = t.clamp(0.0, 1.0);
        let lerp = |a: f64, b: f64| a.powf(1.0 - t) * b.powf(t);
        let mut node = ModalNode {
            k: to.k,
            ..Default::default()
        };
        let slot = |n: &ModalNode, i: usize| (n.mass[i], n.spring[i], n.resistance[i]);
        for i in 0..from.modes.max(to.modes) {
            let (a, b, filler) = match (i < from.modes, i < to.modes) {
                (true, true) => (slot(from, i), slot(to, i), false),
                (true, false) => {
                    let a = slot(from, i);
                    let b = if from.filler[i] {
                        a
                    } else {
                        (
                            a.0 * FILLER_IMPEDANCE,
                            a.1 * FILLER_IMPEDANCE,
                            a.2 * FILLER_IMPEDANCE,
                        )
                    };
                    (a, b, true)
                }
                (false, true) => {
                    let b = slot(to, i);
                    let a = if to.filler[i] {
                        b
                    } else {
                        (
                            b.0 * FILLER_IMPEDANCE,
                            b.1 * FILLER_IMPEDANCE,
                            b.2 * FILLER_IMPEDANCE,
                        )
                    };
                    (a, b, to.filler[i])
                }
                (false, false) => unreachable!(),
            };
            node.push_mode(lerp(a.0, b.0), lerp(a.1, b.1), lerp(a.2, b.2));
            node.filler[i] = filler;
        }
        node.modes = node.count;
        if from.broadband && to.broadband {
            let (a, b) = (slot(from, from.modes), slot(to, to.modes));
            node.push_mode(lerp(a.0, b.0), lerp(a.1, b.1), lerp(a.2, b.2));
            node.broadband = true;
        }
        node
    }

    /// One mass on a spring with a dashpot (the nut's termination node,
    /// plan 17C): no broadband element.
    pub fn lumped(mass: f64, spring: f64, resistance: f64, f_int: f64) -> Self {
        let mut node = ModalNode {
            k: 1.0 / f_int,
            ..Default::default()
        };
        node.push_mode(mass, spring, resistance);
        node.modes = 1;
        node
    }

    fn push_mode(&mut self, mass: f64, spring: f64, resistance: f64) {
        let k = self.k;
        let i = self.count;
        let d = mass / (k * k) + spring / 2.0 + resistance / (2.0 * k);
        self.mass[i] = mass;
        self.spring[i] = spring;
        self.resistance[i] = resistance;
        self.inv_d[i] = 1.0 / d;
        self.c1[i] = 2.0 * mass / (k * k);
        self.c2[i] = mass / (k * k) + spring / 2.0 - resistance / (2.0 * k);
        self.count += 1;
    }

    /// Next displacement is `A + B F`; returns (A, B).
    pub fn predict(&mut self) -> (f64, f64) {
        let (mut a, mut b) = (0.0, 0.0);
        for i in 0..self.count {
            self.predicted[i] =
                self.inv_d[i] * (self.c1[i] * self.q[i] - self.c2[i] * self.q_prev[i]);
            a += self.predicted[i];
            b += self.inv_d[i];
        }
        (a, b)
    }

    /// Advances with the solved force F (after `predict`).
    pub fn commit(&mut self, force: f64) {
        let mut u_next = 0.0;
        for i in 0..self.count {
            let next = self.predicted[i] + self.inv_d[i] * force;
            self.q_prev[i] = self.q[i];
            self.q[i] = next;
            u_next += next;
        }
        self.velocity = (u_next - self.u_prev) / (2.0 * self.k);
        self.force = force;
        self.u_prev = self.u;
        self.u = u_next;
    }

    /// Takes `new`'s coefficients (a Coupling change) and keeps this node's
    /// motion: a lumped oscillator's state stays meaningful under new
    /// mass, spring and damping.
    /// Slots map by role (mode i to mode i, broadband to broadband), so a
    /// blend that adds a filler slot keeps every displacement where it
    /// was; a new slot starts at rest.
    pub fn rebuild_keeping_state(&mut self, new: ModalNode) {
        let old = *self;
        *self = new;
        self.q = [0.0; NODE_SLOTS];
        self.q_prev = [0.0; NODE_SLOTS];
        for i in 0..self.modes.min(old.modes) {
            self.q[i] = old.q[i];
            self.q_prev[i] = old.q_prev[i];
        }
        if self.broadband && old.broadband {
            self.q[self.modes] = old.q[old.modes];
            self.q_prev[self.modes] = old.q_prev[old.modes];
        }
        self.u = old.u;
        self.u_prev = old.u_prev;
        self.velocity = old.velocity;
        self.force = old.force;
    }

    /// Zeroes the state (the per-instance guard's reset).
    pub fn reset(&mut self) {
        self.q = [0.0; NODE_SLOTS];
        self.q_prev = [0.0; NODE_SLOTS];
        self.predicted = [0.0; NODE_SLOTS];
        self.u = 0.0;
        self.u_prev = 0.0;
        self.velocity = 0.0;
        self.force = 0.0;
    }

    /// Flushes state below [`DENORMAL_FLOOR`] to zero (block end).
    pub fn flush_denormals(&mut self) {
        for x in self.q.iter_mut().chain(self.q_prev.iter_mut()) {
            if x.abs() < DENORMAL_FLOOR {
                *x = 0.0;
            }
        }
    }

    /// Displacement at the current and previous step (after `commit`,
    /// these are n+1 and n).
    pub fn displacement(&self) -> (f64, f64) {
        (self.u, self.u_prev)
    }

    /// Centred velocity at the last committed step, m/s.
    pub fn velocity(&self) -> f64 {
        self.velocity
    }

    /// Force the strings put into the node at the last step, N.
    pub fn force(&self) -> f64 {
        self.force
    }

    /// Stored energy (J): kinetic plus the averaged spring energy.
    pub fn energy(&self) -> f64 {
        let mut e = 0.0;
        for i in 0..self.count {
            let v = (self.q[i] - self.q_prev[i]) / self.k;
            e += 0.5 * self.mass[i] * v * v
                + 0.25 * self.spring[i] * (self.q[i].powi(2) + self.q_prev[i].powi(2));
        }
        e
    }

    pub fn time_step(&self) -> f64 {
        self.k
    }
}

/// Port sums for a 2-DOF junction (the main bridge's vertical and
/// horizontal directions). Each string port has a unit direction d; an
/// FDTD string end is tied to d.u, a waveguide port sees velocity d.v.
/// The node equation `u = A + diag(B) (f - M u)` then solves in closed
/// form.
#[derive(Clone, Copy, Debug, Default)]
pub struct PortSums {
    m: [[f64; 2]; 2],
    f: [f64; 2],
}

impl PortSums {
    /// FDTD end: point 0 moves to `c + e F` under connection force F.
    pub fn add_fdtd(&mut self, c: f64, e: f64, d: [f64; 2]) {
        for i in 0..2 {
            for j in 0..2 {
                self.m[i][j] += d[i] * d[j] / e;
            }
            self.f[i] += d[i] * c / e;
        }
    }

    /// Waveguide port of impedance `r` with incoming wave `v_in`, given
    /// the node's displacement at n-1 (`u_prev`).
    ///
    /// `inv_2k` is 1 / (2 k), k the time step: worked out once, not per
    /// string per sample.
    pub fn add_wave(&mut self, v_in: f64, r: f64, d: [f64; 2], u_prev: [f64; 2], inv_2k: f64) {
        let du_prev = d[0] * u_prev[0] + d[1] * u_prev[1];
        let g = r * inv_2k;
        for i in 0..2 {
            for j in 0..2 {
                self.m[i][j] += g * d[i] * d[j];
            }
            self.f[i] += d[i] * r * (2.0 * v_in + du_prev * inv_2k);
        }
    }

    /// A constant force on the node (N, per direction).
    pub fn add_force(&mut self, f: [f64; 2]) {
        self.f[0] += f[0];
        self.f[1] += f[1];
    }

    /// Solves `(I + diag(B) M) u = A + diag(B) f`; returns (u, force on
    /// each node direction).
    pub fn solve(&self, a: [f64; 2], b: [f64; 2]) -> ([f64; 2], [f64; 2]) {
        let m = &self.m;
        let s00 = 1.0 + b[0] * m[0][0];
        let s01 = b[0] * m[0][1];
        let s10 = b[1] * m[1][0];
        let s11 = 1.0 + b[1] * m[1][1];
        let r0 = a[0] + b[0] * self.f[0];
        let r1 = a[1] + b[1] * self.f[1];
        let det = s00 * s11 - s01 * s10;
        let u = [(r0 * s11 - s01 * r1) / det, (s00 * r1 - s10 * r0) / det];
        let force = [
            self.f[0] - m[0][0] * u[0] - m[0][1] * u[1],
            self.f[1] - m[1][0] * u[0] - m[1][1] * u[1],
        ];
        (u, force)
    }
}

/// Connection force an FDTD string receives (N, node onto string).
pub fn fdtd_connection_force(c: f64, e: f64, d: [f64; 2], u: [f64; 2]) -> f64 {
    (d[0] * u[0] + d[1] * u[1] - c) / e
}

/// The port velocity d.v for a waveguide attached in direction d.
pub fn port_velocity(d: [f64; 2], u: [f64; 2], u_prev: [f64; 2], inv_2k: f64) -> f64 {
    (d[0] * (u[0] - u_prev[0]) + d[1] * (u[1] - u_prev[1])) * inv_2k
}

/// A lossless bidirectional delay segment of impedance R joining two
/// nodes (plan 5): d / c_wood samples each way, Lagrange-3 reads, and the
/// mild distance falloff g = 1 / (1 + d / 2 m) on transmission.
pub struct Segment {
    to_far: DelayLine,
    to_near: DelayLine,
    delay: f32,
    gain: f32,
    /// A distance change in progress: target delay and gain, and the
    /// steps per sample toward them.
    target: (f32, f32),
    step: (f32, f32),
    impedance: f64,
    in_near: f64,
    in_far: f64,
}

impl Segment {
    /// Capacity for `max_distance_m` at `f_int`.
    pub fn new(max_distance_m: f64, f_int: f64) -> Self {
        let cap = (max_distance_m / WOOD_WAVE_SPEED * f_int) as usize + 8;
        Self {
            to_far: DelayLine::new(cap),
            to_near: DelayLine::new(cap),
            delay: 1.0,
            gain: 1.0,
            target: (1.0, 1.0),
            step: (0.0, 0.0),
            impedance: 1.0,
            in_near: 0.0,
            in_far: 0.0,
        }
    }

    pub fn configure(&mut self, distance_m: f64, impedance: f64, f_int: f64) {
        let (delay, gain) = self.delay_and_gain(distance_m, f_int);
        self.delay = delay;
        self.gain = gain;
        self.target = (delay, gain);
        self.step = (0.0, 0.0);
        self.impedance = impedance;
        self.to_far.reset();
        self.to_near.reset();
    }

    fn delay_and_gain(&self, distance_m: f64, f_int: f64) -> (f32, f32) {
        let max = (self.to_far.capacity() - 4) as f32;
        let delay = ((distance_m / WOOD_WAVE_SPEED * f_int) as f32).clamp(1.0, max);
        (delay, (1.0 / (1.0 + distance_m.max(0.0) / 2.0)) as f32)
    }

    /// Moves to `distance_m` over `seconds` (a dragged string, plan 5),
    /// keeping the waves in flight: the reads glide instead of jumping.
    pub fn slew_to(&mut self, distance_m: f64, seconds: f64, f_int: f64) {
        let target = self.delay_and_gain(distance_m, f_int);
        let n = (seconds * f_int).max(1.0) as f32;
        self.target = target;
        self.step = ((target.0 - self.delay) / n, (target.1 - self.gain) / n);
    }

    pub fn delay_samples(&self) -> f32 {
        self.delay
    }

    pub fn impedance(&self) -> f64 {
        self.impedance
    }

    /// Reads both arriving waves (call once per sample, before solves).
    pub fn begin(&mut self) -> (f64, f64) {
        if self.step != (0.0, 0.0) {
            self.delay += self.step.0;
            self.gain += self.step.1;
            let past = (self.target.0 - self.delay) * self.step.0.signum() <= 0.0
                && (self.target.1 - self.gain) * self.step.1.signum() <= 0.0;
            if past {
                (self.delay, self.gain) = self.target;
                self.step = (0.0, 0.0);
            }
        }
        self.in_near = (self.gain * self.to_near.read_lagrange3(self.delay)) as f64;
        self.in_far = (self.gain * self.to_far.read_lagrange3(self.delay)) as f64;
        (self.in_near, self.in_far)
    }

    /// Writes the outgoing waves given both end velocities.
    pub fn finish(&mut self, v_near: f64, v_far: f64) {
        self.to_far.write((v_near - self.in_near) as f32);
        self.to_near.write((v_far - self.in_far) as f32);
    }

    /// Stored energy (J). Exact for an integer delay; for a fractional
    /// one the interpolator's own storage is not modelled.
    pub fn energy(&self, k: f64) -> f64 {
        let len = self.delay.ceil() as usize;
        self.impedance * k * (self.to_far.sum_of_squares(len) + self.to_near.sum_of_squares(len))
    }
}

/// Closed-form solve for a node with only waveguide ports (a sympathetic
/// string's own node): `u = (A + B f) / (1 + B m)`.
#[derive(Clone, Copy, Debug, Default)]
pub struct ScalarPorts {
    m: f64,
    f: f64,
}

impl ScalarPorts {
    pub fn add_wave(&mut self, v_in: f64, r: f64, u_prev: f64, inv_2k: f64) {
        self.m += r * inv_2k;
        self.f += r * (2.0 * v_in + u_prev * inv_2k);
    }

    /// Returns (u next, force on the node).
    pub fn solve(&self, a: f64, b: f64) -> (f64, f64) {
        let u = (a + b * self.f) / (1.0 + b * self.m);
        (u, self.f - self.m * u)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_node_rings_at_its_mode_and_loses_energy() {
        let spec = NodeSpec {
            modes: &[(300.0, 20.0)],
            ratio: 100.0,
            broadband_ratio: 1e12,
        };
        let scale = StringScale {
            tension: 600.0,
            length_a4: 0.35,
        };
        let fs = 48_000.0;
        let mut node = ModalNode::from_spec(&spec, &scale, 1.0, 1.0, fs);
        let mut last = f64::INFINITY;
        let mut crossings = 0;
        let mut prev_u = 0.0;
        for i in 0..4_800 {
            node.predict();
            node.commit(if i == 0 { 1.0 } else { 0.0 });
            let (u, _) = node.displacement();
            if i > 0 {
                assert!(node.energy() <= last * (1.0 + 1e-12));
                if prev_u < 0.0 && u >= 0.0 {
                    crossings += 1;
                }
            }
            last = node.energy();
            prev_u = u;
        }
        // Damped frequency sqrt(1 - 1/(4 Q^2)) ~ 0.9997 of 300 Hz.
        assert!((crossings - 30i32).abs() <= 1, "{crossings}");
    }

    /// A force impulse into the broadband element alone: its response
    /// must carry no alternating (Nyquist) component beyond the first
    /// couple of samples. Without the tiny mass it rang for ~60 ms.
    #[test]
    fn broadband_element_has_no_nyquist_parasitic() {
        let spec = NodeSpec {
            modes: &[],
            ratio: 100.0,
            broadband_ratio: 400.0,
        };
        let scale = StringScale {
            tension: 600.0,
            length_a4: 0.35,
        };
        let mut node = ModalNode::from_spec(&spec, &scale, 1.0, 1.0, 48_000.0);
        let mut u = Vec::new();
        for i in 0..200 {
            node.predict();
            node.commit(if i == 0 { 1.0 } else { 0.0 });
            u.push(node.displacement().0);
        }
        // Second difference isolates the alternating part from the slow
        // spring return.
        let peak = u.iter().fold(0.0f64, |m, v| m.max(v.abs()));
        let worst = (4..199)
            .map(|i| (u[i + 1] - 2.0 * u[i] + u[i - 1]).abs())
            .fold(0.0f64, f64::max);
        assert!(
            worst < 1e-6 * peak,
            "alternating residue {worst:e} vs {peak:e}"
        );
    }

    /// The pre-warped mode rings exactly at its frequency even where the
    /// averaged-spring scheme's warping is large.
    #[test]
    fn mode_frequency_is_prewarped_exactly() {
        let fs = 8_000.0;
        let spec = NodeSpec {
            modes: &[(1_500.0, 1e6)],
            ratio: 100.0,
            broadband_ratio: 1e15,
        };
        let scale = StringScale {
            tension: 600.0,
            length_a4: 0.35,
        };
        let mut node = ModalNode::from_spec(&spec, &scale, 1.0, 1.0, fs);
        let mut out = vec![0.0f32; 8_000];
        for (i, o) in out.iter_mut().enumerate() {
            node.predict();
            node.commit(if i == 0 { 1.0 } else { 0.0 });
            *o = node.displacement().0 as f32;
        }
        let f = crate::analysis::peak_frequency(&out, fs, 1_500.0, 0.05);
        assert!((f / 1_500.0 - 1.0).abs() < 1e-4, "{f}");
    }
}
