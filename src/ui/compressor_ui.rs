//! Slim Compressor's own dedicated editor panel — same "plugin-id
//! dispatch, shared widgets from `ui/widgets/`, house visual
//! language" shape as `ui/gate_ui.rs`; see that file's own top-of-file
//! doc comment for the reasoning this one doesn't repeat. Its params
//! (`plugins/slimphonic_compressor/src/lib.rs`'s own `PARAM_*`
//! constants) looked up by name.
//!
//! Top row: the transfer curve (as wide as the Compress pane under it),
//! then the waveform overlay to the right edge (input and output aligned
//! through the plugin's latency, its gain in the accent over them, fifteen
//! times the Gate's window); no gain-reduction meter, the overlay's gain
//! line shows the reduction. Panes, all
//! as tall as the Envelope pane with their knobs on its floor: Compress,
//! Envelope, Sidechain (inactive until the wrapper's dropdown
//! names a sidechain source; the plugin follows that choice through its
//! hidden "Sidechain" param, `effects::SIDECHAIN_FOLLOWS_SOURCE_PARAM`),
//! Output (the Output gain, labelled Gain, then Mix).

use std::sync::Arc;

use eframe::egui;

use super::panel_probe::{probe_controls_from, probe_effect_slot, PerScale};
use super::widgets::{db_format, ms_time_format, PERCENT_FORMAT};
use super::widgets::{
    dynamics_graph, dynamics_knob as knob, dynamics_top_row_with, label_knob_row,
    label_knob_row_width, measure_dynamics_panel, on_floor, pane_probe, titled_pane,
    titled_pane_in_state, titled_pane_inner_width, toggle_pill, DynamicsGraph, KnobFormat,
    KnobSize, LevelDot, WaveformOverlay, WidgetState, DYNAMICS_TOP_ROW_HEIGHT, PANEL_ROW_GAP,
    PUSH_TO_FLOOR_SLACK,
};
use crate::effects;
use crate::effects::find_control as find;
use crate::texts;
use dynamics_core::{amount_to_ratio, GainMode};

/// The Compressor's own reasonable dB span for the transfer-curve
/// graph's x/y axes — Threshold's own range is -60..0.
const GRAPH_DB_RANGE: std::ops::RangeInclusive<f32> = -60.0..=0.0;
/// The Knee the graph draws when the plugin lacks the param.
const DEFAULT_KNEE_DB: f32 = 12.0;

/// The overlay: input and output levels with the gain over them, slow.
const OVERLAY: WaveformOverlay = WaveformOverlay::LEVELS;

/// The sidechain high-pass switch: its param name and pill label.
const IGNORE_BASS_LABEL: &str = "Ignore Bass";
/// The high-pass frequency's param name and its row's label.
const BASS_FREQ_PARAM: &str = "Bass Freq";
const BASS_FREQ_LABEL: &str = "Bass freq";
/// Envelope's rows: (param, label, format).
const ENVELOPE_ROWS: [(&str, KnobFormat); 2] =
    [("Attack", ATTACK_FORMAT), ("Release", RELEASE_FORMAT)];
const ENVELOPE_KNOB: KnobSize = KnobSize::M;
const BASS_FREQ_KNOB: KnobSize = KnobSize::S;
/// Salt offset for the in-frame probes that measure a whole pane
/// (StyleGuide section 3).
const PROBE_SALT: usize = 0x5a17_c0de;

const ATTACK_FORMAT: KnobFormat = ms_time_format(1, 0.1);
const RELEASE_FORMAT: KnobFormat = ms_time_format(0, 20.0);
/// Amount with the ratio it amounts to, as the plugin's own text reads.
const AMOUNT_FORMAT: KnobFormat = KnobFormat::Mapped {
    show: |v| format!("{v:.0} % ~{:.1}:1", amount_to_ratio(v / 100.0)),
    number: |v| format!("{v:.0}"),
    from_number: |v| v,
};

/// The transfer-curve graph's size: the Compress pane's width (measured
/// on the probe controls, never the live ones: StyleGuide section 14),
/// the top row's height.
fn graph_size(ui: &mut egui::Ui, salt: usize) -> egui::Vec2 {
    let mut probe = pane_probe(ui);
    let controls = probe_controls();
    let width =
        draw_compress_pane(&mut probe, &controls, salt.wrapping_add(PROBE_SALT), 0.0).width();
    egui::vec2(width, DYNAMICS_TOP_ROW_HEIGHT)
}

/// Every lower pane's height: the Envelope pane's own (measured on the
/// probe controls), plus the room `push_to_floor` leaves under a floor
/// row, so the Envelope's rows sit on that floor like every other pane's.
fn lower_pane_height(ui: &mut egui::Ui, salt: usize) -> f32 {
    let mut probe = pane_probe(ui);
    let controls = probe_controls();
    draw_envelope_pane(&mut probe, &controls, salt.wrapping_add(PROBE_SALT), 0.0).height()
        + PUSH_TO_FLOOR_SLACK
}

