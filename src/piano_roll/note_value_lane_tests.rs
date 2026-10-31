use super::edit_ops::tests::note;
use super::*;

struct Lane {
    ctx: egui::Context,
    notes: Vec<MidiNote>,
    selected: HashSet<u64>,
    history: crate::edit_history::EditHistory<UndoSnapshot>,
    lane: LowerLane,
    mods: egui::Modifiers,
}

/// The lane's grid: 100 px per beat from x = 100, 64 px tall from y = 100.
fn grid() -> egui::Rect {
    egui::Rect::from_min_max(egui::pos2(100.0, 100.0), egui::pos2(900.0, 164.0))
}

impl Lane {
    fn new(lane: LowerLane) -> Self {
        Lane {
            ctx: egui::Context::default(),
            notes: vec![note(1, 60, 0.0, 1.0), note(2, 64, 1.0, 1.0)],
            selected: HashSet::new(),
            history: crate::edit_history::EditHistory::new(),
            lane,
            mods: egui::Modifiers::NONE,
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
        let (notes, selected, history, lane) = (
            &mut self.notes,
            &self.selected,
            &mut self.history,
            self.lane,
        );
        let _ = self.ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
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
                    notes,
                    selected,
                    history,
                    TimelineView::new(2.0, 0.0, 4.0),
                    64.0,
                );
            });
        });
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

    fn undo_steps(&mut self) -> usize {
        let mut n = 0;
        while self
            .history
            .undo(UndoSnapshot {
                notes: Vec::new(),
                selected: HashSet::new(),
                loop_markers: None,
            })
            .is_some()
        {
            n += 1;
        }
        n
    }
}

/// Whichever modifier the control scheme gives the precision role.
fn precision_mods() -> egui::Modifiers {
    use crate::controls::Modifier;
    let held = crate::controls::current().precision();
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
fn the_precision_modifier_frees_the_pan_drag() {
    let mut l = Lane::new(PAN);
    l.mods = precision_mods();
    l.drag(150.0, 150.0, 118.0);
    assert_eq!(l.notes[0].expression(NoteExpressionKind::Pan), 0.4375);
}

#[test]
fn a_drag_on_a_selected_note_moves_every_selected_note_by_the_same_delta() {
    let mut l = Lane::new(PAN);
    l.selected = [1, 2].into_iter().collect();
    l.notes[1].set_expression(NoteExpressionKind::Pan, -0.5);
    // Note 1 goes from 0 to 0.5; note 2 follows by +0.5.
    l.drag(150.0, 132.0, 116.0);
    assert_eq!(l.notes[0].expression(NoteExpressionKind::Pan), 0.5);
    assert_eq!(l.notes[1].expression(NoteExpressionKind::Pan), 0.0);
    assert!(!l.notes[1].has_expression(NoteExpressionKind::Pan));
}

#[test]
fn tuning_snaps_to_whole_semitones_and_cents_with_the_precision_modifier() {
    let mut l = Lane::new(TUNING);
    // 4 px above the centre: 4 / 32 * 12 = 1.5 st, rounds to 2.
    l.drag(150.0, 150.0, 128.0);
    assert_eq!(l.notes[0].expression(NoteExpressionKind::Tuning), 2.0);
    l.mods = precision_mods();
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
fn the_piano_roll_opens_at_one_size() {
    let tracks = include_str!("../ui/tracks/piano_roll_windows.rs");
    assert!(!tracks.contains("vec2(700.0, 560.0)"));
    assert_eq!(tracks.matches("piano_roll::WINDOW_SIZE").count(), 2);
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
