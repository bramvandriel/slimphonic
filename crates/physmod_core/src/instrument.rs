//! The playable instrument: voices on the waveguide engine (plan 23: the
//! spike's engine C; FDTD stays spike-only) played by a pick, a finger, a
//! hammer or a bow — the physical exciters with both string polarisations on the
//! High tier, the cheap ones without the second polarisation on Eco — all
//! on the cabinet template's two-way main node, the one-way modal body
//! driven by the node's force, each exciter's Mechanics layer and one
//! fixed close mic. What a plugin needs: `activate`, timed note and
//! parameter events, block `process` into two channels.
//!
//! Real-time rules: `activate` allocates everything; nothing after it
//! does (test 13). Deterministic from `activate` (test 8): voice RNGs are
//! seeded from (voice slot, note counter), and the counter restarts on
//! `activate` and on a transport start.
//!
//! Parameters are targets; physical values follow them per 32-sample
//! sub-block (plan 3), and the scheme coefficients are recomputed from
//! those, never interpolated. What a held note takes live: Damping and
//! Brightness (a loss-filter redesign, retuned so the pitch stays),
//! Output, the bow knobs, and pitch: Tuning, the channel
//! bend and vibrato retune the loop through its nut-side fractional read
//! (`WaveguideString::set_pitch_ratio`). Stiffness, the other exciter
//! knobs and Dynamics apply from the next note: the dispersion chain and
//! the exciter are set at note-on, and so is the damper (plan 17B), a pad
//! on each polarisation dropped on note-off unless Sustain holds it.

use crate::background::{self, BackgroundBank};
use crate::body::Body;
use crate::bridge::Template;
use crate::cost;
use crate::creak::{self, Creak};
use crate::defaults;
use crate::engine::{
    DamperSpec, Engine, EngineConfig, EngineStats, ExciterSpec, NoteError, NoteSpec, StringModel,
    SympatheticSpec, MAX_STRINGS, MAX_SYMPATHETIC, MAX_VOICES,
};
use crate::exciters::bow::FrictionParams;
use crate::exciters::damper::DamperParams;
use crate::exciters::hammer::{HammerParams, HammerRest};
use crate::exciters::plectrum::PlectrumParams;
use crate::fdtd_string::StringParams;
use crate::mechanics::{self, BowNoise, Knock, Scrape, Thump};
use crate::mics::{self, CloseMic};
use crate::params::{self, kv, sym, ParamValues};
use crate::playability::{self, BowModel};
use crate::rattle::{Rattle, CLINK_LISTEN};
use crate::residual::{self, ResidualKey, ResidualTable};
use crate::sympathetic::{self, Glide};
use crate::units;
use crate::waveguide_string::Termination;
use crate::xorshift::XorShift64Star;

/// The *Termination* presets (plan 17C): a fingertip (flesh: a soft
/// spring, some mass, lossy) and, fretted, a fret's stiff spring under
/// it. Scaled with each note's string (review R2: one 4 g / 3e5 N/m node
/// for every note put its resonance at 1.4 kHz, under the treble's
/// notes: -60 cents at D6 and the T60 collapsed above A5): the springs in
/// units of the string's own T / L, the node's resonance a fixed multiple
/// of the note, the flesh's loss in units of the string's impedance, so
/// every note sees the same termination relative to itself. Calibrated
/// to the old values at A3 (4 g, 3e5 N/m, 3 kg/s).
const STOP_STIFFNESS_TL: f64 = 285.0;
const FRET_STIFFNESS_TL: f64 = 2_850.0;
const STOP_RESONANCE_F0: f64 = 6.26;
const FLESH_RESISTANCE_R: f64 = 1.25;
/// Where the fret that buzzes sits (a fraction of the string from the
/// bridge): one fret short of the stopping fret at the nut end, 1 -
/// 2^(-1/12) = 5.6 % of the string toward the bridge (review R9: it sat at
/// 0.85, ~2.8 frets). At the default 0.3 mm gap E2 still slaps once at
/// v127 and never at v30 (test 32), as at 0.85.
const BUZZ_POSITION: f64 = 0.944;
/// *Age* (plan 4.6): the largest unison drift of an excited string and of
/// a sympathetic or background one (cents), how much it dulls and
/// shortens the strings, and the false beats' stiffness jitter (above Age
/// 0.5).
const AGE_DRIFT_CENTS: f64 = 15.0;
const AGE_OTHER_DRIFT_CENTS: f64 = 8.0;
const AGE_DULLING: f64 = 0.4;
const AGE_SHORTENING: f64 = 0.25;
const AGE_JITTER: f64 = 0.2;

/// A fixed number in -1..1 for (key, slot, what): Age's per-key drift is
/// the same on every render (plan 4.6: seeded from the note and string,
/// not the note-on counter).
pub fn age_draw(key: i64, slot: usize, what: u64) -> f64 {
    let mut x = (key as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (slot as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F)
        ^ what.wrapping_mul(0x1656_67B1_9E37_79F9);
    x ^= x >> 31;
    x = x.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x ^= x >> 29;
    (x >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0
}

/// A sympathetic string whose excited string is being played (Strings
/// voice mode) is held quiet: it rings this long.
const MUTED_SYMPATHETIC_T60_S: f64 = 0.05;
/// A sympathetic string never comes nearer the played note than one
/// segment sample allows (plan 5: 8 cm at 48 kHz).
const MIN_COUPLING_M: f64 = 0.08;

/// *Bow grip* at 1 raises the bristles' corner by this many f0 at the
/// top of the force window. 3 until phase 4 unit 2's more mobile Rounded
/// node, where 3 f0 tipped the top of the knob into a louder, 11.6-cent
/// flat regime at 0.08 m/s (A3); 2 plays the knob within +2.9 / -0.8
/// cents there.
const BOW_GRIP_SPAN: f64 = 2.0;

/// Output trim (dB) per tier (Eco, High) and exciter (Pick, Finger,
/// Hammer, Bow), so the Init note (A3, v100) of every exciter is as loud
/// as the pick's on the same tier: BS.1770 loudness over its first
/// 400 ms (Bram #13; `tests/loudness.rs`). Eco's pick keeps its -2 dB
/// against High's (it peaked 2 dB hotter). The exciters had been left at
/// whatever level their physics gave: Eco's finger 5.0 LU and bow 4.4 LU
/// under its pick, High's finger 3.3 LU over. Eco's bow stops 0.5 LU
/// short: its loudest v127 stroke (C#6 at 6.5 cm) then peaks -3.5 dBFS,
/// under the single-voice ceiling.
const OUTPUT_TRIM_DB: [[f64; 4]; 2] = [
    [-2.0, -2.0 + 5.0, -2.0 + 1.4, -2.0 + 3.9],
    [0.0, -3.3, -1.1, -1.2],
];

/// The bow's nearest point to the bridge (a fraction of the string), its
/// home (the Init bowing point) and how far above that point's force
/// window a stroke may press anywhere (Bram #10).
const BOW_MIN_BETA: f64 = 0.05;
const BOW_HOME_BETA: f64 = 0.25;
const BOW_FORCE_CEILING: f64 = 3.0;
/// Below this bowing point the bow slows in proportion, on High by the
/// square root of it (see `bow_force_speed`).
const BOW_QUIET_BELOW: f64 = 0.2;
/// Above this the Eco table bow slows as 1/sqrt(f0) (C5; see
/// `bow_force_speed`).
const TABLE_BOW_TREBLE_HZ: f64 = 523.25;
const BOW_QUIET_HIGH: f64 = 0.5;
/// The table bow slows faster than in proportion: its near-bridge stroke
/// grows peakier (brighter) as well as louder, and at the loudness-matched
/// level (Bram #13) proportional slowing put a v127 Eco C6 at 3 cm over
/// -3 dBFS.
const BOW_QUIET_ECO: f64 = 1.5;

/// The governor's time constant, and the range of its load factor: it
/// tracks a 7x clock swing (plan 26) without one preempted block
/// (a page fault, the OS) throwing it far.
const GOVERNOR_S: f64 = 0.2;
const LOAD_RANGE: (f64, f64) = (0.5, 8.0);
/// The governor learns only from blocks priced at this share of the
/// budget or more.
const GOVERN_MIN_SHARE: f64 = 0.25;
/// Held voices are shed once the measured load passes the budget by this.
const OVERLOAD_MARGIN: f64 = 1.25;
/// A placed sympathetic string glides to targets within this ratio of
/// the pitch it was placed at; past it, it is re-placed (review R1).
const SYM_REACH: (f64, f64) = (0.5, 1.8);
/// A background pitch move retunes the bank over this many sub-blocks.
const BG_RETUNE_SUB_BLOCKS: usize = 8;
/// The pedal thump's peak force into the body (N) at the default
/// Mechanics: -30 dB re the Init note (measured, test
/// `the_pedal_thumps_quietly`).
const PEDAL_THUMP_N: f64 = 0.067;
/// Most notes sounding at once (plan 4.1); the engine's other slots hold
/// stolen voices while they fade.
pub const POLYPHONY: usize = 16;
/// Parameter smoothing grain (plan 3).
pub const SUB_BLOCK: usize = 32;
/// Timed events one `process` call can hold; more are dropped (counted).
pub const EVENT_CAPACITY: usize = 1024;
/// Physical parameters follow a knob over about this long.
const SMOOTHING_S: f64 = 0.02;
/// The channel bend follows its wheel over about this long.
const BEND_SMOOTHING_S: f64 = 0.005;
/// The pick's or finger's stroke into the second polarisation (plan 19.16,
/// the *Stroke* pill): Rest, toward the soundboard, or Free.
const REST_STROKE_SHARE: f64 = 0.2;
const FREE_STROKE_SHARE: f64 = 0.55;
/// A hammer's share (plan 19.16: 90/10), jittered +-5 % per key.
const HAMMER_SHARE: f64 = 0.1;
const HAMMER_SHARE_JITTER: f64 = 0.05;
/// "Unit excitation": MIDI velocity 100 (plan 4.2).
const REFERENCE_VELOCITY: f64 = 100.0 / 127.0;
/// Mechanics sends (plan 4.5: mostly to the mic, a little into the body;
/// the hammer's knock at -12 dB into the body, the scrape lower).
const MECHANICS_TO_MIC: f64 = 2.0;
const SCRAPE_TO_BODY: f64 = 0.25;
const KNOCK_TO_BODY: f64 = 0.5;
/// Scrape peak at Mechanics 1, relative to the pick's release force.
const SCRAPE_FORCE_RATIO: f64 = 0.5;
/// A fingertip's rub is softer and longer than a nail's scrape.
const FINGER_SCRAPE_RATIO: f64 = 0.15;
const FINGER_SCRAPE_S: f64 = 0.008;
/// Knock peak at Mechanics 1, relative to the hammer's peak force. The
/// knock is a 1 ms click: at the 0.05 it had, it sat ~38 dB under the
/// pick's scrape at full Mechanics and the hammer had no Mechanics layer
/// to hear (Bram #3); at 1 it sits ~12 dB under the scrape.
const KNOCK_FORCE_RATIO: f64 = 1.0;
/// The Mechanics layers' trim (dB) per tier (Eco, High) and exciter
/// (Pick, Finger, Hammer, Bow), so the knob sets the same ratio of layer
/// to string on each: the layer alone at its loudest 100 ms against the
/// string's first 400 ms, BS.1770 (Bram #14, `tests/mechanics_level.rs`),
/// matched to the pick's. Before, at Mechanics 0.5, re the string: Eco
/// Pick -21.2, Finger -27.2, Hammer -35.8, Bow -14.8 LU (the hair noise
/// runs all stroke); High Pick -19.4, Finger -33.8, Hammer -36.6, Bow
/// -29.8 LU.
const MECHANICS_TRIM_DB: [[f64; 4]; 2] = [[0.0, 6.0, 14.6, -6.4], [0.0, 14.4, 17.2, 10.4]];
/// Bow-hair noise at Mechanics 1, relative to the bow's normal force at
/// its bow speed of slip.
const BOW_HAIR_RATIO: f64 = 0.02;
/// A hammer's strike speed across the velocity range, 0.2..6 m/s at full
/// Dynamics (plan 4.3), log.
const HAMMER_SPEED_SPAN: f64 = 30.0;
/// The macros' fixed bundles (plan 13): each Key/Vel slider's value per
/// unit of its macro while attached, by pair (`params::kv`). *Dynamics*
/// drives the Vel sliders: a harder note digs deeper with a stiffer pick,
/// strikes with harder felt, bows harder, a little faster and nearer the
/// bridge (and every exciter touches a little nearer it), and rings
/// brighter (Bram's phase-1 note, plan 18: velocity should brighten, not
/// only louden). The bow's lean on force stays inside the pitch-capped
/// window (`bow_force_speed`).
/// Every share stays <= 1, so the sliders never clip below full Dynamics;
/// the pairs' decade spans carry the strength (`params::KEY_VEL_PAIRS`).
/// *Key follow* drives the Key sliders: higher notes die sooner and a
/// little darker.
const DYNAMICS_BUNDLE: [f64; kv::COUNT] = [
    1.0,  // protrusion
    1.0,  // pick stiffness
    0.0,  // hammer mass
    1.0,  // hardness
    1.0,  // bow force
    0.6,  // bow speed
    -0.5, // position (toward the bridge)
    0.0,  // damper mass
    0.0,  // damper position
    0.0,  // damping
    1.0,  // brightness
];
const KEY_FOLLOW_BUNDLE: [f64; kv::COUNT] = [
    0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, -1.0, // damping
    -0.5, // brightness
];

/// What an attached Key/Vel slider `id` reads with the macros at
/// `dynamics` and `key_follow` (`None` for any other id). Pure, so the
/// plugin's main thread can show the value the audio thread uses.
pub fn macro_share(id: u32, dynamics: f64, key_follow: f64) -> Option<f64> {
    let (pair, vel) = params::key_vel(id)?;
    let share = if vel {
        DYNAMICS_BUNDLE[pair] * dynamics
    } else {
        KEY_FOLLOW_BUNDLE[pair] * key_follow
    };
    Some(share.clamp(-1.0, 1.0))
}

/// The damper pad's Release knob range (plan 17B): the soft end scaled by
/// up to 20x in mass and speed.
const DAMPER_SOFT_MASS_KG: f64 = 0.002;
const DAMPER_SOFT_SPEED: f64 = 0.05;
const DAMPER_RELEASE_SPAN: f64 = 20.0;
/// Body output per unit of the body bank's velocity sum; with it the
/// body reads at unit level. Calibrated on the Init patch at A3, v100
/// (tests/instrument.rs, `init_patch_sits_at_the_init_level`).
const BODY_TO_OUTPUT: f64 = 150.0;
/// Bridge force (N) to the same unit level as the body, before the mic's
/// -12 dB direct gain; calibrated the same way.
const FORCE_TO_OUTPUT: f64 = 1.75;
/// Overall gain that puts the Init patch's A3 at v100 at -12 dBFS peak
/// before `OUTPUT_HEADROOM_DB`.
const OUTPUT_CALIBRATION: f64 = 0.0666;
/// Headroom (dB) under the output stage's knee, so the soft ceiling is a
/// rarely touched safety net and not part of the normal sound (Bram
/// 2026-10-05: about 9 dB less overall, a quieter Violin only). The
/// loudest single v127 note on any tier, Shape, exciter and position
/// but the Violin's reached +2.7 dBFS before it (Eco Rounded hammer at
/// 17.5 cm, G3; `tests/loudness.rs`'s `diag_headroom_survey`), so this
/// puts every such note at least 0.3 dB under the -6 dBFS knee; the
/// Violin's wolf (+8.1) takes `body::VIOLIN_LEVEL_DB` too. The Init A3
/// at v100 sits at -12 + this dBFS. Only loud chords reach the ceiling.
pub const OUTPUT_HEADROOM_DB: f64 = -9.0;
/// The Init patch's A3 at v100, peak dBFS (plan 18's -12, less the
/// headroom); the level tests hold every exciter and Shape to it (the
/// Violin less its `body::VIOLIN_LEVEL_DB`).
pub const INIT_PEAK_DBFS: f64 = -12.0 + OUTPUT_HEADROOM_DB;

/// The *Exciter* pill: what plays the string.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExciterKind {
    #[default]
    Pick,
    Finger,
    Hammer,
    Bow,
}

impl ExciterKind {
    /// From the *Exciter* parameter's value (`params::EXCITER_LABELS`).
    pub fn from_param(value: f64) -> Self {
        match value.round() as i64 {
            1 => Self::Finger,
            2 => Self::Hammer,
            3 => Self::Bow,
            _ => Self::Pick,
        }
    }

    /// The two knob ids the pane's Play row shows for this exciter.
    pub fn knobs(self) -> [u32; 2] {
        match self {
            Self::Pick => [params::PROTRUSION, params::PICK_STIFFNESS],
            Self::Finger => [params::FINGER_DEPTH, params::FINGER_STIFFNESS],
            Self::Hammer => [params::HARDNESS, params::HAMMER_MASS],
            Self::Bow => [params::BOW_FORCE, params::BOW_SPEED],
        }
    }
}

/// What a note needs beside its `NoteSpec`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NoteExtras {
    pub kind: ExciterKind,
    /// This note's Key/Vel factors on the Brightness and Damping knobs,
    /// so a held note follows the knobs.
    pub brightness_factor: f64,
    pub damping_factor: f64,
    /// The force scale (N) its Mechanics layer is sized from: the pick's
    /// release force, the hammer's peak force, the bow's normal force.
    pub mechanics_force: f64,
    /// A bowed note's Key/Vel factors on the *Bow speed* and *Bow force*
    /// knobs, so a held bow follows the knobs.
    pub bow_speed_factor: f64,
    pub bow_force_factor: f64,
    /// The excited-string object the note plays on (Strings voice mode;
    /// 0 in Poly, where it plays them all).
    pub slot: usize,
    /// Where the note sits along the bridge line, from the A4 spot (m,
    /// *Key spread*).
    pub bridge_x: f64,
}

