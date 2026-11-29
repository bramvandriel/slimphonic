//! The Scale tab's lock through real frames: a note outside the scale is drawn but no gesture,
//! shortcut or lane reaches it, and its line has its final look.

use super::edit_ops::tests::note;
use super::paint_mode_tests::{click, drag_through};
use super::performance_pane::GEOMETRY;
use super::pointer_and_key_tests::{key, press_move_release, undo_depth, Harness};
use super::scale_tab_tests::{at, axis_of, click_tab, pitches, rects, rig, y_of, C_MAJOR};
use super::*;
use crate::midi_performance::{AddedNote, PlayedNote, PlayedNotes};

const LOCKED_C_SHARP: u8 = 61;
/// E, a row of C major, two rows above the locked line: no row of it touches the line.
const IN_SCALE: u8 = 64;

fn ctrl() -> egui::Modifiers {
    egui::Modifiers {
        ctrl: true,
        command: true,
        ..Default::default()
    }
}

fn key_with(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

fn secondary(pressed: bool, pos: egui::Pos2) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Secondary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}

/// C major on the Scale tab: E (64, id 1) in the scale and C sharp (61, id 2) locked, both from
/// beat 2 for two beats, nothing selected.
fn scale_note_and_locked_note() -> (Harness, MidiClip) {
    let (mut h, mut clip) = rig(C_MAJOR, PitchView::Scale, &[IN_SCALE, LOCKED_C_SHARP]);
    clip.selected_notes.clear();
    h.frame(&mut clip, Vec::new());
    (h, clip)
}

fn click_on(h: &mut Harness, clip: &mut MidiClip, beat: f32, pitch: u8) {
    let pos = at(h, clip, beat, pitch);
    click(h, clip, pos);
}

fn drag_between(h: &mut Harness, clip: &mut MidiClip, from: (f32, u8), to: (f32, u8)) {
    let (from, to) = (at(h, clip, from.0, from.1), at(h, clip, to.0, to.1));
    press_move_release(h, clip, from, to);
}

fn locked(clip: &MidiClip) -> MidiNote {
    clip.notes
        .iter()
        .find(|n| n.note == LOCKED_C_SHARP)
        .cloned()
        .expect("the locked note is still there")
}

/// The locked note is exactly as it was written, unselected.
fn assert_locked_untouched(clip: &MidiClip) {
    assert_eq!(locked(clip), note(2, LOCKED_C_SHARP, 2.0, 2.0));
    assert!(
        !clip.selected_notes.contains(&2),
        "{:?}",
        clip.selected_notes
    );
}

#[test]
fn a_click_on_a_locked_note_selects_nothing_places_nothing_and_keeps_the_selection() {
    let (mut h, mut clip) = scale_note_and_locked_note();
    click_on(&mut h, &mut clip, 2.5, LOCKED_C_SHARP);
    assert_eq!(clip.notes.len(), 2, "nothing placed");
    assert!(clip.selected_notes.is_empty());
    assert_eq!(undo_depth(&clip), 0);
    // With a selection the click does not even deselect it: the press is swallowed.
    clip.selected_notes.insert(1);
    click_on(&mut h, &mut clip, 2.5, LOCKED_C_SHARP);
    assert_eq!(clip.selected_notes, HashSet::from([1]));
    assert_eq!(clip.notes.len(), 2);
    assert_locked_untouched(&clip);
}

#[test]
fn a_paint_drag_started_on_a_locked_note_paints_nothing_but_one_on_empty_space_does() {
    let (mut h, mut clip) = scale_note_and_locked_note();
    h.mode = PianoRollMode::Paint;
    let path = [
        at(&h, &clip, 2.5, LOCKED_C_SHARP),
        at(&h, &clip, 3.5, LOCKED_C_SHARP),
        at(&h, &clip, 5.0, LOCKED_C_SHARP),
    ];
    drag_through(&mut h, &mut clip, &path);
    assert_eq!(clip.notes.len(), 2);
    assert_locked_untouched(&clip);
    let path = [
        at(&h, &clip, 0.5, 64),
        at(&h, &clip, 1.0, 64),
        at(&h, &clip, 1.5, 64),
    ];
    drag_through(&mut h, &mut clip, &path);
    assert!(clip.notes.len() > 2, "the control paints");
}

