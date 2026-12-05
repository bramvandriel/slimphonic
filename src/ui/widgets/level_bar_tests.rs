use super::*;

/// The line segments one bar at `value` with a tick at `tick` paints: their y and width.
fn tick_lines(value: f32, tick: f32) -> Vec<(f32, f32)> {
    let ctx = crate::fonts::context();
    let out = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
        let size = egui::vec2(12.0, 100.0);
        level_bar(
            ui,
            size,
            (0.0, 100.0),
            Some(value),
            Some(tick),
            BarColour::Solid(egui::Color32::GREEN),
        );
    });
    let mut lines = Vec::new();
    for s in &out.shapes {
        crate::ui::panel_probe::walk(&s.shape, &mut |shape| {
            if let egui::Shape::LineSegment { points, stroke } = shape {
                lines.push((points[0].y, stroke.width));
            }
        });
    }
    lines
}

#[test]
fn the_tick_line_sits_at_its_value_and_a_value_past_the_range_clamps() {
    let lines = tick_lines(50.0, 25.0);
    let [(y, width)] = lines[..] else {
        panic!("{lines:?}");
    };
    assert_eq!(width, 2.0);
    // 25 of 0..100 on a 100 px bar: a quarter up from the bottom.
    let top = tick_lines(50.0, 100.0)[0].0;
    assert!((y - top - 75.0).abs() < 0.01, "{y} {top}");
    assert_eq!(tick_lines(50.0, 400.0)[0].0, top);
}
