//! The Slim Piano's editor panel: a Grand | Electric selector left of the shared preset bar,
//! one weak credit line, six knobs and, only while the sound is Electric, three more. A failed
//! set load replaces the knobs with one line. Its params
//! (`plugins/slimphonic_piano/src/params.rs`'s `PARAM_SPECS`) are looked up by name.
//!
//! A read-only view in, actions out (`ui/links_ui.rs`' shape): `piano_view` reads the controls,
//! `draw_view` paints it and returns the selector's `PianoAction`s, `apply_piano_action` writes
//! them. The knobs are the shared knob widget and write their own controls, so an action
//! exists only for the selector.

use std::sync::Arc;

use eframe::egui;

use super::panel_probe::{probe_controls_from, probe_instrument_handle, PerScale};
use super::preset_ui::{preset_bar, PresetHost, PresetTarget};
use super::widgets::{
    button_pill, db_format, labeled_knob_control_sized, pill_width_for, KnobFormat, KnobSize,
    PANEL_ROW_GAP,
};
use crate::effects::{self, find_control as find};
use crate::{parameters, plugin_log, InstrumentHandle};

/// Which set new notes play: the Sound parameter, 0 or 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Sound {
    Grand,
    Electric,
}

impl Sound {
    const ALL: [Sound; 2] = [Sound::Grand, Sound::Electric];

    fn of_value(value: f32) -> Self {
        if value >= 0.5 {
            Sound::Electric
        } else {
            Sound::Grand
        }
    }

    /// The sound `controls` select (Grand when there is no Sound parameter).
    pub(crate) fn of_controls(controls: &[effects::EffectControl]) -> Self {
        find(controls, SOUND_PARAM).map_or(Sound::Grand, |c| Self::of_value(c.value.get()))
    }

    fn value(self) -> f32 {
        match self {
            Sound::Grand => 0.0,
            Sound::Electric => 1.0,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Sound::Grand => "Grand",
            Sound::Electric => "Electric",
        }
    }

    /// The weak line under the selector: what the samples are and their licence.
    fn credit_line(self) -> &'static str {
        match self {
            Sound::Grand => "Samples: Salamander Grand (A. Holm, C. Yamauchi), CC-BY 3.0",
            Sound::Electric => "Samples: mda ePiano (P. Kellett), MIT",
        }
    }

    /// The selector pill's tooltip: the set's credit, what was done to it and its licence.
    fn tooltip(self) -> &'static str {
        match self {
            Sound::Grand => {
                "Grand piano. Samples: Salamander Grand Piano by Alexander Holm, remastered as \
                 Accurate-Salamander 6.2e by Chisato Yamauchi; layers selected, trimmed, \
                 re-encoded, levels voiced. Licence: CC BY 3.0, \
                 https://creativecommons.org/licenses/by/3.0/"
            }
            Sound::Electric => {
                "Electric piano. Samples: mda ePiano by Paul Kellett (2008), with the JUCE \
                 version by M.I. Hollemans. Licence: MIT."
            }
        }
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

/// The six knobs both sounds show. Width's 0..1.3 reads as 0..130%.
const MAIN_KNOBS: [KnobSpec; 6] = [
    knob("Tone", PERCENT),
    knob("Touch", PERCENT),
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
    /// The knobs to draw, in order; the electric ones only while the sound is Electric.
    pub(crate) knobs: Vec<KnobView>,
    /// The plugin's error when it could not load its sets: shown in place of the knobs.
    pub(crate) failure: Option<String>,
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
    let electric: &[KnobSpec] = if sound == Sound::Electric {
        &ELECTRIC_KNOBS
    } else {
        &[]
    };
    let knobs = MAIN_KNOBS
        .iter()
        .chain(electric)
        .filter_map(|spec| {
            let control = find(controls, spec.param)?;
            Some(KnobView {
                param: spec.param,
                label: spec.label,
                text: spec.format.display(control.shown_value()),
            })
        })
        .collect();
    PianoView {
        sound,
        knobs,
        failure,
    }
}

pub(crate) fn apply_piano_action(controls: &[effects::EffectControl], action: PianoAction) {
    let PianoAction::SetSound(sound) = action;
    if let Some(control) = find(controls, SOUND_PARAM) {
        parameters::apply_user_edit(control, sound.value());
    }
}

