//! The Delay's dedicated editor panel. Params are looked up by name.
//! Layout follows the usual tempo-synced delay order (Time, Feedback,
//! Filter, Character, Output), built from `styled_pane`, `pill_row` and
//! `labeled_knob_control_sized`. Not `right_aligned_knob`: its
//! `right_to_left` layout has no width bound and ballooned every
//! content-sized pane out to the row. Row 2 is forced into column
//! alignment with Row 1 (Character = Time+Feedback, Output = Filter),
//! measured with probe passes salted by `PROBE_SALT` so they never reuse
//! a real widget id. The window sizes off `measure_panel_size`.

use std::sync::Arc;

use eframe::egui;

use super::widgets::{
    commit_control_edit, knob_control_ui, knob_ui, labeled_knob_control_sized, pane_title,
    pill_button_sized, pill_row, styled_pane, KnobFormat, KnobSize,
};
use crate::effects;

/// Mirrors the plugin's `DIVISIONS` table (a cdylib can't be imported);
/// never reorder without reordering it there too.
const DIVISION_LABELS: [&str; 13] = [
    "1/1", "1/2.", "1/2", "1/2T", "1/4.", "1/4", "1/4T", "1/8.", "1/8", "1/8T", "1/16.", "1/16",
    "1/16T",
];

const ROW_GAP: f32 = 3.0;

/// Added to `salt` for every measurement probe so it never reuses a
/// widget id the real draw allocates in the same frame.
const PROBE_SALT: usize = 0x9E37_79B9;

/// Column width for "Time L"/"Time R" at `KnobSize::L`, measured.
const TIME_KNOB_WIDTH_FACTOR: f32 = 1.7;
/// For the Feedback pane's bare "L"/"R" labels: some room to breathe
/// without the pane getting too wide.
const FEEDBACK_KNOB_WIDTH_FACTOR: f32 = 1.3;
/// For the Filter pane's Low Cut/High Cut knobs (`KnobSize::M`, 20px) —
/// fits "High Cut" (~55px measured).
const FILTER_KNOB_WIDTH_FACTOR: f32 = 3.0;
/// For the Character pane's knobs (`KnobSize::M`, 20px) — fits "Mod
/// Depth" (~71px measured, the widest of that pane's own four labels).
const CHARACTER_KNOB_WIDTH_FACTOR: f32 = 3.8;

fn find<'a>(
    controls: &'a [effects::EffectControl],
    name: &str,
) -> Option<&'a effects::EffectControl> {
    controls.iter().find(|c| c.name == name)
}

fn percent_format() -> KnobFormat {
    KnobFormat::Raw {
        decimals: 0,
        suffix: "%",
    }
}

/// Row 2's pane widths from Row 1's: Character spans Time+Feedback plus
/// the gap, Output takes Filter's width, so Output lands exactly under
/// Filter. A pure function for a direct test.
fn row_two_widths(time_width: f32, feedback_width: f32, filter_width: f32) -> (f32, f32) {
    (time_width + feedback_width + ROW_GAP, filter_width)
}

pub(crate) fn draw_panel(ui: &mut egui::Ui, slot: &Arc<effects::EffectSlot>) -> egui::Vec2 {
    let c = &slot.controls;
    let salt = Arc::as_ptr(slot) as usize;
    draw_panel_contents(ui, c, salt)
}

