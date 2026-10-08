//! The instrument's parameters and their fixed ids (plan 12, 19.9).
//!
//! Ids are laid out per object slot, so automation bound by id survives
//! adding and removing objects, and the blocks are reserved now even
//! though only the first excited string's knobs exist so far:
//!
//! | ids            | block                                          |
//! |----------------|------------------------------------------------|
//! | 0..=99         | global strip (Output, ...); 20.. its Workshop  |
//! | 100..=199      | vibrato                                        |
//! | 200..=299      | cabinet                                        |
//! | 1000 + 100 s   | excited string slot s (0..3)                   |
//! | 2000 + 100 s   | sympathetic string slot s (0..4)               |
//! | 3000 + 100 s   | rattle slot s (0..8)                           |
//! | 4000 + 100 s   | mic slot s (0..2)                              |
//!
//! Positions on the canvas are parameters too (rattle x/y, a sympathetic
//! string's place, a mic's angle, distance and aim), so a layout rides in
//! `clap.state` and presets as plain values and every move is
//! automatable (plan 29: no canvas extension, no layout mailbox).
//!
//! Inside an excited-string block: 0-3 the String row, 4 the exciter
//! type, 6 Dynamics, 7 Key follow, 8 Release, 9 Mechanics, 10.. the
//! Workshop tier, 40.. the Key/Vel pairs. Every exciter type has its own
//! pair of knob ids in the Workshop range (20-31), so automation bound to
//! Protrusion never turns into Hardness when the exciter changes; the
//! pane shows whichever pair is active.

/// One parameter, in the unit the knob shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParamSpec {
    pub id: u32,
    pub name: &'static str,
    pub min: f64,
    pub max: f64,
    pub default: f64,
    /// Shown after the value ("dB", "s", ...).
    pub unit: &'static str,
    /// Knob travel is logarithmic in the value.
    pub log: bool,
    /// A choice (a pill row): integer values `min..=max`, one label each.
    pub labels: &'static [&'static str],
    /// Whole numbers only (a stepped knob, *Step*).
    pub integer: bool,
}

impl ParamSpec {
    const fn knob(
        id: u32,
        name: &'static str,
        range: (f64, f64),
        default: f64,
        unit: &'static str,
        log: bool,
    ) -> Self {
        Self {
            id,
            name,
            min: range.0,
            max: range.1,
            default,
            unit,
            log,
            labels: &[],
            integer: false,
        }
    }

    /// A knob of whole numbers (the host sees a stepped param).
    const fn steps(
        id: u32,
        name: &'static str,
        range: (f64, f64),
        default: f64,
        unit: &'static str,
    ) -> Self {
        Self {
            integer: true,
            ..Self::knob(id, name, range, default, unit, false)
        }
    }

    const fn choice(
        id: u32,
        name: &'static str,
        labels: &'static [&'static str],
        default: f64,
    ) -> Self {
        Self {
            id,
            name,
            min: 0.0,
            max: labels.len() as f64 - 1.0,
            default,
            unit: "",
            log: false,
            labels,
            integer: true,
        }
    }

    /// A Key/Vel slider: -1..1, shown as a percentage. Its stored value
    /// counts only once it is detached from its macro (see `key_vel`).
    const fn slider(id: u32, name: &'static str) -> Self {
        Self::knob(id, name, (-1.0, 1.0), 0.0, "%", false)
    }

    /// Whole numbers only: a choice or a stepped knob.
    pub fn is_stepped(&self) -> bool {
        self.integer
    }

    pub fn is_choice(&self) -> bool {
        !self.labels.is_empty()
    }

    /// The label of a choice's value (rounded to its step).
    pub fn label(&self, value: f64) -> Option<&'static str> {
        if !value.is_finite() {
            return None;
        }
        let i = value.round().clamp(self.min, self.max) as usize;
        self.labels.get(i).copied()
    }
}

pub const OUTPUT: u32 = 0;
/// The *Quality* pill, the engine tier (plan 23): Eco plays the cheap
/// exciters (raised-cosine pluck, commuted hammer, table bow) on strings
/// without their second polarisation; High the physical exciters on both
/// polarisations. The CPU budget is not a control (plan 27 #8): a static
/// cost table can't follow the machine's clock, so the budget is a fixed
/// share of a core (`cost::BUDGET_NS_AT_48K`) and the measured-time
/// governor does the guarding; Quality is the user's cost choice.
pub const QUALITY: u32 = 1;
pub const QUALITY_LABELS: &[&str] = &["Eco", "High"];
/// First id of the global strip's Workshop tier (20 itself unused).
pub const GLOBAL_WORKSHOP: u32 = 20;

/// How many excited strings a note plays (plan 19.11: a piano's unison,
/// or courses at other tunings): slot 0 plus slots 1 and 2, each with its
/// own String row ([`slot_param`]); the exciter, damper and macros are
/// slot 0's and drive every string.
pub const STRINGS: u32 = 2;
pub const STRINGS_LABELS: &[&str] = &["1", "2", "3"];
/// Most excited strings per note.
pub const MAX_EXCITED: usize = 3;

/// Placed sympathetic strings (plan 6.1, Bram #11): how many (0..4) —
/// each slot's default ratio adds the next interval over the Root, an
/// octave, a fifth, a fourth, a major third ([`sym_ratio_is_default`]) —
/// the Root they tune from and *Pure <-> Tempered* (0 the just ratio, 1
/// the nearest tempered pitch).
pub const SYMPATHETIC_COUNT: u32 = 3;
pub const SYMPATHETIC_COUNT_LABELS: &[&str] = &["0", "1", "2", "3", "4"];
pub const ROOT: u32 = 4;
pub const TEMPERED: u32 = 5;
/// Most placed sympathetic strings.
pub const MAX_SYMPATHETIC: usize = 4;
/// *Resonance*: every placed string's coupling to the soundboard at once
/// (times its own Workshop *Coupling*).
pub const SYM_RESONANCE: u32 = 9;
/// *Tuned to*: the placed strings tune from the Root, or from the lowest
/// note played (plan 6.1's Follow, now one choice for every string).
pub const TUNED_TO: u32 = 10;
pub const TUNED_TO_LABELS: &[&str] = &["Root", "Played"];
/// *Mics* (plan 9, 28.2): one mic (mono, its directs panned by where the
/// strings sit) or two (mic 1 left, mic 2 right, each mono). Mic 2's
/// params stay put while it is off, so switching back restores the pair.
pub const MICS: u32 = 11;
pub const MICS_LABELS: &[&str] = &["1 mic", "2 mics"];
/// Sympathetic slot s's block starts at `SYM_0 + 100 s`; its parameters
/// by offset ([`sym_param`]).
pub const SYM_0: u32 = 2000;
pub mod sym {
    /// The 12-tone just ratio (a pill row, [`super::JUST_RATIO_LABELS`]).
    pub const RATIO: u32 = 0;
    /// Octave of the ratio: x1/2, x1, x2, x4.
    pub const OCTAVE: u32 = 1;
    // 2 was the per-string Follow, now the global [`super::TUNED_TO`].
    pub const DAMPING: u32 = 3;
    pub const BRIGHTNESS: u32 = 4;
    /// The string's node mobility, 0.25..4x.
    pub const COUPLING: u32 = 5;
    /// *Place*: where the string crosses the board, 0 on the main node's
    /// bridge to 1 near the board's treble edge (`canvas::sym_offset_m`:
    /// its coupling segment's length follows the board's Size).
    pub const PLACE: u32 = 6;
    /// A typed `p/q` ratio (Workshop): p = 0 uses the pill instead.
    pub const P: u32 = 7;
    pub const Q: u32 = 8;
}
/// Sympathetic slot `slot`'s parameter at `offset` ([`sym`]).
pub const fn sym_param(slot: usize, offset: u32) -> u32 {
    SYM_0 + 100 * slot as u32 + offset
}
/// The 12-tone just table (plan 6.1) and its pill labels.
pub const JUST_RATIOS: [(u32, u32); 12] = [
    (1, 1),
    (16, 15),
    (9, 8),
    (6, 5),
    (5, 4),
    (4, 3),
    (45, 32),
    (3, 2),
    (8, 5),
    (5, 3),
    (9, 5),
    (15, 8),
];
pub const JUST_RATIO_LABELS: &[&str] = &[
    "1/1", "16/15", "9/8", "6/5", "5/4", "4/3", "45/32", "3/2", "8/5", "5/3", "9/5", "15/8",
];
pub const OCTAVE_LABELS: &[&str] = &["x1/2", "x1", "x2", "x4"];