#[test]
fn select_all_takes_only_the_editable_notes() {
    let (mut h, mut clip) = scale_note_and_locked_note();
    h.modifiers = ctrl();
    h.frame(&mut clip, vec![key_with(egui::Key::A, ctrl())]);
    assert_eq!(clip.selected_notes, HashSet::from([1]));
    assert_locked_untouched(&clip);
}

#[test]
fn a_rubber_band_over_a_locked_note_selects_only_the_editable_ones() {
    let (mut h, mut clip) = scale_note_and_locked_note();
    // From empty space above the notes, across the E row and the C sharp line.
    drag_between(&mut h, &mut clip, (1.0, 67), (4.5, 59));
    assert_eq!(clip.selected_notes, HashSet::from([1]));
    assert_locked_untouched(&clip);
}

#[test]
fn cuts_click_and_line_leave_a_locked_note_whole() {
    let (mut h, mut clip) = scale_note_and_locked_note();
    h.mode = PianoRollMode::Cut;
    click_on(&mut h, &mut clip, 3.0, LOCKED_C_SHARP);
    assert_eq!(clip.notes.len(), 2, "the click cut nothing");
    // A line across the E row and the C sharp line: only the E is cut.
    drag_between(&mut h, &mut clip, (3.0, 67), (3.0, 59));
    assert_eq!(pitches(&clip).iter().filter(|&&p| p == IN_SCALE).count(), 2);
    assert_eq!(clip.notes.len(), 3, "the line cut the E alone");
    assert_eq!(locked(&clip), note(2, LOCKED_C_SHARP, 2.0, 2.0));
}

#[test]
fn the_eraser_passes_over_a_locked_note_and_still_erases_an_editable_one() {
    let (mut h, mut clip) = scale_note_and_locked_note();
    let on_locked = at(&h, &clip, 2.5, LOCKED_C_SHARP);
    h.frame(
        &mut clip,
        vec![
            egui::Event::PointerMoved(on_locked),
            secondary(true, on_locked),
        ],
    );
    h.frame(&mut clip, vec![secondary(false, on_locked)]);
    assert_eq!(clip.notes.len(), 2);
    let on_c = at(&h, &clip, 2.5, IN_SCALE);
    h.frame(
        &mut clip,
        vec![egui::Event::PointerMoved(on_c), secondary(true, on_c)],
    );
    h.frame(&mut clip, vec![secondary(false, on_c)]);
    assert_eq!(pitches(&clip), vec![LOCKED_C_SHARP]);
}

#[test]
fn a_lower_lane_drag_and_a_ramp_with_nothing_selected_reach_only_the_editable_notes() {
    let (mut h, mut clip) = scale_note_and_locked_note();
    let lane = GEOMETRY.get(&h.ctx, "lane_grid");
    let view = TimelineView::new(clip.visible_bars, clip.scroll_beats, 4.0);
    let x = |beat| view.beat_to_x(lane, beat);
    // A drag up the lane over the chord's column.
    let from = egui::pos2(x(2.5), lane.bottom() - 4.0);
    press_move_release(
        &mut h,
        &mut clip,
        from,
        egui::pos2(x(2.5), lane.top() + 2.0),
    );
    let velocity = |clip: &MidiClip, pitch| {
        clip.notes
            .iter()
            .find(|n| n.note == pitch)
            .map(|n| n.velocity)
            .unwrap()
    };
    assert_ne!(velocity(&clip, IN_SCALE), 100, "the control moved");
    assert_eq!(velocity(&clip, LOCKED_C_SHARP), 100, "the drag");
    // A right-drag ramp across the chord's start.
    let before = velocity(&clip, IN_SCALE);
    let (from, to) = (
        egui::pos2(x(1.5), lane.top() + 2.0),
        egui::pos2(x(3.0), lane.bottom() - 2.0),
    );
    h.frame(
        &mut clip,
        vec![egui::Event::PointerMoved(from), secondary(true, from)],
    );
    h.frame(&mut clip, vec![egui::Event::PointerMoved(to)]);
    h.frame(&mut clip, vec![secondary(false, to)]);
    assert_ne!(
        velocity(&clip, IN_SCALE),
        before,
        "the ramp set the control"
    );
    assert_eq!(velocity(&clip, LOCKED_C_SHARP), 100, "the ramp");
    assert_locked_untouched(&clip);
}

