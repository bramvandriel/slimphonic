//! Slim Stereo Imager's editor panel: two panes in a row, Basic (Width and Pan as large knobs,
//! the Swap L/R and polarity pills, a reserved strip for the correlation bar) and Advanced (a
//! reserved square for the vectorscope beside three rows of medium knobs and the Solo pills).
//! Neither pane has a switch: every control is always live. Like the Chorus's it reads and
//! writes the slot's controls through the shared knob and pill calls, looks them up by name and
//! shares one pane height, found by drawing against `probe_controls` so a measurement never
//! writes a real control. The readouts (`readouts.rs`) draw into the places `draw_panes` returns.

use std::sync::Arc;

use eframe::egui;

use crate::effects::find_control as find;
use crate::lock::LockIgnorePoison;

use super::panel_probe::{invisible_probe, probe_controls_from, PerScale, PROBE_SALT};
use super::widgets::{
    control_pills, db_format, indexed_pills, knob_column, knob_control_ui, l_knob_column_width,
    pan_knob_control_ui, panel_scroll_area, pill_width_tight, text_width, titled_pane, toggle_pill,
    KnobFormat, KnobSize, PillSpec, PANEL_ROW_GAP, PERCENT_FORMAT, PILL_SPACING,
};
use crate::effects;

mod readouts;
use readouts::{advance_readouts, draw_readouts, Readouts};

/// The correlation bar's strip under the Basic pane's pills.
pub(crate) const CORRELATION_STRIP_HEIGHT: f32 = 14.0;
/// Space between the vectorscope's square and the knobs beside it.
const SCOPE_GAP: f32 = 10.0;
/// Room a knob column keeps beyond its widest label.
const COLUMN_PADDING: f32 = 8.0;

const SOLO_LABELS: [&str; 5] = ["Off", "Mid", "Side", "Left", "Right"];
const SOLO_HELP: &str = "Listen: hear one part of the signal alone.";
/// The Basic pane's pills: parameter (also the label) and hover.
const BASIC_PILLS: [(&str, &str); 3] = [
    ("Swap L/R", "Exchanges the left and right channels."),
    ("\u{d8} L", "Inverts the polarity of the left channel."),
    ("\u{d8} R", "Inverts the polarity of the right channel."),
];

/// A knob: the parameter (its label too), how it reads and its hover. A pan or an angle draws
/// its arc from the middle.
type KnobSpec = (&'static str, KnobFormat, &'static str);

const PAN_FORMAT: KnobFormat = KnobFormat::Pan {
    centre: 0.0,
    half_range: 100.0,
};
const DB: KnobFormat = db_format(1);

const BASIC_KNOBS: [KnobSpec; 2] = [
    (
        "Width",
        PERCENT_FORMAT,
        "0 % is mono, 100 % unchanged, 200 % doubles the side signal.",
    ),
    (
        "Balance pan",
        PAN_FORMAT,
        "Moves the whole image; at full pan a centred sound is up to 6 dB louder on one side.",
    ),
];

const ADVANCED_ROWS: [&[KnobSpec]; 3] = [
    &[
        ("Mid gain", DB, "Level of what both channels share, the centre."),
        (
            "Side gain",
            DB,
            "Level of what differs between the channels; multiplies with Width.",
        ),
        ("Output", DB, "Level after every stage."),
    ],
    &[
        ("Pan L", PAN_FORMAT, "Where the left input channel sits."),
        ("Pan R", PAN_FORMAT, "Where the right input channel sits."),
        (
            "Time",
            PERCENT_FORMAT,
            "Delays the far side as a head would (up to 0.66 ms). Most audible on headphones; costs mono compatibility.",
        ),
        (
            "Shadow",
            PERCENT_FORMAT,
            "Lets the far side hear the sound, duller, as a head would. Safe in mono.",
        ),
    ],
    &[
        ("Low width", PERCENT_FORMAT, "Width of the low band."),
        ("Mid width", PERCENT_FORMAT, "Width of the mid band."),
        ("High width", PERCENT_FORMAT, "Width of the high band."),
        (
            "Low split",
            KnobFormat::Frequency,
            "Where the low band ends and the mid band starts. Using the bands turns the phase around the two split frequencies.",
        ),
        (
            "High split",
            KnobFormat::Frequency,
            "Where the mid band ends and the high band starts.",
        ),
        (
            "Stereoize",
            PERCENT_FORMAT,
            "Makes a mono sound stereo; the mono sum is unchanged.",
        ),
    ],
];

/// The Position row (Pan L, Pan R, Time, Shadow): the mono line sits under it.
const POSITION_ROW: usize = 1;
const MONO_HELP: &str = "How much quieter the worst frequency gets when this mix is played in mono, because of Time and Shadow. Time 0 is always safe.";

