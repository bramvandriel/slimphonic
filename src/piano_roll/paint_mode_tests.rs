//! The piano roll's modes through real frames: the pills and number keys, Paint's drag on
//! empty space, and the "last clicked or edited note" every placed note copies.

use super::edit_ops::tests::note;
use super::performance_pane::GEOMETRY;
use super::pointer_and_key_tests::{
    alt_notch, alt_usable, button, drag_down_from_upper_note, holding, key, press_move_release,
    two_clicked_notes, undo_depth, value_mods, Harness,
};
use super::*;
use crate::edit_history::UndoStep;
use crate::ui::icons;

/// A clip with one note of pitch 64 at beat 0, half a beat long at velocity 70, drawn once.
fn clip_with_a_short_quiet_note(h: &mut Harness) -> MidiClip {
    let mut clip = MidiClip::new(1, "Paint".to_string());
    let mut n = note(1, 64, 0.0, 0.5);
    n.velocity = 70;
    *clip.notes = vec![n];
    clip.next_note_id = 100;
    h.frame(&mut clip, Vec::new());
    h.frame(&mut clip, Vec::new());
    clip
}

/// Where `beat` on `pitch`'s row is drawn: a little inside the beat, mid-row.
pub(super) fn at(h: &Harness, clip: &MidiClip, beat: f32, pitch: u8) -> egui::Pos2 {
    let grid = GEOMETRY.get(&h.ctx, "note_grid");
    let view = TimelineView::new(clip.visible_bars, clip.scroll_beats, 4.0);
    egui::pos2(
        view.beat_to_x(grid, beat) + 0.5,
        grid.top() + (HIGH_NOTE - pitch) as f32 * ROW_H + ROW_H / 2.0,
    )
}

/// Presses at the first point, moves through the rest a frame each, releases at the last; each
/// frame's result.
pub(super) fn drag_through(
    h: &mut Harness,
    clip: &mut MidiClip,
    path: &[egui::Pos2],
) -> Vec<PanelResult> {
    let first = path[0];
    let mut frames = vec![h.frame(
        clip,
        vec![egui::Event::PointerMoved(first), button(true, first)],
    )];
    frames.extend(
        path[1..]
            .iter()
            .map(|p| h.frame(clip, vec![egui::Event::PointerMoved(*p)])),
    );
    let last = *path.last().unwrap();
    frames.push(h.frame(clip, vec![button(false, last)]));
    frames
}

pub(super) fn click(h: &mut Harness, clip: &mut MidiClip, at: egui::Pos2) {
    h.frame(clip, vec![egui::Event::PointerMoved(at), button(true, at)]);
    h.frame(clip, vec![button(false, at)]);
}

/// The notes of `pitch` as `(start, length, velocity)`, by start.
pub(super) fn row(clip: &MidiClip, pitch: u8) -> Vec<(f32, f32, u8)> {
    let mut out: Vec<(f32, f32, u8)> = clip
        .notes
        .iter()
        .filter(|n| n.note == pitch)
        .map(|n| (n.start_beat, n.length_beats, n.velocity))
        .collect();
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    out
}

fn starts(clip: &MidiClip, pitch: u8) -> Vec<f32> {
    row(clip, pitch).into_iter().map(|(s, _, _)| s).collect()
}

/// Clicks the note at beat 0 (so its length and velocity become the defaults), then Paint, the
/// note still selected.
fn painting_with_a_selection(h: &mut Harness) -> MidiClip {
    let mut clip = clip_with_a_short_quiet_note(h);
    let on_note = at(h, &clip, 0.25, 64);
    click(h, &mut clip, on_note);
    assert_eq!(clip.selected_notes.len(), 1);
    h.mode = EditTool::Paint;
    clip
}

/// `painting_with_a_selection` with the selection dropped, so a click on empty space places.
fn painting(h: &mut Harness) -> MidiClip {
    let mut clip = painting_with_a_selection(h);
    clip.selected_notes.clear();
    clip
}

#[test]
fn the_piano_roll_opens_in_edit_and_two_switches_to_paint_and_one_back() {
    let mut h = Harness::new();
    assert_eq!(h.mode, EditTool::Edit);
    let mut clip = MidiClip::new(1, "Keys".to_string());
    h.frame(&mut clip, Vec::new());
    h.frame(&mut clip, vec![key(egui::Key::Num2)]);
    assert_eq!(h.mode, EditTool::Paint);
    h.frame(&mut clip, vec![key(egui::Key::Num1)]);
    assert_eq!(h.mode, EditTool::Edit);
}

#[test]
fn three_switches_to_cut_and_four_to_listen() {
    let mut h = Harness::new();
    let mut clip = MidiClip::new(1, "Keys".to_string());
    h.frame(&mut clip, Vec::new());
    for (num, tool) in [
        (egui::Key::Num3, EditTool::Cut),
        (egui::Key::Num4, EditTool::Listen),
    ] {
        h.frame(&mut clip, vec![key(num)]);
        assert_eq!(h.mode, tool);
    }
}

#[test]
fn the_number_keys_leave_the_mode_alone_while_the_name_field_has_the_keyboard() {
    let mut h = Harness::new();
    let mut clip = MidiClip::new(1, "Keys".to_string());
    h.focus_name(&mut clip);
    h.frame(&mut clip, vec![key(egui::Key::Num2)]);
    assert_eq!(h.mode, EditTool::Edit);
}

