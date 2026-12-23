//! The Slim Wind Instruments' editor panel, the Slim Piano's shape: one row of pills per
//! instrument family (Brass, Woodwinds, Harmonica; a family without an instrument draws no row),
//! and under Brass a row "Trumpet mute" (Straight, Harmon: sounds of their own; the Trumpet pill
//! stays lit, and it or the lit mute again is the open trumpet),
//! a rule under them, the credits behind an (i) mark, a row of four knobs and the Play pill
//! (Chords | Mono | Glide, one tri-state one-line pill twice a knob's face wide) and the key strip with only
//! the instrument's keys lit. Every instrument pill has one width, measured over the names
//! planned for later, so adding an instrument changes no width. The plugin's
//! params (`plugins/slimphonic_winds/src/params.rs`'s `PARAM_SPECS`) are looked up by name; Tune
//! and Glide stay on the Generic tab. A failed set load replaces the knobs with one line.
//!
//! A read-only view in, actions out (`piano_ui.rs`' shape): `winds_view` reads the controls,
//! `draw_view` paints it and returns the pills' `WindsAction`s, `apply_winds_action` writes them.

use std::sync::Arc;

use eframe::egui;

use crate::texts;

use super::panel_probe::{probe_controls_from, probe_instrument_handle, PerScale};
use super::widgets::{
    button_pill, callout, callout_size, control_cycle_pill, db_format, fixed_cell, knob_column,
    labeled_knob_control_sized, pill_width_tight, playable_strip, selector_rule,
    text_width_in_font, CalloutKind, CycleValues, KnobFormat, KnobSize, PANEL_ROW_GAP, PILL_HEIGHT,
};
use crate::effects::{self, find_control as find};
use crate::{parameters, plugin_log, InstrumentHandle};

const INSTRUMENT_PARAM: &str = "Instrument";
const PLAY_PARAM: &str = "Play";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Family {
    Brass,
    /// The trumpet's mutes: sounds of their own, under the Trumpet pill.
    TrumpetMute,
    Woodwinds,
    Harmonica,
}

impl Family {
    const ALL: [Family; 4] = [
        Family::Brass,
        Family::TrumpetMute,
        Family::Woodwinds,
        Family::Harmonica,
    ];

    fn label(self) -> &'static str {
        match self {
            Family::Brass => "Brass",
            Family::TrumpetMute => "Trumpet mute",
            Family::Woodwinds => "Woodwinds",
            Family::Harmonica => "Harmonica",
        }
    }
}

/// One instrument of the plugin: its family, its pill, the Instrument value it sets (its index
/// in the plugin's list) and its credit (too long for the texts file's one-short-line rule, and
/// a credit, not a hover).
struct Instrument {
    family: Family,
    name: &'static str,
    credit: &'static str,
}