/// Whether slot `slot`'s ratio params are still its defaults (the
/// cumulative interval series), i.e. not overridden in the Workshop.
pub fn sym_ratio_is_default(values: &ParamValues, slot: usize) -> bool {
    [sym::RATIO, sym::OCTAVE, sym::P, sym::Q].iter().all(|&o| {
        let id = sym_param(slot, o);
        spec(id).is_none_or(|s| values.get(id) == s.default)
    })
}

/// How far toward just the sympathetic and background strings sit (1
/// pure, 0 tempered).
pub fn just_blend(values: &ParamValues) -> f64 {
    1.0 - values.get(TEMPERED)
}

/// The background strings (plan 6.2, Workshop since Bram #11): Off / Near
/// / Wide (0 / 12 / 48 semitones around the Root) and their amount.
pub const BG_RANGE: u32 = 6;
pub const BG_RANGE_LABELS: &[&str] = &["Off", "Near", "Wide"];
pub const BG_AMOUNT: u32 = 7;
/// The cabinet's block (plan 12); its Workshop row: *Auto-stretch*
/// (plan 19.5) and the Background sub-row (Damping, Brightness, B).
pub const CABINET: u32 = 200;
pub const AUTO_STRETCH: u32 = CABINET;
pub const OFF_ON_LABELS: &[&str] = &["Off", "On"];
pub const BG_DAMPING: u32 = CABINET + 1;
pub const BG_BRIGHTNESS: u32 = CABINET + 2;
/// A knob position like *Stiffness*'s ([`stiffness_from_knob`]).
pub const BG_STIFFNESS: u32 = CABINET + 3;

/// *Voice mode* (plan 19.13, global Workshop): Poly (every note plays
/// every excited string, a unison) or Strings (each excited string is its
/// own string of a guitar-like instrument, open at the Root plus its
/// Tuning, owning the keys up to the next one's).
pub const VOICE_MODE: u32 = GLOBAL_WORKSHOP + 1;
pub const VOICE_MODE_LABELS: &[&str] = &["Poly", "Strings"];
/// *Key spread* (plan 19.13, cabinet Workshop): each note sits this far
/// along the bridge per semitone from A4 (cm): bass left, treble right.
pub const KEY_SPREAD: u32 = CABINET + 4;
/// The cabinet (plan 7, 13): the *Shape* template, *Size* (the plate's
/// length, m), *Thickness* (mm), the *Material* pad (x: Spruce toward
/// Cedar, y: Spruce toward Maple; Mahogany in the far corner), the hole
/// count (a pill) and *Hole size* (diameter, mm), and in the Workshop
/// *Bridge mobility* (every bridge impedance divided by it).
pub const SHAPE: u32 = CABINET + 5;
pub const SHAPE_LABELS: &[&str] = &["Upright", "Rounded", "Violin", "Grand", "Harp"];
pub const SIZE: u32 = CABINET + 6;
pub const THICKNESS: u32 = CABINET + 7;
pub const MATERIAL_X: u32 = CABINET + 8;
pub const MATERIAL_Y: u32 = CABINET + 9;
pub const HOLE_COUNT: u32 = CABINET + 10;
pub const HOLE_COUNT_LABELS: &[&str] = &["1", "2", "3", "6"];
pub const HOLE_SIZE: u32 = CABINET + 11;
pub const BRIDGE_MOBILITY: u32 = CABINET + 12;
/// *Strain* (plan 7, 7a): how readily the wood creaks under load, 0 (off)
/// to 1 (creaks from a moderate note). See `creak::threshold`.
pub const STRAIN: u32 = CABINET + 13;
/// The Grand's *Lid* (`body::radiation_toward`): 0 closed, 0.5 on the
/// half stick, 1 on the full stick; inert on the other Shapes.
pub const LID: u32 = CABINET + 14;

/// The Lid as its knob reads: "Closed", "Half stick", "Full stick" at
/// those points, else how far open.
pub fn describe_lid(lid: f64) -> String {
    match lid {
        l if l < 0.02 => "Closed".into(),
        l if (l - 0.5).abs() < 0.02 => "Half stick".into(),
        l if l > 0.98 => "Full stick".into(),
        l => format!("{:.0} % open", 100.0 * l),
    }
}
/// Rattle slot s's block starts at `RATTLE_0 + 100 s`; its parameters by
/// offset ([`rattle`]).
pub const RATTLE_0: u32 = 3000;
pub mod rattle {
    /// *Weight* (g).
    pub const WEIGHT: u32 = 0;
    /// *Gap* above the board at rest (mm).
    pub const GAP: u32 = 1;
    /// *Stiffness*: the contact force at 0.1 mm compression (N).
    pub const STIFFNESS: u32 = 2;
    /// *Tone*: the clink's frequency (Hz).
    pub const TONE: u32 = 3;
    /// *Edginess*: the contact's power-law exponent (Workshop).
    pub const EDGINESS: u32 = 4;
    /// Position on the plate, 0..1 each (plate coordinates, `canvas`).
    pub const X: u32 = 5;
    pub const Y: u32 = 6;
    /// Whether the slot is in play: a flag per slot, not a count, so a
    /// rattle in the middle comes off without renumbering the rest
    /// (plan 12's fixed per-slot ids).
    pub const ON: u32 = 7;
    pub const COUNT: usize = 8;
}
/// Rattle slot `slot`'s parameter at `offset` ([`rattle`]).
pub const fn rattle_param(slot: usize, offset: u32) -> u32 {
    RATTLE_0 + 100 * slot as u32 + offset
}
pub const MAX_RATTLES: usize = 4;

/// Whether rattle slot `slot` is in play.
pub fn rattle_on(values: &ParamValues, slot: usize) -> bool {
    values.get(rattle_param(slot, rattle::ON)) >= 0.5
}

/// The mic slots (plan 9, 29): slot s's block starts at `MIC_0 + 100 s`.
pub const MIC_0: u32 = 4000;
pub mod mic {
    /// Where it stands around the cabinet's centre (degrees): 0 in front
    /// of the player, +90 on the treble side (`canvas::direction`).
    pub const ANGLE: u32 = 0;
    /// *Distance*, a travel 0..1: a third each for inside (centre to
    /// outline), close (to 0.5 Size past it, linear) and far (to 5 Size,
    /// log); `canvas::radius_for_travel`.
    pub const DISTANCE: u32 = 1;
    /// *Aim* (degrees) relative to facing the cabinet's centre.
    pub const AIM: u32 = 2;
    /// *Pattern*: Omni or Cardioid.
    pub const PATTERN: u32 = 3;
    /// *Level* (dB).
    pub const LEVEL: u32 = 4;
    pub const COUNT: usize = 5;
}
pub const MAX_MICS: usize = 2;
pub const PATTERN_LABELS: &[&str] = &["Omni", "Cardioid"];
/// Mic slot `slot`'s parameter at `offset` ([`mic`]).
pub const fn mic_param(slot: usize, offset: u32) -> u32 {
    MIC_0 + 100 * slot as u32 + offset
}

/// The Init pair (Bram 2026-10-05): two close cardioids 20 degrees either
/// side of the player's line, 0.15 Size off the board, aimed at the
/// centre (equally far from the body's centre, so the body is mono-safe).
pub const INIT_MIC_ANGLE_DEG: f64 = 20.0;
pub const INIT_MIC_TRAVEL: f64 = crate::canvas::INSIDE_END + 0.1;

/// Two mics in play (the *Mics* choice).
pub fn two_mics(values: &ParamValues) -> bool {
    values.get(MICS) >= 0.5
}

