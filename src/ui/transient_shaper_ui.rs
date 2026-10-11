//! Slim Transient Shaper's editor panel: a scrolling scope across the top
//! (what the plugin heard, what it made, and the gain it applied), then
//! three panes of "label ... knob" rows: Detect (what counts as a hit and
//! a tail), Shape (what to do to them) and Out. Every knob is the same
//! size; the bipolar ones draw the Pan knob's centre-origin arc. The
//! plugin's params (`plugins/slimphonic_transient_shaper/src/lib.rs`'s
//! `PARAM_SPECS`) are looked up by name.

use std::sync::Arc;

use eframe::egui;

use super::panel_probe::{
    invisible_probe, probe_controls_from, probe_effect_slot, MEASURED_SIZE_SAFETY_MARGIN,
    PROBE_SALT,
};
use super::widgets::{
    control_toggle_pill, draw_scroll_scope, dynamics_scroll_scope, label_knob_row_width,
    label_knob_row_with, pill_width_for, titled_pane, titled_pane_inner_width,
    with_scroll_scope_state, KnobFormat, KnobSize, ScrollScopeState, PANEL_ROW_GAP, PERCENT_FORMAT,
};
use crate::effects;
use crate::effects::find_control as find;

/// The scope strip's height.
const SCOPE_HEIGHT: f32 = 90.0;
/// Room added between the labels and the knobs of the Detect and Shape
/// panes, whose labels are long.
const LABEL_KNOB_EXTRA_GAP: f32 = 16.0;
/// The panel is at least this wide, so the scope has some history to
/// show even if the panes were ever narrower.
const SCOPE_MIN_WIDTH: f32 = 320.0;
/// Every knob of the panel; Bram judges the hierarchy afterwards.
const KNOB: KnobSize = KnobSize::M;

/// A signed whole percent as "+35%" (zero reads "0%"): the sign tells a
/// boost from a cut. Linear travel in the raw value.
const SIGNED_PERCENT: KnobFormat = KnobFormat::Mapped {
    show: show_signed_percent,
    number: show_number,
    from_number: identity,
};

/// A signed dB with one decimal, "+1.5 dB".
const SIGNED_DB: KnobFormat = KnobFormat::Mapped {
    show: show_signed_db,
    number: show_one_decimal,
    from_number: identity,
};

fn show_signed_percent(v: f32) -> String {
    let whole = v.round();
    if whole == 0.0 {
        "0%".to_string()
    } else {
        format!("{whole:+.0}%")
    }
}

fn show_signed_db(v: f32) -> String {
    let tenth = (v * 10.0).round() / 10.0;
    if tenth == 0.0 {
        "0.0 dB".to_string()
    } else {
        format!("{tenth:+.1} dB")
    }
}

fn show_number(v: f32) -> String {
    format!("{v:.0}")
}

fn show_one_decimal(v: f32) -> String {
    format!("{v:.1}")
}

fn identity(v: f32) -> f32 {
    v
}

/// Tail length: whole ms, equal rotation per ratio.
const TAIL_LENGTH_FORMAT: KnobFormat = KnobFormat::LogRaw {
    decimals: 0,
    suffix: " ms",
};

/// Transient length, 2..30 ms: a decimal, as the plugin's own text has.
const TRANSIENT_LENGTH_FORMAT: KnobFormat = KnobFormat::LogRaw {
    decimals: 1,
    suffix: " ms",
};

/// Draws the panel; returns the size its panes take (the scope stretches
/// to the window's width on top of that).
pub(crate) fn draw_panel(ui: &mut egui::Ui, slot: &Arc<effects::EffectSlot>) -> egui::Vec2 {
    draw_panel_filling(ui, slot, true)
}

