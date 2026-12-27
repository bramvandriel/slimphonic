//! The shared automation-lane gestures through real pointer input: called directly for the
//! owner-independence check, and through the piano roll's clip-bound lane with the app
//! applying the actions as its window loop does.

use super::*;
use crate::lane_owner::LaneOwner;
use crate::midi_clip::{LowerLane, MidiAutomationTarget};
use crate::piano_roll::{draw_panel, EditorTime};

/// Ctrl as egui-winit reports it on Linux.
const CTRL: egui::Modifiers = egui::Modifiers {
    ctrl: true,
    command: true,
    ..egui::Modifiers::NONE
};

const TARGET: MidiAutomationTarget = MidiAutomationTarget::ModWheel;

fn button(pos: egui::Pos2, pressed: bool, modifiers: egui::Modifiers) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers,
    }
}

/// Frames of a press at `from`, a drag in steps to `to`, and the release.
fn drag_events(
    from: egui::Pos2,
    to: egui::Pos2,
    modifiers: egui::Modifiers,
) -> Vec<Vec<egui::Event>> {
    let mut frames = vec![vec![
        egui::Event::PointerMoved(from),
        button(from, true, modifiers),
    ]];
    for step in 1..=10 {
        let pos = from + (to - from) * (step as f32 / 10.0);
        frames.push(vec![egui::Event::PointerMoved(pos)]);
    }
    frames.push(vec![button(to, false, modifiers)]);
    frames.push(Vec::new());
    frames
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

/// An app with one MIDI clip whose Mod Wheel lane holds a 4-beat instance at beat 0.
fn app_with_lane() -> (SlimphonicApp, u64) {
    let mut app = SlimphonicApp::for_test();
    let midi_id = app.create_midi_clip(None);
    app.add_midi_clip_automation_at(midi_id, TARGET, 0.0, 4.0);
    app.midi_library
        .iter_mut()
        .find(|c| c.id == midi_id)
        .unwrap()
        .lower_lane = LowerLane::Automation(TARGET);
    (app, midi_id)
}

fn lane_owner(midi_id: u64) -> LaneOwner {
    LaneOwner::MidiLane {
        midi_clip_id: midi_id,
        target: TARGET,
    }
}

fn lane_instances(app: &SlimphonicApp, midi_id: u64) -> Vec<(u64, f32, f32)> {
    app.automation_instances_of(&lane_owner(midi_id))
        .unwrap()
        .iter()
        .map(|i| {
            (
                i.id,
                i.start_beat,
                i.effective_length(&app.automation_library),
            )
        })
        .collect()
}

/// A piano roll window's clip-bound lane driven frame by frame.
struct PianoRollRig {
    ctx: egui::Context,
    time: f64,
    midi_id: u64,
    lane: egui::Rect,
    lane_id: egui::Id,
    tool: crate::ui::widgets::EditTool,
}

impl PianoRollRig {
    fn new(app: &mut SlimphonicApp, midi_id: u64) -> Self {
        let mut rig = Self {
            ctx: crate::fonts::context(),
            time: 0.0,
            midi_id,
            lane: egui::Rect::NOTHING,
            lane_id: egui::Id::NULL,
            tool: crate::ui::widgets::EditTool::Edit,
        };
        rig.frame(app, Vec::new(), egui::Modifiers::NONE);
        rig.frame(app, Vec::new(), egui::Modifiers::NONE);
        rig
    }

    /// One frame; the lane's actions are applied to `app` after the draw, as the window
    /// loop does.
    fn frame(
        &mut self,
        app: &mut SlimphonicApp,
        events: Vec<egui::Event>,
        modifiers: egui::Modifiers,
    ) {
        self.time += 0.05;
        let mut actions = Vec::new();
        let mut lane = self.lane;
        let mut lane_id = self.lane_id;
        let mut snap_enabled = false;
        let midi_id = self.midi_id;
        let mut tool = self.tool;
        let _ = crate::headless_frame::run_frame(
            &self.ctx,
            raw_input(self.time, events, modifiers),
            |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    lane_id = ui.id().with("piano_roll_velocity_lane");
                    let clip = app
                        .midi_library
                        .iter_mut()
                        .find(|c| c.id == midi_id)
                        .unwrap();
                    actions = draw_panel(
                        ui,
                        clip,
                        crate::time_signature::TimeSignature::COMMON,
                        &[],
                        None,
                        EditorTime::default(),
                        None,
                        120.0,
                        &app.automation_library,
                        &[],
                        4,
                        None,
                        crate::computer_keyboard::DEFAULT_KEY,
                        &mut snap_enabled,
                        &mut tool,
                        |_note: u8| false,
                        |_pitch: u8, _vel: u8| {},
                        |_pitch: u8| {},
                    )
                    .automation_actions;
                    if let Some(r) = ui.ctx().read_response(lane_id) {
                        lane = r.rect;
                    }
                });
            },
        );
        self.lane = lane;
        self.lane_id = lane_id;
        app.apply_lane_actions(actions);
    }

    fn drag(
        &mut self,
        app: &mut SlimphonicApp,
        from: egui::Pos2,
        to: egui::Pos2,
        modifiers: egui::Modifiers,
    ) {
        self.frame(app, vec![egui::Event::PointerMoved(from)], modifiers);
        for events in drag_events(from, to, modifiers) {
            self.frame(app, events, modifiers);
        }
    }

    /// The point `beat` into the lane, near its top (clear of the curve and its points).
    fn at(&self, app: &SlimphonicApp, beat: f32) -> egui::Pos2 {
        let clip = app
            .midi_library
            .iter()
            .find(|c| c.id == self.midi_id)
            .unwrap();
        let pixels_per_beat = (self.lane.width() - 44.0) / (clip.visible_bars * 4.0);
        egui::pos2(
            self.lane.left() + 44.0 + beat * pixels_per_beat,
            self.lane.top() + 8.0,
        )
    }
}

