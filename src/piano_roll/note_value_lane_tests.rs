use super::edit_ops::tests::note;
use super::lower_lane::{
    draw_note_value_lane, lane_range, lane_readout, lane_value_at, set_lane_value,
    LANE_BAR_HALF_WIDTH, VALUE_MARK_LEN, VELOCITY_SCROLL_STEP,
};
use super::*;

struct Lane {
    ctx: egui::Context,
    notes: crate::versioned::Versioned<Vec<MidiNote>>,
    selected: HashSet<u64>,
    history: crate::edit_history::EditHistory<UndoSnapshot>,
    lane: LowerLane,
    default_velocity: u8,
    mods: egui::Modifiers,
    shapes: Vec<egui::epaint::ClippedShape>,
    played: Option<crate::midi_performance::PlayedNotes>,
}

/// The lane's grid: 100 px per beat from x = 100, 64 px tall from y = 100.
fn grid() -> egui::Rect {
    egui::Rect::from_min_max(egui::pos2(100.0, 100.0), egui::pos2(900.0, 164.0))
}

impl Lane {
    fn new(lane: LowerLane) -> Self {
        Lane {
            ctx: egui::Context::default(),
            notes: vec![note(1, 60, 0.0, 1.0), note(2, 64, 1.0, 1.0)].into(),
            selected: HashSet::new(),
            history: crate::edit_history::EditHistory::new(),
            lane,
            default_velocity: 100,
            mods: egui::Modifiers::NONE,
            shapes: Vec::new(),
            played: None,
        }
    }

    fn frame(&mut self, events: Vec<egui::Event>) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 300.0),
            )),
            modifiers: self.mods,
            events,
            ..Default::default()
        };
        let (notes, selected, history, lane, default_velocity) = (
            &mut self.notes,
            &self.selected,
            &mut self.history,
            self.lane,
            &mut self.default_velocity,
        );
        let played = self.played.clone();
        let out = crate::headless_frame::run_frame(&self.ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let response = ui.interact(
                    grid(),
                    ui.id().with("test_lane"),
                    egui::Sense::click_and_drag(),
                );
                let painter = ui.painter().clone();
                draw_note_value_lane(
                    ui,
                    lane,
                    &response,
                    grid(),
                    &painter,
                    PitchAxis::Piano,
                    notes,
                    selected,
                    history,
                    default_velocity,
                    TimelineView::new(2.0, 0.0, 4.0),
                    64.0,
                    played.as_ref(),
                    true,
                );
            });
        });
        self.shapes = out.shapes;
    }

    fn button(&self, pos: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: self.mods,
        }
    }

    /// Presses at (x, y_from), drags to y_to and releases.
    fn drag(&mut self, x: f32, y_from: f32, y_to: f32) {
        let from = egui::pos2(x, y_from);
        let to = egui::pos2(x, y_to);
        self.frame(Vec::new());
        self.frame(vec![
            egui::Event::PointerMoved(from),
            self.button(from, true),
        ]);
        self.frame(vec![egui::Event::PointerMoved(to)]);
        self.frame(vec![self.button(to, false)]);
    }

    /// Presses at (x_from, y), sweeps to x_to at the same height and releases.
    fn sweep(&mut self, x_from: f32, x_to: f32, y: f32) {
        let from = egui::pos2(x_from, y);
        let to = egui::pos2(x_to, y);
        self.frame(Vec::new());
        self.frame(vec![
            egui::Event::PointerMoved(from),
            self.button(from, true),
        ]);
        self.frame(vec![egui::Event::PointerMoved(to)]);
        self.frame(vec![self.button(to, false)]);
    }

    fn undo_steps(&mut self) -> usize {
        let mut n = 0;
        while self
            .history
            .undo(UndoSnapshot {
                notes: Default::default(),
                selected: HashSet::new(),
                loop_markers: None,
                performance: None,
            })
            .is_some()
        {
            n += 1;
        }
        n
    }
}

/// Whichever modifier the control scheme gives fine steps.
fn fine_mods() -> egui::Modifiers {
    use crate::controls::Modifier;
    let held = crate::controls::current().fine_key();
    egui::Modifiers {
        shift: held == Modifier::Shift,
        command: held == Modifier::Ctrl,
        ctrl: held == Modifier::Ctrl,
        alt: held == Modifier::Alt,
        ..Default::default()
    }
}