/// `fill` stretches the scope to the width the window offers; a
/// measuring pass has none to offer (its width is unbounded) and gets the
/// panes' own.
fn draw_panel_filling(
    ui: &mut egui::Ui,
    slot: &Arc<effects::EffectSlot>,
    fill: bool,
) -> egui::Vec2 {
    let c = &slot.controls;
    let salt = Arc::as_ptr(slot) as usize;
    ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);

    let offered = ui.available_width();
    let top = ui.cursor().min.y;
    // The scope's strip is reserved now and painted once the panes have
    // said how wide the panel is.
    let (scope_slot, _) =
        ui.allocate_exact_size(egui::vec2(1.0, SCOPE_HEIGHT), egui::Sense::hover());

    // The tallest pane (Shape, five rows) sets every pane's height.
    let mut probe = invisible_probe(ui, "transient_shaper_probe");
    let (shape_rect, ()) = draw_shape_pane(&mut probe, c, salt.wrapping_add(PROBE_SALT), 0.0);
    let height = shape_rect.height();

    let row = ui
        .horizontal(|ui| {
            draw_detect_pane(ui, c, salt, height);
            draw_shape_pane(ui, c, salt, height);
            draw_out_pane(ui, c, salt, height);
        })
        .response
        .rect;

    let width = row.width().max(SCOPE_MIN_WIDTH);
    let scope_width = if fill { width.max(offered) } else { width };
    let scope_rect =
        egui::Rect::from_min_size(scope_slot.min, egui::vec2(scope_width, SCOPE_HEIGHT));
    let mut scope_ui = ui.new_child(egui::UiBuilder::new().max_rect(scope_rect));
    let trace = slot.readouts.gain_trace();
    with_scroll_scope_state(
        &mut scope_ui,
        egui::Id::new((salt, "scroll_scope")),
        |ui, state| match &slot.spectrum_tap {
            Some(tap) => dynamics_scroll_scope(ui, SCOPE_HEIGHT, tap, &trace, state),
            None => draw_scroll_scope(ui, SCOPE_HEIGHT, &trace, &ScrollScopeState::default()),
        },
    );
    egui::vec2(width, row.bottom() - top)
}

/// One knob row of a pane: the param it drives, how it reads and draws.
struct Row {
    name: &'static str,
    format: KnobFormat,
    /// Drawn with the Pan knob's centre-origin arc.
    bipolar: bool,
    hover: &'static str,
}

/// The row label is the param's own name, so the generic panel, the
/// automation lists and this panel all say the same thing.
const DETECT_ROWS: [Row; 4] = [
    Row {
        name: "Transient length",
        format: TRANSIENT_LENGTH_FORMAT,
        bipolar: false,
        hover: "Transient length: how long a rise still counts as a hit",
    },
    Row {
        name: "Tail length",
        format: TAIL_LENGTH_FORMAT,
        bipolar: false,
        hover: "Tail length: how long after a hit the sound counts as tail",
    },
    Row {
        name: "Sensitivity",
        format: PERCENT_FORMAT,
        bipolar: false,
        hover: "Sensitivity: treats quiet hits more like loud ones",
    },
    Row {
        name: "Low band freq",
        format: KnobFormat::Frequency,
        bipolar: false,
        hover: "Low band freq: where the low band starts",
    },
];

const SHAPE_ROWS: [Row; 5] = [
    Row {
        name: "Transient gain",
        format: SIGNED_PERCENT,
        bipolar: true,
        hover: "Transient gain: boost (+) or tame (-) the first hit of each sound. It follows \
                the shape of the sound, not its level, so it works the same loud or quiet",
    },
    Row {
        name: "Tail gain",
        format: SIGNED_PERCENT,
        bipolar: true,
        hover: "Tail gain: holds the decay up (+) or pushes it down (-)",
    },
    Row {
        name: "Bite \u{2194} Round",
        format: SIGNED_PERCENT,
        bipolar: true,
        hover: "Bite (-) to Round (+): bends how the transient gain is applied, from sharp \
                to soft",
    },
    Row {
        name: "Drop \u{2194} Fade",
        format: SIGNED_PERCENT,
        bipolar: true,
        hover: "Drop (-) to Fade (+): bends how the tail gain is applied, from abrupt to \
                rounded",
    },
    Row {
        name: "Low band share",
        format: PERCENT_FORMAT,
        bipolar: false,
        hover: "Low band share: how much of the shaping, up or down, reaches the low band. 0% \
                untouched",
    },
];

const OUT_ROWS: [Row; 3] = [
    Row {
        name: "Drive",
        format: PERCENT_FORMAT,
        bipolar: false,
        hover: "Drive: warmth added to the shaped sound, level-matched so it never just \
                gets louder",
    },
    Row {
        name: "Mix",
        format: PERCENT_FORMAT,
        bipolar: false,
        hover: "Mix: blends the shaped sound with the dry input (delayed to line up)",
    },
    Row {
        name: "Output",
        format: SIGNED_DB,
        bipolar: true,
        hover: "Output: the final level, -12 to +12 dB",
    },
];

