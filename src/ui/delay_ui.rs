//! The Delay's dedicated editor panel. Params are looked up by name.
//! One row of four panes in the plugin's own signal order (`PANE_ORDER`:
//! Time, Character, Feedback, OUT), built from `titled_pane`,
//! `control_pill_row` and `labeled_knob_control_sized`. Character holds two
//! halves: High Cut / Low Cut, then the Character list (`label_knob_row`s,
//! small knob right, label left). OUT holds a headed "Ducking" half
//! (Amount / Attack / Release, the same kind of list) beside the Mix knob.
//! The knob labels are short ("L", "R", "Amount"); the params keep their
//! names. Not `right_aligned_knob`: its `right_to_left` layout has no width
//! bound and ballooned every content-sized pane out to the row. The panes
//! share the tallest pane's height, found with probe passes salted by
//! `PROBE_SALT` so they never reuse a real widget id. The window sizes
//! off `measure_panel_size`.

use std::sync::Arc;

use eframe::egui;

use crate::effects::find_control as find;

use super::panel_probe::{
    invisible_probe, probe_controls_from, PerScale, MEASURED_SIZE_SAFETY_MARGIN, PROBE_SALT,
};
use super::reverb_ui::{DUCK_ATTACK_FORMAT, DUCK_RELEASE_FORMAT};
use super::widgets::toggle_pill;
use super::widgets::{
    commit_control_edit, control_pill_row, declare_knob_taper, draw_link_marker, heard_rate_state,
    indexed_pills, label_knob_row, label_knob_row_width, labeled_knob_control_sized,
    pane_horizontal_margins, pill_width_tight, rate_control_shown, titled_pane,
    titled_pane_inner_width, KnobFormat, KnobSize, LabelKnobRow, RateSpec, RateState, KNOB_SPACING,
    PANEL_ROW_GAP, PILL_SPACING,
};
use super::widgets::{db_format, ms_format, PERCENT_FORMAT};
use crate::effects;

/// Mirrors the plugin's `DIVISIONS` table (a cdylib can't be imported);
/// never reorder without reordering it there too.
const DIVISION_LABELS: [&str; 13] = [
    "1/1", "1/2.", "1/2", "1/2T", "1/4.", "1/4", "1/4T", "1/8.", "1/8", "1/8T", "1/16.", "1/16",
    "1/16T",
];

/// The Time knobs' labels (the params are "Time L"/"Time R").
const TIME_LABELS: [&str; 2] = ["L", "R"];

const SYNC_LABELS: [&str; 2] = ["Free", "Sync"];

/// The two Free/Sync pills together span the two Time knob columns
/// below them (so the pills, not their labels' breathing room, no
/// longer set the pane's width), never narrower than the labels need
/// (`pill_width_tight`: Free 25 px, Sync 27 px measured -> 43 px). The
/// pane was 140 px wide with 59 px pills (`pill_width_for`).
fn sync_pill_width(ui: &egui::Ui) -> f32 {
    let columns = 2.0 * time_column_width() + ui.spacing().item_spacing.x;
    ((columns - PILL_SPACING) / 2.0).max(pill_width_tight(ui, &SYNC_LABELS))
}

/// Column width for the Time knobs at `KnobSize::L`: fits the widest free
/// readout, "2000 ms" (49 px measured).
const TIME_KNOB_WIDTH_FACTOR: f32 = 1.8;
fn time_column_width() -> f32 {
    KnobSize::L.px() * TIME_KNOB_WIDTH_FACTOR
}
/// For the Feedback pane's bare "L"/"R" columns (a "100%" readout is 32 px
/// measured; a column can not be narrower than its knob and readout).
const FEEDBACK_KNOB_WIDTH_FACTOR: f32 = 1.18;
fn feedback_column_width() -> f32 {
    KnobSize::L.px() * FEEDBACK_KNOB_WIDTH_FACTOR
}
/// For the Character pane's Low Cut/High Cut knobs (`KnobSize::S`, 14px) —
/// fits the widest of "High Cut" (50 px measured) and its "20.0 kHz"
/// readout (51 px).
const FILTER_KNOB_WIDTH_FACTOR: f32 = 3.7;

/// The panes left to right: the order the plugin processes a repeat
/// (read, filter, diffuse + drive, feed back, mix out). Reorder here only.
#[derive(Clone, Copy)]
enum Pane {
    Time,
    Character,
    Feedback,
    Out,
}
const PANE_ORDER: [Pane; 4] = [Pane::Time, Pane::Character, Pane::Feedback, Pane::Out];

/// Draws `pane` at `min_height`; returns its rect.
fn draw_pane(
    ui: &mut egui::Ui,
    pane: Pane,
    c: &[effects::EffectControl],
    salt: usize,
    min_height: f32,
) -> egui::Rect {
    match pane {
        Pane::Time => draw_time_pane(ui, c, salt, min_height),
        Pane::Character => draw_character_pane(ui, c, salt, min_height),
        Pane::Feedback => draw_feedback_pane(ui, c, salt, min_height),
        Pane::Out => draw_out_pane(ui, c, salt, min_height),
    }
}

