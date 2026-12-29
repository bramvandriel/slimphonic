//! The Slim Piano's editor panel: a Grand | Upright | Electric | Harpsichord selector, the credits behind an (i) mark, a
//! row of six knobs and, only while the sound is Electric, a second row of three, each under a
//! column of the first, then the key strip (every key lit: the engine sounds them all). The
//! window is one size for all four sounds. A failed set load replaces the knobs with
//! one line. Its params (`plugins/slimphonic_piano/src/params.rs`'s `PARAM_SPECS`) are looked
//! up by name.
//!
//! A read-only view in, actions out (`ui/links_ui.rs`' shape): `piano_view` reads the controls,
//! `draw_view` paints it and returns the selector's `PianoAction`s, `apply_piano_action` writes
//! them. The knobs are the shared knob widget and write their own controls, so an action
//! exists only for the selector.

use std::sync::Arc;

use eframe::egui;

use crate::texts;

use super::panel_probe::{probe_controls_from, probe_instrument_handle, PerScale};
use super::widgets::{
    button_pill, callout, db_format, labeled_knob_control_sized, pill_width_for, playable_strip,
    selector_rule, CalloutKind, KnobFormat, KnobSize, PANEL_ROW_GAP,
};
use crate::effects::{self, find_control as find};
use crate::{parameters, plugin_log, InstrumentHandle};

/// Which set new notes play: the Sound parameter, 0 to 3.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Sound {
    Grand,
    Upright,
    Electric,
    Harpsichord,
}

impl Sound {
    const ALL: [Sound; 4] = [
        Sound::Grand,
        Sound::Upright,
        Sound::Electric,
        Sound::Harpsichord,
    ];

    /// The nearest of the four steps (the plugin rounds the same way).
    fn of_value(value: f32) -> Self {
        match value.round() as i32 {
            ..=0 => Sound::Grand,
            1 => Sound::Upright,
            2 => Sound::Electric,
            _ => Sound::Harpsichord,
        }
    }

    /// The sound `controls` select (Grand when there is no Sound parameter).
    pub(crate) fn of_controls(controls: &[effects::EffectControl]) -> Self {
        find(controls, SOUND_PARAM).map_or(Sound::Grand, |c| Self::of_value(c.value.get()))
    }

    fn value(self) -> f32 {
        match self {
            Sound::Grand => 0.0,
            Sound::Upright => 1.0,
            Sound::Electric => 2.0,
            Sound::Harpsichord => 3.0,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Sound::Grand => "Grand",
            Sound::Upright => "Upright",
            Sound::Electric => "Electric",
            Sound::Harpsichord => "Harpsichord",
        }
    }

    /// One set's part of the (i) mark's text: the full credit, what was done to the samples
    /// and the licence with its link (CC BY asks for all three).
    /// Too long for the texts file's one-short-line rule, and a credit, not a hover.
    fn credit_line(self) -> &'static str {
        match self {
            Sound::Grand => {
                "Grand piano. Samples: Salamander Grand Piano by Alexander Holm, remastered as \
                 Accurate-Salamander 6.2e by Chisato Yamauchi; layers selected, trimmed, \
                 looped, re-encoded, levels voiced. Licence: CC BY 3.0, \
                 https://creativecommons.org/licenses/by/3.0/"
            }
            Sound::Upright => {
                "Upright piano. Notes: Meta Piano (Meta Open Sound); key-release and pedal \
                 noises: Upright Piano, Knight, Versilian Community Sample Library (VCSL), \
                 sampled by Simon Dalzell. Layers selected, thinned, trimmed, looped, \
                 re-encoded, levels voiced. Licence: CC0 1.0 (both)."
            }
            Sound::Electric => {
                "Electric piano. Samples: mda ePiano by Paul Kellett (2008), with the JUCE \
                 version by M.I. Hollemans. Licence: MIT."
            }
            Sound::Harpsichord => {
                "Harpsichord. With thanks to Versilian Studios and everyone behind the Versilian \
                 Community Sample Library (VCSL), who recorded all 61 notes of this instrument, \
                 and the sound of every key let go, and gave them to the world. The library does \
                 not say who built it. Thinned, trimmed, looped, re-encoded, levels voiced. \
                 Licence: CC0 1.0, https://github.com/sgossner/VCSL"
            }
        }
    }

    /// Every set's credit, one per line: the text behind the header's (i) mark.
    fn all_credits() -> String {
        Self::ALL.map(Sound::credit_line).join("\n")
    }

    /// The selector pill's tooltip: the set's short credit and licence.
    fn tooltip(self) -> &'static str {
        texts::text(match self {
            Sound::Grand => "piano.sound.grand",
            Sound::Upright => "piano.sound.upright",
            Sound::Electric => "piano.sound.electric",
            Sound::Harpsichord => "piano.sound.harpsichord",
        })
    }
}