/// A mic setup (plan 29, Pianoteq's AB / XY starting points): a pair,
/// mirrored about the player's line, as (angle, distance travel,
/// cardioid, level dB) for the right-hand mic.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MicSetup {
    pub name: &'static str,
    pub angle_deg: f64,
    pub travel: f64,
    pub cardioid: bool,
    pub level_db: f64,
}

/// The mic setups, beginners' starting points (plan 29): *Close pair*,
/// the Init's two cardioids off the board's front; *Spaced*, two omnis
/// wider and half a Size out (an AB pair); *Inside*, two omnis over the
/// board, the strings loud and near, the board's top bright; *Far*, two
/// cardioids ~1.8 Size away, low-passed by the zone law (add Slim Reverb
/// for the room). Every Level is 0: the distance law's make-up and each
/// Shape's inside level (`mics`) keep their Init A3 within ~2.5 LU of the
/// Close pair's, so switching compares sound, not loudness.
pub const MIC_SETUPS: [MicSetup; 4] = [
    MicSetup {
        name: "Close pair",
        angle_deg: INIT_MIC_ANGLE_DEG,
        travel: INIT_MIC_TRAVEL,
        cardioid: true,
        level_db: 0.0,
    },
    MicSetup {
        name: "Spaced",
        angle_deg: 40.0,
        travel: crate::canvas::CLOSE_END,
        cardioid: false,
        level_db: 0.0,
    },
    MicSetup {
        name: "Inside",
        angle_deg: 60.0,
        travel: 0.2,
        cardioid: false,
        level_db: 0.0,
    },
    MicSetup {
        name: "Far",
        angle_deg: 15.0,
        travel: 0.85,
        cardioid: true,
        level_db: 0.0,
    },
];

/// What choosing `setup` writes: two mics, mirrored, aimed at the box.
pub fn mic_setup_values(setup: &MicSetup) -> [(u32, f64); 1 + MAX_MICS * mic::COUNT] {
    let mut out = [(MICS, 1.0); 1 + MAX_MICS * mic::COUNT];
    for m in 0..MAX_MICS {
        let side = if m == 0 { -1.0 } else { 1.0 };
        let values = [
            (mic::ANGLE, side * setup.angle_deg),
            (mic::DISTANCE, setup.travel),
            (mic::AIM, 0.0),
            (mic::PATTERN, f64::from(u8::from(setup.cardioid))),
            (mic::LEVEL, setup.level_db),
        ];
        for (k, (offset, v)) in values.into_iter().enumerate() {
            out[1 + m * mic::COUNT + k] = (mic_param(m, offset), v);
        }
    }
    out
}

/// The setup `values` hold exactly, if any.
pub fn mic_setup_of(values: &ParamValues) -> Option<usize> {
    MIC_SETUPS.iter().position(|setup| {
        mic_setup_values(setup)
            .iter()
            .all(|&(id, v)| (values.get(id) - v).abs() < 1e-6)
    })
}

macro_rules! mic_names {
    ($n:literal) => {
        [
            concat!("Mic ", $n, " angle"),
            concat!("Mic ", $n, " distance"),
            concat!("Mic ", $n, " aim"),
            concat!("Mic ", $n, " pattern"),
            concat!("Mic ", $n, " level"),
        ]
    };
}
const MIC_NAMES: [[&str; mic::COUNT]; MAX_MICS] = [mic_names!("1"), mic_names!("2")];

const MIC_PARAMS: [ParamSpec; MAX_MICS * mic::COUNT] = {
    let mut out = [ParamSpec::knob(0, "", (0.0, 1.0), 0.0, "", false); MAX_MICS * mic::COUNT];
    let mut s = 0;
    while s < MAX_MICS {
        let n = &MIC_NAMES[s];
        let b = s * mic::COUNT;
        let id = MIC_0 + 100 * s as u32;
        let angle = if s == 0 {
            -INIT_MIC_ANGLE_DEG
        } else {
            INIT_MIC_ANGLE_DEG
        };
        out[b] = ParamSpec::knob(id + mic::ANGLE, n[0], (-180.0, 180.0), angle, "deg", false);
        out[b + 1] = ParamSpec::knob(
            id + mic::DISTANCE,
            n[1],
            (0.0, 1.0),
            INIT_MIC_TRAVEL,
            "travel",
            false,
        );
        out[b + 2] = ParamSpec::knob(id + mic::AIM, n[2], (-180.0, 180.0), 0.0, "deg", false);
        out[b + 3] = ParamSpec::choice(id + mic::PATTERN, n[3], PATTERN_LABELS, 1.0);
        out[b + 4] = ParamSpec::knob(id + mic::LEVEL, n[4], (-24.0, 6.0), 0.0, "dB", false);
        s += 1;
    }
    out
};

/// Rattle slot `slot`'s knobs in SI units, its Gap closed by Age (plan
/// 19.13: gap x (1 - 0.5 Age)).
pub fn rattle_params(values: &ParamValues, slot: usize) -> crate::rattle::RattleParams {
    let get = |o| values.get(rattle_param(slot, o));
    crate::rattle::RattleParams {
        mass_kg: get(rattle::WEIGHT) * 1e-3,
        gap_m: get(rattle::GAP) * 1e-3 * (1.0 - 0.5 * values.get(AGE)),
        force_at_01mm: get(rattle::STIFFNESS),
        alpha: get(rattle::EDGINESS),
        tone_hz: get(rattle::TONE),
        x: get(rattle::X),
        y: get(rattle::Y),
    }
}

/// Where each rattle slot sits by default: spread over the plate (a
/// golden-ratio walk, so no two share a node line).
const RATTLE_HOME: [(f64, f64); MAX_RATTLES] =
    [(0.5, 0.5), (0.31, 0.62), (0.69, 0.35), (0.42, 0.24)];

macro_rules! rattle_names {
    ($n:literal) => {
        [
            concat!("Rattle ", $n, " weight"),
            concat!("Rattle ", $n, " gap"),
            concat!("Rattle ", $n, " stiffness"),
            concat!("Rattle ", $n, " tone"),
            concat!("Rattle ", $n, " edginess"),
            concat!("Rattle ", $n, " x"),
            concat!("Rattle ", $n, " y"),
            concat!("Rattle ", $n, " on"),
        ]
    };
}
const RATTLE_NAMES: [[&str; rattle::COUNT]; MAX_RATTLES] = [
    rattle_names!("1"),
    rattle_names!("2"),
    rattle_names!("3"),
    rattle_names!("4"),
];

/// Every rattle slot's knobs (plan 7's ranges; defaults: a 10 g part
/// 0.03 mm over the board, 10 N at 0.1 mm, a 2.5 kHz clink, alpha 2).
/// Gap spans 0-0.2 mm, not plan 7's 0-2 mm: the board moves 30-70 um at
/// the rattle on a v127 note (3-4 um at v30; `tests/rattle.rs`), so a
/// millimetre gap would never be reached.
const RATTLE_PARAMS: [ParamSpec; MAX_RATTLES * rattle::COUNT] = {
    let mut out = [ParamSpec::knob(0, "", (0.0, 1.0), 0.0, "", false); MAX_RATTLES * rattle::COUNT];
    let mut s = 0;
    while s < MAX_RATTLES {
        let n = &RATTLE_NAMES[s];
        let b = s * rattle::COUNT;
        let (x, y) = RATTLE_HOME[s];
        let id = RATTLE_0 + 100 * s as u32;
        out[b] = ParamSpec::knob(id + rattle::WEIGHT, n[0], (1.0, 50.0), 10.0, "g", true);
        out[b + 1] = ParamSpec::knob(id + rattle::GAP, n[1], (0.0, 0.2), 0.03, "mm", false);
        out[b + 2] = ParamSpec::knob(id + rattle::STIFFNESS, n[2], (1.0, 100.0), 10.0, "N", true);
        out[b + 3] = ParamSpec::knob(id + rattle::TONE, n[3], (800.0, 6e3), 2.5e3, "Hz", true);
        out[b + 4] = ParamSpec::knob(id + rattle::EDGINESS, n[4], (1.5, 3.0), 2.0, "", false);
        out[b + 5] = ParamSpec::knob(id + rattle::X, n[5], (0.0, 1.0), x, "", false);
        out[b + 6] = ParamSpec::knob(id + rattle::Y, n[6], (0.0, 1.0), y, "", false);
        out[b + 7] = ParamSpec::choice(id + rattle::ON, n[7], OFF_ON_LABELS, 0.0);
        s += 1;
    }
    out
};

