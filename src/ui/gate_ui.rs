//! The Gate's dedicated editor panel; params are looked up by name. The
//! transfer-curve graph (with the live level dot at the gain the gate
//! applies, the Range floor and the close line) and the level overlay come
//! from `ui/widgets/`, laid out like the Compressor's: no gain-reduction
//! meter, the overlay drawing the gain. Panes, all as tall as the Sidechain
//! pane with their knobs on its floor (`on_floor`, as the Compressor's):
//! Shape (Thres, Range, Ratio, Knee in one row), Envelope (Attack opens,
//! Hold, Release closes), Sidechain (HP and LP as label-left rows; always usable:
//! the wrapper's dropdown names a source, the plugin following it through its hidden
//! "Sidechain" param, `effects::SIDECHAIN_FOLLOWS_SOURCE_PARAM`, and without one the
//! filters work on the track's own signal) and Out (Mix). The hysteresis
//! and the lookahead are fixed in the plugin (Bram, 2026-10-31).

use std::sync::Arc;

use eframe::egui;

use super::effects_ui::dynamics_face;
use super::panel_probe::{probe_controls_from, probe_effect_slot, PerScale};
use super::widgets::{db_format, ms_time_format, PERCENT_FORMAT};
use super::widgets::{
    dynamics_knob as knob, dynamics_top_row_with, label_knob_row_width, label_knob_row_with,
    measure_dynamics_panel, on_floor, pane_horizontal_margins, pane_probe, sidechain_hover,
    titled_pane, titled_pane_inner_width, DynamicsGraph, KnobFormat, KnobSize, LevelDot,
    WaveformOverlay, PANEL_ROW_GAP, PUSH_TO_FLOOR_SLACK,
};
use crate::effects;
use crate::effects::find_control as find;
use dynamics_core::{GainMode, GATE_HYSTERESIS_DB};

const GRAPH_SIZE: egui::Vec2 = egui::vec2(220.0, 150.0);
/// The graph's dB span, covering Threshold (-80..0) and Range (max 80).
const GRAPH_DB_RANGE: std::ops::RangeInclusive<f32> = -80.0..=0.0;
/// The panel is this much wider than its panes need, the extra spread
/// over all four panes in proportion to their own widths so the row
/// fills the panel (Bram, 2026-10-31: 10 % wider).
const EXTRA_WIDTH: f32 = 1.10;
/// Salt offset for the in-frame probe that measures the Sidechain pane
/// (StyleGuide section 3).
const PROBE_SALT: usize = 0x6a7e_c0de;
/// Salt offset for the width-measuring probe, apart from the height one so
/// the two never share widget ids.
const WIDTHS_PROBE_SALT: usize = 0x6a7e_c0df;
/// The Sidechain rows: (param, label, hover text key).
/// They filter only what the gate listens to, hence the hover texts.
const SIDECHAIN_ROWS: [(&str, &str, &str); 2] = [
    ("Sidechain HP", "Low cut", "gate.low_cut"),
    ("Sidechain LP", "High cut", "gate.high_cut"),
];
const SIDECHAIN_KNOB: KnobSize = KnobSize::M;

pub(crate) fn draw_panel(ui: &mut egui::Ui, slot: &Arc<effects::EffectSlot>) -> egui::Vec2 {
    let c = &slot.controls;
    let salt = Arc::as_ptr(slot) as usize;
    ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);

    let graph = gate_graph(c, GRAPH_SIZE);
    dynamics_top_row_with(ui, slot, salt, graph, WaveformOverlay::LEVELS, |_| {});
    let has_source = slot.sidechain_source().is_some();
    ui.horizontal(|ui| {
        let height = lower_pane_height(ui, salt);
        let [shape, envelope, sidechain] = pane_widths(ui, c, salt);
        draw_shape_pane(ui, c, salt, height, Some(shape));
        draw_envelope_pane(ui, c, salt, height, Some(envelope));
        draw_sidechain_pane(ui, c, salt, has_source, height, Some(sidechain));
        // As wide as the Sidechain pane.
        draw_out_pane(ui, c, salt, height, Some(sidechain));
    })
    .response
    .rect
    .size()
}