/// One note's vibrato (plan 17F): the Error knob's per-note deviation of
/// rate, depth and delay (drawn at note-on), its phase and age.
#[derive(Clone, Copy, Debug)]
struct Vibrato {
    phase: f64,
    age: f64,
    rate: f64,
    depth: f64,
    delay: f64,
}

impl Default for Vibrato {
    fn default() -> Self {
        Self {
            phase: 0.0,
            age: 0.0,
            rate: 1.0,
            depth: 1.0,
            delay: 1.0,
        }
    }
}

/// The Error knob at 1 deviates rate, depth and delay by up to this.
const VIB_ERROR_SPAN: f64 = 0.25;

impl Vibrato {
    fn new(error: f64, seed: u64) -> Self {
        let mut rng = XorShift64Star::new(seed);
        let mut deviate = || 1.0 + VIB_ERROR_SPAN * error * rng.next_bipolar();
        Self {
            rate: deviate(),
            depth: deviate(),
            delay: deviate(),
            ..Self::default()
        }
    }

    /// Advances `dt` seconds; the pitch offset (cents) for a vibrato of
    /// `rate` Hz and `depth` cents peak that starts `delay` s after the
    /// note and reaches full depth `attack` s later.
    fn step(&mut self, dt: f64, rate: f64, depth: f64, delay: f64, attack: f64) -> f64 {
        use std::f64::consts::TAU;
        self.age += dt;
        let since = self.age - delay * self.delay;
        let envelope = if since <= 0.0 {
            0.0
        } else if attack <= 0.0 {
            1.0
        } else {
            (since / attack).min(1.0)
        };
        self.phase = (self.phase + TAU * rate * self.rate * dt) % TAU;
        depth * self.depth * envelope * self.phase.sin()
    }
}

/// A fretless fingertip's landing (Bram #4, *Seek*): the note starts
/// `cents` off and slides onto the pitch like a second-order step
/// response with one ~20 % overshoot, settled (2 %) after `settle` s.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Seek {
    pub cents: f64,
    pub settle: f64,
}

/// The Seek slide's damping ratio: exp(-pi z / sqrt(1 - z^2)) = 0.2.
const SEEK_DAMPING: f64 = 0.456;
/// A seek settles within this range, drawn per note.
const SEEK_SETTLE_S: (f64, f64) = (0.06, 0.15);
/// Past this the offset is below 1e-6 of where it started: exactly 0.
const SEEK_END_S: f64 = 0.5;

impl Seek {
    /// A note's landing for a Seek knob of `range` cents, from its seed.
    pub fn draw(range: f64, seed: u64) -> Self {
        let mut rng = XorShift64Star::new(seed ^ 0x5eec_5eec);
        let cents = range * rng.next_bipolar();
        let u = 0.5 * (rng.next_bipolar() + 1.0);
        Self {
            cents,
            settle: SEEK_SETTLE_S.0 + u * (SEEK_SETTLE_S.1 - SEEK_SETTLE_S.0),
        }
    }

    /// The offset (cents) `t` s after note-on.
    pub fn offset(&self, t: f64) -> f64 {
        if self.cents == 0.0 || t >= SEEK_END_S {
            return 0.0;
        }
        let a = 4.0 / self.settle;
        let wn = a / SEEK_DAMPING;
        let wd = wn * (1.0 - SEEK_DAMPING * SEEK_DAMPING).sqrt();
        let (s, c) = (wd * t).sin_cos();
        self.cents * (-a * t).exp() * (c + a / wd * s)
    }
}

/// Which sounding notes a note-off or choke addresses (CLAP's rule: each
/// `None` is a wildcard, `-1` on the wire).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NoteMatch {
    pub key: Option<u8>,
    pub channel: Option<i16>,
    pub note_id: Option<i32>,
}

impl NoteMatch {
    /// Every note on `key`, whatever its channel and id.
    pub fn key(key: u8) -> Self {
        Self {
            key: Some(key),
            ..Self::default()
        }
    }

    /// Every note.
    pub fn all() -> Self {
        Self::default()
    }

    fn matches(&self, v: &Voice) -> bool {
        v.key.is_some()
            && self.key.is_none_or(|k| v.key == Some(k))
            && self.channel.is_none_or(|c| v.channel == c)
            && self.note_id.is_none_or(|id| v.note_id == Some(id))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Event {
    NoteOn {
        key: u8,
        channel: i16,
        note_id: Option<i32>,
        velocity: f64,
    },
    NoteOff(NoteMatch),
    Choke(NoteMatch),
    Param {
        id: u32,
        value: f64,
    },
    Reseed,
    /// Channel pitch bend, -1..1 of the Bend range.
    PitchBend(f64),
    /// Mod wheel, 0..1.
    ModWheel(f64),
    /// The sustain pedal, down or up.
    SustainPedal(bool),
    /// The una corda pedal (CC67), down or up.
    UnaCorda(bool),
}

#[derive(Clone, Copy, Debug)]
struct Timed {
    frame: u32,
    seq: u32,
    event: Event,
}

/// What the plugin shows (plan 12's readouts).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Readouts {
    pub voices: usize,
    /// How many voices of the current patch fit the budget at this host
    /// rate (1..=POLYPHONY): what "n of" means in the panel.
    pub voice_cap: usize,
    pub budget_used_ns: f64,
    pub budget_ns: f64,
    pub engine: EngineStats,
    pub events_dropped: u32,
    /// Stolen voices cut short because every spare slot was still fading
    /// (a pile-up of more than POLYPHONY note-ons within 5 ms).
    pub hard_cuts: u32,
    /// Held voices the governor faded out under a sustained overload.
    pub overload_steals: u32,
    /// Rattle strikes per second (plan 7's readout): a 1 s moving average.
    pub rattle_impacts_per_s: f64,
}

/// Per-voice state the instrument keeps beside the engine's.
#[derive(Clone, Copy, Debug)]
struct Voice {
    key: Option<u8>,
    channel: i16,
    note_id: Option<i32>,
    cost_ns: f64,
    /// Each excited string's nominal parameters at note-on (slot 0 first).
    string: [StringParams; MAX_STRINGS],
    extras: NoteExtras,
    /// Where the exciter plays, as a fraction of the string (the bow's beta).
    position: f64,
    /// The Tuning knob when the note started (its pitch already has it).
    tuning_on: f64,
    vibrato: Vibrato,
    /// The fretless fingertip's landing and the time since note-on.
    seek: Seek,
    age: f64,
    /// The pitch ratio last handed to the engine.
    ratio: f64,
    /// Released while sustained: its damper drops when the sustain ends.
    damper_pending: bool,
}

impl Default for Voice {
    fn default() -> Self {
        Self {
            key: None,
            channel: 0,
            note_id: None,
            cost_ns: 0.0,
            string: [defaults::init_string(220.0); MAX_STRINGS],
            extras: NoteExtras::default(),
            position: 0.1,
            tuning_on: 0.0,
            vibrato: Vibrato::default(),
            seek: Seek::default(),
            age: 0.0,
            ratio: 1.0,
            damper_pending: false,
        }
    }
}

pub struct Instrument {
    sample_rate: f64,
    engine: Engine,
    body: Body,
    /// The rattle slots (plan 7): the first `rattles_live` are in play,
    /// each coupled to the body at the (x, y) in `rattle_at`.
    rattles: [Rattle; params::MAX_RATTLES],
    rattles_live: usize,
    rattle_at: [(f64, f64); params::MAX_RATTLES],
    /// The body generation the couplings were computed for.
    rattle_generation: u32,
    /// *Strain*'s creak and the (threshold, resonance) it was set with.
    creak: Creak,
    creak_key: Option<(Option<f64>, f64)>,
    /// Rattle strikes counted into the impacts/s readout so far.
    impacts_seen: u32,
    mic: CloseMic,
    /// The directs' gain at the mic (`mics::DIRECT_GAIN_DB`; a test hook
    /// moves it for the direct-share measurements).
    direct_gain: f64,
    scrapes: [Scrape; MAX_VOICES],
    knocks: [Knock; MAX_VOICES],
    /// Bit per voice: its scrape / knock is sounding.
    scraping: u32,
    knocking: u32,
    bow_noise: [BowNoise; MAX_VOICES],
    /// Asleep (plan 26): nothing sounds, `process` writes silence and
    /// skips everything until an event or a parameter wakes it.
    asleep: bool,
    /// The output's peak since the instance woke.
    peak_since_wake: f64,
    /// The measured-time governor (plan 26 item 8): on in the plugin,
    /// off by default so offline renders stay reproducible. `load` is
    /// the EMA of measured / priced time per sample; the budget stealing
    /// and the cap judge by is divided by it.
    governor: bool,
    /// The governor's clock is `govern` alone (tests), not `process`'s
    /// measured time.
    manual_clock: bool,
    load: f64,
    govern_skip: bool,
    /// Some bowed voice may be sounding (skips the hair-noise loop).
    bowing: bool,
    /// The Bow knobs as last handed to the held bows.
    bow_knobs: [f64; 2],
    /// Smoothed Tuning knob (st), channel bend (-1..1, and its target)
    /// and mod wheel (0..1): what held notes retune to.
    tuning: f64,
    bend: f64,
    bend_target: f64,
    wheel: f64,
    /// The sustain pedal is down.
    pedal: bool,
    /// The una corda pedal is down: a hammer strikes two of three strings.
    una_corda: bool,
    /// Placed sympathetic strings (plan 6.1): each slot's pitch glide and
    /// the spec last handed to the engine.
    sym: [Glide; MAX_SYMPATHETIC],
    sym_applied: [Option<SympatheticSpec>; MAX_SYMPATHETIC],
    /// *Tuned to = Played*: the base pitch (Hz) from the lowest held note,
    /// re-evaluated once `FOLLOW_SETTLE_S` after a note-on or -off.
    follow_base: Option<f64>,
    follow_pending: bool,
    last_note_event: u64,
    /// Samples since `activate`.
    clock: u64,
    /// Times the Played base moved (test 16).
    follow_retunes: u32,
    /// Sympathetic strings re-placed at a new pitch (review R1).
    sym_replacements: u32,
    /// The exciter of the latest note: its output trim applies.
    last_kind: ExciterKind,
    /// The background strings (plan 6.2), the Root they glide to (in
    /// semitones, smoothed) and what they were last tuned with.
    background: BackgroundBank,
    bg_root: f64,
    bg_target: f64,
    bg_rate: f64,
    bg_tuned: Option<(usize, f64, [f64; 7])>,
    bg_decay: Option<[f64; 2]>,
    /// Strings still to retune after the last pitch change, and where the
    /// round-robin retune is (plan 26 item 6: a few per sub-block).
    bg_retune_left: usize,
    bg_cursor: usize,
    /// The Auto-stretch offsets per key (cents) and the stiffness law
    /// they were computed for.
    stretch_table: [f64; background::STRETCH_KEYS],
    stretch_for: Option<(f64, f64)>,
    /// The pedal's thump (plan 19.12).
    thump: Thump,
    /// Where the latest note sits along the bridge (m, *Key spread*): the
    /// sympathetic strings' coupling distance follows it.
    last_x: f64,
    /// Set by `reset`: the next sub-block snaps the smoothers first.
    snap_pending: bool,
    /// Note-ons since `activate` or the last transport start: seeds each
    /// note's vibrato error.
    note_counter: u64,
    /// Key/Vel sliders detached from their macro (plan 19.9), by offset
    /// from `params::KEY_VEL`.
    detached: [bool; 2 * kv::COUNT],
    voices: [Voice; MAX_VOICES],
    params: ParamValues,
    /// Smoothed physical values per excited-string slot: log T60 and
    /// Brightness; and the output gain (linear).
    log_t60: [f64; MAX_STRINGS],
    brightness: [f64; MAX_STRINGS],
    gain: f64,
    /// Output's linear gain, set once per sub-block; `gain` ramps to it.
    gain_target: f64,
    events: Vec<Timed>,
    seq: u32,
    mechanics_counter: u64,
    sub_phase: usize,
    readouts: Readouts,
}

impl Instrument {
    /// An instrument at 48 kHz with the Init patch; call `activate` for
    /// the host's rate.
    pub fn new() -> Self {
        let mut inst = Self::build(48_000.0, ParamValues::default());
        inst.snap_smoothing();
        inst
    }