/// The cabinet template the Shape pill names.
pub fn template(values: &ParamValues) -> crate::bridge::Template {
    crate::bridge::Template::from_index(values.get(SHAPE).round() as i64)
}

/// The body shape the cabinet knobs ask for, in SI units.
pub fn body_shape(values: &ParamValues) -> crate::body::Shape {
    let holes = crate::body::HOLE_COUNTS[(values.get(HOLE_COUNT).round() as usize).min(3)];
    crate::body::Shape::new(
        values.get(SIZE),
        values.get(THICKNESS) * 1e-3,
        [values.get(MATERIAL_X), values.get(MATERIAL_Y)],
        holes,
        values.get(HOLE_SIZE) * 1e-3,
    )
    .with_age(values.get(AGE))
}

/// *Age* (plan 4.6): old strings — unison drift, dull and short-lived
/// strings, false beats. The string half; the body half is phase 4.
pub const AGE: u32 = 8;
/// *Termination* (plan 17C): the nut end is Open (rigid), Fingered (a
/// fingertip's flesh) or Fretted (a finger pressing onto a fret); the
/// Workshop scales each preset's mass and stiffnesses.
pub const TERMINATION: u32 = STRING_0 + 35;
pub const TERMINATION_LABELS: &[&str] = &["Open", "Fingered", "Fretted"];
pub const STOP_MASS: u32 = STRING_0 + 36;
pub const STOP_STIFFNESS: u32 = STRING_0 + 37;
pub const FRET_STIFFNESS: u32 = STRING_0 + 38;
/// The fret-buzz barrier's gap below the string (Fretted only, plan
/// 19.13).
pub const BUZZ: u32 = STRING_0 + 39;
/// *Seek* (Fingered only, Bram #4): how far off (cents, either way) a
/// fretless fingertip lands before it slides onto the pitch. An id never
/// used before (1034 was Wound below's), so old automation can't land
/// on it.
pub const SEEK: u32 = STRING_0 + 18;

/// Excited-string slot `slot`'s tuning in semitones: the main row's Step
/// plus Fine, and for strings 2 and 3 their own Step and Fine on top (an
/// offset, 0 = in unison with string 1).
pub fn tuning(values: &ParamValues, slot: usize) -> f64 {
    let own = |s: usize| {
        values.get(slot_param(STEP, s)).round() + values.get(slot_param(FINE, s)) / 100.0
    };
    if slot == 0 {
        own(0)
    } else {
        own(0) + own(slot)
    }
}

/// Excited-string slot `slot`'s value of the String-row parameter `base`
/// ([`DAMPING`], [`BRIGHTNESS`], [`STIFFNESS`]): the main row's, and for
/// strings 2 and 3 plus their own signed offset (0 = same as string 1),
/// held to the knob's range.
pub fn slot_value(values: &ParamValues, base: u32, slot: usize) -> f64 {
    let main = values.get(base);
    if slot == 0 {
        return main;
    }
    match spec(base) {
        Some(spec) => (main + values.get(slot_param(base, slot))).clamp(spec.min, spec.max),
        None => main,
    }
}

/// Excited-string slot `slot`'s own parameter of a String-row one (`base`
/// is slot 0's id: [`STEP`], [`FINE`], [`DAMPING`], [`BRIGHTNESS`],
/// [`STIFFNESS`]); on strings 2 and 3 an offset from the main row.
pub const fn slot_param(base: u32, slot: usize) -> u32 {
    base + 100 * slot as u32
}

/// Vibrato (plan 17F), instrument-wide: rate, peak depth, how long after
/// note-on it starts and how long it takes to reach full depth, how much
/// of the depth the mod wheel controls, and per-note random deviation.
pub const VIB_RATE: u32 = 100;
pub const VIB_DEPTH: u32 = 101;
pub const VIB_DELAY: u32 = 102;
pub const VIB_ATTACK: u32 = 103;
pub const VIB_MOD: u32 = 104;
pub const VIB_ERROR: u32 = 105;

/// First excited string's block (slot 0).
pub const STRING_0: u32 = 1000;
/// A string's tuning, as TriadicSynth's oscillators have it: *Step*
/// (whole semitones) and *Fine* (cents); slot 0's pair is the
/// instrument's tuning, which held notes follow live.
pub const STEP: u32 = STRING_0;
pub const FINE: u32 = STRING_0 + 10;
pub const DAMPING: u32 = STRING_0 + 1;
pub const BRIGHTNESS: u32 = STRING_0 + 2;
/// A knob position 0..1, not B itself: see [`stiffness_from_knob`].
pub const STIFFNESS: u32 = STRING_0 + 3;
pub const DYNAMICS: u32 = STRING_0 + 6;
/// *Key follow* (plan 13): the macro driving the Key sliders' bundle.
pub const KEY_FOLLOW: u32 = STRING_0 + 7;
/// *Unison detune* (cents): how far apart a note's unison strings sit in
/// all, strings 2 and 3 either side of string 1 (two strings either side
/// of the pitch), on top of each String row's own Fine. An id never used
/// before.
pub const UNISON_DETUNE: u32 = STRING_0 + 11;
pub const RELEASE: u32 = STRING_0 + 8;
pub const MECHANICS: u32 = STRING_0 + 9;
/// The channel pitch bend's range (global Workshop pills, Bram #9): the
/// instrument's MIDI headroom, 2 / 7 / 12 semitones up and down.
pub const BEND_RANGE: u32 = GLOBAL_WORKSHOP + 2;
pub const BEND_RANGE_LABELS: &[&str] = &["2", "7", "12"];
pub const BEND_RANGE_SEMITONES: [f64; 3] = [2.0, 7.0, 12.0];
/// *Sustain* (a pill; the CC64 pedal does the same): released notes keep
/// their dampers up.
pub const SUSTAIN: u32 = STRING_0 + 5;
pub const SUSTAIN_LABELS: &[&str] = &["Off", "On"];
/// The damper (plan 17B), always pressed on note-off: *Release* sets its
/// mass and how firmly it presses; its felt's stiffness and loss are
/// Workshop knobs.
pub const DAMPER_STIFFNESS: u32 = STRING_0 + 16;
pub const DAMPER_DAMPING: u32 = STRING_0 + 17;
/// The exciter type: see [`EXCITER_LABELS`].
pub const EXCITER: u32 = STRING_0 + 4;
pub const EXCITER_LABELS: &[&str] = &["Pick", "Finger", "Hammer", "Bow"];
/// The pick's knob pair (Workshop range, see the module doc).
pub const PROTRUSION: u32 = STRING_0 + 20;
pub const PICK_STIFFNESS: u32 = STRING_0 + 21;
/// The finger's pair: how far the fingertip pushes the string before it
/// rolls off, and the flesh's spring.
pub const FINGER_DEPTH: u32 = STRING_0 + 22;
pub const FINGER_STIFFNESS: u32 = STRING_0 + 23;
/// The hammer's pair, *Hardness* (force at 1 mm of felt) and the head's
/// mass at A4 (the voicing law scales it across the keys), then its
/// Workshop knobs.
pub const HARDNESS: u32 = STRING_0 + 24;
pub const HAMMER_MASS: u32 = STRING_0 + 25;
pub const FELT: u32 = STRING_0 + 26;
/// *Rest* (plan 17G): see [`REST_LABELS`].
pub const REST: u32 = STRING_0 + 27;
pub const REST_LABELS: &[&str] = &["Piano", "Dulcimer"];
/// The dulcimer handle spring's period (plan 17G's *Bounce rate*).
pub const BOUNCE: u32 = STRING_0 + 28;
/// The bow's pair: *Bow force* is Schelleng-relative (plan 19.6: 0..1
/// across the playable window at the bowing point), *Bow speed* in m/s
/// at v100.
pub const BOW_FORCE: u32 = STRING_0 + 30;
pub const BOW_SPEED: u32 = STRING_0 + 31;
/// *Bow attack* (ms): how long a stroke takes to reach its speed and
/// force, a bite (10 ms) to a slow swell (600 ms). An id never used
/// before.
pub const BOW_ATTACK: u32 = STRING_0 + 13;
/// *Bow grip* (Workshop, phase-3 queue item 6): how much a harder stroke
/// stiffens the bow's bristles (0 = the plan's fixed 3 f0 corner).
pub const BOW_GRIP: u32 = STRING_0 + 29;
/// *Stroke* (plan 19.16) for the pick and finger: Rest (toward the
/// soundboard, 20 % into the second polarisation) or Free (55 %).
pub const STROKE: u32 = STRING_0 + 32;
pub const STROKE_LABELS: &[&str] = &["Rest", "Free"];