pub(crate) fn draw_panel(ui: &mut egui::Ui, slot: &Arc<effects::EffectSlot>) -> egui::Vec2 {
    let c = &slot.controls;
    let salt = Arc::as_ptr(slot) as usize;
    draw_panel_contents(ui, c, salt)
}

/// Split out from `draw_panel` so `measure_panel_size` can lay it out
/// against `probe_controls`. Returns the real measured size.
fn draw_panel_contents(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) -> egui::Vec2 {
    ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);

    // Every probe measures against `probe_controls()`, never the real
    // audio-thread-shared `c`: `time_knob` writes its control as a side
    // effect of drawing, and a probe with its own stale memory
    // overwrote the real division every frame, which the audio thread
    // sometimes caught (audible "spring" distortion while the GUI was
    // open). A measurement pass must not write anything real.
    let probe_c = probe_controls();
    let c_probe = probe_c.as_slice();

    // The tallest pane's natural height, from invisible probe passes.
    let height = PANE_ORDER
        .into_iter()
        .map(|pane| {
            let mut probe = invisible_probe(ui, "delay_probe");
            draw_pane(
                &mut probe,
                pane,
                c_probe,
                salt.wrapping_add(PROBE_SALT),
                0.0,
            )
            .height()
        })
        .fold(0.0, f32::max);

    crate::ui::widgets::panel_scroll_area()
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);
            ui.horizontal(|ui| {
                for pane in PANE_ORDER {
                    draw_pane(ui, pane, c, salt, height);
                }
            });
        })
        .content_size
}

/// Sync (Free/Synced pill), then one knob per channel driving either the
/// ms Time param or the stepped Div param depending on Sync.
fn draw_time_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    min_height: f32,
) -> egui::Rect {
    titled_pane(ui, "Time", min_height, None, |ui| {
        let Some(sync) = find(c, "Sync") else { return };
        control_pill_row(
            ui,
            sync,
            &indexed_pills(&SYNC_LABELS),
            sync_pill_width(ui),
            PILL_SPACING,
        );
        let is_synced = sync.value.get() >= 0.5;

        let (Some(time_l), Some(div_l), Some(time_r), Some(div_r)) = (
            find(c, "Time L"),
            find(c, "Div L"),
            find(c, "Time R"),
            find(c, "Div R"),
        ) else {
            return;
        };
        ui.horizontal(|ui| {
            time_knob(
                ui,
                TIME_LABELS[0],
                (salt, "time_l"),
                time_l,
                div_l,
                is_synced,
            );
            time_knob(
                ui,
                TIME_LABELS[1],
                (salt, "time_r"),
                time_r,
                div_r,
                is_synced,
            );
        });
    })
    .0
}

/// One channel's Time knob: `widgets::rate_control` over the two
/// `EffectControl`s, the ms Time while free and the stepped Div while
/// synced, each committed the way `knob_control_ui` commits (latch,
/// taper, link marker). The knob's continuous raw position lives in
/// `ui.memory()` (lesson 4 of `docs/ui-lessons.md`).
fn time_knob(
    ui: &mut egui::Ui,
    label: &str,
    salt: impl std::hash::Hash,
    time_control: &effects::EffectControl,
    division_control: &effects::EffectControl,
    is_synced: bool,
) {
    let spec = RateSpec {
        labels: &DIVISION_LABELS,
        division_default: division_control.default() as usize,
        free_min: time_control.min(),
        free_max: time_control.max(),
        free_default: time_control.default(),
        free_format: ms_format(0),
        free_readout: |ms| format!("{ms:.0} ms"),
        size: KnobSize::L,
        column_width: KnobSize::L.px() * TIME_KNOB_WIDTH_FACTOR,
        readout: true,
        parameter: true,
    };
    let before = RateState {
        synced: is_synced,
        division: division_control.value.get() as usize,
        free: time_control.value.get(),
    };
    let active = if is_synced {
        (division_control, KnobFormat::StepLabels(&DIVISION_LABELS))
    } else {
        (time_control, ms_format(0))
    };
    declare_knob_taper(active.0, active.1);
    let shown = heard_rate_state(ui, is_synced, division_control, time_control);
    let out = rate_control_shown(ui, egui::Id::new(salt), label, before, Some(shown), &spec);
    let (control, was, now) = if is_synced {
        // The control's own value, not `before.division`: a fractional one
        // (a project load) is floored and written back plainly.
        (
            division_control,
            division_control.value.get(),
            out.state.division as f32,
        )
    } else {
        (time_control, before.free, out.state.free)
    };
    commit_control_edit(control, &out.response, was, now);
    draw_link_marker(
        ui,
        &out.response,
        control,
        Some(ui.visuals().selection.bg_fill),
    );
}

