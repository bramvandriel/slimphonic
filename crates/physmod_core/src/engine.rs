//! Phase-0 assembly: excited strings (FDTD or waveguide, each with a
//! second polarisation) on the main bridge, plus one sympathetic
//! waveguide on its own node joined by a delay segment. Enough to render
//! the spike's phrases and run the network-level tests; the plugin's
//! engine (voices, budget, stealing, mics, body) grows from this in
//! later phases.
//!
//! The whole network runs at one internal rate (host rate times the
//! oversampling factor) and the output is decimated. Output is the
//! bridge's radiating velocity: the main node's vertical velocity, half
//! its horizontal one, and the sympathetic node's — there is no body or
//! mic yet, so this is "listening at the bridge".

use crate::bridge::{self, ModalNode, PortSums, ScalarPorts, Segment, StringScale, Template};
use crate::energy::RunawayGuard;
use crate::exciters::bow::{BowStats, ElastoPlasticBow, FrictionParams, TableBow};
use crate::exciters::hammer::{CommutedHammer, Hammer, HammerParams};
use crate::exciters::plectrum::{Plectrum, PlectrumParams, RaisedCosinePluck};
use crate::exciters::ContactPort;
use crate::fdtd_string::{FdtdString, StringParams};
use crate::halfband::Decimator;
use crate::spread::Spread;
use crate::waveguide_string::WaveguideString;