/// The Key/Vel sliders (plan 17E, 19.8): `KEY_VEL + 2 i` is pair i's Key
/// slider, `+ 2 i + 1` its Vel slider, each -1..1 (shown as +-100 %).
pub const KEY_VEL: u32 = STRING_0 + 40;
/// What each pair scales, and its decade span D (plan 17E: a slider s
/// scales the value by 10^(s D x), x the key's or velocity's normalised
/// distance from C4 / v100). Pick stiffness, Hardness and Brightness are
/// wider than the plan's 0.5 / 1.5 / 0.3 so the Dynamics bundle reaches
/// its velocity-to-brightness push with shares <= 1 (the phase-2a review:
/// shares above 1 clipped the slider at Dynamics 0.63-0.83). Bow speed's
/// is 1.5 (was 0.6), so a preset can bow a soft note at a third of v100's
/// speed and a hard one at nearly twice it, which is where a bowed note's
/// level comes from; its Dynamics share came down to match
/// (`instrument::DYNAMICS_BUNDLE`), so the macro is unchanged.
pub const KEY_VEL_PAIRS: &[(&str, f64)] = &[
    ("Protrusion", 0.5),
    ("Pick stiffness", 0.7),
    ("Hammer mass", 0.5),
    ("Hardness", 1.8),
    ("Bow force", 0.6),
    ("Bow speed", 1.5),
    ("Position", 0.3),
    ("Damper mass", 0.5),
    ("Damper position", 0.3),
    ("Damping", 0.5),
    ("Brightness", 0.48),
];
/// The pairs by role (indices into [`KEY_VEL_PAIRS`]).
pub mod kv {
    pub const PROTRUSION: usize = 0;
    pub const PICK_STIFFNESS: usize = 1;
    pub const HAMMER_MASS: usize = 2;
    pub const HARDNESS: usize = 3;
    pub const BOW_FORCE: usize = 4;
    pub const BOW_SPEED: usize = 5;
    pub const POSITION: usize = 6;
    pub const DAMPER_MASS: usize = 7;
    pub const DAMPER_POSITION: usize = 8;
    pub const DAMPING: usize = 9;
    pub const BRIGHTNESS: usize = 10;
    pub const COUNT: usize = 11;
}

/// Where each exciter touches the string, and the damper: a distance from
/// the bridge in cm on the A4 string (the drawn string), and a *Fix. Pos*
/// pin (plan 17D): Absolute keeps that distance on every key (clamped to
/// 0.05..0.45 of the string), Relative keeps its fraction of the string.
/// Exciter e's pair is `POSITION + 2 e` (cm) and `+ 2 e + 1` (pin), the
/// damper's `DAMPER_POSITION` and `+ 1`.
pub const POSITION: u32 = STRING_0 + 62;
pub const DAMPER_POSITION: u32 = STRING_0 + 70;
pub const PIN_LABELS: &[&str] = &["Relative", "Absolute"];

