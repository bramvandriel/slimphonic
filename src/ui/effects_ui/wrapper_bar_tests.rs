use super::*;

/// Every line segment one frame of the bar emits, as (from, to), with `extra` run
/// after the strip and the undo/redo buttons (a control for the assertions).
fn bar_segments(
    panel: impl Fn(&egui::Context) -> egui::TopBottomPanel,
    extra: impl Fn(&mut egui::Ui),
) -> Vec<(egui::Pos2, egui::Pos2)> {
    let ctx = crate::fonts::context();
    let out = ctx.run(egui::RawInput::default(), |ctx| {
        panel(ctx).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.add_space(4.0);
                wrapper_tab_strip(
                    ui,
                    Some("Slimphonic"),
                    crate::WrapperTab::Native,
                    egui::Color32::from_rgb(200, 60, 60),
                );
                ui.add_space(WRAPPER_BAR_GAP);
                super::super::widgets::undo_redo_request(ui, true, true, false);
                extra(ui);
            });
        });
    });
    out.shapes
        .iter()
        .filter_map(|s| match &s.shape {
            // egui still emits the panel's separator with a zero-width stroke.
            egui::Shape::LineSegment { points, stroke } if stroke.width > 0.0 => {
                Some((points[0], points[1]))
            }
            _ => None,
        })
        .collect()
}

fn horizontal_below_the_strip(segs: &[(egui::Pos2, egui::Pos2)]) -> usize {
    // The strip's baseline is at 4 + TAB_STRIP_HEIGHT - 0.75; the bar ends 2 pt lower.
    let limit = WRAPPER_BAR_HEIGHT - 2.0;
    segs.iter()
        .filter(|(a, b)| a.y == b.y && a.y > limit - 1.0 && (b.x - a.x).abs() > 50.0)
        .count()
}

#[test]
fn no_line_under_the_tabs_and_no_separator_beside_them() {
    let segs = bar_segments(|ctx| wrapper_bar_panel(ctx, "bar"), |_| {});
    assert!(!segs.is_empty(), "the baseline should be there");
    assert_eq!(horizontal_below_the_strip(&segs), 0, "{segs:?}");
    assert!(
        segs.iter().all(|(a, b)| a.x != b.x),
        "a vertical separator: {segs:?}"
    );
}

#[test]
fn the_checks_can_fail() {
    let segs = bar_segments(
        |ctx| wrapper_bar_panel(ctx, "bar").show_separator_line(true),
        |ui| {
            ui.separator();
        },
    );
    assert!(horizontal_below_the_strip(&segs) > 0, "{segs:?}");
    assert!(segs.iter().any(|(a, b)| a.x == b.x), "{segs:?}");
}

#[test]
fn narrow_bar_fits_claim_dropdown() {
    use crate::midi::routing::MidiClaim;
    let ctx = crate::fonts::context();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(500.0, 300.0));
    // Where the dropdown ends and where undo starts, for a claim list.
    let layout = |claims: &[MidiClaim]| {
        let mut ends = None;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| {
                wrapper_bar_panel(ctx, "bar").show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.add_space(4.0);
                        wrapper_tab_strip(
                            ui,
                            Some("Slimphonic"),
                            crate::WrapperTab::Native,
                            egui::Color32::from_rgb(200, 60, 60),
                        );
                        ui.add_space(WRAPPER_BAR_GAP);
                        draw_claim_picker(ui, 1, claims, &[], BarLayer::Plain);
                        let combo_end = ui.cursor().left();
                        ui.add_space(WRAPPER_BAR_GAP);
                        let undo = super::super::widgets::undo_redo_request(ui, true, true, false);
                        ends = Some((combo_end, undo.is_none(), ui.min_rect().right()));
                    });
                });
            },
        );
        ends.unwrap()
    };
    let long = vec![
        MidiClaim {
            device: crate::midi::DeviceId::new("A very long controller name:Port 1"),
        },
        MidiClaim {
            device: crate::midi::DeviceId::new("Pad"),
        },
    ];
    let (empty_end, _, empty_right) = layout(&[]);
    let (long_end, _, long_right) = layout(&long);
    assert_eq!(empty_end, long_end, "the summary truncates, never widens");
    assert_eq!(empty_right, long_right);
    assert!(long_right <= screen.right(), "ends at {long_right}");
    assert_eq!(claim_entries(&[], &long).len(), 2, "one row per device");
}