pub(crate) fn draw_panel(ui: &mut egui::Ui, slot: &Arc<effects::EffectSlot>) -> egui::Vec2 {
    let c = &slot.controls;
    let salt = Arc::as_ptr(slot) as usize;
    ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);

    let graph = compressor_graph(c, graph_size(ui, salt), true);
    dynamics_top_row_with(ui, slot, salt, graph, OVERLAY, |_| {});
    let has_source = slot.sidechain_source().is_some();
    ui.horizontal(|ui| draw_lower_panes(ui, c, salt, has_source))
        .response
        .rect
        .size()
}

/// The transfer curve of the panel and of the slot's face, at `size`.
fn compressor_graph(
    c: &[effects::EffectControl],
    size: egui::Vec2,
    show_makeup: bool,
) -> Option<DynamicsGraph<'_>> {
    let (threshold, amount) = (find(c, "Threshold")?, find(c, "Amount")?);
    Some(DynamicsGraph {
        mode: GainMode::Compress,
        threshold,
        ratio: Some(amount),
        ratio_is_amount: true,
        fixed_ratio: 1.0,
        knee_db: find(c, "Knee").map_or(DEFAULT_KNEE_DB, |k| k.shown_value()),
        size,
        db_range: GRAPH_DB_RANGE,
        level_dot: LevelDot::OnCurve,
        gain_floor_db: None,
        close_below_db: None,
        show_makeup,
    })
}

/// The face's curve is the panel's, drawn this small (a square, in points).
const FACE_GRAPH_SIDE: f32 = 62.0;
/// The face's knobs: param, label, format (the panel's own).
const FACE_KNOBS: [(&str, &str, KnobFormat); 4] = [
    ("Amount", "AMT", AMOUNT_FORMAT),
    ("Attack", "ATK", ATTACK_FORMAT),
    ("Release", "REL", RELEASE_FORMAT),
    ("Output", "OUT", db_format(1)),
];

/// The slot's embedded face in the effects pane, inside its pane's content: the panel's
/// transfer curve (handles and level dot included) and four of its knobs, labelled small and
/// without values (Mix is the header's knob).
pub(crate) fn draw_face(ui: &mut egui::Ui, slot: &Arc<effects::EffectSlot>) {
    let c = &slot.controls;
    let salt = Arc::as_ptr(slot) as usize;
    ui.horizontal_top(|ui| {
        // Known: above a threshold of about -12 dB the two handles crowd, the 14 px hit
        // radius being absolute.
        let side = egui::Vec2::splat(FACE_GRAPH_SIDE);
        if let Some(graph) = compressor_graph(c, side, false) {
            dynamics_graph(ui, slot, salt, &graph);
        }
        ui.vertical(|ui| {
            ui.style_mut().override_font_id = Some(crate::fonts::small_font());
            let width = ui.available_width();
            for (name, label, format) in FACE_KNOBS {
                if let Some(control) = find(c, name) {
                    let id = (salt, "face", name);
                    label_knob_row(ui, label, id, control, KnobSize::M, format, width);
                }
            }
        });
    });
}

/// The four panes, all as tall as the Envelope pane; returns their rects,
/// left to right.
fn draw_lower_panes(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    has_source: bool,
) -> [egui::Rect; 4] {
    let height = lower_pane_height(ui, salt);
    [
        draw_compress_pane(ui, c, salt, height),
        draw_envelope_pane(ui, c, salt, height),
        draw_sidechain_pane(ui, c, salt, has_source, height),
        draw_output_pane(ui, c, salt, height),
    ]
}

/// Each pane is `height` tall (`0.0`: its content's height). Returns the
/// pane's rect.
fn draw_compress_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    height: f32,
) -> egui::Rect {
    titled_pane(ui, "Compress", height, None, |ui| {
        on_floor(ui, salt, |ui, salt| {
            ui.horizontal(|ui| {
                knob(ui, c, salt, "Threshold", "Thres", db_format(1), 2.0);
                knob(ui, c, salt, "Amount", "Amount", AMOUNT_FORMAT, 2.4);
                knob(ui, c, salt, "Knee", "Knee", db_format(1), 2.0);
            });
        });
    })
    .0
}

fn draw_envelope_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    height: f32,
) -> egui::Rect {
    let labels = ENVELOPE_ROWS.map(|(name, _)| name);
    let width = titled_pane_inner_width(
        ui,
        "Envelope",
        label_knob_row_width(ui, &labels, ENVELOPE_KNOB),
    );
    titled_pane(ui, "Envelope", height, None, |ui| {
        on_floor(ui, salt, |ui, salt| {
            ui.vertical(|ui| {
                for (name, format) in ENVELOPE_ROWS {
                    if let Some(control) = find(c, name) {
                        label_knob_row(
                            ui,
                            name,
                            (salt, name),
                            control,
                            ENVELOPE_KNOB,
                            format,
                            width,
                        );
                    }
                }
            });
        });
    })
    .0
}

