//! Slim Luthier's dedicated panel (plan `20260925.Luthier.md` sections
//! 13 and 29). TriadicSynth's vocabulary (`titled_pane`, label-over-knob
//! columns, pills) in a warm variant — walnut pane fill, brass accent,
//! cream text — applied as a `visuals_mut` override around just this
//! panel. Laid out wide (the 960 pt tall screens): the Top view on the
//! left, String | Play over Inspector | Global on the right.
//!
//! - Top strip: the Eco / High tier pills, the **Workshop** toggle, and
//!   the voices / CPU budget readout with its bar.
//! - "Top view" (`canvas`, `top_view`, `ruler`): where things are. The
//!   palette row (+ Rattle, + Mic 2, 1 mic / 2 mics), the canvas (the
//!   cabinet, its strings, rattles and mics, every one draggable), the
//!   info line under it and the string ruler (the exciter's position
//!   along the selected string).
//! - "String": the excited-string selector (1-3, with - / +), then the
//!   selected string's Step and Fine (TriadicSynth's tuning pair, shared)
//!   over its Damping, Brightness, Stiffness.
//! - "Play": the exciter; the Termination (Open / Fingered / Fretted);
//!   the damper, Sustain and the exciter's context pills (a hammer's Rest,
//!   a pick's or finger's Stroke); then the exciter's own pair, Dynamics,
//!   Release and Mechanics. A bow shows Vib rate / Vib depth
//!   in place of Dynamics / Release (plan 13).
//! - "Inspector": whatever the canvas selected, its kind tabs (Cabinet /
//!   Rattles / Mics / Sym) on its heading's line. The Cabinet: Shape and
//!   hole count pills, Size, Thickness, Hole size, Strain and the Material
//!   pad (Spruce / Cedar / Maple / Mahogany, bilinear: voicing). A rattle:
//!   its selector and strikes a second, Weight, Gap, Stiffness, Tone. A
//!   mic: which one, one or two, its pattern, Level and Distance. A
//!   sympathetic string: what it is, in words.
//! - "Global": how many sympathetic strings (0-4, each adding the next
//!   interval over the Root: octave, fifth, fourth, major third) and what
//!   they tune to (Root / Played), Root, Resonance, Age, Output.
//! - A small counters row under the panes: the engine's guards.
//!
//! **Workshop** (off by default, UI state only — a preset never depends
//! on it) opens the tier-3 rows in every pane at once: key follow; the
//! hammer's felt and bounce, Bow grip, the termination's values and the
//! buzz gap, the damper's own values, vibrato shaping; on the ruler the
//! damper, the *Fix. Pos* pins and the positions' Key/Vel pairs; Voice
//! mode, the bend range and Pure-Tempered; the cabinet's Bridge mobility,
//! Key spread, Auto-stretch and the background strings (Off / Near /
//! Wide, amount, their own values); a rattle's Edginess; a mic's Angle
//! and Aim; a sympathetic string's ratio pills, octave, typed `p/q`,
//! Damping, Brightness and Coupling (its selector's dot marks a ratio
//! set here, a double-click hands it back to the count); and the Key/Vel
//! mini-slider pair under every knob that has one. A slider follows its
//! macro (Dynamics / Key follow) until touched; a detached one shows a
//! dot, and a double-click hands it back to the macro.
//!
//! With Workshop off no pane (no inspector kind) shows more than 9 knobs
//! or 3 pill rows (the plan's intuitiveness rule, test 34). Every pane is
//! described as data (`Pane`), which both the drawing and that test walk.
//! Controls are found by name, the plugin's `clap.params` names; a knob
//! of "the selected string" names its param through [`Name`].

use eframe::egui;

use crate::effects::find_control as find;

mod canvas;
mod ruler;
mod top_view;

use super::panel_probe::{measure_once, probe_frame_styled, MEASURED_SIZE_SAFETY_MARGIN};
use super::preset_ui::{preset_bar, PresetHost, PresetTarget};
use super::widgets::{
    button_pill, knob_control_ui, pan_knob_control_ui, percent_of_control, step_fine_knobs,
    step_fine_width, titled_pane, widget_state_scope, KnobFormat, KnobSize, WidgetState,
    FINE_FORMAT, PILL_HEIGHT, PILL_SPACING, STEP_FORMAT,
};
use super::widgets::{control_pill_row, indexed_pills};
use super::widgets::{pane_heading, pill_row, pill_width_padded, styled_pane, text_width};
use crate::effects;
use crate::plugin_readouts::LuthierReadout;
use physmod_core::params::{self as lp, kv};

/// The warm variant (plan 13): a walnut pane fill with brass rings.
const WALNUT: egui::Color32 = egui::Color32::from_rgb(78, 54, 38);
const BRASS: egui::Color32 = egui::Color32::from_rgb(198, 162, 84);
const CREAM: egui::Color32 = egui::Color32::from_rgb(238, 226, 204);
const OVER_BUDGET: egui::Color32 = egui::Color32::from_rgb(200, 80, 60);
const ROW_GAP: f32 = 4.0;
/// Room beside a knob column's own label, so neighbouring labels never
/// touch.
const COLUMN_PADDING: f32 = 8.0;
/// The budget bar in the top strip.
const BUDGET_BAR_HEIGHT: f32 = 6.0;
const BUDGET_BAR_WIDTH: f32 = 90.0;
/// Room a pill leaves around its label (the shared 26 px pill fits
/// "Sync"'s ~24 px measured label with ~2 px spare; these labels are
/// longer, so pills here size to the widest label plus this).
const PILL_PADDING: f32 = 10.0;
/// One Key/Vel mini-slider row: a letter, the bar, the detached dot.
const KV_ROW_HEIGHT: f32 = 10.0;
const KV_LETTER_WIDTH: f32 = 9.0;
const KV_DOT_WIDTH: f32 = 7.0;
const KV_MIN_BAR_WIDTH: f32 = 24.0;

/// Most excited strings a note plays, and most placed sympathetic ones.
const MAX_EXCITED: usize = 3;
const MAX_SYMPATHETIC: usize = 4;
const MAX_RATTLES: usize = lp::MAX_RATTLES;
/// The Material pad's side (px).
const PAD_SIZE: f32 = 64.0;

/// Which strings the panes show: the exciter, the selected excited
/// string and the selected sympathetic one.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Selection {
    exciter: usize,
    string: usize,
    sym: usize,
    rattle: usize,
    mic: usize,
    /// The canvas's selection: what the inspector shows.
    inspected: canvas::Inspected,
}