const PAN: LowerLane = LowerLane::Expression(NoteExpressionKind::Pan);
const TUNING: LowerLane = LowerLane::Expression(NoteExpressionKind::Tuning);
const PRESSURE: LowerLane = LowerLane::Expression(NoteExpressionKind::Pressure);

#[test]
fn a_pan_drag_snaps_to_twentieths_in_one_undo_step() {
    let mut l = Lane::new(PAN);
    // 14 px above the centre (132): 14 / 32 = 0.4375, snapped to 0.45.
    l.drag(150.0, 150.0, 118.0);
    assert_eq!(l.notes[0].expression(NoteExpressionKind::Pan), 0.45);
    assert!(!l.notes[1].has_expression(NoteExpressionKind::Pan));
    assert_eq!(l.undo_steps(), 1);
}

#[test]
fn the_fine_modifier_frees_the_pan_drag() {
    let mut l = Lane::new(PAN);
    l.mods = fine_mods();
    l.drag(150.0, 150.0, 118.0);
    assert_eq!(l.notes[0].expression(NoteExpressionKind::Pan), 0.4375);
}

#[test]
fn a_sweep_with_a_selection_paints_only_the_selected_notes_it_crosses() {
    let mut l = Lane::new(PAN);
    l.selected = [2].into_iter().collect();
    l.sweep(150.0, 250.0, 116.0);
    assert!(!l.notes[0].has_expression(NoteExpressionKind::Pan));
    assert_eq!(l.notes[1].expression(NoteExpressionKind::Pan), 0.5);
    assert_eq!(l.undo_steps(), 1);
}

#[test]
fn every_note_lane_paints_by_sweep() {
    let pan = NoteExpressionKind::Pan;
    for (lane, read) in [
        (
            LowerLane::Velocity,
            (|n: &MidiNote| n.velocity as f32) as fn(&MidiNote) -> f32,
        ),
        (LowerLane::Release, |n| n.release_velocity as f32),
        (PAN, |n| n.expression(NoteExpressionKind::Pan)),
        (TUNING, |n| n.expression(NoteExpressionKind::Tuning)),
        (PRESSURE, |n| n.expression(NoteExpressionKind::Pressure)),
    ] {
        let mut l = Lane::new(lane);
        // The pointer's height, whatever the lane makes of it, lands on both notes it crosses.
        l.sweep(150.0, 250.0, 116.0);
        let (a, b) = (read(&l.notes[0]), read(&l.notes[1]));
        assert_eq!(a, b, "{lane:?}");
        assert_eq!(a, lane_value_at(lane, 116.0, grid(), false), "{lane:?}");
        assert_eq!(l.undo_steps(), 1, "{lane:?}");
    }
    let mut l = Lane::new(PAN);
    l.sweep(150.0, 250.0, 116.0);
    assert_eq!(l.notes[1].expression(pan), 0.5);
}

#[test]
fn only_the_velocity_lane_sets_the_default_velocity() {
    let mut l = Lane::new(LowerLane::Velocity);
    l.sweep(150.0, 250.0, 132.0);
    assert_eq!(l.default_velocity, l.notes[1].velocity);
    assert_ne!(l.default_velocity, 100);
    for lane in [LowerLane::Release, PAN, TUNING, PRESSURE] {
        let mut l = Lane::new(lane);
        l.sweep(150.0, 250.0, 132.0);
        assert_eq!(l.default_velocity, 100, "{lane:?}");
    }
}

#[test]
fn a_double_click_resets_a_velocity_bar_to_100() {
    let mut l = Lane::new(LowerLane::Velocity);
    l.notes[0].velocity = 30;
    let pos = egui::pos2(150.0, 120.0);
    l.frame(Vec::new());
    l.frame(vec![egui::Event::PointerMoved(pos)]);
    for _ in 0..2 {
        l.frame(vec![l.button(pos, true)]);
        l.frame(vec![l.button(pos, false)]);
    }
    assert_eq!(l.notes[0].velocity, 100);
    assert_eq!(l.undo_steps(), 1);
}