/// The transfer curve of the panel and of the slot's face, at `size`.
fn gate_graph(c: &[effects::EffectControl], size: egui::Vec2) -> Option<DynamicsGraph<'_>> {
    let (threshold, ratio) = (find(c, "Threshold")?, find(c, "Ratio")?);
    let (knee, range) = (find(c, "Knee")?, find(c, "Range")?);
    Some(DynamicsGraph {
        mode: GainMode::Expand,
        threshold,
        ratio: Some(ratio),
        fixed_ratio: 1.0,
        ratio_is_amount: false,
        knee_db: knee.shown_value(),
        size,
        db_range: GRAPH_DB_RANGE,
        level_dot: LevelDot::AppliedGain,
        gain_floor_db: Some(-range.shown_value()),
        close_below_db: Some(GATE_HYSTERESIS_DB),
        show_makeup: false,
    })
}

/// The face's knobs: param, label, format (the panel's own).
const FACE_KNOBS: [(&str, &str, KnobFormat); 5] = [
    ("Range", "RNG", db_format(1)),
    ("Knee", "KNE", db_format(1)),
    ("Attack", "ATK", ATTACK_FORMAT),
    ("Hold", "HLD", HOLD_FORMAT),
    ("Release", "REL", RELEASE_FORMAT),
];

/// The slot's embedded face: the panel's transfer curve at the left, five knobs at the right.
pub(crate) fn draw_face(ui: &mut egui::Ui, slot: &Arc<effects::EffectSlot>) {
    dynamics_face(ui, slot, gate_graph, &FACE_KNOBS);
}

/// Every pane's height: the Sidechain pane's own (the tallest, measured on
/// the probe controls), plus the room `push_to_floor` leaves under a floor
/// row, so every pane's knobs sit on that floor.
fn lower_pane_height(ui: &mut egui::Ui, salt: usize) -> f32 {
    let mut probe = pane_probe(ui);
    let controls = probe_controls();
    draw_sidechain_pane(
        &mut probe,
        &controls,
        salt.wrapping_add(PROBE_SALT),
        true,
        0.0,
        None,
    )
    .height()
        + PUSH_TO_FLOOR_SLACK
}

/// The Shape, Envelope and Sidechain panes' widths: each pane's natural
/// (content-sized) width scaled so the row of four (Out as wide as
/// Sidechain, the gaps unchanged) is `EXTRA_WIDTH` times its natural
/// width.
fn pane_widths(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) -> [f32; 3] {
    let mut probe = pane_probe(ui);
    let probe_salt = salt.wrapping_add(WIDTHS_PROBE_SALT);
    let natural = [
        draw_shape_pane(&mut probe, c, probe_salt, 0.0, None).width(),
        draw_envelope_pane(&mut probe, c, probe_salt, 0.0, None).width(),
        draw_sidechain_pane(&mut probe, c, probe_salt, true, 0.0, None).width(),
    ];
    let gaps = 3.0 * ui.spacing().item_spacing.x;
    let panes = natural[0] + natural[1] + 2.0 * natural[2];
    let scale = (EXTRA_WIDTH * (panes + gaps) - gaps) / panes;
    natural.map(|w| w * scale)
}