/// A pane of rows: its title, its rows, and how its row width is widened
/// past the measured label + knob width.
struct RowsPane<'a> {
    title: &'a str,
    rows: &'a [Row],
    /// Added between the labels and the knobs.
    extra_gap: f32,
    /// The rows are at least this wide.
    min_row_width: f32,
}

/// One pane: its title over its rows, each "label ... knob", then whatever
/// `extra` adds. The row width is measured from the longest label and the
/// title, never guessed.
fn draw_rows_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    pane: RowsPane<'_>,
    min_height: f32,
    extra: impl FnOnce(&mut egui::Ui),
) -> (egui::Rect, ()) {
    let RowsPane {
        title,
        rows,
        extra_gap,
        min_row_width,
    } = pane;
    let labels: Vec<&str> = rows.iter().map(|r| r.name).collect();
    let width = titled_pane_inner_width(
        ui,
        title,
        (label_knob_row_width(ui, &labels, KNOB) + extra_gap).max(min_row_width),
    );
    titled_pane(ui, title, min_height, None, |ui| {
        for row in rows {
            let Some(control) = find(c, row.name) else {
                continue;
            };
            let (_, response) = label_knob_row_with(
                ui,
                row.name,
                (salt, row.name),
                control,
                KNOB,
                row.format,
                width,
                row.bipolar,
            );
            response.on_hover_text(row.hover);
        }
        extra(ui);
    })
}

fn draw_detect_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    min_height: f32,
) -> (egui::Rect, ()) {
    let pane = RowsPane {
        title: "Detect",
        rows: &DETECT_ROWS,
        extra_gap: LABEL_KNOB_EXTRA_GAP,
        min_row_width: 0.0,
    };
    draw_rows_pane(ui, c, salt, pane, min_height, |_| {})
}

fn draw_shape_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    min_height: f32,
) -> (egui::Rect, ()) {
    let pane = RowsPane {
        title: "Shape",
        rows: &SHAPE_ROWS,
        extra_gap: LABEL_KNOB_EXTRA_GAP,
        min_row_width: 0.0,
    };
    draw_rows_pane(ui, c, salt, pane, min_height, |_| {})
}

fn draw_out_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    min_height: f32,
) -> (egui::Rect, ()) {
    let pill_width = pill_width_for(ui, &["Auto level", "Ceiling"]);
    // The two switches stacked under the knobs, so the pane is only as
    // wide as its rows and the knobs line up on its right edge.
    // The rows are at least as wide as a switch, so the knobs stay on
    // the pane's right edge.
    let pane = RowsPane {
        title: "Out",
        rows: &OUT_ROWS,
        extra_gap: 0.0,
        min_row_width: pill_width,
    };
    draw_rows_pane(ui, c, salt, pane, min_height, |ui| {
        if let Some(auto_level) = find(c, "Auto level") {
            control_toggle_pill(ui, auto_level, "Auto level", pill_width).on_hover_text(
                "Auto level: keeps the overall loudness close to unchanged (over about \
                 300 ms), so the gains change the shape without changing the level",
            );
        }
        if let Some(ceiling) = find(c, "Ceiling") {
            control_toggle_pill(ui, ceiling, "Ceiling", pill_width).on_hover_text(
                "Ceiling: a soft ceiling at 0 dBFS starting at -6 dB. A safety net, \
                 not a limiter",
            );
        }
    })
}

/// The panel's non-linear knobs by param name, for
/// `effects_ui::panel_knob_formats`; must match the knobs drawn above
/// (`tapered_knobs_match_the_panel` checks it).
pub(crate) fn tapered_knob_format(name: &str) -> Option<KnobFormat> {
    match name {
        "Low band freq" => Some(KnobFormat::Frequency),
        "Tail length" => Some(TAIL_LENGTH_FORMAT),
        "Transient length" => Some(TRANSIENT_LENGTH_FORMAT),
        _ => None,
    }
}

