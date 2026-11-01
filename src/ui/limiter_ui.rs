//! The Limiter's dedicated editor panel, the same shape as `gate_ui`;
//! params are looked up by name, with no Attack/Ratio knobs (fixed in
//! the plugin). LUFS metering is the one panel-specific piece: real
//! BS.1770 K-weighting (`metering`) over the most recent tapped
//! post-processing audio, drawn as a scrolling chart.

use std::collections::VecDeque;
use std::sync::Arc;

use eframe::egui;

use super::panel_probe::{probe_controls_from, probe_effect_slot};
use super::widgets::{db_format, ms_format, ms_time_format, KnobFormat, PERCENT_FORMAT};
use super::widgets::{
    dynamics_knob as knob, dynamics_top_row, measure_dynamics_panel, titled_pane, toggle_pill,
    DynamicsGraph, LevelDot, DYNAMICS_METER_SIZE, PANEL_ROW_GAP, PILL_WIDTH,
};
use crate::effects;
use crate::effects::find_control as find;
use crate::theme;
use dynamics_core::GainMode;

const GRAPH_SIZE: egui::Vec2 = egui::vec2(190.0, 150.0);
const LUFS_SIZE: egui::Vec2 = egui::vec2(150.0, 150.0);
const GRAPH_DB_RANGE: std::ops::RangeInclusive<f32> = -40.0..=0.0;
/// Mirrors the plugin's `FIXED_RATIO` (a cdylib can't be imported); only
/// draws the curve's shape.
const FIXED_RATIO: f32 = 1000.0;
/// How much reduction reads as "full" on the gain-reduction meter.
const METER_MAX_DB: f32 = 24.0;
/// Per-frame LUFS readings the chart keeps: a few seconds at a typical
/// frame rate, a trend rather than a precision timebase.
const LUFS_HISTORY_LEN: usize = 240;
const LUFS_DISPLAY_RANGE: std::ops::RangeInclusive<f32> = -40.0..=0.0;

pub(crate) fn draw_panel(
    ui: &mut egui::Ui,
    slot: &Arc<effects::EffectSlot>,
    sample_rate: u32,
) -> egui::Vec2 {
    let c = &slot.controls;
    let salt = Arc::as_ptr(slot) as usize;
    ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);

    // No user-facing Ratio: the graph's ratio is fixed, its handle (still
    // drawn for consistency) can't move.
    let graph = match (find(c, "Ceiling"), find(c, "Knee")) {
        (Some(ceiling), Some(knee)) => Some(DynamicsGraph {
            mode: GainMode::Compress,
            threshold: ceiling,
            ratio: None,
            fixed_ratio: FIXED_RATIO,
            ratio_is_amount: false,
            knee_db: knee.value.get(),
            size: GRAPH_SIZE,
            db_range: GRAPH_DB_RANGE,
            meter_max_db: METER_MAX_DB,
            level_dot: LevelDot::Off,
            gain_floor_db: None,
            close_below_db: None,
            show_makeup: false,
        }),
        _ => None,
    };
    dynamics_top_row(ui, slot, salt, graph, |ui| {
        draw_lufs_meter(ui, slot, salt, sample_rate)
    });
    ui.horizontal(|ui| {
        draw_shape_pane(ui, c, salt);
        draw_release_pane(ui, c, salt);
        draw_detection_pane(ui, c, salt);
        draw_output_pane(ui, c, salt);
    })
    .response
    .rect
    .size()
}

/// The most recent tapped post-processing audio as one momentary LUFS
/// reading; `None` with no tap or nothing captured yet.
fn current_lufs(tap: &effects::SpectrumTap, sample_rate: u32) -> Option<f32> {
    let mut post = vec![0.0f32; 8192];
    let n = tap.copy_latest_post(&mut post);
    if n == 0 {
        return None;
    }
    let mut weighting = crate::metering::KWeighting::new(sample_rate as f32);
    Some(crate::metering::lufs_momentary(&post[..n], &mut weighting))
}