    fn build(sample_rate: f64, params: ParamValues) -> Self {
        Self {
            sample_rate,
            engine: Engine::new(Self::config_for(sample_rate, &params)),
            body: Body::new(
                sample_rate,
                params::template(&params),
                params::body_shape(&params),
            ),
            rattles: std::array::from_fn(|s| {
                Rattle::new(params::rattle_params(&params, s), sample_rate)
            }),
            rattles_live: 0,
            rattle_at: [(f64::NAN, f64::NAN); params::MAX_RATTLES],
            rattle_generation: 0,
            creak: Creak::new(sample_rate),
            creak_key: None,
            impacts_seen: 0,
            mic: CloseMic::new(sample_rate),
            direct_gain: db_to_gain(mics::DIRECT_GAIN_DB),
            scrapes: [Scrape::new(sample_rate); MAX_VOICES],
            knocks: [Knock::new(sample_rate); MAX_VOICES],
            scraping: 0,
            knocking: 0,
            bow_noise: [BowNoise::new(sample_rate); MAX_VOICES],
            asleep: false,
            peak_since_wake: 0.0,
            governor: false,
            manual_clock: false,
            load: 1.0,
            govern_skip: true,
            bowing: false,
            bow_knobs: [params.get(params::BOW_FORCE), params.get(params::BOW_SPEED)],
            tuning: 0.0,
            bend: 0.0,
            bend_target: 0.0,
            wheel: 0.0,
            pedal: false,
            una_corda: false,
            sym: [Glide::default(); MAX_SYMPATHETIC],
            sym_applied: [None; MAX_SYMPATHETIC],
            follow_base: None,
            follow_pending: false,
            last_note_event: 0,
            clock: 0,
            follow_retunes: 0,
            sym_replacements: 0,
            last_kind: ExciterKind::from_param(params.get(params::EXCITER)),
            background: BackgroundBank::new(sample_rate),
            bg_root: params.get(params::ROOT).round(),
            bg_target: params.get(params::ROOT).round(),
            bg_rate: 0.0,
            bg_tuned: None,
            bg_decay: None,
            bg_retune_left: 0,
            bg_cursor: 0,
            stretch_table: [0.0; background::STRETCH_KEYS],
            stretch_for: None,
            thump: Thump::new(sample_rate),
            last_x: 0.0,
            snap_pending: false,
            note_counter: 0,
            detached: [false; 2 * kv::COUNT],
            voices: [Voice::default(); MAX_VOICES],
            params,
            log_t60: [0.0; MAX_STRINGS],
            brightness: [0.0; MAX_STRINGS],
            gain: 0.0,
            gain_target: 0.0,
            events: Vec::with_capacity(EVENT_CAPACITY),
            seq: 0,
            mechanics_counter: 0,
            sub_phase: 0,
            readouts: Readouts {
                budget_ns: cost::budget_ns(params.get(params::BUDGET), sample_rate),
                ..Readouts::default()
            },
        }
    }

    /// The cabinet template the Shape pill names (plan 7).
    pub fn template(&self) -> Template {
        params::template(&self.params)
    }

    /// The Init patch's engine configuration at `sample_rate` (tests build
    /// bare engines from it).
    pub fn engine_config(sample_rate: f64) -> EngineConfig {
        Self::config_for(sample_rate, &ParamValues::default())
    }

    fn config_for(sample_rate: f64, p: &ParamValues) -> EngineConfig {
        EngineConfig {
            bridge_mobility: p.get(params::BRIDGE_MOBILITY),
            ..EngineConfig::new(sample_rate, params::template(p))
        }
    }

    /// (Re)builds everything for `sample_rate`: the only call that
    /// allocates. Parameters are kept; sound and the note counter restart
    /// (so a render from here is reproducible, test 8). `_max_block` is
    /// accepted for the plugin API: nothing here is sized by it.
    pub fn activate(&mut self, sample_rate: f64, _max_block: usize) {
        let (governor, manual_clock) = (self.governor, self.manual_clock);
        *self = Self::build(sample_rate.max(8_000.0), self.params);
        self.governor = governor;
        self.manual_clock = manual_clock;
        self.snap_smoothing();
        self.readouts.voice_cap = self.voice_cap();
    }

    /// Sets the CPU budget (the *Budget* parameter, clamped to its range)
    /// in ns per host sample at 48 kHz, scaled to the host rate. New notes
    /// steal the oldest voices to stay inside it; one voice always plays.
    pub fn set_budget_ns_at_48k(&mut self, ns: f64) {
        self.params.set(params::BUDGET, ns);
    }

    fn budget_ns(&self) -> f64 {
        cost::budget_ns(self.params.get(params::BUDGET), self.sample_rate)
    }

    /// The budget in cost.rs prices: the real one over the measured load
    /// (1 without the governor).
    fn effective_budget(&self) -> f64 {
        self.budget_ns() / self.load
    }

    /// Turns the measured-time governor on or off (plan 26 item 8). On,
    /// every block's `process` time per sample is compared with what its
    /// voices are priced at, and a slow clock (or a dear patch cost.rs
    /// underprices) shrinks the budget stealing judges by. Its steals
    /// depend on the machine's timing, so a render is no longer
    /// bit-reproducible: the plugin turns it on, offline tests leave it.
    pub fn set_governor(&mut self, on: bool) {
        self.governor = on;
        if !on {
            self.load = 1.0;
        }
    }

    /// Test hook: the governor on, fed only by [`Instrument::govern`] —
    /// `process` measures no real time, so a test's load is exactly what
    /// it feeds, whatever else the machine is doing.
    #[doc(hidden)]
    pub fn set_governor_manual(&mut self) {
        self.governor = true;
        self.manual_clock = true;
    }

    /// The governor's measured / priced load (1 when off).
    pub fn load_factor(&self) -> f64 {
        self.load
    }

    /// Folds one block's measured time (ns per sample over `frames`) into
    /// the load: an EMA over `GOVERNOR_S`, each block's ratio clamped.
    #[doc(hidden)]
    pub fn govern(&mut self, measured_ns: f64, frames: usize) {
        let priced = self.budget_used() + self.fading_ns();
        // Only voices say much about the clock: the network alone is a
        // few percent of a block, mostly overhead the table can't see.
        let sounding = (0..MAX_VOICES).any(|v| self.engine.voice_active(v));
        // A light block says little: its time is mostly the fixed per-block
        // work cost.rs doesn't scale (a cold first note, the body, the
        // sub-blocks), plus whatever preempted the thread. One voice read
        // 5-7x its price and cut the cap to 5; judge only blocks that load
        // a real share of the budget.
        let light = priced < GOVERN_MIN_SHARE * self.budget_ns();
        if !measured_ns.is_finite() || priced <= 0.0 || frames == 0 || !sounding || light {
            return;
        }
        let ratio = (measured_ns / priced).clamp(LOAD_RANGE.0, LOAD_RANGE.1);
        let a = 1.0 - (-(frames as f64) / (GOVERNOR_S * self.sample_rate)).exp();
        self.load = (self.load + a * (ratio - self.load)).clamp(LOAD_RANGE.0, LOAD_RANGE.1);
        // A sustained overload (held notes on a clock that dropped) sheds
        // the oldest voice, one per block, released ones first; note-ons
        // already steal to stay inside, so this only fires past a margin.
        if self.budget_used() > OVERLOAD_MARGIN * self.effective_budget()
            && self.live_voices().count() > 1
        {
            if let Some(v) = self.steal_candidate() {
                self.engine.fade_voice(v);
                self.readouts.overload_steals += 1;
            }
        }
    }

    /// What one note of the current patch costs (ns per host sample): at
    /// A3 for the readout's voice cap, at `key` for a note-on.
    fn patch_price(&self) -> f64 {
        self.price_at(57)
    }

    fn price_at(&self, key: u8) -> f64 {
        let high = self.high_tier();
        let bowing = match (self.exciter_kind(), high) {
            (ExciterKind::Bow, true) => cost::Bowing::ElastoPlastic,
            (ExciterKind::Bow, false) => cost::Bowing::Table,
            _ => cost::Bowing::None,
        };
        let strings = if self.strings_mode() {
            1
        } else {
            self.string_count()
        };
        cost::voice_ns(&cost::VoiceShape {
            strings,
            fdtd_points: 0,
            loop_samples: self.sample_rate / units::midi_to_hz(key as f64),
            bowing,
            secondary: high,
            terminated: self.params.get(params::TERMINATION).round() as i64 != 0,
        })
    }

    /// The output level (dB): the Output knob, the headroom
    /// (`OUTPUT_HEADROOM_DB`) and the trim for the tier and the exciter
    /// of the latest note (`OUTPUT_TRIM_DB`). The latest note's, not the
    /// pill's: switching the pill leaves a held note alone until the next
    /// note starts.
    fn output_db(&self) -> f64 {
        let trim = OUTPUT_TRIM_DB[usize::from(self.high_tier())][self.last_kind as usize];
        self.params.get(params::OUTPUT) + OUTPUT_HEADROOM_DB + trim
    }

    /// How many sympathetic strings are placed.
    pub fn sympathetic_count(&self) -> usize {
        (self.params.get(params::SYMPATHETIC_COUNT).round() as usize).min(MAX_SYMPATHETIC)
    }

    /// Times the *Tuned to = Played* base has moved since `activate` (test
    /// 16: a chord retunes once).
    #[doc(hidden)]
    pub fn follow_retunes(&self) -> u32 {
        self.follow_retunes
    }

    /// Sympathetic string `i`'s coupling run to the main node (m), as last
    /// handed to the engine.
    pub fn sympathetic_distance(&self, i: usize) -> Option<f64> {
        self.sym_applied
            .get(i)
            .copied()
            .flatten()
            .map(|s| s.distance_m)
    }

    /// Whether sympathetic string `i` is held quiet (Strings mode: its
    /// excited string is being played).
    pub fn sympathetic_muted(&self, i: usize) -> bool {
        self.sym_applied
            .get(i)
            .copied()
            .flatten()
            .is_some_and(|s| s.string.t60 == MUTED_SYMPATHETIC_T60_S)
    }

    /// Sympathetic strings re-placed so far (review R1).
    pub fn sympathetic_replacements(&self) -> u32 {
        self.sym_replacements
    }

    /// Sympathetic string `i`'s current pitch (Hz), if placed: where its
    /// glide is, which the string now always reaches (re-placed past
    /// `SYM_REACH`, review R1).
    pub fn sympathetic_pitch(&self, i: usize) -> Option<f64> {
        self.sym.get(i).filter(|g| g.active).map(|g| g.log_f.exp())
    }

    /// Where sympathetic string `i` should play now (Hz): its ratio over the
    /// Root or the lowest held note, blended toward tempered.
    fn sympathetic_target(&self, i: usize) -> f64 {
        let p = &self.params;
        let get = |offset: u32| p.get(params::sym_param(i, offset));
        let tuning = params::tuning(p, 0);
        let root = units::midi_to_hz(p.get(params::ROOT).round() + tuning);
        let base = if p.get(params::TUNED_TO) >= 0.5 {
            self.follow_base.unwrap_or(root)
        } else {
            root
        };
        let ratio = sympathetic::ratio(
            get(sym::RATIO).round() as usize,
            get(sym::OCTAVE).round() as usize,
            get(sym::P),
            get(sym::Q),
        );
        (sympathetic::blended(base, ratio, params::just_blend(p), tuning)
            * self.age_other_drift(i as i64, 3))
        .clamp(units::MIN_F0_HZ, 0.2 * self.sample_rate)
    }