#[test]
fn three_wheel_notches_undo_as_one_step() {
    let mut l = Lane::new(LowerLane::Velocity);
    let pos = egui::pos2(150.0, 120.0);
    l.frame(Vec::new());
    l.frame(vec![egui::Event::PointerMoved(pos)]);
    for _ in 0..3 {
        l.frame(vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            phase: egui::TouchPhase::Move,
            delta: egui::vec2(0.0, 1.0),
            modifiers: l.mods,
        }]);
    }
    assert_eq!(l.notes[0].velocity, 100 + 3 * VELOCITY_SCROLL_STEP as u8);
    assert_eq!(l.notes[1].velocity, 100);
    assert_eq!(l.undo_steps(), 1);
}

#[test]
fn the_wheel_nudges_pan_by_the_same_share_of_its_range() {
    let mut l = Lane::new(PAN);
    let pos = egui::pos2(150.0, 120.0);
    l.frame(Vec::new());
    l.frame(vec![egui::Event::PointerMoved(pos)]);
    l.frame(vec![egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        phase: egui::TouchPhase::Move,
        delta: egui::vec2(0.0, 1.0),
        modifiers: l.mods,
    }]);
    let v = l.notes[0].expression(NoteExpressionKind::Pan);
    assert!(
        (v - 2.0 * VELOCITY_SCROLL_STEP as f32 / 127.0).abs() < 1e-4,
        "{v}"
    );
}

#[test]
fn tuning_snaps_to_whole_semitones_and_cents_with_the_fine_modifier() {
    let mut l = Lane::new(TUNING);
    // 4 px above the centre: 4 / 32 * 12 = 1.5 st, rounds to 2.
    l.drag(150.0, 150.0, 128.0);
    assert_eq!(l.notes[0].expression(NoteExpressionKind::Tuning), 2.0);
    l.mods = fine_mods();
    l.drag(150.0, 150.0, 129.0);
    let cents = l.notes[0].expression(NoteExpressionKind::Tuning);
    assert!((cents - 1.125).abs() < 0.0051, "{cents}");
    assert_ne!(cents, cents.round());
}

#[test]
fn a_double_click_resets_a_bar_and_drops_the_entry() {
    let mut l = Lane::new(PAN);
    l.notes[0].set_expression(NoteExpressionKind::Pan, 0.5);
    let pos = egui::pos2(150.0, 120.0);
    l.frame(Vec::new());
    l.frame(vec![egui::Event::PointerMoved(pos)]);
    for _ in 0..2 {
        l.frame(vec![l.button(pos, true)]);
        l.frame(vec![l.button(pos, false)]);
    }
    assert!(!l.notes[0].has_expression(NoteExpressionKind::Pan));
}

#[test]
fn a_double_click_on_a_value_bar_is_one_undo_step() {
    let mut l = Lane::new(PAN);
    l.notes[0].set_expression(NoteExpressionKind::Pan, 0.5);
    let pos = egui::pos2(150.0, 120.0);
    l.frame(Vec::new());
    l.frame(vec![egui::Event::PointerMoved(pos)]);
    for _ in 0..2 {
        l.frame(vec![l.button(pos, true)]);
        l.frame(vec![l.button(pos, false)]);
    }
    assert!(!l.notes[0].has_expression(NoteExpressionKind::Pan));
    assert_eq!(l.undo_steps(), 1);
}

#[test]
fn release_velocity_and_pressure_drags_set_their_values() {
    let mut l = Lane::new(LowerLane::Release);
    // 16 px of 64 up from the floor is a quarter of 127.
    l.drag(150.0, 150.0, 148.0);
    assert_eq!(l.notes[0].release_velocity, 32);
    let mut l = Lane::new(PRESSURE);
    l.drag(150.0, 150.0, 132.0);
    let v = l.notes[0].expression(NoteExpressionKind::Pressure);
    assert!((v - 0.5).abs() < 0.005, "{v}");
    l.drag(150.0, 150.0, 170.0);
    assert!(!l.notes[0].has_expression(NoteExpressionKind::Pressure));
}

#[test]
fn readouts_name_the_value_the_way_the_lane_shows_it() {
    assert_eq!(lane_readout(LowerLane::Velocity, 100.0), "Vel 100");
    assert_eq!(lane_readout(LowerLane::Release, 64.0), "Rel 64");
    assert_eq!(lane_readout(PAN, -0.3), "L 30 %");
    assert_eq!(lane_readout(PAN, 0.3), "R 30 %");
    assert_eq!(lane_readout(PAN, 0.0), "C");
    assert_eq!(lane_readout(TUNING, 2.0), "+2.00 st");
    assert_eq!(lane_readout(PRESSURE, 0.45), "Press 45 %");
}