/// Where a knob's or a pill's param name comes from.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Name {
    Fixed(&'static str),
    /// A String-row param of the selected excited string: slot 0's name,
    /// and the rest's "String {n} {suffix}".
    Excited(&'static str, &'static str),
    /// A param of the selected sympathetic string, "Sym {n} {suffix}".
    Sym(&'static str),
    /// A param of the selected rattle, "Rattle {n} {suffix}".
    Rattle(&'static str),
    /// A param of the selected mic, "Mic {n} {suffix}".
    Mic(&'static str),
}

impl Name {
    fn resolve(self, sel: Selection) -> String {
        match self {
            Name::Fixed(name) => name.to_string(),
            Name::Excited(first, _) if sel.string == 0 => first.to_string(),
            Name::Excited(_, suffix) => format!("String {} {suffix}", sel.string + 1),
            Name::Sym(suffix) => format!("Sym {} {suffix}", sel.sym + 1),
            Name::Rattle(suffix) => format!("Rattle {} {suffix}", sel.rattle + 1),
            Name::Mic(suffix) => format!("Mic {} {suffix}", sel.mic + 1),
        }
    }

    /// Whether the name follows a selector (it greys out with its pane
    /// when the selected string or rattle isn't placed).
    fn per_selection(self) -> bool {
        matches!(self, Name::Sym(_) | Name::Rattle(_) | Name::Mic(_))
    }
}

/// One knob: its param, the label over it, how it reads and its Key/Vel
/// pair (an index into `params::KEY_VEL_PAIRS`), if it has one.
struct Knob {
    param: Name,
    label: &'static str,
    size: KnobSize,
    format: fn(&effects::EffectControl) -> KnobFormat,
    centered: bool,
    kv: Option<usize>,
    /// A 2D pad instead of a knob: `param` is its x, this its y.
    pad: Option<&'static str>,
}

/// The Key/Vel pairs' shared name ("<name> key", "<name> vel"): the
/// plugin's own table.
fn kv_pair_name(pair: usize) -> &'static str {
    lp::KEY_VEL_PAIRS[pair].0
}

const fn raw(decimals: usize, suffix: &'static str) -> KnobFormat {
    KnobFormat::Raw { decimals, suffix }
}

const fn log_raw(decimals: usize, suffix: &'static str) -> KnobFormat {
    KnobFormat::LogRaw { decimals, suffix }
}

const fn named(
    param: Name,
    label: &'static str,
    format: fn(&effects::EffectControl) -> KnobFormat,
    kv: Option<usize>,
) -> Knob {
    Knob {
        param,
        label,
        size: KnobSize::L,
        format,
        centered: false,
        kv,
        pad: None,
    }
}

const fn knob(
    param: &'static str,
    label: &'static str,
    format: fn(&effects::EffectControl) -> KnobFormat,
    kv: Option<usize>,
) -> Knob {
    named(Name::Fixed(param), label, format, kv)
}

/// A Workshop knob: the medium size, so the tier-3 rows read as detail.
const fn small(
    param: &'static str,
    label: &'static str,
    format: fn(&effects::EffectControl) -> KnobFormat,
    kv: Option<usize>,
) -> Knob {
    Knob {
        size: KnobSize::M,
        ..knob(param, label, format, kv)
    }
}

/// The Stiffness knob's position 0..1 shown as B at A4 in thousandths
/// (the plugin's own map, `params::stiffness_from_knob`).
fn stiffness_number(t: f32) -> String {
    format!("{:.3}", lp::stiffness_from_knob(t as f64) * 1e3)
}

fn stiffness_show(t: f32) -> String {
    format!("{} x1e-3", stiffness_number(t))
}

/// A typed B in thousandths back to the knob position.
fn stiffness_position(thousandths: f32) -> f32 {
    lp::stiffness_to_knob(thousandths as f64 * 1e-3) as f32
}

const STIFFNESS_FORMAT: fn(&effects::EffectControl) -> KnobFormat = |_| KnobFormat::Mapped {
    show: stiffness_show,
    number: stiffness_number,
    from_number: stiffness_position,
};

const NOTE_NAMES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

/// A MIDI note as its name, C4 = 60 (the plugin shows it the same way).
fn note_name(v: f32) -> String {
    let n = v.round() as i64;
    format!(
        "{}{}",
        NOTE_NAMES[n.rem_euclid(12) as usize],
        n.div_euclid(12) - 1
    )
}

fn note_number(v: f32) -> String {
    format!("{:.0}", v.round())
}

fn identity(v: f32) -> f32 {
    v
}

const NOTE_FORMAT: fn(&effects::EffectControl) -> KnobFormat = |_| KnobFormat::Mapped {
    show: note_name,
    number: note_number,
    from_number: identity,
};

// Every knob, once.

// Step and Fine (drawn by `widgets::step_fine_knobs`: these give their
// names and let the intuitiveness test count them).
const STEP: Knob = Knob {
    centered: true,
    ..named(Name::Excited("Step", "step"), "step", |_| STEP_FORMAT, None)
};
const FINE: Knob = Knob {
    centered: true,
    ..named(Name::Excited("Fine", "fine"), "fine", |_| FINE_FORMAT, None)
};
/// Strings 2 and 3 ("String {n} ..."): their Damping, Brightness and
/// Stiffness are signed offsets from string 1's row, 0 at the centre.
fn is_offset_row(control: &effects::EffectControl) -> bool {
    let rows = lp::slot_param(lp::STRING_0, 1)..lp::slot_param(lp::STRING_0, MAX_EXCITED + 1);
    lp::PARAMS
        .iter()
        .find(|p| *p.name == *control.name())
        .is_some_and(|p| rows.contains(&p.id))
}

fn signed_seconds_show(v: f32) -> String {
    format!("{v:+.2} s")
}

fn signed_seconds_number(v: f32) -> String {
    format!("{v:+.2}")
}

fn signed_percent_show(v: f32) -> String {
    format!("{:+.0} %", v * 100.0)
}

fn signed_percent_number(v: f32) -> String {
    format!("{:+.0}", v * 100.0)
}

fn percent_to_unit(v: f32) -> f32 {
    v / 100.0
}

const SIGNED_SECONDS: KnobFormat = KnobFormat::Mapped {
    show: signed_seconds_show,
    number: signed_seconds_number,
    from_number: identity,
};
const SIGNED_PERCENT: KnobFormat = KnobFormat::Mapped {
    show: signed_percent_show,
    number: signed_percent_number,
    from_number: percent_to_unit,
};

const DAMPING: Knob = named(
    Name::Excited("Damping", "damping"),
    "Damping",
    |c| {
        if is_offset_row(c) {
            SIGNED_SECONDS
        } else {
            log_raw(2, " s")
        }
    },
    Some(kv::DAMPING),
);
const BRIGHTNESS: Knob = named(
    Name::Excited("Brightness", "brightness"),
    "Brightness",
    |c| {
        if is_offset_row(c) {
            SIGNED_PERCENT
        } else {
            percent_of_control(c)
        }
    },
    Some(kv::BRIGHTNESS),
);
const STIFFNESS: Knob = named(
    Name::Excited("Stiffness", "stiffness"),
    "Stiffness",
    |c| {
        if is_offset_row(c) {
            SIGNED_PERCENT
        } else {
            STIFFNESS_FORMAT(c)
        }
    },
    None,
);
const PROTRUSION: Knob = knob(
    "Protrusion",
    "Protrusion",
    |_| raw(1, " mm"),
    Some(kv::PROTRUSION),
);
const PICK_STIFFNESS: Knob = knob(
    "Pick stiffness",
    "Pick stiffness",
    |_| log_raw(0, " N/m"),
    Some(kv::PICK_STIFFNESS),
);
// A finger shares the pick's pairs: its depth and flesh play the same
// roles in the plugin's voicing.
const FINGER_DEPTH: Knob = knob(
    "Finger depth",
    "Depth",
    |_| raw(1, " mm"),
    Some(kv::PROTRUSION),
);
const FINGER_STIFFNESS: Knob = knob(
    "Finger stiffness",
    "Flesh",
    |_| log_raw(0, " N/m"),
    Some(kv::PICK_STIFFNESS),
);
const HARDNESS: Knob = knob(
    "Hardness",
    "Hardness",
    |_| log_raw(0, " N"),
    Some(kv::HARDNESS),
);
const HAMMER_MASS: Knob = knob(
    "Hammer mass",
    "Mass",
    |_| log_raw(1, " g"),
    Some(kv::HAMMER_MASS),
);
const BOW_FORCE: Knob = knob(
    "Bow force",
    "Bow force",
    percent_of_control,
    Some(kv::BOW_FORCE),
);
const BOW_SPEED: Knob = knob(
    "Bow speed",
    "Bow speed",
    |_| log_raw(2, " m/s"),
    Some(kv::BOW_SPEED),
);
const DYNAMICS: Knob = knob("Dynamics", "Dynamics", percent_of_control, None);
// Release scales the damper's mass (and landing speed), so the damper-
// mass pair sits under it.
const RELEASE: Knob = knob(
    "Release",
    "Release",
    percent_of_control,
    Some(kv::DAMPER_MASS),
);
const VIB_RATE: Knob = knob("Vib rate", "Vib rate", |_| log_raw(2, " Hz"), None);
const VIB_DEPTH: Knob = knob("Vib depth", "Vib depth", |_| raw(0, " ct"), None);
const MECHANICS: Knob = knob("Mechanics", "Mechanics", percent_of_control, None);
const OUTPUT: Knob = knob("Output", "Output", |_| raw(1, " dB"), None);
const ROOT: Knob = knob("Root", "Root", NOTE_FORMAT, None);
const SYM_RESONANCE: Knob = knob("Resonance", "Resonance", |_| log_raw(2, " x"), None);
const AGE: Knob = knob("Age", "Age", percent_of_control, None);
const PURE_TEMPERED: Knob = small("Pure-Tempered", "Pure-Tempered", percent_of_control, None);
const BG_AMOUNT: Knob = small("Background amount", "Bg amount", percent_of_control, None);
/// A Workshop knob of the selected sympathetic string.
const fn sym_knob(
    suffix: &'static str,
    label: &'static str,
    format: fn(&effects::EffectControl) -> KnobFormat,
) -> Knob {
    Knob {
        size: KnobSize::M,
        ..named(Name::Sym(suffix), label, format, None)
    }
}
const SYM_DAMPING: Knob = sym_knob("damping", "Damping", |_| log_raw(2, " s"));
const SYM_BRIGHTNESS: Knob = sym_knob("brightness", "Brightness", percent_of_control);
const SYM_COUPLING: Knob = sym_knob("coupling", "Coupling", |_| log_raw(2, " x"));

const KEY_FOLLOW: Knob = small("Key follow", "Key follow", percent_of_control, None);
// The note's unison strings' spread: every excited string's, so it sits
// beside Key follow rather than on the selected string's row.
const UNISON_DETUNE: Knob = small("Unison detune", "Unison", |_| raw(1, " ct"), None);
const FELT: Knob = small("Felt", "Felt", percent_of_control, None);
const BOUNCE: Knob = small("Bounce rate", "Bounce", |_| raw(0, " ms"), None);
// A bow's Dynamics / Release move down here (plan 13).
const BOW_DYNAMICS: Knob = small("Dynamics", "Dynamics", percent_of_control, None);
const BOW_RELEASE: Knob = small(
    "Release",
    "Release",
    percent_of_control,
    Some(kv::DAMPER_MASS),
);
const BOW_GRIP: Knob = small("Bow grip", "Grip", percent_of_control, None);
const BOW_ATTACK: Knob = small("Bow attack", "Attack", |_| log_raw(0, " ms"), None);
const STOP_MASS: Knob = small("Stop mass", "Stop mass", |_| log_raw(2, " x"), None);
const STOP_STIFFNESS: Knob = small(
    "Stop stiffness",
    "Stop stiffness",
    |_| log_raw(2, " x"),
    None,
);
const FRET_STIFFNESS: Knob = small(
    "Fret stiffness",
    "Fret stiffness",
    |_| log_raw(2, " x"),
    None,
);
const BUZZ_GAP: Knob = small("Buzz gap", "Buzz gap", |_| raw(2, " mm"), None);
const SEEK: Knob = small("Seek", "Seek", |_| raw(0, " ct"), None);
const DAMPER_STIFFNESS: Knob = small(
    "Damper stiffness",
    "Pad stiffness",
    |_| log_raw(0, " N/m"),
    None,
);
const DAMPER_DAMPING: Knob = small(
    "Damper damping",
    "Pad damping",
    |_| log_raw(1, " s/m"),
    None,
);
const VIB_RATE_SMALL: Knob = small("Vib rate", "Vib rate", |_| log_raw(2, " Hz"), None);
const VIB_DEPTH_SMALL: Knob = small("Vib depth", "Vib depth", |_| raw(0, " ct"), None);
const VIB_DELAY: Knob = small("Vib delay", "Vib delay", |_| raw(2, " s"), None);
const VIB_ATTACK: Knob = small("Vib attack", "Vib attack", |_| raw(2, " s"), None);
const VIB_MOD: Knob = small("Vib mod wheel", "Mod wheel", percent_of_control, None);
const VIB_ERROR: Knob = small("Vib error", "Vib error", percent_of_control, None);
const SYM_P: Knob = sym_knob("p", "p", |_| KnobFormat::Steps { suffix: "" });
const SYM_Q: Knob = sym_knob("q", "q", |_| KnobFormat::Steps { suffix: "" });
const KEY_SPREAD: Knob = small("Key spread", "Key spread", |_| raw(1, " cm"), None);
const BG_DAMPING: Knob = small(
    "Background damping",
    "Bg damping",
    |_| log_raw(2, " s"),
    None,
);
const BG_BRIGHTNESS: Knob = small(
    "Background brightness",
    "Bg brightness",
    percent_of_control,
    None,
);
const BG_STIFFNESS: Knob = Knob {
    size: KnobSize::M,
    ..knob(
        "Background stiffness",
        "Bg stiffness",
        STIFFNESS_FORMAT,
        None,
    )
};

// The cabinet (plan 7, 13).
const SIZE: Knob = knob("Size", "Size", |_| log_raw(2, " m"), None);
const THICKNESS: Knob = knob("Thickness", "Thickness", |_| log_raw(1, " mm"), None);
const HOLE_SIZE: Knob = knob("Hole size", "Hole size", |_| log_raw(0, " mm"), None);
const STRAIN: Knob = knob("Strain", "Strain", percent_of_control, None);
/// The Grand's lid (a body property): its stick, in words.
const LID: Knob = knob(
    "Lid",
    "Lid",
    |_| KnobFormat::Mapped {
        show: lid_show,
        number: lid_number,
        from_number: identity,
    },
    None,
);

fn lid_show(lid: f32) -> String {
    lp::describe_lid(lid as f64)
}

/// Typed entry edits the opening itself (0 closed .. 1 full stick).
fn lid_number(lid: f32) -> String {
    format!("{lid:.2}")
}
/// The Material pad: x Spruce -> Cedar, y -> Maple / Mahogany.
const MATERIAL: Knob = Knob {
    pad: Some("Material y"),
    ..knob("Material x", "Material", percent_of_control, None)
};
const BRIDGE_MOBILITY: Knob = small(
    "Bridge mobility",
    "Bridge mobility",
    |_| log_raw(2, " x"),
    None,
);
/// A knob of the selected rattle.
const fn rattle_knob(
    suffix: &'static str,
    label: &'static str,
    format: fn(&effects::EffectControl) -> KnobFormat,
) -> Knob {
    named(Name::Rattle(suffix), label, format, None)
}
const RATTLE_WEIGHT: Knob = rattle_knob("weight", "Weight", |_| log_raw(1, " g"));
const RATTLE_GAP: Knob = rattle_knob("gap", "Gap", |_| raw(3, " mm"));
const RATTLE_STIFFNESS: Knob = rattle_knob("stiffness", "Stiffness", |_| log_raw(1, " N"));
const RATTLE_TONE: Knob = rattle_knob("tone", "Tone", |_| log_raw(0, " Hz"));
const RATTLE_EDGINESS: Knob = Knob {
    size: KnobSize::M,
    ..rattle_knob("edginess", "Edginess", |_| raw(2, ""))
};

// The mics (plan 9, 29): where they stand is the canvas's; Distance
// doubles it for typed entry and automation.
const fn mic_knob(
    suffix: &'static str,
    label: &'static str,
    format: fn(&effects::EffectControl) -> KnobFormat,
) -> Knob {
    named(Name::Mic(suffix), label, format, None)
}
const MIC_LEVEL: Knob = mic_knob("level", "Level", |_| raw(1, " dB"));
const MIC_DISTANCE: Knob = mic_knob("distance", "Distance", |_| KnobFormat::Mapped {
    show: distance_show,
    number: distance_number,
    from_number: identity,
});
const MIC_ANGLE: Knob = Knob {
    size: KnobSize::M,
    centered: true,
    ..mic_knob("angle", "Angle", |_| raw(0, "°"))
};
const MIC_AIM: Knob = Knob {
    size: KnobSize::M,
    centered: true,
    ..mic_knob("aim", "Aim", |_| raw(0, "°"))
};

thread_local! {
    /// The Size the Distance knob reads its metres with: set from the
    /// panel's Size control each frame (a knob's text has no other way to
    /// see a second param).
    static SHOWN_SIZE_M: std::cell::Cell<f64> = const { std::cell::Cell::new(1.0) };
}

/// The Distance knob's text: its zone and how far ("inside 40 %",
/// "15 cm", "1.8 m"; `canvas::describe_distance`).
fn distance_show(travel: f32) -> String {
    let size = SHOWN_SIZE_M.with(|s| s.get());
    physmod_core::canvas::describe_distance(travel as f64, Some(size))
}

/// Typed entry edits the travel itself (0..1).
fn distance_number(travel: f32) -> String {
    format!("{travel:.3}")
}

/// The exciters, in the plugin's *Exciter* order.
const EXCITERS: usize = 4;
const EXCITER_LABELS: [&str; EXCITERS] = ["Pick", "Finger", "Hammer", "Bow"];

/// One column of a knob row: the knob it shows for each exciter (`None`:
/// an empty column just as wide, so switching the exciter never resizes
/// the pane).
type Slot = [Option<&'static Knob>; EXCITERS];

const fn every(knob: &'static Knob) -> Slot {
    [Some(knob); EXCITERS]
}

/// A row of knob columns; a `workshop` row shows only with Workshop on.
struct KnobRow {
    /// A Step / Fine pair, drawn by the shared tuning widget exactly as
    /// TriadicSynth's oscillators (`widgets::step_fine_knobs`).
    tuning: bool,
    workshop: bool,
    slots: &'static [Slot],
}

/// Which strings a selector pill row picks among.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Selector {
    /// The excited strings; the count is the *Strings* choice (0..2).
    Excited,
    /// The placed sympathetic strings; the count is *Sympathetic strings*.
    Sympathetic,
    /// The rattles in play: a flag per slot ("Rattle n on"), so one in
    /// the middle comes off without renumbering the rest.
    Rattle,
    /// The mics: the count is *Mics* (1 or 2).
    Mic,
}

impl Selector {
    fn most(self) -> usize {
        match self {
            Selector::Excited => MAX_EXCITED,
            Selector::Sympathetic => MAX_SYMPATHETIC,
            Selector::Rattle => MAX_RATTLES,
            Selector::Mic => lp::MAX_MICS,
        }
    }

    /// The count param (the rattles have a flag per slot instead).
    fn count_param(self) -> Option<&'static str> {
        match self {
            Selector::Excited => Some("Strings"),
            Selector::Sympathetic => Some("Sympathetic strings"),
            Selector::Rattle => None,
            Selector::Mic => Some("Mics"),
        }
    }

    /// Whether slot `i` is in play.
    fn placed(self, controls: &[effects::EffectControl], i: usize) -> bool {
        match self.count_param() {
            Some(name) => find(controls, name).is_some_and(|c| i < self.count(c.value.get())),
            None => rattle_flag(controls, i).is_some_and(|c| c.value.get() >= 0.5),
        }
    }

    /// The count a *Strings* / *Sympathetic strings* value stands for.
    fn count(self, value: f32) -> usize {
        let v = value.round().max(0.0) as usize;
        match self {
            Selector::Excited => (v + 1).min(MAX_EXCITED),
            Selector::Mic => (v + 1).min(lp::MAX_MICS),
            Selector::Sympathetic => v.min(MAX_SYMPATHETIC),
            Selector::Rattle => v.min(MAX_RATTLES),
        }
    }

    fn value_for(self, count: usize) -> f32 {
        match self {
            Selector::Excited | Selector::Mic => count.saturating_sub(1) as f32,
            Selector::Sympathetic | Selector::Rattle => count as f32,
        }
    }

    fn fewest(self) -> usize {
        match self {
            Selector::Excited | Selector::Mic => 1,
            Selector::Sympathetic | Selector::Rattle => 0,
        }
    }

    /// Whether the row ends in "-" / "+": the sympathetic count has its own
    /// pills in the pane (Bram #11), so its Workshop selector only picks.
    fn has_add_remove(self) -> bool {
        !matches!(self, Selector::Sympathetic | Selector::Mic)
    }

    /// What the "-" / "+" pills' hovers call one of them.
    fn noun(self) -> &'static str {
        match self {
            Selector::Rattle => "rattle",
            Selector::Mic => "mic",
            _ => "string",
        }
    }
}

