//! The string network: excited strings (FDTD or waveguide, each with a
//! second polarisation) on the main bridge node, plus up to six placed
//! sympathetic waveguides (plan 6.1), each on its own node joined to the
//! main node by a delay segment (plan 5).
//! The playable instrument (voices, parameters, body, mic) builds on
//! top of it; the spike and the physics tests drive this layer directly.
//!
//! Everything runs at the host rate (plan 21.3: no oversampling; a note
//! the FDTD grid cannot resolve at this rate plays on the waveguide).
//! [`Engine::process`] outputs the bridge's radiating velocity — the
//! main node's vertical velocity, half its horizontal one, and the
//! sympathetic nodes' — "listening at the bridge", for the spike and the
//! tests; the instrument reads [`Engine::step`] instead.

use crate::bridge::{self, ModalNode, PortSums, ScalarPorts, Segment, StringScale, Template};
use crate::energy::RunawayGuard;
use crate::exciters::barrier::Barrier;
use crate::exciters::bow::{BowStats, ElastoPlasticBow, FrictionParams, TableBow};
use crate::exciters::damper::{Damper, DamperParams};
use crate::exciters::hammer::{CommutedHammer, Hammer, HammerParams};
use crate::exciters::plectrum::{Plectrum, PlectrumParams, RaisedCosinePluck};
use crate::exciters::ContactPort;
use crate::fdtd_string::{FdtdString, StringParams};
use crate::spread::Spread;
use crate::waveguide_string::{Contact, Termination, WaveguideString};

/// Voice slots: the instrument's 16 voices plus as many again for stolen
/// voices that are still fading out, so even a 16-note chord landing on
/// 16 sounding voices in one block steals without cutting (32 still fits
/// the `u32` onsets mask).
pub const MAX_VOICES: usize = 32;
pub const MAX_STRINGS: usize = 3;
/// A released voice whose strings hold less than this is retired (J),
/// whatever its peak.
const SILENCE_J: f64 = 1e-14;
/// A released voice, damped or not (Sustain, the pedal), has rung out
/// once the ringing power its strings send into the bridge (their
/// incoming waves, DC-blocked: a pad's static deflection holds a constant
/// wave there) has stayed below this fraction of the note's loudest guard
/// block for `SETTLED_BLOCKS` blocks in a row (~20 ms, a period of the
/// lowest string): Bram's "-60 dB re the voice's own peak" (plan 26
/// item 10). It was -80 dB of bridge power (a pluck's loudest block is
/// its attack, far above its ring: at -60 dB a pick A3 still sounds at
/// -48 dB re its peak when freed); -60 is the review's trade-off Bram took
/// (2026-10-05): on a pedalled phrase (`tests/phrase.rs`) 35-52 % less
/// time for tails cut 80-90 dB under the phrase and a pedal-up knock 1 dB
/// softer (fewer pads land on sounding strings). Undamped released voices
/// used to ring on, fully priced, down to `SILENCE_J` (~7 s).
const RUNG_OUT_POWER: f64 = 1e-6;
const SETTLED_BLOCKS: u16 = 30;
/// A retired damped voice's static load on the bridge (its pad holds the
/// string deflected) is handed to the node as a bias force that lets go
/// over this time constant with zero initial slope: dropping it with the
/// voice knocked the bridge (the phase-2a review's release knock), and
/// lifting the pad inside a few hundred ms still radiated at -56 dB.
const BIAS_RELEASE_S: f64 = 1.0;
/// Runaway-guard check interval, samples.
const GUARD_BLOCK: usize = 32;
/// Longest sympathetic coupling segment allocated for (m).
pub const MAX_SEGMENT_M: f64 = 3.0;
/// Placed sympathetic strings (plan 6.1).
pub const MAX_SYMPATHETIC: usize = 4;
/// Each placed string has a twin slot (index + MAX_SYMPATHETIC) that
/// holds it while it fades out after a re-placement (review R1).
const SYMPATHETIC_SLOTS: usize = 2 * MAX_SYMPATHETIC;
/// Where a sympathetic string's (unused) junction sits: near the bridge,
/// so almost the whole loop is on the nut side and a Follow or Root
/// glide can shorten it by a lot (`WaveguideString::set_pitch_ratio`).
const SYMPATHETIC_JUNCTION: f64 = 0.02;
/// A removed sympathetic string fades out over this long, not in a step.
const SYMPATHETIC_FADE_S: f64 = 0.02;
/// A sympathetic segment's distance changes over this long (plan 5: a
/// dragged string slews its coupling delay, never jumps).
const SEGMENT_SLEW_S: f64 = 0.02;
/// DC blocker corner on [`Engine::process`]'s output (plan 3).
const DC_BLOCK_HZ: f64 = 15.0;
/// How much of the horizontal bridge motion radiates, and how much of the
/// horizontal node force drives the soundboard. The vertical force pushes
/// the board straight down; the horizontal one acts along it at the top
/// of the bridge, which turns it into a rocking couple on its feet of
/// about (bridge height / foot spacing) x F_h: 0.5-0.75 for violin and
/// guitar bridges, less for a piano's low, long bridge. 0.5, the low end:
/// the review measured late/early 1.63x on a single High Upright A3 and
/// 2.53x on a Rounded 3-string unison in the output with it (both 1.0x
/// and 1.96x without: the secondary's slow decay never reached the body
/// or the directs).
pub const HORIZONTAL_RADIATION: f64 = 0.5;

/// The share of a hammer's force at `x` (its place from the bridge) that
/// the board must not hear. While the felt holds the string, the short
/// stretch between the hammer and the near end is a stiff spring that
/// hands that end the push, (1 - x) of it at the bridge when the hammer
/// sits by the bridge as here. A piano's hammer strikes by the agraffe,
/// so that push lands on the iron frame and the bridge hears only the
/// waves: left in, it was a low board knock 12 dB over the tone in a
/// hard treble note's first 3 ms (the Concert Grand's C7 at v127 peaked
/// 0.85, over the -6 dBFS knee). The strings still feel it (the bridge
/// solve is untouched), so tone and decay don't move; only what the
/// board, the background strings and the directs are driven with loses
/// it. Striking from the far end instead (the physical fix) changed
/// every hammered note's tone, 6-14 dB on the High tier's middle, so it
/// is approximated here, at no cost.
fn strike_relief(x: f64) -> f64 {
    (1.0 - x).clamp(0.0, 1.0)
}
/// A stolen voice's fade reaches -60 dB in this long (plan 4.1).
pub const STEAL_FADE_S: f64 = 0.005;
/// The power saver fades a polarisation or a unison string out over this
/// (-60 dB): ten times a steal's, since the rest of the note sounds on.
pub const DEGRADE_FADE_S: f64 = 0.05;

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
        /// How long the stroke takes to reach its speed and force (s).
        attack: f64,
    },
    /// Eco PASP table bow (waveguide only).
    TableBow {
        force: f64,
        speed: f64,
        friction: FrictionParams,
        attack: f64,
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
    /// Per-string strength factor (hammer/pick velocity unevenness); 0
    /// leaves that string unexcited (una corda), ringing only through the
    /// node.
    pub strength: [f64; MAX_STRINGS],
    /// A string's own parameters (an excited-string slot with its own
    /// Tuning, Stiffness, Damping and Brightness), else `string`'s. The
    /// unison detune applies on top either way.
    pub overrides: [Option<StringParams>; MAX_STRINGS],
    pub exciter: ExciterSpec,
    /// Exciter position, scaled from the bridge.
    pub position: f64,
    /// Share of the exciter's stroke that lies in the second
    /// polarisation's plane (plan 19.16: hammer 0.1, pick Rest 0.2 / Free
    /// 0.55, bow 0). The exciter pushes along the direction (c, s) with
    /// c^2 = 1 - share, s^2 = share, and sees both strings' compliance
    /// along it, so this is the split of the exciter's work between the
    /// two planes (exactly, for two identical strings).
    pub secondary_share: f64,
    /// Whether each string has its second polarisation (plan 23: the High
    /// tier does, Eco doesn't). Without it the share is ignored.
    pub secondary: bool,
    /// The damper object (plan 17B), waveguide strings only.
    pub damper: Option<DamperSpec>,
    /// The nut's termination node (plan 17C; `None`: a rigid nut),
    /// waveguide strings only, on both polarisations.
    pub termination: Option<Termination>,
    /// The fret-buzz barrier (plan 19.13): scaled position from the bridge
    /// and gap (m), under the primary polarisation.
    pub buzz: Option<(f64, f64)>,
    /// The second polarisation's stiffness relative to the primary's (Age's
    /// false beats, plan 4.6 / 19.16).
    pub secondary_stiffness: f64,
    /// How loud the board and the directs hear this note's strings, re
    /// the force they put on the bridge (1: as played). The bridge solve,
    /// and so the strings' own motion, never sees it (`StepOut::heard_lean`).
    pub heard: f64,
}

