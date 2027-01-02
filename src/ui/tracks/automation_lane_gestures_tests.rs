//! The automation-lane gestures through real pointer input.

use super::*;
use crate::lane_owner::LaneOwner;

const SHIFT: egui::Modifiers = egui::Modifiers {
    shift: true,
    ..egui::Modifiers::NONE
};

fn button(pos: egui::Pos2, pressed: bool, modifiers: egui::Modifiers) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers,
    }
}

fn secondary(pos: egui::Pos2, pressed: bool, modifiers: egui::Modifiers) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Secondary,
        pressed,
        modifiers,
    }
}

fn raw_input(time: f64, events: Vec<egui::Event>, modifiers: egui::Modifiers) -> egui::RawInput {
    egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(900.0, 700.0),
        )),
        time: Some(time),
        events,
        modifiers,
        ..Default::default()
    }
}

fn key_press(key: egui::Key) -> Vec<Vec<egui::Event>> {
    [true, false]
        .map(|pressed| {
            vec![egui::Event::Key {
                key,
                physical_key: Some(key),
                pressed,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }]
        })
        .to_vec()
}

fn point_value(app: &SlimphonicApp, clip_id: u64, point_id: u64) -> f32 {
    app.automation_library
        .iter()
        .find(|c| c.id == clip_id)
        .unwrap()
        .points
        .iter()
        .find(|p| p.id == point_id)
        .unwrap()
        .value
}

#[test]
fn set_value_on_the_tracks_lane() {
    let mut app = SlimphonicApp::for_test();
    let track = app.add_automation_track();
    let clip_id = app.create_automation_clip(4.0);
    app.create_automation_instance(track, clip_id, 0.0);
    let clip = app
        .automation_library
        .iter_mut()
        .find(|c| c.id == clip_id)
        .unwrap();
    let point = |id, time_beats, value| automation::AutomationPoint {
        id,
        time_beats,
        value,
        tension: 0.0,
    };
    clip.points = vec![point(1, 0.0, 40.0), point(2, 4.0, 60.0)];
    clip.next_point_id = 3;
    let instances = app.tracks[track].automation_instances.clone();
    let ctx = crate::fonts::context();
    let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 100.0));
    let view = TimelineView::new(2.0, 0.0, 4.0);
    let inst_rect = automation_instance_rect(view, rect, &instances[0], &app.automation_library)
        .expect("the instance is on screen");
    let map = AutomationLaneMap::new(
        inst_rect,
        instances[0].trim_start,
        instances[0].effective_length(&app.automation_library),
    );
    let first = egui::pos2(map.beat_to_x(0.0) + 1.0, map.value_to_y(40.0));
    let mut time = 0.0;
    let steps = app.undo.undo_stack.len();
    let mut run = |app: &mut SlimphonicApp, events: Vec<egui::Event>, modifiers| {
        time += 0.05;
        let mut actions = Vec::new();
        let _ = crate::headless_frame::run_frame(&ctx, raw_input(time, events, modifiers), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let response =
                    ui.interact(rect, egui::Id::new("lane"), egui::Sense::click_and_drag());
                let geo = LaneGeometry {
                    view,
                    rect,
                    library: &app.automation_library,
                    grid: crate::span_edit::SnapGrid::new(
                        4,
                        crate::time_signature::TimeSignature::COMMON,
                    ),
                    snap: false,
                };
                actions = automation_lane_gestures(
                    ui,
                    &response,
                    &LaneOwner::Track(track),
                    &instances,
                    &geo,
                    None,
                );
            });
        });
        let menu =
            ctx.memory(|m| m.area_rect(egui::Id::new("lane").with("point_menu").with("menu")));
        for action in actions {
            if let LaneAction::Point(edit) = action {
                app.apply_automation_point_edit(edit);
            }
        }
        menu
    };
    let none = egui::Modifiers::NONE;
    run(&mut app, Vec::new(), none);
    run(&mut app, Vec::new(), none);
    run(&mut app, vec![egui::Event::PointerMoved(first)], SHIFT);
    run(&mut app, vec![secondary(first, true, SHIFT)], SHIFT);
    run(&mut app, vec![secondary(first, false, SHIFT)], SHIFT);
    run(&mut app, Vec::new(), none);
    let menu = run(&mut app, Vec::new(), none);
    let menu_rect = menu.expect("the point menu is open");
    let entry = menu_rect.min + egui::vec2(12.0, 12.0);
    run(&mut app, vec![egui::Event::PointerMoved(entry)], none);
    run(&mut app, vec![button(entry, true, none)], none);
    run(&mut app, vec![button(entry, false, none)], none);
    run(&mut app, Vec::new(), none);
    run(&mut app, Vec::new(), none);
    for _ in 0..2 {
        for events in key_press(egui::Key::Backspace) {
            run(&mut app, events, none);
        }
    }
    run(&mut app, vec![egui::Event::Text("10".to_string())], none);
    for events in key_press(egui::Key::Enter) {
        run(&mut app, events, none);
    }
    run(&mut app, Vec::new(), none);
    assert_eq!(point_value(&app, clip_id, 1), 10.0);
    assert_eq!(point_value(&app, clip_id, 2), 60.0);
    assert_eq!(app.undo.undo_stack.len(), steps + 1, "one undo step");
}
