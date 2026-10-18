//! Slim Compressor's own dedicated editor panel — same "plugin-id
//! dispatch, shared widgets from `ui/widgets/`, house visual
//! language" shape as `ui/gate_ui.rs`; see that file's own top-of-file
//! doc comment for the reasoning this one doesn't repeat. Its params
//! (`plugins/slimphonic_compressor/src/lib.rs`'s own `PARAM_*`
//! constants) looked up by name.
//!
//! Top row: the transfer curve (as wide as the Compress pane under it),
//! the gain-reduction meter, then the waveform overlay: input and output
//! aligned through the plugin's latency, its gain in the accent over
//! them, three times the Gate's window. Panes: Compress, Envelope,
//! Sidechain (greyed and inert until the wrapper's dropdown names a
//! sidechain source; the plugin follows that choice through its hidden
//! "Sidechain" param, `effects::SIDECHAIN_FOLLOWS_SOURCE_PARAM`), Output.

use std::sync::Arc;

use eframe::egui;

use super::panel_probe::{probe_controls_from, probe_effect_slot};
use super::widgets::{
    control_toggle_pill, dynamics_knob as knob, dynamics_top_row_with, label_knob_row,
    label_knob_row_width, measure_dynamics_panel, titled_pane, titled_pane_inner_width,
    DynamicsGraph, KnobFormat, KnobSize, WaveformOverlay, DYNAMICS_METER_SIZE,
    DYNAMICS_TOP_ROW_HEIGHT, DYNAMICS_WAVEFORM_WINDOW_SAMPLES, PANEL_ROW_GAP,
};
use super::widgets::{db_format, PERCENT_FORMAT};
use crate::effects;
use crate::effects::find_control as find;
use dynamics_core::{amount_to_ratio, GainMode, Knee};

/// The Compressor's own reasonable dB span for the transfer-curve
/// graph's x/y axes — Threshold's own range is -60..0.
const GRAPH_DB_RANGE: std::ops::RangeInclusive<f32> = -60.0..=0.0;
/// How much reduction reads as "full" on the gain-reduction meter — a
/// compressor has no hard cap on how much it can pull down (unlike the
/// Gate's own Range param), so this is a reasonable ceiling for the
/// meter's own display range, not a real limit on the DSP.
const METER_MAX_DB: f32 = 30.0;
/// The Knee the graph draws when the plugin lacks the param.
const DEFAULT_KNEE_DB: f32 = 12.0;

/// The waveform overlay: three times the Gate's window (it scrolls a
/// third as fast), the input delayed by the plugin's 10 ms lookahead so
/// the two traces sit on top of each other, and the gain from 0 dB at
/// the top to -24 dB at the bottom.
const OVERLAY: WaveformOverlay = WaveformOverlay {
    window_samples: 3 * DYNAMICS_WAVEFORM_WINDOW_SAMPLES,
    align_to_latency: true,
    gain_floor_db: Some(-24.0),
};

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
/// Salt offset for the in-frame probe that measures the Compress pane
/// (StyleGuide section 3).
const PROBE_SALT: usize = 0x5a17_c0de;

const ATTACK_FORMAT: KnobFormat = KnobFormat::LogRaw {
    decimals: 1,
    suffix: " ms",
};
const RELEASE_FORMAT: KnobFormat = KnobFormat::LogRaw {
    decimals: 0,
    suffix: " ms",
};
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
    let mut probe = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(ui.available_rect_before_wrap())
            .layout(egui::Layout::left_to_right(egui::Align::Min))
            .invisible(),
    );
    let controls = probe_controls();
    let width = draw_compress_pane(&mut probe, &controls, salt.wrapping_add(PROBE_SALT)).width();
    egui::vec2(width, DYNAMICS_TOP_ROW_HEIGHT)
}