const SOUND_PARAM: &str = "Sound";
/// Every knob is the house large knob; its column is a little wider for "Resonance".
const KNOB: KnobSize = KnobSize::L;
const COLUMN_WIDTH: f32 = 72.0;

/// A knob of the panel: the parameter it drives, its label and how its value reads.
struct KnobSpec {
    param: &'static str,
    label: &'static str,
    format: KnobFormat,
}

const PERCENT: KnobFormat = KnobFormat::Percent {
    hundred_percent_at: 1.0,
};

const fn knob(param: &'static str, format: KnobFormat) -> KnobSpec {
    KnobSpec {
        param,
        label: param,
        format,
    }
}

/// The six knobs every sound shows. Width's 0..1.3 reads as 0..130%.
const MAIN_KNOBS: [KnobSpec; 6] = [
    knob("Tone", PERCENT),
    knob("Dynamics", PERCENT),
    knob("Resonance", PERCENT),
    knob("Mechanics", PERCENT),
    knob("Width", PERCENT),
    knob("Level", db_format(1)),
];
/// The electric piano's three effects.
const ELECTRIC_KNOBS: [KnobSpec; 3] = [
    knob("Tremolo", PERCENT),
    knob("Chorus", PERCENT),
    knob("Drive", PERCENT),
];

/// The knob format each Piano control is drawn with (all linear), for `panel_knob_formats`.
pub(crate) fn tapered_knob_format(name: &str) -> Option<KnobFormat> {
    MAIN_KNOBS
        .iter()
        .chain(&ELECTRIC_KNOBS)
        .find(|k| k.param == name)
        .map(|k| k.format)
}

/// One knob as the view shows it.
#[derive(Debug, PartialEq)]
pub(crate) struct KnobView {
    pub(crate) param: &'static str,
    pub(crate) label: &'static str,
    /// The value as the knob's readout writes it ("0.0 dB", "50%").
    pub(crate) text: String,
}

/// What the panel shows, built from the parameter values and what the plugin reported.
#[derive(Debug, PartialEq)]
pub(crate) struct PianoView {
    pub(crate) sound: Sound,
    /// The first row of knobs.
    pub(crate) knobs: Vec<KnobView>,
    /// The second row, under the first row's leftmost columns: the electric knobs, none on the
    /// Grand.
    pub(crate) second_row: Vec<KnobView>,
    /// The plugin's error when it could not load its sets: shown in place of the knobs.
    pub(crate) failure: Option<String>,
    /// The keys the instrument sounds now, for the strip to light.
    pub(crate) sounding: u128,
}

/// What a frame of the panel returns: the selector's actions and the strip key the mouse holds.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct PianoOut {
    pub(crate) actions: Vec<PianoAction>,
    pub(crate) held_key: Option<u8>,
}

/// What the selector asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PianoAction {
    SetSound(Sound),
}

pub(crate) fn piano_view(
    controls: &[effects::EffectControl],
    failure: Option<String>,
) -> PianoView {
    let sound = Sound::of_controls(controls);
    let row = |specs: &[KnobSpec]| -> Vec<KnobView> {
        specs
            .iter()
            .filter_map(|spec| {
                let control = find(controls, spec.param)?;
                Some(KnobView {
                    param: spec.param,
                    label: spec.label,
                    text: spec.format.display(control.shown_value()),
                })
            })
            .collect()
    };
    let electric: &[KnobSpec] = if sound == Sound::Electric {
        &ELECTRIC_KNOBS
    } else {
        &[]
    };
    PianoView {
        sound,
        knobs: row(&MAIN_KNOBS),
        second_row: row(electric),
        failure,
        sounding: 0,
    }
}

pub(crate) fn apply_piano_action(controls: &[effects::EffectControl], action: PianoAction) {
    let PianoAction::SetSound(sound) = action;
    if let Some(control) = find(controls, SOUND_PARAM) {
        parameters::apply_user_edit(control, sound.value());
    }
}