fn draw_lufs_meter(
    ui: &mut egui::Ui,
    slot: &Arc<effects::EffectSlot>,
    salt: usize,
    sample_rate: u32,
) {
    let reading = slot
        .spectrum_tap
        .as_ref()
        .and_then(|tap| current_lufs(tap, sample_rate));

    let id = egui::Id::new((salt, "lufs_history"));
    if let Some(lufs) = reading {
        ui.memory_mut(|m| {
            let history = m
                .data
                .get_temp_mut_or_insert_with::<VecDeque<f32>>(id, VecDeque::new);
            history.push_back(lufs);
            if history.len() > LUFS_HISTORY_LEN {
                history.pop_front();
            }
        });
    }
    let history: VecDeque<f32> = ui.memory(|m| m.data.get_temp(id)).unwrap_or_default();

    ui.vertical(|ui| {
        ui.label("LUFS (momentary)");
        let (rect, _response) = ui.allocate_exact_size(LUFS_SIZE, egui::Sense::hover());
        let visuals = ui.visuals();
        let bg_color = visuals.extreme_bg_color;
        let border_color = visuals.widgets.noninteractive.bg_stroke.color;
        let text_color = visuals.strong_text_color();
        ui.painter().rect_filled(rect, 2.0, bg_color);
        ui.painter()
            .rect_stroke(rect, 2.0, egui::Stroke::new(1.0_f32, border_color));

        let lo = *LUFS_DISPLAY_RANGE.start();
        let hi = *LUFS_DISPLAY_RANGE.end();
        if history.len() >= 2 {
            let points: Vec<egui::Pos2> = history
                .iter()
                .enumerate()
                .map(|(i, &db)| {
                    let x = rect.left() + rect.width() * i as f32 / (LUFS_HISTORY_LEN - 1) as f32;
                    let y = rect.bottom() - ((db.clamp(lo, hi) - lo) / (hi - lo)) * rect.height();
                    egui::pos2(x, y)
                })
                .collect();
            ui.painter().add(egui::Shape::line(
                points,
                egui::Stroke::new(1.5_f32, theme::palette().active_note),
            ));
        }
        let latest = history.back().copied();
        let text = match latest {
            Some(db) if db.is_finite() => format!("{db:.1} LUFS"),
            _ => "-inf LUFS".to_string(),
        };
        ui.painter().text(
            rect.center_top() + egui::vec2(0.0, 2.0),
            egui::Align2::CENTER_TOP,
            text,
            egui::FontId::proportional(11.0),
            text_color,
        );
    });
}

fn draw_shape_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    titled_pane(ui, "Ceiling", 0.0, None, |ui| {
        ui.horizontal(|ui| {
            let ceiling = db_format(2);
            knob(ui, c, salt, "Ceiling", "Ceiling", ceiling, 2.6);
            let knee = db_format(1);
            knob(ui, c, salt, "Knee", "Knee", knee, 2.0);
        });
    });
}

fn draw_release_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    titled_pane(ui, "Release", 0.0, None, |ui| {
        if let Some(ctrl) = find(c, "Auto Release") {
            toggle_pill(ui, ctrl, "Auto", PILL_WIDTH).on_hover_text(
                "Program-dependent release, adapting to transient vs. sustained material",
            );
        }
        ui.horizontal(|ui| {
            knob(ui, c, salt, "Release", "Release", RELEASE_FORMAT, 2.4);
            knob(ui, c, salt, "Lookahead", "L.Ahead", ms_format(1), 2.2);
        });
    });
}

fn draw_detection_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    titled_pane(ui, "Detection", 0.0, None, |ui| {
        ui.horizontal(|ui| {
            if let Some(ctrl) = find(c, "True Peak") {
                toggle_pill(ui, ctrl, "TP", PILL_WIDTH).on_hover_text(
                    "True Peak (inter-sample) detection — costs a little CPU, catches overs a \
                     sample-peak reading would miss",
                );
            }
            if let Some(ctrl) = find(c, "Delta Monitor") {
                toggle_pill(ui, ctrl, "Δ", PILL_WIDTH)
                    .on_hover_text("Delta Monitor — listen to only what's being removed");
            }
        });
        knob(ui, c, salt, "Stereo Link", "Link", PERCENT_FORMAT, 2.2);
    });
}