/// Every parameter but the rattle slots, in display order. Defaults are
/// the Init patch (plan 18).
const BASE_PARAMS: &[ParamSpec] = &[
    ParamSpec::steps(STEP, "Step", (-24.0, 24.0), 0.0, "st"),
    ParamSpec::knob(FINE, "Fine", (-100.0, 100.0), 0.0, "ct", false),
    ParamSpec::knob(DAMPING, "Damping", (0.2, 30.0), 4.0, "s", true),
    ParamSpec::knob(BRIGHTNESS, "Brightness", (0.0, 1.0), 0.6, "", false),
    ParamSpec::knob(
        STIFFNESS,
        "Stiffness",
        (0.0, 1.0),
        STIFFNESS_DEFAULT_KNOB,
        "",
        false,
    ),
    ParamSpec::choice(EXCITER, "Exciter", EXCITER_LABELS, 0.0),
    ParamSpec::knob(DYNAMICS, "Dynamics", (0.0, 1.0), 0.6, "", false),
    ParamSpec::knob(RELEASE, "Release", (0.0, 1.0), 0.5, "", false),
    ParamSpec::knob(MECHANICS, "Mechanics", (0.0, 1.0), 0.25, "", false),
    ParamSpec::knob(PROTRUSION, "Protrusion", (0.5, 6.0), 2.0, "mm", false),
    ParamSpec::knob(
        PICK_STIFFNESS,
        "Pick stiffness",
        (200.0, 5_000.0),
        crate::defaults::PICK_STIFFNESS_N_PER_M,
        "N/m",
        true,
    ),
    ParamSpec::knob(FINGER_DEPTH, "Finger depth", (0.5, 6.0), 3.0, "mm", false),
    ParamSpec::knob(
        FINGER_STIFFNESS,
        "Finger stiffness",
        (50.0, 1_000.0),
        700.0,
        "N/m",
        true,
    ),
    ParamSpec::knob(HARDNESS, "Hardness", (20.0, 400.0), 80.0, "N", true),
    ParamSpec::knob(HAMMER_MASS, "Hammer mass", (2.0, 20.0), 6.0, "g", true),
    ParamSpec::knob(FELT, "Felt", (0.0, 1.0), 0.5, "", false),
    ParamSpec::choice(REST, "Rest", REST_LABELS, 0.0),
    ParamSpec::knob(BOUNCE, "Bounce rate", (60.0, 120.0), 90.0, "ms", false),
    ParamSpec::knob(BOW_FORCE, "Bow force", (0.0, 1.0), 0.5, "", false),
    ParamSpec::knob(BOW_SPEED, "Bow speed", (0.02, 0.6), 0.08, "m/s", true),
    ParamSpec::knob(BOW_GRIP, "Bow grip", (0.0, 1.0), 0.0, "", false),
    ParamSpec::knob(BOW_ATTACK, "Bow attack", (10.0, 600.0), 10.0, "ms", true),
    ParamSpec::choice(STROKE, "Stroke", STROKE_LABELS, 0.0),
    ParamSpec::knob(KEY_FOLLOW, "Key follow", (0.0, 1.0), 0.4, "", false),
    ParamSpec::knob(
        UNISON_DETUNE,
        "Unison detune",
        (0.0, 6.0),
        crate::defaults::UNISON_SPREAD_CENTS,
        "ct",
        false,
    ),
    ParamSpec::knob(POSITION, "Pick position", (1.0, 17.5), 6.0, "cm", false),
    ParamSpec::choice(POSITION + 1, "Pick pin", PIN_LABELS, 1.0),
    ParamSpec::knob(
        POSITION + 2,
        "Finger position",
        (1.0, 17.5),
        6.0,
        "cm",
        false,
    ),
    ParamSpec::choice(POSITION + 3, "Finger pin", PIN_LABELS, 1.0),
    ParamSpec::knob(
        POSITION + 4,
        "Hammer position",
        (1.0, 17.5),
        4.375,
        "cm",
        false,
    ),
    ParamSpec::choice(POSITION + 5, "Hammer pin", PIN_LABELS, 0.0),
    // The bow never nearer the bridge than 5 % of the string (Bram #10).
    ParamSpec::knob(
        POSITION + 6,
        "Bow position",
        (1.75, 17.5),
        8.75,
        "cm",
        false,
    ),
    ParamSpec::choice(POSITION + 7, "Bow pin", PIN_LABELS, 0.0),
    ParamSpec::knob(
        DAMPER_POSITION,
        "Damper position",
        (1.0, 17.5),
        3.5,
        "cm",
        false,
    ),
    ParamSpec::choice(DAMPER_POSITION + 1, "Damper pin", PIN_LABELS, 0.0),
    ParamSpec::slider(KEY_VEL, "Protrusion key"),
    ParamSpec::slider(KEY_VEL + 1, "Protrusion vel"),
    ParamSpec::slider(KEY_VEL + 2, "Pick stiffness key"),
    ParamSpec::slider(KEY_VEL + 3, "Pick stiffness vel"),
    ParamSpec::slider(KEY_VEL + 4, "Hammer mass key"),
    ParamSpec::slider(KEY_VEL + 5, "Hammer mass vel"),
    ParamSpec::slider(KEY_VEL + 6, "Hardness key"),
    ParamSpec::slider(KEY_VEL + 7, "Hardness vel"),
    ParamSpec::slider(KEY_VEL + 8, "Bow force key"),
    ParamSpec::slider(KEY_VEL + 9, "Bow force vel"),
    ParamSpec::slider(KEY_VEL + 10, "Bow speed key"),
    ParamSpec::slider(KEY_VEL + 11, "Bow speed vel"),
    ParamSpec::slider(KEY_VEL + 12, "Position key"),
    ParamSpec::slider(KEY_VEL + 13, "Position vel"),
    ParamSpec::slider(KEY_VEL + 14, "Damper mass key"),
    ParamSpec::slider(KEY_VEL + 15, "Damper mass vel"),
    ParamSpec::slider(KEY_VEL + 16, "Damper position key"),
    ParamSpec::slider(KEY_VEL + 17, "Damper position vel"),
    ParamSpec::slider(KEY_VEL + 18, "Damping key"),
    ParamSpec::slider(KEY_VEL + 19, "Damping vel"),
    ParamSpec::slider(KEY_VEL + 20, "Brightness key"),
    ParamSpec::slider(KEY_VEL + 21, "Brightness vel"),
    ParamSpec::choice(SUSTAIN, "Sustain", SUSTAIN_LABELS, 0.0),
    ParamSpec::knob(
        DAMPER_STIFFNESS,
        "Damper stiffness",
        (1e3, 1e5),
        1e4,
        "N/m",
        true,
    ),
    ParamSpec::knob(
        DAMPER_DAMPING,
        "Damper damping",
        (0.1, 20.0),
        10.0,
        "s/m",
        true,
    ),
    ParamSpec::choice(BEND_RANGE, "Bend range", BEND_RANGE_LABELS, 0.0),
    ParamSpec::knob(VIB_RATE, "Vib rate", (0.5, 12.0), 5.5, "Hz", true),
    ParamSpec::knob(VIB_DEPTH, "Vib depth", (0.0, 100.0), 0.0, "ct", false),
    ParamSpec::knob(VIB_DELAY, "Vib delay", (0.0, 2.0), 0.3, "s", false),
    ParamSpec::knob(VIB_ATTACK, "Vib attack", (0.0, 2.0), 0.4, "s", false),
    ParamSpec::knob(VIB_MOD, "Vib mod wheel", (0.0, 1.0), 0.0, "", false),
    ParamSpec::knob(VIB_ERROR, "Vib error", (0.0, 1.0), 0.2, "", false),
    ParamSpec::knob(OUTPUT, "Output", (-24.0, 12.0), 0.0, "dB", false),
    ParamSpec::choice(STRINGS, "Strings", STRINGS_LABELS, 0.0),
    ParamSpec::knob(AGE, "Age", (0.0, 1.0), 0.0, "", false),
    ParamSpec::choice(VOICE_MODE, "Voice mode", VOICE_MODE_LABELS, 0.0),
    ParamSpec::knob(KEY_SPREAD, "Key spread", (0.0, 3.0), 1.0, "cm", false),
    ParamSpec::choice(TERMINATION, "Termination", TERMINATION_LABELS, 0.0),
    ParamSpec::knob(STOP_MASS, "Stop mass", (0.25, 4.0), 1.0, "x", true),
    ParamSpec::knob(
        STOP_STIFFNESS,
        "Stop stiffness",
        (0.25, 4.0),
        1.0,
        "x",
        true,
    ),
    ParamSpec::knob(
        FRET_STIFFNESS,
        "Fret stiffness",
        (0.25, 4.0),
        1.0,
        "x",
        true,
    ),
    ParamSpec::knob(BUZZ, "Buzz gap", (0.1, 2.0), 0.3, "mm", false),
    ParamSpec::knob(SEEK, "Seek", (0.0, 40.0), 15.0, "ct", false),
    ParamSpec::choice(BG_RANGE, "Background range", BG_RANGE_LABELS, 0.0),
    ParamSpec::knob(BG_AMOUNT, "Background amount", (0.0, 1.0), 0.5, "", false),
    ParamSpec::choice(SHAPE, "Shape", SHAPE_LABELS, 1.0),
    ParamSpec::knob(SIZE, "Size", (0.3, 3.0), 1.0, "m", true),
    ParamSpec::knob(THICKNESS, "Thickness", (1.5, 12.0), 3.0, "mm", true),
    ParamSpec::knob(MATERIAL_X, "Material x", (0.0, 1.0), 0.0, "", false),
    ParamSpec::knob(MATERIAL_Y, "Material y", (0.0, 1.0), 0.0, "", false),
    ParamSpec::choice(HOLE_COUNT, "Holes", HOLE_COUNT_LABELS, 0.0),
    ParamSpec::knob(HOLE_SIZE, "Hole size", (10.0, 120.0), 100.0, "mm", true),
    ParamSpec::knob(
        BRIDGE_MOBILITY,
        "Bridge mobility",
        (0.25, 4.0),
        1.0,
        "x",
        true,
    ),
    ParamSpec::knob(STRAIN, "Strain", (0.0, 1.0), 0.0, "", false),
    ParamSpec::knob(LID, "Lid", (0.0, 1.0), 1.0, "", false),
    ParamSpec::choice(AUTO_STRETCH, "Auto-stretch", OFF_ON_LABELS, 0.0),
    ParamSpec::knob(
        BG_DAMPING,
        "Background damping",
        (0.2, 30.0),
        4.0,
        "s",
        true,
    ),
    ParamSpec::knob(
        BG_BRIGHTNESS,
        "Background brightness",
        (0.0, 1.0),
        0.5,
        "",
        false,
    ),
    ParamSpec::knob(
        BG_STIFFNESS,
        "Background stiffness",
        (0.0, 1.0),
        STIFFNESS_DEFAULT_KNOB,
        "",
        false,
    ),
    ParamSpec::choice(
        SYMPATHETIC_COUNT,
        "Sympathetic strings",
        SYMPATHETIC_COUNT_LABELS,
        0.0,
    ),
    ParamSpec::knob(ROOT, "Root", (24.0, 96.0), 48.0, "note", false),
    ParamSpec::knob(TEMPERED, "Pure-Tempered", (0.0, 1.0), 0.0, "", false),
    ParamSpec::knob(SYM_RESONANCE, "Resonance", (0.25, 4.0), 1.0, "x", true),
    ParamSpec::choice(TUNED_TO, "Tuned to", TUNED_TO_LABELS, 0.0),
    ParamSpec::choice(MICS, "Mics", MICS_LABELS, 1.0),
    ParamSpec::choice(
        sym_param(0, sym::RATIO),
        "Sym 1 ratio",
        JUST_RATIO_LABELS,
        0.0,
    ),
    ParamSpec::choice(
        sym_param(0, sym::OCTAVE),
        "Sym 1 octave",
        OCTAVE_LABELS,
        2.0,
    ),
    ParamSpec::knob(
        sym_param(0, sym::DAMPING),
        "Sym 1 damping",
        (0.2, 30.0),
        6.0,
        "s",
        true,
    ),
    ParamSpec::knob(
        sym_param(0, sym::BRIGHTNESS),
        "Sym 1 brightness",
        (0.0, 1.0),
        0.5,
        "",
        false,
    ),
    ParamSpec::knob(
        sym_param(0, sym::COUPLING),
        "Sym 1 coupling",
        (0.25, 4.0),
        1.0,
        "x",
        true,
    ),
    ParamSpec::knob(
        sym_param(0, sym::PLACE),
        "Sym 1 place",
        (0.0, 1.0),
        0.55,
        "",
        false,
    ),
    ParamSpec::knob(sym_param(0, sym::P), "Sym 1 p", (0.0, 64.0), 0.0, "", false),
    ParamSpec::knob(sym_param(0, sym::Q), "Sym 1 q", (1.0, 64.0), 1.0, "", false),
    ParamSpec::choice(
        sym_param(1, sym::RATIO),
        "Sym 2 ratio",
        JUST_RATIO_LABELS,
        7.0,
    ),
    ParamSpec::choice(
        sym_param(1, sym::OCTAVE),
        "Sym 2 octave",
        OCTAVE_LABELS,
        1.0,
    ),
    ParamSpec::knob(
        sym_param(1, sym::DAMPING),
        "Sym 2 damping",
        (0.2, 30.0),
        6.0,
        "s",
        true,
    ),
    ParamSpec::knob(
        sym_param(1, sym::BRIGHTNESS),
        "Sym 2 brightness",
        (0.0, 1.0),
        0.5,
        "",
        false,
    ),
    ParamSpec::knob(
        sym_param(1, sym::COUPLING),
        "Sym 2 coupling",
        (0.25, 4.0),
        1.0,
        "x",
        true,
    ),
    ParamSpec::knob(
        sym_param(1, sym::PLACE),
        "Sym 2 place",
        (0.0, 1.0),
        0.64,
        "",
        false,
    ),
    ParamSpec::knob(sym_param(1, sym::P), "Sym 2 p", (0.0, 64.0), 0.0, "", false),
    ParamSpec::knob(sym_param(1, sym::Q), "Sym 2 q", (1.0, 64.0), 1.0, "", false),
    ParamSpec::choice(
        sym_param(2, sym::RATIO),
        "Sym 3 ratio",
        JUST_RATIO_LABELS,
        5.0,
    ),
    ParamSpec::choice(
        sym_param(2, sym::OCTAVE),
        "Sym 3 octave",
        OCTAVE_LABELS,
        1.0,
    ),
    ParamSpec::knob(
        sym_param(2, sym::DAMPING),
        "Sym 3 damping",
        (0.2, 30.0),
        6.0,
        "s",
        true,
    ),
    ParamSpec::knob(
        sym_param(2, sym::BRIGHTNESS),
        "Sym 3 brightness",
        (0.0, 1.0),
        0.5,
        "",
        false,
    ),
    ParamSpec::knob(
        sym_param(2, sym::COUPLING),
        "Sym 3 coupling",
        (0.25, 4.0),
        1.0,
        "x",
        true,
    ),
    ParamSpec::knob(
        sym_param(2, sym::PLACE),
        "Sym 3 place",
        (0.0, 1.0),
        0.72,
        "",
        false,
    ),
    ParamSpec::knob(sym_param(2, sym::P), "Sym 3 p", (0.0, 64.0), 0.0, "", false),
    ParamSpec::knob(sym_param(2, sym::Q), "Sym 3 q", (1.0, 64.0), 1.0, "", false),
    ParamSpec::choice(
        sym_param(3, sym::RATIO),
        "Sym 4 ratio",
        JUST_RATIO_LABELS,
        4.0,
    ),
    ParamSpec::choice(
        sym_param(3, sym::OCTAVE),
        "Sym 4 octave",
        OCTAVE_LABELS,
        1.0,
    ),
    ParamSpec::knob(
        sym_param(3, sym::DAMPING),
        "Sym 4 damping",
        (0.2, 30.0),
        6.0,
        "s",
        true,
    ),
    ParamSpec::knob(
        sym_param(3, sym::BRIGHTNESS),
        "Sym 4 brightness",
        (0.0, 1.0),
        0.5,
        "",
        false,
    ),
    ParamSpec::knob(
        sym_param(3, sym::COUPLING),
        "Sym 4 coupling",
        (0.25, 4.0),
        1.0,
        "x",
        true,
    ),
    ParamSpec::knob(
        sym_param(3, sym::PLACE),
        "Sym 4 place",
        (0.0, 1.0),
        0.8,
        "",
        false,
    ),
    ParamSpec::knob(sym_param(3, sym::P), "Sym 4 p", (0.0, 64.0), 0.0, "", false),
    ParamSpec::knob(sym_param(3, sym::Q), "Sym 4 q", (1.0, 64.0), 1.0, "", false),
    ParamSpec::steps(
        slot_param(STEP, 1),
        "String 2 step",
        (-24.0, 24.0),
        0.0,
        "st",
    ),
    ParamSpec::knob(
        slot_param(FINE, 1),
        "String 2 fine",
        (-100.0, 100.0),
        0.0,
        "ct",
        false,
    ),
    ParamSpec::knob(
        slot_param(DAMPING, 1),
        "String 2 damping",
        (-30.0, 30.0),
        0.0,
        "s",
        false,
    ),
    ParamSpec::knob(
        slot_param(BRIGHTNESS, 1),
        "String 2 brightness",
        (-1.0, 1.0),
        0.0,
        "",
        false,
    ),
    ParamSpec::knob(
        slot_param(STIFFNESS, 1),
        "String 2 stiffness",
        (-1.0, 1.0),
        0.0,
        "",
        false,
    ),
    ParamSpec::steps(
        slot_param(STEP, 2),
        "String 3 step",
        (-24.0, 24.0),
        0.0,
        "st",
    ),
    ParamSpec::knob(
        slot_param(FINE, 2),
        "String 3 fine",
        (-100.0, 100.0),
        0.0,
        "ct",
        false,
    ),
    ParamSpec::knob(
        slot_param(DAMPING, 2),
        "String 3 damping",
        (-30.0, 30.0),
        0.0,
        "s",
        false,
    ),
    ParamSpec::knob(
        slot_param(BRIGHTNESS, 2),
        "String 3 brightness",
        (-1.0, 1.0),
        0.0,
        "",
        false,
    ),
    ParamSpec::knob(
        slot_param(STIFFNESS, 2),
        "String 3 stiffness",
        (-1.0, 1.0),
        0.0,
        "",
        false,
    ),
    ParamSpec::choice(QUALITY, "Quality", QUALITY_LABELS, 0.0),
];