/// Ignore Bass at the top, and on the floor the Bass freq row while it
/// is on (its room kept while off, so the panel never changes size).
/// Inactive without a sidechain source (`WidgetState`: greyed like a
/// bypassed effect slot, heading included, and inert).
fn draw_sidechain_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    has_source: bool,
    height: f32,
) -> egui::Rect {
    let width = titled_pane_inner_width(
        ui,
        "Sidechain",
        label_knob_row_width(ui, &[IGNORE_BASS_LABEL, BASS_FREQ_LABEL], BASS_FREQ_KNOB),
    );
    let state = WidgetState::active_if(has_source);
    titled_pane_in_state(ui, "Sidechain", state, height, None, |ui| {
        let ignore_bass = find(c, IGNORE_BASS_LABEL);
        if let Some(ctrl) = ignore_bass {
            toggle_pill(ui, ctrl, IGNORE_BASS_LABEL, width)
                .on_hover_text(texts::text("compressor.ignore_bass"));
        }
        let on = ignore_bass.is_some_and(|ctrl| ctrl.value.get() >= 0.5);
        on_floor(ui, salt, |ui, salt| {
            match find(c, BASS_FREQ_PARAM).filter(|_| on) {
                Some(control) => {
                    label_knob_row(
                        ui,
                        BASS_FREQ_LABEL,
                        (salt, BASS_FREQ_PARAM),
                        control,
                        BASS_FREQ_KNOB,
                        KnobFormat::Frequency,
                        width,
                    );
                }
                None => {
                    ui.allocate_exact_size(
                        egui::vec2(width, BASS_FREQ_KNOB.px()),
                        egui::Sense::hover(),
                    );
                }
            }
        });
    })
    .0
}

fn draw_output_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    height: f32,
) -> egui::Rect {
    titled_pane(ui, "Output", height, None, |ui| {
        on_floor(ui, salt, |ui, salt| {
            ui.horizontal(|ui| {
                knob(ui, c, salt, "Output", "Gain", db_format(1), 2.0);
                knob(ui, c, salt, "Mix", "Mix", PERCENT_FORMAT, 2.0);
            });
        });
    })
    .0
}

/// The panel's non-linear knobs by param name, for
/// `effects_ui::panel_knob_formats`; must match the knobs drawn above
/// (`tapered_knobs_match_the_panel` checks it).
pub(crate) fn tapered_knob_format(name: &str) -> Option<KnobFormat> {
    match name {
        "Attack" => Some(ATTACK_FORMAT),
        "Release" => Some(RELEASE_FORMAT),
        BASS_FREQ_PARAM => Some(KnobFormat::Frequency),
        _ => None,
    }
}

pub(crate) fn measure_panel_size() -> egui::Vec2 {
    static MEASURED: PerScale<egui::Vec2> = PerScale::new();
    measure_dynamics_panel(&MEASURED, 0.0, |ui| {
        let top_row = graph_size(ui, 0).x;
        let lower = draw_panel(ui, &probe_effect_slot("Compressor", probe_controls()));
        egui::vec2(lower.x.max(top_row), lower.y)
    })
}

pub(crate) fn probe_controls() -> Vec<effects::EffectControl> {
    probe_controls_from([
        ("Threshold", -60.0, 0.0, -20.0),
        ("Amount", 0.0, 100.0, 50.0),
        ("Knee", 0.0, 24.0, 12.0),
        ("Attack", 0.1, 100.0, 10.0),
        ("Release", 20.0, 2000.0, 150.0),
        ("Mix", 0.0, 100.0, 100.0),
        (IGNORE_BASS_LABEL, 0.0, 1.0, 0.0),
        (BASS_FREQ_PARAM, 40.0, 400.0, 120.0),
        (effects::SIDECHAIN_FOLLOWS_SOURCE_PARAM, 0.0, 1.0, 0.0),
        ("Output", -24.0, 24.0, 0.0),
    ])
}

#[cfg(test)]
mod taper_tests {
    use super::*;

    #[test]
    fn tapered_knobs_match_the_panel() {
        let slot = probe_effect_slot("Compressor", probe_controls());
        crate::ui::effects_ui::assert_drawn_tapers_match_panel_formats(
            crate::BUNDLED_COMPRESSOR_ID,
            false,
            &slot.controls,
            |ui| {
                draw_panel(ui, &slot);
            },
        );
    }

    #[test]
    fn every_heading_rule_fits_inside_its_pane() {
        let slot = probe_effect_slot("Compressor", probe_controls());
        // With a source, so the Sidechain pane is drawn in full colour.
        slot.set_live(crate::effects::SlotInput::Sidechain, Some(1));
        let rules = crate::ui::panel_probe::heading_rules_in(None, |ui| {
            draw_panel(ui, &slot);
        });
        assert_eq!(rules, 4);
    }
}

#[cfg(test)]
mod readout_tests {
    use super::*;
    use crate::ui::panel_probe::painted_shapes;
    use crate::ui::widgets::LEVEL_DOT_RADIUS;
    use dynamics_core::GainComputer;

    fn level_dots(shapes: &[egui::Shape]) -> Vec<egui::Pos2> {
        shapes
            .iter()
            .filter_map(|s| match s {
                egui::Shape::Circle(c) if c.radius == LEVEL_DOT_RADIUS => Some(c.center),
                _ => None,
            })
            .collect()
    }