/// One control's pills: a choice's labels, a toggle's single label, or a
/// string selector.
#[derive(Clone, Copy)]
enum Pills {
    Choice(Name, &'static [&'static str]),
    Toggle(Name, &'static str),
    Selector(Selector),
    /// A small note shown on the Eco tier only (its room always kept).
    EcoHint(&'static str),
    /// The rattles' strikes a second (plan 7's readout).
    Impacts,
    /// The selected sympathetic string, in words (`sym_readout`).
    SymReadout,
    /// A small hint line.
    Hint(&'static str),
    /// The mic setups (`params::MIC_SETUPS`): a click sets both mics.
    MicSetups,
}

/// A pill row, per exciter (`None`: left empty for that exciter, its
/// height still reserved); a `workshop` row shows only with Workshop on.
struct PillRow {
    workshop: bool,
    /// Shown with Workshop off only (a readout the Workshop's own rows
    /// replace).
    basic_only: bool,
    per_exciter: [Option<&'static [Pills]>; EXCITERS],
}

const fn pills(p: &'static [Pills]) -> PillRow {
    PillRow {
        workshop: false,
        basic_only: false,
        per_exciter: [Some(p); EXCITERS],
    }
}

/// A pane: its title, pill rows and knob rows; `greyed_unless` names the
/// selector whose selected string must exist for the rest to be live.
struct Pane {
    title: &'static str,
    pills: &'static [PillRow],
    rows: &'static [KnobRow],
    greyed_unless: Option<Selector>,
}

const STRING_SELECTOR: &[Pills] = &[Pills::Selector(Selector::Excited)];

const STRING_PANE: Pane = Pane {
    title: "String",
    pills: &[pills(STRING_SELECTOR)],
    rows: &[
        KnobRow {
            tuning: true,
            workshop: false,
            slots: &[every(&STEP), every(&FINE)],
        },
        KnobRow {
            tuning: false,
            workshop: false,
            slots: &[every(&DAMPING), every(&BRIGHTNESS), every(&STIFFNESS)],
        },
        KnobRow {
            tuning: false,
            workshop: true,
            slots: &[every(&KEY_FOLLOW), every(&UNISON_DETUNE)],
        },
    ],
    greyed_unless: None,
};

const EXCITER_PILLS: &[Pills] = &[Pills::Choice(Name::Fixed("Exciter"), &EXCITER_LABELS)];
const TERMINATION_PILLS: &[Pills] = &[Pills::Choice(
    Name::Fixed("Termination"),
    &["Open", "Fingered", "Fretted"],
)];
const SUSTAIN: Pills = Pills::Toggle(Name::Fixed("Sustain"), "Sustain");
// The exciter's context pills share Sustain's row (phase-3 queue item 5:
// the Termination row made four): plan 19.16's Stroke for a pick or
// finger, plan 17G's Rest for a hammer.
const STROKE_ROW: &[Pills] = &[
    SUSTAIN,
    Pills::Choice(Name::Fixed("Stroke"), &["Rest", "Free"]),
];
const REST_ROW: &[Pills] = &[
    SUSTAIN,
    Pills::Choice(Name::Fixed("Rest"), &["Piano", "Dulcimer"]),
];
// Eco (the default, Bram #2) bows with the cheap table bow: say so, but
// never switch the tier on the player.
const BOW_ROW: &[Pills] = &[SUSTAIN, Pills::EcoHint(BOW_ECO_HINT)];
const BOW_ECO_HINT: &str = "High bows better";

const PLAY_PANE: Pane = Pane {
    title: "Play",
    pills: &[
        pills(EXCITER_PILLS),
        pills(TERMINATION_PILLS),
        PillRow {
            workshop: false,
            basic_only: false,
            per_exciter: [
                Some(STROKE_ROW),
                Some(STROKE_ROW),
                Some(REST_ROW),
                Some(BOW_ROW),
            ],
        },
    ],
    rows: &[
        KnobRow {
            tuning: false,
            workshop: false,
            slots: &[
                [
                    Some(&PROTRUSION),
                    Some(&FINGER_DEPTH),
                    Some(&HARDNESS),
                    Some(&BOW_FORCE),
                ],
                [
                    Some(&PICK_STIFFNESS),
                    Some(&FINGER_STIFFNESS),
                    Some(&HAMMER_MASS),
                    Some(&BOW_SPEED),
                ],
                [
                    Some(&DYNAMICS),
                    Some(&DYNAMICS),
                    Some(&DYNAMICS),
                    Some(&VIB_RATE),
                ],
                [
                    Some(&RELEASE),
                    Some(&RELEASE),
                    Some(&RELEASE),
                    Some(&VIB_DEPTH),
                ],
                every(&MECHANICS),
            ],
        },
        // Where the exciter touches, and what else it has.
        KnobRow {
            tuning: false,
            workshop: true,
            slots: &[
                [None, None, Some(&FELT), Some(&BOW_DYNAMICS)],
                [None, None, Some(&BOUNCE), Some(&BOW_RELEASE)],
                [None, None, None, Some(&BOW_GRIP)],
                [None, None, None, Some(&BOW_ATTACK)],
            ],
        },
        // The termination's own values (plan 17C), the fret's gap and a
        // fretless finger's landing (Bram #4).
        KnobRow {
            tuning: false,
            workshop: true,
            slots: &[
                every(&STOP_MASS),
                every(&STOP_STIFFNESS),
                every(&FRET_STIFFNESS),
                every(&BUZZ_GAP),
                every(&SEEK),
            ],
        },
        KnobRow {
            tuning: false,
            workshop: true,
            slots: &[every(&DAMPER_STIFFNESS), every(&DAMPER_DAMPING)],
        },
        // Vibrato shaping; a bow has rate and depth on its main row.
        KnobRow {
            tuning: false,
            workshop: true,
            slots: &[
                [
                    Some(&VIB_RATE_SMALL),
                    Some(&VIB_RATE_SMALL),
                    Some(&VIB_RATE_SMALL),
                    None,
                ],
                [
                    Some(&VIB_DEPTH_SMALL),
                    Some(&VIB_DEPTH_SMALL),
                    Some(&VIB_DEPTH_SMALL),
                    None,
                ],
                every(&VIB_DELAY),
                every(&VIB_ATTACK),
                every(&VIB_MOD),
                every(&VIB_ERROR),
            ],
        },
    ],
    greyed_unless: None,
};

// The count fixes each string's ratio (the plugin's per-slot defaults:
// octave, fifth, fourth, major third); the Workshop overrides one.
const SYM_COUNT: &[Pills] = &[Pills::Choice(
    Name::Fixed("Sympathetic strings"),
    lp::SYMPATHETIC_COUNT_LABELS,
)];
const TUNED_TO: &[Pills] = &[Pills::Choice(Name::Fixed("Tuned to"), lp::TUNED_TO_LABELS)];
const SYM_SELECTOR: &[Pills] = &[Pills::Selector(Selector::Sympathetic)];
const SYM_SELECTOR_OCTAVE: &[Pills] = &[
    Pills::Selector(Selector::Sympathetic),
    Pills::Choice(Name::Sym("octave"), lp::OCTAVE_LABELS),
];
const SYM_RATIO: &[Pills] = &[Pills::Choice(Name::Sym("ratio"), lp::JUST_RATIO_LABELS)];
const SYM_READOUT: &[Pills] = &[Pills::SymReadout];
const SYM_HINT: &[Pills] = &[Pills::Hint(
    "The Workshop retunes or damps it; nearer the bridge couples more",
)];

const fn workshop_pills(p: &'static [Pills]) -> PillRow {
    PillRow {
        workshop: true,
        basic_only: false,
        per_exciter: [Some(p); EXCITERS],
    }
}

const fn basic_pills(p: &'static [Pills]) -> PillRow {
    PillRow {
        basic_only: true,
        ..pills(p)
    }
}

/// The inspector's sympathetic string (plan 29): with Workshop off what
/// it is, in words; the Workshop retunes and damps it. Where it sits is
/// the canvas's.
const SYM_PANE: Pane = Pane {
    title: "Sym",
    pills: &[
        basic_pills(SYM_SELECTOR),
        basic_pills(SYM_READOUT),
        basic_pills(SYM_HINT),
        workshop_pills(SYM_SELECTOR_OCTAVE),
        workshop_pills(SYM_RATIO),
    ],
    rows: &[KnobRow {
        tuning: false,
        workshop: true,
        slots: &[
            every(&SYM_DAMPING),
            every(&SYM_BRIGHTNESS),
            every(&SYM_COUPLING),
            every(&SYM_P),
            every(&SYM_Q),
        ],
    }],
    greyed_unless: Some(Selector::Sympathetic),
};

// The voice mode and the instrument's MIDI bend headroom, semitones
// (Bram #9).
const GLOBAL_WORKSHOP_PILLS: &[Pills] = &[
    Pills::Choice(Name::Fixed("Voice mode"), &["Poly", "Strings"]),
    Pills::Choice(Name::Fixed("Bend range"), &["2", "7", "12"]),
];

/// Global, with the sympathetic strings' count, tuning and resonance
/// (plan 29: the Sympathetic pane merged in; each string's own values
/// are the inspector's).
const GLOBAL_PANE: Pane = Pane {
    title: "Global",
    pills: &[
        pills(SYM_COUNT),
        pills(TUNED_TO),
        workshop_pills(GLOBAL_WORKSHOP_PILLS),
    ],
    rows: &[
        KnobRow {
            tuning: false,
            workshop: false,
            slots: &[
                every(&ROOT),
                every(&SYM_RESONANCE),
                every(&AGE),
                every(&OUTPUT),
            ],
        },
        KnobRow {
            tuning: false,
            workshop: true,
            // Not the selected string's: it tunes every sympathetic and
            // background string.
            slots: &[every(&PURE_TEMPERED)],
        },
    ],
    greyed_unless: None,
};

const SHAPE_PILLS: &[Pills] = &[Pills::Choice(Name::Fixed("Shape"), lp::SHAPE_LABELS)];
const HOLE_PILLS: &[Pills] = &[Pills::Choice(Name::Fixed("Holes"), &["1", "2", "3", "6"])];
// The stretch tuners derive from the strings' stiffness (plan 13) and
// the background strings' reach (plan 6.2, Workshop since Bram #11): the
// soundboard's business, so the Cabinet's Workshop row.
const CABINET_WORKSHOP_PILLS: &[Pills] = &[
    Pills::Toggle(Name::Fixed("Auto-stretch"), "Auto-stretch"),
    Pills::Choice(Name::Fixed("Background range"), &["Off", "Near", "Wide"]),
];

const CABINET_PANE: Pane = Pane {
    title: "Cabinet",
    pills: &[
        pills(SHAPE_PILLS),
        pills(HOLE_PILLS),
        workshop_pills(CABINET_WORKSHOP_PILLS),
    ],
    rows: &[
        KnobRow {
            tuning: false,
            workshop: false,
            slots: &[
                every(&SIZE),
                every(&THICKNESS),
                every(&HOLE_SIZE),
                every(&STRAIN),
                every(&MATERIAL),
            ],
        },
        CABINET_WORKSHOP_ROW,
    ],
    greyed_unless: None,
};

const CABINET_WORKSHOP_ROW: KnobRow = KnobRow {
    tuning: false,
    workshop: true,
    slots: &[
        every(&BRIDGE_MOBILITY),
        // A cabinet param drawn on the bridge (plan 29).
        every(&KEY_SPREAD),
        every(&BG_AMOUNT),
        every(&BG_DAMPING),
        every(&BG_BRIGHTNESS),
        every(&BG_STIFFNESS),
    ],
};

/// The Grand's cabinet: no holes (its case is open below; the lid is its
/// opening, `body::radiation_toward`), so a hint takes the Holes row and
/// the Lid takes the Hole size column.
const GRAND_HOLES_HINT: &[Pills] = &[Pills::Hint(
    "No holes: the lid opens toward the treble side",
)];

const GRAND_CABINET_PANE: Pane = Pane {
    title: "Cabinet",
    pills: &[
        pills(SHAPE_PILLS),
        pills(GRAND_HOLES_HINT),
        workshop_pills(CABINET_WORKSHOP_PILLS),
    ],
    rows: &[
        KnobRow {
            tuning: false,
            workshop: false,
            slots: &[
                every(&SIZE),
                every(&THICKNESS),
                every(&LID),
                every(&STRAIN),
                every(&MATERIAL),
            ],
        },
        CABINET_WORKSHOP_ROW,
    ],
    greyed_unless: None,
};

/// The Harp's cabinet: the column of back holes is open to the room (no
/// air mode), so Hole size has nothing to move and is left out.
const HARP_CABINET_PANE: Pane = Pane {
    title: "Cabinet",
    pills: &[
        pills(SHAPE_PILLS),
        pills(HOLE_PILLS),
        workshop_pills(CABINET_WORKSHOP_PILLS),
    ],
    rows: &[
        KnobRow {
            tuning: false,
            workshop: false,
            slots: &[
                every(&SIZE),
                every(&THICKNESS),
                every(&STRAIN),
                every(&MATERIAL),
            ],
        },
        CABINET_WORKSHOP_ROW,
    ],
    greyed_unless: None,
};

const RATTLE_SELECTOR: &[Pills] = &[Pills::Selector(Selector::Rattle)];
const RATTLE_READOUT: &[Pills] = &[Pills::Impacts];

const RATTLE_PANE: Pane = Pane {
    title: "Rattles",
    pills: &[pills(RATTLE_SELECTOR), pills(RATTLE_READOUT)],
    rows: &[
        KnobRow {
            tuning: false,
            workshop: false,
            slots: &[
                every(&RATTLE_WEIGHT),
                every(&RATTLE_GAP),
                every(&RATTLE_STIFFNESS),
                every(&RATTLE_TONE),
            ],
        },
        KnobRow {
            tuning: false,
            workshop: true,
            slots: &[every(&RATTLE_EDGINESS)],
        },
    ],
    greyed_unless: Some(Selector::Rattle),
};

const MIC_PILLS: &[Pills] = &[
    Pills::Selector(Selector::Mic),
    Pills::Choice(Name::Fixed("Mics"), lp::MICS_LABELS),
];
const PATTERN_PILLS: &[Pills] = &[Pills::Choice(Name::Mic("pattern"), lp::PATTERN_LABELS)];
const SETUP_PILLS: &[Pills] = &[Pills::MicSetups];

/// The inspector's mic (plan 29): mono or a pair, its pattern, the
/// setups (where beginners start: both mics at once), Level and
/// Distance; the Workshop adds Angle and Aim (the canvas's handle and
/// drag, as knobs).
const MIC_PANE: Pane = Pane {
    title: "Mics",
    pills: &[pills(MIC_PILLS), pills(PATTERN_PILLS), pills(SETUP_PILLS)],
    rows: &[
        KnobRow {
            tuning: false,
            workshop: false,
            slots: &[every(&MIC_LEVEL), every(&MIC_DISTANCE)],
        },
        KnobRow {
            tuning: false,
            workshop: true,
            slots: &[every(&MIC_ANGLE), every(&MIC_AIM)],
        },
    ],
    greyed_unless: Some(Selector::Mic),
};

/// The right column's top row (String | Play); under it the inspector
/// and Global.
const TOP_ROW: [&Pane; 2] = [&STRING_PANE, &PLAY_PANE];
/// The inspector's kinds, in its tabs' order.
const INSPECTOR_KINDS: [&Pane; 4] = [&CABINET_PANE, &RATTLE_PANE, &MIC_PANE, &SYM_PANE];
/// Every pane the inspector can show: its kinds and the Grand's and Harp's cabinets.
const INSPECTOR_PANES: [&Pane; 6] = [
    &CABINET_PANE,
    &GRAND_CABINET_PANE,
    &HARP_CABINET_PANE,
    &RATTLE_PANE,
    &MIC_PANE,
    &SYM_PANE,
];

/// Every pane the panel can show (the inspector's kinds included).
fn all_panes() -> impl Iterator<Item = &'static Pane> {
    TOP_ROW
        .into_iter()
        .chain([&GLOBAL_PANE])
        .chain(INSPECTOR_PANES)
}

/// The format a Luthier knob draws the param `name` with, from the pane
/// layout itself (every row, exciter and string selection), so a
/// parameter's taper is known before the panel is first drawn (see
/// `effects_ui::panel_knob_formats`). `None` for a param no knob shows.
pub(crate) fn knob_format_of(name: &str) -> Option<fn(&effects::EffectControl) -> KnobFormat> {
    type Formats = std::collections::HashMap<String, fn(&effects::EffectControl) -> KnobFormat>;
    static FORMATS: std::sync::OnceLock<Formats> = std::sync::OnceLock::new();
    FORMATS
        .get_or_init(|| {
            let mut formats = Formats::new();
            let knobs = all_panes()
                .flat_map(|pane| pane.rows.iter())
                .flat_map(|row| row.slots.iter())
                .flat_map(|slot| slot.iter().flatten());
            for knob in knobs {
                for string in 0..MAX_EXCITED {
                    for sym in 0..MAX_SYMPATHETIC {
                        for rattle in 0..MAX_RATTLES {
                            for mic in 0..lp::MAX_MICS {
                                let sel = Selection {
                                    exciter: 0,
                                    string,
                                    sym,
                                    rattle,
                                    mic,
                                    ..Selection::default()
                                };
                                formats.insert(knob.param.resolve(sel), knob.format);
                            }
                        }
                    }
                }
            }
            formats
        })
        .get(name)
        .copied()
}

/// The knobs `pane` shows for `exciter`: the same walk `pane_contents`
/// draws, as data for the intuitiveness test.
#[cfg(test)]
fn knobs_shown(pane: &Pane, exciter: usize, workshop: bool) -> Vec<&'static Knob> {
    pane.rows
        .iter()
        .filter(|row| workshop || !row.workshop)
        .flat_map(|row| row.slots.iter().filter_map(|slot| slot[exciter]))
        .collect()
}

/// How many pill rows `pane` shows for `exciter` with Workshop off.
#[cfg(test)]
fn pill_rows_shown(pane: &Pane, exciter: usize) -> usize {
    pane.pills
        .iter()
        .filter(|row| !row.workshop && row.per_exciter[exciter].is_some())
        .count()
}

/// The warm variant's colours, over whatever plugin visuals are in scope.
fn apply_warm_visuals(ui: &mut egui::Ui) {
    let v = ui.visuals_mut();
    v.selection.bg_fill = BRASS;
    v.widgets.noninteractive.bg_fill = WALNUT;
    v.override_text_color = Some(CREAM);
}

/// A pill as wide as the widest of `labels` plus padding.
fn pill_width(ui: &egui::Ui, labels: &[&str]) -> f32 {
    pill_width_padded(ui, labels, &body_font(ui), PILL_PADDING, 0.0)
}

fn body_font(ui: &egui::Ui) -> egui::FontId {
    egui::TextStyle::Body.resolve(ui.style())
}

/// How wide a knob's column needs to be: its label, the knob, and with
/// Workshop on its mini-sliders and pin.
fn column_width(ui: &egui::Ui, knob: &Knob, workshop: bool) -> f32 {
    let face = if knob.pad.is_some() {
        PAD_SIZE
    } else {
        knob.size.px()
    };
    let mut w = text_width(ui, knob.label, egui::TextStyle::Body).max(face);
    if workshop && knob.kv.is_some() {
        w = w.max(KV_LETTER_WIDTH + KV_MIN_BAR_WIDTH + KV_DOT_WIDTH);
    }
    w + COLUMN_PADDING
}

/// A slot's width: its widest alternative's, so the column keeps its
/// width whichever exciter is picked.
fn slot_width(ui: &egui::Ui, slot: &Slot, workshop: bool) -> f32 {
    slot.iter()
        .flatten()
        .map(|k| column_width(ui, k, workshop))
        .fold(0.0f32, f32::max)
}

/// What the knob columns draw with: the controls, the readouts, Workshop,
/// the selection and the widget-id salt.
#[derive(Clone, Copy)]
struct Ctx<'a> {
    controls: &'a [effects::EffectControl],
    readout: Option<LuthierReadout>,
    workshop: bool,
    sel: Selection,
    salt: usize,
    /// Whether the pane's selected string exists; a knob of that string
    /// greys out when it doesn't.
    live: bool,
}

/// A label-over-knob column `width` wide (self-bounded, StyleGuide 1),
/// with its Key/Vel pair under it when Workshop is on.
fn knob_column(
    ui: &mut egui::Ui,
    knob: &Knob,
    control: &effects::EffectControl,
    width: f32,
    cx: Ctx<'_>,
) {
    super::widgets::knob_column(ui, knob.label, width, |ui| {
        let id = egui::Id::new((cx.salt, &*control.name()));
        if let Some(y) = knob.pad {
            if let Some(y) = find(cx.controls, y) {
                material_pad(ui, id, control, y);
            }
            return;
        }
        let format = (knob.format)(control);
        if knob.centered || is_offset_row(control) {
            pan_knob_control_ui(ui, id, control, knob.size, format);
        } else {
            knob_control_ui(ui, id, control, knob.size, format);
        }
        if !cx.workshop {
            return;
        }
        if let Some(pair) = knob.kv {
            key_vel_pair(ui, width - COLUMN_PADDING, pair, cx);
        }
    });
}

/// A row of knob columns for the selection's exciter.
fn knob_row(ui: &mut egui::Ui, row: &KnobRow, cx: Ctx<'_>) {
    if row.tuning {
        let find_slot = |i: usize| {
            row.slots
                .get(i)
                .and_then(|slot| slot[cx.sel.exciter])
                .and_then(|k| find(cx.controls, &k.param.resolve(cx.sel)))
        };
        // Bounded height: the shared widget stacks bottom-up in whatever
        // height it is given (StyleGuide 1's unbounded-frame class).
        let height = KnobSize::L.px() + ui.text_style_height(&egui::TextStyle::Body) + ROW_GAP;
        let desired = egui::vec2(step_fine_width(KnobSize::L), height);
        ui.allocate_ui_with_layout(
            desired,
            egui::Layout::left_to_right(egui::Align::Max),
            |ui| {
                step_fine_knobs(
                    ui,
                    (cx.salt, cx.sel.string),
                    find_slot(0),
                    find_slot(1),
                    KnobSize::L,
                );
            },
        );
        return;
    }
    ui.horizontal(|ui| {
        for slot in row.slots {
            let width = slot_width(ui, slot, cx.workshop);
            let shown = slot[cx.sel.exciter]
                .and_then(|k| find(cx.controls, &k.param.resolve(cx.sel)).map(|c| (k, c)));
            match shown {
                Some((knob, control)) => {
                    let enabled = cx.live || !knob.param.per_selection();
                    widget_state_scope(ui, WidgetState::active_if(enabled), |ui| {
                        knob_column(ui, knob, control, width, cx)
                    });
                }
                None => {
                    ui.allocate_space(egui::vec2(width, 1.0));
                }
            }
        }
    });
}