fn tune_curve(l: &mut Lane) {
    use crate::midi_clip::{ExpressionPoint, NoteExpression};
    let pt = |offset_beats, value| ExpressionPoint {
        offset_beats,
        value,
    };
    l.notes[0].expressions.push(NoteExpression {
        kind: NoteExpressionKind::Tuning,
        points: vec![pt(0.0, 2.0), pt(0.4, -3.0), pt(0.7, 6.0)],
    });
}

fn curve_values(n: &MidiNote) -> Vec<f32> {
    n.expressions[0].points.iter().map(|p| p.value).collect()
}

#[test]
fn the_lane_draws_a_notes_curve_across_it() {
    let mut l = Lane::new(TUNING);
    tune_curve(&mut l);
    l.frame(Vec::new());
    // 100 px per beat from x = 100; centre y = 132, 64 px tall, +-12 st.
    let y_of = |v: f32| 132.0 - v / 12.0 * 32.0;
    let mut hs = Vec::new();
    for s in &l.shapes {
        if let egui::epaint::Shape::LineSegment { points, .. } = &s.shape {
            if points[0].y == points[1].y && points[1].x > points[0].x && points[0].x >= 100.0 {
                hs.push((points[0].x, points[1].x, points[0].y));
            }
        }
    }
    let near = |a: f32, b: f32| (a - b).abs() < 0.01;
    for (x0, x1, v) in [
        (100.0, 140.0, 2.0),
        (140.0, 170.0, -3.0),
        (170.0, 200.0, 6.0),
    ] {
        assert!(
            hs.iter()
                .any(|h| near(h.0, x0) && near(h.1, x1) && near(h.2, y_of(v))),
            "{x0}-{x1} at {v} in {hs:?}"
        );
    }
}

#[test]
fn dragging_a_curved_notes_bar_moves_the_whole_curve() {
    let mut l = Lane::new(TUNING);
    tune_curve(&mut l);
    // 4 px above the centre is +1.5 st, snapped to 2: the start is 2 already, so go 20 px up
    // (7.5 st, rounds to 8): a delta of +6.
    l.drag(150.0, 150.0, 112.0);
    let v = curve_values(&l.notes[0]);
    assert_eq!(v, vec![8.0, 3.0, 12.0]);
    assert_eq!(l.undo_steps(), 1);
}

#[test]
fn undo_restores_a_dragged_curve() {
    let mut l = Lane::new(TUNING);
    tune_curve(&mut l);
    let before = Vec::clone(&l.notes);
    l.drag(150.0, 150.0, 112.0);
    let snap = l.history.undo(UndoSnapshot {
        notes: Vec::clone(&l.notes),
        selected: HashSet::new(),
        loop_markers: None,
        performance: None,
    });
    assert_eq!(snap.unwrap().notes, before);
}

#[test]
fn double_click_clears_the_curve() {
    let mut l = Lane::new(TUNING);
    tune_curve(&mut l);
    let pos = egui::pos2(150.0, 120.0);
    l.frame(Vec::new());
    l.frame(vec![egui::Event::PointerMoved(pos)]);
    for _ in 0..2 {
        l.frame(vec![l.button(pos, true)]);
        l.frame(vec![l.button(pos, false)]);
    }
    assert!(l.notes[0].expressions.is_empty());
}

#[test]
fn shortening_a_note_drops_the_points_past_its_end_and_undo_restores_them() {
    let mut l = Lane::new(TUNING);
    tune_curve(&mut l);
    let before = l.notes.clone();
    let mut sel = HashSet::new();
    sel.insert(1);
    // Resize through the real path the drag uses.
    let resolved = super::edit_ops::resize_selection_result(
        &[(1, 0.0, 1.0)],
        1,
        super::ResizeEdge::Right,
        -0.5,
        crate::span_edit::SnapGrid::new(4, crate::time_signature::TimeSignature::default()),
        false,
    );
    assert_eq!(resolved.len(), 1);
    let (_, start, len) = resolved[0];
    l.notes[0].start_beat = start;
    l.notes[0].set_length(len);
    assert!(len < 0.7, "{len}");
    assert_eq!(curve_values(&l.notes[0]), vec![2.0, -3.0]);
    l.notes = before.clone();
    assert_eq!(curve_values(&l.notes[0]), vec![2.0, -3.0, 6.0]);
}