/// Paints `view`; returns the actions its selector asked for and the strip key held.
pub(crate) fn draw_view(
    ui: &mut egui::Ui,
    view: &PianoView,
    controls: &[effects::EffectControl],
    salt: usize,
) -> PianoOut {
    let mut actions = Vec::new();
    ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);
    // The widest knob row: the credits mark and the key strip end where it does.
    let columns = view.knobs.len().max(view.second_row.len()) as f32;
    let row_width = columns * (COLUMN_WIDTH + PANEL_ROW_GAP) - PANEL_ROW_GAP;
    ui.horizontal(|ui| {
        let width = pill_width_for(ui, &Sound::ALL.map(Sound::label));
        for sound in Sound::ALL {
            let response = button_pill(ui, sound.label(), view.sound == sound, width)
                .on_hover_text(sound.tooltip());
            if response.clicked() && view.sound != sound {
                actions.push(PianoAction::SetSound(sound));
            }
        }
        // The credits are permanent: reading them does not remove the mark. It sits at the right
        // end of the widest knob row (the row's own width, so the measured size stays one).
        let gap = ui.spacing().item_spacing.x;
        let mark = super::widgets::callout_size(ui, CalloutKind::Info).x;
        ui.add_space((row_width - ui.min_rect().width() - gap - mark).max(0.0));
        callout(
            ui,
            (salt, "credits"),
            CalloutKind::Info,
            &Sound::all_credits(),
        );
    });
    selector_rule(ui, row_width);
    if let Some(failure) = &view.failure {
        ui.label(failure);
    } else {
        let mut row_height = 0.0;
        for row in [&view.knobs, &view.second_row] {
            if !row.is_empty() {
                row_height = draw_knob_row(ui, row, controls, salt);
            }
        }
        // The second row's space stays reserved without it: the strip sits at one place.
        if view.second_row.is_empty() {
            ui.add_space(row_height + PANEL_ROW_GAP);
        }
    }
    ui.add_space(PANEL_ROW_GAP);
    // The engine sounds every key of every Sound (the nearest root, re-pitched): none is greyed.
    let held_key = playable_strip(
        ui,
        egui::Id::new((salt, "keys")),
        row_width,
        u128::MAX,
        view.sounding,
        &|_| None,
    );
    PianoOut { actions, held_key }
}

/// One row of knobs, every column `COLUMN_WIDTH` wide so a second row's knobs sit under the
/// first row's; returns the row's height.
fn draw_knob_row(
    ui: &mut egui::Ui,
    knobs: &[KnobView],
    controls: &[effects::EffectControl],
    salt: usize,
) -> f32 {
    let factor = COLUMN_WIDTH / KNOB.px();
    let row = ui.horizontal(|ui| {
        for shown in knobs {
            // A knob only exists in the view when its control does.
            let Some(spec) = MAIN_KNOBS
                .iter()
                .chain(&ELECTRIC_KNOBS)
                .find(|s| s.param == shown.param)
            else {
                continue;
            };
            let Some(control) = find(controls, shown.param) else {
                continue;
            };
            labeled_knob_control_sized(
                ui,
                shown.label,
                (salt, shown.param),
                control,
                KNOB,
                spec.format,
                factor,
            );
        }
    });
    row.response.rect.height()
}

/// Draws the panel for `handle` and applies the selector's actions; the strip key the mouse
/// holds. The window is `measure_panel_size`, the same for all four sounds.
pub(crate) fn draw_panel(
    ui: &mut egui::Ui,
    handle: &Arc<InstrumentHandle>,
    track: &crate::audio::TrackHandle,
) -> Option<u8> {
    let failure = plugin_log::last_error_of(&handle.display_name);
    let mut view = piano_view(&handle.controls, failure);
    view.sounding = track.instrument_readouts().held_keys();
    let salt = Arc::as_ptr(handle) as usize;
    let out = draw_view(ui, &view, &handle.controls, salt);
    for action in out.actions {
        apply_piano_action(&handle.controls, action);
    }
    out.held_key
}

/// The controls the panel is measured on: the plugin's own names, ranges and defaults.
fn probe_controls(sound: Sound) -> Vec<effects::EffectControl> {
    let mut specs: Vec<(&str, f32, f32, f32)> = [
        ("Tone", 0.0, 1.0, 0.5),
        ("Dynamics", 0.0, 1.0, 0.5),
        ("Resonance", 0.0, 1.0, 0.5),
        ("Mechanics", 0.0, 1.0, 0.3),
        ("Width", 0.0, 1.3, 1.0),
        ("Level", -24.0, 6.0, 0.0),
        (SOUND_PARAM, 0.0, 3.0, sound.value()),
    ]
    .to_vec();
    specs.extend([
        ("Tremolo", 0.0, 1.0, 0.0),
        ("Chorus", 0.0, 1.0, 0.0),
        ("Drive", 0.0, 1.0, 0.0),
    ]);
    probe_controls_from(specs)
}

/// The panel's size with both knob rows, laid out once per display scale on probe controls,
/// plus the safety margin (`StyleGuideAndTips.md` section 5). One window size serves all four sounds.
pub(crate) fn measure_panel_size() -> egui::Vec2 {
    static MEASURED: PerScale<egui::Vec2> = PerScale::new();
    MEASURED.measure(|ui| {
        let handle = probe_instrument_handle(
            crate::BUNDLED_PIANO_ID,
            "Slim Piano",
            probe_controls(Sound::Electric),
        );
        let view = piano_view(&handle.controls, None);
        ui.scope(|ui| draw_view(ui, &view, &handle.controls, 0))
            .response
            .rect
            .size()
    })
}

#[cfg(test)]
mod tests;