/// A pill row for a choice param, each pill as wide as the widest label
/// (measured) so the row never changes width with the selection.
fn choice_pills(ui: &mut egui::Ui, control: &effects::EffectControl, labels: &[&str]) {
    let width = pill_width(ui, labels);
    let pills = indexed_pills(labels);
    control_pill_row(ui, control, &pills, width, PILL_SPACING);
}

/// One pill for an on/off choice param (label shown either way; lit when
/// on).
fn toggle_pill(ui: &mut egui::Ui, control: &effects::EffectControl, label: &str) {
    let width = pill_width(ui, &[label]);
    super::widgets::toggle_pill(ui, control, label, width);
}

const SELECTOR_LABELS: [&str; MAX_RATTLES] = ["1", "2", "3", "4"];
const REMOVE_LABEL: &str = "-";
const ADD_LABEL: &str = "+";

/// The params behind sympathetic string `slot`'s ratio: its pill, octave
/// and typed p/q.
fn sym_ratio_controls(
    controls: &[effects::EffectControl],
    slot: usize,
) -> impl Iterator<Item = &effects::EffectControl> {
    ["ratio", "octave", "p", "q"]
        .into_iter()
        .filter_map(move |suffix| find(controls, &format!("Sym {} {suffix}", slot + 1)))
}

/// Whether sympathetic string `slot`'s ratio was set in the Workshop
/// rather than left to the count (the plugin's defaults are the count's
/// intervals, `physmod_core::params::sym_ratio_is_default`).
fn sym_overridden(controls: &[effects::EffectControl], slot: usize) -> bool {
    sym_ratio_controls(controls, slot).any(|c| c.value.get() != c.default())
}

/// Hands sympathetic string `slot`'s ratio back to the count.
fn sym_reset(controls: &[effects::EffectControl], slot: usize) {
    for c in sym_ratio_controls(controls, slot) {
        crate::parameters::apply_user_edit(c, c.default());
    }
}

const SYM_OVERRIDE_TIP: &str =
    "Its ratio is set here, not by the count; double-click to hand it back";

/// A string selector: a numbered pill per string (lit: selected; greyed:
/// not placed). The excited strings' row ends in "-" and "+" to remove
/// the last one or add one; a sympathetic string's pill shows a dot while
/// its ratio is overridden, and a double-click hands it back to the
/// count. The count is the selector's param; the selection is UI state.
fn selector_pills(
    ui: &mut egui::Ui,
    selector: Selector,
    controls: &[effects::EffectControl],
    selected: &mut usize,
) {
    let control = selector.count_param().and_then(|n| find(controls, n));
    if selector.count_param().is_some() && control.is_none() {
        return;
    }
    let placed: Vec<bool> = (0..selector.most())
        .map(|i| selector.placed(controls, i))
        .collect();
    let count = placed.iter().filter(|p| **p).count();
    let labels = &SELECTOR_LABELS[..selector.most()];
    let width = pill_width(ui, labels);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = PILL_SPACING;
        for (i, label) in labels.iter().enumerate() {
            let placed = placed[i];
            let overridden = selector == Selector::Sympathetic && sym_overridden(controls, i);
            let resp = widget_state_scope(ui, WidgetState::active_if(placed), |ui| {
                let resp = button_pill(ui, label, placed && *selected == i, width);
                if overridden {
                    resp.on_hover_text(SYM_OVERRIDE_TIP)
                } else {
                    resp
                }
            });
            if overridden {
                let dot = resp.rect.right_top() + egui::vec2(-4.0, 4.0);
                ui.painter()
                    .circle(dot, 2.5, CREAM, egui::Stroke::new(1.0_f32, WALNUT));
            }
            if resp.clicked() && placed {
                *selected = i;
            }
            if resp.double_clicked() && placed && overridden {
                sym_reset(controls, i);
            }
        }
        if !selector.has_add_remove() {
            return;
        }
        ui.add_space(COLUMN_PADDING);
        let small = pill_width(ui, &[REMOVE_LABEL, ADD_LABEL]);
        let can_remove = WidgetState::active_if(count > selector.fewest());
        let remove = widget_state_scope(ui, can_remove, |ui| {
            button_pill(ui, REMOVE_LABEL, false, small)
                .on_hover_text(format!("Remove the last {}", selector.noun()))
                .clicked()
        });
        if remove && count > selector.fewest() {
            match control {
                Some(c) => {
                    crate::parameters::apply_user_edit(c, selector.value_for(count - 1));
                    *selected = (*selected).min(count.saturating_sub(2));
                }
                // A rattle: the selected one comes off (the last placed
                // one if the selection isn't placed), the selection moves
                // to the nearest still in play.
                None => {
                    let gone = if placed[*selected] {
                        *selected
                    } else {
                        placed.iter().rposition(|p| *p).unwrap_or(0)
                    };
                    if let Some(flag) = rattle_flag(controls, gone) {
                        crate::parameters::apply_user_edit(flag, 0.0);
                    }
                    *selected = (0..selector.most())
                        .filter(|&i| i != gone && placed[i])
                        .min_by_key(|&i| i.abs_diff(gone))
                        .unwrap_or(gone);
                }
            }
        }
        let can_add = WidgetState::active_if(count < selector.most());
        let add = widget_state_scope(ui, can_add, |ui| {
            button_pill(ui, ADD_LABEL, false, small)
                .on_hover_text(format!("Add a {}", selector.noun()))
                .clicked()
        });
        if add && count < selector.most() {
            match control {
                Some(c) => {
                    crate::parameters::apply_user_edit(c, selector.value_for(count + 1));
                    *selected = count;
                }
                // A rattle goes into the first free slot.
                None => {
                    if let Some(free) = placed.iter().position(|p| !*p) {
                        if let Some(flag) = rattle_flag(controls, free) {
                            crate::parameters::apply_user_edit(flag, 1.0);
                        }
                        *selected = free;
                    }
                }
            }
        }
    });
}

/// Rattle slot `i`'s on flag.
fn rattle_flag(controls: &[effects::EffectControl], i: usize) -> Option<&effects::EffectControl> {
    find(
        controls,
        lp::spec(lp::rattle_param(i, lp::rattle::ON))?.name,
    )
}

/// The width a set of pills takes in one row.
fn pills_width(ui: &egui::Ui, pills: &[Pills]) -> f32 {
    let widths = pills.iter().map(|p| match *p {
        Pills::Choice(_, labels) => {
            let n = labels.len() as f32;
            n * pill_width(ui, labels) + (n - 1.0) * PILL_SPACING
        }
        Pills::Toggle(_, label) => pill_width(ui, &[label]),
        Pills::EcoHint(text) => text_width(ui, text, egui::TextStyle::Small),
        Pills::Impacts => text_width(ui, WIDEST_IMPACTS, egui::TextStyle::Small),
        Pills::SymReadout => text_width(ui, WIDEST_SYM_READOUT, egui::TextStyle::Small),
        Pills::MicSetups => {
            let labels = lp::MIC_SETUPS.map(|m| m.name);
            let n = labels.len() as f32;
            n * pill_width(ui, &labels) + (n - 1.0) * PILL_SPACING
        }
        Pills::Hint(text) => text_width(ui, text, egui::TextStyle::Small),
        Pills::Selector(s) => {
            let n = s.most() as f32;
            let numbers = n * pill_width(ui, &SELECTOR_LABELS[..s.most()]);
            if s.has_add_remove() {
                numbers
                    + (n + 1.0) * PILL_SPACING
                    + COLUMN_PADDING
                    + 2.0 * pill_width(ui, &[REMOVE_LABEL, ADD_LABEL])
            } else {
                numbers + (n - 1.0) * PILL_SPACING
            }
        }
    });
    let n = pills.len() as f32;
    widths.sum::<f32>() + (n - 1.0).max(0.0) * COLUMN_PADDING
}

/// One pill row, as wide and tall as its widest alternative across the
/// exciters, whatever this exciter shows in it.
fn draw_pill_row(ui: &mut egui::Ui, row: &PillRow, cx: Ctx<'_>, selection: &mut Selection) {
    let width = row
        .per_exciter
        .iter()
        .flatten()
        .map(|p| pills_width(ui, p))
        .fold(0.0f32, f32::max);
    let desired = egui::vec2(width, PILL_HEIGHT);
    ui.allocate_ui_with_layout(
        desired,
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_min_size(desired);
            for (i, pills) in row.per_exciter[cx.sel.exciter]
                .unwrap_or(&[])
                .iter()
                .enumerate()
            {
                if i > 0 {
                    ui.add_space(COLUMN_PADDING);
                }
                match *pills {
                    Pills::Choice(name, labels) => {
                        if let Some(c) = find(cx.controls, &name.resolve(cx.sel)) {
                            choice_pills(ui, c, labels);
                        }
                    }
                    Pills::Toggle(name, label) => {
                        if let Some(c) = find(cx.controls, &name.resolve(cx.sel)) {
                            toggle_pill(ui, c, label);
                        }
                    }
                    Pills::EcoHint(text) => {
                        let eco = find(cx.controls, "Quality").is_some_and(|c| c.value.get() < 0.5);
                        if eco {
                            ui.label(egui::RichText::new(text).small().color(BRASS))
                                .on_hover_text(
                                    "Eco plays a table bow; the High tier's physical bow \
                                     (elasto-plastic, both polarisations) sounds better",
                                );
                        }
                    }
                    Pills::Selector(s) => {
                        let selected = match s {
                            Selector::Excited => &mut selection.string,
                            Selector::Sympathetic => &mut selection.sym,
                            Selector::Rattle => &mut selection.rattle,
                            Selector::Mic => &mut selection.mic,
                        };
                        selector_pills(ui, s, cx.controls, selected);
                    }
                    Pills::Impacts => {
                        let text = egui::RichText::new(impacts_line(cx.readout)).small();
                        let width = text_width(ui, WIDEST_IMPACTS, egui::TextStyle::Small);
                        fixed_label(ui, width, text).on_hover_text(IMPACTS_TIP);
                    }
                    Pills::SymReadout => {
                        let line = sym_readout(cx.controls, cx.sel.sym);
                        let text = egui::RichText::new(line).small();
                        let width = text_width(ui, WIDEST_SYM_READOUT, egui::TextStyle::Small);
                        fixed_label(ui, width, text);
                    }
                    Pills::Hint(hint) => {
                        let text = egui::RichText::new(hint).small().color(BRASS);
                        let width = text_width(ui, hint, egui::TextStyle::Small);
                        fixed_label(ui, width, text);
                    }
                    Pills::MicSetups => mic_setup_pills(ui, cx.controls),
                }
            }
        },
    );
}

/// The *Exciter* choice's current index (0 when the control is missing).
fn exciter_index(controls: &[effects::EffectControl]) -> usize {
    find(controls, "Exciter")
        .map_or(0, |c| c.value.get().round().max(0.0) as usize)
        .min(EXCITERS - 1)
}

/// Whether `selector`'s selected string exists (its count param covers
/// it).
fn selected_exists(
    selector: Selector,
    controls: &[effects::EffectControl],
    sel: Selection,
) -> bool {
    let index = match selector {
        Selector::Excited => sel.string,
        Selector::Sympathetic => sel.sym,
        Selector::Rattle => sel.rattle,
        Selector::Mic => sel.mic,
    };
    selector.placed(controls, index)
}

/// Whether a pill row sets the selected string's own params (greyed with
/// the pane when that string isn't placed); the selector itself never is.
fn pills_per_string(row: &PillRow) -> bool {
    row.per_exciter.iter().flatten().any(|p| {
        p.iter()
            .any(|p| matches!(p, Pills::Choice(n, _) | Pills::Toggle(n, _) if n.per_selection()))
    })
}

fn pane_contents(ui: &mut egui::Ui, pane: &Pane, cx: Ctx<'_>, selection: &mut Selection) {
    ui.vertical(|ui| {
        let live = pane
            .greyed_unless
            .is_none_or(|s| selected_exists(s, cx.controls, cx.sel));
        let cx = Ctx { live, ..cx };
        let basic = pane
            .pills
            .iter()
            .filter(|r| !r.workshop && !(r.basic_only && cx.workshop));
        for row in basic {
            let state = WidgetState::active_if(live || !pills_per_string(row));
            widget_state_scope(ui, state, |ui| draw_pill_row(ui, row, cx, selection));
        }
        for row in pane.rows.iter().filter(|r| !r.workshop) {
            knob_row(ui, row, cx);
        }
        if !cx.workshop {
            return;
        }
        let any = pane.rows.iter().any(|r| r.workshop) || pane.pills.iter().any(|r| r.workshop);
        if any {
            ui.label(egui::RichText::new("WORKSHOP").small().color(BRASS));
        }
        for row in pane.pills.iter().filter(|r| r.workshop) {
            let state = WidgetState::active_if(live || !pills_per_string(row));
            widget_state_scope(ui, state, |ui| draw_pill_row(ui, row, cx, selection));
        }
        for row in pane.rows.iter().filter(|r| r.workshop) {
            knob_row(ui, row, cx);
        }
    });
}

/// A Key/Vel mini-slider's value as shown, and whether it is detached:
/// an attached slider reads its macro's share (from the readouts, which
/// the plugin computes), a detached one its own value.
fn kv_shown(value: f32, readout: Option<LuthierReadout>, k: usize) -> (f32, bool) {
    match readout {
        Some(r) if r.key_vel_detached >> k & 1 == 1 => (value, true),
        Some(r) => (r.key_vel_share[k], false),
        None => (value, false),
    }
}

/// A drag of `dx` px along a `bar_width` bar: the bar spans -1..1.
fn kv_dragged(start: f32, dx: f32, bar_width: f32) -> f32 {
    (start + 2.0 * dx / bar_width.max(1.0)).clamp(-1.0, 1.0)
}

/// The Key and Vel mini-sliders of `pair`, stacked, `width` wide.
fn key_vel_pair(ui: &mut egui::Ui, width: f32, pair: usize, cx: Ctx<'_>) {
    for (vel, letter) in [(false, "K"), (true, "V")] {
        let name = format!("{} {}", kv_pair_name(pair), if vel { "vel" } else { "key" });
        let (rect, _) =
            ui.allocate_exact_size(egui::vec2(width, KV_ROW_HEIGHT), egui::Sense::hover());
        let Some(control) = find(cx.controls, &name) else {
            continue;
        };
        let k = 2 * pair + usize::from(vel);
        key_vel_slider(
            ui,
            rect,
            letter,
            control,
            cx.readout,
            k,
            egui::Id::new((cx.salt, k, "kv")),
        );
    }
}

fn key_vel_slider(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    letter: &str,
    control: &effects::EffectControl,
    readout: Option<LuthierReadout>,
    k: usize,
    id: egui::Id,
) {
    let bar = egui::Rect::from_min_max(
        egui::pos2(rect.left() + KV_LETTER_WIDTH, rect.top()),
        egui::pos2(rect.right() - KV_DOT_WIDTH, rect.bottom()),
    );
    let (shown, detached) = kv_shown(control.value.get(), readout, k);
    let macro_name = if k % 2 == 1 { "Dynamics" } else { "Key follow" };
    let tip = if detached {
        format!(
            "{:+.0} % (own value; double-click to follow {macro_name})",
            shown * 100.0
        )
    } else {
        format!(
            "{:+.0} % (follows {macro_name}; drag to set its own)",
            shown * 100.0
        )
    };
    let resp = ui
        .interact(bar, id, egui::Sense::click_and_drag())
        .on_hover_text(tip);
    // The drag runs on its own remembered value: the readout that tells
    // an attached slider from a detached one lags the write by a block.
    let drag_id = id.with("drag");
    if resp.drag_started() {
        control.set_user_controlled(true);
        ui.memory_mut(|m| m.data.insert_temp(drag_id, shown));
    }
    if resp.dragged() {
        let start = ui
            .memory(|m| m.data.get_temp::<f32>(drag_id))
            .unwrap_or(shown);
        let v = kv_dragged(start, resp.drag_delta().x, bar.width());
        ui.memory_mut(|m| m.data.insert_temp(drag_id, v));
        crate::parameters::apply_user_edit(control, v);
    }
    if resp.drag_stopped() {
        control.set_user_controlled(false);
    }
    if resp.double_clicked() && detached {
        if let Some(r) = readout {
            crate::parameters::apply_user_edit(control, r.key_vel_share[k]);
        }
    }

    let painter = ui.painter();
    let small = egui::TextStyle::Small.resolve(ui.style());
    painter.text(
        egui::pos2(rect.left(), rect.center().y),
        egui::Align2::LEFT_CENTER,
        letter,
        small,
        CREAM,
    );
    let y = bar.center().y;
    painter.hline(
        bar.x_range(),
        y,
        egui::Stroke::new(1.0_f32, WALNUT.gamma_multiply(2.0)),
    );
    let centre = bar.center().x;
    painter.vline(
        centre,
        bar.y_range().shrink(2.0),
        egui::Stroke::new(1.0_f32, CREAM),
    );
    let end = centre + shown.clamp(-1.0, 1.0) * bar.width() * 0.5;
    let fill = egui::Rect::from_min_max(
        egui::pos2(centre.min(end), y - 2.0),
        egui::pos2(centre.max(end), y + 2.0),
    );
    painter.rect_filled(fill, 1.0, BRASS);
    if detached {
        painter.circle_filled(egui::pos2(rect.right() - KV_DOT_WIDTH * 0.5, y), 2.0, BRASS);
    }
}