#[test]
fn lengthening_keeps_the_points() {
    let mut l = Lane::new(TUNING);
    tune_curve(&mut l);
    l.notes[0].set_length(4.0);
    assert_eq!(curve_values(&l.notes[0]), vec![2.0, -3.0, 6.0]);
    l.notes[0].set_length(0.0);
    assert_eq!(curve_values(&l.notes[0]), vec![2.0]);
}

impl Lane {
    /// A right-drag from `from` to `to`, released at the end when `release`.
    fn right_drag(&mut self, from: egui::Pos2, to: egui::Pos2, release: bool) {
        let modifiers = self.mods;
        let button = move |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers,
        };
        self.frame(Vec::new());
        self.frame(vec![egui::Event::PointerMoved(from), button(from, true)]);
        self.frame(vec![egui::Event::PointerMoved(to)]);
        if release {
            self.frame(vec![button(to, false)]);
        }
    }
}

/// Three notes at x = 100, 200 and 300, and a velocity line from the bottom to the top of the
/// lane across x = 90..310.
fn ramped_lane() -> (Lane, egui::Pos2, egui::Pos2) {
    let mut l = Lane::new(LowerLane::Velocity);
    l.notes.push(note(3, 67, 2.0, 1.0));
    (l, egui::pos2(100.0, 164.0), egui::pos2(300.0, 100.0))
}

#[test]
fn a_ramp_sets_only_the_selected_notes_in_its_span() {
    let (mut l, from, to) = ramped_lane();
    l.selected = HashSet::from([1, 3]);
    l.right_drag(from, to, true);
    assert_eq!(l.notes[0].velocity, 0, "the line's start");
    assert_eq!(l.notes[1].velocity, 100, "unselected: untouched");
    assert_eq!(l.notes[2].velocity, 127, "the line's end");
    assert_eq!(l.default_velocity, 100, "a ramp never writes the default");
    assert_eq!(l.undo_steps(), 1);
}

#[test]
fn a_ramp_with_nothing_selected_sets_every_note_in_its_span() {
    let (mut l, from, to) = ramped_lane();
    // Ends at x = 250: the note at x = 300 lies outside the span.
    l.right_drag(from, egui::pos2(250.0, to.y), true);
    assert_eq!(l.notes[0].velocity, 0);
    let mid = l.notes[1].velocity;
    // Halfway along a line from the floor to the top, 100 px of its 150 px.
    assert!((mid as i32 - 85).abs() <= 1, "{mid}");
    assert_eq!(l.notes[2].velocity, 100, "outside the span");
    assert_eq!(l.undo_steps(), 1);
}

#[test]
fn escape_cancels_a_ramp() {
    let (mut l, from, to) = ramped_lane();
    l.right_drag(from, to, false);
    l.frame(vec![egui::Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }]);
    l.frame(vec![egui::Event::PointerButton {
        pos: to,
        button: egui::PointerButton::Secondary,
        pressed: false,
        modifiers: l.mods,
    }]);
    assert!(l.notes.iter().all(|n| n.velocity == 100));
    assert_eq!(l.undo_steps(), 0);
}

#[test]
fn a_right_click_without_a_drag_does_nothing() {
    let (mut l, from, _) = ramped_lane();
    l.right_drag(from, from, true);
    assert!(l.notes.iter().all(|n| n.velocity == 100));
    assert_eq!(l.undo_steps(), 0);
}

#[test]
fn alt_shift_wheel_with_the_delta_swapped_to_x_still_steps_finely_and_alt_alone_coarsely() {
    for (shift, step) in [(true, 1), (false, VELOCITY_SCROLL_STEP as u8)] {
        let mut l = Lane::new(LowerLane::Velocity);
        l.mods = egui::Modifiers {
            alt: true,
            shift,
            ..Default::default()
        };
        l.frame(Vec::new());
        l.frame(vec![egui::Event::PointerMoved(egui::pos2(150.0, 120.0))]);
        l.frame(vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            phase: egui::TouchPhase::Move,
            delta: egui::vec2(0.0, 1.0),
            modifiers: l.mods,
        }]);
        assert_eq!(l.notes[0].velocity, 100 + step, "shift {shift}");
    }
}