#[test]
fn clicking_each_mode_pill_switches_to_its_mode() {
    let mut h = Harness::with(crate::fonts::context(), WINDOW_SIZE);
    let mut clip = MidiClip::new(1, "Pills".to_string());
    h.frame(&mut clip, Vec::new());
    for (pill, mode) in [
        ("mode_Paint", EditTool::Paint),
        ("mode_Cut", EditTool::Cut),
        ("mode_Listen", EditTool::Listen),
        ("mode_Edit", EditTool::Edit),
    ] {
        let at = GEOMETRY.get(&h.ctx, pill).center();
        click(&mut h, &mut clip, at);
        assert_eq!(h.mode, mode, "{pill}");
    }
}

/// Lesson 26: the elements of one toolbar row share one vertical centre.
fn assert_one_centre(rects: &[(&str, egui::Rect)]) {
    let (first, at) = rects[0];
    for (name, rect) in &rects[1..] {
        let off = (rect.center().y - at.center().y).abs();
        assert!(off <= 0.5, "{name} sits {off} px off {first}'s centre");
    }
}

#[test]
fn the_second_row_runs_tabs_tools_grid_and_snap_ghost_notes_then_performance_at_the_right_edge() {
    let mut h = Harness::with(crate::fonts::context(), WINDOW_SIZE);
    let mut clip = MidiClip::new(1, "Pills".to_string());
    h.frame(&mut clip, Vec::new());
    let get = |k: &str| GEOMETRY.get(&h.ctx, k);
    let row = [
        "tab_Piano",
        "tab_Scale",
        "mode_Edit",
        "mode_Paint",
        "mode_Cut",
        "grid_snap",
        "ghost_notes",
        "performance_toggle",
    ]
    .map(|k| (k, get(k)));
    // A tab's rect runs on below the row (its foot, down to the rule): its label's row is the
    // pills' height from the top.
    let pill_height = get("mode_Edit").height();
    let row = row.map(|(k, r)| {
        let own = egui::Rect::from_min_size(r.min, egui::vec2(r.width(), pill_height));
        (k, if k.starts_with("tab_") { own } else { r })
    });
    for pair in row.windows(2) {
        let ((a, left), (b, right)) = (pair[0], pair[1]);
        assert!(
            left.right() <= right.left() + 1.0,
            "{a} {left:?} then {b} {right:?}"
        );
    }
    assert!(get("performance_toggle").right() <= WINDOW_SIZE.x);
    assert!(
        get("name_field").bottom() < get("tab_Piano").top(),
        "the second row"
    );
    assert!(
        GEOMETRY
            .try_get(&h.ctx, "undo_redo")
            .is_some_and(|u| u.bottom() < get("tab_Piano").top()),
        "undo/redo sit in the first row"
    );
    assert_one_centre(&row);
}

#[test]
fn the_toolbar_has_no_shortcuts_button_and_f1_still_toggles_the_list() {
    let mut h = Harness::with(crate::fonts::context(), WINDOW_SIZE);
    let mut clip = MidiClip::new(1, "Help".to_string());
    h.frame(&mut clip, Vec::new());
    assert!(!texts(&h).iter().any(|t| t == icons::KEYBOARD));
    h.frame(&mut clip, vec![key(egui::Key::F1)]);
    assert!(clip.show_shortcuts_help);
    h.frame(&mut clip, vec![key(egui::Key::F1)]);
    assert!(!clip.show_shortcuts_help);
}

#[test]
fn the_first_row_shows_clip_name_then_the_instrument_dropdown_then_undo_redo_and_an_unplaced_clip_has_no_dropdown(
) {
    let mut h = Harness::with(crate::fonts::context(), WINDOW_SIZE);
    let mut clip = MidiClip::new(1, "Row".to_string());
    h.frame(&mut clip, Vec::new());
    assert!(GEOMETRY.try_get(&h.ctx, "name_field").is_some());
    assert!(GEOMETRY.try_get(&h.ctx, "instrument").is_none());
    // "Clip name", not "Name": the track names on show are not this name.
    let texts = texts(&h);
    assert!(
        texts
            .iter()
            .any(|t| t == crate::ui::automation_ui::CLIP_NAME_LABEL),
        "{texts:?}"
    );
    assert!(!texts.iter().any(|t| t == "Name"), "{texts:?}");
    // Undo/redo are there without a placement, right after the name field.
    let (name, undo_redo) = (
        GEOMETRY.get(&h.ctx, "name_field"),
        GEOMETRY.get(&h.ctx, "undo_redo"),
    );
    assert!(
        name.right() < undo_redo.left(),
        "{name:?} then {undo_redo:?}"
    );
    assert_one_centre(&[("name_field", name), ("undo_redo", undo_redo)]);

    h.placements = vec![(7, "Keys".to_string())];
    h.frame(&mut clip, Vec::new());
    let (name, instrument, undo_redo) = (
        GEOMETRY.get(&h.ctx, "name_field"),
        GEOMETRY.get(&h.ctx, "instrument"),
        GEOMETRY.get(&h.ctx, "undo_redo"),
    );
    assert!(
        name.right() < instrument.left() && instrument.right() < undo_redo.left(),
        "{name:?} then {instrument:?} then {undo_redo:?}"
    );
    assert_one_centre(&[
        ("name_field", name),
        ("instrument", instrument),
        ("undo_redo", undo_redo),
    ]);
}