#[test]
fn the_piano_rolls_automation_lane_ctrl_drag_copies_an_instance() {
    let (mut app, midi_id) = app_with_lane();
    let mut rig = PianoRollRig::new(&mut app, midi_id);
    let steps = app.undo.undo_stack.len();
    let (from, to) = (rig.at(&app, 2.0), rig.at(&app, 6.0));
    rig.drag(&mut app, from, to, CTRL);
    let lane = lane_instances(&app, midi_id);
    assert_eq!(lane.len(), 2, "the original stays and a copy is made");
    let mut starts: Vec<f32> = lane.iter().map(|i| i.1).collect();
    starts.sort_by(f32::total_cmp);
    assert_eq!(starts[0], 0.0);
    assert!(
        (starts[1] - 4.0).abs() < 0.1,
        "the other moved 4 beats: {starts:?}"
    );
    assert_eq!(app.undo.undo_stack.len(), steps + 1, "one undo step");
    app.undo();
    assert_eq!(lane_instances(&app, midi_id).len(), 1);
}

#[test]
fn under_listen_a_primary_drag_in_the_piano_rolls_lane_changes_nothing_but_the_menu_actions_stand()
{
    let (mut app, midi_id) = app_with_lane();
    let mut rig = PianoRollRig::new(&mut app, midi_id);
    rig.tool = crate::ui::widgets::EditTool::Listen;
    let before = lane_instances(&app, midi_id);
    let steps = app.undo.undo_stack.len();
    // A body drag with the copy modifier and an edge trim.
    for (from, to, modifiers) in [(2.0, 6.0, CTRL), (3.98, 5.98, egui::Modifiers::NONE)] {
        let (from, to) = (rig.at(&app, from), rig.at(&app, to));
        rig.drag(&mut app, from, to, modifiers);
    }
    assert_eq!(lane_instances(&app, midi_id), before);
    assert_eq!(app.undo.undo_stack.len(), steps);
}

#[test]
fn the_piano_rolls_automation_lane_trims_an_instance_edge() {
    let (mut app, midi_id) = app_with_lane();
    let mut rig = PianoRollRig::new(&mut app, midi_id);
    let steps = app.undo.undo_stack.len();
    let (from, to) = (rig.at(&app, 3.98), rig.at(&app, 5.98));
    rig.drag(&mut app, from, to, egui::Modifiers::NONE);
    let lane = lane_instances(&app, midi_id);
    assert_eq!(lane.len(), 1);
    assert!(
        (lane[0].2 - 6.0).abs() < 0.1,
        "the right edge moved out: {lane:?}"
    );
    assert_eq!(lane[0].1, 0.0);
    assert_eq!(app.undo.undo_stack.len(), steps + 1, "one undo step");
    app.undo();
    assert_eq!(lane_instances(&app, midi_id)[0].2, 4.0);
}