/// The panel laid out once in `ctx`: its panes plus the safety margin.
fn measured_size_in(ctx: egui::Context) -> egui::Vec2 {
    super::panel_probe::probe_frame_in(ctx, |ui| {
        draw_panel_filling(
            ui,
            &probe_effect_slot("Transient Shaper", probe_controls()),
            false,
        )
    }) + egui::Vec2::splat(MEASURED_SIZE_SAFETY_MARGIN)
}

pub(crate) fn measure_panel_size() -> egui::Vec2 {
    static MEASURED: std::sync::OnceLock<egui::Vec2> = std::sync::OnceLock::new();
    *MEASURED.get_or_init(|| measured_size_in(crate::fonts::context()))
}

/// Mirrors the plugin's `PARAM_SPECS` (name, min, max, default), in its
/// order; `the_probe_matches_the_bundled_plugin` checks it.
fn probe_controls() -> Vec<effects::EffectControl> {
    probe_controls_from([
        ("Transient gain", -100.0, 100.0, 0.0),
        ("Tail gain", -100.0, 100.0, 0.0),
        ("Sensitivity", 0.0, 100.0, 0.0),
        ("Transient length", 2.0, 30.0, 3.0),
        ("Tail length", 50.0, 1500.0, 150.0),
        ("Bite \u{2194} Round", -100.0, 100.0, 0.0),
        ("Drop \u{2194} Fade", -100.0, 100.0, 0.0),
        ("Low band freq", 60.0, 1000.0, 150.0),
        ("Low band share", 0.0, 100.0, 60.0),
        ("Drive", 0.0, 100.0, 0.0),
        ("Mix", 0.0, 100.0, 100.0),
        ("Output", -12.0, 12.0, 0.0),
        ("Auto level", 0.0, 1.0, 1.0),
        ("Ceiling", 0.0, 1.0, 0.0),
    ])
}

#[cfg(test)]
mod taper_tests {
    use super::*;

    #[test]
    fn tapered_knobs_match_the_panel() {
        let slot = probe_effect_slot("Transient Shaper", probe_controls());
        crate::ui::effects_ui::assert_drawn_tapers_match_panel_formats(
            crate::BUNDLED_TRANSIENT_SHAPER_ID,
            false,
            &slot.controls,
            |ui| {
                draw_panel(ui, &slot);
            },
        );
    }

    #[test]
    fn every_heading_rule_fits_inside_its_pane() {
        let slot = probe_effect_slot("Transient Shaper", probe_controls());
        let rules = crate::ui::panel_probe::heading_rules_in(None, |ui| {
            draw_panel(ui, &slot);
        });
        assert_eq!(rules, 3);
    }

    #[test]
    fn signed_knobs_show_their_sign() {
        assert_eq!(SIGNED_PERCENT.display(35.0), "+35%");
        assert_eq!(SIGNED_PERCENT.display(-100.0), "-100%");
        assert_eq!(SIGNED_PERCENT.display(0.2), "0%");
        assert_eq!(SIGNED_DB.display(1.5), "+1.5 dB");
        assert_eq!(SIGNED_DB.display(0.0), "0.0 dB");
        assert_eq!(TAIL_LENGTH_FORMAT.display(300.0), "300 ms");
        assert_eq!(TRANSIENT_LENGTH_FORMAT.display(3.0), "3.0 ms");
    }
}

#[cfg(test)]
mod size_tests {
    use super::*;