/// Every exposed parameter: the base list, then the eight rattle slots,
/// then the two mics.
pub const PARAMS: &[ParamSpec] = &ALL_PARAMS;
const ALL_COUNT: usize = BASE_PARAMS.len() + RATTLE_PARAMS.len() + MIC_PARAMS.len();
// A const, not a static: `INDEX` below is built from it at compile time.
// Only ever used behind `PARAMS`'s reference, so it exists once.
#[allow(clippy::large_const_arrays)]
const ALL_PARAMS: [ParamSpec; ALL_COUNT] = {
    let mut out = [RATTLE_PARAMS[0]; ALL_COUNT];
    let mut i = 0;
    while i < BASE_PARAMS.len() {
        out[i] = BASE_PARAMS[i];
        i += 1;
    }
    let mut j = 0;
    while j < RATTLE_PARAMS.len() {
        out[i + j] = RATTLE_PARAMS[j];
        j += 1;
    }
    let mut k = 0;
    while k < MIC_PARAMS.len() {
        out[i + j + k] = MIC_PARAMS[k];
        k += 1;
    }
    out
};

/// The Stiffness knob's (inharmonicity B at A4) default position and the
/// B it reads there, and the top of its range (plan 4.1: 0..0.02).
pub const STIFFNESS_DEFAULT_KNOB: f64 = 0.4;
pub const STIFFNESS_DEFAULT_B: f64 = 0.0005;
pub const STIFFNESS_MAX_B: f64 = 0.02;

