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
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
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
}

impl PianoRollRig {
    fn new(app: &mut SlimphonicApp, midi_id: u64) -> Self {
        let mut rig = Self {
            ctx: egui::Context::default(),
            time: 0.0,
            midi_id,
            lane: egui::Rect::NOTHING,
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
        let mut snap_enabled = false;
        let midi_id = self.midi_id;
        let _ = self
            .ctx
            .run(raw_input(self.time, events, modifiers), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let lane_id = ui.id().with("piano_roll_velocity_lane");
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
                        &app.automation_library,
                        &[],
                        4,
                        None,
                        &mut snap_enabled,
                        |_note: u8| false,
                        |_pitch: u8, _vel: u8| {},
                        |_pitch: u8| {},
                    )
                    .automation_actions;
                    if let Some(r) = ui.ctx().read_response(lane_id) {
                        lane = r.rect;
                    }
                });
            });
        self.lane = lane;
        app.apply_midi_lane_actions(actions);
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
    let steps = app.app_undo_stack.len();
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
    assert_eq!(app.app_undo_stack.len(), steps + 1, "one undo step");
    app.undo();
    assert_eq!(lane_instances(&app, midi_id).len(), 1);
}

#[test]
fn the_piano_rolls_automation_lane_trims_an_instance_edge() {
    let (mut app, midi_id) = app_with_lane();
    let mut rig = PianoRollRig::new(&mut app, midi_id);
    let steps = app.app_undo_stack.len();
    let (from, to) = (rig.at(&app, 3.98), rig.at(&app, 5.98));
    rig.drag(&mut app, from, to, egui::Modifiers::NONE);
    let lane = lane_instances(&app, midi_id);
    assert_eq!(lane.len(), 1);
    assert!(
        (lane[0].2 - 6.0).abs() < 0.1,
        "the right edge moved out: {lane:?}"
    );
    assert_eq!(lane[0].1, 0.0);
    assert_eq!(app.app_undo_stack.len(), steps + 1, "one undo step");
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
        let ctx = egui::Context::default();
        let mut time = 0.0;
        let mut seen = Vec::new();
        // Widgets are known to egui from the second frame on.
        let warm_up = [(vec![Vec::new(), Vec::new()], egui::Modifiers::NONE, None)];
        for (frames, modifiers, eraser) in warm_up.iter().chain(gestures.iter()) {
            for events in frames {
                time += 0.05;
                let _ = ctx.run(raw_input(time, events.clone(), *modifiers), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let rect = egui::Rect::from_min_size(
                            egui::pos2(0.0, 0.0),
                            egui::vec2(800.0, 100.0),
                        );
                        let response =
                            ui.interact(rect, egui::Id::new("lane"), egui::Sense::click_and_drag());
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
                        let actions = automation_lane_gestures(
                            ui, &response, &owner, &instances, &geo, *eraser,
                        );
                        let owner_text = format!("{owner:?}");
                        seen.extend(
                            actions
                                .iter()
                                .map(|a| format!("{a:?}").replace(&owner_text, "OWNER")),
                        );
                    });
                });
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
