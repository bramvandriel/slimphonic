//! Slim Stereo Imager's editor panel: two panes in a row, Basic (Width and Pan as large knobs,
//! the Swap L/R and polarity pills, a reserved strip for the correlation bar) and Advanced (a
//! reserved square for the vectorscope beside three rows of medium knobs and the Solo pills).
//! Neither pane has a switch: every control is always live. Like the Chorus's it reads and
//! writes the slot's controls through the shared knob and pill calls (every edit is a parameter
//! edit), looks them up by name and shares one pane height, found with probe passes drawn
//! against `probe_controls` so a measurement never writes a real control. The window sizes off
//! `measure_panel_size`. The readouts (correlation bar, "Mono input", vectorscope) draw into
//! the places `draw_panes` reserves and returns (`readouts.rs`).

use std::sync::Arc;

use eframe::egui;

use crate::effects::find_control as find;
use crate::lock::LockIgnorePoison;

use super::panel_probe::{
    invisible_probe, probe_controls_from, PerScale, MEASURED_SIZE_SAFETY_MARGIN, PROBE_SALT,
};
use super::widgets::{
    control_pills, indexed_pills, knob_column, knob_control_ui, l_knob_column_width,
    pan_knob_control_ui, panel_scroll_area, pill_width_tight, text_width, titled_pane, toggle_pill,
    KnobFormat, KnobSize, PillSpec, PANEL_ROW_GAP, PILL_SPACING,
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
const SOLO_HELP: &str = "Solo: listen to one part; ignored when exporting.";
/// The Basic pane's pills: parameter (also the label unless it differs), label, hover.
const BASIC_PILLS: [(&str, &str, &str); 3] = [
    (
        "Swap L/R",
        "Swap L/R",
        "Swap L/R: exchanges the left and right channels.",
    ),
    (
        "\u{d8} L",
        "\u{d8} L",
        "Inverts the polarity of the left channel.",
    ),
    (
        "\u{d8} R",
        "\u{d8} R",
        "Inverts the polarity of the right channel.",
    ),
];

/// A knob: the parameter (its label too), how it reads, whether its arc grows from the middle,
/// and its hover.
#[derive(Clone, Copy)]
struct Knob {
    param: &'static str,
    format: KnobFormat,
    bipolar: bool,
    help: &'static str,
}

const fn knob(param: &'static str, format: KnobFormat, bipolar: bool, help: &'static str) -> Knob {
    Knob {
        param,
        format,
        bipolar,
        help,
    }
}

fn percent_text(value: f32) -> String {
    format!("{value:.0} %")
}
fn pan_text(value: f32) -> String {
    match value.round() as i32 {
        0 => "C".to_string(),
        n if n < 0 => format!("L{}", -n),
        n => format!("R{n}"),
    }
}
fn db_text(value: f32) -> String {
    format!("{value:+.1} dB")
}
fn degrees_text(value: f32) -> String {
    format!("{value:+.0}\u{b0}")
}
fn plain_number(value: f32) -> String {
    format!("{value:.1}")
}
fn typed_number(value: f32) -> f32 {
    value
}
const fn mapped(show: fn(f32) -> String) -> KnobFormat {
    KnobFormat::Mapped {
        show,
        number: plain_number,
        from_number: typed_number,
    }
}
const PERCENT: KnobFormat = mapped(percent_text);
const PAN: KnobFormat = mapped(pan_text);
const DB: KnobFormat = mapped(db_text);
const DEGREES: KnobFormat = mapped(degrees_text);
const MS: KnobFormat = KnobFormat::Raw {
    decimals: 1,
    suffix: " ms",
};

const WIDTH_HELP: &str = "Width: 0 % is mono, 100 % unchanged, 200 % doubles the side signal.";
const BASIC_KNOBS: [Knob; 2] = [
    knob("Width", PERCENT, false, WIDTH_HELP),
    knob(
        "Pan",
        PAN,
        true,
        "Pan: moves the whole image; a centred sound gets up to 6 dB louder on one side at full \
         pan, so lower Output if it clips.",
    ),
];

const ADVANCED_ROWS: [&[Knob]; 3] = [
    &[
        knob(
            "Mid gain",
            DB,
            false,
            "Mid gain: level of what both channels share, the centre.",
        ),
        knob(
            "Side gain",
            DB,
            false,
            "Side gain: level of what differs between the channels; multiplies with Width.",
        ),
        knob(
            "Rotation",
            DEGREES,
            true,
            "Rotation: turns the image; overlaps Pan but keeps centred sounds at constant power.",
        ),
        knob(
            "Output",
            DB,
            false,
            "Output: the level after every stage.",
        ),
    ],
    &[
        knob(
            "Pan L",
            PAN,
            true,
            "Pan L: where the left input channel sits; reversed edges swap the channels.",
        ),
        knob(
            "Pan R",
            PAN,
            true,
            "Pan R: where the right input channel sits; reversed edges swap the channels.",
        ),
        knob(
            "Delay L",
            MS,
            false,
            "Delay L: delays the left channel; shifting one side sounds wide but thins out in mono.",
        ),
        knob(
            "Delay R",
            MS,
            false,
            "Delay R: delays the right channel; shifting one side sounds wide but thins out in mono.",
        ),
    ],
    &[
        knob(
            "Low width",
            PERCENT,
            false,
            "Low width: width of the low band; using the bands turns the phase around the two split frequencies.",
        ),
        knob(
            "Mid width",
            PERCENT,
            false,
            "Mid width: width of the mid band; using the bands turns the phase around the two split frequencies.",
        ),
        knob(
            "High width",
            PERCENT,
            false,
            "High width: width of the high band; using the bands turns the phase around the two split frequencies.",
        ),
        knob(
            "Low split",
            KnobFormat::Frequency,
            false,
            "Low split: where the low band ends and the mid band starts.",
        ),
        knob(
            "High split",
            KnobFormat::Frequency,
            false,
            "High split: where the mid band ends and the high band starts.",
        ),
        knob(
            "Stereoize",
            PERCENT,
            false,
            "Stereoize: makes a mono sound stereo; the mono sum is unchanged, each channel alone is coloured.",
        ),
    ],
];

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
    let probe_c = probe_controls();
    let probe_salt = salt.wrapping_add(PROBE_SALT);
    // The scope is as tall as the controls beside it, which only the pane's own spacing knows:
    // draw the panes once without it to measure them.
    let side = {
        let mut probe = invisible_probe(ui, "stereo_imager_group_probe");
        draw_panes(
            &mut probe,
            &probe_c,
            probe_salt,
            sample_rate,
            0.0,
            0.0,
            None,
        )
        .controls
        .height()
    };
    let height = {
        let mut probe = invisible_probe(ui, "stereo_imager_panes_probe");
        let panes = draw_panes(
            &mut probe,
            &probe_c,
            probe_salt.wrapping_add(1),
            sample_rate,
            side,
            0.0,
            None,
        );
        panes.basic.height().max(panes.advanced.height())
    };
    let shared = tap.map(|tap| advance_readouts(ui, salt, tap, sample_rate));
    let drawn = panel_scroll_area().show(ui, |ui| {
        ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);
        let readouts = shared.as_ref().map(|shared| shared.lock_ignore_poison());
        draw_panes(ui, c, salt, sample_rate, side, height, readouts.as_deref())
    });
    (drawn.content_size, drawn.inner)
}