#[test]
fn a_selection_made_on_the_piano_tab_loses_its_locked_notes_at_the_tab_switch() {
    let (mut h, mut clip) = rig(C_MAJOR, PitchView::Piano, &[60, LOCKED_C_SHARP]);
    assert_eq!(clip.selected_notes, HashSet::from([1, 2]));
    click_tab(&mut h, &mut clip, "tab_Scale");
    h.frame(&mut clip, Vec::new());
    assert_eq!(clip.selected_notes, HashSet::from([1]));
}

#[test]
fn an_undo_back_to_a_piano_tab_selection_drops_the_locked_notes_again() {
    let (mut h, mut clip) = rig(C_MAJOR, PitchView::Piano, &[60, LOCKED_C_SHARP]);
    h.frame(&mut clip, vec![key(egui::Key::ArrowRight)]);
    click_tab(&mut h, &mut clip, "tab_Scale");
    h.frame(&mut clip, Vec::new());
    assert_eq!(clip.selected_notes, HashSet::from([1]));
    clip.step_history(crate::edit_history::UndoStep::Undo);
    assert_eq!(clip.selected_notes, HashSet::from([1, 2]), "the stored one");
    h.frame(&mut clip, Vec::new());
    assert_eq!(clip.selected_notes, HashSet::from([1]));
}

#[test]
fn a_paste_holding_an_off_scale_note_pastes_it_locked_and_unselected() {
    let (mut h, mut clip) = rig(C_MAJOR, PitchView::Piano, &[60, LOCKED_C_SHARP]);
    h.frame(&mut clip, vec![egui::Event::Copy]);
    click_tab(&mut h, &mut clip, "tab_Scale");
    h.frame(&mut clip, vec![egui::Event::Paste(String::new())]);
    assert_eq!(clip.notes.len(), 4, "both copies pasted");
    let new_ids: Vec<u64> = clip.notes.iter().skip(2).map(|n| n.id).collect();
    let locked_copy = clip
        .notes
        .iter()
        .find(|n| n.id > 2 && n.note == LOCKED_C_SHARP);
    assert!(locked_copy.is_some());
    assert!(
        !clip.selected_notes.contains(&locked_copy.unwrap().id),
        "the locked copy is not selected"
    );
    assert!(clip.selected_notes.iter().all(|id| new_ids.contains(id)));
    assert_eq!(clip.selected_notes.len(), 1, "the editable copy is");
}

#[test]
fn a_song_key_change_with_the_notes_selected_drops_the_notes_it_locks() {
    let (mut h, mut clip) = rig(C_MAJOR, PitchView::Scale, &[60, 64]);
    assert_eq!(clip.selected_notes, HashSet::from([1, 2]));
    // D major has no C natural.
    h.project_key = (2, crate::computer_keyboard::KeyboardScale::Major);
    h.frame(&mut clip, Vec::new());
    assert_eq!(clip.selected_notes, HashSet::from([2]));
}

#[test]
fn ctrl_z_and_delete_in_one_frame_never_delete_a_locked_note() {
    let (mut h, mut clip) = scale_note_and_locked_note();
    // An undo step whose stored selection holds the locked note.
    clip.history.push(UndoSnapshot {
        notes: clip.notes.to_vec(),
        selected: HashSet::from([1, 2]),
        loop_markers: None,
        performance: None,
    });
    clip.selected_notes = HashSet::from([1]);
    h.modifiers = ctrl();
    h.frame(
        &mut clip,
        vec![
            key_with(egui::Key::Z, ctrl()),
            key_with(egui::Key::Delete, ctrl()),
        ],
    );
    assert_eq!(
        pitches(&clip),
        vec![LOCKED_C_SHARP],
        "the E went, the C sharp stayed"
    );
}

#[test]
fn a_press_on_a_locked_line_over_an_in_scale_notes_edge_grabs_the_in_scale_note() {
    // C sharp's line lies on the boundary of the C and D rows.
    let (mut h, mut clip) = rig(C_MAJOR, PitchView::Scale, &[62, LOCKED_C_SHARP]);
    clip.selected_notes.clear();
    h.frame(&mut clip, Vec::new());
    let boundary = GEOMETRY.get(&h.ctx, "note_grid").top() + axis_of(&h, &clip).span(62).1;
    let x = at(&h, &clip, 2.5, 62).x;
    // One pixel inside the D row's bottom edge: on both the D and the line.
    click(&mut h, &mut clip, egui::pos2(x, boundary - 1.0));
    assert_eq!(clip.selected_notes, HashSet::from([1]), "the D");
    // One pixel below the edge: only the line. Swallowed, nothing placed.
    clip.selected_notes.clear();
    click(&mut h, &mut clip, egui::pos2(x, boundary + 1.0));
    assert!(clip.selected_notes.is_empty());
    assert_eq!(clip.notes.len(), 2);
}