/// Paints `view`; returns the actions its selector asked for.
pub(crate) fn draw_view(
    ui: &mut egui::Ui,
    view: &PianoView,
    controls: &[effects::EffectControl],
    salt: usize,
    preset_target: &PresetTarget<'_>,
) -> Vec<PianoAction> {
    let mut actions = Vec::new();
    ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);
    ui.horizontal(|ui| {
        let width = pill_width_for(ui, &Sound::ALL.map(Sound::label));
        for sound in Sound::ALL {
            let response = button_pill(ui, sound.label(), view.sound == sound, width)
                .on_hover_text(sound.tooltip());
            if response.clicked() && view.sound != sound {
                actions.push(PianoAction::SetSound(sound));
            }
        }
        ui.add_space(ui.spacing().item_spacing.x * 3.0);
        preset_bar(ui, preset_target, salt, None);
    });
    ui.weak(view.sound.credit_line());
    ui.add_space(4.0);
    if let Some(failure) = &view.failure {
        ui.label(failure);
        return actions;
    }
    let factor = COLUMN_WIDTH / KNOB.px();
    ui.horizontal(|ui| {
        for shown in &view.knobs {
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
            if shown.param == ELECTRIC_KNOBS[0].param {
                ui.separator();
            }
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
    actions
}

/// Draws the panel for `handle`, applies the selector's actions and returns the content size
/// for the current sound, which the wrapper window follows (`fit_window_on_change`).
pub(crate) fn draw_panel(
    ui: &mut egui::Ui,
    handle: &Arc<InstrumentHandle>,
    preset_host: Option<&dyn PresetHost>,
) -> egui::Vec2 {
    let failure = plugin_log::last_error_of(&handle.display_name);
    let view = piano_view(&handle.controls, failure);
    let target = PresetTarget {
        plugin_id: crate::BUNDLED_PIANO_ID,
        controls: &handle.controls,
        host: preset_host,
    };
    let salt = Arc::as_ptr(handle) as usize;
    for action in draw_view(ui, &view, &handle.controls, salt, &target) {
        apply_piano_action(&handle.controls, action);
    }
    measure_panel_size(view.sound)
}

/// The controls the panel is measured on: the plugin's own names, ranges and defaults.
fn probe_controls(sound: Sound) -> Vec<effects::EffectControl> {
    let mut specs: Vec<(&str, f32, f32, f32)> = [
        ("Tone", 0.0, 1.0, 0.5),
        ("Touch", 0.0, 1.0, 0.5),
        ("Resonance", 0.0, 1.0, 0.5),
        ("Mechanics", 0.0, 1.0, 0.3),
        ("Width", 0.0, 1.3, 1.0),
        ("Level", -24.0, 6.0, 0.0),
        (SOUND_PARAM, 0.0, 1.0, sound.value()),
    ]
    .to_vec();
    specs.extend([
        ("Tremolo", 0.0, 1.0, 0.0),
        ("Chorus", 0.0, 1.0, 0.0),
        ("Drive", 0.0, 1.0, 0.0),
    ]);
    probe_controls_from(specs)
}

/// The panel's size for `sound`, laid out once per display scale on probe controls, plus the
/// safety margin (`StyleGuideAndTips.md` section 5).
pub(crate) fn measure_panel_size(sound: Sound) -> egui::Vec2 {
    static MEASURED: PerScale<egui::Vec2, bool> = PerScale::new();
    let electric = sound == Sound::Electric;
    MEASURED.get_or_measure(crate::fonts::probe_pixels_per_point(), electric, || {
        let handle =
            probe_instrument_handle(crate::BUNDLED_PIANO_ID, "Slim Piano", probe_controls(sound));
        let mut size = egui::Vec2::ZERO;
        let view = piano_view(&handle.controls, None);
        let target = PresetTarget {
            plugin_id: crate::BUNDLED_PIANO_ID,
            controls: &handle.controls,
            host: None,
        };
        let _ =
            crate::headless_frame::run_frame(&crate::fonts::context(), Default::default(), |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    size = ui
                        .scope(|ui| draw_view(ui, &view, &handle.controls, 0, &target))
                        .response
                        .rect
                        .size();
                });
            });
        size + egui::Vec2::splat(super::panel_probe::MEASURED_SIZE_SAFETY_MARGIN)
    })
}

#[cfg(test)]
mod tests;