/// The instruments, in the plugin's order: a new one is one line here.
const INSTRUMENTS: [Instrument; 11] = [
    Instrument {
        family: Family::Brass,
        name: "Trumpet",
        credit: "Trumpet, open and with straight and Harmon mutes. With thanks to \
                 Versilian Studios (Sam Gossner, Simon Dalzell) and \
                 everyone behind VSCO 2 Community Edition. Sustained notes selected, held at \
                 their exact pitch, steadied, looped, re-encoded. Licence: CC0 1.0, \
                 https://creativecommons.org/publicdomain/zero/1.0/",
    },
    Instrument {
        family: Family::Woodwinds,
        name: "Sax",
        credit: "Tenor saxophone. With thanks to Versilian Studios and everyone behind the \
                 Versilian Community Sample Library (VCSL). Notes selected, held at their exact \
                 pitch, steadied, looped, re-encoded. Licence: CC0 1.0, \
                 https://creativecommons.org/publicdomain/zero/1.0/",
    },
    Instrument {
        family: Family::Woodwinds,
        name: "Clarinet",
        credit: "Clarinet. With thanks to Versilian Studios (Sam Gossner, Simon Dalzell) and \
                 everyone behind VSCO 2 Community Edition. Sustained notes selected, held at \
                 their exact pitch, steadied, looped, re-encoded. Licence: CC0 1.0, \
                 https://creativecommons.org/publicdomain/zero/1.0/",
    },
    Instrument {
        family: Family::Woodwinds,
        name: "Flute",
        credit: "Flute. With thanks to Versilian Studios (Sam Gossner, Simon Dalzell) and \
                 everyone behind VSCO 2 Community Edition. Sustained notes selected, held at \
                 their exact pitch, steadied, looped, re-encoded; C6's and E6's loudest takes are a mezzo. \
                 Licence: CC0 1.0, https://creativecommons.org/publicdomain/zero/1.0/",
    },
    Instrument {
        family: Family::Woodwinds,
        name: "Bassoon",
        credit: "Bassoon. With thanks to Versilian Studios (Sam Gossner, Simon Dalzell) and \
                 everyone behind VSCO 2 Community Edition. Sustained notes selected, held at \
                 their exact pitch, steadied, looped, re-encoded. Licence: CC0 1.0, \
                 https://creativecommons.org/publicdomain/zero/1.0/",
    },
    Instrument {
        family: Family::Woodwinds,
        name: "Oboe",
        credit: "Oboe. With thanks to Versilian Studios (Sam Gossner, Simon Dalzell) and \
                 everyone behind VSCO 2 Community Edition. Sustained notes selected, held at \
                 their exact pitch, steadied, looped, re-encoded. Licence: CC0 1.0, \
                 https://creativecommons.org/publicdomain/zero/1.0/",
    },
    Instrument {
        family: Family::Brass,
        name: "Horn",
        credit: "French horn. With thanks to Versilian Studios (Sam Gossner, Simon Dalzell) and \
                 everyone behind VSCO 2 Community Edition. Sustained notes selected, held at \
                 their exact pitch, steadied, looped, re-encoded. Licence: CC0 1.0, \
                 https://creativecommons.org/publicdomain/zero/1.0/",
    },
    Instrument {
        family: Family::Brass,
        name: "Tuba",
        credit: "Tuba. With thanks to Versilian Studios (Sam Gossner, Simon Dalzell) and \
                 everyone behind VSCO 2 Community Edition. Sustained notes selected, held at \
                 their exact pitch, steadied, looped, re-encoded. Licence: CC0 1.0, \
                 https://creativecommons.org/publicdomain/zero/1.0/",
    },
    Instrument {
        family: Family::Brass,
        name: "Trombone",
        credit: "Trombone. With thanks to Versilian Studios (Sam Gossner, Simon Dalzell) and \
                 everyone behind VSCO 2 Community Edition. Sustained notes selected, held at \
                 their exact pitch, steadied, looped, re-encoded. Licence: CC0 1.0, \
                 https://creativecommons.org/publicdomain/zero/1.0/",
    },
    // The trumpet's credit stands for its mutes.
    Instrument {
        family: Family::TrumpetMute,
        name: "Straight",
        credit: "",
    },
    Instrument {
        family: Family::TrumpetMute,
        name: "Harmon",
        credit: "",
    },
];

/// The Trumpet's Instrument value.
const TRUMPET: usize = 0;

/// Every instrument pill's name, planned ones too: the pills share the widest, so the rows
/// line up as columns and stay as they are when an instrument arrives.
const PILL_NAMES: [&str; 12] = [
    "Straight",
    "Harmon",
    "Trumpet",
    "Horn",
    "Trombone",
    "Tuba",
    "Flute",
    "Clarinet",
    "Oboe",
    "Bassoon",
    "Sax",
    "Harmonica",
];

/// What the Play pill reads in each of the parameter's steps (Chords, Mono, Mono glide); one line each.
const PLAY_LABELS: [&str; 3] = ["Mono", "Mono", "Glide"];

/// The Play pill: twice a knob's face, so its word always fits on one line.
fn play_pill_width() -> f32 {
    2.0 * KNOB.px()
}
const PLAY_STEPS: CycleValues = CycleValues {
    off: 0,
    once: 1,
    twice: 2,
};

const KNOB: KnobSize = KnobSize::L;
const COLUMN_WIDTH: f32 = 72.0;

/// A knob of the panel: the parameter it drives, how its value reads and its hover text key.
struct KnobSpec {
    param: &'static str,
    format: KnobFormat,
    hover: Option<&'static str>,
}

const KNOBS: [KnobSpec; 4] = [
    KnobSpec {
        param: "Breath",
        format: KnobFormat::Percent {
            hundred_percent_at: 1.0,
        },
        hover: Some("winds.breath"),
    },
    KnobSpec {
        param: "Vibrato",
        format: KnobFormat::Percent {
            hundred_percent_at: 1.0,
        },
        hover: Some("winds.vibrato"),
    },
    KnobSpec {
        param: "Vibrato rate",
        format: KnobFormat::Raw {
            decimals: 1,
            suffix: " Hz",
        },
        hover: Some("winds.vibrato_rate"),
    },
    KnobSpec {
        param: "Level",
        format: db_format(1),
        hover: None,
    },
];

/// The knob format each control is drawn with (all linear), for `panel_knob_formats`.
pub(crate) fn tapered_knob_format(name: &str) -> Option<KnobFormat> {
    KNOBS.iter().find(|k| k.param == name).map(|k| k.format)
}