/// A note's damper: its knobs and where it sits (scaled from the bridge).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DamperSpec {
    pub params: DamperParams,
    pub position: f64,
}

impl NoteSpec {
    fn is_finite(&self) -> bool {
        let p = &self.string;
        [
            p.f0,
            p.tension,
            p.length_a4,
            p.stiffness,
            p.t60,
            p.brightness,
            p.bend_range,
            self.position,
            self.secondary_share,
            self.secondary_stiffness,
            self.heard,
        ]
        .iter()
        .chain(self.detune_cents.iter())
        .chain(self.strength.iter())
        .all(|v| v.is_finite())
            && self.overrides.iter().flatten().all(|p| {
                [
                    p.f0,
                    p.tension,
                    p.length_a4,
                    p.stiffness,
                    p.t60,
                    p.brightness,
                    p.bend_range,
                ]
                .iter()
                .all(|v| v.is_finite())
            })
            && self.damper.is_none_or(|d| {
                let p = d.params;
                [p.mass, p.speed, p.stiffness, p.damping, d.position]
                    .iter()
                    .all(|v| v.is_finite() && *v >= 0.0)
                    && p.mass > 0.0
            })
    }
}

/// Why a note did not start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoteError {
    /// Every voice slot is busy (the instrument steals before this).
    NoFreeVoice,
    /// A non-finite value in the note's parameters.
    Invalid,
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

/// The port an exciter pushing along (c, s) sees, from the two
/// polarisations' own ports.
fn stroke_port(c: f64, s: f64, p1: &ContactPort, p2: &ContactPort) -> ContactPort {
    ContactPort {
        u_free: c * p1.u_free + s * p2.u_free,
        u_now: c * p1.u_now + s * p2.u_now,
        u_prev: c * p1.u_prev + s * p2.u_prev,
        zeta_u: c * c * p1.zeta_u + s * s * p2.zeta_u,
        v_free: c * p1.v_free + s * p2.v_free,
        zeta_v: c * c * p1.zeta_v + s * s * p2.zeta_v,
        centred: p1.centred,
    }
}

struct StringSlot {
    fdtd: FdtdString,
    wave: WaveguideString,
    secondary: WaveguideString,
    model: StringModel,
    spread: Spread,
    exciter: Exciter,
    /// The fret under the primary polarisation, when fretted and buzzing.
    barrier: Option<Barrier>,
    /// The damper's pads on the (primary, secondary) polarisation: a
    /// pressing felt grips the string in both planes, and one contact along
    /// a single direction would leave the other combination ringing.
    damper: [Option<Damper>; 2],
    /// Stroke direction (c, s): primary and secondary components.
    stroke: [f64; 2],
    /// This string's unison detune as a frequency ratio.
    detune: f64,
    port_c: f64,
    /// The main node's displacement along this string's direction when
    /// the note started: the string's end follows the node relative to
    /// it, so joining a node that is already moving doesn't put a kink
    /// (and energy nobody supplied) into a string at rest. A constant
    /// offset does no work.
    bridge_offset: f64,
    port_e: f64,
    /// Exciter work into each polarisation since note-on (J).
    exciter_work: [f64; 2],
    /// The exciter pushed at the previous sample (for contact onsets).
    was_pushing: bool,
    /// Whether the second polarisation runs for this note.
    has_secondary: bool,
    /// Samples left of a power-saver fade (`Engine::fade_secondary`,
    /// `Engine::fade_extra_strings`) of the second polarisation and of
    /// the whole string (0: none).
    secondary_fade: u32,
    slot_fade: u32,
    /// The exciter's force at the last step (N).
    exciter_force: f64,
    /// The share of this string's exciter force the bridge took as a
    /// static push and the board must not hear (`strike_relief`): a
    /// hammer's, 0 for every other exciter.
    relief: f64,
    /// The same for each pad's push (the primary and secondary
    /// polarisation): the share of its force the bridge takes as a static
    /// reaction and the board must not hear.
    damper_relief: [f64; 2],
    /// What the pads took off `StepOut::strike_relief` at the last step
    /// (summed), handed on to `relief_p`/`relief_q` when the voice ends,
    /// as the pads' static load is to the bias.
    damper_now: f64,
    /// `NoteSpec::heard` less 1: the share of this string's ringing force
    /// added to what the board hears.
    heard_lean: f64,
    /// DC blockers on the (primary, secondary) waves reaching the bridge:
    /// a pad's static deflection holds a constant wave there, which is
    /// not ringing.
    ring_dc: [DcBlock; 2],
    active: bool,
}

/// A one-pole DC blocker's state.
#[derive(Clone, Copy, Default)]
struct DcBlock {
    x1: f64,
    y1: f64,
}

impl DcBlock {
    fn step(&mut self, x: f64, r: f64) -> f64 {
        let y = x - self.x1 + r * self.y1;
        self.x1 = x;
        self.y1 = y;
        y
    }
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
            damper: [None; 2],
            barrier: None,
            stroke: [1.0, 0.0],
            detune: 1.0,
            port_c: 0.0,
            bridge_offset: 0.0,
            port_e: 1.0,
            exciter_work: [0.0; 2],
            was_pushing: false,
            has_secondary: true,
            secondary_fade: 0,
            slot_fade: 0,
            exciter_force: 0.0,
            relief: 0.0,
            damper_relief: [0.0; 2],
            damper_now: 0.0,
            heard_lean: 0.0,
            ring_dc: [DcBlock::default(); 2],
            active: false,
        }
    }

    fn primary_energy(&self) -> f64 {
        match self.model {
            StringModel::Fdtd => self.fdtd.energy(),
            StringModel::Waveguide => self.wave.energy(),
        }
    }

    /// Drops the exciter, keeping a bow's solver counters in `into` so
    /// the engine's statistics cover every note, not only sounding ones.
    fn retire_exciter(&mut self, into: &mut BowStats) {
        if let Exciter::Bow(b) = &self.exciter {
            into.add(&b.stats());
        }
        self.exciter = Exciter::None;
    }

    /// The power saver may fade this slot's second polarisation: it runs
    /// and isn't fading already. Even under a striking hammer or a pick
    /// (their contact ends within ms, the fade takes 50); a bow's stroke
    /// has no share in it.
    fn secondary_fadable(&self) -> bool {
        self.active && self.has_secondary && self.secondary_fade == 0 && self.slot_fade == 0
    }

    /// ... or the whole slot (a unison's second or third string), even
    /// under its exciter: it fades with the string and retires with it.
    fn extra_fadable(&self) -> bool {
        self.active && self.slot_fade == 0
    }

    fn secondary_energy(&self) -> f64 {
        if self.has_secondary {
            self.secondary.energy()
        } else {
            0.0
        }
    }

    fn energy(&self) -> f64 {
        self.primary_energy() + self.secondary_energy()
    }
}

/// Counters the plan exposes as readouts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EngineStats {
    pub bow: BowStats,
    /// Per-voice guard trips (the voice faded out over 5 ms, or was cut
    /// if its energy was no longer finite).
    pub runaway_voices: u32,
    /// Per-instance guard trips: a non-finite value reached the shared
    /// bridge and the whole network was reset.
    pub network_resets: u32,
    /// Notes asked for FDTD that the host rate sent to the waveguide.
    pub fdtd_fallbacks: u32,
    /// Runtime parameter changes clamped to what a note's grid allows.
    pub parameter_clamps: u32,
}

/// What one sample of the network produced.
#[derive(Clone, Copy, Debug, Default)]
pub struct StepOut {
    /// Radiating bridge velocity (m/s), as [`Engine::process`] outputs.
    pub velocity: f64,
    /// Force the strings put on the main node, vertical (N).
    pub force: f64,
    /// The same, horizontal (N). The soundboard feels the vertical plus
    /// [`HORIZONTAL_RADIATION`] of this ([`StepOut::board_force`]).
    pub horizontal_force: f64,
    /// The part of [`StepOut::board_force`] that is the retired voices'
    /// static load (`BIAS_RELEASE_S`), as the board feels it (N): it
    /// bends the board but rings nothing, so the background strings are
    /// driven without it.
    pub static_force: f64,
    /// Force on the sympathetic strings' own nodes, summed (N): the other
    /// places they drive the soundboard.
    pub sympathetic_force: f64,
    /// The part of [`StepOut::force`] that is the hammers' static push
    /// through the short end of their strings (N, `strike_relief`): the
    /// board feels the strings without it. Includes the dampers' pushes.
    pub strike_relief: f64,
    /// What the board hears on top of [`StepOut::board_force`] (N): each
    /// string's ringing force at the bridge times its note's
    /// `NoteSpec::heard` less 1, as the board feels it. A gain on what is
    /// heard, outside the bridge solve.
    pub heard_lean: f64,
}