pub const MAX_VOICES: usize = 8;
pub const MAX_STRINGS: usize = 3;
/// A released voice whose strings hold less than this is retired (J).
const SILENCE_J: f64 = 1e-14;
/// Runaway-guard check interval, internal samples.
const GUARD_BLOCK: usize = 32;
/// Longest sympathetic coupling segment the spike allocates for (m).
const MAX_SEGMENT_M: f64 = 3.0;
/// DC blocker corner on the output (plan 3).
const DC_BLOCK_HZ: f64 = 15.0;
/// How much of the horizontal bridge motion radiates (it moves the
/// soundboard edge-on, far less efficiently than the vertical).
const HORIZONTAL_RADIATION: f64 = 0.5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StringModel {
    Fdtd,
    Waveguide,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ExciterSpec {
    /// Physical hammer (any string model).
    Hammer(HammerParams),
    /// Eco half-sine pulse (waveguide only).
    CommutedHammer(HammerParams),
    /// Physical pick (any string model).
    Plectrum(PlectrumParams),
    /// Eco raised-cosine push-and-release (waveguide only).
    RaisedCosinePluck(PlectrumParams),
    /// Elasto-plastic bow (any string model): force N, speed m/s.
    Bow {
        force: f64,
        speed: f64,
        friction: FrictionParams,
    },
    /// Eco PASP table bow (waveguide only).
    TableBow {
        force: f64,
        speed: f64,
        friction: FrictionParams,
    },
    None,
}

/// One note.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NoteSpec {
    pub model: StringModel,
    pub string: StringParams,
    /// 1..=3 excited strings.
    pub strings: usize,
    /// Per-string detune (cents), the unison micro-spread.
    pub detune_cents: [f64; MAX_STRINGS],
    /// Per-string strength factor (hammer/pick velocity unevenness).
    pub strength: [f64; MAX_STRINGS],
    pub exciter: ExciterSpec,
    /// Exciter position, scaled from the bridge.
    pub position: f64,
    /// Energy share the exciter gives the second polarisation (plan
    /// 19.16: hammer 0.1, pick Rest 0.2 / Free 0.55, bow 0).
    pub secondary_share: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SympatheticSpec {
    pub string: StringParams,
    pub distance_m: f64,
    /// The node's mobility, 0.25..4x.
    pub coupling: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EngineConfig {
    pub sample_rate: f64,
    pub oversampling: usize,
    pub template: Template,
    pub scale: StringScale,
    pub bridge_mobility: f64,
    /// 0..1: rotation between the string's planes and the bridge's.
    pub polarisation_coupling: f64,
    /// Impedance of the horizontal port relative to the vertical (1..10).
    pub polarisation_stiffness: f64,
    pub sympathetic: Option<SympatheticSpec>,
}

impl EngineConfig {
    pub fn new(sample_rate: f64, template: Template) -> Self {
        Self {
            sample_rate,
            oversampling: 1,
            template,
            scale: StringScale {
                tension: 600.0,
                length_a4: 0.35,
            },
            bridge_mobility: 1.0,
            polarisation_coupling: 0.1,
            polarisation_stiffness: 3.0,
            sympathetic: None,
        }
    }

    pub fn internal_rate(&self) -> f64 {
        self.sample_rate * self.oversampling as f64
    }
}

#[allow(clippy::large_enum_variant)]
#[derive(Clone, Copy, Debug)]
enum Exciter {
    None,
    Hammer(Hammer),
    Commuted(CommutedHammer),
    Plectrum(Plectrum),
    RaisedCosine(RaisedCosinePluck),
    Bow(ElastoPlasticBow),
    TableBow(TableBow),
}

impl Exciter {
    fn is_active(&self) -> bool {
        match self {
            Exciter::None => false,
            Exciter::Hammer(h) => h.is_active(),
            Exciter::Commuted(h) => h.is_active(),
            Exciter::Plectrum(p) => p.is_active(),
            Exciter::RaisedCosine(p) => p.is_active(),
            Exciter::Bow(b) => b.is_active(),
            Exciter::TableBow(b) => b.is_active(),
        }
    }

    fn step(&mut self, port: &ContactPort, k: f64) -> f64 {
        match self {
            Exciter::None => 0.0,
            Exciter::Hammer(h) => h.step(port, k),
            Exciter::Commuted(h) => h.step(k),
            Exciter::Plectrum(p) => p.step(port, k),
            Exciter::RaisedCosine(p) => p.step(k),
            Exciter::Bow(b) => b.step(port, k),
            Exciter::TableBow(b) => b.step(port, k),
        }
    }
}

struct StringSlot {
    fdtd: FdtdString,
    wave: WaveguideString,
    secondary: WaveguideString,
    model: StringModel,
    spread: Spread,
    exciter: Exciter,
    secondary_gain: f64,
    port_c: f64,
    /// The main node's displacement along this string's direction when
    /// the note started: the string's end follows the node relative to
    /// it, so joining a node that is already moving doesn't put a kink
    /// (and energy nobody supplied) into a string at rest. A constant
    /// offset does no work.
    bridge_offset: f64,
    port_e: f64,
    active: bool,
}

impl StringSlot {
    fn new(f_int: f64) -> Self {
        Self {
            fdtd: FdtdString::new(f_int),
            wave: WaveguideString::new(f_int),
            secondary: WaveguideString::new(f_int),
            model: StringModel::Fdtd,
            spread: Spread {
                start: 1,
                weights: [0.0; 4],
            },
            exciter: Exciter::None,
            secondary_gain: 0.0,
            port_c: 0.0,
            bridge_offset: 0.0,
            port_e: 1.0,
            active: false,
        }
    }

    fn energy(&self) -> f64 {
        let primary = match self.model {
            StringModel::Fdtd => self.fdtd.energy(),
            StringModel::Waveguide => self.wave.energy(),
        };
        primary + self.secondary.energy()
    }
}

/// Counters the plan exposes as readouts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EngineStats {
    pub bow: BowStats,
    pub runaway_voices: u32,
}

pub struct Engine {
    config: EngineConfig,
    k: f64,
    vertical: ModalNode,
    horizontal: ModalNode,
    d_primary: [f64; 2],
    d_secondary: [f64; 2],
    strings: Vec<StringSlot>,
    voice_active: [bool; MAX_VOICES],
    voice_released: [bool; MAX_VOICES],
    sympathetic: Option<(WaveguideString, ModalNode, Segment)>,
    decimator: Decimator,
    os_buffer: [f64; 4],
    dc_x1: f64,
    dc_y1: f64,
    dc_r: f64,
    note_counter: u64,
    guard_phase: usize,
    guards: [RunawayGuard; MAX_VOICES],
}

impl Engine {
    /// Allocates everything for the configuration's maxima; nothing
    /// after this allocates.
    pub fn new(config: EngineConfig) -> Self {
        let f_int = config.internal_rate();
        let spec = config.template.node_spec();
        let vertical =
            ModalNode::from_spec(&spec, &config.scale, config.bridge_mobility, 1.0, f_int);
        let horizontal = ModalNode::from_spec(
            &spec,
            &config.scale,
            config.bridge_mobility,
            config.polarisation_stiffness,
            f_int,
        );
        let theta = config.polarisation_coupling.clamp(0.0, 1.0) * std::f64::consts::FRAC_PI_4;
        let sympathetic = config.sympathetic.map(|s| {
            let mut string = WaveguideString::new(f_int);
            string.configure(&s.string, 0.5);
            let node = ModalNode::from_spec(
                &spec,
                &config.scale,
                config.bridge_mobility * s.coupling,
                1.0,
                f_int,
            );
            let mut segment = Segment::new(MAX_SEGMENT_M, f_int);
            // Matched to the modal impedance scale (ratio x R_s at A4).
            let r_seg = spec.ratio / config.bridge_mobility * config.scale.impedance_at(440.0);
            segment.configure(s.distance_m, r_seg, f_int);
            (string, node, segment)
        });
        Self {
            k: 1.0 / f_int,
            vertical,
            horizontal,
            d_primary: [theta.cos(), theta.sin()],
            d_secondary: [-theta.sin(), theta.cos()],
            strings: (0..MAX_VOICES * MAX_STRINGS)
                .map(|_| StringSlot::new(f_int))
                .collect(),
            voice_active: [false; MAX_VOICES],
            voice_released: [false; MAX_VOICES],
            sympathetic,
            decimator: Decimator::new(config.oversampling, config.sample_rate),
            os_buffer: [0.0; 4],
            dc_x1: 0.0,
            dc_y1: 0.0,
            dc_r: (-2.0 * std::f64::consts::PI * DC_BLOCK_HZ / config.sample_rate).exp(),
            note_counter: 0,
            guard_phase: 0,
            guards: [RunawayGuard::default(); MAX_VOICES],
            config,
        }
    }

    pub fn config(&self) -> &EngineConfig {
        &self.config
    }

    /// Starts a note on the first free voice; `None` if all are busy.
    pub fn note_on(&mut self, note: &NoteSpec) -> Option<usize> {
        let voice = self.voice_active.iter().position(|a| !a)?;
        self.voice_active[voice] = true;
        self.voice_released[voice] = false;
        self.note_counter += 1;
        let k = self.k;
        let (u_v, _) = self.vertical.displacement();
        let (u_h, _) = self.horizontal.displacement();
        let d = self.d_primary;
        let share = note.secondary_share.clamp(0.0, 0.95);
        for s in 0..note.strings.clamp(1, MAX_STRINGS) {
            let slot = &mut self.strings[voice * MAX_STRINGS + s];
            let mut p = note.string;
            p.f0 *= 2f64.powf(note.detune_cents[s] / 1200.0);
            slot.model = note.model;
            match note.model {
                StringModel::Fdtd => {
                    slot.fdtd.configure(&p);
                    slot.bridge_offset = d[0] * u_v + d[1] * u_h;
                    slot.spread = slot.fdtd.spread_at(note.position);
                }
                StringModel::Waveguide => slot.wave.configure(&p, note.position),
            }
            slot.secondary.configure(&p, note.position);
            let strength = note.strength[s];
            let seed = ((voice * MAX_STRINGS + s) as u64) << 32 | self.note_counter;
            slot.exciter = match note.exciter {
                ExciterSpec::Hammer(h) => Exciter::Hammer(Hammer::new(
                    &HammerParams {
                        velocity: h.velocity * strength,
                        ..h
                    },
                    k,
                )),
                ExciterSpec::CommutedHammer(h) => {
                    Exciter::Commuted(CommutedHammer::new(&HammerParams {
                        velocity: h.velocity * strength,
                        ..h
                    }))
                }
                ExciterSpec::Plectrum(pp) => Exciter::Plectrum(Plectrum::new(
                    &PlectrumParams {
                        hand_velocity: pp.hand_velocity * strength,
                        ..pp
                    },
                    k,
                )),
                ExciterSpec::RaisedCosinePluck(pp) => {
                    Exciter::RaisedCosine(RaisedCosinePluck::new(&pp, slot.wave.point_stiffness()))
                }
                ExciterSpec::Bow {
                    force,
                    speed,
                    friction,
                } => Exciter::Bow(ElastoPlasticBow::new(
                    force,
                    speed,
                    friction,
                    p.wave_impedance(),
                    p.f0,
                    seed,
                )),
                ExciterSpec::TableBow {
                    force,
                    speed,
                    friction,
                } => Exciter::TableBow(TableBow::new(force, speed, friction)),
                ExciterSpec::None => Exciter::None,
            };
            // Force ratio for an energy split share : (1 - share).
            slot.secondary_gain = (share / (1.0 - share)).sqrt();
            slot.active = true;
        }
        self.guards[voice].reset();
        Some(voice)
    }

    /// Lifts a voice's bows; picks and hammers ring on (no damper yet).
    /// The voice is retired once it has rung out.
    pub fn note_off(&mut self, voice: usize) {
        self.voice_released[voice] = true;
        for slot in self.voice_slots_mut(voice) {
            match &mut slot.exciter {
                Exciter::Bow(b) => b.lift(),
                Exciter::TableBow(b) => b.lift(),
                _ => {}
            }
        }
    }

    /// Changes a held bow's force and speed (per control block).
    pub fn set_bow(&mut self, voice: usize, force: f64, speed: f64) {
        for slot in self.voice_slots_mut(voice) {
            match &mut slot.exciter {
                Exciter::Bow(b) => {
                    b.force = force;
                    b.speed = speed;
                }
                Exciter::TableBow(b) => {
                    b.force = force;
                    b.speed = speed;
                }
                _ => {}
            }
        }
    }

    fn voice_slots_mut(&mut self, voice: usize) -> impl Iterator<Item = &mut StringSlot> {
        self.strings[voice * MAX_STRINGS..(voice + 1) * MAX_STRINGS]
            .iter_mut()
            .filter(|s| s.active)
    }

    /// Relative bow velocity (string minus bow) of the voice's first
    /// string, if it's bowed (a probe for the playability map).
    pub fn bow_relative_velocity(&self, voice: usize) -> Option<f64> {
        match &self.strings[voice * MAX_STRINGS].exciter {
            Exciter::Bow(b) => Some(b.relative_velocity()),
            Exciter::TableBow(b) => Some(b.relative_velocity()),
            _ => None,
        }
    }

    /// Force the main node received from the strings at the last step.
    pub fn bridge_force(&self) -> f64 {
        self.vertical.force()
    }

    pub fn exciters_active(&self) -> bool {
        self.strings
            .iter()
            .any(|s| s.active && s.exciter.is_active())
    }

    pub fn stats(&self) -> EngineStats {
        let mut bow = BowStats::default();
        for s in &self.strings {
            if let Exciter::Bow(b) = &s.exciter {
                let st = b.stats();
                bow.solves += st.solves;
                bow.non_converged += st.non_converged;
                bow.iterations += st.iterations;
            }
        }
        EngineStats {
            bow,
            runaway_voices: self.guards.iter().map(|g| g.trips()).sum(),
        }
    }

    /// Total discrete energy of every string, node and segment (J).
    pub fn total_energy(&self) -> f64 {
        let strings: f64 = self
            .strings
            .iter()
            .filter(|s| s.active)
            .map(|s| s.energy())
            .sum();
        let sym = self.sympathetic.as_ref().map_or(0.0, |(s, n, seg)| {
            s.energy() + n.energy() + seg.energy(self.k)
        });
        strings + self.vertical.energy() + self.horizontal.energy() + sym
    }

    /// Energies per part, for the second-polarisation test: (primary
    /// strings, secondary strings).
    pub fn polarisation_energies(&self) -> (f64, f64) {
        let mut primary = 0.0;
        let mut secondary = 0.0;
        for s in self.strings.iter().filter(|s| s.active) {
            primary += match s.model {
                StringModel::Fdtd => s.fdtd.energy(),
                StringModel::Waveguide => s.wave.energy(),
            };
            secondary += s.secondary.energy();
        }
        (primary, secondary)
    }

    /// Renders `out.len()` host samples.
    pub fn process(&mut self, out: &mut [f32]) {
        let os = self.config.oversampling;
        for o in out.iter_mut() {
            for i in 0..os {
                self.os_buffer[i] = self.tick();
            }
            let x = self.decimator.process(&self.os_buffer[..os]);
            let y = x - self.dc_x1 + self.dc_r * self.dc_y1;
            self.dc_x1 = x;
            self.dc_y1 = y;
            *o = y as f32;
        }
    }

    /// One internal-rate sample of the whole network.
    fn tick(&mut self) -> f64 {
        let k = self.k;
        let (a_v, b_v) = self.vertical.predict();
        let (a_h, b_h) = self.horizontal.predict();
        // displacement() holds (n, n-1); port velocities are centred on n.
        let u_prev = [
            self.vertical.displacement().1,
            self.horizontal.displacement().1,
        ];
        let mut ports = PortSums::default();
        let (dp, dq) = (self.d_primary, self.d_secondary);

        for (i, slot) in self.strings.iter_mut().enumerate() {
            if !slot.active {
                continue;
            }
            let guard = &mut self.guards[i / MAX_STRINGS];
            let (f, v) = match slot.model {
                StringModel::Fdtd => {
                    slot.fdtd.compute_free();
                    let port = slot.fdtd.contact_port(&slot.spread);
                    let f = slot.exciter.step(&port, k);
                    if f != 0.0 {
                        slot.fdtd.apply_force(&slot.spread, f);
                    }
                    let (c, e) = slot.fdtd.port();
                    slot.port_c = c;
                    slot.port_e = e;
                    ports.add_fdtd(c + slot.bridge_offset, e, dp);
                    (f, port.v_free + port.zeta_v * f)
                }
                StringModel::Waveguide => {
                    slot.wave.begin();
                    let port = slot.wave.contact_port();
                    let f = slot.exciter.step(&port, k);
                    slot.wave.apply_force(f);
                    ports.add_wave(
                        slot.wave.bridge_incoming(),
                        slot.wave.impedance(),
                        dp,
                        u_prev,
                        k,
                    );
                    (f, port.v_free + port.zeta_v * f)
                }
            };
            guard.add_work(k * f * v);
            slot.secondary.begin();
            if f != 0.0 && slot.secondary_gain > 0.0 {
                let fs = f * slot.secondary_gain;
                let sp = slot.secondary.contact_port();
                slot.secondary.apply_force(fs);
                guard.add_work(k * fs * (sp.v_free + sp.zeta_v * fs));
            }
            ports.add_wave(
                slot.secondary.bridge_incoming(),
                slot.secondary.impedance(),
                dq,
                u_prev,
                k,
            );
        }

        let mut seg_in = (0.0, 0.0);
        if let Some((string, _, segment)) = self.sympathetic.as_mut() {
            seg_in = segment.begin();
            string.begin();
            ports.add_wave(seg_in.0, segment.impedance(), VERTICAL, u_prev, k);
        }

        let (u, force) = ports.solve([a_v, a_h], [b_v, b_h]);
        self.vertical.commit(force[0]);
        self.horizontal.commit(force[1]);
        let v_primary = bridge::port_velocity(dp, u, u_prev, k);
        let v_secondary = bridge::port_velocity(dq, u, u_prev, k);

        for (i, slot) in self.strings.iter_mut().enumerate() {
            if !slot.active {
                continue;
            }
            let guard = &mut self.guards[i / MAX_STRINGS];
            match slot.model {
                StringModel::Fdtd => {
                    let c = slot.port_c + slot.bridge_offset;
                    let f_conn = bridge::fdtd_connection_force(c, slot.port_e, dp, u);
                    slot.fdtd
                        .set_bridge(dp[0] * u[0] + dp[1] * u[1] - slot.bridge_offset);
                    slot.fdtd.advance();
                    guard.add_work(k * f_conn * v_primary);
                }
                StringModel::Waveguide => {
                    let v_in = slot.wave.bridge_incoming();
                    let r = slot.wave.impedance();
                    guard.add_work(-k * r * (2.0 * v_in - v_primary) * v_primary);
                    slot.wave.finish(v_primary);
                }
            }
            let v_in = slot.secondary.bridge_incoming();
            let r = slot.secondary.impedance();
            guard.add_work(-k * r * (2.0 * v_in - v_secondary) * v_secondary);
            slot.secondary.finish(v_secondary);
        }

        let mut sym_velocity = 0.0;
        if let Some((string, node, segment)) = self.sympathetic.as_mut() {
            let (a, b) = node.predict();
            let (_, node_prev) = node.displacement();
            let mut sp = ScalarPorts::default();
            sp.add_wave(string.bridge_incoming(), string.impedance(), node_prev, k);
            sp.add_wave(seg_in.1, segment.impedance(), node_prev, k);
            let (un, fn_) = sp.solve(a, b);
            node.commit(fn_);
            let v_far = (un - node_prev) / (2.0 * k);
            string.finish(v_far);
            segment.finish(bridge::port_velocity(VERTICAL, u, u_prev, k), v_far);
            sym_velocity = v_far;
        }

        self.guard_phase += 1;
        if self.guard_phase >= GUARD_BLOCK {
            self.guard_phase = 0;
            self.check_guards();
        }

        self.vertical.velocity() + HORIZONTAL_RADIATION * self.horizontal.velocity() + sym_velocity
    }

    fn check_guards(&mut self) {
        for voice in 0..MAX_VOICES {
            if !self.voice_active[voice] {
                continue;
            }
            let stored: f64 = self.strings[voice * MAX_STRINGS..(voice + 1) * MAX_STRINGS]
                .iter()
                .filter(|s| s.active)
                .map(|s| s.energy())
                .sum();
            // Phase 0 only counts trips; the plugin fades and resets.
            self.guards[voice].check(stored);
            let slots = &mut self.strings[voice * MAX_STRINGS..(voice + 1) * MAX_STRINGS];
            let exciting = slots.iter().any(|s| s.active && s.exciter.is_active());
            if self.voice_released[voice] && !exciting && stored < SILENCE_J {
                for s in slots {
                    s.active = false;
                }
                self.voice_active[voice] = false;
            }
        }
    }
}

const VERTICAL: [f64; 2] = [1.0, 0.0];