/// One family's row as the view shows it.
#[derive(Debug, PartialEq)]
pub(crate) struct FamilyRow {
    pub(crate) label: &'static str,
    /// The pills: (the Instrument value it sets, its name).
    pub(crate) pills: Vec<(usize, &'static str)>,
}

/// What the panel shows, built from the parameter values and what the plugin reported.
#[derive(Debug, PartialEq)]
pub(crate) struct WindsView {
    /// The chosen instrument's Instrument value.
    pub(crate) instrument: usize,
    pub(crate) rows: Vec<FamilyRow>,
    /// The knobs whose controls exist.
    pub(crate) knobs: Vec<&'static str>,
    /// The plugin's error when it could not load its sets: shown in place of the knobs.
    pub(crate) failure: Option<String>,
    /// The keys the instrument plays (`com.slimphonic.key-range`), for the strip's greying.
    pub(crate) playable: u128,
    /// The keys the instrument sounds now, for the strip to light.
    pub(crate) sounding: u128,
}

fn is_mute(value: usize) -> bool {
    INSTRUMENTS
        .get(value)
        .is_some_and(|i| i.family == Family::TrumpetMute)
}

impl WindsView {
    /// Whether the pill of `value` is lit: the chosen one, and the Trumpet under its mutes.
    fn lit(&self, value: usize) -> bool {
        value == self.instrument || (value == TRUMPET && is_mute(self.instrument))
    }

    /// What a click on the pill of `value` chooses: the lit mute goes back to the open trumpet.
    fn choice(&self, value: usize) -> usize {
        if value == self.instrument && is_mute(value) {
            TRUMPET
        } else {
            value
        }
    }
}

/// What the pills ask for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WindsAction {
    SetInstrument(usize),
}

/// What a frame of the panel returns: the pills' actions and the strip key the mouse holds.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct WindsOut {
    pub(crate) actions: Vec<WindsAction>,
    pub(crate) held_key: Option<u8>,
}

pub(crate) fn winds_view(
    controls: &[effects::EffectControl],
    failure: Option<String>,
    playable: u128,
) -> WindsView {
    let step = |name: &str, last: usize| {
        find(controls, name).map_or(0, |c| (c.value.get().round().max(0.0) as usize).min(last))
    };
    let rows = Family::ALL
        .into_iter()
        .map(|family| FamilyRow {
            label: family.label(),
            pills: INSTRUMENTS
                .iter()
                .enumerate()
                .filter(|(_, i)| i.family == family)
                .map(|(value, i)| (value, i.name))
                .collect(),
        })
        .filter(|row| !row.pills.is_empty())
        .collect();
    WindsView {
        instrument: step(INSTRUMENT_PARAM, INSTRUMENTS.len() - 1),
        rows,
        knobs: KNOBS
            .iter()
            .filter(|k| find(controls, k.param).is_some())
            .map(|k| k.param)
            .collect(),
        failure,
        playable,
        sounding: 0,
    }
}

pub(crate) fn apply_winds_action(controls: &[effects::EffectControl], action: WindsAction) {
    let WindsAction::SetInstrument(step) = action;
    if let Some(control) = find(controls, INSTRUMENT_PARAM) {
        parameters::apply_user_edit(control, step as f32);
    }
}

/// The panel's width: the widest of the knob row (the knobs and the Play pill) and the family
/// rows.
fn panel_width(ui: &egui::Ui, view: &WindsView, label_w: f32, pill_w: f32) -> f32 {
    let gap = PANEL_ROW_GAP;
    let pills = |count: usize, width: f32| label_w + gap + count as f32 * (width + gap) - gap;
    let knobs = (view.knobs.len() + 1) as f32 * (COLUMN_WIDTH + gap) - gap;
    let widest_row = view.rows.iter().map(|r| r.pills.len()).max().unwrap_or(0);
    // The credits mark ends the first row.
    let mark = callout_size(ui, CalloutKind::Info).x;
    let first = view.rows.first().map_or(0, |r| r.pills.len());
    knobs
        .max(pills(widest_row, pill_w))
        .max(pills(first, pill_w) + gap + mark)
}