#[test]
fn the_piano_rolls_lane_and_the_tracks_lane_return_the_same_actions_for_the_same_gesture() {
    let (app, midi_id) = app_with_lane();
    let instances = app
        .automation_instances_of(&lane_owner(midi_id))
        .unwrap()
        .clone();
    let y = 8.0;
    let gestures = [
        // A body drag with the copy modifier, an edge trim, a double-click, an eraser click.
        (
            drag_events(egui::pos2(200.0, y), egui::pos2(450.0, y), CTRL),
            CTRL,
            None,
        ),
        (
            drag_events(
                egui::pos2(398.0, y),
                egui::pos2(500.0, y),
                egui::Modifiers::NONE,
            ),
            egui::Modifiers::NONE,
            None,
        ),
        (
            [(200.0, true), (200.0, false), (200.0, true), (200.0, false)]
                .map(|(x, down)| {
                    vec![
                        egui::Event::PointerMoved(egui::pos2(x, y)),
                        button(egui::pos2(x, y), down, egui::Modifiers::NONE),
                    ]
                })
                .to_vec(),
            egui::Modifiers::NONE,
            None,
        ),
        (
            vec![Vec::new()],
            egui::Modifiers::NONE,
            Some(EraserStroke {
                stroke: (egui::pos2(300.0, y), egui::pos2(300.0, y)),
                click: true,
            }),
        ),
    ];
    let run = |owner: LaneOwner| -> Vec<String> {
        let ctx = crate::fonts::context();
        let mut time = 0.0;
        let mut seen = Vec::new();
        // Widgets are known to egui from the second frame on.
        let warm_up = [(vec![Vec::new(), Vec::new()], egui::Modifiers::NONE, None)];
        for (frames, modifiers, eraser) in warm_up.iter().chain(gestures.iter()) {
            for events in frames {
                time += 0.05;
                let _ = crate::headless_frame::run_frame(
                    &ctx,
                    raw_input(time, events.clone(), *modifiers),
                    |ui| {
                        egui::CentralPanel::default().show_inside(ui, |ui| {
                            let rect = egui::Rect::from_min_size(
                                egui::pos2(0.0, 0.0),
                                egui::vec2(800.0, 100.0),
                            );
                            let response = ui.interact(
                                rect,
                                egui::Id::new("lane"),
                                egui::Sense::click_and_drag(),
                            );
                            let geo = LaneGeometry {
                                view: TimelineView::new(2.0, 0.0, 4.0),
                                rect,
                                library: &app.automation_library,
                                grid: crate::span_edit::SnapGrid::new(
                                    4,
                                    crate::time_signature::TimeSignature::COMMON,
                                ),
                                snap: false,
                            };
                            let mut actions = automation_lane_gestures(
                                ui, &response, &owner, &instances, &geo, *eraser,
                            );
                            for action in &mut actions {
                                if let LaneAction::OpenEditor { rect, .. } = action {
                                    // Only the main window's lane says where the clip is.
                                    assert_eq!(rect.take().is_some(), owner == LaneOwner::Track(0));
                                }
                            }
                            let owner_text = format!("{owner:?}");
                            seen.extend(
                                actions
                                    .iter()
                                    .map(|a| format!("{a:?}").replace(&owner_text, "OWNER")),
                            );
                        });
                    },
                );
            }
        }
        seen
    };
    let on_a_track = run(LaneOwner::Track(0));
    let in_a_clip = run(lane_owner(midi_id));
    assert_eq!(on_a_track, in_a_clip);
    for kind in ["Body", "Trim", "OpenEditor", "Erase(Instance"] {
        assert!(
            on_a_track.iter().any(|a| a.contains(kind)),
            "the gesture produced a {kind} action: {on_a_track:?}"
        );
    }
}

const SHIFT: egui::Modifiers = egui::Modifiers {
    shift: true,
    ..egui::Modifiers::NONE
};

/// The library clip behind the first instance, given two points at 40 % and 60 %.
fn give_the_clip_two_points(app: &mut SlimphonicApp, instances: &[AutomationClipInstance]) -> u64 {
    let clip_id = instances[0].clip_id;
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
    clip_id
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

fn secondary(pos: egui::Pos2, pressed: bool, modifiers: egui::Modifiers) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Secondary,
        pressed,
        modifiers,
    }
}