    /// Sympathetic string `i`'s spec at pitch `f0`: its own Damping,
    /// Brightness, Coupling and distance; the first excited string's scale
    /// and Stiffness (plan 6.1).
    fn sympathetic_spec(&self, i: usize, f0: f64) -> SympatheticSpec {
        let p = &self.params;
        let get = |offset: u32| p.get(params::sym_param(i, offset));
        // Strings mode (plan 19.13): the sympathetic string matching an
        // excited one is quiet while that one is played.
        let muted = self.strings_mode() && i < self.string_count() && self.slot_played(i);
        SympatheticSpec {
            string: StringParams {
                f0,
                tension: defaults::TENSION_N,
                length_a4: defaults::LENGTH_A4_M,
                stiffness: units::stiffness_at(
                    f0,
                    params::stiffness_from_knob(p.get(params::STIFFNESS)),
                    self.template().stiffness_slope(),
                ),
                t60: if muted {
                    MUTED_SYMPATHETIC_T60_S
                } else {
                    get(sym::DAMPING) * self.age_t60()
                },
                brightness: get(sym::BRIGHTNESS) * self.age_brightness(),
                bend_range: defaults::BEND_RANGE_ST,
            },
            // Placed along the bridge line on the treble side of the A4
            // spot; the latest note's own place (Key spread) sets how far
            // the coupling runs (plan 19.13).
            distance_m: (get(sym::DISTANCE) - self.last_x).abs().max(MIN_COUPLING_M),
            // The pane's Resonance scales every string's own Coupling,
            // inside the range the node was tuned and tested for.
            coupling: (get(sym::COUPLING) * p.get(params::SYM_RESONANCE)).clamp(0.25, 4.0),
        }
    }

    /// The lowest note held (a sustained one counts), if any.
    fn lowest_held(&self) -> Option<u8> {
        let sustaining = self.sustaining();
        (0..MAX_VOICES)
            .filter(|&v| {
                self.engine.voice_active(v)
                    && !self.engine.voice_fading(v)
                    && (!self.engine.voice_released(v) || sustaining)
            })
            .filter_map(|v| self.voices[v].key)
            .min()
    }

    /// Places, removes, retunes and updates the sympathetic strings (per
    /// sub-block).
    fn update_sympathetic(&mut self) {
        let settle = (sympathetic::FOLLOW_SETTLE_S * self.sample_rate) as u64;
        if self.follow_pending && self.clock >= self.last_note_event + settle {
            self.follow_pending = false;
            if let Some(key) = self.lowest_held() {
                let tuning = params::tuning(&self.params, 0);
                let base = units::midi_to_hz(key as f64 + tuning);
                if self.follow_base != Some(base) {
                    self.follow_base = Some(base);
                    self.follow_retunes += 1;
                }
            }
        }
        let count = self.sympathetic_count();
        let glide = (sympathetic::GLIDE_S * self.sample_rate / SUB_BLOCK as f64).ceil() as u32;
        for i in 0..MAX_SYMPATHETIC {
            if i >= count {
                if self.sym[i].active {
                    self.engine.set_sympathetic(i, None);
                    self.sym[i] = Glide::default();
                    self.sym_applied[i] = None;
                }
                continue;
            }
            let target = self.sympathetic_target(i);
            if !self.sym[i].active {
                let spec = self.sympathetic_spec(i, target);
                self.engine.set_sympathetic(i, Some(spec));
                self.sym[i] = Glide::start(target);
                self.sym_applied[i] = Some(spec);
                continue;
            }
            let reach = target / self.sym[i].base_f0;
            if !(SYM_REACH.0..=SYM_REACH.1).contains(&reach) {
                // Beyond what its nut-side read can retune (review R1: it
                // stuck near x1.8): a new string at the target, the old
                // one fading out beside it.
                let spec = self.sympathetic_spec(i, target);
                self.engine.replace_sympathetic(i, spec);
                self.sym[i] = Glide::start(target);
                self.sym_applied[i] = Some(spec);
                self.sym_replacements += 1;
                continue;
            }
            self.sym[i].aim(target, glide);
            if let Some(ratio) = self.sym[i].advance() {
                self.engine.set_sympathetic_pitch(i, ratio);
            }
            let spec = self.sympathetic_spec(i, self.sym[i].base_f0);
            if self.sym_applied[i] != Some(spec) {
                self.engine.set_sympathetic(i, Some(spec));
                self.sym_applied[i] = Some(spec);
            }
        }
    }

    /// How many excited strings a note plays (the *Strings* choice).
    pub fn string_count(&self) -> usize {
        (self.params.get(params::STRINGS).round() as usize + 1).clamp(1, MAX_STRINGS)
    }

    /// The *Tier* pill: High (physical exciters, both polarisations) or
    /// Eco.
    pub fn high_tier(&self) -> bool {
        self.params.get(params::TIER) >= 0.5
    }

    /// How many voices of the current patch the budget holds at this rate
    /// (at least the one that always plays, at most POLYPHONY).
    fn voice_cap(&self) -> usize {
        let room = (self.effective_budget() - self.network_ns()) / self.patch_price();
        (room.floor().max(1.0) as usize).min(POLYPHONY)
    }

    /// Silences everything and restarts the note counter (a host's
    /// `reset`, a transport start), keeping parameters. Never allocates.
    pub fn reset(&mut self) {
        // The sympathetic strings restart from rest at their current
        // targets on the next sub-block.
        for i in 0..MAX_SYMPATHETIC {
            self.engine.set_sympathetic(i, None);
        }
        self.sym = [Glide::default(); MAX_SYMPATHETIC];
        self.sym_applied = [None; MAX_SYMPATHETIC];
        self.background.reset();
        self.thump = Thump::new(self.sample_rate);
        self.engine.reset();
        self.body.reset();
        for r in self.rattles.iter_mut() {
            r.settle();
        }
        self.creak.reset();
        self.mic.reset();
        self.scrapes = [Scrape::new(self.sample_rate); MAX_VOICES];
        self.knocks = [Knock::new(self.sample_rate); MAX_VOICES];
        self.scraping = 0;
        self.knocking = 0;
        self.asleep = false;
        self.peak_since_wake = 0.0;
        self.bow_noise = [BowNoise::new(self.sample_rate); MAX_VOICES];
        self.voices = [Voice::default(); MAX_VOICES];
        self.events.clear();
        self.mechanics_counter = 0;
        self.note_counter = 0;
        self.sub_phase = 0;
        self.bowing = false;
        self.clock = 0;
        self.last_note_event = 0;
        self.follow_pending = false;
        self.follow_base = None;
        // Played state a fresh instance starts without (review R9).
        self.last_x = 0.0;
        self.pedal = false;
        self.una_corda = false;
        self.bend_target = 0.0;
        self.wheel = 0.0;
        self.last_kind = self.exciter_kind();
        self.snap_smoothing();
        // The host's warm-up contract: a reset right after a block played
        // with default params may be followed by the project's values as
        // events in the next block; those land before its first sub-block,
        // and the smoothers snap to them instead of gliding from the
        // defaults.
        self.snap_pending = true;
    }

    fn snap_smoothing(&mut self) {
        for s in 0..MAX_STRINGS {
            self.log_t60[s] = self.params.get(params::slot_param(params::DAMPING, s)).ln();
            self.brightness[s] = self.params.get(params::slot_param(params::BRIGHTNESS, s));
        }
        self.gain = db_to_gain(self.output_db());
        self.gain_target = self.gain;
        self.bow_knobs = [
            self.params.get(params::BOW_FORCE),
            self.params.get(params::BOW_SPEED),
        ];
        self.bg_root = self.params.get(params::ROOT).round();
        self.bg_target = self.bg_root;
        self.bg_rate = 0.0;
        self.bg_tuned = None;
        self.bg_decay = None;
        self.tuning = params::tuning(&self.params, 0);
        self.bend = self.bend_target;
        let template = self.template();
        self.engine
            .set_bridge(template, self.params.get(params::BRIDGE_MOBILITY));
        self.engine.land_bridge();
        self.body.set_template(template);
        self.body.set_shape(params::body_shape(&self.params));
        self.body.snap();
    }

    pub fn sample_rate(&self) -> f64 {
        self.sample_rate
    }

    pub fn param(&self, id: u32) -> f64 {
        self.params.get(id)
    }

    pub fn params(&self) -> &ParamValues {
        &self.params
    }

    pub fn readouts(&self) -> Readouts {
        self.readouts
    }

    /// Rattle slot `s` (tests: its strikes, the board it saw).
    #[doc(hidden)]
    pub fn rattle(&self, s: usize) -> &Rattle {
        &self.rattles[s]
    }

    /// The creak's slips so far (tests).
    #[doc(hidden)]
    pub fn creak_slips(&self) -> u32 {
        self.creak.slips()
    }

    /// Test hook: the directs' gain at the mic in dB (the direct-share
    /// measurements; `mics::DIRECT_GAIN_DB` otherwise).
    #[doc(hidden)]
    pub fn set_direct_gain_db(&mut self, db: f64) {
        self.direct_gain = db_to_gain(db);
    }

    /// The residual body table (plan 19.17) the knobs ask for, when it is
    /// not the one in use: the plugin's main thread designs it
    /// (`residual::design`) and hands it over (`install_residual`).
    pub fn residual_wanted(&self) -> Option<ResidualKey> {
        let want = residual_key_for(&self.params);
        (self.body.residual_key() != Some(want)).then_some(want)
    }

    /// Whether a residual table can go in now (not while the last swap
    /// still crossfades).
    pub fn can_install_residual(&self) -> bool {
        self.body.can_install_residual()
    }

    /// Puts a residual table in use (it crossfades in over 20 ms); returns
    /// the table it retires, which the caller frees off the audio thread.
    /// Allocation-free.
    pub fn install_residual(&mut self, table: Box<ResidualTable>) -> Option<Box<ResidualTable>> {
        self.body.install_residual(table)
    }

    /// Designs and installs the table the knobs ask for, here and now
    /// (allocates: for `activate`-time callers, tests and offline renders).
    pub fn design_residual_now(&mut self) {
        if let Some(key) = self.residual_wanted() {
            let old = self.install_residual(Box::new(residual::design(key, self.sample_rate)));
            drop(old);
        }
    }

    fn push(&mut self, frame: u32, event: Event) {
        if self.events.len() >= EVENT_CAPACITY {
            self.readouts.events_dropped += 1;
            return;
        }
        self.seq = self.seq.wrapping_add(1);
        self.events.push(Timed {
            frame,
            seq: self.seq,
            event,
        });
    }

    /// Queues a note-on for the next `process`, `frame_offset` samples in.
    /// `velocity` is 0..1 (CLAP's scale); 0 is a note-off.
    pub fn note_on(&mut self, key: u8, velocity: f64, frame_offset: u32) {
        self.note_on_with(key, 0, None, velocity, frame_offset);
    }

    /// A note-on carrying CLAP's channel and note id, so a later note-off
    /// or choke can address this note alone (`note_id` `None` = the host
    /// gave none).
    pub fn note_on_with(
        &mut self,
        key: u8,
        channel: i16,
        note_id: Option<i32>,
        velocity: f64,
        frame_offset: u32,
    ) {
        let velocity = if velocity.is_finite() { velocity } else { 0.0 };
        let key = key.min(127);
        if velocity <= 0.0 {
            let m = NoteMatch {
                key: Some(key),
                channel: Some(channel),
                note_id,
            };
            self.note_off_matching(m, frame_offset);
        } else {
            let event = Event::NoteOn {
                key,
                channel,
                note_id,
                velocity: velocity.min(1.0),
            };
            self.push(frame_offset, event);
        }
    }

    /// Releases every note on `key`.
    pub fn note_off(&mut self, key: u8, frame_offset: u32) {
        self.note_off_matching(NoteMatch::key(key.min(127)), frame_offset);
    }

    /// Releases the notes `m` addresses.
    pub fn note_off_matching(&mut self, m: NoteMatch, frame_offset: u32) {
        self.push(frame_offset, Event::NoteOff(m));
    }

    /// Stops the notes `m` addresses at once (CLAP's note-choke): they
    /// fade out over the steal fade instead of ringing on.
    pub fn choke(&mut self, m: NoteMatch, frame_offset: u32) {
        self.push(frame_offset, Event::Choke(m));
    }

    /// Releases every note (MIDI all-notes-off).
    pub fn all_notes_off(&mut self, frame_offset: u32) {
        self.note_off_matching(NoteMatch::all(), frame_offset);
    }

    /// The host's transport started: the note seeds restart, so a bounce
    /// from the same position renders the same noise twice (plan 3, test
    /// 8). Sounding notes are left alone.
    pub fn transport_started(&mut self, frame_offset: u32) {
        self.push(frame_offset, Event::Reseed);
    }

    /// Sets a parameter from the start of the next `process`.
    pub fn set_param(&mut self, id: u32, value: f64) {
        self.set_param_at(id, value, 0);
    }

    /// Sets a parameter `frame_offset` samples into the next `process`.
    pub fn set_param_at(&mut self, id: u32, value: f64, frame_offset: u32) {
        self.push(frame_offset, Event::Param { id, value });
    }

    /// Sets a parameter now, outside `process` (state load, tests).
    pub fn set_param_now(&mut self, id: u32, value: f64) {
        self.params.set(id, value);
        self.wake();
    }

    /// Leaves sleep: the smoothers jump to their targets (nothing was
    /// sounding for them to glide under).
    fn wake(&mut self) {
        if self.asleep {
            self.asleep = false;
            self.snap_smoothing();
            // As after `reset`: the waking block's own events land before
            // its first sub-block, which snaps to them, on a sub-block
            // grid starting afresh (checkpoint review).
            self.snap_pending = true;
            self.sub_phase = 0;
        }
    }

    /// Whether the instance is asleep (plan 26).
    pub fn is_asleep(&self) -> bool {
        self.asleep
    }

    /// A Key/Vel slider's effective value: its own when detached, its
    /// macro's bundle share otherwise (plan 19.9).
    pub fn key_vel_value(&self, id: u32) -> f64 {
        if params::key_vel(id).is_none() {
            return 0.0;
        }
        if self.detached[(id - params::KEY_VEL) as usize] {
            return self.params.get(id);
        }
        let p = &self.params;
        macro_share(id, p.get(params::DYNAMICS), p.get(params::KEY_FOLLOW)).unwrap_or(0.0)
    }

    /// Detaches a Key/Vel slider from its macro (its own value counts from
    /// now on) or reattaches it. Ignored for any other id.
    pub fn set_key_vel_detached(&mut self, id: u32, detached: bool) {
        if params::key_vel(id).is_some() {
            self.detached[(id - params::KEY_VEL) as usize] = detached;
        }
    }

    pub fn key_vel_detached(&self, id: u32) -> bool {
        params::key_vel(id).is_some() && self.detached[(id - params::KEY_VEL) as usize]
    }