/// Split out from `draw_panel` so `measure_panel_size` can lay it out
/// against `probe_controls`. Returns the real measured size.
fn draw_panel_contents(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) -> egui::Vec2 {
    ui.spacing_mut().item_spacing = egui::vec2(ROW_GAP, ROW_GAP);

    // Every probe measures against `probe_controls()`, never the real
    // audio-thread-shared `c`: `time_knob` writes its control as a side
    // effect of drawing, and a probe with its own stale memory
    // overwrote the real division every frame, which the audio thread
    // sometimes caught (audible "spring" distortion while the GUI was
    // open). A measurement pass must not write anything real.
    let probe_c = probe_controls();
    let c_probe = probe_c.as_slice();

    // Row 1's pane rects and Character's natural height, measured with
    // invisible probe passes so Row 2 aligns with Row 1.
    let time_rect = {
        let mut probe = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(ui.available_rect_before_wrap())
                .invisible(),
        );
        draw_time_pane(&mut probe, c_probe, salt.wrapping_add(PROBE_SALT))
    };
    let time_width = time_rect.width();
    // Feedback forced to Time's height (Time has a third readout row).
    let feedback_rect = {
        let mut probe = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(ui.available_rect_before_wrap())
                .invisible(),
        );
        draw_feedback_pane(
            &mut probe,
            c_probe,
            salt.wrapping_add(PROBE_SALT),
            time_rect.height(),
        )
    };
    // Filter measured with `min_height` already forced, the same call the
    // real draw makes.
    let filter_width = {
        let mut probe = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(ui.available_rect_before_wrap())
                .invisible(),
        );
        draw_filter_pane(
            &mut probe,
            c_probe,
            salt.wrapping_add(PROBE_SALT),
            feedback_rect.height(),
        )
        .width()
    };
    let character_height = {
        let mut probe = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(ui.available_rect_before_wrap())
                .invisible(),
        );
        let (rect, ()) = styled_pane(&mut probe, 0.0, None, |ui| {
            character_contents(ui, c_probe, salt.wrapping_add(PROBE_SALT))
        });
        rect.height()
    };
    let (character_width, output_width) =
        row_two_widths(time_width, feedback_rect.width(), filter_width);

    egui::ScrollArea::both()
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(ROW_GAP, ROW_GAP);
            ui.horizontal(|ui| {
                draw_time_pane(ui, c, salt);
                draw_feedback_pane(ui, c, salt, time_rect.height());
                draw_filter_pane(ui, c, salt, feedback_rect.height());
            });
            ui.horizontal(|ui| {
                draw_character_pane(ui, c, salt, character_height, character_width);
                draw_output_pane(ui, c, salt, character_height, output_width);
            });
        })
        .content_size
}

/// Sync (Free/Synced pill), then one knob per channel driving either the
/// ms Time param or the stepped Div param depending on Sync.
fn draw_time_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) -> egui::Rect {
    styled_pane(ui, 0.0, None, |ui| {
        ui.vertical(|ui| {
            pane_title(ui, "Time");
            let Some(sync) = find(c, "Sync") else { return };
            pill_row(ui, sync, &["Free", "Sync"]);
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
                time_knob(ui, "Time L", (salt, "time_l"), time_l, div_l, is_synced);
                time_knob(ui, "Time R", (salt, "time_r"), time_r, div_r, is_synced);
            });
        });
    })
    .0
}

/// One channel's Time knob: the same knob drives `time_control` (ms) or
/// `division_control` (stepped) depending on `is_synced`, with a label
/// showing the value in effect. In Sync mode the knob's own position
/// stays continuous in `ui.memory()` (seeded from the last snapped
/// value) and only the value sent to the plugin snaps; feeding the
/// rounded value back made the knob jump between 13 positions. Accepted
/// tradeoff: the raw position doesn't resync from an external write.
fn time_knob(
    ui: &mut egui::Ui,
    label: &str,
    salt: impl std::hash::Hash,
    time_control: &effects::EffectControl,
    division_control: &effects::EffectControl,
    is_synced: bool,
) {
    let desired = egui::vec2(
        KnobSize::L.px() * TIME_KNOB_WIDTH_FACTOR,
        ui.available_height(),
    );
    ui.allocate_ui_with_layout(desired, egui::Layout::top_down(egui::Align::Center), |ui| {
        ui.label(label);
        let id = egui::Id::new(salt);
        let value_text = if is_synced {
            // Stepped through the shared core (`knob_control_ui`): the knob
            // glides, the param gets whole divisions.
            knob_control_ui(
                ui,
                id,
                division_control,
                KnobSize::L,
                KnobFormat::StepLabels(&DIVISION_LABELS),
            );
            let idx = (division_control.value.get() as usize).min(DIVISION_LABELS.len() - 1);
            DIVISION_LABELS[idx].to_string()
        } else {
            let before = time_control.value.get();
            let mut v = before;
            let resp = knob_ui(
                ui,
                id,
                &mut v,
                time_control.min(),
                time_control.max(),
                KnobSize::L,
                time_control.default(),
                KnobFormat::Raw {
                    decimals: 0,
                    suffix: " ms",
                },
                Some(egui::Color32::BLACK),
                Some(ui.visuals().selection.bg_fill),
            );
            commit_control_edit(time_control, &resp, before, v);
            format!("{v:.0} ms")
        };
        ui.label(egui::RichText::new(value_text).small());
    });
}