/// Each pane is `height` tall (`0.0`: its content's height). Returns the
/// pane's rect.
fn draw_shape_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    height: f32,
    width: Option<f32>,
) -> egui::Rect {
    titled_pane(ui, "Shape", height, width, |ui| {
        on_floor(ui, salt, |ui, salt| {
            ui.horizontal(|ui| {
                let ratio = KnobFormat::Raw {
                    decimals: 1,
                    suffix: ":1",
                };
                knob(ui, c, salt, "Threshold", "Thres", db_format(1), 2.0);
                knob(ui, c, salt, "Range", "Range", db_format(1), 2.0);
                knob(ui, c, salt, "Ratio", "Ratio", ratio, 2.0);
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
    width: Option<f32>,
) -> egui::Rect {
    titled_pane(ui, "Envelope", height, width, |ui| {
        on_floor(ui, salt, |ui, salt| {
            ui.horizontal(|ui| {
                knob(ui, c, salt, "Attack", "Attack", ATTACK_FORMAT, 2.4);
                knob(ui, c, salt, "Hold", "Hold", HOLD_FORMAT, 2.0);
                knob(ui, c, salt, "Release", "Release", RELEASE_FORMAT, 2.4);
            });
        });
    })
    .0
}

/// Low cut and High cut (the detector's HP and LP) as label-left rows on
/// the floor, `width` wide (`None`: as the content needs). Always usable: without a source
/// the filters work on the track's own signal, which the hover says.
fn draw_sidechain_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    has_source: bool,
    height: f32,
    pane_width: Option<f32>,
) -> egui::Rect {
    let labels = SIDECHAIN_ROWS.map(|(_, label, _)| label);
    let width = pane_width.map_or_else(
        || {
            titled_pane_inner_width(
                ui,
                "Sidechain",
                label_knob_row_width(ui, &labels, SIDECHAIN_KNOB),
            )
        },
        |w| w - pane_horizontal_margins(),
    );
    titled_pane(ui, "Sidechain", height, pane_width, |ui| {
        on_floor(ui, salt, |ui, salt| {
            ui.vertical(|ui| {
                for (name, label, hover) in SIDECHAIN_ROWS {
                    if let Some(control) = find(c, name) {
                        let (row, _) = label_knob_row_with(
                            ui,
                            label,
                            (salt, name),
                            control,
                            SIDECHAIN_KNOB,
                            KnobFormat::Frequency,
                            width,
                            false,
                        );
                        ui.interact(
                            row.label,
                            ui.id().with((salt, name, "hover")),
                            egui::Sense::hover(),
                        )
                        .on_hover_text(sidechain_hover(hover, has_source));
                    }
                }
            });
        });
    })
    .0
}

fn draw_out_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    height: f32,
    width: Option<f32>,
) -> egui::Rect {
    titled_pane(ui, "Out", height, width, |ui| {
        on_floor(ui, salt, |ui, salt| {
            ui.vertical_centered(|ui| {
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
        "Hold" => Some(HOLD_FORMAT),
        "Release" => Some(RELEASE_FORMAT),
        "Sidechain HP" | "Sidechain LP" => Some(KnobFormat::Frequency),
        _ => None,
    }
}

// Mins match the plugin's ranges (`probe_controls`).
const ATTACK_FORMAT: KnobFormat = ms_time_format(1, 0.1);
const HOLD_FORMAT: KnobFormat = ms_time_format(0, 0.0);
const RELEASE_FORMAT: KnobFormat = ms_time_format(0, 1.0);

pub(crate) fn measure_panel_size() -> egui::Vec2 {
    static MEASURED: PerScale<egui::Vec2> = PerScale::new();
    measure_dynamics_panel(&MEASURED, GRAPH_SIZE.x, |ui| {
        draw_panel(ui, &probe_effect_slot("Gate", probe_controls()))
    })
}

pub(crate) fn probe_controls() -> Vec<effects::EffectControl> {
    probe_controls_from([
        ("Threshold", -80.0, 0.0, -40.0),
        ("Range", 0.0, 80.0, 80.0),
        ("Attack", 0.1, 100.0, 2.0),
        ("Hold", 0.0, 2000.0, 20.0),
        ("Release", 1.0, 2000.0, 150.0),
        ("Ratio", 1.0, 20.0, 4.0),
        ("Knee", 0.0, 24.0, 3.0),
        ("Sidechain HP", 20.0, 2000.0, 20.0),
        ("Sidechain LP", 200.0, 20_000.0, 20_000.0),
        (effects::SIDECHAIN_FOLLOWS_SOURCE_PARAM, 0.0, 1.0, 0.0),
        ("Mix", 0.0, 100.0, 100.0),
    ])
}

#[cfg(test)]
mod taper_tests {
    use super::*;

    #[test]
    fn tapered_knobs_match_the_panel() {
        let slot = probe_effect_slot("Gate", probe_controls());
        crate::ui::effects_ui::assert_drawn_tapers_match_panel_formats(
            crate::BUNDLED_GATE_ID,
            false,
            &slot.controls,
            |ui| {
                draw_panel(ui, &slot);
            },
        );
    }

    #[test]
    fn every_heading_rule_fits_inside_its_pane() {
        let slot = probe_effect_slot("Gate", probe_controls());
        // With a source, so the Sidechain pane is drawn in full colour.
        slot.set_live(crate::effects::SlotInput::Sidechain, Some(1));
        let rules = crate::ui::panel_probe::heading_rules_in(None, |ui| {
            draw_panel(ui, &slot);
        });
        assert_eq!(rules, 4);
    }

    #[test]
    fn every_pill_is_borderless() {
        let slot = probe_effect_slot("Gate", probe_controls());
        crate::ui::panel_probe::assert_pills_are_borderless(0, |ui| {
            draw_panel(ui, &slot);
        });
    }
}

#[cfg(test)]
mod probe_vs_plugin_tests {
    /// `probe_controls` mirrors the real plugin's params.
    #[test]
    fn the_probe_matches_the_bundled_plugin() {
        super::super::panel_probe::assert_probe_matches_bundled_plugin(
            "Slim Gate",
            &super::probe_controls(),
        );
    }
}

#[cfg(test)]
mod layout_tests {
    use super::*;
    use crate::ui::panel_probe::{find_text, knob_beside, probe_frame, walk};

    fn slot(with_source: bool) -> Arc<effects::EffectSlot> {
        let slot = probe_effect_slot("Gate", probe_controls());
        if with_source {
            slot.set_live(crate::effects::SlotInput::Sidechain, Some(1));
        }
        slot
    }

    fn run_panel(ctx: &egui::Context, slot: &Arc<effects::EffectSlot>) -> egui::FullOutput {
        run_panel_with(ctx, slot, Vec::new())
    }

    fn run_panel_with(
        ctx: &egui::Context,
        slot: &Arc<effects::EffectSlot>,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        crate::headless_frame::run_frame(
            ctx,
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(3000.0, 2000.0),
                )),
                events,
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    draw_panel(ui, slot);
                });
            },
        )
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

    /// Thres, Range, Ratio and Knee are four columns of one row.
    #[test]
    fn the_four_shape_knobs_share_one_row() {
        let ctx = crate::fonts::context();
        let out = run_panel(&ctx, &slot(true));
        let labels: Vec<egui::Rect> = ["Thres", "Range", "Ratio", "Knee"]
            .iter()
            .map(|t| find_text(&out.shapes, t).unwrap_or_else(|| panic!("{t}")))
            .collect();
        assert!(labels.windows(2).all(|w| w[0].right() < w[1].left()));
        let faces: Vec<egui::Rect> = labels.iter().map(|l| knob_under(&out, *l)).collect();
        for (label, face) in labels.iter().zip(&faces) {
            assert!((label.top() - labels[0].top()).abs() < 0.5, "{label:?}");
            assert!(
                (face.center().y - faces[0].center().y).abs() < 0.5,
                "{face:?}"
            );
        }
    }

    /// All four panes are as tall as the Sidechain pane, with a source or
    /// without.
    #[test]
    fn every_pane_is_as_tall_as_the_sidechain_pane() {
        for with_source in [false, true] {
            let slot = slot(with_source);
            let c = &slot.controls;
            let (panes, natural) = probe_frame(|ui| {
                let natural = ui
                    .scope(|ui| draw_sidechain_pane(ui, c, 1, with_source, 0.0, None))
                    .inner
                    .height();
                let height = lower_pane_height(ui, 0);
                let panes = ui
                    .horizontal(|ui| {
                        [
                            draw_shape_pane(ui, c, 0, height, None),
                            draw_envelope_pane(ui, c, 0, height, None),
                            draw_sidechain_pane(ui, c, 0, with_source, height, None),
                            draw_out_pane(ui, c, 0, height, None),
                        ]
                    })
                    .inner;
                (panes, natural)
            });
            assert!(
                (panes[2].height() - natural - PUSH_TO_FLOOR_SLACK).abs() < 0.5,
                "the Sidechain pane's own height: {:?} vs {natural}",
                panes[2]
            );
            for pane in &panes {
                assert!((pane.height() - panes[2].height()).abs() < 0.5, "{pane:?}");
                assert!((pane.top() - panes[2].top()).abs() < 0.5);
            }
        }
    }

    /// Every pane's knobs end on the floor the LP knob ends on.
    #[test]
    fn the_knobs_sit_on_the_floor_of_their_panes() {
        let ctx = crate::fonts::context();
        let out = run_panel(&ctx, &slot(true));
        let lp = knob_beside(&out.shapes, find_text(&out.shapes, "High cut").unwrap()).unwrap();
        for label in [
            "Thres", "Range", "Ratio", "Knee", "Attack", "Hold", "Release", "Mix",
        ] {
            let text = find_text(&out.shapes, label).unwrap();
            let knob = knob_under(&out, text);
            assert!(
                (knob.bottom() - lp.bottom()).abs() <= 0.5,
                "{label}: {knob:?} vs High cut {lp:?}"
            );
            assert!(text.bottom() <= knob.top(), "{label} above its knob");
        }
    }

    /// Low cut above High cut, each label left of its knob, the knobs on one right edge.
    #[test]
    fn the_sidechain_rows_put_the_label_left_and_the_knob_right() {
        let ctx = crate::fonts::context();
        let out = run_panel(&ctx, &slot(true));
        let rows: Vec<(egui::Rect, egui::Rect)> = ["Low cut", "High cut"]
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
            "Low cut above High cut"
        );
        assert!((rows[0].1.right() - rows[1].1.right()).abs() < 0.5);
        let rule = find_text(&out.shapes, "SIDECHAIN").unwrap();
        assert!(rows[0].0.left() >= rule.left() - 0.5, "inside the pane");
        assert!(find_text(&out.shapes, "Ext").is_none(), "no Ext button");
    }

    /// The Out pane holds the Mix knob and nothing else.
    #[test]
    fn the_out_pane_holds_exactly_the_mix_knob() {
        let ctx = crate::fonts::context();
        let out = run_panel(&ctx, &slot(true));
        let heading = find_text(&out.shapes, "OUT").expect("the Out pane");
        let sidechain = find_text(&out.shapes, "SIDECHAIN").unwrap();
        assert!(sidechain.left() < heading.left());
        let mut knobs = 0;
        let mut labels = Vec::new();
        for s in &out.shapes {
            walk(&s.shape, &mut |shape| match shape {
                egui::Shape::Circle(c)
                    if c.fill == egui::Color32::BLACK && c.center.x > heading.left() - 1.0 =>
                {
                    knobs += 1
                }
                egui::Shape::Text(t)
                    if t.pos.x > heading.left() - 1.0 && t.pos.y > heading.bottom() =>
                {
                    labels.push(t.galley.text().to_string())
                }
                _ => {}
            });
        }
        assert_eq!(knobs, 1);
        assert_eq!(
            labels.first().map(String::as_str),
            Some("Mix"),
            "{labels:?}"
        );
    }

    /// The Sidechain heading's title colour.
    fn sidechain_title_colour(out: &egui::FullOutput) -> egui::Color32 {
        let mut colour = None;
        for s in &out.shapes {
            walk(&s.shape, &mut |shape| {
                if let egui::Shape::Text(t) = shape {
                    if t.galley.text() == "SIDECHAIN" {
                        colour = Some(t.galley.job.sections[0].format.color);
                    }
                }
            });
        }
        colour.expect("the Sidechain title")
    }

    /// With a source or without the pane is drawn like the other panes and the size never
    /// changes; only without one the hover says the filters work on the track's own signal.
    #[test]
    fn the_sidechain_pane_is_active_without_a_source_and_its_hover_says_what_it_filters() {
        let ctx = crate::fonts::context();
        ctx.global_style_mut(|s| s.interaction.tooltip_delay = 0.0);
        for with_source in [false, true] {
            // One slot throughout: its address salts the widget ids the hover needs to keep.
            let slot = slot(with_source);
            let out = run_panel(&ctx, &slot);
            assert_eq!(
                sidechain_title_colour(&out),
                crate::theme::palette().selection_stroke
            );
            // Hover the Low cut label: the tooltip names the own signal only without a source.
            let at = find_text(&out.shapes, SIDECHAIN_ROWS[0].1)
                .unwrap()
                .center();
            let mut tip = false;
            for _ in 0..3 {
                let out = run_panel_with(&ctx, &slot, vec![egui::Event::PointerMoved(at)]);
                for s in &out.shapes {
                    walk(&s.shape, &mut |shape| {
                        if let egui::Shape::Text(t) = shape {
                            tip |= t.galley.text().contains("own signal");
                        }
                    });
                }
            }
            assert_eq!(tip, !with_source, "source {with_source}");
        }
        let size = |with_source| probe_frame(|ui| draw_panel(ui, &slot(with_source)));
        assert_eq!(size(false), size(true));
    }

    /// The labels say what the knobs filter: the detector, not the audio.
    #[test]
    fn the_sidechain_labels_read_low_cut_and_high_cut_with_hover_texts() {
        let ctx = crate::fonts::context();
        let out = run_panel(&ctx, &slot(true));
        assert!(find_text(&out.shapes, "HP").is_none());
        assert!(find_text(&out.shapes, "LP").is_none());
        for (_, label, hover) in SIDECHAIN_ROWS {
            assert!(find_text(&out.shapes, label).is_some(), "{label}");
            assert!(crate::texts::text(hover).contains("Only the detector is filtered"));
        }
    }

    /// Out is exactly as wide as Sidechain, and its Mix knob is centred.
    #[test]
    fn the_out_pane_is_as_wide_as_the_sidechain_pane_with_a_centred_mix_knob() {
        let ctx = crate::fonts::context();
        let out = run_panel(&ctx, &slot(true));
        let panes = lower_panes(&slot(true));
        assert!(
            (panes[3].width() - panes[2].width()).abs() < 0.01,
            "{panes:?}"
        );
        let mix = knob_under(&out, find_text(&out.shapes, "Mix").unwrap());
        assert!(
            (mix.center().x - panes[3].center().x).abs() < 6.0,
            "{mix:?} {panes:?}"
        );
    }

    /// The four panes as `draw_panel` lays them out.
    fn lower_panes(slot: &Arc<effects::EffectSlot>) -> [egui::Rect; 4] {
        let c = &slot.controls;
        probe_frame(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);
            ui.horizontal(|ui| {
                let height = lower_pane_height(ui, 0);
                let [shape, envelope, sidechain] = pane_widths(ui, c, 0);
                [
                    draw_shape_pane(ui, c, 0, height, Some(shape)),
                    draw_envelope_pane(ui, c, 0, height, Some(envelope)),
                    draw_sidechain_pane(ui, c, 0, true, height, Some(sidechain)),
                    draw_out_pane(ui, c, 0, height, Some(sidechain)),
                ]
            })
            .inner
        })
    }

    /// The last pane's right edge meets the panel's measured width.
    #[test]
    fn the_pane_row_fills_the_measured_panel_width() {
        use crate::ui::panel_probe::MEASURED_SIZE_SAFETY_MARGIN;
        let panes = lower_panes(&slot(true));
        let measured = measure_panel_size().x - MEASURED_SIZE_SAFETY_MARGIN;
        let width = panes[3].right() - panes[0].left();
        assert!(
            (width - measured).abs() <= 1.0,
            "{width} vs {measured}: {panes:?}"
        );
    }

    /// The measured size is the drawn panel's.
    #[test]
    fn the_measured_size_is_the_drawn_panels() {
        use crate::ui::panel_probe::MEASURED_SIZE_SAFETY_MARGIN;
        let (drawn, lower) = probe_frame(|ui| {
            let mut lower = egui::Vec2::ZERO;
            let rect = ui
                .scope(|ui| lower = draw_panel(ui, &slot(false)))
                .response
                .rect;
            (rect.size(), lower)
        });
        let measured = measure_panel_size() - egui::Vec2::splat(MEASURED_SIZE_SAFETY_MARGIN);
        assert!((measured.y - drawn.y).abs() < 0.5, "{measured:?} {drawn:?}");
        assert!((measured.x - lower.x).abs() < 0.5, "{measured:?} {lower:?}");
    }
}