impl PianoRollRig {
    fn menu_rect(&self) -> Option<egui::Rect> {
        let id = self.lane_id.with("point_menu").with("menu");
        self.ctx.memory(|m| m.area_rect(id))
    }

    /// Shift+right-clicks down the first point's column until its menu opens (the lane's
    /// vertical mapping is the lane's own business).
    fn open_first_point_menu(&mut self, app: &mut SlimphonicApp) -> egui::Rect {
        let x = self.at(app, 0.0).x + 1.0;
        let mut y = self.lane.top() + 2.0;
        while self.menu_rect().is_none() {
            assert!(y < self.lane.bottom(), "no point menu opened");
            let pos = egui::pos2(x, y);
            self.frame(app, vec![egui::Event::PointerMoved(pos)], SHIFT);
            self.frame(app, vec![secondary(pos, true, SHIFT)], SHIFT);
            self.frame(app, vec![secondary(pos, false, SHIFT)], SHIFT);
            self.frame(app, Vec::new(), SHIFT);
            y += 3.0;
        }
        self.frame(app, Vec::new(), egui::Modifiers::NONE);
        self.menu_rect().unwrap()
    }

    fn click(&mut self, app: &mut SlimphonicApp, pos: egui::Pos2) {
        self.frame(
            app,
            vec![egui::Event::PointerMoved(pos)],
            egui::Modifiers::NONE,
        );
        self.frame(
            app,
            vec![button(pos, true, egui::Modifiers::NONE)],
            egui::Modifiers::NONE,
        );
        self.frame(
            app,
            vec![button(pos, false, egui::Modifiers::NONE)],
            egui::Modifiers::NONE,
        );
        self.frame(app, Vec::new(), egui::Modifiers::NONE);
    }

    fn type_text(&mut self, app: &mut SlimphonicApp, erase: usize, text: &str) {
        for _ in 0..erase {
            for events in key_press(egui::Key::Backspace) {
                self.frame(app, events, egui::Modifiers::NONE);
            }
        }
        self.frame(
            app,
            vec![egui::Event::Text(text.to_string())],
            egui::Modifiers::NONE,
        );
        for events in key_press(egui::Key::Enter) {
            self.frame(app, events, egui::Modifiers::NONE);
        }
        self.frame(app, Vec::new(), egui::Modifiers::NONE);
    }
}

#[test]
fn set_value_on_the_piano_rolls_lane() {
    let (mut app, midi_id) = app_with_lane();
    let instances = app
        .automation_instances_of(&lane_owner(midi_id))
        .unwrap()
        .clone();
    let clip_id = give_the_clip_two_points(&mut app, &instances);
    let mut rig = PianoRollRig::new(&mut app, midi_id);
    let steps = app.undo.undo_stack.len();
    let menu = rig.open_first_point_menu(&mut app);
    rig.click(&mut app, menu.min + egui::vec2(12.0, 12.0));
    rig.frame(&mut app, Vec::new(), egui::Modifiers::NONE);
    rig.type_text(&mut app, 2, "75");
    assert_eq!(point_value(&app, clip_id, 1), 75.0);
    assert_eq!(point_value(&app, clip_id, 2), 60.0);
    assert_eq!(app.undo.undo_stack.len(), steps + 1, "one undo step");
    app.undo();
    assert_eq!(point_value(&app, clip_id, 1), 40.0);
}

#[test]
fn set_value_on_the_tracks_lane() {
    let (mut app, midi_id) = app_with_lane();
    let instances = app
        .automation_instances_of(&lane_owner(midi_id))
        .unwrap()
        .clone();
    let clip_id = give_the_clip_two_points(&mut app, &instances);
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
                    &LaneOwner::Track(0),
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
    run(&mut app, Vec::new(), egui::Modifiers::NONE);
    run(&mut app, Vec::new(), egui::Modifiers::NONE);
    run(&mut app, vec![egui::Event::PointerMoved(first)], SHIFT);
    run(&mut app, vec![secondary(first, true, SHIFT)], SHIFT);
    run(&mut app, vec![secondary(first, false, SHIFT)], SHIFT);
    run(&mut app, Vec::new(), egui::Modifiers::NONE);
    let menu = run(&mut app, Vec::new(), egui::Modifiers::NONE);
    let menu_rect = menu.expect("the point menu is open");
    let entry = menu_rect.min + egui::vec2(12.0, 12.0);
    let none = egui::Modifiers::NONE;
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