impl StepOut {
    /// The main node's force as the soundboard feels it (N): what drives
    /// the body, the background and the directs.
    #[inline]
    pub fn board_force(&self) -> f64 {
        self.force + HORIZONTAL_RADIATION * self.horizontal_force
    }
}

/// One placed sympathetic string: its waveguide, its node, the segment to
/// the main node, and what it was placed with.
struct Sympathetic {
    string: WaveguideString,
    node: ModalNode,
    segment: Segment,
    spec: SympatheticSpec,
    active: bool,
    /// Samples of fade left before it switches off (0 = not fading).
    fade: u32,
    /// Its node's part in a bridge glide ([`Engine::set_bridge`]): from,
    /// to, and whether it takes part (a string placed during the glide
    /// starts on the new node).
    slew: Option<(ModalNode, ModalNode)>,
}

/// A template or Bridge mobility change glides the nodes over this long
/// (s): per 32-sample guard block, not in one step.
const NODE_SLEW_S: f64 = 0.05;

pub struct Engine {
    config: EngineConfig,
    k: f64,
    /// 1 / (2 k), for the node solves.
    inv_2k: f64,
    /// The main node's glide: (vertical, horizontal) from and to, and the
    /// samples done of `slew_len` (`slew_done == slew_len`: none running).
    slew_from: [ModalNode; 2],
    slew_to: [ModalNode; 2],
    slew_done: usize,
    slew_len: usize,
    vertical: ModalNode,
    horizontal: ModalNode,
    d_primary: [f64; 2],
    d_secondary: [f64; 2],
    strings: Vec<StringSlot>,
    /// The active slots' indices, in order (plan 26: the per-sample loops
    /// walk these, not all 96 slots of ~2.7 KB each).
    active_slots: [u8; MAX_VOICES * MAX_STRINGS],
    active_slot_count: usize,
    /// Bit per voice: fading out (`voice_fade` > 0).
    fading: u32,
    voice_active: [bool; MAX_VOICES],
    voice_released: [bool; MAX_VOICES],
    /// Note-on order, for stealing the oldest voice.
    voice_age: [u64; MAX_VOICES],
    /// Samples of fade left (0 = not fading).
    voice_fade: [u32; MAX_VOICES],
    /// Consecutive guard blocks a damped voice's ringing stayed below
    /// `RUNG_OUT_POWER`.
    quiet_blocks: [u16; MAX_VOICES],
    /// The power (sum of R v^2 over a guard block) each voice's strings
    /// sent into the bridge in the current block, and in its loudest one.
    ring_power: [f64; MAX_VOICES],
    ring_peak: [f64; MAX_VOICES],
    /// The last guard block's ringing power per voice (W): how loud each
    /// voice is now, for stealing the quietest.
    ring_level: [f64; MAX_VOICES],
    /// Retired voices' static bridge load, per node direction: `bias_p`
    /// decays exponentially, `bias_q` follows it (the force applied), so
    /// the release starts with zero slope.
    bias_p: [f64; 2],
    bias_q: [f64; 2],
    bias_a: f64,
    /// Bit per voice: an exciter started pushing this sample.
    onsets: u32,
    sympathetic: Vec<Sympathetic>,
    dc_x1: f64,
    dc_y1: f64,
    dc_r: f64,
    /// Retired voices' pad relief, let go like the bias (`bias_p`).
    relief_p: f64,
    relief_q: f64,
    /// Note-on order (voice ages); only `reset` restarts it.
    note_counter: u64,
    /// Seeds the per-note RNGs; restarts on `reset` and `reseed` (a
    /// transport start), so a render from there is reproducible.
    seed_counter: u64,
    guard_phase: usize,
    guards: [RunawayGuard; MAX_VOICES],
    stats: EngineStats,
}

impl Engine {
    /// Allocates everything for the configuration's maxima; nothing
    /// after this allocates.
    pub fn new(config: EngineConfig) -> Self {
        let f_int = config.sample_rate;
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
        let placeholder = SympatheticSpec {
            string: crate::defaults::init_string(220.0),
            distance_m: 0.3,
            coupling: 1.0,
        };
        let sympathetic = (0..SYMPATHETIC_SLOTS)
            .map(|_| Sympathetic {
                string: WaveguideString::new(f_int),
                node: ModalNode::default(),
                segment: Segment::new(MAX_SEGMENT_M, f_int),
                spec: placeholder,
                active: false,
                fade: 0,
                slew: None,
            })
            .collect();
        let mut engine = Self {
            k: 1.0 / f_int,
            inv_2k: 0.5 * f_int,
            slew_from: [vertical, horizontal],
            slew_to: [vertical, horizontal],
            slew_done: 0,
            slew_len: 0,
            vertical,
            horizontal,
            d_primary: [theta.cos(), theta.sin()],
            d_secondary: [-theta.sin(), theta.cos()],
            strings: (0..MAX_VOICES * MAX_STRINGS)
                .map(|_| StringSlot::new(f_int))
                .collect(),
            active_slots: [0; MAX_VOICES * MAX_STRINGS],
            active_slot_count: 0,
            fading: 0,
            voice_active: [false; MAX_VOICES],
            voice_released: [false; MAX_VOICES],
            voice_age: [0; MAX_VOICES],
            voice_fade: [0; MAX_VOICES],
            quiet_blocks: [0; MAX_VOICES],
            ring_power: [0.0; MAX_VOICES],
            ring_peak: [0.0; MAX_VOICES],
            ring_level: [0.0; MAX_VOICES],
            bias_p: [0.0; 2],
            bias_q: [0.0; 2],
            bias_a: (-1.0 / (BIAS_RELEASE_S * config.sample_rate)).exp(),
            onsets: 0,
            sympathetic,
            dc_x1: 0.0,
            dc_y1: 0.0,
            dc_r: (-2.0 * std::f64::consts::PI * DC_BLOCK_HZ / config.sample_rate).exp(),
            relief_p: 0.0,
            relief_q: 0.0,
            note_counter: 0,
            seed_counter: 0,
            guard_phase: 0,
            guards: [RunawayGuard::default(); MAX_VOICES],
            stats: EngineStats::default(),
            config,
        };
        if let Some(s) = config.sympathetic {
            engine.set_sympathetic(0, Some(s));
        }
        engine
    }

    fn sympathetic_node(&self, coupling: f64) -> ModalNode {
        let c = &self.config;
        ModalNode::from_spec(
            &c.template.node_spec(),
            &c.scale,
            c.bridge_mobility * coupling,
            1.0,
            c.sample_rate,
        )
    }

    /// The segments' impedance, matched to the modal impedance scale
    /// (ratio x R_s at A4).
    fn segment_impedance(&self) -> f64 {
        let c = &self.config;
        c.template.node_spec().ratio / c.bridge_mobility * c.scale.impedance_at(440.0)
    }

    /// Places, updates or removes sympathetic string `i` (plan 6.1). A new
    /// one starts at rest, tuned to `spec`; an existing one keeps ringing:
    /// its loss follows `spec`'s Damping and Brightness, its node the
    /// Coupling (state kept), its segment the distance (slewed over 20 ms).
    /// Its pitch moves only through [`Engine::set_sympathetic_pitch`].
    /// Removing one fades it out over 20 ms. Never allocates.
    pub fn set_sympathetic(&mut self, i: usize, spec: Option<SympatheticSpec>) {
        if i >= MAX_SYMPATHETIC {
            return;
        }
        let f_int = self.config.sample_rate;
        let r_seg = self.segment_impedance();
        match spec {
            Some(spec) if !self.sympathetic[i].active || self.sympathetic[i].fade > 0 => {
                let node = self.sympathetic_node(spec.coupling);
                let sym = &mut self.sympathetic[i];
                sym.string.configure(&spec.string, SYMPATHETIC_JUNCTION);
                sym.node = node;
                sym.segment.configure(spec.distance_m, r_seg, f_int);
                sym.spec = spec;
                sym.active = true;
                sym.fade = 0;
                sym.slew = None;
            }
            Some(spec) => {
                let old = self.sympathetic[i].spec;
                if spec.coupling != old.coupling {
                    let node = self.sympathetic_node(spec.coupling);
                    let sym = &mut self.sympathetic[i];
                    match &mut sym.slew {
                        // Mid-glide: the glide lands on the new coupling.
                        Some((_, to)) => *to = node,
                        None => sym.node.rebuild_keeping_state(node),
                    }
                }
                let sym = &mut self.sympathetic[i];
                if spec.string.t60 != old.string.t60
                    || spec.string.brightness != old.string.brightness
                {
                    sym.string.set_loss(&spec.string.loss());
                }
                if spec.distance_m != old.distance_m {
                    sym.segment.slew_to(spec.distance_m, SEGMENT_SLEW_S, f_int);
                }
                sym.spec = SympatheticSpec {
                    string: StringParams {
                        f0: old.string.f0,
                        stiffness: old.string.stiffness,
                        ..spec.string
                    },
                    ..spec
                };
            }
            None => {
                let sym = &mut self.sympathetic[i];
                if sym.active && sym.fade == 0 {
                    let samples = (SYMPATHETIC_FADE_S * f_int).ceil().max(1.0);
                    sym.string.set_fade(1e-3f64.powf(1.0 / samples));
                    sym.fade = samples as u32;
                }
            }
        }
    }