    /// What the panel takes in a window of `screen`, at `scale`.
    fn used_in(scale: f32, screen: egui::Vec2) -> egui::Vec2 {
        let ctx = crate::fonts::context_at(scale);
        let slot = probe_effect_slot("Transient Shaper", probe_controls());
        let mut used = egui::Vec2::ZERO;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, screen)),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                used = draw_panel(ui, &slot);
            });
        });
        used
    }

    #[test]
    fn the_panel_fits_its_measured_size_and_never_balloons() {
        let margins = 2.0 * crate::ui::effects_ui::CENTRAL_PANEL_MARGIN;
        for scale in [1.0_f32, 1.5] {
            let measured = measured_size_in(crate::fonts::context_at(scale));
            assert!(
                measured.x > 320.0
                    && measured.x < 900.0
                    && measured.y > 140.0
                    && measured.y < 400.0,
                "{scale}: {measured:?}"
            );
            // The window opens at the measured size plus its panel margins.
            for screen in [
                measured + egui::Vec2::splat(margins),
                egui::vec2(3000.0, 2000.0),
            ] {
                let used = used_in(scale, screen);
                assert!(
                    used.x <= measured.x && used.y <= measured.y,
                    "{scale} on {screen:?}: the panel took {used:?}, measured {measured:?}"
                );
                assert!(
                    measured.x - used.x <= 2.0 * MEASURED_SIZE_SAFETY_MARGIN
                        && measured.y - used.y <= 2.0 * MEASURED_SIZE_SAFETY_MARGIN,
                    "{scale} on {screen:?}: {used:?} leaves slack in {measured:?}"
                );
            }
        }
    }

    #[test]
    fn the_three_panes_sit_side_by_side_inside_the_window_with_equal_heights() {
        let ctx = crate::fonts::context();
        let measured = measured_size_in(crate::fonts::context());
        let slot = probe_effect_slot("Transient Shaper", probe_controls());
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                measured + egui::Vec2::splat(2.0 * crate::ui::effects_ui::CENTRAL_PANEL_MARGIN),
            )),
            ..Default::default()
        };
        let out = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                draw_panel(ui, &slot);
            });
        });
        let accent = ctx.style().visuals.selection.bg_fill;
        let mut plates: Vec<egui::Rect> = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Rect(r) if r.fill == accent && r.rect.height() > 40.0 => Some(r.rect),
                _ => None,
            })
            .collect();
        plates.sort_by(|a, b| a.left().total_cmp(&b.left()));
        assert_eq!(plates.len(), 3, "{plates:?}");
        for pair in plates.windows(2) {
            assert!(pair[0].right() <= pair[1].left() + 0.5, "{plates:?}");
            assert!(
                (pair[0].height() - pair[1].height()).abs() < 0.5,
                "{plates:?}"
            );
        }
        let window = egui::Rect::from_min_size(egui::Pos2::ZERO, measured);
        assert!(
            plates.iter().all(|p| window.expand(8.0).contains_rect(*p)),
            "{plates:?}"
        );
    }
}

#[cfg(test)]
mod probe_vs_plugin_tests {
    /// `probe_controls` mirrors the real plugin's params.
    #[test]
    fn the_probe_matches_the_bundled_plugin() {
        super::super::panel_probe::assert_probe_matches_bundled_plugin(
            "Slim Transient Shaper",
            &super::probe_controls(),
        );
    }
}

#[cfg(test)]
mod row_tests {
    use super::*;