/// Both panes in one row at `min_height`, the vectorscope's square `scope_side` wide.
fn draw_panes(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    sample_rate: u32,
    scope_side: f32,
    min_height: f32,
    readouts: Option<&Readouts>,
) -> Panes {
    ui.horizontal(|ui| {
        let (basic, correlation) = draw_basic_pane(ui, c, salt, min_height);
        let (advanced, (scope, controls)) =
            draw_advanced_pane(ui, c, salt, sample_rate, scope_side, min_height);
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

/// One medium or large knob under its label, `width` wide, hover `help`; with a time format the
/// hover also says how many samples the value is.
fn draw_knob(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    (salt, sample_rate): (usize, u32),
    spec: &Knob,
    (size, width): (KnobSize, f32),
) {
    let Some(ctrl) = find(c, spec.param) else {
        return;
    };
    let id = egui::Id::new((salt, spec.param));
    let response = knob_column(ui, spec.param, width, |ui| {
        if spec.bipolar {
            pan_knob_control_ui(ui, id, ctrl, size, spec.format)
        } else {
            knob_control_ui(ui, id, ctrl, size, spec.format)
        }
    });
    if matches!(spec.format, KnobFormat::Raw { suffix: " ms", .. }) {
        let samples = (ctrl.value.get() * sample_rate as f32 / 1000.0).round();
        response.on_hover_text(format!(
            "{} {samples:.0} samples at {sample_rate} Hz.",
            spec.help
        ));
    } else {
        response.on_hover_text(spec.help);
    }
}

/// `knobs` in a row `row_width` wide, each in an equal column.
fn draw_knob_row(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    ids: (usize, u32),
    knobs: &[Knob],
    (size, row_width): (KnobSize, f32),
) {
    let column = row_width / knobs.len() as f32;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        for spec in knobs {
            draw_knob(ui, c, ids, spec, (size, column));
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
    let (pane, strip) = titled_pane(ui, "Basic", min_height, None, |ui| {
        let labels = BASIC_PILLS.map(|(_, label, _)| label);
        let columns = (2.0 * l_knob_column_width() + ui.spacing().item_spacing.x)
            .max(3.0 * pill_width_tight(ui, &labels) + 2.0 * PILL_SPACING);
        draw_knob_row(ui, c, (salt, 0), &BASIC_KNOBS, (KnobSize::L, columns));
        let pill = (columns - 2.0 * PILL_SPACING) / 3.0;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = PILL_SPACING;
            for (param, label, help) in BASIC_PILLS {
                if let Some(ctrl) = find(c, param) {
                    toggle_pill(ui, ctrl, label, pill).on_hover_text(help);
                }
            }
        });
        ui.allocate_exact_size(
            egui::vec2(columns, CORRELATION_STRIP_HEIGHT),
            egui::Sense::hover(),
        )
        .0
    });
    (pane, strip)
}

/// The three rows of medium knobs and the Solo pills under them: what sits right of the scope.
/// A row's columns share the widest label's width, so all rows span the same width.
fn draw_controls(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    sample_rate: u32,
) -> egui::Rect {
    let widest = ADVANCED_ROWS
        .iter()
        .flat_map(|row| row.iter())
        .map(|k| text_width(ui, k.param, egui::TextStyle::Body))
        .fold(0.0, f32::max);
    let width = ADVANCED_ROWS.iter().map(|r| r.len()).max().unwrap_or(0) as f32
        * (widest.ceil() + COLUMN_PADDING);
    ui.vertical(|ui| {
        for row in ADVANCED_ROWS {
            draw_knob_row(ui, c, (salt, sample_rate), row, (KnobSize::M, width));
        }
        if let Some(solo) = find(c, "Solo") {
            let pill = pill_width_tight(ui, &SOLO_LABELS);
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
    sample_rate: u32,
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
            let controls = draw_controls(ui, c, salt, sample_rate);
            (scope, controls)
        })
        .inner
    })
}

/// One control per parameter of the plugin, in its order, with its range and default: the fixture
/// for `measure_panel_size` and the tests (`the_probe_matches_the_bundled_plugin` checks it).
fn probe_controls() -> Vec<effects::EffectControl> {
    probe_controls_from([
        ("Width", 0.0, 200.0, 100.0),
        ("Pan", -100.0, 100.0, 0.0),
        ("Swap L/R", 0.0, 1.0, 0.0),
        ("\u{d8} L", 0.0, 1.0, 0.0),
        ("\u{d8} R", 0.0, 1.0, 0.0),
        ("Mid gain", -24.0, 12.0, 0.0),
        ("Side gain", -24.0, 12.0, 0.0),
        ("Solo", 0.0, 4.0, 0.0),
        ("Pan L", -100.0, 100.0, -100.0),
        ("Pan R", -100.0, 100.0, 100.0),
        ("Rotation", -45.0, 45.0, 0.0),
        ("Delay L", 0.0, 20.0, 0.0),
        ("Delay R", 0.0, 20.0, 0.0),
        ("Low width", 0.0, 200.0, 100.0),
        ("Mid width", 0.0, 200.0, 100.0),
        ("High width", 0.0, 200.0, 100.0),
        ("Low split", 40.0, 800.0, 120.0),
        ("High split", 1000.0, 12000.0, 3000.0),
        ("Stereoize", 0.0, 100.0, 0.0),
        ("Output", -24.0, 12.0, 0.0),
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
    MEASURED.measure(|ui| {
        draw_panel_contents(ui, &probe_controls(), 1, 48_000, None).0
            + egui::Vec2::splat(MEASURED_SIZE_SAFETY_MARGIN)
    })
}

#[cfg(test)]
mod tests;