/// Paints `view`; returns the actions its pills asked for and the strip key held.
pub(crate) fn draw_view(
    ui: &mut egui::Ui,
    view: &WindsView,
    controls: &[effects::EffectControl],
    salt: usize,
) -> WindsOut {
    let mut actions = Vec::new();
    ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);
    let font = egui::FontId::proportional(crate::UI_FONT_SIZE);
    let label_w = Family::ALL
        .map(Family::label)
        .into_iter()
        .map(|t| text_width_in_font(ui, t, &font))
        .fold(0.0, f32::max)
        + PANEL_ROW_GAP;
    let pill_w = pill_width_tight(ui, &PILL_NAMES);
    let width = panel_width(ui, view, label_w, pill_w);
    let label_cell = |ui: &mut egui::Ui, text: &str| {
        fixed_cell(
            ui,
            egui::vec2(label_w, PILL_HEIGHT),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| ui.label(text),
        );
    };
    for (n, row) in view.rows.iter().enumerate() {
        ui.horizontal(|ui| {
            label_cell(ui, row.label);
            for &(value, name) in &row.pills {
                if button_pill(ui, name, view.lit(value), pill_w).clicked()
                    && view.choice(value) != view.instrument
                {
                    actions.push(WindsAction::SetInstrument(view.choice(value)));
                }
            }
            if n == 0 {
                // The credits are permanent: reading them does not remove the mark.
                let mark = callout_size(ui, CalloutKind::Info).x;
                ui.add_space((width - ui.min_rect().width() - PANEL_ROW_GAP - mark).max(0.0));
                let credits: Vec<&str> = INSTRUMENTS
                    .iter()
                    .map(|i| i.credit)
                    .filter(|c| !c.is_empty())
                    .collect();
                callout(
                    ui,
                    (salt, "credits"),
                    CalloutKind::Info,
                    &credits.join("\n"),
                );
            }
        });
    }
    selector_rule(ui, width);
    if let Some(failure) = &view.failure {
        ui.label(failure);
    } else {
        draw_knob_row(ui, view, controls, salt);
    }
    let held_key = playable_strip(
        ui,
        egui::Id::new((salt, "keys")),
        width,
        view.playable,
        view.sounding,
    );
    WindsOut { actions, held_key }
}

fn draw_knob_row(
    ui: &mut egui::Ui,
    view: &WindsView,
    controls: &[effects::EffectControl],
    salt: usize,
) {
    let factor = COLUMN_WIDTH / KNOB.px();
    ui.horizontal(|ui| {
        for spec in KNOBS.iter().filter(|k| view.knobs.contains(&k.param)) {
            let Some(control) = find(controls, spec.param) else {
                continue;
            };
            let response = labeled_knob_control_sized(
                ui,
                spec.param,
                (salt, spec.param),
                control,
                KNOB,
                spec.format,
                factor,
            );
            if let Some(key) = spec.hover {
                response.on_hover_text(texts::text(key));
            }
        }
        // Play is one more column: the caption over a one-line pill twice a knob's face wide,
        // centred on the knob faces' middle.
        if let Some(play) = find(controls, PLAY_PARAM) {
            knob_column(ui, PLAY_PARAM, COLUMN_WIDTH, |ui| {
                let cell = egui::vec2(play_pill_width(), KNOB.px());
                fixed_cell(
                    ui,
                    cell,
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        let size = egui::vec2(cell.x, PILL_HEIGHT);
                        control_cycle_pill(ui, play, PLAY_LABELS, PLAY_STEPS, size)
                            .on_hover_text(texts::text("winds.play"))
                    },
                );
            });
        }
    });
}

/// Draws the panel for `handle` and applies the pills' actions; the strip key the mouse holds.
pub(crate) fn draw_panel(
    ui: &mut egui::Ui,
    handle: &Arc<InstrumentHandle>,
    track: &crate::audio::TrackHandle,
) -> Option<u8> {
    let failure = plugin_log::last_error_of(&handle.display_name);
    let playable = track
        .with_native_gui_mut(|gui| gui.playable_keys())
        .unwrap_or(u128::MAX);
    let mut view = winds_view(&handle.controls, failure, playable);
    view.sounding = track.instrument_readouts().held_keys();
    let salt = Arc::as_ptr(handle) as usize;
    let out = draw_view(ui, &view, &handle.controls, salt);
    for action in out.actions {
        apply_winds_action(&handle.controls, action);
    }
    out.held_key
}

/// The controls the panel is measured on: the plugin's own names, ranges and defaults.
fn probe_controls(instrument: usize) -> Vec<effects::EffectControl> {
    probe_controls_from([
        (
            INSTRUMENT_PARAM,
            0.0,
            (INSTRUMENTS.len() - 1) as f32,
            instrument as f32,
        ),
        ("Breath", 0.0, 1.0, 0.0),
        ("Level", -24.0, 6.0, 0.0),
        (PLAY_PARAM, 0.0, 2.0, 0.0),
        ("Vibrato", 0.0, 1.0, 0.0),
        ("Vibrato rate", 3.0, 8.0, 5.5),
    ])
}

/// The panel's size laid out once per display scale on probe controls, plus the safety margin
/// (`StyleGuideAndTips.md` section 5); it grows when an instrument adds a family row.
pub(crate) fn measure_panel_size() -> egui::Vec2 {
    static MEASURED: PerScale<egui::Vec2> = PerScale::new();
    MEASURED.measure(|ui| {
        let handle = probe_instrument_handle(
            crate::BUNDLED_WINDS_ID,
            "Slim Wind Instruments",
            probe_controls(0),
        );
        let view = winds_view(&handle.controls, None, u128::MAX);
        ui.scope(|ui| draw_view(ui, &view, &handle.controls, 0))
            .response
            .rect
            .size()
    })
}

#[cfg(test)]
mod tests;