#[test]
fn the_first_row_fits_the_window_with_a_long_track_name() {
    let mut h = Harness::with(crate::fonts::context(), WINDOW_SIZE);
    let mut clip = MidiClip::new(1, "Fit".to_string());
    h.placements = vec![(7, "Grand piano with a very long name ".repeat(4))];
    h.frame(&mut clip, Vec::new());
    h.frame(&mut clip, Vec::new());
    let (instrument, undo_redo) = (
        GEOMETRY.get(&h.ctx, "instrument"),
        GEOMETRY.get(&h.ctx, "undo_redo"),
    );
    assert!(
        undo_redo.right() <= WINDOW_SIZE.x,
        "{undo_redo:?} {instrument:?} {:?} {:?}",
        h.screen(),
        h.size_requests
    );
    assert!(instrument.right() < undo_redo.left(), "{instrument:?}");
    // The room "Clip name" and its field leave the dropdown (393 px measured at scale 1): a
    // realistic track name shows in full.
    assert!(instrument.width() >= 300.0, "{instrument:?}");
}

#[test]
fn a_name_typed_with_a_space_is_handed_back_on_enter() {
    let mut h = Harness::new();
    let mut clip = MidiClip::new(1, "Keys".to_string());
    h.focus_name(&mut clip);
    for typed in ["Bass", " ", "line"] {
        h.frame(&mut clip, vec![egui::Event::Text(typed.into())]);
        assert_eq!(h.name, None, "nothing is committed while typing");
    }
    h.frame(&mut clip, vec![key(egui::Key::Enter)]);
    assert_eq!(
        h.name.as_deref(),
        Some("KeysBass line"),
        "typed after the name, and the space stayed"
    );
}

/// Every shape painted inside `rect` this frame, `Shape::Vec`s opened.
fn shapes_in(h: &Harness, rect: egui::Rect) -> Vec<egui::Shape> {
    fn walk(shape: &egui::Shape, rect: egui::Rect, out: &mut Vec<egui::Shape>) {
        match shape {
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, rect, out)),
            s if rect.expand(0.5).contains_rect(s.visual_bounding_rect()) => out.push(s.clone()),
            _ => {}
        }
    }
    let mut out = Vec::new();
    h.shapes.iter().for_each(|c| walk(&c.shape, rect, &mut out));
    out
}

/// Every text painted this frame.
fn texts(h: &Harness) -> Vec<String> {
    shapes_in(h, egui::Rect::EVERYTHING)
        .into_iter()
        .filter_map(|s| match s {
            egui::Shape::Text(t) => Some(t.galley.text().to_string()),
            _ => None,
        })
        .collect()
}

/// A pill's glyph as its points relative to the pill, rounded to a tenth of a pixel: the face
/// (a `Shape::Rect`) left out.
fn glyph_points(h: &Harness, pill: egui::Rect) -> Vec<(i32, i32)> {
    let mut points = Vec::new();
    for shape in shapes_in(h, pill) {
        let shape_points = match shape {
            egui::Shape::Path(p) => p.points,
            egui::Shape::LineSegment { points, .. } => points.to_vec(),
            egui::Shape::Rect(_) => continue,
            other => panic!("a pill glyph is lines and fills, not {other:?}"),
        };
        points.extend(shape_points.iter().map(|p| {
            let at = *p - pill.min;
            ((at.x * 10.0).round() as i32, (at.y * 10.0).round() as i32)
        }));
    }
    points
}

#[test]
fn each_mode_pill_paints_its_own_glyph_and_no_text() {
    let mut h = Harness::with(crate::fonts::context(), WINDOW_SIZE);
    let mut clip = MidiClip::new(1, "Pills".to_string());
    h.frame(&mut clip, Vec::new());
    let glyphs: Vec<_> = EditTool::ALL
        .iter()
        .map(|m| {
            let pill = GEOMETRY.get(&h.ctx, &format!("mode_{m:?}"));
            let points = glyph_points(&h, pill);
            assert!(points.len() >= 4, "{m:?} paints a glyph: {points:?}");
            points
        })
        .collect();
    assert_ne!(glyphs[0], glyphs[1], "the pen is not the brush");
    assert_ne!(glyphs[1], glyphs[2], "the brush is not the knife");
    assert_ne!(glyphs[0], glyphs[2], "the pen is not the knife");
    let texts = texts(&h);
    for word in ["Edit", "Paint", "Cut"] {
        assert!(
            !texts.iter().any(|t| t == word),
            "no pill says {word}: {texts:?}"
        );
    }
}

#[test]
fn the_selected_modes_pill_is_lit_and_the_others_are_not() {
    let mut h = Harness::with(crate::fonts::context(), WINDOW_SIZE);
    let mut clip = MidiClip::new(1, "Pills".to_string());
    let accent = crate::theme::palette().daw_accent;
    for selected in EditTool::ALL {
        h.mode = selected;
        h.frame(&mut clip, Vec::new());
        for m in EditTool::ALL {
            let pill = GEOMETRY.get(&h.ctx, &format!("mode_{m:?}"));
            let face = shapes_in(&h, pill)
                .into_iter()
                .find_map(|s| match s {
                    egui::Shape::Rect(r) if (r.rect.size() - pill.size()).length() < 0.5 => {
                        Some(r.fill)
                    }
                    _ => None,
                })
                .expect("the pill's face");
            assert_eq!(
                face == accent,
                m == selected,
                "{m:?} with {selected:?} selected"
            );
        }
    }
}