/// The mic setup the controls hold exactly, if any.
fn mic_setup_shown(controls: &[effects::EffectControl]) -> Option<usize> {
    lp::MIC_SETUPS.iter().position(|setup| {
        lp::mic_setup_values(setup)
            .iter()
            .all(|&(id, v)| (canvas::value_of(controls, id) - v).abs() < 1e-4)
    })
}

/// The mic setups' pills (plan 29, Pianoteq's AB / XY): one lit while
/// both mics stand as it puts them; a click writes every mic param in one
/// frame (one undo entry) and keeps the inspector on the mic.
fn mic_setup_pills(ui: &mut egui::Ui, controls: &[effects::EffectControl]) {
    let labels = lp::MIC_SETUPS.map(|m| m.name);
    let width = pill_width(ui, &labels);
    let shown = mic_setup_shown(controls);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = PILL_SPACING;
        if let Some(i) = pill_row(ui, &labels, shown, width, &MIC_SETUP_TIPS) {
            top_view::write(controls, &lp::mic_setup_values(&lp::MIC_SETUPS[i]));
        }
    });
}

/// What each mic setup is for.
const MIC_SETUP_TIPS: [&str; 4] = [
    "Two cardioids just off the front, aimed at the box: the Init",
    "Two omnis wider and further out: more of the whole body, less of the strings",
    "Two omnis over the board: the strings close and bright",
    "Two cardioids well back: softer and darker (add Slim Reverb for the room)",
];

/// The longest the sympathetic readout gets (its room is kept).
const WIDEST_SYM_READOUT: &str = "Sym 4 · 45/32 x1/2 over the lowest note played: C#-1";

/// The selected sympathetic string in words: its ratio (or typed p/q)
/// and octave over what it tunes to, and the note that gives over the
/// Root ("Sym 2 · 3/2 x1 over the Root: G3").
fn sym_readout(controls: &[effects::EffectControl], slot: usize) -> String {
    let get = |id: u32| canvas::value_of(controls, id);
    let count = get(lp::SYMPATHETIC_COUNT).round().max(0.0) as usize;
    if slot >= count {
        return format!("No sympathetic string {}: Global sets how many", slot + 1);
    }
    let (p, q) = (
        get(lp::sym_param(slot, lp::sym::P)).round(),
        get(lp::sym_param(slot, lp::sym::Q)).round().max(1.0),
    );
    let index = get(lp::sym_param(slot, lp::sym::RATIO))
        .round()
        .clamp(0.0, 11.0) as usize;
    let octave = get(lp::sym_param(slot, lp::sym::OCTAVE))
        .round()
        .clamp(0.0, 3.0) as usize;
    let (ratio, label) = if p > 0.0 {
        (p / q, format!("{p:.0}/{q:.0}"))
    } else {
        let (a, b) = lp::JUST_RATIOS[index];
        (
            a as f64 / b as f64,
            lp::JUST_RATIO_LABELS[index].to_string(),
        )
    };
    let factor = ratio * [0.5, 1.0, 2.0, 4.0][octave];
    let played = get(lp::TUNED_TO) >= 0.5;
    let over = if played {
        "the lowest note played".to_string()
    } else {
        "the Root".to_string()
    };
    let head = format!(
        "Sym {} · {label} {} over {over}",
        slot + 1,
        lp::OCTAVE_LABELS[octave]
    );
    if played {
        return head;
    }
    let note = get(lp::ROOT) + 12.0 * factor.log2();
    format!("{head}: {}", note_name(note.round() as f32))
}

/// The Rattles pane's readout: strikes a second, averaged over ~1 s.
fn impacts_line(readout: Option<LuthierReadout>) -> String {
    match readout {
        Some(r) => format!("{:.1} strikes/s", r.rattle_impacts_per_s.clamp(0.0, 999.9)),
        None => "- strikes/s".to_string(),
    }
}

const WIDEST_IMPACTS: &str = "999.9 strikes/s";
const IMPACTS_TIP: &str = "How often the rattles strike the board, all of them together: \
     loud low notes shake them, a soft one leaves a small gap closed";

/// The Material pad's corners (plan 7: x Spruce -> Cedar, y -> Maple /
/// Mahogany, bilinear), as drawn: x right, y down.
const MATERIAL_CORNERS: [(&str, egui::Align2); 4] = [
    ("Spr", egui::Align2::LEFT_TOP),
    ("Ced", egui::Align2::RIGHT_TOP),
    ("Map", egui::Align2::LEFT_BOTTOM),
    ("Mah", egui::Align2::RIGHT_BOTTOM),
];

/// The pad position (0..1 each) a pointer at `pos` over `rect` sets.
fn pad_value(rect: egui::Rect, pos: egui::Pos2) -> (f32, f32) {
    (
        ((pos.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0),
        ((pos.y - rect.top()) / rect.height().max(1.0)).clamp(0.0, 1.0),
    )
}

/// The Material pad: a square bound to two params, `x` and `y`. A click or
/// a drag sets both where the pointer is (a drag holds automation off
/// both, as a knob drag does); a double-click goes back to Spruce.
fn material_pad(
    ui: &mut egui::Ui,
    id: egui::Id,
    x: &effects::EffectControl,
    y: &effects::EffectControl,
) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(PAD_SIZE, PAD_SIZE), egui::Sense::hover());
    let resp = ui
        .interact(rect, id, egui::Sense::click_and_drag())
        .on_hover_text(
            "Material (voicing, not physics): Spruce, Cedar, Maple, Mahogany at the corners, \
             blended between. It sets the body modes' damping, pitch and top end. \
             Double-click for Spruce.",
        );
    if resp.drag_started() {
        x.set_user_controlled(true);
        y.set_user_controlled(true);
    }
    if resp.double_clicked() {
        crate::parameters::apply_user_edit(x, x.default());
        crate::parameters::apply_user_edit(y, y.default());
    } else if resp.clicked() || resp.dragged() {
        if let Some(pos) = resp.interact_pointer_pos() {
            let (vx, vy) = pad_value(rect, pos);
            crate::parameters::apply_user_edit(x, vx);
            crate::parameters::apply_user_edit(y, vy);
        }
    }
    if resp.drag_stopped() {
        x.set_user_controlled(false);
        y.set_user_controlled(false);
    }
    let painter = ui.painter();
    painter.rect_filled(rect, 3.0, WALNUT.gamma_multiply(0.6));
    painter.rect_stroke(
        rect,
        3.0,
        egui::Stroke::new(1.0_f32, BRASS),
        egui::StrokeKind::Inside,
    );
    let small = egui::TextStyle::Small.resolve(ui.style());
    for (label, align) in MATERIAL_CORNERS {
        let at = align.pos_in_rect(&rect.shrink(3.0));
        painter.text(at, align, label, small.clone(), CREAM.gamma_multiply(0.7));
    }
    let dot = egui::pos2(
        rect.left() + x.value.get().clamp(0.0, 1.0) * rect.width(),
        rect.top() + y.value.get().clamp(0.0, 1.0) * rect.height(),
    );
    painter.circle(dot, 4.0, BRASS, egui::Stroke::new(1.0_f32, CREAM));
}

/// What the top strip's readout says.
fn readout_lines(readout: Option<LuthierReadout>) -> (String, String, f32) {
    match readout {
        Some(r) => {
            let fraction = if r.budget_ns > 0.0 {
                (r.budget_used_ns / r.budget_ns).clamp(0.0, 2.0)
            } else {
                0.0
            };
            (
                format!("voices {} of {}", r.voices, r.voice_cap),
                format!("CPU budget {:.0} %", fraction * 100.0),
                fraction,
            )
        }
        None => ("voices -".to_string(), "CPU budget -".to_string(), 0.0),
    }
}

/// The engine's safety counters, one small line (plan 12): voices the
/// energy guard faded, whole-network resets, notes the FDTD grid sent to
/// the waveguide, steals cut short, voices the governor shed under a
/// sustained overload, sympathetic strings re-placed at a new pitch. All
/// zero in normal playing but the last (a Root or Played jump past a
/// string's glide).
fn counters_line(readout: Option<LuthierReadout>) -> String {
    let r = readout.unwrap_or_default();
    let n = |v: u32| {
        if v > 9_999 {
            "9999+".to_string()
        } else {
            v.to_string()
        }
    };
    format!(
        "guard {}  reset {}  fallback {}  cut {}  shed {}  re-placed {}",
        n(r.runaway_voices),
        n(r.network_resets),
        n(r.fdtd_fallbacks),
        n(r.hard_cuts),
        n(r.overload_steals),
        n(r.sym_replacements)
    )
}

/// The widest text each readout can ever show, so a live value never
/// resizes the panel the window was sized from.
const WIDEST_VOICES: &str = "voices 32 of 32";
const WIDEST_BUDGET: &str = "CPU budget 200 %";
const WIDEST_COUNTERS: &str =
    "guard 9999+  reset 9999+  fallback 9999+  cut 9999+  shed 9999+  re-placed 9999+";
const WORKSHOP_LABEL: &str = "Workshop";

/// A label `width` wide (left-aligned), so live text never moves what
/// follows it.
fn fixed_label(ui: &mut egui::Ui, width: f32, text: impl Into<egui::WidgetText>) -> egui::Response {
    let desired = egui::vec2(width, PILL_HEIGHT);
    ui.allocate_ui_with_layout(
        desired,
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_min_size(desired);
            ui.label(text);
        },
    )
    .response
}

/// What the voices readout's "of n" means, and where it gets tight.
const VOICE_CAP_TIP: &str = "Voices sounding, of how many of this patch the CPU budget (a fixed \
     35 % of the audio period, less on a slow clock) holds at the host's rate. A bowed voice on \
     High costs several plucked ones: on High it holds 16 at 48 kHz but only 8 at 96 kHz. Eco \
     (the default) holds 16 plucked or bowed voices at 48 and at 96 kHz. When the budget runs \
     short, notes first lose their second polarisation and their unison strings, quietly, \
     before any is stopped.";

/// The top strip: the Quality pills, the Workshop toggle, the voices / budget
/// readout.
fn top_strip(
    ui: &mut egui::Ui,
    controls: &[effects::EffectControl],
    readout: Option<LuthierReadout>,
    workshop: &mut bool,
) {
    ui.horizontal(|ui| {
        if let Some(c) = find(controls, "Quality") {
            choice_pills(ui, c, &["Eco", "High"]);
        }
        ui.add_space(COLUMN_PADDING);
        let width = pill_width(ui, &[WORKSHOP_LABEL]);
        if button_pill(ui, WORKSHOP_LABEL, *workshop, width)
            .on_hover_text("Show every pane's detail rows and the Key/Vel sliders")
            .clicked()
        {
            *workshop = !*workshop;
        }
        ui.add_space(2.0 * COLUMN_PADDING);
        let (voices, budget, fraction) = readout_lines(readout);
        fixed_label(
            ui,
            text_width(ui, WIDEST_VOICES, egui::TextStyle::Body),
            voices,
        )
        .on_hover_text(VOICE_CAP_TIP);
        let (rect, _) = ui.allocate_exact_size(
            egui::vec2(BUDGET_BAR_WIDTH, BUDGET_BAR_HEIGHT),
            egui::Sense::hover(),
        );
        let painter = ui.painter();
        painter.rect_stroke(
            rect,
            2.0,
            egui::Stroke::new(1.0_f32, BRASS),
            egui::StrokeKind::Middle,
        );
        let mut filled = rect;
        filled.set_width(rect.width() * fraction.min(1.0));
        let fill = if fraction > 1.0 { OVER_BUDGET } else { BRASS };
        painter.rect_filled(filled, 2.0, fill);
        fixed_label(
            ui,
            text_width(ui, WIDEST_BUDGET, egui::TextStyle::Body),
            budget,
        );
    });
}

/// The whole panel for a given Workshop state and selection; returns its
/// measured size (the union of what was drawn). A click on the Workshop
/// pill flips `workshop`, a selector pill moves `selection`, drawn from
/// the next frame.
fn draw_panel(
    ui: &mut egui::Ui,
    controls: &[effects::EffectControl],
    readout: Option<LuthierReadout>,
    salt: usize,
    preset_host: Option<&dyn PresetHost>,
    workshop: &mut bool,
    selection: &mut Selection,
) -> egui::Vec2 {
    let shown = *workshop;
    selection.exciter = exciter_index(controls);
    // The selectors follow the canvas's selection.
    match selection.inspected {
        canvas::Inspected::Rattle(s) => selection.rattle = s,
        canvas::Inspected::Sym(s) => selection.sym = s,
        canvas::Inspected::Mic(m) => selection.mic = m,
        canvas::Inspected::Cabinet => {}
    }
    SHOWN_SIZE_M.with(|s| s.set(canvas::value_of(controls, lp::SIZE)));
    let sel = *selection;
    let cx = Ctx {
        controls,
        readout,
        workshop: shown,
        sel,
        salt,
        live: true,
    };
    let sizes = layout_sizes(ui, cx);
    ui.scope(|ui| {
        apply_warm_visuals(ui);
        ui.spacing_mut().item_spacing = egui::vec2(ROW_GAP, ROW_GAP);
        ui.vertical(|ui| {
            let target = PresetTarget {
                plugin_id: crate::BUNDLED_LUTHIER_ID,
                controls,
                host: preset_host,
            };
            preset_bar(ui, &target, salt, None);
            top_strip(ui, controls, readout, workshop);
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    titled_pane(ui, CANVAS_TITLE, sizes.left, None, |ui| {
                        top_view_contents(ui, cx, selection)
                    });
                });
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        for pane in TOP_ROW {
                            titled_pane(ui, pane.title, sizes.top, None, |ui| {
                                pane_contents(ui, pane, cx, selection)
                            });
                        }
                    });
                    ui.horizontal(|ui| {
                        let kind = inspector_kind(selection.inspected, cx.controls);
                        let width = Some(sizes.inspector_width);
                        inspector_pane(ui, kind, cx, selection, sizes.bottom, width);
                        titled_pane(ui, GLOBAL_PANE.title, sizes.bottom, None, |ui| {
                            pane_contents(ui, &GLOBAL_PANE, cx, selection)
                        });
                    });
                });
            });
            let counters = egui::RichText::new(counters_line(readout)).small();
            let width = text_width(ui, WIDEST_COUNTERS, egui::TextStyle::Small);
            fixed_label(ui, width, counters);
        })
        .response
        .rect
        .size()
    })
    .inner
}

/// The Top view pane's content: the palette, the canvas, the info line
/// and the string ruler.
fn top_view_contents(ui: &mut egui::Ui, cx: Ctx<'_>, selection: &mut Selection) {
    top_view::top_view(
        ui,
        cx.controls,
        &mut selection.string,
        &mut selection.inspected,
        cx.workshop,
        cx.salt,
    );
    ruler::ruler(ui, cx, canvas::CANVAS_SIZE.x);
}

/// The inspector's pane for what the canvas selected (the cabinet's for
/// the Shape `controls` pick).
fn inspector_kind(
    inspected: canvas::Inspected,
    controls: &[effects::EffectControl],
) -> &'static Pane {
    match inspected {
        canvas::Inspected::Cabinet => {
            let shape = canvas::value_of(controls, lp::SHAPE).round() as i64;
            match physmod_core::bridge::Template::from_index(shape) {
                physmod_core::bridge::Template::Grand => &GRAND_CABINET_PANE,
                physmod_core::bridge::Template::Harp => &HARP_CABINET_PANE,
                _ => &CABINET_PANE,
            }
        }
        canvas::Inspected::Rattle(_) => &RATTLE_PANE,
        canvas::Inspected::Mic(_) => &MIC_PANE,
        canvas::Inspected::Sym(_) => &SYM_PANE,
    }
}

const INSPECTOR_TITLE: &str = "Inspector";