/// Ping-Pong under the "Feedback" title: a single `toggle_pill` as wide as
/// the two knob columns below it and the gap between them.
fn ping_pong_pill_width(ui: &egui::Ui) -> f32 {
    2.0 * feedback_column_width() + ui.spacing().item_spacing.x
}
const PING_PONG_HOVER: &str =
    "Echoes bounce left and right, starting on the side with more feedback";

/// `min_height`: forced to the Time pane's height.
fn draw_feedback_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    min_height: f32,
) -> egui::Rect {
    titled_pane(ui, "Feedback", min_height, None, |ui| {
        if let Some(ctrl) = find(c, "Ping-Pong") {
            toggle_pill(ui, ctrl, "Ping-Pong", ping_pong_pill_width(ui))
                .on_hover_text(PING_PONG_HOVER);
        }
        ui.horizontal(|ui| {
            if let Some(ctrl) = find(c, "Feedback L") {
                labeled_knob_control_sized(
                    ui,
                    "L",
                    (salt, "fb_l"),
                    ctrl,
                    KnobSize::L,
                    PERCENT_FORMAT,
                    FEEDBACK_KNOB_WIDTH_FACTOR,
                );
            }
            if let Some(ctrl) = find(c, "Feedback R") {
                labeled_knob_control_sized(
                    ui,
                    "R",
                    (salt, "fb_r"),
                    ctrl,
                    KnobSize::L,
                    PERCENT_FORMAT,
                    FEEDBACK_KNOB_WIDTH_FACTOR,
                );
            }
        });
    })
    .0
}

/// What the Character pane drew: the cut knobs' column and the Character rows.
#[cfg_attr(not(test), allow(dead_code))] // read by the layout tests
struct CharacterRects {
    cuts: egui::Rect,
    rows: Vec<LabelKnobRow>,
}

/// Gap between a pane's two halves: two of the spacing a pane's content is drawn with, which
/// the panel's own `ui` (measuring the width before the pane exists) does not have.
fn half_gap() -> f32 {
    2.0 * KNOB_SPACING
}

/// Filter and Character in one pane: High Cut above Low Cut on the left,
/// the Character list (label left, small knob right) on the right.
/// Content-sized.
fn draw_character_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    min_height: f32,
) -> egui::Rect {
    draw_character_pane_rects(ui, c, salt, min_height).0
}

fn draw_character_pane_rects(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    min_height: f32,
) -> (egui::Rect, CharacterRects) {
    let row_width = character_row_width(ui);
    let content = cuts_column_width() + cuts_to_list_gap() + row_width;
    let width = titled_pane_inner_width(ui, CHARACTER_TITLE, content) + pane_horizontal_margins();
    let (rect, rects) = titled_pane(ui, CHARACTER_TITLE, min_height, Some(width), |ui| {
        ui.horizontal_top(|ui| {
            let cuts = ui
                .vertical(|ui| {
                    for (param, key) in CUT_KNOBS {
                        if let Some(ctrl) = find(c, param) {
                            labeled_knob_control_sized(
                                ui,
                                param,
                                (salt, key),
                                ctrl,
                                KnobSize::S,
                                KnobFormat::Frequency,
                                FILTER_KNOB_WIDTH_FACTOR,
                            );
                        }
                    }
                })
                .response
                .rect;
            ui.add_space(cuts_to_list_gap() - ui.spacing().item_spacing.x);
            let rows = ui
                .vertical(|ui| character_contents(ui, c, salt, row_width))
                .inner;
            CharacterRects { cuts, rows }
        })
        .inner
    });
    (rect, rects)
}

const CHARACTER_TITLE: &str = "Character";
/// The cut knobs top to bottom: param name (also the label) and id key.
const CUT_KNOBS: [(&str, &str); 2] = [("High Cut", "highcut"), ("Low Cut", "lowcut")];

fn cuts_column_width() -> f32 {
    KnobSize::S.px() * FILTER_KNOB_WIDTH_FACTOR
}

/// Extra clearance between the cuts column and the Character list: one
/// small knob wide, so the two groups read as separate.
fn cuts_to_list_gap() -> f32 {
    half_gap() + KnobSize::S.px()
}

/// The Character list: label left, small knob right, one row per param,
/// each as wide as the list (`row_width`). Split out so the height probe
/// measures this exact content.
fn character_contents(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    row_width: f32,
) -> Vec<LabelKnobRow> {
    CHARACTER_ROWS
        .into_iter()
        .filter_map(|(param, key, format)| {
            let ctrl = find(c, param)?;
            Some(label_knob_row(
                ui,
                param,
                (salt, key),
                ctrl,
                KnobSize::S,
                format,
                row_width,
            ))
        })
        .collect()
}