    /// Retunes sympathetic string `i` to `ratio` times the pitch it was
    /// placed at (a Follow or Root glide, per sub-block). `true` if the
    /// ratio had to be clamped (counted in `parameter_clamps`).
    pub fn set_sympathetic_pitch(&mut self, i: usize, ratio: f64) -> bool {
        let clamped = match self.sympathetic.get_mut(i).filter(|_| i < MAX_SYMPATHETIC) {
            Some(sym) if sym.active => sym.string.set_pitch_ratio(ratio),
            _ => false,
        };
        self.stats.parameter_clamps += u32::from(clamped);
        clamped
    }

    /// Re-places sympathetic string `i` at `spec` (review R1: a retune the
    /// string's nut-side read can't reach): the string that was there
    /// moves to its twin slot and fades out over `SYMPATHETIC_FADE_S`,
    /// keeping its node and segment, while a new one starts at rest on the
    /// new pitch and fills from the bridge. A twin still fading from the
    /// last re-placement would be cut: callers wait for it
    /// ([`Engine::sympathetic_twin_fading`]).
    pub fn replace_sympathetic(&mut self, i: usize, spec: SympatheticSpec) {
        if i >= MAX_SYMPATHETIC {
            return;
        }
        let twin = i + MAX_SYMPATHETIC;
        if self.sympathetic[i].active && self.sympathetic[i].fade == 0 {
            self.sympathetic.swap(i, twin);
            let samples = (SYMPATHETIC_FADE_S * self.config.sample_rate)
                .ceil()
                .max(1.0);
            let old = &mut self.sympathetic[twin];
            old.string.set_fade(1e-3f64.powf(1.0 / samples));
            old.fade = samples as u32;
        }
        self.sympathetic[i].active = false;
        self.set_sympathetic(i, Some(spec));
    }

    /// Whether sympathetic string `i`'s twin slot still holds the string
    /// its last re-placement is fading out (a re-placement now would cut
    /// it).
    pub fn sympathetic_twin_fading(&self, i: usize) -> bool {
        i < MAX_SYMPATHETIC && self.sympathetic[i + MAX_SYMPATHETIC].fade > 0
    }

    /// Whether sympathetic string `i` is placed (and not fading out).
    pub fn sympathetic_active(&self, i: usize) -> bool {
        self.sympathetic
            .get(i)
            .is_some_and(|s| s.active && s.fade == 0)
    }

    /// The pitch sympathetic string `i` was placed at (Hz).
    pub fn sympathetic_base_f0(&self, i: usize) -> Option<f64> {
        self.sympathetic
            .get(i)
            .filter(|s| s.active)
            .map(|s| s.spec.string.f0)
    }

    pub fn config(&self) -> &EngineConfig {
        &self.config
    }

    /// Moves the bridge to `template`'s node at `mobility` (the Shape
    /// pill, *Bridge mobility*): the main node and every placed
    /// sympathetic node glide there over [`NODE_SLEW_S`], state kept
    /// ([`ModalNode::blend`]), so a switch under a ringing note is a
    /// glide, not a step. A move during a glide restarts it from where the
    /// nodes are. Coupling segments keep the impedance they were placed
    /// with (any positive impedance is a lossless line); new placements
    /// take the new one. Never allocates.
    pub fn set_bridge(&mut self, template: Template, mobility: f64) {
        let mobility = mobility.max(1e-6);
        if template == self.config.template && mobility == self.config.bridge_mobility {
            return;
        }
        self.config.template = template;
        self.config.bridge_mobility = mobility;
        let c = self.config;
        let spec = template.node_spec();
        let f_int = c.sample_rate;
        self.slew_from = [self.vertical, self.horizontal];
        self.slew_to = [
            ModalNode::from_spec(&spec, &c.scale, mobility, 1.0, f_int),
            ModalNode::from_spec(&spec, &c.scale, mobility, c.polarisation_stiffness, f_int),
        ];
        for i in 0..SYMPATHETIC_SLOTS {
            if self.sympathetic[i].active {
                let to = self.sympathetic_node(self.sympathetic[i].spec.coupling);
                let sym = &mut self.sympathetic[i];
                sym.slew = Some((sym.node, to));
            }
        }
        self.slew_done = 0;
        self.slew_len = ((NODE_SLEW_S * f_int) as usize).max(GUARD_BLOCK);
    }

    /// Whether a bridge glide is running.
    pub fn bridge_gliding(&self) -> bool {
        self.slew_done < self.slew_len
    }

    /// Finishes a running bridge glide at once (nothing is sounding to
    /// glide under: the instrument's snap after a reset or on waking).
    pub fn land_bridge(&mut self) {
        if self.slew_done < self.slew_len {
            self.advance_slew(self.slew_len);
        }
    }

    /// One guard block of the bridge glide: every node steps to its blend
    /// at the smoothstep of the glide's progress.
    fn advance_slew(&mut self, samples: usize) {
        self.slew_done = (self.slew_done + samples).min(self.slew_len);
        let x = self.slew_done as f64 / self.slew_len as f64;
        let t = x * x * (3.0 - 2.0 * x);
        let [v0, h0] = self.slew_from;
        let [v1, h1] = self.slew_to;
        self.vertical
            .rebuild_keeping_state(ModalNode::blend(&v0, &v1, t));
        self.horizontal
            .rebuild_keeping_state(ModalNode::blend(&h0, &h1, t));
        let done = self.slew_done >= self.slew_len;
        for sym in self.sympathetic.iter_mut() {
            if let Some((from, to)) = sym.slew {
                sym.node
                    .rebuild_keeping_state(ModalNode::blend(&from, &to, t));
                if done {
                    sym.slew = None;
                }
            }
        }
    }