#[test]
fn hovering_a_locked_note_changes_neither_the_cursor_nor_what_is_painted() {
    let (mut h, mut clip) = rig(C_MAJOR, PitchView::Scale, &[IN_SCALE, LOCKED_C_SHARP]);
    clip.selected_notes.clear();
    let cursor = |h: &Harness| h.cursor;
    let grid = GEOMETRY.get(&h.ctx, "note_grid");
    let view = TimelineView::new(clip.visible_bars, clip.scroll_beats, 4.0);
    let left_edge = |pitch| egui::pos2(view.beat_to_x(grid, 2.0) + 1.0, y_of(&h, &clip, pitch));
    let (locked_edge, editable_edge) = (left_edge(LOCKED_C_SHARP), left_edge(IN_SCALE));
    // Off both notes.
    h.frame(
        &mut clip,
        vec![egui::Event::PointerMoved(egui::pos2(
            grid.left() + 5.0,
            grid.top() + 5.0,
        ))],
    );
    let (idle_cursor, idle_rects) = (cursor(&h), painted(&h));
    h.frame(&mut clip, vec![egui::Event::PointerMoved(locked_edge)]);
    assert_eq!(cursor(&h), idle_cursor);
    assert_eq!(painted(&h), idle_rects);
    // The control: an editable note's edge shows the resize cursor.
    h.frame(&mut clip, vec![egui::Event::PointerMoved(editable_edge)]);
    assert_eq!(cursor(&h), egui::CursorIcon::ResizeHorizontal);
}

/// What the last frame painted but the floating scroll bar, which fades in under any pointer.
fn painted(h: &Harness) -> Vec<egui::epaint::RectShape> {
    rects(h)
        .into_iter()
        .filter(|r| r.rect.width() > 4.0)
        .collect()
}

/// A rect of the last frame whose left edge is at `x`, `height` tall, with its top at `top`.
fn rect_at(h: &Harness, x: f32, top: f32, height: f32) -> Vec<egui::epaint::RectShape> {
    rects(h)
        .into_iter()
        .filter(|r| {
            (r.rect.left() - x).abs() <= 0.51
                && (r.rect.top() - top).abs() <= 0.51
                && (r.rect.height() - height).abs() <= 0.01
        })
        .collect()
}