    /// Pair `pair`'s factor for a key and velocity (plan 17E, log-domain):
    /// 10^(D (s_key x_key + s_vel x_vel)), x_key the distance from C4 in
    /// units of four octaves, x_vel from velocity 100 in units of the
    /// 1..127 span, so +-100 % never drives a value to zero.
    fn key_vel_factor(&self, pair: usize, key: u8, velocity: f64) -> f64 {
        let x_key = (key as f64 - 60.0) / 48.0;
        let x_vel = (velocity * 127.0 - 100.0) / 126.0;
        let slider = |vel: bool| {
            let id = params::KEY_VEL + 2 * pair as u32 + u32::from(vel);
            self.key_vel_value(id)
        };
        let decades = params::KEY_VEL_PAIRS[pair].1;
        10f64.powf(decades * (slider(false) * x_key + slider(true) * x_vel))
    }

    /// A position knob (cm on the A4 string) as a fraction of `string`,
    /// by its *Fix. Pos* pin (plan 17D): Absolute keeps the distance and
    /// clamps it to 0.05..0.45 of the string (a pinned 6 cm would be half
    /// of a C7 string); Relative keeps its fraction of the A4 string.
    fn position_on(&self, cm_id: u32, factor: f64, string: &StringParams) -> f64 {
        let metres = self.params.get(cm_id) * 0.01 * factor;
        if self.params.get(cm_id + 1) >= 0.5 {
            (metres / string.length()).clamp(0.05, 0.45)
        } else {
            (metres / string.length_a4).clamp(0.02, 0.5)
        }
    }

    /// What one key at one velocity plays with the current knobs (also
    /// the voicing test's probe).
    pub fn note_spec(&self, key: u8, velocity: f64) -> (NoteSpec, NoteExtras) {
        let p = &self.params;
        let kind = self.exciter_kind();
        let f0 = units::midi_to_hz(key as f64 + params::tuning(p, 0) + self.stretch(key as f64))
            .max(units::MIN_F0_HZ);
        let (wound_b, _) = self.winding(key);
        let dynamics = p.get(params::DYNAMICS);
        let strength = velocity.clamp(0.0, 1.0);
        let lean = strength - REFERENCE_VELOCITY;
        let factor = |pair: usize| self.key_vel_factor(pair, key, strength);
        // The note's own leans on Damping and Brightness: Key/Vel, a wound
        // string, Age's dead strings. Held notes keep them (`NoteExtras`).
        let (_, wound_t60) = self.winding(key);
        let damping_factor = factor(kv::DAMPING) * wound_t60 * self.age_t60();
        let brightness_factor = factor(kv::BRIGHTNESS) * self.age_brightness();
        let string = StringParams {
            f0,
            tension: defaults::TENSION_N,
            length_a4: defaults::LENGTH_A4_M,
            stiffness: units::stiffness_at(
                f0,
                params::stiffness_from_knob(p.get(params::STIFFNESS)),
                self.template().stiffness_slope(),
            ) * wound_b,
            t60: p.get(params::DAMPING) * damping_factor,
            brightness: (p.get(params::BRIGHTNESS) * brightness_factor).clamp(0.0, 1.0),
            bend_range: defaults::BEND_RANGE_ST,
        };
        let mut position = self.position_on(
            params::POSITION + 2 * kind as u32,
            factor(kv::POSITION),
            &string,
        );
        if kind == ExciterKind::Bow {
            // Near the bridge Schelleng's window runs away (F_min ~ 1 /
            // beta^2): at 1 cm the table bow asked 700-950 N and a treble
            // note peaked at -0.4 dBFS (Bram #10).
            position = position.max(BOW_MIN_BETA);
        }
        let (mut bow_speed_factor, mut bow_force_factor) = (1.0, 1.0);
        let (exciter, share, mechanics_force) = match kind {
            ExciterKind::Pick | ExciterKind::Finger => {
                let finger = kind == ExciterKind::Finger;
                let (depth_id, stiffness_id, slope) = if finger {
                    (
                        params::FINGER_DEPTH,
                        params::FINGER_STIFFNESS,
                        defaults::FINGER_DEPTH_SLOPE,
                    )
                } else {
                    (
                        params::PROTRUSION,
                        params::PICK_STIFFNESS,
                        defaults::PROTRUSION_SLOPE,
                    )
                };
                // The voicing law (plan 4.2), then the Key/Vel pairs: how
                // deep the pick digs, and how stiff it is, follow the key
                // and the velocity.
                let mut pick = PlectrumParams {
                    protrusion: p.get(depth_id)
                        * 1e-3
                        * (440.0 / f0).powf(slope)
                        * factor(kv::PROTRUSION),
                    stiffness: p.get(stiffness_id) * factor(kv::PICK_STIFFNESS),
                    hand_velocity: 0.1 * 10f64.powf(strength),
                    finger,
                };
                if !finger {
                    pick.protrusion *= defaults::release_compensation(f0, pick.release_time());
                }
                let share = if p.get(params::STROKE) >= 0.5 {
                    FREE_STROKE_SHARE
                } else {
                    REST_STROKE_SHARE
                };
                let ratio = if finger {
                    FINGER_SCRAPE_RATIO
                } else {
                    SCRAPE_FORCE_RATIO
                };
                (
                    ExciterSpec::Plectrum(pick),
                    share,
                    ratio * pick.release_force(),
                )
            }
            ExciterKind::Hammer => {
                // The voicing law (plan 4.2) and the Key/Vel pairs on mass
                // and hardness; Dynamics spreads the strike speed (0.2..6
                // m/s at full) around v100's.
                let hammer = HammerParams {
                    mass: p.get(params::HAMMER_MASS)
                        * 1e-3
                        * (440.0 / f0).powf(defaults::HAMMER_MASS_SLOPE)
                        * factor(kv::HAMMER_MASS),
                    velocity: defaults::HAMMER_SPEED_V100 * HAMMER_SPEED_SPAN.powf(dynamics * lean),
                    force_at_1mm: p.get(params::HARDNESS)
                        * (f0 / 440.0).powf(defaults::HAMMER_HARDNESS_SLOPE)
                        * factor(kv::HARDNESS),
                    felt: p.get(params::FELT),
                    rest: match p.get(params::REST).round() as i64 {
                        1 => HammerRest::Dulcimer {
                            period: p.get(params::BOUNCE) * 1e-3,
                        },
                        _ => HammerRest::Piano,
                    },
                };
                // Per-key jitter of the 90/10 split, fixed for a key.
                let jitter = ((key as u32).wrapping_mul(2_654_435_761) >> 16) as f64 / 65_536.0;
                let share = HAMMER_SHARE * (1.0 + HAMMER_SHARE_JITTER * (2.0 * jitter - 1.0));
                (
                    ExciterSpec::Hammer(hammer),
                    share,
                    KNOCK_FORCE_RATIO * hammer.peak_force(),
                )
            }
            ExciterKind::Bow => {
                // The Key/Vel pairs lean the bow speed and force; the
                // Schelleng-relative force follows the speed, so every
                // velocity plays inside the window.
                bow_speed_factor = factor(kv::BOW_SPEED);
                bow_force_factor = factor(kv::BOW_FORCE);
                let (force, speed) =
                    self.bow_force_speed(&string, position, bow_speed_factor, bow_force_factor);
                (
                    ExciterSpec::Bow {
                        force,
                        speed,
                        friction: self.bow_friction(&string, position, speed, force),
                    },
                    0.0,
                    force,
                )
            }
        };
        // Eco (plan 23): the same knobs drive the cheap exciters, on
        // strings without their second polarisation.
        let high = self.high_tier();
        let exciter = match exciter {
            ExciterSpec::Plectrum(pick) if !high => ExciterSpec::RaisedCosinePluck(pick),
            ExciterSpec::Hammer(hammer) if !high => ExciterSpec::CommutedHammer(hammer),
            // `bow_force_speed` already used the table bow's window.
            ExciterSpec::Bow {
                force,
                speed,
                friction,
            } if !high => ExciterSpec::TableBow {
                force,
                speed,
                friction,
            },
            other => other,
        };
        let damper = self.damper_spec(
            &string,
            factor(kv::DAMPER_MASS),
            factor(kv::DAMPER_POSITION),
        );
        // Strings 2 and 3 (plan 19.11): their own String row, the default
        // unison micro-spread (0.7 cents, +-3 % strength) on top, and the
        // una corda pedal leaves a hammer's third string unstruck.
        let strings_mode = self.strings_mode();
        let slot = if strings_mode {
            self.string_for(key)
        } else {
            0
        };
        let n = if strings_mode { 1 } else { self.string_count() };
        let (mut detune_cents, mut strength) = defaults::unison(n);
        // Age's unison drift (plan 4.6), fixed per key and string.
        let age = p.get(params::AGE);
        if age > 0.0 {
            for (s, d) in detune_cents.iter_mut().enumerate().take(n) {
                *d += AGE_DRIFT_CENTS * age * age_draw(key as i64, s, 1);
            }
        }
        let secondary_stiffness =
            1.0 + AGE_JITTER * ((age - 0.5) / 0.5).clamp(0.0, 1.0) * age_draw(key as i64, 0, 2);
        if self.una_corda && kind == ExciterKind::Hammer && n == MAX_STRINGS {
            strength[MAX_STRINGS - 1] = 0.0;
        }
        let mut overrides = [None; MAX_STRINGS];
        for (s, o) in overrides.iter_mut().enumerate().take(n).skip(1) {
            let pitch = key as f64 + params::tuning(p, s);
            *o = Some(self.slot_string(s, pitch, key, damping_factor, brightness_factor));
        }
        if slot > 0 {
            // Stopped on that string: its own string, at the key's pitch.
            let pitch = key as f64 + params::tuning(p, 0);
            overrides[0] =
                Some(self.slot_string(slot, pitch, key, damping_factor, brightness_factor));
        }
        let spec = NoteSpec {
            model: StringModel::Waveguide,
            string,
            strings: n,
            detune_cents,
            strength,
            overrides,
            exciter,
            position,
            secondary_share: share,
            secondary: high,
            damper: Some(damper),
            termination: self.termination(&string),
            buzz: self.buzz(),
            secondary_stiffness,
        };
        let extras = NoteExtras {
            kind,
            brightness_factor,
            damping_factor,
            mechanics_force,
            bow_speed_factor,
            bow_force_factor,
            slot,
            bridge_x: (key as f64 - 69.0) * p.get(params::KEY_SPREAD) * 0.01,
        };
        (spec, extras)
    }

    /// Excited-string slot `s`'s string for `key`: its own Tuning,
    /// Stiffness, Damping and Brightness, with the note's Key/Vel factors.
    fn slot_string(
        &self,
        s: usize,
        pitch: f64,
        key: u8,
        damping_factor: f64,
        brightness_factor: f64,
    ) -> StringParams {
        let p = &self.params;
        let get = |base: u32| p.get(params::slot_param(base, s));
        let f0 = units::midi_to_hz(pitch + self.stretch(pitch)).max(units::MIN_F0_HZ);
        let (wound_b, _) = self.winding(key);
        StringParams {
            f0,
            tension: defaults::TENSION_N,
            length_a4: defaults::LENGTH_A4_M,
            stiffness: units::stiffness_at(
                f0,
                params::stiffness_from_knob(get(params::STIFFNESS)),
                self.template().stiffness_slope(),
            ) * wound_b,
            t60: get(params::DAMPING) * damping_factor,
            brightness: (get(params::BRIGHTNESS) * brightness_factor).clamp(0.0, 1.0),
            bend_range: defaults::BEND_RANGE_ST,
        }
    }

    /// A bow's normal force (N) and speed (m/s) on `string`, bowed at
    /// `beta`, from the Bow knobs: speed = the knob times the note's
    /// Key/Vel factor and the voicing law, force the Schelleng-relative
    /// knob's point in the window at that speed (the table bow's window on
    /// Eco) times its own Key/Vel factor.
    fn bow_force_speed(
        &self,
        string: &StringParams,
        beta: f64,
        speed_factor: f64,
        force_factor: f64,
    ) -> (f64, f64) {
        let model = if self.high_tier() {
            BowModel::ElastoPlastic
        } else {
            BowModel::Table
        };
        // Voicing law (plan 4.2): the bridge force of Helmholtz motion goes
        // as R_s v_b / beta, and R_s = T / (2 L f0) falls as f0^-0.3 on
        // this scale, so the bow speeds up by the same law across the keys.
        let mut voicing = (string.f0 / 440.0).powf(defaults::BOW_SPEED_SLOPE);
        if !self.high_tier() && string.f0 > TABLE_BOW_TREBLE_HZ {
            // The table bow's treble is mostly direct sound, which #3 raised
            // 8 dB: above C5 it slows as 1/sqrt(f0), so one v127 voice
            // stays under -3 dBFS anywhere on the string (checkpoint
            // review: Eco C7 bowed 5 cm from the bridge peaked -0.6 dBFS).
            voicing *= (TABLE_BOW_TREBLE_HZ / string.f0).sqrt();
        }
        // Helmholtz motion's amplitude goes as v_b / beta, so a player
        // bowing near the bridge slows the bow down; this one does it for
        // them, keeping sul ponticello at about the same level (Bram #10).
        // The elasto-plastic bow slows by the square root only: below 4-5
        // cm its bass leaves Helmholtz motion anyway (Schelleng's window
        // closes), slowing it fully moved that edge further out on C3/A3,
        // and not slowing it let C6 strokes rise +10 dB (+8 this way).
        let quieting = if self.high_tier() {
            BOW_QUIET_HIGH
        } else {
            BOW_QUIET_ECO
        };
        let ponticello = (beta / BOW_QUIET_BELOW).min(1.0).powf(quieting);
        let speed = (self.params.get(params::BOW_SPEED) * speed_factor * voicing * ponticello)
            .clamp(0.02, 1.0);
        let r_s = string.wave_impedance();
        let knob = self.params.get(params::BOW_FORCE);
        let f0 = string.f0;
        let force =
            playability::schelleng_force_at(model, self.template(), knob, beta, r_s, speed, f0);
        // The Key/Vel lean moves the force inside the window, never out of
        // it: every velocity still plays, in tune.
        let (lo, hi) = playability::force_window_at(model, self.template(), beta, r_s, speed, f0);
        // And whatever the bowing point, never more than 3x the window's top
        // at the instrument's own bowing point (Bram #10).
        let (_, top) =
            playability::force_window_at(model, self.template(), BOW_HOME_BETA, r_s, speed, f0);
        (
            (force * force_factor)
                .clamp(lo, hi)
                .min(BOW_FORCE_CEILING * top),
            speed,
        )
    }