/// "Mono: safe", or the worst dip Time and Shadow cause in a mono sum and where it falls;
/// `value` reads a knob by name in its own units (percent).
fn mono_line(value: impl Fn(&str) -> f32) -> String {
    let pan = value("Position pan") / 100.0;
    let at = |name| stereo::moved_position(pan, value(name) / 100.0);
    let dip = stereo::head::mono_dip(
        at("Pan L"),
        at("Pan R"),
        value("Shadow") / 100.0,
        value("Time") / 100.0,
    );
    match dip {
        None => "Mono: safe".to_owned(),
        Some((db, hz)) if hz >= 1000.0 => format!("Mono: {db:.0} dB at {:.1} kHz", hz / 1000.0),
        Some((db, hz)) => format!("Mono: {db:.0} dB at {hz:.0} Hz"),
    }
}

/// Where the readouts' places are.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Panes {
    pub(crate) basic: egui::Rect,
    pub(crate) advanced: egui::Rect,
    /// The vectorscope's square.
    pub(crate) scope: egui::Rect,
    /// The rows of knobs and the Solo pills right of the square.
    pub(crate) controls: egui::Rect,
    /// The correlation bar's strip, as wide as the Basic pane's content.
    pub(crate) correlation: egui::Rect,
}

pub(crate) fn draw_panel(
    ui: &mut egui::Ui,
    slot: &Arc<effects::EffectSlot>,
    sample_rate: u32,
) -> egui::Vec2 {
    let salt = Arc::as_ptr(slot) as usize;
    draw_panel_contents(
        ui,
        &slot.controls,
        salt,
        sample_rate,
        slot.spectrum_tap.as_ref(),
    )
    .0
}

/// Split out so `measure_panel_size` can lay it out against `probe_controls`; the readouts
/// draw only when the slot has a `tap` (the measuring passes have none).
fn draw_panel_contents(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    sample_rate: u32,
    tap: Option<&Arc<effects::SpectrumTap>>,
) -> (egui::Vec2, Panes) {
    ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);
    // One invisible pass finds the scope's side (the controls' height, which only the pane's own
    // spacing knows) and the shared pane height.
    let probe = draw_panes(
        &mut invisible_probe(ui, "stereo_imager_probe"),
        &probe_controls(),
        salt.wrapping_add(PROBE_SALT),
        0.0,
        0.0,
        None,
    );
    let side = probe.controls.height();
    let height = probe.basic.height().max(probe.advanced.height());
    let shared = tap.map(|tap| advance_readouts(ui, salt, tap, sample_rate));
    let drawn = panel_scroll_area().show(ui, |ui| {
        ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);
        let readouts = shared.as_ref().map(|shared| shared.lock_ignore_poison());
        draw_panes(ui, c, salt, side, height, readouts.as_deref())
    });
    (drawn.content_size, drawn.inner)
}

/// Both panes in one row at `min_height`, the vectorscope's square `scope_side` wide.
fn draw_panes(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    scope_side: f32,
    min_height: f32,
    readouts: Option<&Readouts>,
) -> Panes {
    ui.horizontal(|ui| {
        let (basic, correlation) = draw_basic_pane(ui, c, salt, min_height);
        let (advanced, (scope, controls)) = draw_advanced_pane(ui, c, salt, scope_side, min_height);
        let panes = Panes {
            basic,
            advanced,
            scope,
            controls,
            correlation,
        };
        if let Some(readouts) = readouts {
            draw_readouts(ui, &panes, readouts, salt);
        }
        panes
    })
    .inner
}

/// One medium or large knob under its label, `width` wide.
fn draw_knob(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    &(param, format, help): &KnobSpec,
    (size, width): (KnobSize, f32),
) {
    let Some(ctrl) = find(c, param) else {
        return;
    };
    let id = egui::Id::new((salt, param));
    let response = knob_column(ui, param, width, |ui| {
        if matches!(
            format,
            KnobFormat::Pan { .. }
                | KnobFormat::Raw {
                    suffix: "\u{b0}",
                    ..
                }
        ) {
            pan_knob_control_ui(ui, id, ctrl, size, format)
        } else {
            knob_control_ui(ui, id, ctrl, size, format)
        }
    });
    response.on_hover_text(help);
}

/// `knobs` in a row `row_width` wide, each in an equal column.
fn draw_knob_row(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    knobs: &[KnobSpec],
    (size, row_width): (KnobSize, f32),
) {
    let column = row_width / knobs.len() as f32;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        for spec in knobs {
            draw_knob(ui, c, salt, spec, (size, column));
        }
    });
}

/// The Basic pane: Width and Pan, the three pills, the correlation strip. Returns the pane and
/// the strip.
fn draw_basic_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    min_height: f32,
) -> (egui::Rect, egui::Rect) {
    titled_pane(ui, "Basic", min_height, None, |ui| {
        let labels = BASIC_PILLS.map(|(param, _)| param);
        let columns = (2.0 * l_knob_column_width() + ui.spacing().item_spacing.x)
            .max(3.0 * pill_width_tight(ui, &labels) + 2.0 * PILL_SPACING);
        draw_knob_row(ui, c, salt, &BASIC_KNOBS, (KnobSize::L, columns));
        let pill = (columns - 2.0 * PILL_SPACING) / 3.0;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = PILL_SPACING;
            for (param, help) in BASIC_PILLS {
                if let Some(ctrl) = find(c, param) {
                    toggle_pill(ui, ctrl, param, pill).on_hover_text(help);
                }
            }
        });
        let strip = egui::vec2(columns, CORRELATION_STRIP_HEIGHT);
        ui.allocate_exact_size(strip, egui::Sense::hover()).0
    })
}