fn draw_output_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], _salt: usize) {
    titled_pane(ui, "Dither", 0.0, None, |ui| {
        if let Some(ctrl) = find(c, "Dither") {
            toggle_pill(ui, ctrl, "On", PILL_WIDTH).on_hover_text(
                "TPDF dither, added just before output — relevant right before a final \
                 bit-depth-reducing export",
            );
        }
        if let Some(ctrl) = find(c, "Dither Bit Depth") {
            let label = if ctrl.value.get() >= 0.5 {
                "24-bit"
            } else {
                "16-bit"
            };
            toggle_pill(ui, ctrl, label, PILL_WIDTH)
                .on_hover_text("Target bit depth the dither noise is shaped for");
        }
    });
}

/// The panel's non-linear knobs by param name, for
/// `effects_ui::panel_knob_formats`; must match the knobs drawn above.
pub(crate) fn tapered_knob_format(name: &str) -> Option<KnobFormat> {
    (name == "Release").then_some(RELEASE_FORMAT)
}

// Min matches the plugin's range (`probe_controls`).
const RELEASE_FORMAT: KnobFormat = ms_time_format(0, 1.0);

pub(crate) fn measure_panel_size() -> egui::Vec2 {
    static MEASURED: std::sync::OnceLock<egui::Vec2> = std::sync::OnceLock::new();
    let top_row_width = GRAPH_SIZE.x + DYNAMICS_METER_SIZE.x + LUFS_SIZE.x;
    measure_dynamics_panel(&MEASURED, top_row_width, |ui| {
        draw_panel(ui, &probe_effect_slot("Limiter", probe_controls()), 48_000)
    })
}

pub(crate) fn probe_controls() -> Vec<effects::EffectControl> {
    probe_controls_from([
        ("Ceiling", -3.0, 0.0, -0.3),
        ("Release", 1.0, 2000.0, 100.0),
        ("Auto Release", 0.0, 1.0, 0.0),
        ("Lookahead", 0.0, 10.0, 3.0),
        ("True Peak", 0.0, 1.0, 1.0),
        ("Stereo Link", 0.0, 100.0, 100.0),
        ("Knee", 0.0, 12.0, 1.0),
        ("Delta Monitor", 0.0, 1.0, 0.0),
        ("Dither", 0.0, 1.0, 0.0),
        ("Dither Bit Depth", 0.0, 1.0, 0.0),
    ])
}

#[cfg(test)]
mod heading_tests {
    use super::*;

    #[test]
    fn every_pill_is_borderless() {
        let slot = probe_effect_slot("Limiter", probe_controls());
        crate::ui::panel_probe::assert_pills_are_borderless(5, |ui| {
            draw_panel(ui, &slot, 48_000);
        });
    }

    #[test]
    fn every_heading_rule_fits_inside_its_pane() {
        let slot = probe_effect_slot("Limiter", probe_controls());
        let rules = crate::ui::panel_probe::heading_rules_in(None, |ui| {
            draw_panel(ui, &slot, 48_000);
        });
        assert_eq!(rules, 4);
    }
}

#[cfg(test)]
mod probe_vs_plugin_tests {
    /// `probe_controls` mirrors the real plugin's params.
    #[test]
    fn the_probe_matches_the_bundled_plugin() {
        super::super::panel_probe::assert_probe_matches_bundled_plugin(
            "Slim Limiter",
            &super::probe_controls(),
        );
    }
}

#[cfg(test)]
mod taper_tests {
    use super::*;

    #[test]
    fn tapered_knobs_match_the_panel() {
        let slot = probe_effect_slot("Limiter", probe_controls());
        crate::ui::effects_ui::assert_drawn_tapers_match_panel_formats(
            crate::BUNDLED_LIMITER_ID,
            false,
            &slot.controls,
            |ui| {
                draw_panel(ui, &slot, 48_000);
            },
        );
    }
}