/// Ping-Pong under the "Feedback" title: a single toggle via
/// `pill_button_sized` at its own wider width, since "Ping-Pong" doesn't
/// fit `PILL_WIDTH`.
const PING_PONG_PILL_WIDTH: f32 = 64.0;

/// `min_height`: forced to the Time pane's height.
fn draw_feedback_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    min_height: f32,
) -> egui::Rect {
    styled_pane(ui, min_height, None, |ui| {
        ui.vertical(|ui| {
            pane_title(ui, "Feedback");
            if let Some(ctrl) = find(c, "Ping-Pong") {
                let on = ctrl.value.get() >= 0.5;
                if pill_button_sized(ui, "Ping-Pong", on, PING_PONG_PILL_WIDTH).clicked() {
                    crate::parameters::apply_user_edit(ctrl, if on { 0.0 } else { 1.0 });
                }
            }
            ui.horizontal(|ui| {
                if let Some(ctrl) = find(c, "Feedback L") {
                    labeled_knob_control_sized(
                        ui,
                        "L",
                        (salt, "fb_l"),
                        ctrl,
                        KnobSize::L,
                        percent_format(),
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
                        percent_format(),
                        FEEDBACK_KNOB_WIDTH_FACTOR,
                    );
                }
            });
        });
    })
    .0
}

/// High Cut above Low Cut. `min_height`: forced to the Feedback pane's
/// height.
fn draw_filter_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    min_height: f32,
) -> egui::Rect {
    styled_pane(ui, min_height, None, |ui| {
        ui.vertical(|ui| {
            pane_title(ui, "Filter");
            if let Some(ctrl) = find(c, "High Cut") {
                labeled_knob_control_sized(
                    ui,
                    "High Cut",
                    (salt, "highcut"),
                    ctrl,
                    KnobSize::M,
                    KnobFormat::Frequency,
                    FILTER_KNOB_WIDTH_FACTOR,
                );
            }
            if let Some(ctrl) = find(c, "Low Cut") {
                labeled_knob_control_sized(
                    ui,
                    "Low Cut",
                    (salt, "lowcut"),
                    ctrl,
                    KnobSize::M,
                    KnobFormat::Frequency,
                    FILTER_KNOB_WIDTH_FACTOR,
                );
            }
        });
    })
    .0
}

/// `width`/`min_height`: Time+Feedback's combined width and Character's
/// natural height.
fn draw_character_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    min_height: f32,
    width: f32,
) {
    styled_pane(ui, min_height, Some(width), |ui| {
        character_contents(ui, c, salt)
    });
}

/// Split out so the height probe measures this exact content.
fn character_contents(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    ui.vertical(|ui| {
        pane_title(ui, "Character");
        // A 2x2 grid: "Mod Depth" alone needs a ~76px column.
        ui.horizontal(|ui| {
            if let Some(ctrl) = find(c, "Drive") {
                labeled_knob_control_sized(
                    ui,
                    "Drive",
                    (salt, "drive"),
                    ctrl,
                    KnobSize::M,
                    percent_format(),
                    CHARACTER_KNOB_WIDTH_FACTOR,
                );
            }
            if let Some(ctrl) = find(c, "Diffusion") {
                labeled_knob_control_sized(
                    ui,
                    "Diffusion",
                    (salt, "diffusion"),
                    ctrl,
                    KnobSize::M,
                    percent_format(),
                    CHARACTER_KNOB_WIDTH_FACTOR,
                );
            }
        });
        ui.horizontal(|ui| {
            if let Some(ctrl) = find(c, "Mod Rate") {
                labeled_knob_control_sized(
                    ui,
                    "Mod Rate",
                    (salt, "modrate"),
                    ctrl,
                    KnobSize::M,
                    KnobFormat::Raw {
                        decimals: 2,
                        suffix: " Hz",
                    },
                    CHARACTER_KNOB_WIDTH_FACTOR,
                );
            }
            if let Some(ctrl) = find(c, "Mod Depth") {
                labeled_knob_control_sized(
                    ui,
                    "Mod Depth",
                    (salt, "moddepth"),
                    ctrl,
                    KnobSize::M,
                    percent_format(),
                    CHARACTER_KNOB_WIDTH_FACTOR,
                );
            }
        });
    });
}

