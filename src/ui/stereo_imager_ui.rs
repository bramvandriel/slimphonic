//! Slim Stereo Imager's editor panel: a row of Mode pills (Balance, Per channel, Position), then
//! three panes of one height: the chosen mode's controls only, Stereo (the vectorscope over the
//! correlation bar) and Output (the Output knob, the Listen pills). The window is one size in every
//! mode: the mode pane takes the largest of the three modes' probes. Like the Chorus's it reads and
//! writes the slot's controls through the shared knob and pill calls, looks them up by name and
//! measures against `probe_controls` so a measurement never writes a real control. The readouts
//! (`readouts.rs`) draw into the places `draw_panes` returns.

use std::sync::Arc;

use eframe::egui;

use crate::effects::find_control as find;
use crate::lock::LockIgnorePoison;
use crate::texts;

use super::effects_ui::{face_knob_column, FACE_GRAPH_MAX_SIDE};
use super::panel_probe::{invisible_probe, probe_controls_from, PerScale, PROBE_SALT};
use super::widgets::{
    control_pills, db_format, indexed_pills, knob_column, knob_control_ui, pan_knob_control_ui,
    panel_scroll_area, pill_width_tight, text_width, titled_pane, titled_pane_with, toggle_pill,
    KnobFormat, KnobSize, PaneOptions, PillSpec, BLOCK_GAP, PANEL_ROW_GAP, PERCENT_FORMAT,
    PILL_SPACING,
};
use crate::effects;

mod readouts;
use readouts::{advance_readouts, draw_readouts, Readouts};

/// The correlation bar's strip under the vectorscope.
pub(crate) const CORRELATION_STRIP_HEIGHT: f32 = 14.0;
/// Room a knob column keeps beyond its widest label.
const COLUMN_PADDING: f32 = 8.0;

const BALANCE: usize = 0;
const POSITION: usize = 2;
const MODE_TITLES: [&str; 3] = ["Balance", "Per channel", "Position"];
const MODE_HELP: [&str; 3] = [
    "stereo_imager.mode_balance",
    "stereo_imager.mode_per_channel",
    "stereo_imager.mode_position",
];
/// The parameters each mode shows, in rows: only these are heard in that mode. Mode, Output and
/// Listen are heard in every mode.
const SHOWN: [&[&[&str]]; 3] = [
    &[
        &["Balance pan", "Width", "Mid gain", "Side gain"],
        &["Low width", "Mid width", "High width", "Stereoize"],
        &["Low split", "Swap L/R", "High split"],
    ],
    &[&["Pan L", "Pan R"], &["\u{d8} L", "\u{d8} R"]],
    &[&["Position pan", "Spread", "Time", "Shadow"]],
];

const LISTEN_LABELS: [&str; 5] = ["Off", "Mid", "Side", "Left", "Right"];
/// The pills among `SHOWN`: parameter (also the label) and hover.
const PILLS: [(&str, &str); 3] = [
    ("Swap L/R", "stereo_imager.swap_lr"),
    ("\u{d8} L", "stereo_imager.invert_left"),
    ("\u{d8} R", "stereo_imager.invert_right"),
];

/// A knob: the parameter, how it reads and its hover text's key. A pan draws its arc from the middle.
type KnobSpec = (&'static str, KnobFormat, &'static str);

const PAN_FORMAT: KnobFormat = KnobFormat::Pan {
    centre: 0.0,
    half_range: 100.0,
};
const DB: KnobFormat = db_format(1);

const OUTPUT_KNOB: KnobSpec = ("Output", DB, "stereo_imager.output");
const KNOBS: [KnobSpec; 17] = [
    ("Width", PERCENT_FORMAT, "stereo_imager.width"),
    ("Balance pan", PAN_FORMAT, "stereo_imager.balance_pan"),
    ("Mid gain", DB, "stereo_imager.mid_gain"),
    ("Side gain", DB, "stereo_imager.side_gain"),
    ("Low width", PERCENT_FORMAT, "stereo_imager.low_width"),
    ("Mid width", PERCENT_FORMAT, "stereo_imager.mid_width"),
    ("High width", PERCENT_FORMAT, "stereo_imager.high_width"),
    (
        "Low split",
        KnobFormat::Frequency,
        "stereo_imager.low_split",
    ),
    (
        "High split",
        KnobFormat::Frequency,
        "stereo_imager.high_split",
    ),
    ("Stereoize", PERCENT_FORMAT, "stereo_imager.stereoize"),
    ("Pan L", PAN_FORMAT, "stereo_imager.pan_left"),
    ("Pan R", PAN_FORMAT, "stereo_imager.pan_right"),
    ("Position pan", PAN_FORMAT, "stereo_imager.position_pan"),
    (
        "Spread",
        KnobFormat::Raw {
            decimals: 0,
            suffix: "\u{b0}",
        },
        "stereo_imager.spread",
    ),
    ("Time", PERCENT_FORMAT, "stereo_imager.time"),
    ("Shadow", PERCENT_FORMAT, "stereo_imager.shadow"),
    OUTPUT_KNOB,
];