pub(crate) fn draw_panel(ui: &mut egui::Ui, slot: &Arc<effects::EffectSlot>) -> egui::Vec2 {
    let c = &slot.controls;
    let salt = Arc::as_ptr(slot) as usize;
    ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);

    let knee_db = find(c, "Knee").map_or(DEFAULT_KNEE_DB, |k| k.value.get());
    let graph = match (find(c, "Threshold"), find(c, "Amount")) {
        (Some(threshold), Some(amount)) => Some(DynamicsGraph {
            mode: GainMode::Compress,
            threshold,
            ratio: Some(amount),
            ratio_is_amount: true,
            fixed_ratio: 1.0,
            knee_db,
            knee: Knee::Upper,
            size: graph_size(ui, salt),
            db_range: GRAPH_DB_RANGE,
            meter_max_db: METER_MAX_DB,
            show_level_dot: true,
            show_makeup: true,
        }),
        _ => None,
    };
    dynamics_top_row_with(ui, slot, salt, graph, OVERLAY, |_| {});
    let has_source = slot.sidechain_source().is_some();
    ui.horizontal(|ui| {
        draw_compress_pane(ui, c, salt);
        draw_envelope_pane(ui, c, salt);
        draw_sidechain_pane(ui, c, salt, has_source);
        draw_output_pane(ui, c, salt);
    })
    .response
    .rect
    .size()
}

/// Returns the pane's rect.
fn draw_compress_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) -> egui::Rect {
    titled_pane(ui, "Compress", 0.0, None, |ui| {
        ui.horizontal(|ui| {
            knob(ui, c, salt, "Threshold", "Thres", db_format(1), 2.4);
            knob(ui, c, salt, "Amount", "Amount", AMOUNT_FORMAT, 2.8);
            knob(ui, c, salt, "Knee", "Knee", db_format(1), 2.4);
        });
    })
    .0
}