#[test]
fn hovering_a_mode_pill_names_the_mode_and_its_key() {
    let mut h = Harness::with(crate::fonts::context(), WINDOW_SIZE);
    let mut clip = MidiClip::new(1, "Pills".to_string());
    h.frame(&mut clip, Vec::new());
    for (m, name) in
        EditTool::ALL
            .into_iter()
            .zip(["Edit (1)", "Paint (2)", "Cut (3)", "Listen (4)"])
    {
        let at = GEOMETRY.get(&h.ctx, &format!("mode_{m:?}")).center();
        h.frame(&mut clip, vec![egui::Event::PointerMoved(at)]);
        // A tooltip waits for the pointer to rest.
        let shown = (0..40).any(|_| {
            h.frame(&mut clip, Vec::new());
            texts(&h).iter().any(|t| t.starts_with(name))
        });
        assert!(shown, "{m:?}'s hover text starts with {name}");
    }
}

#[test]
fn in_edit_a_drag_on_empty_space_still_box_selects() {
    let mut h = Harness::new();
    let mut clip = two_clicked_notes(&mut h);
    assert_eq!(h.mode, EditTool::Edit);
    press_move_release(
        &mut h,
        &mut clip,
        egui::pos2(450.0, 180.0),
        egui::pos2(600.0, 280.0),
    );
    assert_eq!(clip.notes.len(), 2, "nothing painted");
    assert_eq!(clip.selected_notes.len(), 2, "both notes boxed");
}

#[test]
fn in_listen_no_primary_press_selects_moves_or_places_a_note() {
    let mut h = Harness::new();
    let mut clip = two_clicked_notes(&mut h);
    h.mode = EditTool::Listen;
    let (notes, selected) = (clip.notes.clone(), clip.selected_notes.clone());
    // A box over both notes, a click on empty space, a drag of a note three rows down.
    press_move_release(
        &mut h,
        &mut clip,
        egui::pos2(450.0, 180.0),
        egui::pos2(600.0, 280.0),
    );
    click(&mut h, &mut clip, egui::pos2(700.0, 400.0));
    drag_down_from_upper_note(&mut h, &mut clip);
    // A sweep up the value lane through the notes' column.
    let lane = GEOMETRY.get(&h.ctx, "lane_grid");
    let view = TimelineView::new(clip.visible_bars, clip.scroll_beats, 4.0);
    let x = view.beat_to_x(lane, clip.notes[0].start_beat) + 1.0;
    press_move_release(
        &mut h,
        &mut clip,
        egui::pos2(x, lane.bottom() - 4.0),
        egui::pos2(x, lane.top() + 2.0),
    );
    assert_eq!(clip.notes, notes);
    assert_eq!(clip.selected_notes, selected);
}

/// A chord (60, 64, 67) over beats 0 to 2 with a second 64 at 1.0 to 1.5, a gap, then a short 72.
fn listening_to_a_chord_a_gap_and_a_short_note(h: &mut Harness) -> MidiClip {
    let mut clip = MidiClip::new(1, "Listen".to_string());
    let notes = [
        (60, 0.0, 2.0, 90),
        (64, 0.0, 2.0, 70),
        (67, 0.0, 2.0, 50),
        (64, 1.0, 0.5, 110),
        (72, 4.0, 0.5, 100),
    ];
    *clip.notes = notes
        .iter()
        .enumerate()
        .map(|(i, &(pitch, start, len, velocity))| MidiNote {
            velocity,
            ..note(i as u64 + 1, pitch, start, len)
        })
        .collect();
    clip.next_note_id = 100;
    h.mode = EditTool::Listen;
    h.frame(&mut clip, Vec::new());
    h.frame(&mut clip, Vec::new());
    clip
}

/// What each frame of a press-move-release along `path` wanted sounding, sorted by pitch.
fn listened_along(h: &mut Harness, clip: &mut MidiClip, path: &[egui::Pos2]) -> Vec<Vec<(u8, u8)>> {
    drag_through(h, clip, path)
        .into_iter()
        .map(|mut r| {
            r.sounding.sort();
            r.sounding
        })
        .collect()
}

#[test]
fn in_listen_a_press_on_empty_space_scrubs_the_notes_under_the_pointer_and_release_stops() {
    let mut h = Harness::new();
    let mut clip = listening_to_a_chord_a_gap_and_a_short_note(&mut h);
    let chord = vec![(60, 90), (64, 70), (67, 50)];
    let table = [
        (3.0, vec![]),
        (0.5, chord.clone()),
        (1.25, vec![(60, 90), (64, 110), (67, 50)]),
        (1.9, chord),
        (2.0, vec![]),
        (4.25, vec![(72, 100)]),
        (5.0, vec![]),
    ];
    let mut path: Vec<egui::Pos2> = table.iter().map(|(b, _)| at(&h, &clip, *b, 62)).collect();
    path.push(*path.last().unwrap());
    let heard = listened_along(&mut h, &mut clip, &path);
    for (i, (beat, want)) in table.iter().enumerate() {
        assert_eq!(&heard[i], want, "at beat {beat}");
    }
    assert_eq!(
        heard.last().unwrap(),
        &vec![],
        "the release stops everything"
    );
}