/// `width`/`min_height`: Filter's width and Character's height.
fn draw_output_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    min_height: f32,
    width: f32,
) {
    styled_pane(ui, min_height, Some(width), |ui| {
        ui.vertical(|ui| {
            pane_title(ui, "Output");
            if let Some(ctrl) = find(c, "Mix") {
                // Center the knob column within the pane's wider width; the
                // title stays left-aligned.
                ui.with_layout(egui::Layout::top_down(egui::Align::Center), |ui| {
                    labeled_knob_control_sized(
                        ui,
                        "Mix",
                        (salt, "mix"),
                        ctrl,
                        KnobSize::L,
                        percent_format(),
                        1.0,
                    );
                });
            }
        });
    });
}

/// One control per name this panel looks up, with the plugin's ranges
/// and defaults; the fixture for `measure_panel_size` and the tests.
fn probe_controls() -> Vec<effects::EffectControl> {
    [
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
    ]
    .into_iter()
    .map(|(name, min, max, default)| {
        effects::EffectControl::new(
            name.to_string(),
            Arc::new(crate::atomic_value::AtomicF32::new(default)),
            min,
            max,
            default,
        )
    })
    .collect()
}

/// A small pad on the measured size: egui's float slack could otherwise
/// leave the window a fraction short and trigger scrollbars.
const MEASURED_SIZE_SAFETY_MARGIN: f32 = 4.0;

/// The panel's non-linear knobs by param name, for
/// `effects_ui::panel_knob_formats`; must match the knobs drawn above
/// (`tapered_knobs_match_the_panel` checks it).
pub(crate) fn tapered_knob_format(name: &str) -> Option<KnobFormat> {
    matches!(name, "High Cut" | "Low Cut").then_some(KnobFormat::Frequency)
}