    /// The bow's friction for a stroke at `force` and `speed` (phase-3
    /// queue item 6): with *Bow grip* up the bristles' corner rises with
    /// the force's place in its window, from 3 f0 at the bottom to up to
    /// 5 f0 at the top, so a harder bow is less compliant — brighter and
    /// less flat — while a soft one keeps the corner that plays in tune.
    /// Measured at grip 1 (A3, phase 4 unit 2's node): the knob's whole
    /// travel within +2.9 / -0.8 cents at 0.08 m/s (-8.3 at grip 0), at
    /// most 19.7 cents flat at 0.165 m/s (45.2). Off by
    /// default: at the instrument's bowing point it moves test 7's
    /// out-of-mask power by up to +12 dB on single notes (MIDI 69, 70, 75,
    /// 78) though the octave's mean improves 1.5 dB.
    fn bow_friction(
        &self,
        string: &StringParams,
        beta: f64,
        speed: f64,
        force: f64,
    ) -> FrictionParams {
        let model = if self.high_tier() {
            BowModel::ElastoPlastic
        } else {
            BowModel::Table
        };
        let (lo, hi) = playability::force_window_at(
            model,
            self.template(),
            beta,
            string.wave_impedance(),
            speed,
            string.f0,
        );
        let place = ((force / lo).ln() / (hi / lo).ln()).clamp(0.0, 1.0);
        let base = FrictionParams::default();
        FrictionParams {
            bristle_corner: base.bristle_corner
                + BOW_GRIP_SPAN * self.params.get(params::BOW_GRIP) * place,
            ..base
        }
    }

    /// The damper a new note gets (plan 17B, 13): *Release* scales the
    /// pad's mass and landing speed together, soft (2 g at 5 cm/s) to hard
    /// (40 g at 1 m/s), and its Key/Vel pairs the mass and the position.
    fn damper_spec(
        &self,
        string: &StringParams,
        mass_factor: f64,
        position_factor: f64,
    ) -> DamperSpec {
        let p = &self.params;
        let hardness = DAMPER_RELEASE_SPAN.powf(p.get(params::RELEASE));
        DamperSpec {
            params: DamperParams {
                mass: DAMPER_SOFT_MASS_KG * hardness * mass_factor,
                speed: DAMPER_SOFT_SPEED * hardness,
                stiffness: p.get(params::DAMPER_STIFFNESS),
                damping: p.get(params::DAMPER_DAMPING),
            },
            position: self.position_on(params::DAMPER_POSITION, position_factor, string),
        }
    }

    /// The *Exciter* pill's current choice.
    pub fn exciter_kind(&self) -> ExciterKind {
        ExciterKind::from_param(self.params.get(params::EXCITER))
    }

    fn live_voices(&self) -> impl Iterator<Item = usize> + '_ {
        (0..MAX_VOICES).filter(|&v| self.engine.voice_active(v) && !self.engine.voice_fading(v))
    }

    /// The oldest sounding voice, released ones first (plan 4.1).
    fn steal_candidate(&self) -> Option<usize> {
        self.live_voices()
            .min_by_key(|&v| (!self.engine.voice_released(v), self.engine.voice_age(v)))
    }

    /// The instance's fixed cost: the network and its placed sympathetic
    /// strings.
    fn network_ns(&self) -> f64 {
        let (strings, modes) = self.background_layout();
        // While the bank retunes, an eighth of it per sub-block.
        let retune = if self.bg_retune_left > 0 {
            (strings * modes) as f64 * cost::BACKGROUND_RETUNE_NS
                / (BG_RETUNE_SUB_BLOCKS * SUB_BLOCK) as f64
        } else {
            0.0
        };
        // A sleeping bank costs a comparison (checkpoint review: charging
        // it let the governor's load sink to its floor over silent tails,
        // then admit the next chord at 2x the budget).
        let bank = if self.background.is_asleep() {
            0.0
        } else {
            (strings * modes) as f64 * cost::BACKGROUND_MODE_NS
        };
        // The body retunes per sub-block while its knobs glide, and runs
        // two banks while a Shape switch crossfades.
        let body = if self.body.is_moving() {
            cost::BODY_RETUNE_NS / SUB_BLOCK as f64
        } else {
            0.0
        } + if self.body.is_fading() {
            cost::BODY_BANK_NS
        } else {
            0.0
        } + {
            let (tables, taps) = self.body.residual_load();
            tables as f64 * (cost::RESIDUAL_NS + taps as f64 * cost::RESIDUAL_TAP_NS)
        };
        // Rattles in play and the creak run every sample while awake.
        let cabinet = self.rattles_live as f64 * cost::RATTLE_NS
            + if self.creak.is_on() {
                cost::CREAK_NS
            } else {
                0.0
            };
        cost::NETWORK_NS
            + self.sympathetic_count() as f64 * cost::SYMPATHETIC_NS
            + bank
            + retune
            + body
            + cabinet
    }

    /// Background strings and resonators per string for the current
    /// *Resonance* and tier (plan 6.2: M = 6 High, 3 Eco).
    fn background_layout(&self) -> (usize, usize) {
        let r = [0, 12, 48][(self.params.get(params::BG_RANGE).round() as usize).min(2)];
        let strings = if r == 0 { 0 } else { 2 * r + 1 };
        let modes = if self.high_tier() { 6 } else { 3 };
        (strings, modes)
    }

    /// B at A4 (the Stiffness knob) and the slope across the compass.
    fn stiffness_law(&self) -> (f64, f64) {
        (
            params::stiffness_from_knob(self.params.get(params::STIFFNESS)),
            self.template().stiffness_slope(),
        )
    }

    /// Strings voice mode (plan 19.13).
    pub fn strings_mode(&self) -> bool {
        self.params.get(params::VOICE_MODE) >= 0.5
    }

    /// Which excited string plays `key` in Strings mode: the one with the
    /// highest open pitch at or below it (the lowest when none is), open
    /// at the Root for the first and the Root plus its Tuning for the rest.
    pub fn string_for(&self, key: u8) -> usize {
        let root = self.params.get(params::ROOT).round();
        let open = |s: usize| {
            if s == 0 {
                root
            } else {
                root + params::tuning(&self.params, s)
            }
        };
        let n = self.string_count();
        let k = key as f64;
        (0..n)
            .filter(|&s| open(s) <= k + 1e-9)
            .max_by(|&a, &b| open(a).total_cmp(&open(b)).then(b.cmp(&a)))
            .unwrap_or_else(|| {
                (0..n)
                    .min_by(|&a, &b| open(a).total_cmp(&open(b)))
                    .unwrap_or(0)
            })
    }

    /// Whether excited string `slot`'s note is being played (Strings mode).
    fn slot_played(&self, slot: usize) -> bool {
        (0..MAX_VOICES).any(|v| {
            self.voices[v].key.is_some()
                && self.voices[v].extras.slot == slot
                && self.engine.voice_active(v)
                && !self.engine.voice_fading(v)
                && !self.engine.voice_released(v)
        })
    }

    /// Age's dead strings (plan 4.6): T60 and Brightness factors.
    fn age_t60(&self) -> f64 {
        1.0 - AGE_SHORTENING * self.params.get(params::AGE)
    }

    fn age_brightness(&self) -> f64 {
        1.0 - AGE_DULLING * self.params.get(params::AGE)
    }

    /// Age's drift of sympathetic or background string `which` (a ratio).
    fn age_other_drift(&self, which: i64, salt: u64) -> f64 {
        let age = self.params.get(params::AGE);
        if age <= 0.0 {
            return 1.0;
        }
        let cents = AGE_OTHER_DRIFT_CENTS * age * age_draw(which, 0, salt);
        2f64.powf(cents / 1200.0)
    }

    /// The nut's termination node for the *Termination* pill (plan 17C).
    fn termination(&self, string: &StringParams) -> Option<Termination> {
        let p = &self.params;
        let fret = match p.get(params::TERMINATION).round() as i64 {
            1 => 0.0,
            2 => FRET_STIFFNESS_TL * p.get(params::FRET_STIFFNESS),
            _ => return None,
        };
        let per_metre = string.tension / string.length();
        let stiffness = (STOP_STIFFNESS_TL * p.get(params::STOP_STIFFNESS) + fret) * per_metre;
        // The flesh's mass puts the finger's own resonance (on its spring)
        // this many times above the note; the Stop mass knob scales it.
        let flesh = STOP_STIFFNESS_TL * per_metre;
        let omega = 2.0 * std::f64::consts::PI * STOP_RESONANCE_F0 * string.f0;
        Some(Termination {
            mass: flesh / (omega * omega) * p.get(params::STOP_MASS),
            stiffness,
            resistance: FLESH_RESISTANCE_R * string.wave_impedance(),
        })
    }

    /// The fret-buzz barrier (Fretted only): position and gap (m).
    fn buzz(&self) -> Option<(f64, f64)> {
        (self.params.get(params::TERMINATION).round() as i64 == 2)
            .then(|| (BUZZ_POSITION, self.params.get(params::BUZZ) * 1e-3))
    }

    /// The Auto-stretch offset (semitones) at `key`, 0 when it is off.
    fn stretch(&self, key: f64) -> f64 {
        if self.params.get(params::AUTO_STRETCH) < 0.5 {
            return 0.0;
        }
        let law = self.stiffness_law();
        let i = key.round() as i64 - background::STRETCH_LOW_KEY;
        match usize::try_from(i) {
            Ok(i) if i < background::STRETCH_KEYS && self.stretch_for == Some(law) => {
                self.stretch_table[i] / 100.0
            }
            // Outside `process` before the table caught up (a probe).
            _ => background::stretch_cents(key, law.0, law.1) / 100.0,
        }
    }

    /// Recomputes the stretch table when the stiffness law moved.
    fn refresh_stretch(&mut self) {
        let law = self.stiffness_law();
        if self.params.get(params::AUTO_STRETCH) >= 0.5 && self.stretch_for != Some(law) {
            background::stretch_table(law.0, law.1, &mut self.stretch_table);
            self.stretch_for = Some(law);
        }
    }

    /// A wound string's (plan 19.5) stiffness and T60 factors at `key`.
    fn winding(&self, key: u8) -> (f64, f64) {
        if self
            .template()
            .wound_below()
            .is_some_and(|below| (key as f64) < below)
        {
            (0.3, 1.0 / 1.3)
        } else {
            (1.0, 1.0)
        }
    }

    /// Tunes, damps and glides the background strings (per sub-block).
    /// Background slot j's pitch (Hz): the key j - CENTRE semitones from
    /// the gliding Root, tempered (stretched) blended toward its just
    /// ratio, with Age's drift.
    fn bg_pitch(&self, j: usize) -> f64 {
        let p = &self.params;
        let tuning = params::tuning(p, 0);
        let root = self.bg_root;
        let root_hz = units::midi_to_hz(root + tuning + self.stretch(root));
        let i = j as f64 - background::CENTRE as f64;
        let key = root + i;
        let tempered = units::midi_to_hz(key + tuning + self.stretch(key));
        let steps = i.round() as i64;
        let (n, d) = params::JUST_RATIOS[steps.rem_euclid(12) as usize];
        let just = root_hz * n as f64 / d as f64 * 2f64.powi(steps.div_euclid(12) as i32);
        tempered
            * (just / tempered).powf(params::just_blend(p))
            * self.age_other_drift(key.round() as i64, 4)
    }

    fn update_background(&mut self) {
        let (strings, modes) = self.background_layout();
        let p = &self.params;
        let target = p.get(params::ROOT).round();
        let glide = sympathetic::GLIDE_S * self.sample_rate / SUB_BLOCK as f64;
        if target != self.bg_target {
            // A Root change glides the whole bank over 30 ms.
            self.bg_target = target;
            self.bg_rate = (target - self.bg_root).abs() / glide.max(1.0);
        }
        if self.bg_root != target {
            let step = self.bg_rate.max(1e-6);
            self.bg_root += (target - self.bg_root).clamp(-step, step);
        }
        let decay = [p.get(params::BG_DAMPING), p.get(params::BG_BRIGHTNESS)];
        let amount = p.get(params::BG_AMOUNT);
        // The pitch key only: decay and amount no longer retune (plan 26
        // item 6), and Age's drift is in it (plan 25's R3 found it missing).
        let knobs = [
            params::just_blend(p),
            params::tuning(p, 0),
            p.get(params::BG_STIFFNESS),
            p.get(params::AUTO_STRETCH),
            p.get(params::STIFFNESS),
            p.get(params::AGE),
            // The Shape's stiffness slope moves the stretch.
            p.get(params::SHAPE),
        ];
        let tuned = (strings * 8 + modes, self.bg_root, knobs);
        let lo = background::CENTRE - strings / 2;
        let new_layout = self.background.set_layout(lo, strings, modes);
        if new_layout || self.bg_decay != Some(decay) {
            self.bg_decay = Some(decay);
            self.background.set_decay(decay[0], decay[1]);
        }
        self.background.set_amount(amount);
        if self.bg_tuned != Some(tuned) {
            self.bg_tuned = Some(tuned);
            self.bg_retune_left = strings;
            self.bg_cursor %= strings.max(1);
        }
        if self.bg_retune_left > 0 {
            // A new layout tunes at once; a pitch move (a Root glide, a
            // Tuning sweep) retunes an eighth of the strings per sub-block,
            // round robin, so each follows within ~5 ms.
            let batch = if new_layout {
                strings
            } else {
                strings.div_ceil(BG_RETUNE_SUB_BLOCKS)
            };
            let b = params::stiffness_from_knob(self.params.get(params::BG_STIFFNESS));
            for _ in 0..batch.min(self.bg_retune_left) {
                let j = lo + self.bg_cursor;
                let f = self.bg_pitch(j);
                self.background.retune(j, f, b);
                self.bg_cursor = (self.bg_cursor + 1) % strings;
                self.bg_retune_left -= 1;
            }
        }
        self.background.advance_fades(SUB_BLOCK);
        self.background.finish_retune();
        // Pedal (plan 19.12): down, everything rings; up, a string rings
        // only while its key is held, or above F6.
        let mut held = [false; 128];
        for v in 0..MAX_VOICES {
            if let Some(key) = self.voices[v].key {
                if self.engine.voice_active(v) && !self.engine.voice_released(v) {
                    held[key as usize] = true;
                }
            }
        }
        let sustaining = self.sustaining();
        let low = self.bg_root.round() as i64 - (strings / 2) as i64;
        for j in 0..strings {
            let key = low + j as i64;
            let free = sustaining
                || (0..128).contains(&key) && held[key as usize]
                || key as f64 > background::UNDAMPED_ABOVE;
            self.background.set_damped(lo + j, !free);
        }
    }