#[test]
fn in_listen_a_press_on_a_note_holds_that_note_alone_wherever_the_pointer_goes() {
    let mut h = Harness::new();
    let mut clip = listening_to_a_chord_a_gap_and_a_short_note(&mut h);
    let path = [
        at(&h, &clip, 0.5, 67),
        at(&h, &clip, 0.5, 60),
        at(&h, &clip, 3.0, 62),
        at(&h, &clip, 3.0, 62),
    ];
    let heard = listened_along(&mut h, &mut clip, &path);
    assert_eq!(heard[..3], vec![vec![(67, 50)]; 3][..]);
    assert_eq!(heard[3], vec![(67, 50)], "still held, pointer off the note");
    assert_eq!(heard[4], vec![], "empty after the release");
}

#[test]
fn in_listen_a_press_reports_notes_only_while_the_song_is_stopped() {
    let mut h = Harness::new();
    let mut clip = listening_to_a_chord_a_gap_and_a_short_note(&mut h);
    for playing in [true, false] {
        h.playing = playing;
        for pitch in [62, 67] {
            let p = at(&h, &clip, 0.5, pitch);
            let heard = listened_along(&mut h, &mut clip, &[p, p]);
            assert_eq!(
                heard.iter().all(Vec::is_empty),
                playing,
                "{pitch} {playing}"
            );
        }
    }
}

#[test]
fn in_paint_a_click_on_empty_space_places_one_note() {
    let mut h = Harness::new();
    let mut clip = painting(&mut h);
    let p = at(&h, &clip, 2.05, 66);
    click(&mut h, &mut clip, p);
    assert_eq!(row(&clip, 66), vec![(2.0, 0.5, 70)]);
}

#[test]
fn in_paint_with_two_notes_selected_a_click_on_empty_space_only_deselects_and_a_second_paints_one_note(
) {
    let mut h = Harness::new();
    let mut clip = painting_with_a_selection(&mut h);
    let mut other = note(2, 80, 0.0, 0.5);
    other.velocity = 70;
    clip.notes.push(other);
    clip.selected_notes = clip.notes.iter().map(|n| n.id).collect();
    let p = at(&h, &clip, 2.05, 66);
    click(&mut h, &mut clip, p);
    assert!(row(&clip, 66).is_empty(), "the first click paints nothing");
    assert!(clip.selected_notes.is_empty(), "it clears the selection");
    assert!(!clip.history.can_undo(), "and takes no undo step");
    click(&mut h, &mut clip, p);
    assert_eq!(row(&clip, 66), vec![(2.0, 0.5, 70)]);
}

#[test]
fn in_paint_with_one_note_selected_a_click_on_empty_space_paints_one_note_at_once() {
    let mut h = Harness::new();
    let mut clip = painting_with_a_selection(&mut h);
    let p = at(&h, &clip, 2.05, 66);
    click(&mut h, &mut clip, p);
    assert_eq!(row(&clip, 66), vec![(2.0, 0.5, 70)]);
    assert!(
        clip.selected_notes.is_empty(),
        "the old note is deselected, the new one not selected"
    );
    assert!(clip.history.can_undo(), "one undo step for the note");
}

#[test]
fn in_paint_with_a_selection_a_drag_on_empty_space_still_paints_at_once() {
    let mut h = Harness::new();
    let mut clip = painting_with_a_selection(&mut h);
    let path = [at(&h, &clip, 2.05, 66), at(&h, &clip, 2.6, 66)];
    drag_through(&mut h, &mut clip, &path);
    assert_eq!(starts(&clip, 66), vec![2.0, 2.5]);
    assert!(
        clip.selected_notes.is_empty(),
        "the drag drops the selection"
    );
}

#[test]
fn a_paint_click_and_a_paint_drag_place_the_first_note_on_the_same_beat_with_snap_off() {
    let mut h = Harness::new();
    let mut clip = painting(&mut h);
    h.snap_enabled = false;
    let p = at(&h, &clip, 2.05, 66);
    click(&mut h, &mut clip, p);
    let path = [at(&h, &clip, 2.05, 69), at(&h, &clip, 2.3, 69)];
    drag_through(&mut h, &mut clip, &path);
    assert_eq!(starts(&clip, 66), vec![2.0], "a click places on the grid");
    assert_eq!(
        starts(&clip, 69),
        vec![2.0],
        "and so does a drag's first note"
    );
}

#[test]
fn the_grid_modifier_at_a_paint_press_keeps_the_first_note_snapped() {
    let mut h = Harness::new();
    let mut clip = painting(&mut h);
    let grid = crate::controls::current().grid();
    h.modifiers = egui::Modifiers {
        shift: grid == crate::controls::Modifier::Shift,
        ctrl: grid == crate::controls::Modifier::Ctrl,
        command: grid == crate::controls::Modifier::Ctrl,
        alt: grid == crate::controls::Modifier::Alt,
        ..Default::default()
    };
    let path = [at(&h, &clip, 2.05, 66), at(&h, &clip, 2.3, 66)];
    drag_through(&mut h, &mut clip, &path);
    assert_eq!(starts(&clip, 66), vec![2.0]);
}

