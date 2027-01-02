//! A controller's lane through real frames: showing it writes nothing, the curve editor's
//! gestures write the clip's curve, and each is one step of the roll's own undo.

use super::performance_pane::GEOMETRY;
use super::pointer_and_key_tests::{press_move_release, undo_depth, Harness};
use super::*;
use crate::edit_history::UndoStep;

fn values(clip: &MidiClip) -> Vec<Vec<f32>> {
    let value = |c: &ControllerCurve| c.points.iter().map(|p| p.value).collect();
    clip.controllers.iter().map(value).collect()
}

fn click(h: &mut Harness, clip: &mut MidiClip, at: egui::Pos2, button: egui::PointerButton) {
    for pressed in [true, false] {
        let press = egui::Event::PointerButton {
            pos: at,
            button,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        h.frame(clip, vec![egui::Event::PointerMoved(at), press]);
    }
}

#[test]
fn the_controller_lane_writes_the_clips_curve_and_undoes_in_the_roll() {
    let mut h = Harness::new();
    let mut clip = MidiClip::new(1, "Wheel".to_string());
    clip.lower_lane = LowerLane::Automation(MidiAutomationTarget::PitchBend);
    h.frame(&mut clip, Vec::new());
    h.frame(&mut clip, Vec::new());
    assert!(clip.controllers.is_empty(), "showing a lane adds nothing");
    assert_eq!(undo_depth(&clip), 0);

    let lane = GEOMETRY.get(&h.ctx, "lane_grid");
    let at = egui::pos2(lane.left() + 100.0, lane.top() + 40.0);
    let primary = egui::PointerButton::Primary;

    // Listen edits nothing.
    h.mode = EditTool::Listen;
    click(&mut h, &mut clip, at, primary);
    click(&mut h, &mut clip, at, primary);
    assert!(clip.controllers.is_empty());
    h.mode = EditTool::Edit;
    h.time += 1.0;
    h.frame(&mut clip, Vec::new());

    click(&mut h, &mut clip, at, primary);
    click(&mut h, &mut clip, at, primary);
    let added = values(&clip);
    assert_eq!(added[0].len(), 1, "a double-click adds the first point");
    assert_eq!(undo_depth(&clip), 1);

    h.time += 1.0;
    let lower = at + egui::vec2(60.0, 80.0);
    press_move_release(&mut h, &mut clip, at, lower);
    let moved = values(&clip);
    assert!(moved[0][0] < added[0][0], "{moved:?} from {added:?}");
    assert_eq!(undo_depth(&clip), 2, "one step per drag");

    h.time += 1.0;
    click(&mut h, &mut clip, lower, egui::PointerButton::Secondary);
    assert!(
        clip.controllers.is_empty(),
        "the last point takes the curve"
    );

    for expected in [moved, added.clone(), Vec::new()] {
        clip.step_history(UndoStep::Undo);
        assert_eq!(values(&clip), expected);
    }
    clip.step_history(UndoStep::Redo);
    assert_eq!(values(&clip), added);
}
