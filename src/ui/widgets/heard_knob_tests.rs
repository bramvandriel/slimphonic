//! Test-only: a parameter knob draws the heard value while an Add/Multiply lane is current
//! and edits the set value.

use super::*;
use crate::atomic_value::{with_shown_block, LANE_ADJUST};

fn control_with_heard_100() -> crate::effects::EffectControl {
    let controls = crate::ui::panel_probe::probe_controls_from([("Level", 0.0, 100.0, 0.0)]);
    let control = controls[0].clone();
    control.heard.set_lanes(LANE_ADJUST);
    control.heard.stamp(&control.value, 10, 100.0);
    control
}

/// One frame of the knob after `events`; the pointer line's end point (the white 1.5 px line).
fn pointer_end(
    ctx: &egui::Context,
    control: &crate::effects::EffectControl,
    events: Vec<egui::Event>,
) -> (egui::Pos2, egui::Rect) {
    let mut knob_rect = egui::Rect::NOTHING;
    let out = crate::headless_frame::run_frame(
        ctx,
        egui::RawInput {
            events,
            ..Default::default()
        },
        |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                knob_rect = knob_control_ui(
                    ui,
                    egui::Id::new("heard_knob"),
                    control,
                    KnobSize::M,
                    KnobFormat::Raw {
                        decimals: 1,
                        suffix: "",
                    },
                )
                .rect;
            });
        },
    );
    let end = out
        .shapes
        .iter()
        .find_map(|c| match &c.shape {
            egui::Shape::LineSegment { points, stroke }
                if stroke.width == 1.5 && stroke.color == egui::Color32::WHITE =>
            {
                Some(points[1])
            }
            _ => None,
        })
        .expect("a pointer line");
    (end, knob_rect)
}

#[test]
fn the_knob_points_at_the_heard_value_and_returns_to_the_set_value_after() {
    let ctx = crate::fonts::context();
    let heard = control_with_heard_100();
    let at_base = pointer_end(&ctx, &heard, Vec::new()).0;
    let shown = with_shown_block(10, || pointer_end(&ctx, &heard, Vec::new()).0);
    let at_100 = {
        let full = crate::ui::panel_probe::probe_controls_from([("Level", 0.0, 100.0, 100.0)]);
        pointer_end(&ctx, &full[0], Vec::new()).0
    };
    assert_ne!(shown, at_base, "moved by the lane");
    assert_eq!(shown, at_100, "to the heard value's angle");
    let later = with_shown_block(10_000, || pointer_end(&ctx, &heard, Vec::new()).0);
    assert_eq!(later, at_base, "back at the set value");
}

#[test]
fn a_drag_on_a_heard_knob_starts_from_the_set_value_and_leaves_the_stamp() {
    let ctx = crate::fonts::context();
    let control = control_with_heard_100();
    let center = with_shown_block(10, || pointer_end(&ctx, &control, Vec::new()).1).center();
    let up = center - egui::vec2(0.0, 20.0);
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    for events in [
        vec![egui::Event::PointerMoved(center)],
        vec![button(center, true)],
        vec![egui::Event::PointerMoved(up)],
        vec![button(up, false)],
    ] {
        with_shown_block(10, || pointer_end(&ctx, &control, events));
    }
    let value = control.value.get();
    // Up from the base 0 is a few units; up from the heard 100 would stay at 100.
    assert!(value > 0.0 && value < 50.0, "got {value}");
    assert_eq!(
        control.heard.at(10),
        Some(100.0),
        "the stamp is the audio pass's"
    );
}