#[test]
fn a_paint_drag_lays_notes_back_to_back_on_the_starting_row_with_the_last_clicked_notes_length_and_velocity(
) {
    let mut h = Harness::new();
    let mut clip = painting(&mut h);
    let path = [
        at(&h, &clip, 2.05, 66),
        at(&h, &clip, 2.6, 67),
        at(&h, &clip, 3.1, 69),
        at(&h, &clip, 3.6, 71),
    ];
    drag_through(&mut h, &mut clip, &path);
    assert_eq!(
        row(&clip, 66),
        vec![
            (2.0, 0.5, 70),
            (2.5, 0.5, 70),
            (3.0, 0.5, 70),
            (3.5, 0.5, 70)
        ],
        "from the snapped press beat, though the pointer wandered up"
    );
    assert_eq!(
        clip.notes.len(),
        5,
        "nothing on the rows the pointer crossed"
    );
    assert!(h.ons.borrow().contains(&66), "the painted row rings");
}

#[test]
fn a_paint_drag_steps_by_the_length_rounded_up_to_the_grid_only_with_snap_on() {
    for (snap, length, want) in [
        (true, 0.5, vec![2.0, 2.5, 3.0]),
        (true, 0.3, vec![2.0, 2.5, 3.0]),
        (false, 0.3, vec![2.0, 2.3, 2.6, 2.9]),
    ] {
        let mut h = Harness::new();
        let mut clip = painting(&mut h);
        clip.default_length = length;
        h.snap_enabled = snap;
        let path = [at(&h, &clip, 2.05, 66), at(&h, &clip, 3.1, 66)];
        drag_through(&mut h, &mut clip, &path);
        let got = starts(&clip, 66);
        assert_eq!(
            got.len(),
            want.len(),
            "snap {snap}, length {length}: {got:?}"
        );
        for (g, w) in got.iter().zip(&want) {
            assert!(
                (g - w).abs() < 1e-4,
                "snap {snap}, length {length}: {got:?}"
            );
        }
        assert!(row(&clip, 66).iter().all(|n| (n.1 - length).abs() < 1e-6));
    }
}

#[test]
fn a_paint_drag_to_the_left_lays_notes_leftwards() {
    let mut h = Harness::new();
    let mut clip = painting(&mut h);
    let path = [
        at(&h, &clip, 3.05, 66),
        at(&h, &clip, 2.6, 66),
        at(&h, &clip, 1.6, 66),
    ];
    drag_through(&mut h, &mut clip, &path);
    assert_eq!(starts(&clip, 66), vec![1.5, 2.0, 2.5, 3.0]);
}

#[test]
fn dragging_back_over_painted_notes_removes_none() {
    let mut h = Harness::new();
    let mut clip = painting(&mut h);
    let path = [
        at(&h, &clip, 2.05, 66),
        at(&h, &clip, 3.6, 66),
        at(&h, &clip, 2.6, 66),
        at(&h, &clip, 2.1, 66),
    ];
    drag_through(&mut h, &mut clip, &path);
    assert_eq!(starts(&clip, 66), vec![2.0, 2.5, 3.0, 3.5]);
}

#[test]
fn a_slot_a_note_of_the_same_pitch_overlaps_is_skipped_and_the_next_free_slot_is_painted() {
    let mut h = Harness::new();
    let mut clip = painting(&mut h);
    let mut long = note(50, 66, 2.75, 0.5);
    long.velocity = 30;
    clip.notes.push(long);
    let path = [
        at(&h, &clip, 2.05, 66),
        at(&h, &clip, 2.6, 66),
        at(&h, &clip, 3.6, 66),
    ];
    drag_through(&mut h, &mut clip, &path);
    assert_eq!(
        row(&clip, 66),
        vec![(2.0, 0.5, 70), (2.75, 0.5, 30), (3.5, 0.5, 70)],
        "2.5 and 3.0 overlap the written note, which stays as it was"
    );
}

#[test]
fn a_note_of_another_pitch_under_the_drag_is_untouched_and_a_chord_builds() {
    let mut h = Harness::new();
    let mut clip = painting(&mut h);
    clip.notes.push(note(50, 69, 2.0, 2.0));
    let path = [at(&h, &clip, 2.05, 66), at(&h, &clip, 3.1, 66)];
    drag_through(&mut h, &mut clip, &path);
    assert_eq!(starts(&clip, 66), vec![2.0, 2.5, 3.0]);
    assert_eq!(row(&clip, 69), vec![(2.0, 2.0, 100)]);
}

#[test]
fn nothing_is_painted_before_the_clips_start() {
    let mut h = Harness::new();
    let mut clip = painting(&mut h);
    let left_of_grid = at(&h, &clip, 0.0, 66) - egui::vec2(30.0, 0.0);
    let path = [
        at(&h, &clip, 1.05, 66),
        at(&h, &clip, 0.3, 66),
        left_of_grid,
    ];
    drag_through(&mut h, &mut clip, &path);
    assert_eq!(starts(&clip, 66), vec![0.0, 0.5, 1.0]);
}