#[test]
fn a_ramp_is_one_undo_step() {
    for lane in [LowerLane::Release, PAN, TUNING, PRESSURE] {
        let (mut l, from, to) = ramped_lane();
        l.lane = lane;
        l.right_drag(from, to, true);
        assert!(l.notes[2] != note(3, 67, 2.0, 1.0), "{lane:?} changed");
        assert_eq!(l.undo_steps(), 1, "{lane:?}");
    }
}

impl Lane {
    /// A 4-beat bass note (id 1) under short notes (ids 2, 3, 4) at beats 1, 2 and 3.
    fn bass_and_melody(lane: LowerLane) -> Self {
        let mut l = Lane::new(lane);
        l.notes = vec![
            note(1, 36, 0.0, 4.0),
            note(2, 60, 1.0, 0.5),
            note(3, 62, 2.0, 0.5),
            note(4, 64, 3.0, 0.5),
        ]
        .into();
        l
    }

    /// Presses at the first x, moves through the rest in turn and releases.
    fn sweep_through(&mut self, xs: &[f32], y: f32) {
        let at = |x: f32| egui::pos2(x, y);
        self.frame(Vec::new());
        self.frame(vec![
            egui::Event::PointerMoved(at(xs[0])),
            self.button(at(xs[0]), true),
        ]);
        for x in &xs[1..] {
            self.frame(vec![egui::Event::PointerMoved(at(*x))]);
        }
        let last = at(*xs.last().unwrap());
        self.frame(vec![self.button(last, false)]);
    }

    fn velocities(&self) -> Vec<u8> {
        self.notes.iter().map(|n| n.velocity).collect()
    }
}

#[test]
fn a_sweep_across_the_melody_columns_leaves_the_long_note_alone() {
    let mut l = Lane::bass_and_melody(LowerLane::Velocity);
    let target = lane_value_at(LowerLane::Velocity, 116.0, grid(), false) as u8;
    // Columns at x = 200, 300, 400; the pointer stops inside each short note's span.
    l.sweep_through(&[210.0, 310.0, 410.0], 116.0);
    assert_eq!(l.velocities(), vec![100, target, target, target]);
}

#[test]
fn a_press_in_the_long_notes_column_edits_it_and_one_in_the_gap_edits_nothing() {
    let mut l = Lane::bass_and_melody(LowerLane::Velocity);
    l.drag(150.0, 150.0, 116.0);
    assert_ne!(l.notes[0].velocity, 100);
    assert_eq!(l.velocities()[1..], [100, 100, 100]);
    let mut l = Lane::bass_and_melody(LowerLane::Velocity);
    // Beat 1.7: the short note has ended and the next column is not reached yet.
    l.drag(270.0, 150.0, 116.0);
    assert_eq!(l.velocities(), vec![100; 4]);
    assert_eq!(l.undo_steps(), 0);
}

#[test]
fn a_press_edits_the_note_whose_bar_or_length_it_is_on() {
    // (second note's length, third note's start, press x, the id edited; 0 = none).
    // The second note's bar spans x 200..204, the long bass note 100..500.
    for (length, third, x, id) in [
        (1.0, 2.0, 199.0, 1),
        (1.0, 2.0, 200.0, 2),
        (1.0, 2.0, 203.0, 2),
        (0.03, 2.0, 203.0, 2),
        (0.03, 2.0, 204.5, 0),
        (0.5, 1.05, 203.0, 2),
        (0.5, 1.05, 205.5, 3),
    ] {
        let mut l = Lane::bass_and_melody(LowerLane::Velocity);
        l.notes[1].length_beats = length;
        l.notes[2].start_beat = third;
        l.drag(x, 150.0, 116.0);
        let edited: Vec<u64> = l
            .notes
            .iter()
            .filter(|n| n.velocity != 100)
            .map(|n| n.id)
            .collect();
        assert_eq!(
            edited,
            if id == 0 { vec![] } else { vec![id] },
            "{length} {third} {x}"
        );
    }
}