/// This panel's real content size, laid out once headlessly against
/// `probe_controls` and cached; the effect editor's default size.
pub(crate) fn measure_panel_size() -> egui::Vec2 {
    static MEASURED: std::sync::OnceLock<egui::Vec2> = std::sync::OnceLock::new();
    *MEASURED.get_or_init(|| {
        let controls = probe_controls();
        let ctx = egui::Context::default();
        let mut size = egui::Vec2::ZERO;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                size = draw_panel_contents(ui, &controls, 1);
            });
        });
        size + egui::Vec2::splat(MEASURED_SIZE_SAFETY_MARGIN)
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
    type PaneFn = fn(&mut egui::Ui, &[effects::EffectControl], usize) -> egui::Rect;

    fn width_in_ultra_wide_row(draw: impl FnOnce(&mut egui::Ui)) -> f32 {
        let ctx = egui::Context::default();
        let mut width = 0.0_f32;
        let mut draw = Some(draw);
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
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
        let panes: [(&str, PaneFn); 1] = [("Time", draw_time_pane)];
        for (name, draw) in panes {
            let width = width_in_ultra_wide_row(|ui| {
                draw(ui, &controls, 1);
            });
            assert!(width < 300.0, "{name} pane ballooned to {width}px in an ultra-wide row instead of sizing to its own content");
        }
        // Feedback and Filter take an extra `min_height`, tested with an
        // arbitrary value.
        let feedback_width = width_in_ultra_wide_row(|ui| {
            draw_feedback_pane(ui, &controls, 1, 0.0);
        });
        assert!(feedback_width < 300.0, "Feedback pane ballooned to {feedback_width}px in an ultra-wide row instead of sizing to its own content");
        let filter_width = width_in_ultra_wide_row(|ui| {
            draw_filter_pane(ui, &controls, 1, 0.0);
        });
        assert!(filter_width < 300.0, "Filter pane ballooned to {filter_width}px in an ultra-wide row instead of sizing to its own content");
        // Character/Output take a `fixed_width`; `styled_pane` must report
        // exactly that, not the row's 3000px.
        for (name, min_height, pane_width) in [("Character", 0.0, 100.0), ("Output", 0.0, 100.0)] {
            let width = width_in_ultra_wide_row(|ui| {
                if name == "Character" {
                    draw_character_pane(ui, &controls, 1, min_height, pane_width);
                } else {
                    draw_output_pane(ui, &controls, 1, min_height, pane_width);
                }
            });
            assert!(width < 300.0, "{name} pane ballooned to {width}px in an ultra-wide row instead of sizing to its given fixed width");
        }
    }

    /// Feedback and Filter must be exactly as high as Time; reproduces
    /// the probe-then-force sequence.
    #[test]
    fn feedback_and_filter_panes_are_forced_to_times_own_height() {
        let controls = delay_controls();
        let ctx = egui::Context::default();
        let (mut time_h, mut feedback_h, mut filter_h) = (0.0_f32, 0.0_f32, 0.0_f32);
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let time_rect = draw_time_pane(ui, &controls, 1);
                let feedback_rect = draw_feedback_pane(ui, &controls, 2, time_rect.height());
                let filter_rect = draw_filter_pane(ui, &controls, 3, feedback_rect.height());
                time_h = time_rect.height();
                feedback_h = feedback_rect.height();
                filter_h = filter_rect.height();
            });
        });
        assert_eq!(
            feedback_h, time_h,
            "Feedback pane should be forced to exactly Time's own height"
        );
        assert_eq!(
            filter_h, time_h,
            "Filter pane should be forced to exactly Time's own height (via Feedback)"
        );
    }

    /// `row_two_widths` against representative widths, plus the algebra
    /// that lands Output's left edge on Filter's.
    #[test]
    fn row_two_widths_align_character_and_output_under_row_one() {
        let (time_width, feedback_width, filter_width) = (120.0_f32, 80.0_f32, 60.0_f32);
        let (character_width, output_width) =
            row_two_widths(time_width, feedback_width, filter_width);
        assert_eq!(
            character_width,
            time_width + feedback_width + ROW_GAP,
            "Character should span Time+Feedback's own combined width"
        );
        assert_eq!(
            output_width, filter_width,
            "Output should take Filter's own width so it aligns directly under it"
        );
        let row2_second_pane_start = character_width + ROW_GAP;
        let row1_third_pane_start = time_width + ROW_GAP + feedback_width + ROW_GAP;
        assert_eq!(
            row2_second_pane_start, row1_third_pane_start,
            "Output's own left edge must land exactly on Filter's own left edge"
        );
    }

    /// The knob's raw position survives unrounded mid-drag while the
    /// plugin-facing `Div L` still snaps (rounded down, see
    /// `widgets::knob_control_ui`).
    #[test]
    fn time_knob_keeps_a_continuous_raw_position_while_snapping_the_plugin_value() {
        let controls = probe_controls();
        let div_l = find(&controls, "Div L").unwrap();
        div_l.value.set(3.0);
        let ctx = egui::Context::default();
        let id = egui::Id::new(1);
        let raw_id = id.with("stepped_raw");
        ctx.memory_mut(|m| m.data.insert_temp(raw_id, 3.5_f32));
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                time_knob(
                    ui,
                    "Time L",
                    1,
                    find(&controls, "Time L").unwrap(),
                    div_l,
                    true,
                );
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
            let ctx = egui::Context::default();
            let _ = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    time_knob(
                        ui,
                        "Time L",
                        1,
                        find(&controls, "Time L").unwrap(),
                        div_l,
                        true,
                    );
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
}