/// The face's knobs per mode: parameter and its three-letter label (the format is `KNOBS`').
const FACE_KNOBS: [&[(&str, &str)]; 3] = [
    &[
        ("Balance pan", "BAL"),
        ("Width", "WID"),
        ("Mid gain", "MID"),
        ("Side gain", "SID"),
    ],
    &[("Pan L", "L"), ("Pan R", "R")],
    &[
        ("Position pan", "POS"),
        ("Spread", "SPR"),
        ("Time", "TIM"),
        ("Shadow", "SHD"),
    ],
];

/// The slot's embedded face in the effects row: the panel's vectorscope at the left, a column
/// of the current mode's knobs at the right.
pub(crate) fn draw_face(ui: &mut egui::Ui, slot: &Arc<effects::EffectSlot>, sample_rate: u32) {
    let c = &slot.controls;
    let salt = Arc::as_ptr(slot) as usize;
    let mode = find(c, "Mode").map_or(BALANCE, |m| (m.value.get().round() as usize).min(2));
    ui.horizontal_top(|ui| {
        let side = egui::Vec2::splat(ui.available_height().min(FACE_GRAPH_MAX_SIDE));
        let (rect, _) = ui.allocate_exact_size(side, egui::Sense::hover());
        ui.painter().rect_filled(
            rect,
            super::widgets::PILL_ROUNDING,
            ui.visuals().extreme_bg_color,
        );
        if let Some(tap) = &slot.spectrum_tap {
            let shared = advance_readouts(ui, salt, tap, sample_rate);
            readouts::draw_scope(ui, rect, &shared.lock_ignore_poison());
        }
        ui.vertical(|ui| {
            let knobs = FACE_KNOBS[mode].iter().filter_map(|&(name, label)| {
                let (_, format, _) = KNOBS.iter().find(|spec| spec.0 == name)?;
                Some((label, find(c, name)?, *format))
            });
            face_knob_column(ui, salt, knobs);
        });
    });
}

/// Both pans read "Pan": the mode pane's title says which.
fn knob_label(param: &str) -> &str {
    if param.ends_with(" pan") {
        "Pan"
    } else {
        param
    }
}

/// Where the two sources stand in Position, the only mode that hears Time and Shadow;
/// `value` reads a knob by name in its own units.
fn position_sources(value: &impl Fn(&str) -> f32) -> [f32; 2] {
    stereo::pair_positions(value("Position pan") / 100.0, value("Spread"))
}

/// "Mono: safe", or the worst dip Time and Shadow cause in a mono sum and where it falls.
fn mono_line(value: impl Fn(&str) -> f32) -> String {
    let [left, right] = position_sources(&value);
    let dip = stereo::head::mono_dip(left, right, value("Shadow") / 100.0, value("Time") / 100.0);
    match dip {
        None => "Mono: safe".to_owned(),
        Some((db, hz)) if hz >= 1000.0 => format!("Mono: {db:.0} dB at {:.1} kHz", hz / 1000.0),
        Some((db, hz)) => format!("Mono: {db:.0} dB at {hz:.0} Hz"),
    }
}

/// Where the readouts' places are.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Panes {
    // The three panes' rects are read by the layout tests.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) mode: egui::Rect,
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) stereo: egui::Rect,
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) output: egui::Rect,
    /// The vectorscope's square.
    pub(crate) scope: egui::Rect,
    /// The correlation bar's strip, as wide as the square.
    pub(crate) correlation: egui::Rect,
    /// The Stereoize knob, in Balance only: the mono-input mark sits beside it.
    pub(crate) stereoize: Option<egui::Rect>,
}