#[test]
fn a_whole_paint_drag_undoes_in_one_step() {
    let mut h = Harness::new();
    let mut clip = painting(&mut h);
    let before = Vec::clone(&clip.notes);
    let path = [at(&h, &clip, 2.05, 66), at(&h, &clip, 3.6, 66)];
    drag_through(&mut h, &mut clip, &path);
    assert_eq!(clip.notes.len(), before.len() + 4);
    clip.step_history(UndoStep::Undo);
    assert_eq!(*clip.notes, before);
    assert!(!clip.history.can_undo(), "one step for the whole drag");
}

#[test]
fn in_paint_a_drag_on_a_note_moves_it_as_in_edit() {
    let mut h = Harness::new();
    let mut clip = painting(&mut h);
    let path = [
        at(&h, &clip, 0.25, 64),
        at(&h, &clip, 1.25, 64),
        at(&h, &clip, 2.25, 64),
    ];
    drag_through(&mut h, &mut clip, &path);
    assert_eq!(clip.notes.len(), 1, "nothing painted");
    assert_eq!(clip.notes[0].start_beat, 2.0, "the note moved");
}

/// A press and release of `button` at `p`, under the harness's modifiers.
fn click_button(h: &mut Harness, clip: &mut MidiClip, button: egui::PointerButton, p: egui::Pos2) {
    let modifiers = h.modifiers;
    let event = |pressed| egui::Event::PointerButton {
        pos: p,
        button,
        pressed,
        modifiers,
    };
    h.frame(clip, vec![egui::Event::PointerMoved(p), event(true)]);
    h.frame(clip, vec![event(false)]);
}

#[test]
fn a_click_on_the_background_drops_the_selection_in_every_mode_with_either_button() {
    use egui::PointerButton::{Primary, Secondary};
    let empty = egui::pos2(300.0, 320.0);
    for mode in EditTool::ALL {
        for button in [Primary, Secondary] {
            for (selected, held) in [(1, false), (2, false), (2, true)] {
                let mut h = Harness::new();
                let mut clip = two_clicked_notes(&mut h);
                clip.selected_notes = clip.notes.iter().take(selected).map(|n| n.id).collect();
                let before = clip.selected_notes.clone();
                h.mode = mode;
                if held {
                    h.modifiers = holding(crate::controls::Modifier::Ctrl);
                }
                let depth = undo_depth(&clip);
                click_button(&mut h, &mut clip, button, empty);
                let case = format!("{mode:?} {button:?} {selected} {held}");
                // The modifier keeps it, except where the click edits (place or erase).
                let edits = matches!(mode, EditTool::Edit | EditTool::Paint);
                let kept = if held && !edits {
                    before
                } else {
                    Default::default()
                };
                assert_eq!(clip.selected_notes, kept, "{case}");
                // Only a left click that edits, and dropped at most one note, places one.
                let places = button == Primary && edits && (selected == 1 || held);
                assert_eq!(clip.notes.len(), 2 + usize::from(places), "{case}");
                // Dropping a selection is no undo step; the placed note is one.
                assert_eq!(undo_depth(&clip), depth + usize::from(places), "{case}");
            }
        }
    }
}

#[test]
fn in_listen_a_right_press_erases_nothing() {
    let mut h = Harness::new();
    let mut clip = two_clicked_notes(&mut h);
    h.mode = EditTool::Listen;
    click_button(
        &mut h,
        &mut clip,
        egui::PointerButton::Secondary,
        egui::pos2(505.0, 200.0),
    );
    assert_eq!(clip.notes.len(), 2);
}