#[test]
fn with_the_arp_on_a_locked_notes_outline_fill_and_added_notes_are_three_point_lines() {
    let palette = crate::theme::palette();
    let mut clip = MidiClip::new(1, "Arp".to_string());
    // A locked C sharp, an in-scale C, and a locked D sharp Chance skipped.
    *clip.notes = vec![
        note(1, LOCKED_C_SHARP, 2.0, 1.0),
        note(2, 60, 4.0, 1.0),
        note(3, 63, 6.0, 1.0),
    ];
    clip.pitch_view = PitchView::Scale;
    clip.show_performance_pane = true;
    clip.show_played_view = true;
    clip.performance.arp.pattern = Some(arp_patterns::Pattern::Up);
    clip.performance.chance.chance = 60;
    let mut h = Harness::with(crate::fonts::context(), WINDOW_SIZE);
    h.project_key = C_MAJOR;
    let played = |start: f32| PlayedNote {
        start,
        length: 1.0,
        velocity: 100,
        pan: None,
        tuning: None,
    };
    let step = |start: f32, pitch: u8| AddedNote {
        start,
        length: 1.0,
        pitch,
        velocity: 100,
    };
    h.played = Some(PlayedNotes {
        // The locked note plays half a beat late: its fill leaves its outline.
        written: [(1u64, played(2.5)), (2, played(4.0))]
            .into_iter()
            .collect(),
        skipped: HashSet::from([3]),
        added: vec![step(3.5, 73), step(4.0, 72)],
    });
    h.frame(&mut clip, Vec::new());
    h.frame(&mut clip, Vec::new());
    let axis = axis_of(&h, &clip);
    let grid = GEOMETRY.get(&h.ctx, "note_grid");
    let view = TimelineView::new(clip.visible_bars, clip.scroll_beats, 4.0);
    let x = |beat| view.beat_to_x(grid, beat);
    let top = |pitch: u8| grid.top() + axis.span(pitch).0;

    // The outline stays at the written place, in the off-key colour.
    let outline = rect_at(&h, x(2.0), top(LOCKED_C_SHARP), 3.0);
    assert!(
        outline
            .iter()
            .any(|r| r.stroke.width > 0.0 && r.stroke.color == palette.clip_fill_off_key),
        "{outline:?}"
    );
    // Its fill is a 3 point line at the played place.
    let fill = rect_at(&h, x(2.5), top(LOCKED_C_SHARP), 3.0);
    assert!(
        fill.iter().any(|r| r.fill != egui::Color32::TRANSPARENT),
        "{fill:?}"
    );
    // The added octave note is a locked line of its own, half opaque, no outline.
    let added = rect_at(&h, x(3.5), top(73), 3.0);
    assert!(
        added.iter().any(|r| r.fill.a() < 255
            && r.fill != egui::Color32::TRANSPARENT
            && r.stroke.width == 0.0),
        "{added:?}"
    );
    // The skipped note is its outline alone.
    let skipped = rect_at(&h, x(6.0), top(63), 3.0);
    assert!(skipped.iter().any(|r| r.stroke.width > 0.0), "{skipped:?}");
    assert!(
        skipped.iter().all(|r| r.fill == egui::Color32::TRANSPARENT),
        "{skipped:?}"
    );
    // The in-scale C's added octave sits on its scale row, a full row tall.
    let octave = rect_at(&h, x(4.0), top(72), ROW_H);
    assert!(
        octave
            .iter()
            .any(|r| r.fill != egui::Color32::TRANSPARENT && r.fill.a() < 255),
        "{octave:?}"
    );
}

#[test]
fn a_locked_rect_sits_on_whole_pixels_though_the_axis_puts_it_on_a_half_pixel() {
    let mut h = Harness::with(crate::fonts::context(), WINDOW_SIZE);
    h.project_key = C_MAJOR;
    let mut clip = MidiClip::new(1, "Pixels".to_string());
    *clip.notes = vec![note(1, LOCKED_C_SHARP, 2.0, 2.0)];
    clip.pitch_view = PitchView::Scale;
    h.frame(&mut clip, Vec::new());
    h.frame(&mut clip, Vec::new());
    let top = GEOMETRY.get(&h.ctx, "note_grid").top();
    // The axis puts the line's top on a half pixel: only the snap puts it on a whole one.
    let unsnapped = top + axis_of(&h, &clip).span(LOCKED_C_SHARP).0;
    assert!(
        (unsnapped - unsnapped.round()).abs() > 0.01,
        "the line would sit off the pixels: {unsnapped}"
    );
    let lines: Vec<egui::Rect> = rects(&h)
        .iter()
        .filter(|r| (r.rect.height() - 3.0).abs() < 1e-3 && r.rect.width() > 20.0)
        .map(|r| r.rect)
        .collect();
    assert!(!lines.is_empty());
    for r in lines {
        assert!((r.top() - r.top().round()).abs() < 1e-4, "{r:?}");
    }
}