/// What one probe pass finds: the mode pane's width, the shared pane height, the scope's side.
struct Layout {
    mode_width: f32,
    height: f32,
    side: f32,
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
    let layout = probe_layout(ui, salt);
    let shared = tap.map(|tap| advance_readouts(ui, salt, tap, sample_rate));
    let drawn = panel_scroll_area().show(ui, |ui| {
        ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);
        let readouts = shared.as_ref().map(|shared| shared.lock_ignore_poison());
        draw_panes(ui, c, salt, &layout, readouts.as_deref())
    });
    (drawn.content_size, drawn.inner)
}

/// One invisible pass over the fixture: the widest and tallest of the three modes' panes sets
/// the mode pane (so no mode changes the window), the tallest pane sets every height, and what
/// the Stereo pane has left over is the scope's side.
fn probe_layout(ui: &mut egui::Ui, salt: usize) -> Layout {
    let mut probe = invisible_probe(ui, "stereo_imager_probe");
    let (fixture, salt) = (probe_controls(), salt.wrapping_add(PROBE_SALT));
    let modes = [0, 1, 2].map(|mode| {
        draw_mode_pane(
            &mut probe,
            &fixture,
            salt.wrapping_add(mode),
            mode,
            (0.0, None),
        )
        .0
    });
    let output = draw_output_pane(&mut probe, &fixture, salt, 0.0);
    let stereo = draw_stereo_pane(&mut probe, 0.0, 0.0).0;
    let tallest = modes
        .iter()
        .map(|r| r.height())
        .fold(output.height(), f32::max);
    let height = tallest.max(stereo.height());
    Layout {
        mode_width: modes.iter().map(|r| r.width()).fold(0.0, f32::max),
        height,
        side: height - stereo.height(),
    }
}

/// The Mode pills, then the three panes in one row at the shared height.
fn draw_panes(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    layout: &Layout,
    readouts: Option<&Readouts>,
) -> Panes {
    ui.vertical(|ui| {
        let mode = find(c, "Mode").map_or(BALANCE, |m| (m.value.get().round() as usize).min(2));
        draw_mode_pills(ui, c);
        ui.horizontal(|ui| {
            let size = (layout.height, Some(layout.mode_width));
            let (mode, stereoize) = draw_mode_pane(ui, c, salt, mode, size);
            let (stereo, (scope, correlation)) = draw_stereo_pane(ui, layout.side, layout.height);
            let output = draw_output_pane(ui, c, salt, layout.height);
            let panes = Panes {
                mode,
                stereo,
                output,
                scope,
                correlation,
                stereoize,
            };
            if let Some(readouts) = readouts {
                draw_readouts(ui, &panes, readouts, salt);
            }
            panes
        })
        .inner
    })
    .inner
}

fn draw_mode_pills(ui: &mut egui::Ui, c: &[effects::EffectControl]) {
    let Some(mode) = find(c, "Mode") else {
        return;
    };
    let width = pill_width_tight(ui, &MODE_TITLES);
    let specs: Vec<PillSpec> = indexed_pills(&MODE_TITLES)
        .into_iter()
        .map(|spec| {
            let help = texts::text(MODE_HELP[spec.value]);
            spec.with_hover(help)
        })
        .collect();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = PILL_SPACING;
        control_pills(ui, mode, &specs, width);
    });
}

/// The width of one knob column: the widest label, or the pill that sits in a knob row.
fn column_width(ui: &egui::Ui) -> f32 {
    let widest = KNOBS
        .iter()
        .map(|(param, ..)| text_width(ui, knob_label(param), egui::TextStyle::Body))
        .fold(0.0, f32::max);
    let pill = pill_width_tight(ui, &PILLS.map(|(param, _)| param));
    widest.ceil().max(pill) + COLUMN_PADDING
}

/// One medium knob under its label, `width` wide; returns the knob's rect.
fn draw_knob(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    &(param, format, help): &KnobSpec,
    width: f32,
) -> Option<egui::Rect> {
    let ctrl = find(c, param)?;
    let id = egui::Id::new((salt, param));
    let response = knob_column(ui, knob_label(param), width, |ui| {
        if matches!(format, KnobFormat::Pan { .. }) {
            pan_knob_control_ui(ui, id, ctrl, KnobSize::M, format)
        } else {
            knob_control_ui(ui, id, ctrl, KnobSize::M, format)
        }
    });
    let rect = response.rect;
    response.on_hover_text(texts::text(help));
    Some(rect)
}