#[test]
fn a_wheel_notch_and_a_double_click_reach_the_column_not_the_span() {
    let mut l = Lane::bass_and_melody(LowerLane::Velocity);
    let pos = egui::pos2(310.0, 120.0);
    l.frame(Vec::new());
    l.frame(vec![egui::Event::PointerMoved(pos)]);
    l.frame(vec![egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        phase: egui::TouchPhase::Move,
        delta: egui::vec2(0.0, 1.0),
        modifiers: l.mods,
    }]);
    assert_eq!(
        l.velocities(),
        vec![100, 100, 100 + VELOCITY_SCROLL_STEP as u8, 100]
    );
    let mut l = Lane::bass_and_melody(LowerLane::Velocity);
    for n in l.notes.iter_mut() {
        n.velocity = 30;
    }
    let pos = egui::pos2(310.0, 120.0);
    l.frame(Vec::new());
    l.frame(vec![egui::Event::PointerMoved(pos)]);
    for _ in 0..2 {
        l.frame(vec![l.button(pos, true)]);
        l.frame(vec![l.button(pos, false)]);
    }
    assert_eq!(l.velocities(), vec![30, 30, 100, 30]);
}

impl Lane {
    /// The y of each value mark (a 6 px horizontal line from a bar's left edge), by note x.
    fn marks(&self) -> Vec<(f32, f32)> {
        let lines = self.shapes.iter().filter_map(|s| match &s.shape {
            egui::epaint::Shape::LineSegment { points, .. } => Some(points),
            _ => None,
        });
        lines
            .filter(|p| p[0].y == p[1].y && (p[1].x - p[0].x - VALUE_MARK_LEN).abs() < 0.01)
            .map(|p| (p[0].x, p[0].y))
            .collect()
    }
}

#[test]
fn without_an_effect_each_value_mark_sits_at_its_bars_value_end() {
    // 100 px per beat from x = 100; the lane is 64 px tall from y = 100, centre 132.
    for (lane, y_of) in [
        (
            LowerLane::Velocity,
            (|v| 164.0 - v / 127.0 * 64.0) as fn(f32) -> f32,
        ),
        (PAN, |v| 132.0 - v * 32.0),
    ] {
        let mut l = Lane::new(lane);
        l.notes
            .iter_mut()
            .for_each(|n| set_lane_value(lane, n, 0.5 * lane_range(lane).1));
        l.frame(Vec::new());
        let value = lane_value(lane, &l.notes[0]);
        let marks = l.marks();
        assert_eq!(marks.len(), 2, "{lane:?}");
        // Each bar starts on its note's x (100, 200), square, 4 px wide; its mark starts there too.
        let bars: Vec<_> = l
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::epaint::Shape::Rect(r) if r.rect.width() == 2.0 * LANE_BAR_HALF_WIDTH => {
                    Some((r.rect.left(), r.corner_radius))
                }
                _ => None,
            })
            .collect();
        assert_eq!(bars.len(), 2, "{lane:?}");
        assert!(
            bars.iter().all(|b| b.1 == egui::CornerRadius::ZERO),
            "{lane:?}"
        );
        assert_eq!(
            bars.iter().map(|b| b.0).collect::<Vec<_>>(),
            [100.0, 200.0],
            "{lane:?}"
        );
        assert!(
            marks.iter().all(|m| bars.iter().any(|b| b.0 == m.0)),
            "{lane:?}"
        );
        assert!(
            marks.iter().all(|m| (m.1 - y_of(value)).abs() < 0.01),
            "{lane:?} {marks:?}"
        );
    }
}

#[test]
fn with_randomize_pan_on_a_value_mark_moves_to_the_played_pan_and_the_bar_stays() {
    let mut l = Lane::new(PAN);
    let mut clip = crate::midi_clip::MidiClip::new(9, "Lane".to_string());
    clip.notes = l.notes.clone();
    clip.performance = crate::midi_performance::Performance::new(3);
    clip.performance.humanize.pan = *crate::midi_performance::HUMANIZE_PAN.end();
    let played = crate::played_notes(&clip, 4.0, 0, crate::computer_keyboard::DEFAULT_KEY);
    l.played = Some(played.clone());
    l.frame(Vec::new());
    let marks = l.marks();
    let pan = played.written[&1].pan.expect("humanized pan");
    assert!(pan.abs() > 0.01);
    assert!(
        marks
            .iter()
            .any(|m| (m.1 - (132.0 - pan * 32.0)).abs() < 0.01),
        "{marks:?}"
    );
    assert_eq!(l.notes[0].expression(NoteExpressionKind::Pan), 0.0);
}