#[test]
fn in_paint_a_right_drag_still_erases() {
    let mut h = Harness::new();
    let mut clip = painting(&mut h);
    let p = at(&h, &clip, 0.25, 64);
    let secondary = |pressed| egui::Event::PointerButton {
        pos: p,
        button: egui::PointerButton::Secondary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    h.frame(
        &mut clip,
        vec![egui::Event::PointerMoved(p), secondary(true)],
    );
    h.frame(&mut clip, vec![secondary(false)]);
    assert!(clip.notes.is_empty(), "the eraser took the note");
}

#[test]
fn a_click_on_a_note_sets_the_velocity_the_next_painted_note_gets() {
    let mut h = Harness::new();
    let clip = painting(&mut h);
    assert_eq!((clip.default_length, clip.default_velocity), (0.5, 70));
}

#[test]
fn a_velocity_drag_sets_the_velocity_the_next_painted_note_gets() {
    let mut h = Harness::new();
    let mut clip = clip_with_a_short_quiet_note(&mut h);
    let from = at(&h, &clip, 0.25, 64);
    h.modifiers = value_mods();
    press_move_release(&mut h, &mut clip, from, from - egui::vec2(0.0, 20.0));
    h.modifiers = egui::Modifiers::NONE;
    let velocity = clip.notes[0].velocity;
    assert!(velocity > 70, "the drag raised it: {velocity}");
    assert_eq!(clip.default_velocity, velocity);
    h.mode = EditTool::Paint;
    let p = at(&h, &clip, 2.05, 66);
    click(&mut h, &mut clip, p);
    assert_eq!(row(&clip, 66)[0].2, velocity);
}

#[test]
fn the_velocity_wheel_on_a_note_sets_the_velocity_the_next_painted_note_gets() {
    alt_usable(|| {
        let mut h = Harness::new();
        let mut clip = clip_with_a_short_quiet_note(&mut h);
        let over = at(&h, &clip, 0.25, 64);
        h.frame(&mut clip, vec![egui::Event::PointerMoved(over)]);
        h.modifiers = egui::Modifiers {
            alt: true,
            ..Default::default()
        };
        h.frame(&mut clip, vec![alt_notch(true)]);
        h.modifiers = egui::Modifiers::NONE;
        assert_eq!(clip.notes[0].velocity, 75);
        assert_eq!(clip.default_velocity, 75);
    });
}

#[test]
fn a_paint_drag_held_still_writes_nothing_after_the_first_note() {
    let mut h = Harness::new();
    let mut clip = painting(&mut h);
    let from = at(&h, &clip, 1.0, 66);
    h.frame(
        &mut clip,
        vec![egui::Event::PointerMoved(from), button(true, from)],
    );
    assert_eq!(clip.notes.len(), 1, "the press paints the first note");
    let generation = clip.notes.generation();
    for _ in 0..8 {
        h.frame(&mut clip, vec![]);
    }
    assert_eq!(clip.notes.generation(), generation);
}

/// Modifiers holding the copy key of the scheme in force.
fn holding_paint_long() -> egui::Modifiers {
    let m = crate::controls::current().copy();
    egui::Modifiers {
        shift: m == crate::controls::Modifier::Shift,
        ctrl: m == crate::controls::Modifier::Ctrl,
        command: m == crate::controls::Modifier::Ctrl,
        alt: m == crate::controls::Modifier::Alt,
        ..Default::default()
    }
}

#[test]
fn with_the_paint_long_modifier_a_paint_drag_draws_one_note_that_follows_the_pointer() {
    let mut h = Harness::new();
    let mut clip = painting(&mut h);
    let step = 1.0 / clip.grid_division as f32;
    h.modifiers = holding_paint_long();
    let path = [
        at(&h, &clip, 2.05, 66),
        at(&h, &clip, 2.6, 67),
        at(&h, &clip, 3.6, 69),
    ];
    drag_through(&mut h, &mut clip, &path);
    assert_eq!(clip.notes.len(), 2, "the old note and one new one");
    let long = row(&clip, 66);
    assert_eq!(long.len(), 1, "on the pressed row");
    let (start, length, velocity) = long[0];
    assert_eq!((start, velocity), (2.0, 70));
    let end = start + length;
    assert!(
        (end - 3.6).abs() <= step && ((end / step).round() * step - end).abs() < 1e-4,
        "the end follows the pointer, snapped: {end}"
    );
}

#[test]
fn a_paint_long_drag_pulled_back_left_keeps_the_smallest_length() {
    let mut h = Harness::new();
    let mut clip = painting(&mut h);
    let step = 1.0 / clip.grid_division as f32;
    h.modifiers = holding_paint_long();
    let path = [at(&h, &clip, 2.05, 66), at(&h, &clip, 1.0, 66)];
    drag_through(&mut h, &mut clip, &path);
    assert_eq!(row(&clip, 66), vec![(2.0, step, 70)]);
}

#[test]
fn a_paint_long_drag_is_one_undo_step_and_the_length_becomes_the_default() {
    let mut h = Harness::new();
    let mut clip = painting(&mut h);
    let before = Vec::clone(&clip.notes);
    h.modifiers = holding_paint_long();
    let path = [at(&h, &clip, 2.05, 66), at(&h, &clip, 3.0, 66)];
    drag_through(&mut h, &mut clip, &path);
    let length = row(&clip, 66)[0].1;
    h.modifiers = egui::Modifiers::NONE;
    let p = at(&h, &clip, 5.05, 60);
    click(&mut h, &mut clip, p);
    assert_eq!(
        row(&clip, 60)[0].1,
        length,
        "the next placed note copies it"
    );
    clip.step_history(UndoStep::Undo);
    clip.step_history(UndoStep::Undo);
    assert_eq!(*clip.notes, before);
    assert!(!clip.history.can_undo(), "one step for the long note");
}

#[test]
fn releasing_the_paint_long_modifier_mid_drag_still_gives_one_note() {
    let mut h = Harness::new();
    let mut clip = painting(&mut h);
    h.modifiers = holding_paint_long();
    let (first, mid, last) = (
        at(&h, &clip, 2.05, 66),
        at(&h, &clip, 2.6, 66),
        at(&h, &clip, 3.6, 66),
    );
    h.frame(
        &mut clip,
        vec![egui::Event::PointerMoved(first), button(true, first)],
    );
    h.frame(&mut clip, vec![egui::Event::PointerMoved(mid)]);
    h.modifiers = egui::Modifiers::NONE;
    h.frame(&mut clip, vec![egui::Event::PointerMoved(last)]);
    h.frame(&mut clip, vec![button(false, last)]);
    assert_eq!(row(&clip, 66).len(), 1);
}

#[test]
fn a_paint_long_drag_that_barely_moves_leaves_one_note_of_one_grid_step() {
    let mut h = Harness::new();
    let mut clip = painting(&mut h);
    let step = 1.0 / clip.grid_division as f32;
    h.modifiers = holding_paint_long();
    let first = at(&h, &clip, 2.05, 66);
    press_move_release(&mut h, &mut clip, first, first + egui::vec2(0.0, 40.0));
    assert_eq!(row(&clip, 66), vec![(2.0, step, 70)]);
}