    /// Runs the panel once in a big window and returns the frame's output.
    fn run_panel(slot: &Arc<effects::EffectSlot>, ctx: &egui::Context) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(3000.0, 2000.0),
            )),
            ..Default::default()
        };
        ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                draw_panel(ui, slot);
            });
        })
    }

    fn walk<'a>(shape: &'a egui::Shape, f: &mut impl FnMut(&'a egui::Shape)) {
        match shape {
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, f)),
            other => f(other),
        }
    }

    /// The rect of the text shape whose text is exactly `text`.
    fn find_text(shapes: &[egui::epaint::ClippedShape], text: &str) -> Option<egui::Rect> {
        let mut found = None;
        for s in shapes {
            walk(&s.shape, &mut |shape| {
                if let egui::Shape::Text(t) = shape {
                    if t.galley.text() == text {
                        found = Some(egui::Rect::from_min_size(t.pos, t.galley.size()));
                    }
                }
            });
        }
        found
    }

    /// The knob face (the black disc) right of `label` on the label's row.
    fn knob_beside(shapes: &[egui::epaint::ClippedShape], label: egui::Rect) -> Option<egui::Rect> {
        let mut best: Option<egui::Rect> = None;
        for s in shapes {
            walk(&s.shape, &mut |shape| {
                if let egui::Shape::Circle(c) = shape {
                    if c.fill == egui::Color32::BLACK
                        && c.center.x > label.right()
                        && (c.center.y - label.center().y).abs() < 4.0
                        && best.is_none_or(|b| c.center.x < b.center().x)
                    {
                        // The nearest to the right: other panes' knobs
                        // can share the row's height.
                        best = Some(egui::Rect::from_center_size(
                            c.center,
                            egui::Vec2::splat(2.0 * c.radius),
                        ));
                    }
                }
            });
        }
        best
    }

    /// The accent value arcs painted in a frame.
    fn arc_count(shapes: &[egui::epaint::ClippedShape], accent: egui::Color32) -> usize {
        let mut n = 0;
        for s in shapes {
            walk(&s.shape, &mut |shape| {
                if let egui::Shape::Path(p) = shape {
                    if p.stroke.width == 2.5
                        && p.stroke.color == egui::epaint::ColorMode::Solid(accent)
                    {
                        n += 1;
                    }
                }
            });
        }
        n
    }

    #[test]
    fn every_row_has_its_label_left_of_its_knob() {
        let ctx = crate::fonts::context();
        let slot = probe_effect_slot("Transient Shaper", probe_controls());
        let out = run_panel(&slot, &ctx);
        let mut checked = 0;
        for row in DETECT_ROWS.iter().chain(&SHAPE_ROWS).chain(&OUT_ROWS) {
            let label = find_text(&out.shapes, row.name)
                .unwrap_or_else(|| panic!("no label for {}", row.name));
            let knob = knob_beside(&out.shapes, label)
                .unwrap_or_else(|| panic!("no knob on {}'s row", row.name));
            assert!(
                label.right() < knob.left(),
                "{}: {label:?} {knob:?}",
                row.name
            );
            assert!(
                (label.center().y - knob.center().y).abs() < 2.0,
                "{}",
                row.name
            );
            checked += 1;
        }
        assert_eq!(checked, 12);
    }

    /// Every pane's knobs line up on one right edge, the same distance
    /// from the pane's edge in all three, and the Out pane's two switches
    /// sit one above the other.
    #[test]
    fn the_knobs_right_align_in_every_pane_and_the_switches_stack() {
        let ctx = crate::fonts::context();
        let slot = probe_effect_slot("Transient Shaper", probe_controls());
        let out = run_panel(&slot, &ctx);
        let accent = ctx.style().visuals.selection.bg_fill;
        let mut plates: Vec<egui::Rect> = Vec::new();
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
        assert_eq!(plates.len(), 3, "{plates:?}");
        let mut insets = Vec::new();
        for (plate, rows) in plates
            .iter()
            .zip([&DETECT_ROWS[..], &SHAPE_ROWS, &OUT_ROWS])
        {
            let rights: Vec<f32> = rows
                .iter()
                .map(|row| {
                    let label = find_text(&out.shapes, row.name).unwrap();
                    knob_beside(&out.shapes, label).unwrap().right()
                })
                .collect();
            assert!(
                rights.iter().all(|r| (r - rights[0]).abs() < 0.5),
                "{rights:?}"
            );
            insets.push(plate.right() - rights[0]);
        }
        assert!(
            insets.iter().all(|i| (i - insets[0]).abs() < 1.0),
            "{insets:?}"
        );
        let auto_level = find_text(&out.shapes, "Auto level").unwrap();
        let ceiling = find_text(&out.shapes, "Ceiling").unwrap();
        assert!(
            auto_level.bottom() <= ceiling.top(),
            "{auto_level:?} {ceiling:?}"
        );
    }

    #[test]
    fn the_bipolar_knobs_draw_no_arc_at_their_default() {
        let ctx = crate::fonts::context();
        let accent = ctx.style().visuals.selection.bg_fill;
        let slot = probe_effect_slot("Transient Shaper", probe_controls());
        let bipolar: Vec<&str> = DETECT_ROWS
            .iter()
            .chain(&SHAPE_ROWS)
            .chain(&OUT_ROWS)
            .filter(|r| r.bipolar)
            .map(|r| r.name)
            .collect();
        assert_eq!(bipolar.len(), 5);
        let plain = 12 - bipolar.len();
        // Ordinary knobs always paint an arc; centre-origin ones none at their default.
        assert_eq!(arc_count(&run_panel(&slot, &ctx).shapes, accent), plain);
        for name in &bipolar {
            let control = find(&slot.controls, name).unwrap();
            control
                .value
                .set(control.default() + 0.5 * (control.max() - control.default()));
        }
        assert_eq!(
            arc_count(&run_panel(&slot, &ctx).shapes, accent),
            plain + bipolar.len()
        );
    }
}