/// The Character rows, top to bottom: the param's name (also its label),
/// its id key and format.
const CHARACTER_ROWS: [(&str, &str, KnobFormat); 4] = [
    ("Drive", "drive", PERCENT_FORMAT),
    ("Diffusion", "diffusion", PERCENT_FORMAT),
    (
        "Mod Rate",
        "modrate",
        KnobFormat::Raw {
            decimals: 2,
            suffix: " Hz",
        },
    ),
    ("Mod Depth", "moddepth", PERCENT_FORMAT),
];

/// A Character row's width: the widest label, a gap and the knob.
fn character_row_width(ui: &egui::Ui) -> f32 {
    let labels = CHARACTER_ROWS.map(|(param, _, _)| param);
    label_knob_row_width(ui, &labels, KnobSize::S)
}

/// What the OUT pane drew: the Ducking half (heading text rect included)
/// and its rows, and the Mix half.
#[cfg_attr(not(test), allow(dead_code))] // read by the layout tests
struct OutRects {
    ducking: egui::Rect,
    rows: Vec<LabelKnobRow>,
    mix: egui::Rect,
}

const DUCKING_TITLE: &str = "Ducking";
const OUT_TITLE: &str = "OUT";

/// The OUT pane: the ducking of the wet (the Reverb's Duck knobs, same
/// formats) as a headed label-left list on the left, the Mix knob on the
/// right. The wet is ducked after the loop, before this mix.
fn draw_out_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    min_height: f32,
) -> egui::Rect {
    draw_out_pane_rects(ui, c, salt, min_height).0
}

fn draw_out_pane_rects(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    min_height: f32,
) -> (egui::Rect, OutRects) {
    let row_width = duck_row_width(ui);
    let content = row_width + half_gap() + time_column_width();
    let width = titled_pane_inner_width(ui, OUT_TITLE, content) + pane_horizontal_margins();
    let (rect, rects) = titled_pane(ui, OUT_TITLE, min_height, Some(width), |ui| {
        ui.horizontal_top(|ui| {
            let (ducking, rows) = {
                let half = ui.vertical(|ui| {
                    ui.label(DUCKING_TITLE);
                    duck_contents(ui, c, salt, row_width)
                });
                (half.response.rect, half.inner)
            };
            ui.add_space(half_gap() - ui.spacing().item_spacing.x);
            let mix = ui
                .vertical(|ui| {
                    if let Some(ctrl) = find(c, "Mix") {
                        labeled_knob_control_sized(
                            ui,
                            "Mix",
                            (salt, "mix"),
                            ctrl,
                            KnobSize::L,
                            PERCENT_FORMAT,
                            TIME_KNOB_WIDTH_FACTOR,
                        );
                    }
                })
                .response
                .rect;
            OutRects { ducking, rows, mix }
        })
        .inner
    });
    (rect, rects)
}

/// The Duck rows, top to bottom: the label drawn (short: the heading says
/// Ducking), the param's name, its id key and format.
const DUCK_ROWS: [(&str, &str, &str, KnobFormat); 3] = [
    ("Amount", "Duck Amount", "duckamount", db_format(1)),
    ("Attack", "Duck Attack", "duckattack", DUCK_ATTACK_FORMAT),
    (
        "Release",
        "Duck Release",
        "duckrelease",
        DUCK_RELEASE_FORMAT,
    ),
];

/// Wide enough for the widest label (the "Ducking" label above is narrower).
fn duck_row_width(ui: &egui::Ui) -> f32 {
    let labels = DUCK_ROWS.map(|(label, _, _, _)| label);
    label_knob_row_width(ui, &labels, KnobSize::S)
}

fn duck_contents(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    row_width: f32,
) -> Vec<LabelKnobRow> {
    DUCK_ROWS
        .into_iter()
        .filter_map(|(label, param, key, format)| {
            let ctrl = find(c, param)?;
            Some(label_knob_row(
                ui,
                label,
                (salt, key),
                ctrl,
                KnobSize::S,
                format,
                row_width,
            ))
        })
        .collect()
}

/// One control per name this panel looks up, with the plugin's ranges
/// and defaults; the fixture for `measure_panel_size` and the tests.
fn probe_controls() -> Vec<effects::EffectControl> {
    probe_controls_from([
        ("Sync", 0.0, 1.0, 1.0),
        ("Time L", 1.0, 2000.0, 350.0),
        ("Time R", 1.0, 2000.0, 350.0),
        ("Div L", 0.0, 12.0, 8.0),
        ("Div R", 0.0, 12.0, 8.0),
        ("Feedback L", 0.0, 100.0, 35.0),
        ("Feedback R", 0.0, 100.0, 35.0),
        ("Ping-Pong", 0.0, 1.0, 0.0),
        ("Low Cut", 20.0, 2000.0, 20.0),
        ("High Cut", 500.0, 20_000.0, 20_000.0),
        ("Drive", 0.0, 100.0, 0.0),
        ("Mod Rate", 0.02, 8.0, 0.4),
        ("Mod Depth", 0.0, 100.0, 0.0),
        ("Diffusion", 0.0, 100.0, 0.0),
        ("Mix", 0.0, 100.0, 30.0),
        ("Duck Amount", 0.0, 40.0, 0.0),
        ("Duck Attack", 0.5, 200.0, 5.0),
        ("Duck Release", 20.0, 3000.0, 300.0),
    ])
}