/// The pane of `mode`: its rows of knobs and pills, in Position the mono line under them.
/// Returns the pane and, in Balance, the Stereoize knob.
fn draw_mode_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    mode: usize,
    (min_height, fixed_width): (f32, Option<f32>),
) -> (egui::Rect, Option<egui::Rect>) {
    titled_pane(ui, MODE_TITLES[mode], min_height, fixed_width, |ui| {
        let column = column_width(ui);
        let mut stereoize = None;
        for row in SHOWN[mode] {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                for &name in *row {
                    if let Some(spec) = KNOBS.iter().find(|spec| spec.0 == name) {
                        let knob = draw_knob(ui, c, salt, spec, column);
                        if name == "Stereoize" {
                            stereoize = knob;
                        }
                    } else if let (Some(ctrl), Some((_, help))) =
                        (find(c, name), PILLS.iter().find(|pill| pill.0 == name))
                    {
                        ui.add_space(COLUMN_PADDING / 2.0);
                        toggle_pill(ui, ctrl, name, column - COLUMN_PADDING)
                            .on_hover_text(texts::text(help));
                        ui.add_space(COLUMN_PADDING / 2.0);
                    }
                }
            });
        }
        if mode == POSITION {
            ui.label(mono_line(|name| {
                find(c, name).map_or(0.0, |k| k.value.get())
            }))
            .on_hover_text(texts::text("stereo_imager.mono_loss"));
        }
        stereoize
    })
}

/// The vectorscope's square over the correlation strip of its width; returns the pane and both.
fn draw_stereo_pane(
    ui: &mut egui::Ui,
    side: f32,
    min_height: f32,
) -> (egui::Rect, (egui::Rect, egui::Rect)) {
    titled_pane(ui, "Stereo", min_height, None, |ui| {
        ui.spacing_mut().item_spacing.y = BLOCK_GAP;
        let (scope, _) = ui.allocate_exact_size(egui::Vec2::splat(side), egui::Sense::hover());
        ui.painter().rect_filled(
            scope,
            super::widgets::PILL_ROUNDING,
            ui.visuals().extreme_bg_color,
        );
        // The diagonals' ends (`readouts.rs` draws the axes from the same corners).
        let inner = scope.shrink(readouts::SCOPE_INSET);
        for (at, align, label) in [
            (inner.left_top(), egui::Align2::LEFT_TOP, "L"),
            (inner.right_top(), egui::Align2::RIGHT_TOP, "R"),
        ] {
            ui.painter().text(
                at,
                align,
                label,
                crate::fonts::small_font(),
                ui.visuals().weak_text_color(),
            );
        }
        let strip = egui::vec2(side, CORRELATION_STRIP_HEIGHT);
        (scope, ui.allocate_exact_size(strip, egui::Sense::hover()).0)
    })
}

/// The Output knob over the Listen pills; the heading is lit while Listen is not Off.
fn draw_output_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    min_height: f32,
) -> egui::Rect {
    let options = PaneOptions {
        min_height,
        lit: find(c, "Listen").is_some_and(|listen| listen.value.get() >= 0.5),
        ..Default::default()
    };
    titled_pane_with(ui, "Output", options, |ui| {
        let column = column_width(ui);
        draw_knob(ui, c, salt, &OUTPUT_KNOB, column);
        if let Some(listen) = find(c, "Listen") {
            let specs: Vec<PillSpec> = indexed_pills(&LISTEN_LABELS)
                .into_iter()
                .map(|spec| spec.with_hover(texts::text("stereo_imager.listen")))
                .collect();
            ui.horizontal(|ui| {
                ui.add_space(COLUMN_PADDING / 2.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = PILL_SPACING;
                    control_pills(ui, listen, &specs, column - COLUMN_PADDING);
                });
            });
        }
    })
    .0
}

/// One control per parameter of the plugin, in its order, with its range and default: the fixture
/// for `measure_panel_size` and the tests (`the_probe_matches_the_bundled_plugin` checks it).
pub(crate) fn probe_controls() -> Vec<effects::EffectControl> {
    probe_controls_from([
        ("Mode", 0.0, 2.0, 0.0),
        ("Balance pan", -100.0, 100.0, 0.0),
        ("Width", 0.0, 200.0, 100.0),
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