    fn budget_used(&self) -> f64 {
        self.network_ns()
            + self
                .live_voices()
                .map(|v| self.voices[v].cost_ns)
                .sum::<f64>()
    }

    /// What the voices still fading out cost (plan 26 item 10).
    fn fading_ns(&self) -> f64 {
        (0..MAX_VOICES)
            .filter(|&v| self.engine.voice_fading(v))
            .map(|v| self.voices[v].cost_ns)
            .sum()
    }

    fn start_note(&mut self, key: u8, channel: i16, note_id: Option<i32>, velocity: f64) {
        // One string per key: re-plucking a sounding key stops it first.
        for v in 0..MAX_VOICES {
            if self.voices[v].key == Some(key) && self.engine.voice_active(v) {
                self.engine.fade_voice(v);
            }
        }
        let (spec, extras) = self.note_spec(key, velocity);
        if self.strings_mode() {
            // A new note on a busy string: the old one is damped, as a
            // re-fretted string is.
            for v in 0..MAX_VOICES {
                if self.voices[v].key.is_some()
                    && self.voices[v].extras.slot == extras.slot
                    && self.engine.voice_active(v)
                    && !self.engine.voice_released(v)
                {
                    self.engine.note_off(v);
                    self.engine.press_damper(v);
                }
            }
        }
        self.last_x = extras.bridge_x;
        let price = self.price_at(key);
        let budget = self.effective_budget();
        while self.live_voices().count() >= POLYPHONY
            || (self.live_voices().count() > 0 && self.budget_used() + price > budget)
        {
            match self.steal_candidate() {
                Some(v) => self.engine.fade_voice(v),
                None => break,
            }
        }
        let voice = match self.engine.note_on(&spec) {
            Ok(v) => v,
            Err(NoteError::NoFreeVoice) => {
                // Every spare slot is still fading: cut the oldest short.
                let oldest = (0..MAX_VOICES)
                    .filter(|&v| self.engine.voice_fading(v))
                    .min_by_key(|&v| self.engine.voice_age(v));
                let Some(oldest) = oldest else { return };
                self.engine.kill_voice(oldest);
                self.readouts.hard_cuts += 1;
                match self.engine.note_on(&spec) {
                    Ok(v) => v,
                    Err(_) => return,
                }
            }
            Err(NoteError::Invalid) => return,
        };
        self.note_counter += 1;
        let seed = (voice as u64) << 40 | self.note_counter;
        self.voices[voice] = Voice {
            key: Some(key),
            channel,
            note_id,
            cost_ns: price,
            string: std::array::from_fn(|s| spec.overrides[s].unwrap_or(spec.string)),
            extras,
            position: spec.position,
            damper_pending: false,
            tuning_on: params::tuning(&self.params, 0),
            vibrato: Vibrato::new(self.params.get(params::VIB_ERROR), seed),
            seek: if self.params.get(params::TERMINATION).round() as i64 == 1 {
                Seek::draw(self.params.get(params::SEEK), seed)
            } else {
                Seek::default()
            },
            age: 0.0,
            ratio: 1.0,
        };
        self.bowing |= extras.kind == ExciterKind::Bow;
        if extras.kind != self.last_kind {
            self.last_kind = extras.kind;
            if self.live_voices().count() <= 1 {
                // Nothing else sounds: the new trim applies at once.
                self.gain_target = db_to_gain(self.output_db());
                self.gain = self.gain_target;
            }
        }
        // Starts on the pitch held notes are at now (a bend in progress).
        self.retune(voice, 0.0);
    }

    /// The pitch ratio a held voice plays at, `dt` seconds on: the Tuning
    /// knob's move since its note-on, the channel bend, a fretless
    /// finger's slide onto the pitch and its vibrato (plan 17F: mod-wheel
    /// scaled depth).
    fn retune(&mut self, v: usize, dt: f64) {
        let p = &self.params;
        let wheel_share = p.get(params::VIB_MOD);
        let depth = p.get(params::VIB_DEPTH) * (1.0 - wheel_share + wheel_share * self.wheel);
        let (rate, delay, attack) = (
            p.get(params::VIB_RATE),
            p.get(params::VIB_DELAY),
            p.get(params::VIB_ATTACK),
        );
        let range = params::BEND_RANGE_SEMITONES[(p.get(params::BEND_RANGE).round() as usize)
            .min(params::BEND_RANGE_SEMITONES.len() - 1)];
        let bend = self.bend * range;
        let voice = &mut self.voices[v];
        let vibrato = voice.vibrato.step(dt, rate, depth, delay, attack);
        voice.age += dt;
        let cents = vibrato + voice.seek.offset(voice.age);
        let semitones = self.tuning - voice.tuning_on + bend + cents / 100.0;
        let ratio = 2f64.powf(semitones / 12.0);
        if ratio != voice.ratio {
            voice.ratio = ratio;
            self.engine.set_voice_pitch(v, ratio);
        }
    }

    /// Channel pitch bend, -1..1 of the Bend range, `frame_offset`
    /// samples into the next `process`.
    pub fn pitch_bend(&mut self, value: f64, frame_offset: u32) {
        if value.is_finite() {
            self.push(frame_offset, Event::PitchBend(value.clamp(-1.0, 1.0)));
        }
    }

    /// Mod wheel (CC1), 0..1: scales the vibrato depth by the *Vib mod
    /// wheel* share.
    pub fn mod_wheel(&mut self, value: f64, frame_offset: u32) {
        if value.is_finite() {
            self.push(frame_offset, Event::ModWheel(value.clamp(0.0, 1.0)));
        }
    }

    fn release(&mut self, m: NoteMatch) {
        let sustaining = self.sustaining();
        for v in 0..MAX_VOICES {
            if m.matches(&self.voices[v])
                && self.engine.voice_active(v)
                && !self.engine.voice_released(v)
            {
                self.engine.note_off(v);
                if sustaining {
                    self.voices[v].damper_pending = true;
                } else {
                    self.engine.press_damper(v);
                }
            }
        }
    }

    /// The Sustain pill or the pedal holds the dampers up.
    fn sustaining(&self) -> bool {
        self.pedal || self.params.get(params::SUSTAIN) >= 0.5
    }

    /// The sustain pedal (CC64) `frame_offset` samples into the next
    /// `process`: down, released notes keep ringing; up, their dampers
    /// drop.
    pub fn sustain_pedal(&mut self, down: bool, frame_offset: u32) {
        self.push(frame_offset, Event::SustainPedal(down));
    }

    /// The pedal's thump (plan 19.12): -30 dB re the Init note at the
    /// default Mechanics, scaled with the Mechanics knob.
    fn pedal_thump(&mut self) {
        let amount = self.params.get(params::MECHANICS) / 0.25;
        if amount > 0.0 {
            self.mechanics_counter += 1;
            self.thump
                .trigger(PEDAL_THUMP_N * amount, self.mechanics_counter);
        }
    }

    /// A note started or stopped: *Tuned to = Played* looks again once the
    /// chord has settled.
    fn note_event(&mut self) {
        self.follow_pending = true;
        self.last_note_event = self.clock;
    }

    /// The una corda pedal (CC67): while down, a three-string hammer note
    /// strikes strings 1 and 2 only (plan 19.12); the third rings through
    /// the bridge.
    pub fn una_corda(&mut self, down: bool, frame_offset: u32) {
        self.push(frame_offset, Event::UnaCorda(down));
    }

    fn choke_voices(&mut self, m: NoteMatch) {
        for v in 0..MAX_VOICES {
            if m.matches(&self.voices[v]) && self.engine.voice_active(v) {
                self.engine.fade_voice(v);
            }
        }
    }

    fn apply(&mut self, event: Event) {
        match event {
            Event::NoteOn {
                key,
                channel,
                note_id,
                velocity,
            } => {
                self.start_note(key, channel, note_id, velocity);
                self.note_event();
            }
            Event::NoteOff(m) => {
                self.release(m);
                self.note_event();
            }
            Event::Choke(m) => self.choke_voices(m),
            Event::Param { id, value } => self.params.set(id, value),
            Event::Reseed => {
                self.engine.reseed();
                self.creak.reseed();
                self.mechanics_counter = 0;
                self.note_counter = 0;
            }
            Event::PitchBend(value) => self.bend_target = value,
            Event::ModWheel(value) => self.wheel = value,
            Event::SustainPedal(down) => {
                if down != self.pedal {
                    self.pedal_thump();
                    // Released notes count as held while it is down: the
                    // Played base may move (review R9).
                    self.note_event();
                }
                self.pedal = down;
            }
            Event::UnaCorda(down) => self.una_corda = down,
        }
    }

    /// Moves the physical values one sub-block toward their knobs and
    /// pushes the changes into the held voices.
    fn sub_block(&mut self) {
        let step = (SUB_BLOCK as f64 / (SMOOTHING_S * self.sample_rate)).min(1.0);
        let follow = |current: &mut f64, target: f64| {
            let before = *current;
            *current += (target - *current) * step;
            // 1e-4 (0.01 % of a T60, 0.01 cent): a knob touch settles in
            // ~0.18 s, not ~0.4 s of per-sub-block retunes (plan 26).
            if (*current - target).abs() < 1e-4 {
                *current = target;
            }
            *current != before
        };
        let mut loss_moved = false;
        for s in 0..MAX_STRINGS {
            let damping = self.params.get(params::slot_param(params::DAMPING, s));
            let brightness = self.params.get(params::slot_param(params::BRIGHTNESS, s));
            loss_moved |= follow(&mut self.log_t60[s], damping.ln());
            loss_moved |= follow(&mut self.brightness[s], brightness);
        }
        follow(&mut self.tuning, params::tuning(&self.params, 0));
        // A bend glides faster than a knob: a wheel is played.
        let bend_step = (SUB_BLOCK as f64 / (BEND_SMOOTHING_S * self.sample_rate)).min(1.0);
        self.bend += (self.bend_target - self.bend) * bend_step;
        if (self.bend - self.bend_target).abs() < 1e-9 {
            self.bend = self.bend_target;
        }
        self.gain_target = db_to_gain(self.output_db());
        let t60 = self.log_t60.map(f64::exp);
        // Held bows follow their knobs (the bow ramps each change over
        // 10 ms itself).
        let bow_knobs = [
            self.params.get(params::BOW_FORCE),
            self.params.get(params::BOW_SPEED),
        ];
        let bow_moved = bow_knobs != self.bow_knobs;
        self.bow_knobs = bow_knobs;
        self.refresh_stretch();
        self.update_sympathetic();
        self.update_background();
        self.update_cabinet(step);
        self.bowing = false;
        let sustaining = self.sustaining();
        for v in 0..MAX_VOICES {
            if !self.engine.voice_active(v) || self.engine.voice_fading(v) {
                continue;
            }
            self.retune(v, SUB_BLOCK as f64 / self.sample_rate);
            if self.voices[v].damper_pending && !sustaining {
                self.voices[v].damper_pending = false;
                self.engine.press_damper(v);
            }
            if self.voices[v].extras.kind == ExciterKind::Bow {
                self.bowing = true;
                if bow_moved {
                    let voice = self.voices[v];
                    let (force, speed) = self.bow_force_speed(
                        &voice.string[0],
                        voice.position,
                        voice.extras.bow_speed_factor,
                        voice.extras.bow_force_factor,
                    );
                    self.voices[v].extras.mechanics_force = force;
                    self.engine.set_bow(v, force, speed);
                }
            }
            if loss_moved {
                let voice = &self.voices[v];
                let extras = voice.extras;
                // In Strings mode the note's one string is its slot's.
                let knob = |s: usize| if s == 0 { extras.slot } else { s };
                let p: [StringParams; MAX_STRINGS] = std::array::from_fn(|s| StringParams {
                    t60: t60[knob(s)] * extras.damping_factor,
                    brightness: (self.brightness[knob(s)] * extras.brightness_factor)
                        .clamp(0.0, 1.0),
                    ..voice.string[s]
                });
                self.engine.set_voice_string(v, &p);
            }
        }
    }

    /// The cabinet follows its knobs (per sub-block): the bridge nodes
    /// glide to the Shape's node at the Bridge mobility, the body glides
    /// to the knobs' shape (`step` of the way) and crossfades on a Shape
    /// change.
    fn update_cabinet(&mut self, step: f64) {
        let template = self.template();
        self.engine
            .set_bridge(template, self.params.get(params::BRIDGE_MOBILITY));
        self.body.set_template(template);
        self.body.set_shape(params::body_shape(&self.params));
        self.body.sub_block(step);
        self.update_rattles();
        let key = (
            creak::threshold(
                self.params.get(params::STRAIN),
                self.params.get(params::AGE),
            ),
            creak::creak_hz(self.body.shape().size_m),
        );
        if self.creak_key != Some(key) {
            self.creak_key = Some(key);
            self.creak.set(key.0, key.1);
        }
    }