#[test]
fn the_bar_is_two_points_taller_than_before() {
    assert_eq!(WRAPPER_BAR_HEIGHT, TAB_STRIP_HEIGHT + 6.0);
}

/// Filled rects with their fill, and horizontal lines as (left, right, y).
type BarShapes = (Vec<(egui::Rect, egui::Color32)>, Vec<(f32, f32, f32)>);

/// One frame of the bar in a 500 pt wide window: what the strip reports, the window,
/// and every filled rect and horizontal line it emitted.
fn bar_frame() -> (WrapperStrip, egui::Rect, BarShapes) {
    let ctx = crate::fonts::context();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(500.0, 300.0));
    let mut strip = None;
    let out = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ctx| {
            wrapper_bar_panel(ctx, "bar").show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.add_space(4.0);
                    strip = Some(wrapper_tab_strip(
                        ui,
                        Some("Slimphonic"),
                        crate::WrapperTab::Native,
                        egui::Color32::from_rgb(200, 60, 60),
                    ));
                    ui.add_space(WRAPPER_BAR_GAP);
                    super::super::widgets::undo_redo_request(ui, true, true, false);
                });
            });
        },
    );
    let mut fills = Vec::new();
    let mut lines = Vec::new();
    for shape in &out.shapes {
        match &shape.shape {
            egui::Shape::Rect(r) => fills.push((r.rect, r.fill)),
            egui::Shape::LineSegment { points, stroke }
                if stroke.width > 0.0 && points[0].y == points[1].y =>
            {
                lines.push((
                    points[0].x.min(points[1].x),
                    points[0].x.max(points[1].x),
                    points[0].y,
                ));
            }
            _ => {}
        }
    }
    (strip.unwrap(), screen, (fills, lines))
}

#[test]
fn the_line_under_the_tabs_spans_the_whole_window() {
    let (strip, screen, (_, lines)) = bar_frame();
    let (span, y) = strip.baseline;
    assert_eq!(span, screen.x_range(), "edge to edge");
    let on_baseline: Vec<_> = lines.iter().filter(|l| l.2 == y).collect();
    let left = on_baseline.iter().map(|l| l.0).fold(f32::MAX, f32::min);
    let right = on_baseline.iter().map(|l| l.1).fold(f32::MIN, f32::max);
    assert_eq!(
        (left, right),
        (screen.left(), screen.right()),
        "{on_baseline:?}"
    );
}

#[test]
fn the_grey_fill_runs_from_the_top_of_the_window_to_the_line() {
    let (strip, screen, (fills, _)) = bar_frame();
    let grey = theme::wrapper_bar_fill();
    let fill = fills
        .iter()
        .find(|(_, c)| *c == grey)
        .expect("the bar's fill")
        .0;
    assert_eq!(fill, strip.fill);
    assert_eq!(fill.top(), screen.top(), "from the window's top edge");
    assert_eq!(fill.x_range(), screen.x_range(), "edge to edge");
    let (_, y) = strip.baseline;
    assert_eq!(
        fill.bottom(),
        y - TAB_STROKE_WIDTH / 2.0,
        "down to the line's top"
    );
    assert_eq!(grey, theme::palette().pane_fill, "the panes' grey");
    // Painted behind the tabs and buttons: the first shape the bar emits after its
    // panel frame.
    let first_fill = fills.iter().position(|(_, c)| *c == grey).unwrap();
    assert!(first_fill <= 1, "{fills:?}");
}