/// B at A4 for a Stiffness knob position `t` (0..1). Log above zero, so
/// the realistic 1e-5..1e-3 range gets most of the travel (linear put it
/// in the first 5 %): exactly 0 at the bottom, 0.0005 at 40 %, 0.02 at
/// the top, ~4.3e-5 just above zero.
pub fn stiffness_from_knob(t: f64) -> f64 {
    if !t.is_finite() || t <= 0.0 {
        return 0.0;
    }
    let t = t.min(1.0);
    let span = (STIFFNESS_MAX_B / STIFFNESS_DEFAULT_B).ln() / (1.0 - STIFFNESS_DEFAULT_KNOB);
    STIFFNESS_DEFAULT_B * (span * (t - STIFFNESS_DEFAULT_KNOB)).exp()
}

/// The knob position that reads `b` (the inverse; 0 for b <= 0).
pub fn stiffness_to_knob(b: f64) -> f64 {
    if !b.is_finite() || b <= 0.0 {
        return 0.0;
    }
    let span = (STIFFNESS_MAX_B / STIFFNESS_DEFAULT_B).ln() / (1.0 - STIFFNESS_DEFAULT_KNOB);
    ((b / STIFFNESS_DEFAULT_B).ln() / span + STIFFNESS_DEFAULT_KNOB).clamp(0.0, 1.0)
}

/// Which Key/Vel slider `id` is: (pair, is the Vel slider).
pub fn key_vel(id: u32) -> Option<(usize, bool)> {
    let offset = id.checked_sub(KEY_VEL)? as usize;
    (offset < 2 * kv::COUNT).then_some((offset / 2, offset % 2 == 1))
}

/// Ids stay below this (the mic block ends at 4199).
const ID_LIMIT: usize = 5000;
/// [`PARAMS`] index by id, built at compile time: `get` is called many
/// times per sub-block, and a linear search over ~150 params was not free.
const INDEX: [u16; ID_LIMIT] = {
    let mut table = [u16::MAX; ID_LIMIT];
    let mut i = 0;
    while i < PARAMS.len() {
        table[PARAMS[i].id as usize] = i as u16;
        i += 1;
    }
    table
};

/// Index of `id` in [`PARAMS`].
pub fn index_of(id: u32) -> Option<usize> {
    match INDEX.get(id as usize) {
        Some(&i) if i != u16::MAX => Some(i as usize),
        _ => None,
    }
}

pub fn spec(id: u32) -> Option<&'static ParamSpec> {
    PARAMS.iter().find(|p| p.id == id)
}

/// Clamps `value` into `spec`'s range, rounding a choice to its step;
/// `None` for a non-finite value.
pub fn sanitize(spec: &ParamSpec, value: f64) -> Option<f64> {
    if !value.is_finite() {
        return None;
    }
    let v = value.clamp(spec.min, spec.max);
    Some(if spec.is_stepped() { v.round() } else { v })
}

/// Values for every parameter, indexed like [`PARAMS`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParamValues(pub [f64; PARAMS.len()]);

impl Default for ParamValues {
    fn default() -> Self {
        Self(std::array::from_fn(|i| PARAMS[i].default))
    }
}

impl ParamValues {
    pub fn get(&self, id: u32) -> f64 {
        index_of(id).map_or(0.0, |i| self.0[i])
    }

    /// Sets `id`, clamped to its range (a choice rounded to its step);
    /// non-finite values are ignored.
    pub fn set(&mut self, id: u32, value: f64) {
        if let Some(i) = index_of(id) {
            if let Some(v) = sanitize(&PARAMS[i], value) {
                self.0[i] = v;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Strings 2 and 3 hold offsets from the main row: Step and Fine add,
    /// Damping, Brightness and Stiffness add and stay in the knob's range.
    #[test]
    fn slot_rows_are_offsets_from_the_main_row() {
        let mut v = ParamValues::default();
        assert_eq!(slot_value(&v, DAMPING, 1), v.get(DAMPING), "0 = the same");
        v.set(DAMPING, 10.0);
        v.set(slot_param(DAMPING, 1), 2.5);
        v.set(slot_param(DAMPING, 2), 29.0);
        assert_eq!(slot_value(&v, DAMPING, 0), 10.0);
        assert_eq!(slot_value(&v, DAMPING, 1), 12.5);
        assert_eq!(slot_value(&v, DAMPING, 2), 30.0, "held to the range");
        v.set(BRIGHTNESS, 0.3);
        v.set(slot_param(BRIGHTNESS, 1), -0.5);
        assert_eq!(slot_value(&v, BRIGHTNESS, 1), 0.0);
        v.set(STEP, 2.0);
        v.set(FINE, 10.0);
        v.set(slot_param(STEP, 1), -5.0);
        v.set(slot_param(FINE, 1), 20.0);
        assert!((tuning(&v, 0) - 2.1).abs() < 1e-12);
        assert!((tuning(&v, 1) - (2.1 - 5.0 + 0.2)).abs() < 1e-12);
    }

    #[test]
    fn ids_are_unique_and_defaults_in_range() {
        for (i, p) in PARAMS.iter().enumerate() {
            assert!(p.min <= p.default && p.default <= p.max, "{}", p.name);
            assert!(PARAMS[i + 1..].iter().all(|q| q.id != p.id), "{}", p.name);
            assert!(
                PARAMS[i + 1..].iter().all(|q| q.name != p.name),
                "{}",
                p.name
            );
        }
        let mut v = ParamValues::default();
        v.set(DAMPING, 1e9);
        assert_eq!(v.get(DAMPING), 30.0);
        v.set(DAMPING, f64::NAN);
        assert_eq!(v.get(DAMPING), 30.0);
    }

    /// Plan 29 unit 1: every default position is valid on every template:
    /// the rattles sit on the board, the Init mics stand close outside it,
    /// a pair mirrored about the player's line.
    #[test]
    fn default_positions_are_valid_on_every_template() {
        use crate::canvas::{self, Zone};
        let v = ParamValues::default();
        for outline in canvas::outlines() {
            for s in 0..MAX_RATTLES {
                let p = rattle_params(&v, s);
                let c = canvas::plate_to_canvas(outline.template, (p.x, p.y));
                let inside = outline.signed_distance(c);
                assert!(
                    inside < -0.02,
                    "{:?} rattle {s}: {inside}",
                    outline.template
                );
            }
            for m in 0..MAX_MICS {
                let travel = v.get(mic_param(m, mic::DISTANCE));
                let angle = v.get(mic_param(m, mic::ANGLE));
                assert_eq!(canvas::zone_of_travel(travel), Zone::Close);
                let pos = canvas::mic_position(&outline, angle, travel);
                let s = outline.signed_distance(pos);
                assert!(
                    (0.1..=0.16).contains(&s),
                    "{:?} mic {m}: s {s}",
                    outline.template
                );
            }
            assert_eq!(
                v.get(mic_param(0, mic::ANGLE)),
                -v.get(mic_param(1, mic::ANGLE))
            );
        }
        assert!(two_mics(&v));
        assert!((0..MAX_RATTLES).all(|s| !rattle_on(&v, s)));
        // The Init is the Close pair setup; every setup is a valid,
        // mirrored pair in its zone.
        assert_eq!(mic_setup_of(&v), Some(0));
        for (i, setup) in MIC_SETUPS.iter().enumerate() {
            let mut w = ParamValues::default();
            for (id, x) in mic_setup_values(setup) {
                w.set(id, x);
            }
            assert_eq!(mic_setup_of(&w), Some(i), "{}", setup.name);
            assert_eq!(
                w.get(mic_param(0, mic::ANGLE)),
                -w.get(mic_param(1, mic::ANGLE))
            );
        }
    }

    #[test]
    fn stiffness_map_puts_the_default_at_40_percent_and_round_trips() {
        assert_eq!(stiffness_from_knob(0.0), 0.0);
        assert!((stiffness_from_knob(0.4) - 0.0005).abs() < 1e-15);
        assert!((stiffness_from_knob(1.0) - 0.02).abs() < 1e-12);
        let low = stiffness_from_knob(1e-9);
        assert!((4e-5..5e-5).contains(&low), "{low}");
        for t in [0.05, 0.3, 0.4, 0.77, 1.0] {
            assert!((stiffness_to_knob(stiffness_from_knob(t)) - t).abs() < 1e-12);
        }
    }
}