/// The three rows of medium knobs and the Solo pills under them: what sits right of the scope.
/// A row's columns share the widest label's width, so all rows span the same width.
fn draw_controls(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) -> egui::Rect {
    let widest = ADVANCED_ROWS
        .iter()
        .flat_map(|row| row.iter())
        .map(|(param, ..)| text_width(ui, param, egui::TextStyle::Body))
        .fold(0.0, f32::max);
    let columns = ADVANCED_ROWS.iter().map(|row| row.len()).max().unwrap_or(0) as f32;
    let width = columns * (widest.ceil() + COLUMN_PADDING);
    ui.vertical(|ui| {
        for (i, row) in ADVANCED_ROWS.iter().enumerate() {
            draw_knob_row(ui, c, salt, row, (KnobSize::M, width));
            if i == POSITION_ROW {
                ui.label(mono_line(|name| {
                    find(c, name).map_or(0.0, |k| k.value.get())
                }))
                .on_hover_text(MONO_HELP);
            }
        }
        if let Some(solo) = find(c, "Listen") {
            let pill = (width - 4.0 * PILL_SPACING) / 5.0;
            let specs: Vec<PillSpec> = indexed_pills(&SOLO_LABELS)
                .into_iter()
                .map(|spec| spec.with_hover(SOLO_HELP))
                .collect();
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = PILL_SPACING;
                control_pills(ui, solo, &specs, pill);
            });
        }
    })
    .response
    .rect
}

/// The Advanced pane: the vectorscope's square, then the controls. Returns the pane, the
/// square and the controls.
fn draw_advanced_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    scope_side: f32,
    min_height: f32,
) -> (egui::Rect, (egui::Rect, egui::Rect)) {
    titled_pane(ui, "Advanced", min_height, None, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = SCOPE_GAP;
            let (scope, _) =
                ui.allocate_exact_size(egui::Vec2::splat(scope_side), egui::Sense::hover());
            ui.painter().rect_filled(
                scope,
                super::widgets::PILL_ROUNDING,
                ui.visuals().extreme_bg_color,
            );
            let controls = draw_controls(ui, c, salt);
            (scope, controls)
        })
        .inner
    })
}

/// One control per parameter of the plugin, in its order, with its range and default: the fixture
/// for `measure_panel_size` and the tests (`the_probe_matches_the_bundled_plugin` checks it).
fn probe_controls() -> Vec<effects::EffectControl> {
    probe_controls_from([
        ("Mode", 0.0, 2.0, 0.0),
        ("Width", 0.0, 200.0, 100.0),
        ("Balance pan", -100.0, 100.0, 0.0),
        ("Mid gain", -24.0, 12.0, 0.0),
        ("Side gain", -24.0, 12.0, 0.0),
        ("Stereoize", 0.0, 100.0, 0.0),
        ("Low width", 0.0, 200.0, 100.0),
        ("Mid width", 0.0, 200.0, 100.0),
        ("High width", 0.0, 200.0, 100.0),
        ("Low split", 40.0, 800.0, 120.0),
        ("High split", 1000.0, 12000.0, 3000.0),
        ("Swap L/R", 0.0, 1.0, 0.0),
        ("Pan L", -100.0, 100.0, -100.0),
        ("Pan R", -100.0, 100.0, 100.0),
        ("\u{d8} L", 0.0, 1.0, 0.0),
        ("\u{d8} R", 0.0, 1.0, 0.0),
        ("Position pan", -100.0, 100.0, 0.0),
        ("Spread", 0.0, 90.0, 60.0),
        ("Time", 0.0, 100.0, 0.0),
        ("Shadow", 0.0, 100.0, 0.0),
        ("Output", -24.0, 12.0, 0.0),
        ("Listen", 0.0, 4.0, 0.0),
    ])
}

/// The panel's non-linear knobs by param name, for `effects_ui::panel_knob_formats`; must match
/// the knobs drawn above (`tapered_knobs_match_the_panel` checks it).
pub(crate) fn tapered_knob_format(name: &str) -> Option<KnobFormat> {
    matches!(name, "Low split" | "High split").then_some(KnobFormat::Frequency)
}

/// This panel's real content size, laid out once headlessly against `probe_controls` and cached;
/// the effect editor's size.
pub(crate) fn measure_panel_size() -> egui::Vec2 {
    static MEASURED: PerScale<egui::Vec2> = PerScale::new();
    MEASURED.measure(|ui| draw_panel_contents(ui, &probe_controls(), 1, 48_000, None).0)
}

#[cfg(test)]
mod tests;