/// The panel's non-linear knobs by param name, for
/// `effects_ui::panel_knob_formats`; must match the knobs drawn above
/// (`tapered_knobs_match_the_panel` checks it).
pub(crate) fn tapered_knob_format(name: &str) -> Option<KnobFormat> {
    match name {
        "High Cut" | "Low Cut" => Some(KnobFormat::Frequency),
        "Duck Attack" => Some(DUCK_ATTACK_FORMAT),
        "Duck Release" => Some(DUCK_RELEASE_FORMAT),
        _ => None,
    }
}

/// This panel's real content size, laid out once headlessly against
/// `probe_controls` and cached; the effect editor's default size.
pub(crate) fn measure_panel_size() -> egui::Vec2 {
    static MEASURED: PerScale<egui::Vec2> = PerScale::new();
    MEASURED.measure(|ui| {
        draw_panel_contents(ui, &probe_controls(), 1)
            + egui::Vec2::splat(MEASURED_SIZE_SAFETY_MARGIN)
    })
}

#[cfg(test)]
mod width_ballooning_regression_probe {
    use super::*;

    /// Local alias — this test module's own fixture predates `probe_
    /// controls` gaining its second (production, window-sizing) use.
    fn delay_controls() -> Vec<effects::EffectControl> {
        probe_controls()
    }

