use super::*;

/// Clicks at `x` positions on a 100-px, 4-beat lane holding one clip
/// over beats 0..1; returns each click's classification.
fn clicks(xs: &[f32]) -> Vec<ListClick> {
    let ctx = crate::fonts::context();
    let lane = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(100.0, 20.0));
    let view = TimelineView::new(1.0, 0.0, 4.0);
    let hit = |pos: egui::Pos2| (view.x_to_beat(lane, pos.x) < 1.0).then_some(7);
    let mut time = 0.0;
    let mut out = Vec::new();
    for &x in xs {
        let pos = egui::pos2(x, 10.0);
        for button in [None, Some(true), Some(false)] {
            time += 0.02;
            let mut events = vec![egui::Event::PointerMoved(pos)];
            if let Some(pressed) = button {
                events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let input = egui::RawInput {
                time: Some(time),
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(200.0, 200.0),
                )),
                events,
                ..Default::default()
            };
            let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    let response = ui.interact(lane, egui::Id::new("lane"), egui::Sense::click());
                    let click = lane_click(ui, "lane", &response, view, lane, 4, hit);
                    if button == Some(false) {
                        out.push(click);
                    }
                });
            });
        }
    }
    out
}

/// A click on the clip then a quick click on empty space is two single
/// clicks, not a double-click that would create a clip there.
#[test]
fn a_clip_then_empty_space_is_no_double_click() {
    assert_eq!(
        clicks(&[10.0, 60.0]),
        [ListClick::Single, ListClick::Single]
    );
}

#[test]
fn two_clicks_on_one_target_are_a_double_click() {
    use ListClick::{Double, Single};
    // On the clip, anywhere on it.
    assert_eq!(clicks(&[5.0, 20.0]), [Single, Double]);
    // Empty space within one grid cell (1/4 beat = 6.25 px).
    assert_eq!(clicks(&[60.0, 61.0]), [Single, Double]);
    // Empty space a cell apart.
    assert_eq!(clicks(&[60.0, 70.0]), [Single, Single]);
}