    fn texts(shapes: &[egui::Shape]) -> Vec<String> {
        shapes
            .iter()
            .filter_map(|s| match s {
                egui::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_level_dot_rides_the_curve_and_the_makeup_reads_under_it() {
        let slot = probe_effect_slot("Compressor", probe_controls());
        slot.readouts.set_input_level_db(Some(-10.0));
        slot.readouts.set_makeup_db(Some(3.44));
        let shapes = painted_shapes(|ui| {
            draw_panel(ui, &slot);
        });
        // The graph's background: the one rect exactly the graph's size.
        let size = crate::ui::panel_probe::probe_frame(|ui| graph_size(ui, 0));
        let graph = shapes
            .iter()
            .find_map(|s| match s {
                egui::Shape::Rect(r) if (r.rect.size() - size).length() < 0.01 => Some(r.rect),
                _ => None,
            })
            .expect("the graph's background");
        let computer = GainComputer::new(
            GainMode::Compress,
            -20.0,
            amount_to_ratio(0.5),
            DEFAULT_KNEE_DB,
        );
        let (lo, hi) = (*GRAPH_DB_RANGE.start(), *GRAPH_DB_RANGE.end());
        let out_db = -10.0 + computer.gain_db(-10.0);
        let expected = egui::pos2(
            graph.left() + (-10.0 - lo) / (hi - lo) * graph.width(),
            graph.bottom() - (out_db - lo) / (hi - lo) * graph.height(),
        );
        let dots = level_dots(&shapes);
        assert_eq!(dots.len(), 1, "{dots:?}");
        assert!(
            (dots[0] - expected).length() < 0.5,
            "{:?} vs {expected:?}",
            dots[0]
        );
        assert!(texts(&shapes).iter().any(|t| t == "auto +3.4 dB"));
    }

    #[test]
    fn the_curve_follows_a_heard_threshold_and_falls_back_to_the_set_one() {
        use crate::atomic_value::{with_shown_block, LANE_ADJUST};
        let slot = probe_effect_slot("Compressor", probe_controls());
        slot.readouts.set_input_level_db(Some(-10.0));
        let threshold = find(&slot.controls, "Threshold").unwrap();
        threshold.heard.set_lanes(LANE_ADJUST);
        threshold.heard.stamp(&threshold.value, 10, -40.0);
        let size = crate::ui::panel_probe::probe_frame(|ui| graph_size(ui, 0));
        // The level dot's height on the curve for a threshold of `threshold_db`, as a fraction
        // of the graph's height.
        let dot_height = |block: u64| {
            let shapes = with_shown_block(block, || {
                painted_shapes(|ui| {
                    draw_panel(ui, &slot);
                })
            });
            let graph = shapes
                .iter()
                .find_map(|s| match s {
                    egui::Shape::Rect(r) if (r.rect.size() - size).length() < 0.01 => Some(r.rect),
                    _ => None,
                })
                .expect("the graph's background");
            (graph.bottom() - level_dots(&shapes)[0].y) / graph.height()
        };
        let expected = |threshold_db: f32| {
            let computer = GainComputer::new(
                GainMode::Compress,
                threshold_db,
                amount_to_ratio(0.5),
                DEFAULT_KNEE_DB,
            );
            let (lo, hi) = (*GRAPH_DB_RANGE.start(), *GRAPH_DB_RANGE.end());
            (-10.0 + computer.gain_db(-10.0) - lo) / (hi - lo)
        };
        assert!((dot_height(10) - expected(-40.0)).abs() < 0.005, "heard");
        assert!((dot_height(10_000) - expected(-20.0)).abs() < 0.005, "set");
    }

    #[test]
    fn without_a_reported_level_there_is_no_dot_and_the_makeup_reads_zero() {
        let slot = probe_effect_slot("Compressor", probe_controls());
        let shapes = painted_shapes(|ui| {
            draw_panel(ui, &slot);
        });
        assert!(level_dots(&shapes).is_empty());
        assert!(texts(&shapes).iter().any(|t| t == "auto 0.0 dB"));
    }

    #[test]
    fn a_level_below_the_graph_hides_the_dot() {
        let slot = probe_effect_slot("Compressor", probe_controls());
        slot.readouts.set_input_level_db(Some(-90.0));
        let shapes = painted_shapes(|ui| {
            draw_panel(ui, &slot);
        });
        assert!(level_dots(&shapes).is_empty());
    }

    #[test]
    fn a_level_above_the_graph_pins_the_dot_to_its_right_edge() {
        let slot = probe_effect_slot("Compressor", probe_controls());
        slot.readouts.set_input_level_db(Some(6.0));
        let shapes = painted_shapes(|ui| {
            draw_panel(ui, &slot);
        });
        let size = crate::ui::panel_probe::probe_frame(|ui| graph_size(ui, 0));
        let graph = shapes
            .iter()
            .find_map(|s| match s {
                egui::Shape::Rect(r) if (r.rect.size() - size).length() < 0.01 => Some(r.rect),
                _ => None,
            })
            .expect("the graph's background");
        let dots = level_dots(&shapes);
        assert_eq!(dots.len(), 1, "{dots:?}");
        assert!(
            (dots[0].x - graph.right()).abs() < 0.5,
            "{dots:?} vs {graph:?}"
        );
    }

    #[test]
    fn the_limiter_paints_a_dot_and_neither_it_nor_the_gate_a_makeup() {
        let slot = probe_effect_slot("Limiter", crate::ui::limiter_ui::probe_controls());
        slot.readouts.set_input_level_db(Some(-10.0));
        slot.readouts.set_makeup_db(Some(3.4));
        let shapes = painted_shapes(|ui| {
            crate::ui::limiter_ui::draw_panel(ui, &slot, 48_000);
        });
        assert_eq!(level_dots(&shapes).len(), 1);
        assert!(!texts(&shapes).iter().any(|t| t.starts_with("auto")));
        let slot = probe_effect_slot("Gate", crate::ui::gate_ui::probe_controls());
        slot.readouts.set_makeup_db(Some(3.4));
        let shapes = painted_shapes(|ui| {
            crate::ui::gate_ui::draw_panel(ui, &slot);
        });
        assert!(!texts(&shapes).iter().any(|t| t.starts_with("auto")));
    }

    /// The Gate's dot sits at the detector's level and the gain the gate
    /// applies now, not on the curve: an open gate passes a level under
    /// its threshold whole, a closed one drops it by its gain.
    #[test]
    fn the_gates_dot_shows_the_gain_it_applies() {
        let slot = probe_effect_slot("Gate", crate::ui::gate_ui::probe_controls());
        slot.readouts.set_input_level_db(Some(-42.0));
        let dot_y = |gain_db: f32| {
            slot.readouts.set_gain_reduction_db(Some(gain_db));
            let shapes = painted_shapes(|ui| {
                crate::ui::gate_ui::draw_panel(ui, &slot);
            });
            let dots = level_dots(&shapes);
            assert_eq!(dots.len(), 1, "{dots:?}");
            dots[0].y
        };
        let (open, closed) = (dot_y(0.0), dot_y(-30.0));
        // The graph spans 80 dB over 150 px.
        assert!(
            (closed - open - 30.0 * 150.0 / 80.0).abs() < 0.5,
            "{open} {closed}"
        );
    }

    #[test]
    fn the_makeup_text_has_one_decimal_and_a_sign_unless_zero() {
        use crate::ui::widgets::makeup_readout_text;
        assert_eq!(makeup_readout_text(3.44), "auto +3.4 dB");
        assert_eq!(makeup_readout_text(0.0), "auto 0.0 dB");
        assert_eq!(makeup_readout_text(0.04), "auto 0.0 dB");
        assert_eq!(makeup_readout_text(12.0), "auto +12.0 dB");
    }
}

#[cfg(test)]
mod probe_vs_plugin_tests {
    /// `probe_controls` mirrors the real plugin's params.
    #[test]
    fn the_probe_matches_the_bundled_plugin() {
        super::super::panel_probe::assert_probe_matches_bundled_plugin(
            "Slim Compressor",
            &super::probe_controls(),
        );
    }
}

#[cfg(test)]
mod layout_tests {
    use super::*;
    use crate::ui::panel_probe::{find_text, knob_beside, walk};

    fn screen() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(3000.0, 2000.0),
            )),
            ..Default::default()
        }
    }

    /// Runs the panel once in a big window with `events`; returns the
    /// frame's output and the lower row's size `draw_panel` reported.
    fn run_panel(
        ctx: &egui::Context,
        slot: &Arc<effects::EffectSlot>,
        events: Vec<egui::Event>,
    ) -> (egui::FullOutput, egui::Vec2) {
        let mut size = egui::Vec2::ZERO;
        let out =
            crate::headless_frame::run_frame(ctx, egui::RawInput { events, ..screen() }, |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    size = draw_panel(ui, slot);
                });
            });
        (out, size)
    }

    fn slot() -> Arc<effects::EffectSlot> {
        probe_effect_slot("Compressor", probe_controls())
    }

    /// The pane plates (accent-filled, taller than a pill), left to right.
    fn plates(out: &egui::FullOutput, accent: egui::Color32) -> Vec<egui::Rect> {
        let mut plates = Vec::new();
        for s in &out.shapes {
            walk(&s.shape, &mut |shape| {
                if let egui::Shape::Rect(r) = shape {
                    if r.fill == accent && r.rect.height() > 40.0 {
                        plates.push(r.rect);
                    }
                }
            });
        }
        plates.sort_by(|a, b| a.left().total_cmp(&b.left()));
        plates
    }

    #[test]
    fn the_panes_read_compress_envelope_sidechain_output() {
        let ctx = crate::fonts::context();
        let (out, _) = run_panel(&ctx, &slot(), Vec::new());
        let xs: Vec<f32> = ["COMPRESS", "ENVELOPE", "SIDECHAIN", "OUTPUT"]
            .iter()
            .map(|t| {
                find_text(&out.shapes, t)
                    .unwrap_or_else(|| panic!("{t}"))
                    .left()
            })
            .collect();
        assert!(xs.windows(2).all(|w| w[0] < w[1]), "{xs:?}");
        assert!(find_text(&out.shapes, "Thres").is_some());
        assert!(find_text(&out.shapes, "Knee").is_some());
        assert!(find_text(&out.shapes, "OUT").is_none());
    }

    /// Attack above Release, each label left of its knob on its row, the
    /// knobs on one right edge.
    #[test]
    fn the_envelope_rows_put_the_label_left_and_the_knob_right() {
        let ctx = crate::fonts::context();
        let (out, _) = run_panel(&ctx, &slot(), Vec::new());
        let rows: Vec<(egui::Rect, egui::Rect)> = ["Attack", "Release"]
            .iter()
            .map(|name| {
                let label = find_text(&out.shapes, name).unwrap();
                let knob = knob_beside(&out.shapes, label).unwrap();
                assert!(label.right() < knob.left(), "{name}");
                assert!((label.center().y - knob.center().y).abs() < 2.0, "{name}");
                (label, knob)
            })
            .collect();
        assert!(
            rows[0].0.bottom() <= rows[1].0.top(),
            "Attack above Release"
        );
        assert!((rows[0].1.right() - rows[1].1.right()).abs() < 0.5);
    }

    /// Clicks the "Ignore Bass" pill (press and release on two frames).
    fn click_ignore_bass(ctx: &egui::Context, slot: &Arc<effects::EffectSlot>) {
        let (out, _) = run_panel(ctx, slot, Vec::new());
        let at = find_text(&out.shapes, IGNORE_BASS_LABEL).unwrap().center();
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        run_panel(ctx, slot, vec![egui::Event::PointerMoved(at)]);
        run_panel(ctx, slot, vec![button(true)]);
        run_panel(ctx, slot, vec![button(false)]);
    }

    /// The Sidechain heading's title colour and its rule's colour.
    fn sidechain_heading(out: &egui::FullOutput) -> (egui::Color32, egui::Color32) {
        let mut title = None;
        for s in &out.shapes {
            walk(&s.shape, &mut |shape| {
                if let egui::Shape::Text(t) = shape {
                    if t.galley.text() == "SIDECHAIN" {
                        let rect = egui::Rect::from_min_size(t.pos, t.galley.size());
                        title = Some((rect, t.galley.job.sections[0].format.color));
                    }
                }
            });
        }
        let (rect, title) = title.expect("the Sidechain title");
        let mut rule = None;
        for s in &out.shapes {
            walk(&s.shape, &mut |shape| {
                if let egui::Shape::LineSegment { points, stroke } = shape {
                    let under = points[0].y > rect.bottom() && points[0].y < rect.bottom() + 4.0;
                    if under && (points[0].x - rect.left()).abs() < 0.5 {
                        rule = Some(stroke.color);
                    }
                }
            });
        }
        (title, rule.expect("the Sidechain rule"))
    }

    /// Whether the Sidechain pane's plate (its left edge) is `colour`.
    fn sidechain_plate_is(out: &egui::FullOutput, colour: egui::Color32) -> bool {
        let title = find_text(&out.shapes, "SIDECHAIN").unwrap().center();
        plates(out, colour).iter().any(|p| p.contains(title))
    }

    /// Without a sidechain source the pane is inactive: its title and rule
    /// in a bypassed slot's greys, its left edge the inactive edge grey,
    /// and a click on Ignore Bass does nothing; with one its title is the
    /// other panes', its rule and edge the accent, and the click switches
    /// it on.
    #[test]
    fn the_sidechain_pane_is_inactive_without_a_source_and_works_with_one() {
        let ignore_bass = |slot: &Arc<effects::EffectSlot>| {
            effects::find_control(&slot.controls, IGNORE_BASS_LABEL)
                .unwrap()
                .value
                .get()
        };

        let ctx = crate::fonts::context();
        let visuals = ctx.global_style().visuals.clone();
        let look = crate::ui::widgets::inactive_look(&visuals);
        let slot = slot();
        let (out, _) = run_panel(&ctx, &slot, Vec::new());
        assert_eq!(sidechain_heading(&out), (look.text, look.underline));
        assert!(sidechain_plate_is(&out, look.edge), "the edge grey");
        assert!(!sidechain_plate_is(&out, visuals.selection.bg_fill));
        click_ignore_bass(&ctx, &slot);
        assert_eq!(ignore_bass(&slot), 0.0, "inert");

        let ctx = crate::fonts::context();
        let slot = super::slot_with_source();
        let (out, _) = run_panel(&ctx, &slot, Vec::new());
        assert_eq!(
            sidechain_heading(&out),
            (
                crate::theme::palette().selection_stroke,
                visuals.selection.bg_fill
            )
        );
        assert!(
            sidechain_plate_is(&out, visuals.selection.bg_fill),
            "the accent"
        );
        click_ignore_bass(&ctx, &slot);
        assert_eq!(ignore_bass(&slot), 1.0, "switched on");
    }

    /// The Bass freq row shows only with Ignore Bass on, and the panel is
    /// the same size either way.
    #[test]
    fn the_bass_freq_row_shows_with_ignore_bass_and_the_size_holds() {
        let ctx = crate::fonts::context();
        let slot = super::slot_with_source();
        let (off, off_size) = run_panel(&ctx, &slot, Vec::new());
        assert!(find_text(&off.shapes, BASS_FREQ_LABEL).is_none());
        effects::find_control(&slot.controls, IGNORE_BASS_LABEL)
            .unwrap()
            .value
            .set(1.0);
        let (on, on_size) = run_panel(&ctx, &slot, Vec::new());
        let label = find_text(&on.shapes, BASS_FREQ_LABEL).expect("the Bass freq row");
        let knob = knob_beside(&on.shapes, label).expect("its knob");
        assert!(label.right() < knob.left());
        let pill = find_text(&on.shapes, IGNORE_BASS_LABEL).unwrap();
        assert!(pill.bottom() < label.top(), "under Ignore Bass");
        assert_eq!(on_size, off_size);
    }

    /// The transfer-curve graph is exactly as wide as the Compress pane
    /// under it, and starts where it starts.
    #[test]
    fn the_graph_is_as_wide_as_the_compress_pane() {
        let ctx = crate::fonts::context();
        let (out, _) = run_panel(&ctx, &slot(), Vec::new());
        let accent = ctx.global_style().visuals.selection.bg_fill;
        let compress = plates(&out, accent)
            .into_iter()
            .find(|p| p.contains(find_text(&out.shapes, "COMPRESS").unwrap().center()))
            .expect("the Compress pane");
        let mut graph = None;
        for s in &out.shapes {
            walk(&s.shape, &mut |shape| {
                if let egui::Shape::Rect(r) = shape {
                    if r.rect.height() == DYNAMICS_TOP_ROW_HEIGHT
                        && (r.rect.left() - compress.left()).abs() < 0.5
                        && r.rect.bottom() < compress.top()
                    {
                        graph = Some(r.rect);
                    }
                }
            });
        }
        let graph = graph.expect("the graph's background over the Compress pane");
        assert!(
            (graph.width() - compress.width()).abs() < 0.5,
            "{graph:?} {compress:?}"
        );
    }

    /// `measure_panel_size` is the drawn panel's size (plus the safety
    /// margin): the top row over the panes, as wide as the panes or the
    /// graph, whichever is wider.
    #[test]
    fn the_measured_size_is_the_drawn_panels() {
        use crate::ui::panel_probe::{probe_frame, MEASURED_SIZE_SAFETY_MARGIN};
        let (drawn, lower, top_row) = probe_frame(|ui| {
            let top_row = graph_size(ui, 0).x;
            let mut lower = egui::Vec2::ZERO;
            let rect = ui.scope(|ui| lower = draw_panel(ui, &slot())).response.rect;
            (rect.size(), lower, top_row)
        });
        let measured = measure_panel_size() - egui::Vec2::splat(MEASURED_SIZE_SAFETY_MARGIN);
        assert!(
            (measured.y - drawn.y).abs() < 0.5,
            "{measured:?} vs {drawn:?}"
        );
        assert!(
            (measured.x - lower.x.max(top_row)).abs() < 0.5,
            "{measured:?}"
        );
        assert!(measured.x >= top_row);
    }

    /// The overlay scrolls fifteen times slower than the Gate's, lines its
    /// input up with the output and draws levels and gain on one 0..-48 dB
    /// axis.
    #[test]
    fn the_overlay_scrolls_fifteen_times_slower_than_the_gates() {
        let slower = WaveformOverlay {
            window_samples: 15 * WaveformOverlay::PLAIN.window_samples,
            align_to_latency: true,
            gain_floor_db: Some(-48.0),
            amplitude: true,
            lufs_rate: None,
        };
        assert_eq!(OVERLAY, slower);
    }

    /// A slot as the app makes one for a dynamics panel: with a tap, so
    /// the overlay is drawn.
    fn tapped_slot(name: &str, controls: Vec<effects::EffectControl>) -> Arc<effects::EffectSlot> {
        effects::EffectSlot::new(
            name.to_string(),
            crate::plugin_source::PluginSource::Ladspa {
                path: std::path::PathBuf::new(),
                index: 0,
            },
            controls,
            Box::new(effects::NoopEffect),
            Some(effects::SpectrumTap::new(effects::TapLayout::Mono)),
        )
    }

    /// The Compressor's and the Gate's top row is the graph and the overlay
    /// to the panel's right edge, no meter (the Limiter's: its own tests).
    #[test]
    fn the_compressor_and_gate_have_no_meter() {
        let ctx = crate::fonts::context();
        let (out, size) = run_panel(
            &ctx,
            &tapped_slot("Compressor", probe_controls()),
            Vec::new(),
        );
        let mut rects: Vec<egui::Rect> = Vec::new();
        for s in &out.shapes {
            walk(&s.shape, &mut |shape| {
                if let egui::Shape::Rect(r) = shape {
                    if (r.rect.height() - DYNAMICS_TOP_ROW_HEIGHT).abs() < 0.01 {
                        rects.push(r.rect);
                    }
                }
            });
        }
        rects.dedup();
        assert_eq!(
            rects.len(),
            2,
            "the graph and the overlay, no meter: {rects:?}"
        );
        let overlay = rects
            .iter()
            .max_by(|a, b| a.right().total_cmp(&b.right()))
            .unwrap();
        let graph = rects
            .iter()
            .min_by(|a, b| a.left().total_cmp(&b.left()))
            .unwrap();
        assert!(graph.right() < overlay.left(), "{graph:?} {overlay:?}");
        // Unbounded here, the overlay takes the rest of the row: nothing after it.
        assert!(
            overlay.right() > graph.left() + size.x - 1.0,
            "{overlay:?} {size:?}"
        );

        let gate = tapped_slot("Gate", crate::ui::gate_ui::probe_controls());
        let out = crate::headless_frame::run_frame(&ctx, screen(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                crate::ui::gate_ui::draw_panel(ui, &gate);
            });
        });
        let mut gate_rects = Vec::new();
        for s in &out.shapes {
            walk(&s.shape, &mut |shape| {
                if let egui::Shape::Rect(r) = shape {
                    if (r.rect.height() - DYNAMICS_TOP_ROW_HEIGHT).abs() < 0.01 {
                        gate_rects.push(r.rect);
                    }
                }
            });
        }
        gate_rects.dedup();
        assert_eq!(
            gate_rects.len(),
            2,
            "the Gate has the graph and the overlay, no meter: {gate_rects:?}"
        );
    }

    /// The knob face (the black disc) nearest under `label` (a
    /// label-over-knob column).
    fn knob_under(out: &egui::FullOutput, label: egui::Rect) -> egui::Rect {
        let mut best: Option<egui::Rect> = None;
        for s in &out.shapes {
            walk(&s.shape, &mut |shape| {
                if let egui::Shape::Circle(c) = shape {
                    let near = |at: egui::Pos2| (at - label.center()).length();
                    if c.fill == egui::Color32::BLACK
                        && c.center.y > label.bottom()
                        && best.is_none_or(|b| near(c.center) < near(b.center()))
                    {
                        best = Some(egui::Rect::from_center_size(
                            c.center,
                            egui::Vec2::splat(2.0 * c.radius),
                        ));
                    }
                }
            });
        }
        best.expect("a knob under the label")
    }

    /// The knob widget's rect around its face, at `size`.
    fn knob_rect(face: egui::Rect, size: KnobSize) -> egui::Rect {
        egui::Rect::from_center_size(face.center(), egui::Vec2::splat(size.px()))
    }

    /// The four lower panes are all as tall as the Envelope pane, with
    /// a source or without and Ignore Bass on or off.
    #[test]
    fn every_lower_pane_is_as_tall_as_the_envelope_pane() {
        for with_source in [false, true] {
            for ignore_bass in [0.0, 1.0] {
                let slot = if with_source {
                    super::slot_with_source()
                } else {
                    slot()
                };
                effects::find_control(&slot.controls, IGNORE_BASS_LABEL)
                    .unwrap()
                    .value
                    .set(ignore_bass);
                let has_source = slot.sidechain_source().is_some();
                let (panes, natural) = crate::ui::panel_probe::probe_frame(|ui| {
                    let natural = ui
                        .scope(|ui| draw_envelope_pane(ui, &slot.controls, 1, 0.0))
                        .inner
                        .height();
                    let panes =
                        ui.horizontal(|ui| draw_lower_panes(ui, &slot.controls, 0, has_source));
                    (panes.inner, natural)
                });
                let envelope = panes[1];
                assert!(
                    (envelope.height() - natural - PUSH_TO_FLOOR_SLACK).abs() < 0.5,
                    "the Envelope's own height: {envelope:?} vs {natural}"
                );
                for pane in &panes {
                    assert!(
                        (pane.height() - envelope.height()).abs() < 0.5,
                        "{with_source} {ignore_bass}: {pane:?} vs {envelope:?}"
                    );
                    assert!((pane.top() - envelope.top()).abs() < 0.5);
                }
            }
        }
    }

    /// Thres, Amount, Knee, Gain, Mix and (with Ignore Bass on) Bass freq sit on
    /// the floor the Release knob sits on; the labels stay above the
    /// column knobs and Ignore Bass stays at the top of its pane.
    #[test]
    fn the_knobs_sit_on_the_release_knobs_floor() {
        let slot = super::slot_with_source();
        effects::find_control(&slot.controls, IGNORE_BASS_LABEL)
            .unwrap()
            .value
            .set(1.0);
        let ctx = crate::fonts::context();
        let (out, _) = run_panel(&ctx, &slot, Vec::new());
        let release = knob_rect(
            knob_beside(&out.shapes, find_text(&out.shapes, "Release").unwrap()).unwrap(),
            ENVELOPE_KNOB,
        );
        for label in ["Thres", "Amount", "Knee", "Mix", "Gain"] {
            let text = find_text(&out.shapes, label).unwrap();
            let knob = knob_rect(knob_under(&out, text), KnobSize::M);
            assert!(
                (knob.bottom() - release.bottom()).abs() <= 0.5,
                "{label}: {knob:?} vs Release {release:?}"
            );
            assert!(text.bottom() <= knob.top(), "{label} above its knob");
        }
        // Its row ends on the floor; the small knob sits half a pixel low
        // in it, centred against its taller label.
        let bass = knob_rect(
            knob_beside(
                &out.shapes,
                find_text(&out.shapes, BASS_FREQ_LABEL).unwrap(),
            )
            .unwrap(),
            BASS_FREQ_KNOB,
        );
        assert!(
            (bass.bottom() - release.bottom()).abs() <= 0.5,
            "Bass freq: {bass:?} vs Release {release:?}"
        );
        let pill = find_text(&out.shapes, IGNORE_BASS_LABEL).unwrap();
        let sidechain = find_text(&out.shapes, "SIDECHAIN").unwrap();
        assert!(
            pill.top() - sidechain.bottom() < 12.0,
            "Ignore Bass at the top"
        );
    }
}

#[cfg(test)]
fn slot_with_source() -> Arc<effects::EffectSlot> {
    let slot = probe_effect_slot("Compressor", probe_controls());
    slot.set_live(crate::effects::SlotInput::Sidechain, Some(1));
    slot
}