    /// `right_aligned_knob` inside a content-sized pane let every pane
    /// balloon to the row and the knob drift right as the window widened.
    /// Every pane now self-bounds: placed in a 3000px row, each still
    /// reports its small natural width.
    fn width_in_ultra_wide_row(draw: impl FnOnce(&mut egui::Ui)) -> f32 {
        let ctx = crate::fonts::context();
        let mut width = 0.0_f32;
        let mut draw = Some(draw);
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                ui.set_width(3000.0);
                if let Some(draw) = draw.take() {
                    width = ui.horizontal(draw).response.rect.width();
                }
            });
        });
        width
    }

    #[test]
    fn no_pane_balloons_in_an_ultra_wide_row() {
        let controls = delay_controls();
        for pane in PANE_ORDER {
            let width = width_in_ultra_wide_row(|ui| {
                draw_pane(ui, pane, &controls, 1, 0.0);
            });
            assert!(width < 300.0, "a pane ballooned to {width}px in an ultra-wide row instead of sizing to its own content");
        }
    }

    /// The Free/Sync pills are wider than the old fixed 26 px, wide enough
    /// that each label has the standard breathing room either side.
    #[test]
    fn the_sync_pills_fit_their_labels_with_room_to_breathe() {
        let ctx = crate::fonts::context();
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let width = sync_pill_width(ui);
                let font = egui::FontId::proportional(crate::UI_FONT_SIZE);
                let room = crate::fonts::text_breathing_room(ui.ctx(), &font);
                for label in SYNC_LABELS {
                    let text = ui
                        .painter()
                        .layout_no_wrap(label.into(), font.clone(), egui::Color32::WHITE)
                        .size()
                        .x;
                    assert!(
                        width >= text + 2.0 * room,
                        "{label} ({text}px) has no room in a {width}px pill"
                    );
                }
                assert!(width > crate::ui::widgets::PILL_WIDTH);
            });
        });
    }

    /// The Time pane is the same size in either mode (measured: 119.8 x
    /// 126; the Free/Sync pills no longer set its width, so it was 140 x
    /// (was 298.9 x 245 in two rows).
    /// (was 326.8 x 259).
    #[test]
    fn the_time_pane_and_the_panel_keep_their_measured_size() {
        let controls = delay_controls();
        for synced in [1.0f32, 0.0] {
            find(&controls, "Sync").unwrap().value.set(synced);
            let ctx = crate::fonts::context();
            let mut size = egui::Vec2::ZERO;
            let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    size = draw_time_pane(ui, &controls, 1, 0.0).size();
                });
            });
            assert!(
                (size - egui::vec2(128.8, 126.0)).abs().max_elem() < 0.1,
                "synced={synced} {size:?}"
            );
        }
        let panel = measure_panel_size();
        assert!(
            (panel - egui::vec2(579.9, 130.0)).abs().max_elem() < 0.1,
            "{panel:?}"
        );
    }

    /// The panes sit in one row in signal order, flush edge to edge
    /// at one top and one height.
    #[test]
    fn the_delay_panes_sit_in_one_row_in_signal_order() {
        let controls = delay_controls();
        let ctx = crate::fonts::context();
        let mut rects = Vec::new();
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);
                let height = PANE_ORDER
                    .into_iter()
                    .map(|pane| {
                        let mut probe = invisible_probe(ui, "delay_probe");
                        draw_pane(&mut probe, pane, &controls, 1, 0.0).height()
                    })
                    .fold(0.0, f32::max);
                ui.horizontal(|ui| {
                    rects = PANE_ORDER
                        .into_iter()
                        .map(|pane| draw_pane(ui, pane, &controls, 1, height))
                        .collect::<Vec<_>>();
                });
            });
        });
        assert_eq!(rects.len(), 4);
        for pair in rects.windows(2) {
            assert!(pair[1].left() >= pair[0].right(), "{pair:?}");
            assert!(
                pair[1].left() - pair[0].right() <= PANEL_ROW_GAP + 0.5,
                "{pair:?}"
            );
        }
        for r in &rects {
            assert_eq!(r.top(), rects[0].top(), "{rects:?}");
            assert_eq!(r.height(), rects[0].height(), "{rects:?}");
        }
        let order: Vec<&str> = PANE_ORDER
            .iter()
            .map(|p| match p {
                Pane::Time => "Time",
                Pane::Character => "Character",
                Pane::Feedback => "Feedback",
                Pane::Out => "OUT",
            })
            .collect();
        assert_eq!(order, ["Time", "Character", "Feedback", "OUT"]);
    }

    /// Measured 575.9 x 130 of content (555.9 before the wider pane side margins) (Time is the tallest pane, the Character
    /// and OUT halves are shorter); the panel must not grow back.
    #[test]
    fn the_delay_panel_is_no_taller_than_130() {
        let content = measure_panel_size() - egui::Vec2::splat(MEASURED_SIZE_SAFETY_MARGIN);
        assert!(content.x <= 576.0, "{content:?}");
        assert!(content.y <= 130.0, "{content:?}");
    }

    /// Drive, Diffusion, Mod Rate and Mod Depth are a list: each row's
    /// label at the pane content's left edge, its knob at the right edge,
    /// one vertical centre, rows stacked in order.
    #[test]
    fn the_delay_list_rows_put_the_label_left_and_the_knob_right() {
        let controls = delay_controls();
        let ctx = crate::fonts::context();
        let mut rows = Vec::new();
        let mut pane = egui::Rect::NOTHING;
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);
                let row_width = character_row_width(ui);
                let width = row_width + pane_horizontal_margins();
                pane = titled_pane(ui, "Character", 0.0, Some(width), |ui| {
                    rows = character_contents(ui, &controls, 1, row_width);
                })
                .0;
            });
        });
        assert_eq!(rows.len(), 4);
        for row in &rows {
            assert!((row.label.left() - row.rect.left()).abs() < 0.5, "{row:?}");
            assert!((row.knob.right() - row.rect.right()).abs() < 0.5, "{row:?}");
            assert!(row.label.right() + 4.0 <= row.knob.left(), "{row:?}");
            assert!(
                (row.label.center().y - row.knob.center().y).abs() < 1.0,
                "{row:?}"
            );
            assert!(row.rect.left() >= pane.left() && row.rect.right() <= pane.right());
        }
        for pair in rows.windows(2) {
            assert!(pair[1].rect.top() >= pair[0].rect.bottom(), "{pair:?}");
            assert_eq!(pair[0].rect.left(), pair[1].rect.left());
            assert_eq!(pair[0].rect.right(), pair[1].rect.right());
        }
    }

    /// The OUT pane keeps the row's height: a Ducking half on the left
    /// (heading, then Amount / Attack / Release, label left, knob right,
    /// one centre per row), the Mix half on the right.
    #[test]
    fn the_out_pane_has_a_ducking_half_with_amount_attack_release_and_the_mix_half() {
        let controls = delay_controls();
        let ctx = crate::fonts::context();
        let (mut pane, mut rects, mut time) = (egui::Rect::NOTHING, None, egui::Rect::NOTHING);
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);
                time = draw_time_pane(ui, &controls, 1, 0.0);
                let (p, r) = draw_out_pane_rects(ui, &controls, 1, time.height());
                pane = p;
                rects = Some(r);
            });
        });
        let rects = rects.unwrap();
        assert_eq!(pane.height(), time.height(), "as tall as the Time pane");
        assert_eq!(rects.rows.len(), 3);
        let labels: Vec<&str> = DUCK_ROWS.iter().map(|r| r.0).collect();
        assert_eq!(labels, ["Amount", "Attack", "Release"]);
        for row in &rects.rows {
            assert!((row.label.left() - row.rect.left()).abs() < 0.5, "{row:?}");
            assert!((row.knob.right() - row.rect.right()).abs() < 0.5, "{row:?}");
            assert!(row.label.right() + 4.0 <= row.knob.left(), "{row:?}");
            assert!(
                (row.label.center().y - row.knob.center().y).abs() < 1.0,
                "{row:?}"
            );
            assert!(row.rect.right() <= rects.ducking.right() + 0.5);
        }
        for pair in rects.rows.windows(2) {
            assert!(pair[1].rect.top() >= pair[0].rect.bottom(), "{pair:?}");
        }
        assert!(
            rects.rows[0].rect.top() > rects.ducking.top() + 8.0,
            "the Ducking label sits above the rows"
        );
        assert!(
            rects.ducking.right() <= rects.mix.left(),
            "Mix is the right half"
        );
        assert!(rects.mix.right() <= pane.right() && rects.ducking.left() >= pane.left());
    }

    /// The Time knobs carry the bare channel letters; the params keep their names.
    #[test]
    fn the_time_knobs_read_l_and_r() {
        let controls = delay_controls();
        let drawn = crate::ui::preset_ui::painted_texts(|ui| {
            draw_time_pane(ui, &controls, 1, 0.0);
        });
        assert!(
            drawn.iter().any(|t| t == "L") && drawn.iter().any(|t| t == "R"),
            "{drawn:?}"
        );
        assert_eq!(TIME_LABELS, ["L", "R"]);
        assert!(!drawn.iter().any(|t| t.starts_with("Time ")), "{drawn:?}");
    }

    /// Ping-Pong is as wide as the two Feedback knob columns and their gap.
    #[test]
    fn the_ping_pong_pill_spans_the_two_feedback_knobs() {
        let controls = delay_controls();
        let ctx = crate::fonts::context();
        let (mut pill, mut knobs) = (egui::Rect::NOTHING, egui::Rect::NOTHING);
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);
                titled_pane(ui, "Feedback", 0.0, None, |ui| {
                    let want = ping_pong_pill_width(ui);
                    pill =
                        toggle_pill(ui, find(&controls, "Ping-Pong").unwrap(), "Ping-Pong", want)
                            .rect;
                    knobs = ui
                        .horizontal(|ui| {
                            for (label, key, name) in
                                [("L", "l", "Feedback L"), ("R", "r", "Feedback R")]
                            {
                                labeled_knob_control_sized(
                                    ui,
                                    label,
                                    key,
                                    find(&controls, name).unwrap(),
                                    KnobSize::L,
                                    PERCENT_FORMAT,
                                    FEEDBACK_KNOB_WIDTH_FACTOR,
                                );
                            }
                        })
                        .response
                        .rect;
                });
            });
        });
        assert!(
            (pill.width() - knobs.width()).abs() < 0.5,
            "{pill:?} {knobs:?}"
        );
        assert!(
            (pill.left() - knobs.left()).abs() < 0.5,
            "{pill:?} {knobs:?}"
        );
    }

    /// The Character pane: High Cut / Low Cut stacked on the left, the Character
    /// list on the right, all inside the pane at the row's height.
    #[test]
    fn the_character_pane_holds_the_cuts_left_and_the_character_list_right() {
        let controls = delay_controls();
        let ctx = crate::fonts::context();
        let (mut pane, mut rects, mut time) = (egui::Rect::NOTHING, None, egui::Rect::NOTHING);
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);
                time = draw_time_pane(ui, &controls, 1, 0.0);
                let (p, r) = draw_character_pane_rects(ui, &controls, 1, time.height());
                pane = p;
                rects = Some(r);
            });
        });
        let rects = rects.unwrap();
        assert_eq!(pane.height(), time.height());
        assert_eq!(rects.rows.len(), 4);
        for row in &rects.rows {
            assert!(
                row.rect.left() >= rects.cuts.right(),
                "{row:?} {:?}",
                rects.cuts
            );
            assert!(
                (row.label.center().y - row.knob.center().y).abs() < 1.0,
                "{row:?}"
            );
            assert!((row.label.left() - row.rect.left()).abs() < 0.5, "{row:?}");
            assert!((row.knob.right() - row.rect.right()).abs() < 0.5, "{row:?}");
            assert!(row.rect.right() <= pane.right());
        }
        assert!(rects.cuts.left() >= pane.left());
        assert!(
            (rects.cuts.top() - rects.rows[0].rect.top()).abs() < 0.5,
            "both halves start at one top"
        );
    }

    /// The painted text `label` in a frame of the panel's panes: its top-left and colour.
    fn painted_label(
        shapes: &[egui::epaint::ClippedShape],
        label: &str,
    ) -> (egui::Pos2, egui::Color32) {
        fn find(shape: &egui::Shape, label: &str) -> Option<(egui::Pos2, egui::Color32)> {
            match shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    Some((t.pos, t.override_text_color.unwrap_or(t.fallback_color)))
                }
                egui::Shape::Vec(v) => v.iter().find_map(|s| find(s, label)),
                _ => None,
            }
        }
        shapes
            .iter()
            .find_map(|c| find(&c.shape, label))
            .unwrap_or_else(|| panic!("{label} was not painted"))
    }

    /// "Ducking" is a plain label like "Mix": one top, one colour.
    #[test]
    fn the_ducking_label_matches_the_mix_label() {
        let controls = delay_controls();
        let ctx = crate::fonts::context();
        let out = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                draw_out_pane(ui, &controls, 1, 0.0);
            });
        });
        let (ducking, ducking_color) = painted_label(&out.shapes, DUCKING_TITLE);
        let (mix, mix_color) = painted_label(&out.shapes, "Mix");
        assert!((ducking.y - mix.y).abs() < 0.5, "{ducking:?} {mix:?}");
        assert_eq!(ducking_color, mix_color);
    }

    /// The cuts and the Character list read as two groups.
    #[test]
    fn the_cuts_sit_a_clear_gap_from_the_character_list() {
        let controls = delay_controls();
        let ctx = crate::fonts::context();
        let (mut rects, mut gap, mut spacing) = (None, 0.0, 0.0);
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                gap = cuts_to_list_gap();
                spacing = ui.spacing().item_spacing.x;
                rects = Some(draw_character_pane_rects(ui, &controls, 1, 0.0).1);
            });
        });
        let rects = rects.unwrap();
        let space = rects.rows[0].rect.left() - rects.cuts.right();
        // The list starts one item spacing before the gap's end (`add_space` follows a widget).
        assert!(
            space >= gap - spacing - 0.5,
            "{space}px between the cuts and the list, wanted {gap}"
        );
        assert!(gap >= KnobSize::S.px(), "{gap}");
    }

    /// The knob's raw position survives unrounded mid-drag while the
    /// plugin-facing `Div L` still snaps (rounded down, see
    /// `widgets::knob_control_ui`).
    #[test]
    fn time_knob_keeps_a_continuous_raw_position_while_snapping_the_plugin_value() {
        let controls = probe_controls();
        let div_l = find(&controls, "Div L").unwrap();
        div_l.value.set(3.0);
        let ctx = crate::fonts::context();
        let id = egui::Id::new(1);
        let raw_id = id.with("stepped_raw");
        ctx.memory_mut(|m| m.data.insert_temp(raw_id, 3.5_f32));
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                time_knob(ui, "L", 1, find(&controls, "Time L").unwrap(), div_l, true);
            });
        });
        let raw_after: f32 = ctx
            .memory(|m| m.data.get_temp(raw_id))
            .expect("time_knob should keep its own raw position in memory");
        assert_eq!(raw_after, 3.5, "the knob's own continuous position must not be rounded away just because Sync mode snaps the plugin-facing value");
        assert_eq!(
            div_l.value.get(),
            3.0,
            "the plugin-facing Div L value should be the raw position rounded down (3.5 -> 3)"
        );
    }

    /// Every value written to `Div L`/`Div R` must be a whole step.
    #[test]
    fn time_knob_always_snaps_division_to_a_whole_step() {
        let controls = delay_controls();
        let div_l = find(&controls, "Div L").unwrap();
        for raw in [0.0f32, 3.2, 3.6, 7.9, 12.0] {
            div_l.value.set(raw);
            let ctx = crate::fonts::context();
            let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    time_knob(ui, "L", 1, find(&controls, "Time L").unwrap(), div_l, true);
                });
            });
            let after = div_l.value.get();
            assert_eq!(after, after.round(), "Div L should always be a whole number after time_knob runs, got {after} from raw input {raw}");
        }
    }
}