/// The inspector (plan 29): one pane showing whatever the
/// canvas selected, its kind tabs on the heading's line (a click on one
/// selects that kind's current object), `fixed_width` wide and at least
/// `min_height` tall whatever the kind, so switching never resizes the
/// panel.
fn inspector_pane(
    ui: &mut egui::Ui,
    kind: &Pane,
    cx: Ctx<'_>,
    selection: &mut Selection,
    min_height: f32,
    fixed_width: Option<f32>,
) -> egui::Rect {
    let (rect, heading) = styled_pane(ui, min_height, fixed_width, |ui| {
        ui.vertical(|ui| {
            if fixed_width.is_some() {
                ui.set_min_width(ui.available_width());
            }
            let heading = ui
                .horizontal(|ui| {
                    let heading = pane_heading(ui, INSPECTOR_TITLE);
                    inspector_tabs(ui, cx.controls, selection);
                    heading
                })
                .inner;
            pane_contents(ui, kind, cx, selection);
            // A selector moved the selection: the canvas follows.
            selection.inspected = match selection.inspected {
                canvas::Inspected::Rattle(_) => canvas::Inspected::Rattle(selection.rattle),
                canvas::Inspected::Sym(_) => canvas::Inspected::Sym(selection.sym),
                canvas::Inspected::Mic(_) => canvas::Inspected::Mic(selection.mic),
                other => other,
            };
            heading
        })
        .inner
    });
    heading.finish_in_pane(ui, rect);
    rect
}

/// The inspector's kind tabs, Cabinet / Rattles / Mics / Sym.
fn inspector_tabs(
    ui: &mut egui::Ui,
    controls: &[effects::EffectControl],
    selection: &mut Selection,
) {
    let labels: [&str; 4] = INSPECTOR_KINDS.map(|k| k.title);
    // The Grand and Harp cabinets have panes of their own, so the lit tab
    // follows the selection's kind, not the pane's title.
    let lit = match selection.inspected {
        canvas::Inspected::Cabinet => 0,
        canvas::Inspected::Rattle(_) => 1,
        canvas::Inspected::Mic(_) => 2,
        canvas::Inspected::Sym(_) => 3,
    };
    let strip = super::widgets::tab_strip(ui, &labels, lit, super::widgets::TAB_STRIP_HEIGHT, None);
    if let Some(i) = strip.clicked.filter(|&i| i != lit) {
        selection.inspected = match i {
            0 => canvas::Inspected::Cabinet,
            1 => {
                // The selected rattle if it plays, else the first that does.
                let on = |s: usize| Selector::Rattle.placed(controls, s);
                let s = if on(selection.rattle) {
                    selection.rattle
                } else {
                    (0..MAX_RATTLES)
                        .find(|&s| on(s))
                        .unwrap_or(selection.rattle)
                };
                canvas::Inspected::Rattle(s)
            }
            2 => canvas::Inspected::Mic(selection.mic),
            _ => canvas::Inspected::Sym(selection.sym),
        };
    }
}

/// The canvas pane's title (plan 29: the top view).
const CANVAS_TITLE: &str = "Top view";

/// What the pane sizes depend on: Workshop, the selection, the counts
/// (they grey panes and resize the selectors), the text size.
type SizesKey = (bool, usize, usize, usize, usize, u32, u32, u32, u32, u32);

/// The panel's pane sizes: the top row's height (String | Play), the
/// bottom row's (inspector | Global), the inspector's width and the Top
/// view's height.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Sizes {
    top: f32,
    bottom: f32,
    inspector_width: f32,
    left: f32,
}

/// Every pane of a row gets the tallest one's height over every exciter
/// (so it holds when the exciter changes; StyleGuide 5A), the inspector
/// the largest of its kinds' sizes (so it holds when the selection
/// changes), and the two columns end level: the shorter one's last pane
/// grows. Measured in a throwaway `Context` with this `Ui`'s style, never
/// in the live one: an in-frame probe drew every pane once per exciter
/// with the same ids, and egui flagged each reused knob and pill ("First/
/// Second use of widget ID", Bram #12). The Top view is measured with
/// default controls (its size never depends on their values). Cached in
/// the live context's memory until its key changes.
fn layout_sizes(ui: &egui::Ui, cx: Ctx<'_>) -> Sizes {
    let count = |name: &str| find(cx.controls, name).map_or(0, |c| c.value.get().to_bits());
    let key: SizesKey = (
        cx.workshop,
        cx.sel.string,
        cx.sel.sym,
        cx.sel.rattle,
        cx.sel.mic,
        count("Strings"),
        count("Sympathetic strings"),
        count("Mics"),
        (0..MAX_RATTLES)
            .filter(|&i| Selector::Rattle.placed(cx.controls, i))
            .fold(0, |m, i| m | 1 << i),
        ui.text_style_height(&egui::TextStyle::Body).to_bits(),
    );
    let id = egui::Id::new(("luthier_pane_sizes", cx.salt));
    if let Some((cached, sizes)) = ui
        .ctx()
        .memory(|m| m.data.get_temp::<(SizesKey, Sizes)>(id))
    {
        if cached == key {
            return sizes;
        }
    }
    let mut sizes = Sizes::default();
    let fixture = probe_controls();
    probe_frame_styled(ui.style().clone(), |ui| {
        apply_warm_visuals(ui);
        ui.spacing_mut().item_spacing = egui::vec2(ROW_GAP, ROW_GAP);
        // Each pass on its own spot, so it never overlaps (or clashes
        // with) the last one.
        for (i, pane) in TOP_ROW.iter().enumerate() {
            for e in 0..EXCITERS {
                let probe = Ctx {
                    readout: None,
                    sel: Selection {
                        exciter: e,
                        ..cx.sel
                    },
                    ..cx
                };
                let mut scratch = cx.sel;
                ui.push_id(("top", i, e), |ui| {
                    let (rect, ()) = titled_pane(ui, pane.title, 0.0, None, |ui| {
                        pane_contents(ui, pane, probe, &mut scratch)
                    });
                    sizes.top = sizes.top.max(rect.height());
                });
            }
        }
        let probe = Ctx {
            readout: None,
            ..cx
        };
        for (i, kind) in INSPECTOR_PANES.iter().enumerate() {
            let mut scratch = cx.sel;
            ui.push_id(("kind", i), |ui| {
                let rect = inspector_pane(ui, kind, probe, &mut scratch, 0.0, None);
                sizes.bottom = sizes.bottom.max(rect.height());
                sizes.inspector_width = sizes.inspector_width.max(rect.width());
            });
        }
        let mut scratch = cx.sel;
        ui.push_id("global", |ui| {
            let (rect, ()) = titled_pane(ui, GLOBAL_PANE.title, 0.0, None, |ui| {
                pane_contents(ui, &GLOBAL_PANE, probe, &mut scratch)
            });
            sizes.bottom = sizes.bottom.max(rect.height());
        });
        let left = Ctx {
            controls: &fixture,
            readout: None,
            ..cx
        };
        let mut scratch = Selection::default();
        ui.push_id("left", |ui| {
            let (rect, ()) = titled_pane(ui, CANVAS_TITLE, 0.0, None, |ui| {
                top_view_contents(ui, left, &mut scratch)
            });
            sizes.left = rect.height();
        });
    });
    // The columns end level.
    let right = sizes.top + ROW_GAP + sizes.bottom;
    if sizes.left > right {
        sizes.bottom += sizes.left - right;
    } else {
        sizes.left = right;
    }
    ui.ctx()
        .memory_mut(|m| m.data.insert_temp(id, (key, sizes)));
    sizes
}

/// A control for every Luthier param at its default: what the Top view is
/// measured with (never the live controls: StyleGuide 14).
fn probe_controls() -> Vec<effects::EffectControl> {
    lp::PARAMS
        .iter()
        .map(|p| {
            effects::EffectControl::new(
                p.name.to_string(),
                std::sync::Arc::new(crate::atomic_value::AtomicF32::new(p.default as f32)),
                p.min as f32,
                p.max as f32,
                p.default as f32,
            )
        })
        .collect()
}

fn workshop_id(salt: usize) -> egui::Id {
    egui::Id::new(("luthier_workshop", salt))
}

fn selection_id(salt: usize) -> egui::Id {
    egui::Id::new(("luthier_selection", salt))
}

/// Whether this instance's panel has Workshop open (UI state only, kept
/// in egui's memory by the instance's salt; off until toggled).
pub(crate) fn workshop_on(ctx: &egui::Context, salt: usize) -> bool {
    ctx.memory(|m| m.data.get_temp::<bool>(workshop_id(salt)))
        .unwrap_or(false)
}

/// Draws the panel. Returns the new Workshop state when the pill was just
/// clicked, so the caller can resize the window to
/// [`measure_panel_size`] for it.
pub(crate) fn draw_luthier_panel(
    ui: &mut egui::Ui,
    controls: &[effects::EffectControl],
    readout: Option<LuthierReadout>,
    salt: usize,
    preset_host: Option<&dyn PresetHost>,
) -> Option<bool> {
    let before = workshop_on(ui.ctx(), salt);
    let mut workshop = before;
    let mut selection = ui
        .ctx()
        .memory(|m| m.data.get_temp::<Selection>(selection_id(salt)))
        .unwrap_or_default();
    draw_panel(
        ui,
        controls,
        readout,
        salt,
        preset_host,
        &mut workshop,
        &mut selection,
    );
    ui.ctx()
        .memory_mut(|m| m.data.insert_temp(selection_id(salt), selection));
    (workshop != before).then(|| {
        ui.ctx()
            .memory_mut(|m| m.data.insert_temp(workshop_id(salt), workshop));
        ui.ctx().request_repaint();
        workshop
    })
}