#[test]
fn a_quiet_notes_fill_blends_toward_its_own_pitchs_row_background_locked_or_not() {
    // D minor: C sharp (black) and E (white) are locked, B flat (black) is a row.
    let mut clip = MidiClip::new(1, "Quiet".to_string());
    *clip.notes = [(61u8, 0.0f32), (64, 1.0), (70, 2.0)]
        .iter()
        .enumerate()
        .map(|(i, &(pitch, start))| MidiNote {
            velocity: 10,
            ..note(i as u64 + 1, pitch, start, 1.0)
        })
        .collect();
    clip.pitch_view = PitchView::Scale;
    let mut h = Harness::with(crate::fonts::context(), WINDOW_SIZE);
    h.project_key = crate::computer_keyboard::DEFAULT_KEY;
    h.frame(&mut clip, Vec::new());
    h.frame(&mut clip, Vec::new());
    let axis = axis_of(&h, &clip);
    let grid = GEOMETRY.get(&h.ctx, "note_grid");
    let view = TimelineView::new(clip.visible_bars, clip.scroll_beats, 4.0);
    let visuals = h.ctx.global_style().visuals.clone();
    let mut seen = Vec::new();
    for (pitch, start) in [(61u8, 0.0f32), (64, 1.0), (70, 2.0)] {
        let top = grid.top() + axis.span(pitch).0;
        let fills = rects(&h)
            .into_iter()
            .filter(|r| {
                (r.rect.left() - view.beat_to_x(grid, start)).abs() < 0.51
                    && (r.rect.top() - top).abs() <= 0.51
                    && r.fill != egui::Color32::TRANSPARENT
                    && r.stroke.width == 0.0
            })
            .collect::<Vec<_>>();
        assert_eq!(fills.len(), 1, "{pitch}: {fills:?}");
        let key = if crate::midi_clip::pitch_in_key(pitch, h.project_key) {
            crate::theme::palette().clip_fill
        } else {
            crate::theme::palette().clip_fill_off_key
        };
        let expected = crate::ui::widgets::level_fill(
            10,
            100,
            crate::ui::widgets::row_background(pitch, &visuals),
            key,
        );
        assert_eq!(fills[0].fill, expected, "pitch {pitch}");
        seen.push(fills[0].fill);
    }
    assert_ne!(
        seen[0], seen[1],
        "a black and a white key's backgrounds differ"
    );
}

#[test]
fn a_tab_switch_marks_the_project_changed_without_an_undo_step_or_a_new_freeze_digest() {
    use std::hash::Hasher;
    let digest = |clip: &MidiClip| {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        crate::app_undo::hash_midi_clip(&mut hasher, clip);
        hasher.finish()
    };
    let (mut h, mut clip) = rig(C_MAJOR, PitchView::Piano, &[60]);
    let (revision, before) = (crate::edit_history::edit_revision(), digest(&clip));
    click_tab(&mut h, &mut clip, "tab_Scale");
    assert_eq!(clip.pitch_view, PitchView::Scale);
    assert_eq!(crate::edit_history::edit_revision(), revision + 1);
    assert_eq!(undo_depth(&clip), 0);
    assert_eq!(digest(&clip), before, "a frozen track stays frozen");
    // The open tab clicked again changes nothing.
    click_tab(&mut h, &mut clip, "tab_Scale");
    assert_eq!(crate::edit_history::edit_revision(), revision + 1);
}

#[test]
fn an_arrow_move_at_the_viewports_edge_scrolls_the_view_to_reveal_the_note() {
    let (mut h, mut clip) = rig(C_MAJOR, PitchView::Piano, &[60]);
    let before = GEOMETRY.get(&h.ctx, "note_grid").top();
    for _ in 0..40 {
        h.frame(&mut clip, vec![key(egui::Key::ArrowUp)]);
    }
    h.frame(&mut clip, Vec::new());
    assert_eq!(pitches(&clip), vec![100]);
    let viewport = GEOMETRY.get(&h.ctx, "grid_viewport");
    let y = GEOMETRY.get(&h.ctx, "note_grid").top() + axis_of(&h, &clip).span(100).0;
    assert!(
        GEOMETRY.get(&h.ctx, "note_grid").top() > before,
        "the view scrolled up"
    );
    assert!(
        y >= viewport.top() - 1.0 && y <= viewport.bottom(),
        "the note is in view: {y} in {viewport:?}"
    );
}

#[test]
fn on_the_piano_tab_the_lock_changes_nothing() {
    let notes = vec![note(1, 60, 0.0, 1.0), note(2, LOCKED_C_SHARP, 0.0, 1.0)];
    let mut selected = HashSet::from([1, 2]);
    retain_editable(&mut selected, &notes, PitchAxis::Piano);
    assert_eq!(selected, HashSet::from([1, 2]));
    assert_eq!(
        editable_notes(&notes, PitchAxis::Piano).into_iter().count(),
        2
    );
    let scale = PitchAxis::for_view(PitchView::Scale, C_MAJOR);
    retain_editable(&mut selected, &notes, scale);
    assert_eq!(selected, HashSet::from([1]));
    assert_eq!(editable_notes(&notes, scale).into_iter().count(), 1);
    assert_eq!(
        editable_notes(&notes, scale).position(|n| n.note == LOCKED_C_SHARP),
        None
    );
}