fn draw_envelope_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    let labels = ENVELOPE_ROWS.map(|(name, _)| name);
    let width = titled_pane_inner_width(
        ui,
        "Envelope",
        label_knob_row_width(ui, &labels, ENVELOPE_KNOB),
    );
    titled_pane(ui, "Envelope", 0.0, None, |ui| {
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
}

/// Ignore Bass, and under it the Bass freq row while it is on (its room
/// kept while off, so the panel never changes size). Greyed and inert
/// without a sidechain source, heading included.
fn draw_sidechain_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    has_source: bool,
) {
    let width = titled_pane_inner_width(
        ui,
        "Sidechain",
        label_knob_row_width(ui, &[IGNORE_BASS_LABEL, BASS_FREQ_LABEL], BASS_FREQ_KNOB),
    );
    ui.add_enabled_ui(has_source, |ui| {
        titled_pane(ui, "Sidechain", 0.0, None, |ui| {
            let ignore_bass = find(c, IGNORE_BASS_LABEL);
            if let Some(ctrl) = ignore_bass {
                control_toggle_pill(ui, ctrl, IGNORE_BASS_LABEL, width).on_hover_text(
                    "Keep the detector from hearing below Bass freq, so a bass line or a \
                     kick doesn't pump the rest of the mix",
                );
            }
            let on = ignore_bass.is_some_and(|ctrl| ctrl.value.get() >= 0.5);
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
    });
}

fn draw_output_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    titled_pane(ui, "Output", 0.0, None, |ui| {
        knob(ui, c, salt, "Mix", "Mix", PERCENT_FORMAT, 2.0);
    });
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
    static MEASURED: std::sync::OnceLock<egui::Vec2> = std::sync::OnceLock::new();
    measure_dynamics_panel(&MEASURED, 0.0, |ui| {
        let top_row = graph_size(ui, 0).x + DYNAMICS_METER_SIZE.x;
        let lower = draw_panel(ui, &probe_effect_slot("Compressor", probe_controls()));
        egui::vec2(lower.x.max(top_row), lower.y)
    })
}

fn probe_controls() -> Vec<effects::EffectControl> {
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
        slot.set_sidechain_source(Some(1));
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
        let mut computer = GainComputer::new(
            GainMode::Compress,
            -20.0,
            amount_to_ratio(0.5),
            DEFAULT_KNEE_DB,
        );
        computer.knee = Knee::Upper;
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
    fn the_gate_and_limiter_panels_paint_no_dot_and_no_makeup() {
        type Draw = fn(&mut egui::Ui, &Arc<effects::EffectSlot>);
        let gate: Draw = |ui, slot| {
            crate::ui::gate_ui::draw_panel(ui, slot);
        };
        let limiter: Draw = |ui, slot| {
            crate::ui::limiter_ui::draw_panel(ui, slot, 48_000);
        };
        for (name, controls, draw) in [
            ("Gate", crate::ui::gate_ui::probe_controls(), gate),
            ("Limiter", crate::ui::limiter_ui::probe_controls(), limiter),
        ] {
            let slot = probe_effect_slot(name, controls);
            slot.readouts.set_input_level_db(Some(-10.0));
            slot.readouts.set_makeup_db(Some(3.4));
            let shapes = painted_shapes(|ui| draw(ui, &slot));
            assert!(level_dots(&shapes).is_empty(), "{name}");
            assert!(
                !texts(&shapes).iter().any(|t| t.starts_with("auto")),
                "{name}"
            );
        }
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
        let out = ctx.run(egui::RawInput { events, ..screen() }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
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

    /// The Sidechain title's text shape, and the Compress title's.
    fn titles(out: &egui::FullOutput) -> (egui::epaint::TextShape, egui::epaint::TextShape) {
        let mut found = (None, None);
        for s in &out.shapes {
            walk(&s.shape, &mut |shape| {
                if let egui::Shape::Text(t) = shape {
                    match t.galley.text() {
                        "SIDECHAIN" => found.0 = Some(t.clone()),
                        "COMPRESS" => found.1 = Some(t.clone()),
                        _ => {}
                    }
                }
            });
        }
        (found.0.unwrap(), found.1.unwrap())
    }

    /// Without a sidechain source the pane is greyed (its title drawn
    /// unlike the other panes') and a click on Ignore Bass does nothing;
    /// with one it looks like the others and the click switches it on.
    #[test]
    fn the_sidechain_pane_is_inert_without_a_source_and_works_with_one() {
        let look = |t: &egui::epaint::TextShape| (t.opacity_factor, t.fallback_color);
        let ignore_bass = |slot: &Arc<effects::EffectSlot>| {
            effects::find_control(&slot.controls, IGNORE_BASS_LABEL)
                .unwrap()
                .value
                .get()
        };

        let ctx = crate::fonts::context();
        let slot = slot();
        let (out, _) = run_panel(&ctx, &slot, Vec::new());
        let (sidechain, compress) = titles(&out);
        assert_ne!(look(&sidechain), look(&compress), "greyed");
        click_ignore_bass(&ctx, &slot);
        assert_eq!(ignore_bass(&slot), 0.0, "inert");

        let ctx = crate::fonts::context();
        let slot = super::slot_with_source();
        let (out, _) = run_panel(&ctx, &slot, Vec::new());
        let (sidechain, compress) = titles(&out);
        assert_eq!(look(&sidechain), look(&compress), "like the others");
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
        let accent = ctx.style().visuals.selection.bg_fill;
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
    /// graph and meter, whichever is wider.
    #[test]
    fn the_measured_size_is_the_drawn_panels() {
        use crate::ui::panel_probe::{probe_frame, MEASURED_SIZE_SAFETY_MARGIN};
        let (drawn, lower, top_row) = probe_frame(|ui| {
            let top_row = graph_size(ui, 0).x + DYNAMICS_METER_SIZE.x;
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

    /// The overlay scrolls three times slower than the Gate's and lines
    /// its input up with the output.
    #[test]
    fn the_overlay_scrolls_three_times_slower_than_the_gates() {
        let slower = WaveformOverlay {
            window_samples: 3 * WaveformOverlay::PLAIN.window_samples,
            align_to_latency: true,
            gain_floor_db: Some(-24.0),
        };
        assert_eq!(OVERLAY, slower);
    }
}

#[cfg(test)]
fn slot_with_source() -> Arc<effects::EffectSlot> {
    let slot = probe_effect_slot("Compressor", probe_controls());
    slot.set_sidechain_source(Some(1));
    slot
}