    /// The rattle slots follow their knobs (per sub-block): the slots in
    /// play take new knobs (`Rattle::retune`) and recouple to the body
    /// when it retuned or they moved; a slot leaving play is set back on
    /// its rest, so it rejoins silent.
    fn update_rattles(&mut self) {
        let live =
            (self.params.get(params::RATTLE_COUNT).round() as usize).min(params::MAX_RATTLES);
        for s in 0..params::MAX_RATTLES {
            if s >= live {
                if s < self.rattles_live {
                    self.rattles[s].settle();
                    self.rattle_at[s] = (f64::NAN, f64::NAN);
                }
                continue;
            }
            let p = params::rattle_params(&self.params, s);
            if *self.rattles[s].params() != p {
                self.rattles[s].retune(p);
            }
            if self.rattle_generation != self.body.generation() || self.rattle_at[s] != (p.x, p.y) {
                self.rattles[s].coupling = self.body.coupling_at(p.x, p.y);
                self.rattle_at[s] = (p.x, p.y);
            }
            if s >= self.rattles_live {
                // Joining under a ringing board: never inside it.
                let w = self
                    .body
                    .bank()
                    .displacement(&self.rattles[s].coupling.shape);
                self.rattles[s].place_over(w);
            }
        }
        self.rattles_live = live;
        self.rattle_generation = self.body.generation();
    }

    /// Renders `min(out_l.len(), out_r.len())` samples of every event
    /// queued since the last call, in frame order. The mic is mono;
    /// both channels get it.
    pub fn process(&mut self, out_l: &mut [f32], out_r: &mut [f32]) {
        let len = out_l.len().min(out_r.len());
        if self.asleep {
            if self.events.is_empty() {
                out_l[..len].fill(0.0);
                out_r[..len].fill(0.0);
                self.clock += len as u64;
                self.readouts.voice_cap = self.voice_cap();
                self.readouts.budget_ns = self.budget_ns();
                return;
            }
            self.wake();
        }
        let started = (self.governor && !self.manual_clock).then(std::time::Instant::now);
        let mut block_peak = 0.0f64;
        // Unstable sort never allocates; seq makes the order total.
        self.events.sort_unstable_by_key(|e| (e.frame, e.seq));
        let mut next = 0;
        for i in 0..len {
            while next < self.events.len() && self.events[next].frame as usize <= i {
                self.apply(self.events[next].event);
                next += 1;
            }
            if self.sub_phase == 0 {
                if self.snap_pending {
                    self.snap_pending = false;
                    self.snap_smoothing();
                }
                self.sub_block();
            }
            self.sub_phase = (self.sub_phase + 1) % SUB_BLOCK;
            let y = self.tick();
            block_peak = block_peak.max(y.abs());
            self.clock += 1;
            out_l[i] = y as f32;
            out_r[i] = y as f32;
        }
        // Events past the block's end (a host bug) land at its end.
        while next < self.events.len() {
            self.apply(self.events[next].event);
            next += 1;
        }
        self.events.clear();
        self.engine.end_block();
        self.body.flush_denormals();
        self.background.flush_denormals();
        // Impacts/s: this block's new strikes as a rate, averaged over ~1 s.
        let impacts: u32 = self.rattles.iter().map(|r| r.impacts()).sum();
        let fresh = impacts.wrapping_sub(self.impacts_seen) as f64;
        self.impacts_seen = impacts;
        if len > 0 {
            let seconds = len as f64 / self.sample_rate;
            let a = 1.0 - (-seconds).exp();
            let rate = &mut self.readouts.rattle_impacts_per_s;
            *rate += a * (fresh / seconds - *rate);
        }
        self.readouts.voices = self.live_voices().count();
        self.readouts.voice_cap = self.voice_cap();
        if let Some(started) = started {
            // The first block after waking runs cold (caches): skip it.
            if !std::mem::take(&mut self.govern_skip) && len > 0 {
                let ns = started.elapsed().as_nanos() as f64 / len as f64;
                self.govern(ns, len);
            }
        }
        // The bar shows the load, fading voices included, as measured;
        // stealing judges live voices only (a fading one frees itself
        // within 5 ms, and counting it there made each note-on steal one
        // more).
        self.readouts.budget_used_ns = (self.budget_used() + self.fading_ns()) * self.load;
        self.readouts.budget_ns = self.budget_ns();
        self.readouts.engine = self.engine.stats();
        self.maybe_sleep(block_peak);
    }

    /// Plan 26: once no voice, fade, burst or background sounds, no
    /// sympathetic string glides (its placement must not freeze halfway)
    /// and the block sat 60 dB under the output's peak since waking
    /// (Bram's amendment), the network's leftover ringing is zeroed and
    /// the instance sleeps.
    fn maybe_sleep(&mut self, block_peak: f64) {
        self.peak_since_wake = self.peak_since_wake.max(block_peak);
        let quiet = self.engine.is_idle()
            && self.background.is_asleep()
            && !self.thump.is_active()
            && self.scraping == 0
            && self.knocking == 0
            && !self.follow_pending
            && !self.sym.iter().any(|g| g.is_gliding())
            && self.rattles[..self.rattles_live]
                .iter()
                .all(|r| r.is_resting())
            && self.creak.is_quiet()
            && block_peak <= 1e-3 * self.peak_since_wake;
        if quiet {
            self.engine.silence();
            self.body.reset();
            // Asleep, the rattles and the creak sleep too: set down on
            // their rests, costing nothing until the instance wakes.
            for r in self.rattles.iter_mut() {
                r.settle();
            }
            self.creak.rest();
            self.mic.reset();
            self.asleep = true;
            self.peak_since_wake = 0.0;
            self.govern_skip = true;
        }
    }

    fn tick(&mut self) -> f64 {
        let step = self.engine.step();
        let onsets = self.engine.onsets();
        if onsets != 0 {
            self.trigger_mechanics(onsets);
        }
        let mut scrape = 0.0;
        let mut bits = self.scraping;
        while bits != 0 {
            let v = bits.trailing_zeros() as usize;
            bits &= bits - 1;
            scrape += self.scrapes[v].tick();
            if !self.scrapes[v].is_active() {
                self.scraping &= !(1 << v);
            }
        }
        let mut knock = 0.0;
        let mut bits = self.knocking;
        while bits != 0 {
            let v = bits.trailing_zeros() as usize;
            bits &= bits - 1;
            knock += self.knocks[v].tick();
            if !self.knocks[v].is_active() {
                self.knocking &= !(1 << v);
            }
        }
        let hair = self.bow_hair();
        let into_body = SCRAPE_TO_BODY * (scrape + hair) + KNOCK_TO_BODY * knock;
        // The sympathetic strings' nodes drive the soundboard where they
        // sit, beside the main node.
        let resonance = self.background.tick(step.force);
        let thump = self.thump.tick();
        let bridge_force = step.force + step.sympathetic_force + resonance;
        // Strain: the creak feels the board's bend at the bridge (last
        // sample's: it follows a < 20 Hz strain) and pushes back there.
        let creak = if self.creak.is_on() {
            self.creak.tick(self.body.bridge_displacement())
        } else {
            0.0
        };
        let (radiated, clink) = self.body.tick_with(
            bridge_force + into_body + thump + creak,
            &mut self.rattles[..self.rattles_live],
        );
        let body = BODY_TO_OUTPUT * (radiated + CLINK_LISTEN * clink);
        // On Upright the holes decide how much of the direct and
        // mechanics sound leaks out of the case (plan 7).
        let direct = self.direct_gain
            * self.body.direct_leak()
            * FORCE_TO_OUTPUT
            * (bridge_force + MECHANICS_TO_MIC * (scrape + knock + hair));
        // Output follows its knob per sample (a gain, not a coefficient),
        // toward the target the sub-block set.
        self.gain += (self.gain_target - self.gain) / (SMOOTHING_S * self.sample_rate);
        soft_ceiling(OUTPUT_CALIBRATION * self.gain * self.mic.tick(body, direct))
    }

    /// The bows' hair noise this sample (plan 4.5): each bow on its
    /// string makes band noise whose level follows how fast the string
    /// slides under it, |v_bow - v_string| relative to the bow's speed
    /// (loud in slip, near silent in stick), times its normal force.
    fn bow_hair(&mut self) -> f64 {
        let amount = self.params.get(params::MECHANICS);
        if amount <= 0.0 || !self.bowing {
            return 0.0;
        }
        let speed = self.params.get(params::BOW_SPEED);
        let gain = self.mechanics_gain(ExciterKind::Bow);
        let mut hair = 0.0;
        for v in 0..MAX_VOICES {
            let extras = self.voices[v].extras;
            if extras.kind != ExciterKind::Bow
                || !self.engine.voice_active(v)
                || self.engine.exciter_force(v) == 0.0
            {
                continue;
            }
            let slide = self.engine.bow_relative_velocity(v).unwrap_or(0.0).abs()
                / (speed * extras.bow_speed_factor).max(1e-3);
            let level = amount * gain * BOW_HAIR_RATIO * extras.mechanics_force * slide.min(2.0);
            hair += self.bow_noise[v].tick(level);
        }
        hair
    }

    /// The pitch ratio the sounding note on `key` plays at (tests).
    #[doc(hidden)]
    pub fn held_pitch_ratio(&self, key: u8) -> Option<f64> {
        (0..MAX_VOICES)
            .find(|&v| self.voices[v].key == Some(key) && self.engine.voice_active(v))
            .map(|v| self.voices[v].ratio)
    }

    /// The Mechanics layer's gain for `kind` on this tier
    /// (`MECHANICS_TRIM_DB`).
    fn mechanics_gain(&self, kind: ExciterKind) -> f64 {
        db_to_gain(MECHANICS_TRIM_DB[usize::from(self.high_tier())][kind as usize])
    }

    /// Fires each voice's Mechanics layer at the moment its exciter
    /// touched the string: a scrape for a pick or finger, a knock for
    /// each hammer contact (a dulcimer's bounces knock too).
    fn trigger_mechanics(&mut self, onsets: u32) {
        let amount = self.params.get(params::MECHANICS);
        if amount <= 0.0 {
            return;
        }
        for v in 0..MAX_VOICES {
            if onsets & (1 << v) == 0 {
                continue;
            }
            let extras = self.voices[v].extras;
            let peak = amount * self.mechanics_gain(extras.kind) * extras.mechanics_force;
            self.mechanics_counter += 1;
            let seed = (v as u64) << 40 | self.mechanics_counter;
            match extras.kind {
                ExciterKind::Pick => {
                    let length = mechanics::scrape_length(self.params.get(params::PICK_STIFFNESS));
                    self.scrapes[v].trigger(peak, length, seed);
                    self.scraping |= 1 << v;
                }
                ExciterKind::Finger => {
                    self.scrapes[v].trigger(peak, FINGER_SCRAPE_S, seed);
                    self.scraping |= 1 << v;
                }
                ExciterKind::Hammer => {
                    self.knocks[v].trigger(peak, seed);
                    self.knocking |= 1 << v;
                }
                ExciterKind::Bow => self.bow_noise[v].restart(seed),
            }
        }
    }

    /// Test hook: a finite, unaccounted force on a sounding voice (trips
    /// its energy guard).
    #[doc(hidden)]
    pub fn kick_a_voice(&mut self, force: f64) {
        let first = self.live_voices().next();
        if let Some(v) = first {
            self.engine.kick_voice(v, force);
        }
    }

    /// Test hook: poisons a sounding voice with a NaN (exercises the
    /// guards through the instrument path).
    #[doc(hidden)]
    pub fn corrupt_a_voice(&mut self) {
        let first = self.live_voices().next();
        if let Some(v) = first {
            self.engine.corrupt_voice(v);
        }
    }
}

impl Default for Instrument {
    fn default() -> Self {
        Self::new()
    }
}

/// The residual body table the parameter values `p` ask for: what a
/// plugin's main thread designs from its own copy of the values.
pub fn residual_key_for(p: &ParamValues) -> ResidualKey {
    ResidualKey::new(params::template(p), &params::body_shape(p))
}

pub fn db_to_gain(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

/// The output stage's knee and ceiling (plan 27.10, Bram's "decide with
/// the cabinet levels"; phase 4 unit 2). Measured before it: the loudest
/// single v127 notes reach +6.6 dBFS (Eco Violin hammer mid-string),
/// +4.1 (High Violin pick), +1.1 (Eco Upright finger), and a 6-note v127
/// chord +7.6 dBFS, while the Init A3 at v100 sits at -12. A velocity
/// shave would cost every loud note up to 7.6 dB (the pick's v127 A3
/// from -8.5 to about -16 dBFS) and still let chords through; this stage
/// leaves everything under -6 dBFS bit for bit and bounds the rest.
pub const OUTPUT_KNEE_DB: f64 = -6.0;
pub const OUTPUT_CEILING_DB: f64 = -1.0;

/// Identity below the knee, then a tanh from the knee toward the ceiling
/// with slope 1 at the knee (continuous value and slope, so no kink):
/// |y| < ceiling for any input. Memoryless, so it adds harmonics only
/// while a peak is over the knee (the master bus's oversampled clipper
/// sits behind it anyway); anything quieter is untouched.
pub fn soft_ceiling(x: f64) -> f64 {
    // db_to_gain of the knee and the ceiling, as literals: this runs per
    // sample (`output_stage_levels` checks them).
    const KNEE: f64 = 0.501_187_233_627_272_2;
    const CEILING: f64 = 0.891_250_938_133_745_6;
    let a = x.abs();
    if a <= KNEE {
        return x;
    }
    let room = CEILING - KNEE;
    (KNEE + room * ((a - KNEE) / room).tanh()).copysign(x)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_stage_levels() {
        let knee = db_to_gain(OUTPUT_KNEE_DB);
        let ceiling = db_to_gain(OUTPUT_CEILING_DB);
        assert!((soft_ceiling(knee) - knee).abs() < 1e-15);
        assert_eq!(soft_ceiling(0.3), 0.3);
        assert_eq!(soft_ceiling(-0.5), -0.5);
        // Slope 1 at the knee, monotonic, bounded by the ceiling.
        let d = (soft_ceiling(knee + 1e-7) - soft_ceiling(knee)) / 1e-7;
        assert!((d - 1.0).abs() < 1e-5, "{d}");
        let mut last = 0.0;
        for i in 1..300 {
            let y = soft_ceiling(i as f64 * 0.01);
            assert!(y > last && y < ceiling);
            last = y;
        }
        assert_eq!(soft_ceiling(-4.0), -soft_ceiling(4.0));
        assert!(soft_ceiling(1e6) <= ceiling);
    }
}