#[cfg(test)]
mod taper_tests {
    use super::*;

    #[test]
    fn tapered_knobs_match_the_panel() {
        let controls = probe_controls();
        crate::ui::effects_ui::assert_drawn_tapers_match_panel_formats(
            crate::BUNDLED_DELAY_ID,
            false,
            &controls,
            |ui| {
                draw_panel_contents(ui, &controls, 1);
            },
        );
    }

    #[test]
    fn every_heading_rule_fits_inside_its_pane() {
        let controls = probe_controls();
        let rules = crate::ui::panel_probe::heading_rules_in(None, |ui| {
            draw_panel_contents(ui, &controls, 1);
        });
        assert_eq!(rules, 4, "the four pane titles");
    }

    #[test]
    fn every_pill_is_borderless() {
        let controls = probe_controls();
        crate::ui::panel_probe::assert_pills_are_borderless(3, |ui| {
            draw_panel_contents(ui, &controls, 1);
        });
    }
}

#[cfg(test)]
mod probe_vs_plugin_tests {
    /// `probe_controls` mirrors the real plugin's params.
    #[test]
    fn the_probe_matches_the_bundled_plugin() {
        super::super::panel_probe::assert_probe_matches_bundled_plugin(
            "Slim Delay",
            &super::probe_controls(),
        );
    }
}