/// This panel's real content size with Workshop `workshop`, laid out once
/// headlessly and cached; the layout depends only on which named
/// controls exist (every exciter's columns are reserved).
pub(crate) fn measure_panel_size(
    controls: &[effects::EffectControl],
    workshop: bool,
) -> egui::Vec2 {
    static MEASURED: [std::sync::OnceLock<egui::Vec2>; 2] =
        [std::sync::OnceLock::new(), std::sync::OnceLock::new()];
    measure_once(&MEASURED[usize::from(workshop)], |ui| {
        let mut shown = workshop;
        let mut selection = Selection::default();
        draw_panel(ui, controls, None, 0, None, &mut shown, &mut selection)
            + egui::Vec2::splat(MEASURED_SIZE_SAFETY_MARGIN)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// Every selection the panes can show.
    fn selections() -> impl Iterator<Item = Selection> {
        (0..EXCITERS).flat_map(|exciter| {
            (0..MAX_EXCITED).flat_map(move |string| {
                (0..MAX_SYMPATHETIC).flat_map(move |sym| {
                    (0..MAX_RATTLES).flat_map(move |rattle| {
                        (0..lp::MAX_MICS).map(move |mic| Selection {
                            exciter,
                            string,
                            sym,
                            rattle,
                            mic,
                            ..Selection::default()
                        })
                    })
                })
            })
        })
    }

    /// Every param name the panel can look up, over every selection.
    fn names() -> Vec<String> {
        let mut names: Vec<String> = vec![
            "Exciter".into(),
            "Quality".into(),
            "Strings".into(),
            "Sympathetic strings".into(),
        ];
        for sel in selections() {
            for pane in all_panes() {
                for knob in knobs_shown(pane, sel.exciter, true) {
                    names.push(knob.param.resolve(sel));
                    names.extend(knob.pad.map(String::from));
                }
                for row in pane.pills {
                    for pills in row.per_exciter[sel.exciter].unwrap_or(&[]) {
                        match *pills {
                            Pills::Choice(n, _) | Pills::Toggle(n, _) => names.push(n.resolve(sel)),
                            Pills::Selector(s) => names.extend(s.count_param().map(String::from)),
                            Pills::EcoHint(_)
                            | Pills::Impacts
                            | Pills::SymReadout
                            | Pills::Hint(_)
                            | Pills::MicSetups => {}
                        }
                    }
                }
            }
        }
        for (pair, _) in lp::KEY_VEL_PAIRS {
            names.push(format!("{pair} key"));
            names.push(format!("{pair} vel"));
        }
        for i in 0..MAX_RATTLES {
            names.push(format!("Rattle {} on", i + 1));
        }
        names.sort();
        names.dedup();
        names
    }

    /// A control for every name the panel can draw (ranges only matter
    /// for how a value reads; the counts start at 2 strings, 2 placed).
    fn controls() -> Vec<effects::EffectControl> {
        names()
            .into_iter()
            .map(|name| {
                let (min, max, default) = match name.as_str() {
                    "Exciter" => (0.0, 3.0, 0.0),
                    "Strings" => (0.0, 2.0, 1.0),
                    "Mics" => (0.0, 1.0, 1.0),
                    "Root" => (24.0, 96.0, 48.0),
                    "Sympathetic strings" => (0.0, 4.0, 2.0),
                    "Rattle 1 on" | "Rattle 3 on" => (0.0, 1.0, 1.0),
                    n if n.starts_with("Rattle ") && n.ends_with(" on") => (0.0, 1.0, 0.0),
                    n if n.ends_with("key") || n.ends_with("vel") => (-1.0, 1.0, 0.0),
                    _ => (0.0, 1.0, 0.5),
                };
                effects::EffectControl::new(
                    name,
                    Arc::new(crate::atomic_value::AtomicF32::new(default)),
                    min,
                    max,
                    default,
                )
            })
            .collect()
    }

    fn laid_out_size(
        controls: &[effects::EffectControl],
        width: f32,
        readout: Option<LuthierReadout>,
        workshop: bool,
        selection: Selection,
    ) -> egui::Vec2 {
        let ctx = crate::fonts::context();
        let mut size = egui::Vec2::ZERO;
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                ui.set_width(width);
                let mut shown = workshop;
                let mut sel = selection;
                size = draw_panel(ui, controls, readout, 7, None, &mut shown, &mut sel);
            });
        });
        size
    }

    /// Bram #12: in every state — Workshop off and on, each exciter, 0-4
    /// sympathetic strings, 1-3 excited strings — one frame of the live
    /// panel reports no widget id clash (egui paints "First/Second use of
    /// widget ID" for a reused interactive id) and paints nothing outside
    /// the panel's own rect (the clash markers of the old in-frame pane
    /// probe landed below it in rows of knob-sized squares).
    #[test]
    fn every_state_draws_unique_ids_inside_the_panel() {
        fn visit(shape: &egui::Shape, out: &mut Vec<(egui::Rect, Option<String>)>) {
            match shape {
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| visit(s, out)),
                egui::Shape::Text(t) => out.push((
                    shape.visual_bounding_rect(),
                    Some(t.galley.text().to_owned()),
                )),
                egui::Shape::Noop => {}
                s => out.push((s.visual_bounding_rect(), None)),
            }
        }
        let controls = controls();
        let set = |name: &str, v: f32| find(&controls, name).unwrap().value.set(v);
        let mut states = 0;
        for workshop in [false, true] {
            for exciter in 0..EXCITERS {
                for sym in 0..=MAX_SYMPATHETIC {
                    for strings in 0..MAX_EXCITED {
                        set("Exciter", exciter as f32);
                        set("Sympathetic strings", sym as f32);
                        set("Strings", strings as f32);
                        let ctx = crate::fonts::context();
                        ctx.options_mut(|o| o.warn_on_id_clash = true);
                        ctx.memory_mut(|m| m.data.insert_temp(workshop_id(3), workshop));
                        let input = egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(3_000.0, 3_000.0),
                            )),
                            ..Default::default()
                        };
                        let mut panel = egui::Rect::NOTHING;
                        let mut output = None;
                        for _ in 0..2 {
                            output = Some(crate::headless_frame::run_frame(
                                &ctx,
                                input.clone(),
                                |ui| {
                                    let ctx = &ui.ctx().clone();
                                    egui::Area::new(egui::Id::new("luthier_test"))
                                        .fixed_pos(egui::Pos2::ZERO)
                                        .show(ctx, |ui| {
                                            draw_luthier_panel(ui, &controls, None, 3, None);
                                            panel = ui.min_rect();
                                        });
                                },
                            ));
                        }
                        let mut shapes = Vec::new();
                        for clipped in output.unwrap().shapes {
                            visit(&clipped.shape, &mut shapes);
                        }
                        let what = format!(
                            "workshop {workshop}, exciter {exciter}, {sym} sympathetic, strings {strings}"
                        );
                        for (rect, text) in &shapes {
                            if let Some(t) = text {
                                assert!(!t.contains("use of"), "{what}: {t}");
                            }
                            assert!(
                                panel.expand(1.0).contains_rect(*rect),
                                "{what}: {rect:?} {text:?} outside the panel {panel:?}"
                            );
                        }
                        states += 1;
                    }
                }
            }
        }
        // The inspector's kinds over one and two mics, rattles in and out.
        set("Exciter", 0.0);
        set("Strings", 1.0);
        set("Sympathetic strings", 2.0);
        for workshop in [false, true] {
            for inspected in [
                canvas::Inspected::Cabinet,
                canvas::Inspected::Rattle(2),
                canvas::Inspected::Mic(1),
                canvas::Inspected::Sym(1),
            ] {
                for mics in [0.0, 1.0] {
                    for rattles in [0.0, 1.0] {
                        set("Mics", mics);
                        set("Rattle 2 on", rattles);
                        set("Rattle 3 on", rattles);
                        let ctx = crate::fonts::context();
                        ctx.options_mut(|o| o.warn_on_id_clash = true);
                        ctx.memory_mut(|m| {
                            m.data.insert_temp(workshop_id(3), workshop);
                            m.data.insert_temp(
                                selection_id(3),
                                Selection {
                                    inspected,
                                    ..Selection::default()
                                },
                            );
                        });
                        let input = egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(3_000.0, 3_000.0),
                            )),
                            ..Default::default()
                        };
                        let mut panel = egui::Rect::NOTHING;
                        let mut output = None;
                        for _ in 0..2 {
                            output = Some(crate::headless_frame::run_frame(
                                &ctx,
                                input.clone(),
                                |ui| {
                                    let ctx = &ui.ctx().clone();
                                    egui::Area::new(egui::Id::new("luthier_test"))
                                        .fixed_pos(egui::Pos2::ZERO)
                                        .show(ctx, |ui| {
                                            draw_luthier_panel(ui, &controls, None, 3, None);
                                            panel = ui.min_rect();
                                        });
                                },
                            ));
                        }
                        let mut shapes = Vec::new();
                        for clipped in output.unwrap().shapes {
                            visit(&clipped.shape, &mut shapes);
                        }
                        let what = format!(
                            "workshop {workshop}, {inspected:?}, mics {mics}, rattles {rattles}"
                        );
                        for (rect, text) in &shapes {
                            if let Some(t) = text {
                                assert!(!t.contains("use of"), "{what}: {t}");
                            }
                            assert!(
                                panel.expand(1.0).contains_rect(*rect),
                                "{what}: {rect:?} {text:?} outside the panel {panel:?}"
                            );
                        }
                        states += 1;
                    }
                }
            }
        }
        println!("{states} states clean");
    }

    /// StyleGuide 1's regression class: the panel sizes to its content,
    /// not to however wide a window it sits in, with Workshop off or on;
    /// Workshop makes it taller.
    #[test]
    fn panel_is_content_sized_and_sane() {
        let controls = controls();
        let sel = Selection::default();
        for workshop in [false, true] {
            let narrow = laid_out_size(&controls, 900.0, None, workshop, sel);
            let wide = laid_out_size(&controls, 4000.0, None, workshop, sel);
            assert_eq!(narrow, wide, "the panel grew with its window");
            println!("panel, workshop {workshop}: {narrow:?}");
            assert_within_budget(narrow, workshop);
        }
        let off = laid_out_size(&controls, 900.0, None, false, sel);
        let on = laid_out_size(&controls, 900.0, None, true, sel);
        assert!(on.y > off.y + 40.0, "{off:?} -> {on:?}");
    }

    /// Plan 29's budgets: the panel at most 1060 x 560 pt with Workshop
    /// off (1000 until the inspector's kinds became a tab strip, whose
    /// padding made it 8 pt wider; 1040 since pills gained two spaces of
    /// breathing room each side, 1060 since the panes' side margins grew) and 1220 x 800 with it on (the 960 pt
    /// tall screens, less the desktop's bar, the title bar and the
    /// wrapper's bar).
    fn assert_within_budget(size: egui::Vec2, workshop: bool) {
        let budget = if workshop {
            egui::vec2(1_220.0, 800.0)
        } else {
            egui::vec2(1_060.0, 560.0)
        };
        assert!(size.x > 300.0 && size.y > 40.0, "{size:?}");
        assert!(
            size.x <= budget.x && size.y <= budget.y,
            "workshop {workshop}: {size:?} over {budget:?}"
        );
    }

    /// Picking another exciter, another selected string, rattle or mic,
    /// or another inspector kind swaps knobs and pills but never the
    /// panel's size (the window is sized per Workshop state only).
    #[test]
    fn switching_the_exciter_or_string_does_not_resize_the_panel() {
        let controls = controls();
        for workshop in [false, true] {
            let first = laid_out_size(&controls, 900.0, None, workshop, Selection::default());
            for exciter in 0..EXCITERS {
                find(&controls, "Exciter")
                    .unwrap()
                    .value
                    .set(exciter as f32);
                for (string, sym, rattle, mic) in [(0, 0, 0, 0), (1, 2, 5, 1), (2, 3, 7, 0)] {
                    for inspected in [
                        canvas::Inspected::Cabinet,
                        canvas::Inspected::Rattle(rattle),
                        canvas::Inspected::Mic(mic),
                        canvas::Inspected::Sym(sym),
                    ] {
                        let sel = Selection {
                            exciter,
                            string,
                            sym,
                            rattle,
                            mic,
                            inspected,
                        };
                        assert_eq!(
                            laid_out_size(&controls, 900.0, None, workshop, sel),
                            first,
                            "exciter {exciter}, string {string}, {inspected:?}, workshop {workshop}"
                        );
                    }
                }
            }
            find(&controls, "Exciter").unwrap().value.set(0.0);
        }
    }

    /// A live readout never changes the panel's size (the window is sized
    /// once, from a pass without readouts).
    #[test]
    fn readouts_do_not_resize_the_panel() {
        let r = LuthierReadout {
            voices: 32,
            voice_cap: 32,
            budget_used_ns: 1_500.0,
            budget_ns: 1_200.0,
            runaway_voices: 123_456,
            network_resets: 20_000,
            fdtd_fallbacks: 9_999,
            hard_cuts: 10_000,
            overload_steals: 12_345,
            sym_replacements: 99_999,
            key_vel_detached: 0b1010_1010,
            ..LuthierReadout::default()
        };
        let controls = controls();
        let sel = Selection::default();
        for workshop in [false, true] {
            assert_eq!(
                laid_out_size(&controls, 900.0, None, workshop, sel),
                laid_out_size(&controls, 900.0, Some(r), workshop, sel)
            );
        }
    }

    /// The Material pad maps the pointer to both params (x right, y down,
    /// clamped), and the impacts readout never outgrows its room.
    #[test]
    fn the_material_pad_and_the_impacts_readout() {
        let rect = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(64.0, 64.0));
        assert_eq!(pad_value(rect, egui::pos2(10.0, 20.0)), (0.0, 0.0));
        assert_eq!(pad_value(rect, egui::pos2(42.0, 84.0)), (0.5, 1.0));
        assert_eq!(pad_value(rect, egui::pos2(500.0, -5.0)), (1.0, 0.0));
        let r = LuthierReadout {
            rattle_impacts_per_s: 12_345.0,
            ..LuthierReadout::default()
        };
        assert_eq!(impacts_line(Some(r)), "999.9 strikes/s");
        assert_eq!(impacts_line(None), "- strikes/s");
        assert_eq!(MATERIAL.pad, Some("Material y"));
    }

    /// Each pane's own size, Workshop off and on, widest over the
    /// exciters (what the pane rows are arranged by). `cargo test
    /// diag_pane_sizes -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn diag_pane_sizes() {
        let controls = controls();
        for workshop in [false, true] {
            for pane in all_panes() {
                let mut size = egui::Vec2::ZERO;
                crate::ui::panel_probe::probe_frame(|ui| {
                    apply_warm_visuals(ui);
                    ui.spacing_mut().item_spacing = egui::vec2(ROW_GAP, ROW_GAP);
                    for exciter in 0..EXCITERS {
                        let cx = Ctx {
                            controls: &controls,
                            readout: None,
                            workshop,
                            sel: Selection {
                                exciter,
                                ..Selection::default()
                            },
                            salt: exciter,
                            live: true,
                        };
                        let mut sel = cx.sel;
                        ui.push_id(exciter, |ui| {
                            let (rect, ()) = titled_pane(ui, pane.title, 0.0, None, |ui| {
                                pane_contents(ui, pane, cx, &mut sel)
                            });
                            size = size.max(rect.size());
                        });
                    }
                });
                println!("workshop {workshop}: {:<32} {size:?}", pane.title);
            }
        }
    }

    /// The cabinet inspector follows the Shape: the Grand's shows the Lid
    /// where the others show Hole size, and a hint for the Holes pills;
    /// the Cabinet tab stays lit on either.
    #[test]
    fn the_grand_cabinet_shows_the_lid_instead_of_the_holes() {
        let controls = controls();
        let shape = find(&controls, "Shape").unwrap();
        let labels = |pane: &Pane| -> Vec<&str> {
            knobs_shown(pane, 0, false)
                .iter()
                .map(|k| k.label)
                .collect()
        };
        for (value, lid) in [(1.0, false), (3.0, true)] {
            shape.value.set(value);
            let pane = inspector_kind(canvas::Inspected::Cabinet, &controls);
            assert_eq!(pane.title, "Cabinet");
            let shown = labels(pane);
            assert_eq!(shown.contains(&"Lid"), lid, "{shown:?}");
            assert_eq!(shown.contains(&"Hole size"), !lid, "{shown:?}");
        }
        assert_eq!(lp::describe_lid(0.0), "Closed");
        assert_eq!(lp::describe_lid(0.5), "Half stick");
        assert_eq!(lp::describe_lid(1.0), "Full stick");
        assert_eq!(lp::describe_lid(0.3), "30 % open");
    }

    /// Plan 13's intuitiveness test (plan 11, test 34): with Workshop off
    /// no pane shows more than 9 knobs or 3 pill rows, for any exciter.
    #[test]
    fn test_34_workshop_off_keeps_every_pane_small() {
        for pane in all_panes() {
            for (exciter, label) in EXCITER_LABELS.iter().enumerate() {
                let knobs = knobs_shown(pane, exciter, false).len();
                let pills = pill_rows_shown(pane, exciter);
                println!("{} / {label}: {knobs} knobs, {pills} pill rows", pane.title);
                assert!(knobs <= 9, "{}: {knobs} knobs", pane.title);
                assert!(pills <= 3, "{}: {pills} pill rows", pane.title);
            }
        }
    }

    /// Plan 13's other half: with Workshop on, every knob whose value has
    /// Key/Vel routing (plan 17E) carries its pair, and every position
    /// its *Fix. Pos* pin.
    #[test]
    fn workshop_on_puts_the_key_vel_pair_under_every_routed_knob() {
        let routed = [
            ("Protrusion", kv::PROTRUSION),
            ("Pick stiffness", kv::PICK_STIFFNESS),
            ("Finger depth", kv::PROTRUSION),
            ("Finger stiffness", kv::PICK_STIFFNESS),
            ("Hammer mass", kv::HAMMER_MASS),
            ("Hardness", kv::HARDNESS),
            ("Bow force", kv::BOW_FORCE),
            ("Bow speed", kv::BOW_SPEED),
            ("Release", kv::DAMPER_MASS),
            ("Damping", kv::DAMPING),
            ("Brightness", kv::BRIGHTNESS),
        ];
        let mut seen = std::collections::HashSet::new();
        let sel = Selection::default();
        for pane in all_panes() {
            for exciter in 0..EXCITERS {
                for knob in knobs_shown(pane, exciter, true) {
                    let name = knob.param.resolve(Selection { exciter, ..sel });
                    let expected = routed.iter().find(|r| r.0 == name).map(|r| r.1);
                    assert_eq!(knob.kv, expected, "{name}");
                    if let Some(pair) = knob.kv {
                        seen.insert(pair);
                    }
                }
            }
        }
        // The positions' pairs sit on the string ruler (Workshop): every
        // pair is reachable somewhere, and the ruler draws its two.
        seen.extend(ruler::RULER_KV.map(|(_, pair)| pair));
        assert_eq!(seen.len(), lp::KEY_VEL_PAIRS.len());
        let controls = controls();
        let texts = crate::ui::preset_ui::painted_texts(|ui| {
            let mut shown = true;
            let mut selection = Selection::default();
            draw_panel(ui, &controls, None, 0, None, &mut shown, &mut selection);
        });
        for (label, _) in ruler::RULER_KV {
            assert!(texts.iter().any(|t| t == label), "{label}: {texts:?}");
        }
    }

    /// A knob of "the selected string" names the selected string's param.
    #[test]
    fn names_follow_the_selection() {
        let sel = |string, sym| Selection {
            exciter: 0,
            string,
            sym,
            rattle: 2,
            ..Selection::default()
        };
        assert_eq!(DAMPING.param.resolve(sel(0, 0)), "Damping");
        assert_eq!(DAMPING.param.resolve(sel(2, 0)), "String 3 damping");
        assert_eq!(SYM_COUPLING.param.resolve(sel(0, 3)), "Sym 4 coupling");
        assert_eq!(RATTLE_GAP.param.resolve(sel(0, 0)), "Rattle 3 gap");
        assert_eq!(note_name(48.0), "C3");
    }

    /// The selector's count params: the excited strings count from 1, the
    /// sympathetic ones from 0.
    #[test]
    fn selector_counts() {
        assert_eq!(Selector::Excited.count(0.0), 1);
        assert_eq!(Selector::Excited.count(2.0), 3);
        assert_eq!(Selector::Excited.value_for(2), 1.0);
        assert_eq!(Selector::Sympathetic.count(0.0), 0);
        assert_eq!(Selector::Sympathetic.value_for(4), 4.0);
        assert_eq!(Selector::Rattle.count(0.0), 0);
        assert_eq!(Selector::Rattle.count(9.0), 4);
        assert_eq!(Selector::Rattle.value_for(3), 3.0);
        assert!(Selector::Rattle.has_add_remove());
    }

    /// Bram #11: a sympathetic string whose ratio was set in the Workshop
    /// reads as overridden (its selector pill's dot), and handing it back
    /// restores every ratio param's default, the count's interval.
    #[test]
    fn a_sympathetic_override_shows_and_hands_back() {
        let controls = controls();
        assert!(!(0..MAX_SYMPATHETIC).any(|i| sym_overridden(&controls, i)));
        find(&controls, "Sym 2 ratio").unwrap().value.set(0.9);
        find(&controls, "Sym 2 q").unwrap().value.set(0.2);
        assert!(sym_overridden(&controls, 1));
        assert!(!sym_overridden(&controls, 0));
        sym_reset(&controls, 1);
        assert!(!sym_overridden(&controls, 1));
        assert_eq!(find(&controls, "Sym 2 q").unwrap().value.get(), 0.5);
        assert!(!Selector::Sympathetic.has_add_remove());
        assert!(Selector::Excited.has_add_remove());
    }

    #[test]
    fn key_vel_sliders_show_the_macro_until_detached() {
        let mut r = LuthierReadout::default();
        r.key_vel_share[3] = 0.72;
        assert_eq!(kv_shown(-0.1, None, 3), (-0.1, false));
        assert_eq!(kv_shown(-0.1, Some(r), 3), (0.72, false));
        r.key_vel_detached = 1 << 3;
        assert_eq!(kv_shown(-0.1, Some(r), 3), (-0.1, true));
        assert_eq!(kv_dragged(0.0, 20.0, 40.0), 1.0);
        assert_eq!(kv_dragged(0.5, -10.0, 40.0), 0.0);
        assert_eq!(kv_dragged(-0.9, -30.0, 40.0), -1.0);
    }

    /// The Workshop pill flips the state the caller resizes by, and
    /// nothing else does.
    #[test]
    fn the_workshop_pill_toggles_and_reports_it() {
        let controls = controls();
        let ctx = crate::fonts::context();
        assert!(!workshop_on(&ctx, 7));
        let mut toggled = None;
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                toggled = draw_luthier_panel(ui, &controls, None, 7, None);
            });
        });
        assert_eq!(toggled, None);
        ctx.memory_mut(|m| m.data.insert_temp(workshop_id(7), true));
        assert!(workshop_on(&ctx, 7));
        assert!(!workshop_on(&ctx, 8), "per instance");
    }

    /// The Mics inspector's setups: the Init lights Close pair; a click on
    /// Spaced writes both mics in one gesture (one undo entry, which puts
    /// the Init pair back) and lights it.
    #[test]
    fn a_mic_setup_click_sets_both_mics_as_one_gesture() {
        let controls = top_view::tests::all_controls();
        assert_eq!(mic_setup_shown(&controls), Some(0));
        let ctx = crate::fonts::context();
        ctx.memory_mut(|m| {
            m.data.insert_temp(
                selection_id(4),
                Selection {
                    inspected: canvas::Inspected::Mic(0),
                    ..Selection::default()
                },
            )
        });
        let mut undo = crate::param_undo::ParamUndo::default();
        undo.bind(&controls);
        let mut time = 0.0;
        let mut frame = |events: Vec<egui::Event>, undo: &mut crate::param_undo::ParamUndo| {
            time += 0.05;
            let before = crate::param_undo::ParamUndo::snapshot(&controls);
            let input = egui::RawInput {
                events,
                time: Some(time),
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1_400.0, 1_000.0),
                )),
                ..Default::default()
            };
            let out = crate::headless_frame::run_frame(&ctx, input, |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    draw_luthier_panel(ui, &controls, None, 4, None);
                });
            });
            undo.observe(
                &before,
                &controls,
                crate::param_undo::GestureInput::from_ctx(&ctx),
            );
            out
        };
        let mut spaced = None;
        for _ in 0..3 {
            let out = frame(Vec::new(), &mut undo);
            for clipped in out.shapes {
                if let egui::Shape::Text(t) = &clipped.shape {
                    if t.galley.text() == "Spaced" {
                        spaced = Some(t.visual_bounding_rect().center());
                    }
                }
            }
        }
        let at = spaced.expect("the Mics inspector shows the setups");
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(vec![egui::Event::PointerMoved(at)], &mut undo);
        frame(vec![button(true)], &mut undo);
        frame(vec![button(false)], &mut undo);
        frame(Vec::new(), &mut undo);
        assert_eq!(mic_setup_shown(&controls), Some(1));
        assert!(undo.undo(&controls, None));
        assert_eq!(
            mic_setup_shown(&controls),
            Some(0),
            "one entry for both mics"
        );
        assert!(!undo.undo(&controls, None));
    }

    /// The panel's copy of the plugin's Stiffness map: the numbers the
    /// plugin's own text shows (its contract golden) and a round trip.
    #[test]
    fn stiffness_knob_reads_b_in_thousandths() {
        assert_eq!(stiffness_show(0.0), "0.000 x1e-3");
        assert_eq!(stiffness_show(0.4), "0.500 x1e-3");
        assert_eq!(stiffness_show(1.0), "20.000 x1e-3");
        for t in [0.1, 0.4, 0.8] {
            let b = lp::stiffness_from_knob(t as f64) as f32;
            assert!((stiffness_position(b * 1e3) - t).abs() < 1e-4);
        }
    }

    #[test]
    fn readout_lines_show_voices_and_budget() {
        let r = LuthierReadout {
            voices: 3,
            voice_cap: 11,
            budget_used_ns: 600.0,
            budget_ns: 1_200.0,
            hard_cuts: 2,
            ..LuthierReadout::default()
        };
        assert_eq!(
            counters_line(Some(r)),
            "guard 0  reset 0  fallback 0  cut 2  shed 0  re-placed 0"
        );
        let (voices, budget, fraction) = readout_lines(Some(r));
        assert_eq!(voices, "voices 3 of 11");
        assert_eq!(budget, "CPU budget 50 %");
        assert_eq!(fraction, 0.5);
    }

    /// StyleGuide's TriadicSynth lesson: measure the panel on the exact
    /// path the app takes, with a real loaded Luthier's controls (not the
    /// fixture above), so a control the fixture lacks can't hide a
    /// ballooning layout. Every control the panel looks up, for every
    /// selection, must exist.
    #[test]
    fn every_heading_rule_fits_inside_its_pane() {
        let ctx = crate::fonts::context();
        let mut app = crate::SlimphonicApp::new(ctx, None, None);
        let path = &crate::bundled_luthier_path();
        let idx = app.add_track_with_clap_plugin(path, crate::BUNDLED_LUTHIER_ID, "Slim Luthier");
        let crate::InstrumentSlot::Plugin(handle) = &app.tracks[idx].slot else {
            panic!("expected a Clap slot");
        };
        // The panes and the canvas's.
        // Top view, String, Play, the inspector and Global.
        let panes = 5;
        for workshop in [false, true] {
            let rules = crate::ui::panel_probe::heading_rules_in(Some(BRASS), |ui| {
                let mut shown = workshop;
                let mut selection = Selection::default();
                draw_panel(
                    ui,
                    &handle.controls,
                    None,
                    0,
                    None,
                    &mut shown,
                    &mut selection,
                );
            });
            assert_eq!(rules, panes, "workshop {workshop}");
        }
    }

    /// The shared preset bar (Init / Load / Save) heads the panel, and
    /// Luthier presets have their own extension.
    #[test]
    fn panel_shows_the_preset_bar() {
        let controls = controls();
        let texts = crate::ui::preset_ui::painted_texts(|ui| {
            let mut shown = false;
            let mut selection = Selection::default();
            draw_panel(ui, &controls, None, 0, None, &mut shown, &mut selection);
        });
        assert!(crate::ui::preset_ui::shows_preset_bar(&texts), "{texts:?}");
        let bar = crate::ui::panel_probe::probe_frame(|ui| {
            apply_warm_visuals(ui);
            let target = PresetTarget {
                plugin_id: crate::BUNDLED_LUTHIER_ID,
                controls: &controls,
                host: None,
            };
            preset_bar(ui, &target, 0, None)
        });
        println!("preset bar: {:?}", bar.size());
        assert_eq!(
            crate::presets::preset_extension(crate::BUNDLED_LUTHIER_ID),
            "luthier"
        );
    }

    #[test]
    fn measured_size_with_the_real_plugin_is_finite_and_sane() {
        let ctx = crate::fonts::context();
        let mut app = crate::SlimphonicApp::new(ctx, None, None);
        let path = &crate::bundled_luthier_path();
        let idx = app.add_track_with_clap_plugin(path, crate::BUNDLED_LUTHIER_ID, "Slim Luthier");
        let crate::InstrumentSlot::Plugin(handle) = &app.tracks[idx].slot else {
            panic!("expected a Clap slot");
        };
        for name in names() {
            assert!(
                find(&handle.controls, &name).is_some(),
                "the plugin has no '{name}'"
            );
        }
        for workshop in [false, true] {
            let size = measure_panel_size(&handle.controls, workshop);
            println!("measured panel, workshop {workshop}: {size:?}");
            assert!(size.x.is_finite() && size.y.is_finite(), "{size:?}");
            assert_within_budget(size, workshop);
        }
    }

    /// The panel's size as a running app at `ppp` lays it out, set up the
    /// way `main` does: app fonts, every text style at `UI_FONT_SIZE`,
    /// laid out one pass after the fonts are set.
    fn panel_size_in_app(ppp: f32) -> egui::Vec2 {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(ppp);
        ctx.global_style_mut(|s| {
            s.text_styles
                .values_mut()
                .for_each(|f| f.size = crate::UI_FONT_SIZE)
        });
        ctx.set_fonts(crate::fonts::font_definitions());
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |_| {});
        crate::fonts::sync_button_padding(&ctx);
        let controls = controls();
        let mut size = egui::Vec2::ZERO;
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let mut workshop = false;
                let mut selection = Selection::default();
                size = draw_panel(ui, &controls, None, 0, None, &mut workshop, &mut selection)
                    + egui::Vec2::splat(MEASURED_SIZE_SAFETY_MARGIN);
            });
        });
        size
    }

    /// What the window needs, never less: the measurement runs in
    /// `fonts::context` (the app's fonts and text sizes, on the first open
    /// too), and at the window's scale it is the app's own layout.
    #[test]
    fn the_measuring_context_lays_the_panel_out_like_the_app() {
        for ppp in [1.0, 1.5, 2.0] {
            let measured =
                super::super::panel_probe::probe_frame_in(crate::fonts::context_at(ppp), |ui| {
                    let controls = controls();
                    let mut workshop = false;
                    let mut selection = Selection::default();
                    draw_panel(ui, &controls, None, 0, None, &mut workshop, &mut selection)
                        + egui::Vec2::splat(MEASURED_SIZE_SAFETY_MARGIN)
                });
            assert_eq!(measured, panel_size_in_app(ppp), "at ppp {ppp}");
        }
    }

    /// Writes what the panel paints (Workshop off and on, the real
    /// plugin's controls) as plain shape lines to `target/live/
    /// luthier_panel_{off,on}.txt`, for an eye check rendered outside the
    /// app. `cargo test diag_dump_panel -- --ignored`.
    #[test]
    #[ignore]
    fn diag_dump_panel() {
        use std::fmt::Write as _;
        fn rgba(c: egui::Color32) -> String {
            format!("{},{},{},{}", c.r(), c.g(), c.b(), c.a())
        }
        fn dump(shape: &egui::Shape, out: &mut String) {
            match shape {
                egui::Shape::Vec(v) => v.iter().for_each(|s| dump(s, out)),
                egui::Shape::Rect(r) => {
                    let _ = writeln!(
                        out,
                        "rect {} {} {} {} {} {} {} {}",
                        r.rect.min.x,
                        r.rect.min.y,
                        r.rect.max.x,
                        r.rect.max.y,
                        f32::from(r.corner_radius.nw),
                        rgba(r.fill),
                        r.stroke.width,
                        rgba(r.stroke.color)
                    );
                }
                egui::Shape::Circle(c) => {
                    let _ = writeln!(
                        out,
                        "circle {} {} {} {} {} {}",
                        c.center.x,
                        c.center.y,
                        c.radius,
                        rgba(c.fill),
                        c.stroke.width,
                        rgba(c.stroke.color)
                    );
                }
                egui::Shape::LineSegment { points, stroke } => {
                    let color = stroke.color;
                    let _ = writeln!(
                        out,
                        "line {} {} {} {} {} {}",
                        points[0].x,
                        points[0].y,
                        points[1].x,
                        points[1].y,
                        stroke.width,
                        rgba(color)
                    );
                }
                egui::Shape::Path(p) => {
                    let color = match &p.stroke.color {
                        egui::epaint::ColorMode::Solid(c) => *c,
                        _ => egui::Color32::GRAY,
                    };
                    let pts: Vec<String> = p
                        .points
                        .iter()
                        .map(|q| format!("{},{}", q.x, q.y))
                        .collect();
                    let _ = writeln!(
                        out,
                        "path {} {} {} {} {}",
                        u8::from(p.closed),
                        rgba(p.fill),
                        p.stroke.width,
                        rgba(color),
                        pts.join(" ")
                    );
                }
                egui::Shape::Mesh(m) => {
                    for t in m.indices.chunks(3) {
                        let v: Vec<String> = t
                            .iter()
                            .map(|&i| {
                                let v = m.vertices[i as usize];
                                format!("{},{}", v.pos.x, v.pos.y)
                            })
                            .collect();
                        let c = m.vertices[t[0] as usize].color;
                        let _ = writeln!(out, "tri {} {}", rgba(c), v.join(" "));
                    }
                }
                egui::Shape::Text(t) => {
                    let section = t.galley.job.sections.first();
                    let size = section.map_or(12.0, |s| s.format.font_id.size);
                    let color = t
                        .override_text_color
                        .or(section.map(|s| s.format.color))
                        .unwrap_or(egui::Color32::WHITE);
                    let _ = writeln!(
                        out,
                        "text {} {} {} {} {}",
                        t.pos.x,
                        t.pos.y,
                        size,
                        rgba(color),
                        t.galley.text().replace('\n', " ")
                    );
                }
                _ => {}
            }
        }
        let ctx = crate::fonts::context();
        let mut app = crate::SlimphonicApp::new(ctx, None, None);
        let path = &crate::bundled_luthier_path();
        let idx = app.add_track_with_clap_plugin(path, crate::BUNDLED_LUTHIER_ID, "Slim Luthier");
        let crate::InstrumentSlot::Plugin(handle) = &app.tracks[idx].slot else {
            panic!("expected a Clap slot");
        };
        for (workshop, name) in [(false, "off"), (true, "on")] {
            let ctx = crate::fonts::context();
            ctx.memory_mut(|m| m.data.insert_temp(workshop_id(1), workshop));
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1_400.0, 1_100.0),
                )),
                ..Default::default()
            };
            let mut out = None;
            for _ in 0..2 {
                out = Some(crate::headless_frame::run_frame(
                    &ctx,
                    input.clone(),
                    |ui| {
                        egui::CentralPanel::default().show_inside(ui, |ui| {
                            draw_luthier_panel(ui, &handle.controls, None, 1, None);
                        });
                    },
                ));
            }
            let mut text = String::new();
            for clipped in out.unwrap().shapes {
                dump(&clipped.shape, &mut text);
            }
            let file = concat!(env!("CARGO_MANIFEST_DIR"), "/target/live/luthier_panel_");
            std::fs::write(format!("{file}{name}.txt"), text).unwrap();
        }
    }

    /// Every pill (Quality, Workshop, the choice rows, the selectors, the
    /// Top view's chips) is a standard borderless pill, Workshop off and on.
    #[test]
    fn every_pill_is_borderless() {
        let controls = controls();
        for workshop in [false, true] {
            crate::ui::panel_probe::assert_pills_are_borderless(10, |ui| {
                let mut shown = workshop;
                let mut selection = Selection::default();
                draw_panel(ui, &controls, None, 0, None, &mut shown, &mut selection);
            });
        }
    }

    /// The excited strings' "3" is inactive while two strings are placed:
    /// no hover tint, and a click doesn't select it; placed, the click
    /// selects it.
    #[test]
    fn a_string_pill_is_inactive_until_its_string_is_placed() {
        use crate::ui::panel_probe::{accent_frame, find_text, hover_and_click, paints_accent_in};
        for count in [2, 3] {
            let controls = controls();
            let strings = find(&controls, "Strings").unwrap();
            strings.value.set(Selector::Excited.value_for(count));
            let ctx = crate::fonts::context();
            let mut selected = 0;
            let mut draw =
                |ui: &mut egui::Ui| selector_pills(ui, Selector::Excited, &controls, &mut selected);
            let out = accent_frame(&ctx, Vec::new(), &mut draw);
            let pill = find_text(&out.shapes, "3").expect("the third string's pill");
            let shapes = hover_and_click(&ctx, pill.center(), &mut draw);
            let placed = count == 3;
            assert_eq!(paints_accent_in(&shapes, pill), placed, "{count} strings");
            // The inactive look's pill grey, not egui's disabled fade.
            let grey = crate::ui::widgets::inactive_look(&ctx.global_style().visuals).pill;
            let greyed = shapes.iter().any(|shape| {
                matches!(shape, egui::Shape::Rect(r) if r.rect.contains(pill.center()) && r.fill == grey)
            });
            assert_eq!(greyed, !placed, "{count} strings");
            assert_eq!(selected, if placed { 2 } else { 0 }, "{count} strings");
        }
    }

    /// "-" is inactive at one string and "+" at the most: no hover tint,
    /// and a click leaves the count; in between, both act.
    #[test]
    fn minus_and_plus_are_inactive_at_the_fewest_and_the_most_strings() {
        use crate::ui::panel_probe::{accent_frame, find_text, hover_and_click, paints_accent_in};
        for (count, label, after) in [
            (1, REMOVE_LABEL, 1),
            (2, REMOVE_LABEL, 1),
            (MAX_EXCITED, ADD_LABEL, MAX_EXCITED),
            (MAX_EXCITED - 1, ADD_LABEL, MAX_EXCITED),
        ] {
            let controls = controls();
            let strings = find(&controls, "Strings").unwrap();
            strings.value.set(Selector::Excited.value_for(count));
            let ctx = crate::fonts::context();
            let mut selected = 0;
            let mut draw =
                |ui: &mut egui::Ui| selector_pills(ui, Selector::Excited, &controls, &mut selected);
            let out = accent_frame(&ctx, Vec::new(), &mut draw);
            let pill = find_text(&out.shapes, label).expect("the pill");
            let shapes = hover_and_click(&ctx, pill.center(), &mut draw);
            let acts = count != after;
            assert_eq!(paints_accent_in(&shapes, pill), acts, "{label} at {count}");
            let now = Selector::Excited.count(strings.value.get());
            assert_eq!(now, after, "{label} at {count}");
        }
    }

    /// With one mic and mic 2 selected, the Mics pane's per-mic rows are
    /// inactive: the pattern pills and the per-mic knobs paint no accent
    /// and a click on a pattern leaves it; with two mics the click sets
    /// it and the knobs draw their arcs.
    #[test]
    fn a_greyed_panes_per_mic_pills_and_knobs_are_inactive() {
        use crate::ui::panel_probe::{accent_frame, find_text, hover_and_click, paints_accent_in};
        for mics in [1, 2] {
            let controls = controls();
            let mics_control = find(&controls, "Mics").unwrap();
            mics_control.value.set(Selector::Mic.value_for(mics));
            let sel = Selection {
                mic: 1,
                ..Selection::default()
            };
            let pattern = find(&controls, &Name::Mic("pattern").resolve(sel)).unwrap();
            pattern.value.set(0.0);
            let cx = Ctx {
                controls: &controls,
                readout: None,
                workshop: false,
                sel,
                salt: 0,
                live: true,
            };
            let ctx = crate::fonts::context();
            let mut selection = sel;
            let mut draw = |ui: &mut egui::Ui| pane_contents(ui, &MIC_PANE, cx, &mut selection);
            let out = accent_frame(&ctx, Vec::new(), &mut draw);
            let pill = find_text(&out.shapes, lp::PATTERN_LABELS[1]).expect("the pattern pill");
            let shapes = hover_and_click(&ctx, pill.center(), &mut draw);
            let live = mics == 2;
            // The pattern row and everything under it: the setups (unlit
            // here) and the per-mic knobs.
            let below = egui::Rect::everything_below(pill.top());
            assert_eq!(paints_accent_in(&shapes, below), live, "{mics} mics");
            assert_eq!(
                pattern.value.get(),
                if live { 1.0 } else { 0.0 },
                "{mics} mics"
            );
        }
    }
}