    /// Starts a note on the first free voice slot. A note asked for on
    /// FDTD whose grid cannot resolve it at this rate plays on the
    /// waveguide (counted in [`EngineStats::fdtd_fallbacks`]).
    pub fn note_on(&mut self, note: &NoteSpec) -> Result<usize, NoteError> {
        if !note.is_finite() {
            return Err(NoteError::Invalid);
        }
        let voice = self
            .voice_active
            .iter()
            .position(|a| !a)
            .ok_or(NoteError::NoFreeVoice)?;
        self.voice_active[voice] = true;
        self.voice_released[voice] = false;
        self.voice_fade[voice] = 0;
        self.quiet_blocks[voice] = 0;
        self.ring_power[voice] = 0.0;
        self.ring_peak[voice] = 0.0;
        self.ring_level[voice] = 0.0;
        self.note_counter += 1;
        self.seed_counter += 1;
        self.voice_age[voice] = self.note_counter;
        let k = self.k;
        let (u_v, _) = self.vertical.displacement();
        let (u_h, _) = self.horizontal.displacement();
        let d = self.d_primary;
        let damper = note.damper;
        let second = damper.map(|d| d.position);
        for s in 0..note.strings.clamp(1, MAX_STRINGS) {
            // A unison's first string carries the second polarisation
            // (plan 19.16), the others don't: their coupled strings already
            // give the note its two-stage decay and beating (Weinreich), and
            // a polarisation on each made a three-string High note cost six
            // waveguides (Bram's play test: the Concert Grand's chords
            // choked on the budget).
            let has_secondary = note.secondary && s == 0;
            let share = if has_secondary {
                note.secondary_share.clamp(0.0, 1.0)
            } else {
                0.0
            };
            let slot = &mut self.strings[voice * MAX_STRINGS + s];
            let mut p = note.overrides[s].unwrap_or(note.string);
            slot.detune = 2f64.powf(note.detune_cents[s] / 1200.0);
            p.f0 *= slot.detune;
            slot.model = note.model;
            if note.model == StringModel::Fdtd {
                match slot.fdtd.configure(&p) {
                    Ok(()) => {
                        slot.bridge_offset = d[0] * u_v + d[1] * u_h;
                        slot.spread = slot.fdtd.spread_at(note.position);
                    }
                    Err(_) => {
                        slot.model = StringModel::Waveguide;
                        self.stats.fdtd_fallbacks += 1;
                    }
                }
            }
            let buzz = note.buzz.filter(|_| slot.model == StringModel::Waveguide);
            if slot.model == StringModel::Waveguide {
                slot.wave.configure_contacts(
                    &p,
                    note.position,
                    second,
                    buzz.map(|b| b.0),
                    note.termination,
                );
            }
            slot.barrier = buzz
                .filter(|_| slot.wave.port(Contact::Third).is_some())
                .map(|b| Barrier::new(b.1));
            slot.has_secondary = has_secondary;
            if has_secondary {
                let q = StringParams {
                    stiffness: p.stiffness * note.secondary_stiffness.max(0.0),
                    ..p
                };
                let termination = note
                    .termination
                    .filter(|_| slot.model == StringModel::Waveguide);
                slot.secondary
                    .configure_contacts(&q, note.position, second, None, termination);
                // The second polarisation shares its exciter's stroke, so
                // its junction steps the way the primary's point does.
                slot.secondary
                    .set_centred_contact(slot.model == StringModel::Fdtd);
            }
            let strength = note.strength[s];
            let seed = ((voice * MAX_STRINGS + s) as u64) << 32 | self.seed_counter;
            slot.retire_exciter(&mut self.stats.bow);
            let exciter = if strength > 0.0 {
                note.exciter
            } else {
                ExciterSpec::None
            };
            slot.exciter = match exciter {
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
                    attack,
                } => Exciter::Bow(
                    ElastoPlasticBow::new(force, speed, friction, p.wave_impedance(), p.f0, seed)
                        .with_attack(attack),
                ),
                ExciterSpec::TableBow {
                    force,
                    speed,
                    friction,
                    attack,
                } => Exciter::TableBow(TableBow::new(force, speed, friction).with_attack(attack)),
                ExciterSpec::None => Exciter::None,
            };
            slot.stroke = [(1.0 - share).sqrt(), share.sqrt()];
            slot.heard_lean = note.heard - 1.0;
            slot.relief = match exciter {
                ExciterSpec::Hammer(_) | ExciterSpec::CommutedHammer(_) => {
                    let x = if slot.model == StringModel::Waveguide {
                        slot.wave.junction_position()
                    } else {
                        note.position
                    };
                    let along = slot.stroke[0]
                        + if has_secondary {
                            HORIZONTAL_RADIATION * slot.stroke[1]
                        } else {
                            0.0
                        };
                    strike_relief(x) * along
                }
                _ => 0.0,
            };
            // The damper (waveguide strings: FDTD is spike-only) grips both
            // polarisations: a pad per plane, the same felt.
            let pad = damper
                .filter(|_| slot.model == StringModel::Waveguide)
                .map(|d| Damper::new(&d.params));
            slot.damper = [pad, pad.filter(|_| has_secondary)];
            // Like the hammer's: the pad's push on the string reaches the
            // bridge as a static reaction, a board knock at every
            // key-off; the string's own damping is untouched.
            slot.damper_now = 0.0;
            let pad_relief = strike_relief(slot.wave.second_position());
            slot.damper_relief = [
                pad.map_or(0.0, |_| pad_relief),
                if has_secondary && pad.is_some() {
                    pad_relief * HORIZONTAL_RADIATION
                } else {
                    0.0
                },
            ];
            slot.exciter_work = [0.0; 2];
            slot.was_pushing = false;
            slot.exciter_force = 0.0;
            slot.ring_dc = [DcBlock::default(); 2];
            slot.secondary_fade = 0;
            slot.slot_fade = 0;
            slot.active = true;
        }
        self.refresh_active_slots();
        // The strings start at rest: zero stored energy.
        self.guards[voice].reset(0.0);
        Ok(voice)
    }

    /// Lifts a voice's bows; picks and hammers ring on. The voice is
    /// retired once it has rung out.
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

    /// Changes a held bow's force and speed, reached over 10 ms.
    pub fn set_bow(&mut self, voice: usize, force: f64, speed: f64) {
        for slot in self.voice_slots_mut(voice) {
            match &mut slot.exciter {
                Exciter::Bow(b) => b.set_target(force, speed),
                Exciter::TableBow(b) => b.set_target(force, speed),
                _ => {}
            }
        }
    }

    /// Runtime string parameters for a held voice (call once per 32-sample
    /// sub-block with interpolated values, plan 3). `p[s]` is string s's
    /// nominal string; each string keeps its own unison detune. FDTD
    /// strings take pitch, stiffness and loss (clamped to their grid);
    /// waveguide strings take loss here (their pitch moves through
    /// [`Engine::set_voice_pitch`], a fractional read of their fixed
    /// loop). The change in stored energy the new coefficients imply
    /// is booked as parameter work, so the guard stays exact.
    pub fn set_voice_string(&mut self, voice: usize, p: &[StringParams; MAX_STRINGS]) {
        let mut clamps = 0;
        let range = voice * MAX_STRINGS..(voice + 1) * MAX_STRINGS;
        let mut work = 0.0;
        for (slot, p) in self.strings[range]
            .iter_mut()
            .zip(p)
            .filter(|(s, _)| s.active)
        {
            let loss = p.loss();
            match slot.model {
                StringModel::Fdtd => {
                    let before = slot.fdtd.energy();
                    let q = StringParams {
                        f0: p.f0 * slot.detune,
                        ..*p
                    };
                    clamps += u32::from(slot.fdtd.set_physical(&q));
                    work += slot.fdtd.energy() - before;
                }
                StringModel::Waveguide => work += slot.wave.set_loss_booked(&loss),
            }
            if slot.has_secondary {
                work += slot.secondary.set_loss_booked(&loss);
            }
        }
        self.guards[voice].add_work(work);
        self.stats.parameter_clamps += clamps;
    }

    /// Retunes a held voice to `ratio` times its note-on pitch (bend,
    /// vibrato, Tuning; call per 32-sample sub-block, plan 3). Waveguide
    /// strings, both polarisations, change their nut-side delay; each
    /// string keeps its unison detune. The change in stored energy is
    /// booked as parameter work. A ratio a string can't reach (an upward
    /// bend past its nut side) clamps and counts in `parameter_clamps`.
    /// FDTD strings (spike-only, plan 23) are left as they are.
    pub fn set_voice_pitch(&mut self, voice: usize, ratio: f64) {
        let range = voice * MAX_STRINGS..(voice + 1) * MAX_STRINGS;
        let mut work = 0.0;
        let mut clamps = 0;
        for slot in self.strings[range].iter_mut().filter(|s| s.active) {
            if slot.model != StringModel::Waveguide {
                continue;
            }
            let (clamped, delta) = slot.wave.set_pitch_ratio_booked(ratio);
            clamps += u32::from(clamped);
            work += delta;
            if slot.has_secondary {
                work += slot.secondary.set_pitch_ratio_booked(ratio).1;
            }
        }
        self.guards[voice].add_work(work);
        self.stats.parameter_clamps += clamps;
    }

    /// Starts a stolen voice's passive fade (-60 dB over
    /// [`STEAL_FADE_S`]); its exciters stop at once and the slot frees
    /// itself when the fade ends.
    pub fn fade_voice(&mut self, voice: usize) {
        if !self.voice_active[voice] || self.voice_fade[voice] > 0 {
            return;
        }
        let samples = (STEAL_FADE_S * self.config.sample_rate).ceil().max(1.0);
        let rho = 1e-3f64.powf(1.0 / samples);
        self.voice_fade[voice] = samples as u32;
        self.fading |= 1 << voice;
        self.voice_released[voice] = true;
        for slot in &mut self.strings[voice * MAX_STRINGS..(voice + 1) * MAX_STRINGS] {
            if !slot.active {
                continue;
            }
            slot.retire_exciter(&mut self.stats.bow);
            slot.fdtd.set_fade(rho);
            slot.wave.set_fade(rho);
            slot.secondary.set_fade(rho);
        }
    }

    /// The power saver's first rung: fades the voice's second
    /// polarisation out over [`DEGRADE_FADE_S`] (-60 dB, no click), after
    /// which it stops running. Whether it started.
    pub fn fade_secondary(&mut self, voice: usize) -> bool {
        if !self.can_fade_secondary(voice) {
            return false;
        }
        let (samples, rho) = self.degrade_fade();
        let mut started = false;
        for slot in &mut self.strings[voice * MAX_STRINGS..(voice + 1) * MAX_STRINGS] {
            if slot.secondary_fadable() {
                slot.secondary.set_fade(rho);
                slot.secondary_fade = samples;
                started = true;
            }
        }
        started
    }

    /// The power saver's second rung: fades every string of the voice but
    /// its first out over [`DEGRADE_FADE_S`], after which they leave the
    /// network (a unison collapsed to one string). Whether it started.
    pub fn fade_extra_strings(&mut self, voice: usize) -> bool {
        if !self.can_fade_extra_strings(voice) {
            return false;
        }
        let (samples, rho) = self.degrade_fade();
        let mut started = false;
        for slot in &mut self.strings[voice * MAX_STRINGS + 1..(voice + 1) * MAX_STRINGS] {
            if slot.extra_fadable() {
                slot.wave.set_fade(rho);
                slot.fdtd.set_fade(rho);
                if slot.has_secondary {
                    slot.secondary.set_fade(rho);
                }
                slot.slot_fade = samples;
                started = true;
            }
        }
        started
    }

    /// Whether `fade_secondary` would start on the voice.
    pub fn can_fade_secondary(&self, voice: usize) -> bool {
        self.voice_active[voice]
            && self.voice_fade[voice] == 0
            && self
                .voice_slots(voice)
                .iter()
                .any(StringSlot::secondary_fadable)
    }

    /// Whether `fade_extra_strings` would start on the voice.
    pub fn can_fade_extra_strings(&self, voice: usize) -> bool {
        self.voice_active[voice]
            && self.voice_fade[voice] == 0
            && self.voice_slots(voice)[1..]
                .iter()
                .any(StringSlot::extra_fadable)
    }

    fn voice_slots(&self, voice: usize) -> &[StringSlot] {
        &self.strings[voice * MAX_STRINGS..(voice + 1) * MAX_STRINGS]
    }

    /// The voice's sounding strings, not counting ones fading out
    /// (`fade_extra_strings`), and whether its second polarisation runs
    /// on (`fade_secondary`).
    pub fn voice_shape(&self, voice: usize) -> (usize, bool) {
        let slots = &self.strings[voice * MAX_STRINGS..(voice + 1) * MAX_STRINGS];
        let live = slots.iter().filter(|s| s.active && s.slot_fade == 0);
        let strings = live.clone().count();
        let secondary = slots
            .iter()
            .any(|s| s.active && s.has_secondary && s.secondary_fade == 0 && s.slot_fade == 0);
        (strings, secondary)
    }

    fn degrade_fade(&self) -> (u32, f64) {
        let samples = (DEGRADE_FADE_S * self.config.sample_rate).ceil().max(1.0);
        (samples as u32, 1e-3f64.powf(1.0 / samples))
    }

    /// Ends the power saver's fades due by this guard block: a faded
    /// polarisation or string leaves, its static load (a pad's
    /// deflection; the ringing is 60 dB down) moving to the node's bias as
    /// a rung-out voice's does (`retire_rung_out`).
    fn finish_degrades(&mut self, voice: usize) {
        let (dp, dq) = (self.d_primary, self.d_secondary);
        let mut changed = false;
        for slot in &mut self.strings[voice * MAX_STRINGS..(voice + 1) * MAX_STRINGS] {
            if !slot.active {
                continue;
            }
            let mut bias = [0.0; 2];
            let mut add = |d: [f64; 2], f: f64| {
                for (b, di) in bias.iter_mut().zip(d) {
                    *b += di * f;
                }
            };
            if slot.secondary_fade > 0 {
                slot.secondary_fade = slot.secondary_fade.saturating_sub(GUARD_BLOCK as u32);
                if slot.secondary_fade == 0 && slot.slot_fade == 0 {
                    add(dq, 2.0 * slot.secondary.impedance() * slot.ring_dc[1].x1);
                    slot.has_secondary = false;
                    slot.damper[1] = None;
                    slot.stroke = [1.0, 0.0];
                }
            }
            if slot.slot_fade > 0 {
                slot.slot_fade = slot.slot_fade.saturating_sub(GUARD_BLOCK as u32);
                if slot.slot_fade == 0 {
                    if slot.model == StringModel::Waveguide {
                        add(dp, 2.0 * slot.wave.impedance() * slot.ring_dc[0].x1);
                        if slot.has_secondary {
                            add(dq, 2.0 * slot.secondary.impedance() * slot.ring_dc[1].x1);
                        }
                    }
                    self.relief_p += slot.damper_now;
                    self.relief_q += slot.damper_now;
                    slot.damper_now = 0.0;
                    slot.secondary_fade = 0;
                    slot.retire_exciter(&mut self.stats.bow);
                    slot.active = false;
                    changed = true;
                }
            }
            for (i, b) in bias.into_iter().enumerate() {
                self.bias_p[i] += b;
                self.bias_q[i] += b;
            }
        }
        if changed {
            self.refresh_active_slots();
        }
    }

    /// Drops the voice's dampers onto its strings (note-off, plan 17B).
    pub fn press_damper(&mut self, voice: usize) {
        for slot in self.voice_slots_mut(voice) {
            for d in slot.damper.iter_mut().flatten() {
                d.press();
            }
        }
    }

    /// Frees a rung-out released voice without a sound: its strings' force
    /// on the bridge (2 R v of their incoming waves; with the ringing 80 dB
    /// down that is a pad's static load, or ~0 undamped) moves to the
    /// node's bias, which
    /// lets go slowly. The incoming wave itself, not a low-passed estimate:
    /// the estimate's lag left a step at -88 dB re the note's peak.
    fn retire_rung_out(&mut self, voice: usize) {
        let (dp, dq) = (self.d_primary, self.d_secondary);
        for slot in &self.strings[voice * MAX_STRINGS..(voice + 1) * MAX_STRINGS] {
            if !slot.active || slot.model != StringModel::Waveguide {
                continue;
            }
            let mut add = |d: [f64; 2], f: f64| {
                for (i, di) in d.into_iter().enumerate() {
                    self.bias_p[i] += di * f;
                    self.bias_q[i] += di * f;
                }
            };
            add(dp, 2.0 * slot.wave.impedance() * slot.ring_dc[0].x1);
            if slot.has_secondary {
                add(dq, 2.0 * slot.secondary.impedance() * slot.ring_dc[1].x1);
            }
            self.relief_p += slot.damper_now;
            self.relief_q += slot.damper_now;
        }
        self.kill_voice(voice);
    }

    /// Slaps against the fret so far, over the voice's strings (fret buzz,
    /// plan 19.13).
    pub fn buzz_contacts(&self, voice: usize) -> u32 {
        self.strings[voice * MAX_STRINGS..(voice + 1) * MAX_STRINGS]
            .iter()
            .filter(|s| s.active)
            .filter_map(|s| s.barrier.map(|b| b.contacts()))
            .sum()
    }

    /// Whether the voice's damper is down on its string.
    pub fn damper_pressed(&self, voice: usize) -> bool {
        self.strings[voice * MAX_STRINGS].damper[0].is_some_and(|d| d.is_pressed())
    }

    /// Frees a voice at once (no fade): a non-finite guard trip or a
    /// hard steal.
    pub fn kill_voice(&mut self, voice: usize) {
        for s in &mut self.strings[voice * MAX_STRINGS..(voice + 1) * MAX_STRINGS] {
            s.active = false;
            s.retire_exciter(&mut self.stats.bow);
        }
        self.voice_active[voice] = false;
        self.voice_fade[voice] = 0;
        self.fading &= !(1 << voice);
        self.refresh_active_slots();
    }

    fn refresh_active_slots(&mut self) {
        let mut n = 0;
        for (i, slot) in self.strings.iter().enumerate() {
            if slot.active {
                self.active_slots[n] = i as u8;
                n += 1;
            }
        }
        self.active_slot_count = n;
    }

    /// No voice sounds and no sympathetic string is fading out: what is
    /// left is the network's own ringing (plan 26's instance sleep).
    pub fn is_idle(&self) -> bool {
        self.active_slot_count == 0 && self.sympathetic.iter().all(|s| s.fade == 0)
    }

    /// Zeroes the network's state — nodes, sympathetic strings, segments,
    /// the retired voices' bias — keeping every voice and placement; for
    /// an idle engine the instrument puts to sleep.
    pub fn silence(&mut self) {
        // Re-placing resets each sympathetic string to the pitch it was
        // placed at; a glide may have moved it since (review: after every
        // pause a string rang at its placed pitch, not its target).
        let ratios: [f64; MAX_SYMPATHETIC] =
            std::array::from_fn(|i| self.sympathetic[i].string.pitch_ratio());
        self.reset_state();
        for (i, ratio) in ratios.into_iter().enumerate() {
            if self.sympathetic[i].active && ratio != 1.0 {
                self.set_sympathetic_pitch(i, ratio);
            }
        }
    }

    pub fn voice_active(&self, voice: usize) -> bool {
        self.voice_active[voice]
    }

    pub fn voice_fading(&self, voice: usize) -> bool {
        self.voice_fade[voice] > 0
    }

    pub fn voice_released(&self, voice: usize) -> bool {
        self.voice_released[voice]
    }

    /// How loud a voice rings now: the power its strings sent into the
    /// bridge over the last guard block (W, summed over the block).
    pub fn voice_ring_power(&self, voice: usize) -> f64 {
        self.ring_level[voice]
    }

    /// Note-on order of a voice (higher = newer).
    pub fn voice_age(&self, voice: usize) -> u64 {
        self.voice_age[voice]
    }

    /// Model the voice's first string actually runs on.
    pub fn voice_model(&self, voice: usize) -> StringModel {
        self.strings[voice * MAX_STRINGS].model
    }

    /// FDTD grid points of the voice's active strings (0 for waveguides),
    /// for pricing it (`cost.rs`).
    pub fn voice_points(&self, voice: usize) -> usize {
        self.strings[voice * MAX_STRINGS..(voice + 1) * MAX_STRINGS]
            .iter()
            .filter(|s| s.active && s.model == StringModel::Fdtd)
            .map(|s| s.fdtd.points())
            .sum()
    }

    /// Voices whose exciter first touched the string this sample (bit
    /// per voice), for the Mechanics layer; cleared by every step.
    pub fn onsets(&self) -> u32 {
        self.onsets
    }

    /// The force the voice's first exciter put on its string at the last
    /// step (N, along its stroke).
    pub fn exciter_force(&self, voice: usize) -> f64 {
        self.strings[voice * MAX_STRINGS].exciter_force
    }

    /// Exciter work since note-on into the voice's (primary, secondary)
    /// polarisations (J).
    pub fn exciter_work(&self, voice: usize) -> (f64, f64) {
        self.strings[voice * MAX_STRINGS..(voice + 1) * MAX_STRINGS]
            .iter()
            .filter(|s| s.active)
            .fold((0.0, 0.0), |(a, b), s| {
                (a + s.exciter_work[0], b + s.exciter_work[1])
            })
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
        let mut stats = self.stats;
        for s in &self.strings {
            if let Exciter::Bow(b) = &s.exciter {
                stats.bow.add(&b.stats());
            }
        }
        stats.runaway_voices = self.guards.iter().map(|g| g.trips()).sum();
        stats
    }

    /// Total discrete energy of every string, node and segment (J).
    pub fn total_energy(&self) -> f64 {
        let strings: f64 = self
            .strings
            .iter()
            .filter(|s| s.active)
            .map(|s| s.energy())
            .sum();
        let sym: f64 = self
            .sympathetic
            .iter()
            .filter(|s| s.active)
            .map(|s| s.string.energy() + s.node.energy() + s.segment.energy(self.k))
            .sum();
        strings + self.vertical.energy() + self.horizontal.energy() + sym
    }

    /// Energies per part, for the second-polarisation test: (primary
    /// strings, secondary strings).
    pub fn polarisation_energies(&self) -> (f64, f64) {
        self.strings
            .iter()
            .filter(|s| s.active)
            .fold((0.0, 0.0), |(a, b), s| {
                (a + s.primary_energy(), b + s.secondary_energy())
            })
    }

    /// Renders `out.len()` samples of the bridge's radiating velocity
    /// (DC-blocked).
    pub fn process(&mut self, out: &mut [f32]) {
        for o in out.iter_mut() {
            let x = self.step().velocity;
            let y = x - self.dc_x1 + self.dc_r * self.dc_y1;
            self.dc_x1 = x;
            self.dc_y1 = y;
            *o = y as f32;
        }
        self.end_block();
    }

    /// Block-end housekeeping (plan 3): flushes the nodes' state below
    /// 1e-30 so a host without FTZ never meets denormals there.
    pub fn end_block(&mut self) {
        self.vertical.flush_denormals();
        self.horizontal.flush_denormals();
        for sym in self.sympathetic.iter_mut().filter(|s| s.active) {
            sym.node.flush_denormals();
        }
    }

    /// Test hook: poisons one of the voice's strings with a NaN.
    #[doc(hidden)]
    pub fn corrupt_voice(&mut self, voice: usize) {
        if let Some(slot) = self.voice_slots_mut(voice).next() {
            match slot.model {
                StringModel::Fdtd => slot.fdtd.corrupt(),
                StringModel::Waveguide => slot.wave.apply_force(f64::NAN),
            }
        }
    }

    /// Test hook: a finite force no exciter accounts for, so the voice's
    /// energy balance fails at the next guard check.
    #[doc(hidden)]
    pub fn kick_voice(&mut self, voice: usize, force: f64) {
        if let Some(slot) = self.voice_slots_mut(voice).next() {
            match slot.model {
                StringModel::Fdtd => {
                    let spread = slot.spread;
                    slot.fdtd.apply_force(&spread, force);
                }
                StringModel::Waveguide => slot.wave.apply_force(force),
            }
        }
    }

    /// Everything back to rest, as after `new` (a host's `reset`). Never
    /// allocates.
    pub fn reset(&mut self) {
        self.reset_state();
        // Nothing of what played before carries into the next render: the
        // guards' balances and the retirement bookkeeping start over (the
        // trip counters are readouts and stay).
        for guard in &mut self.guards {
            guard.reset(0.0);
        }
        self.quiet_blocks = [0; MAX_VOICES];
        self.ring_power = [0.0; MAX_VOICES];
        self.ring_peak = [0.0; MAX_VOICES];
        self.ring_level = [0.0; MAX_VOICES];
        self.note_counter = 0;
        self.seed_counter = 0;
        self.guard_phase = 0;
    }

    /// Restarts the note seeds without touching the sound (a transport
    /// start, plan 3): notes from here draw the same noise as they did
    /// from the last start.
    pub fn reseed(&mut self) {
        self.seed_counter = 0;
    }

    /// The per-instance guard's action: every voice, node and the
    /// sympathetic string back to rest, counted.
    fn reset_network(&mut self) {
        self.reset_state();
        self.stats.network_resets += 1;
    }

    fn reset_state(&mut self) {
        for v in 0..MAX_VOICES {
            self.kill_voice(v);
        }
        // A bridge glide lands at once: nothing rings to glide under.
        if self.slew_done < self.slew_len {
            self.slew_done = self.slew_len;
            [self.vertical, self.horizontal] = self.slew_to;
        }
        self.vertical.reset();
        self.horizontal.reset();
        let f_int = self.config.sample_rate;
        for sym in self.sympathetic.iter_mut() {
            if let Some((_, to)) = sym.slew.take() {
                sym.node = to;
            }
            if sym.fade > 0 {
                sym.active = false;
                sym.fade = 0;
            }
            if sym.active {
                sym.string.configure(&sym.spec.string, SYMPATHETIC_JUNCTION);
                sym.node.reset();
                let r = sym.segment.impedance();
                sym.segment.configure(sym.spec.distance_m, r, f_int);
            }
        }
        self.dc_x1 = 0.0;
        self.dc_y1 = 0.0;
        self.bias_p = [0.0; 2];
        self.bias_q = [0.0; 2];
        self.relief_p = 0.0;
        self.relief_q = 0.0;
        self.onsets = 0;
    }

    /// One sample of the whole network.
    pub fn step(&mut self) -> StepOut {
        let k = self.k;
        let inv_2k = self.inv_2k;
        self.onsets = 0;
        let (a_v, b_v) = self.vertical.predict();
        let (a_h, b_h) = self.horizontal.predict();
        // displacement() holds (n, n-1); port velocities are centred on n.
        let u_prev = [
            self.vertical.displacement().1,
            self.horizontal.displacement().1,
        ];
        let mut ports = PortSums::default();
        let (dp, dq) = (self.d_primary, self.d_secondary);
        let mut relief = 0.0;

        let (active, count) = (self.active_slots, self.active_slot_count);
        for &i in &active[..count] {
            let i = i as usize;
            let slot = &mut self.strings[i];
            let voice = i / MAX_STRINGS;
            let guard = &mut self.guards[voice];
            let p1 = match slot.model {
                StringModel::Fdtd => {
                    slot.fdtd.compute_free();
                    slot.fdtd.contact_port(&slot.spread)
                }
                StringModel::Waveguide => {
                    slot.wave.begin();
                    guard.add_work(slot.wave.take_interp_work());
                    slot.wave.contact_port()
                }
            };
            if slot.has_secondary {
                slot.secondary.begin();
                guard.add_work(slot.secondary.take_interp_work());
            }
            let [c, s] = slot.stroke;
            let (f, v1, v2) = if s == 0.0 {
                let f = slot.exciter.step(&p1, k);
                (f, p1.v_free + p1.zeta_v * f, 0.0)
            } else {
                let p2 = slot.secondary.contact_port();
                let f = slot.exciter.step(&stroke_port(c, s, &p1, &p2), k);
                (
                    f,
                    p1.v_free + p1.zeta_v * c * f,
                    p2.v_free + p2.zeta_v * s * f,
                )
            };
            let pushing = f != 0.0;
            if pushing && !slot.was_pushing {
                self.onsets |= 1 << voice;
            }
            slot.was_pushing = pushing;
            slot.exciter_force = f;
            relief += slot.relief * f;
            if pushing {
                let w = [k * c * f * v1, k * s * f * v2];
                slot.exciter_work[0] += w[0];
                slot.exciter_work[1] += w[1];
                guard.add_work(w[0] + w[1]);
                if s != 0.0 {
                    slot.secondary.apply_force(s * f);
                }
            }
            slot.damper_now = 0.0;
            // The dampers, at their own junction: independent of the exciter
            // within the sample (the waves between them take >= 1 sample).
            // The pad presses down: the string feels -f.
            if let (Some(damper), Some(q)) = (&mut slot.damper[0], slot.wave.second_port()) {
                let f = damper.step(&q, k);
                let c = -slot.damper_relief[0] * f;
                relief += c;
                slot.damper_now += c;
                if f != 0.0 {
                    guard.add_work(-k * f * (q.v_free - q.zeta_v * f));
                    slot.wave.apply_second_force(-f);
                }
            }
            if let (Some(barrier), Some(q)) = (&mut slot.barrier, slot.wave.port(Contact::Third)) {
                // The fret pushes the string back up.
                let f = barrier.step(&q, k);
                if f != 0.0 {
                    guard.add_work(k * f * (q.v_free + q.zeta_v * f));
                    slot.wave.apply(Contact::Third, f);
                }
            }
            if let (Some(damper), Some(q)) = (&mut slot.damper[1], slot.secondary.second_port()) {
                let f = damper.step(&q, k);
                let c = -slot.damper_relief[1] * f;
                relief += c;
                slot.damper_now += c;
                if f != 0.0 {
                    guard.add_work(-k * f * (q.v_free - q.zeta_v * f));
                    slot.secondary.apply_second_force(-f);
                }
            }
            match slot.model {
                StringModel::Fdtd => {
                    if pushing {
                        slot.fdtd.apply_force(&slot.spread, c * f);
                    }
                    let (pc, e) = slot.fdtd.port();
                    slot.port_c = pc;
                    slot.port_e = e;
                    ports.add_fdtd(pc + slot.bridge_offset, e, dp);
                }
                StringModel::Waveguide => {
                    slot.wave.apply_force(c * f);
                    ports.add_wave(
                        slot.wave.bridge_incoming(),
                        slot.wave.impedance(),
                        dp,
                        u_prev,
                        inv_2k,
                    );
                }
            }
            if slot.has_secondary {
                ports.add_wave(
                    slot.secondary.bridge_incoming(),
                    slot.secondary.impedance(),
                    dq,
                    u_prev,
                    inv_2k,
                );
            }
        }

        let mut seg_in = [(0.0, 0.0); SYMPATHETIC_SLOTS];
        for (sym, seg_in) in self.sympathetic.iter_mut().zip(&mut seg_in) {
            if sym.active {
                *seg_in = sym.segment.begin();
                sym.string.begin();
                ports.add_wave(seg_in.0, sym.segment.impedance(), VERTICAL, u_prev, inv_2k);
            }
        }

        ports.add_force(self.bias_q);
        let static_force = self.bias_q[0] + HORIZONTAL_RADIATION * self.bias_q[1];
        for i in 0..2 {
            self.bias_p[i] *= self.bias_a;
            self.bias_q[i] = self.bias_a * self.bias_q[i] + (1.0 - self.bias_a) * self.bias_p[i];
        }
        // The retired pads' load is static like the bias: the units fed
        // without the static force must not see its relief either.
        let retired_relief = self.relief_q;
        relief += retired_relief;
        self.relief_p *= self.bias_a;
        self.relief_q = self.bias_a * self.relief_q + (1.0 - self.bias_a) * self.relief_p;
        let (u, force) = ports.solve([a_v, a_h], [b_v, b_h]);
        if !(u[0].is_finite()
            && u[1].is_finite()
            && force[0].is_finite()
            && force[1].is_finite()
            && relief.is_finite())
        {
            // Per-instance guard (plan 5): a non-finite value would reach
            // every voice through the shared node.
            self.reset_network();
            return StepOut::default();
        }
        self.vertical.commit(force[0]);
        self.horizontal.commit(force[1]);
        let v_primary = bridge::port_velocity(dp, u, u_prev, inv_2k);
        let v_secondary = bridge::port_velocity(dq, u, u_prev, inv_2k);
        // A port's force as the board feels it (`StepOut::board_force`).
        let board_p = dp[0] + HORIZONTAL_RADIATION * dp[1];
        let board_q = dq[0] + HORIZONTAL_RADIATION * dq[1];
        let mut heard = 0.0;

        for &i in &active[..count] {
            let i = i as usize;
            let slot = &mut self.strings[i];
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
                    let ac = slot.ring_dc[0].step(v_in, self.dc_r);
                    self.ring_power[i / MAX_STRINGS] += r * ac * ac;
                    if slot.heard_lean != 0.0 {
                        heard += slot.heard_lean * r * (2.0 * ac - v_primary) * board_p;
                    }
                    slot.wave.finish(v_primary);
                }
            }
            if slot.has_secondary {
                let v_in = slot.secondary.bridge_incoming();
                let r = slot.secondary.impedance();
                guard.add_work(-k * r * (2.0 * v_in - v_secondary) * v_secondary);
                let ac = slot.ring_dc[1].step(v_in, self.dc_r);
                self.ring_power[i / MAX_STRINGS] += r * ac * ac;
                if slot.heard_lean != 0.0 {
                    heard += slot.heard_lean * r * (2.0 * ac - v_secondary) * board_q;
                }
                slot.secondary.finish(v_secondary);
            }
        }

        let (mut sym_velocity, mut sym_force) = (0.0, 0.0);
        let v_main = bridge::port_velocity(VERTICAL, u, u_prev, inv_2k);
        for (sym, seg_in) in self.sympathetic.iter_mut().zip(seg_in) {
            if !sym.active {
                continue;
            }
            let (a, b) = sym.node.predict();
            let (_, node_prev) = sym.node.displacement();
            let mut sp = ScalarPorts::default();
            sp.add_wave(
                sym.string.bridge_incoming(),
                sym.string.impedance(),
                node_prev,
                inv_2k,
            );
            sp.add_wave(seg_in.1, sym.segment.impedance(), node_prev, inv_2k);
            let (un, fn_) = sp.solve(a, b);
            sym.node.commit(fn_);
            let v_far = (un - node_prev) * inv_2k;
            sym.string.finish(v_far);
            sym.segment.finish(v_main, v_far);
            sym_velocity += v_far;
            sym_force += fn_;
            if sym.fade > 0 {
                sym.fade -= 1;
                if sym.fade == 0 {
                    // Faded out: the string and its node leave the network.
                    sym.active = false;
                }
            }
        }

        let mut fading = self.fading;
        while fading != 0 {
            let v = fading.trailing_zeros() as usize;
            fading &= fading - 1;
            self.voice_fade[v] -= 1;
            if self.voice_fade[v] == 0 {
                self.kill_voice(v);
            }
        }

        self.guard_phase += 1;
        if self.guard_phase >= GUARD_BLOCK {
            self.guard_phase = 0;
            self.check_guards();
            if self.slew_done < self.slew_len {
                self.advance_slew(GUARD_BLOCK);
            }
        }

        StepOut {
            velocity: self.vertical.velocity()
                + HORIZONTAL_RADIATION * self.horizontal.velocity()
                + sym_velocity,
            force: force[0],
            horizontal_force: force[1],
            static_force: static_force - retired_relief,
            sympathetic_force: sym_force,
            strike_relief: relief,
            heard_lean: heard,
        }
    }

    fn check_guards(&mut self) {
        for voice in 0..MAX_VOICES {
            if !self.voice_active[voice] {
                continue;
            }
            self.finish_degrades(voice);
            let slots = &self.strings[voice * MAX_STRINGS..(voice + 1) * MAX_STRINGS];
            let stored: f64 = slots.iter().filter(|s| s.active).map(|s| s.energy()).sum();
            let exciting = slots.iter().any(|s| s.active && s.exciter.is_active());
            // A fading voice is being scaled down on purpose (and ends in
            // a few ms): only non-finite energy counts there.
            let tripped = if self.voice_fade[voice] > 0 {
                !stored.is_finite()
            } else {
                self.guards[voice].check(stored)
            };
            let ring = std::mem::take(&mut self.ring_power[voice]);
            self.ring_peak[voice] = self.ring_peak[voice].max(ring);
            self.ring_level[voice] = ring;
            let quiet = ring <= RUNG_OUT_POWER * self.ring_peak[voice];
            self.quiet_blocks[voice] = if quiet {
                self.quiet_blocks[voice].saturating_add(1)
            } else {
                0
            };
            // A trip fades the voice out over the steal fade (plan 5); a
            // non-finite one can't be faded and is cut, as is a released
            // voice that has rung out. A released one (damped or not) has
            // rung out once its ringing is 80 dB down; a pad's static load
            // on the bridge then moves to the node's bias
            // (`retire_rung_out`).
            let released = self.voice_released[voice] && !exciting;
            let rung_out = released && stored < SILENCE_J;
            let settled = released
                && self.voice_fade[voice] == 0
                && self.quiet_blocks[voice] >= SETTLED_BLOCKS;
            if tripped && stored.is_finite() {
                self.fade_voice(voice);
            } else if tripped || rung_out {
                self.kill_voice(voice);
            } else if settled {
                self.retire_rung_out(voice);
            }
        }
    }
}

const VERTICAL: [f64; 2] = [1.0, 0.0];
