//! The Scale tab through real frames: pointer and key events fed frame by frame, the rows and
//! lines read back from what the panel painted.

use super::edit_ops::tests::note;
use super::paint_mode_tests::{click, drag_through};
use super::performance_pane::GEOMETRY;
use super::pointer_and_key_tests::{key, press_move_release, Harness};
use super::*;
use crate::computer_keyboard::KeyboardScale;
use crate::midi_clip::NoteKey;
use crate::ui::widgets::{key_colours, row_background, BLACK_KEY, WHITE_KEY};

pub(super) const C_MAJOR: NoteKey = (0, KeyboardScale::Major);
pub(super) const A_MINOR_PENTATONIC: NoteKey = (9, KeyboardScale::MinorPentatonic);

/// A harness in `key` and a clip on `view` holding `pitches` as notes starting together at
/// beat 2, all selected, drawn twice so the first view is settled.
pub(super) fn rig(key: NoteKey, view: PitchView, pitches: &[u8]) -> (Harness, MidiClip) {
    let mut h = Harness::with(crate::fonts::context(), WINDOW_SIZE);
    h.project_key = key;
    let mut clip = MidiClip::new(1, "Scale".to_string());
    clip.pitch_view = view;
    *clip.notes = pitches
        .iter()
        .enumerate()
        .map(|(i, &p)| note(i as u64 + 1, p, 2.0, 2.0))
        .collect();
    clip.selected_notes = clip.notes.iter().map(|n| n.id).collect();
    clip.next_note_id = 100;
    h.frame(&mut clip, Vec::new());
    h.frame(&mut clip, Vec::new());
    (h, clip)
}

pub(super) fn axis_of(h: &Harness, clip: &MidiClip) -> PitchAxis {
    PitchAxis::for_view(clip.pitch_view, h.project_key)
}

/// The screen y of the middle of `pitch`'s row or line.
pub(super) fn y_of(h: &Harness, clip: &MidiClip, pitch: u8) -> f32 {
    let (top, bottom) = axis_of(h, clip).span(pitch);
    GEOMETRY.get(&h.ctx, "note_grid").top() + (top + bottom) / 2.0
}

/// Where `beat` on `pitch`'s row is drawn: a little inside the beat, mid-row.
pub(super) fn at(h: &Harness, clip: &MidiClip, beat: f32, pitch: u8) -> egui::Pos2 {
    let grid = GEOMETRY.get(&h.ctx, "note_grid");
    let view = TimelineView::new(clip.visible_bars, clip.scroll_beats, 4.0);
    egui::pos2(view.beat_to_x(grid, beat) + 0.5, y_of(h, clip, pitch))
}

pub(super) fn click_tab(h: &mut Harness, clip: &mut MidiClip, tab: &str) {
    let at = GEOMETRY.get(&h.ctx, tab).center();
    click(h, clip, at);
}

pub(super) fn pitches(clip: &MidiClip) -> Vec<u8> {
    clip.notes.iter().map(|n| n.note).collect()
}

fn drag_one_row_up(h: &mut Harness, clip: &mut MidiClip, grab: u8) {
    let from = at(h, clip, 2.5, grab);
    press_move_release(h, clip, from, from - egui::vec2(0.0, ROW_H));
}

#[test]
fn a_chord_dragged_up_one_row_moves_by_scale_rows_in_c_major() {
    let (mut h, mut clip) = rig(C_MAJOR, PitchView::Scale, &[60, 64, 67]);
    drag_one_row_up(&mut h, &mut clip, 64);
    assert_eq!(pitches(&clip), vec![62, 65, 69], "C-E-G becomes D-F-A");
}

#[test]
fn a_chord_dragged_up_one_row_moves_by_scale_rows_in_a_minor_pentatonic() {
    let (mut h, mut clip) = rig(A_MINOR_PENTATONIC, PitchView::Scale, &[60, 64, 67]);
    drag_one_row_up(&mut h, &mut clip, 64);
    assert_eq!(pitches(&clip), vec![62, 67, 69], "C-E-G becomes D-G-A");
}

#[test]
fn undo_after_a_scale_tab_drag_restores_the_pitches() {
    let (mut h, mut clip) = rig(C_MAJOR, PitchView::Scale, &[60, 64, 67]);
    drag_one_row_up(&mut h, &mut clip, 64);
    assert_ne!(pitches(&clip), vec![60, 64, 67]);
    clip.step_history(crate::edit_history::UndoStep::Undo);
    assert_eq!(pitches(&clip), vec![60, 64, 67]);
}

#[test]
fn a_chord_dragged_past_the_top_of_the_scale_rows_keeps_its_shape_in_rows() {
    let (mut h, mut clip) = rig(C_MAJOR, PitchView::Scale, &[60, 64, 67]);
    drag_one_row_up(&mut h, &mut clip, 64);
    // Far above the grid: the top row is G9 (127); the chord's top note ends there and the
    // others keep their rows: E below G is a third, C a fifth.
    let from = at(&h, &clip, 2.5, 65);
    press_move_release(
        &mut h,
        &mut clip,
        from,
        from - egui::vec2(0.0, 300.0 * ROW_H),
    );
    assert_eq!(
        pitches(&clip),
        vec![120, 124, 127],
        "the top note on G9, the others two rows apart each"
    );
}

#[test]
fn the_up_arrow_moves_a_selection_one_scale_step_and_ctrl_up_one_octave() {
    let (mut h, mut clip) = rig(A_MINOR_PENTATONIC, PitchView::Scale, &[60, 64]);
    h.frame(&mut clip, vec![key(egui::Key::ArrowUp)]);
    assert_eq!(pitches(&clip), vec![62, 67], "C-E to D-G");
    h.modifiers = egui::Modifiers {
        ctrl: true,
        command: true,
        ..Default::default()
    };
    h.frame(&mut clip, vec![key(egui::Key::ArrowUp)]);
    assert_eq!(
        pitches(&clip),
        vec![74, 79],
        "five rows, an octave of the pentatonic"
    );
    h.frame(&mut clip, vec![key(egui::Key::ArrowDown)]);
    assert_eq!(pitches(&clip), vec![62, 67]);
}

#[test]
fn a_click_and_a_paint_drag_place_only_scale_notes() {
    let (mut h, mut clip) = rig(A_MINOR_PENTATONIC, PitchView::Scale, &[]);
    let axis = axis_of(&h, &clip);
    let grid = GEOMETRY.get(&h.ctx, "note_grid");
    let viewport = GEOMETRY.get(&h.ctx, "grid_viewport");
    // A click on every visible row, at its top edge, its middle and its bottom edge.
    let steps = A_MINOR_PENTATONIC.1.steps(A_MINOR_PENTATONIC.0);
    let mut clicks = 0;
    for row in 0..axis.rows() as i32 {
        let top = grid.top() + row as f32 * ROW_H;
        for y in [top + 0.2, top + ROW_H / 2.0, top + ROW_H - 0.2] {
            if y > viewport.top() + 2.0 && y < viewport.bottom() - 2.0 {
                let mut p = at(&h, &clip, 1.0, 60);
                p.y = y;
                click(&mut h, &mut clip, p);
                assert_eq!(clip.notes.len(), 1, "a click at y {y} placed one note");
                assert!(steps.contains(clip.notes[0].note), "{:?}", pitches(&clip));
                clip.notes.clear();
                clip.selected_notes.clear();
                clicks += 1;
            }
        }
    }
    assert!(clicks > 30, "{clicks} clicks");

    clip.notes.clear();
    h.mode = EditTool::Paint;
    let start = at(&h, &clip, 1.0, 62);
    let path: Vec<_> = (0..6)
        .map(|i| start + egui::vec2(i as f32 * 20.0, (i % 2) as f32 * 5.0))
        .collect();
    drag_through(&mut h, &mut clip, &path);
    assert!(!clip.notes.is_empty());
    assert!(
        clip.notes.iter().all(|n| steps.contains(n.note)),
        "{:?}",
        pitches(&clip)
    );
}

/// Every filled rect the last frame painted, `Shape::Vec`s opened.
pub(super) fn rects(h: &Harness) -> Vec<egui::epaint::RectShape> {
    fn walk(shape: &egui::Shape, out: &mut Vec<egui::epaint::RectShape>) {
        match shape {
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
            egui::Shape::Rect(r) => out.push(r.clone()),
            _ => {}
        }
    }
    let mut out = Vec::new();
    h.shapes.iter().for_each(|c| walk(&c.shape, &mut out));
    out
}

type Texts = Vec<(egui::Pos2, String)>;
type Lines = Vec<([egui::Pos2; 2], egui::Stroke)>;

/// Every text and line segment of the last frame.
fn texts_and_lines(h: &Harness) -> (Texts, Lines) {
    fn walk(shape: &egui::Shape, texts: &mut Texts, lines: &mut Lines) {
        match shape {
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, texts, lines)),
            egui::Shape::Text(t) => texts.push((t.pos, t.galley.text().to_string())),
            egui::Shape::LineSegment { points, stroke } => lines.push((*points, *stroke)),
            _ => {}
        }
    }
    let (mut texts, mut lines) = (Vec::new(), Vec::new());
    h.shapes
        .iter()
        .for_each(|c| walk(&c.shape, &mut texts, &mut lines));
    (texts, lines)
}

/// The y centres, from the grid's top, of the 3 px high rects drawn over the grid.
fn line_centres(h: &Harness) -> Vec<f32> {
    let grid = GEOMETRY.get(&h.ctx, "note_grid");
    let mut centres: Vec<f32> = rects(h)
        .iter()
        .filter(|r| (r.rect.height() - 3.0).abs() < 1e-3 && r.rect.width() > 20.0)
        .filter(|r| r.rect.left() >= grid.left())
        .map(|r| r.rect.center().y - grid.top())
        .collect();
    centres.sort_by(f32::total_cmp);
    centres.dedup_by(|a, b| (*a - *b).abs() < 1e-3);
    centres
}

/// A locked line is drawn on whole pixels, so its centre is within half a pixel of where the
/// axis puts it.
fn assert_lines_at(actual: &[f32], expected: &[f32], what: &str) {
    assert_eq!(actual.len(), expected.len(), "{what}: {actual:?}");
    for (a, e) in actual.iter().zip(expected) {
        assert!(
            (a - e).abs() <= 0.5 + 1e-3,
            "{what}: {actual:?} vs {expected:?}"
        );
    }
}

#[test]
fn an_off_scale_note_is_a_three_pixel_line_on_the_row_boundary() {
    // D minor (the default key): C# (61) is off-scale, between C (60)... no: between D (62)
    // and the C below it: the boundary is the top of C's row.
    let (h, clip) = rig(
        crate::computer_keyboard::DEFAULT_KEY,
        PitchView::Scale,
        &[61],
    );
    let axis = axis_of(&h, &clip);
    assert_lines_at(
        &line_centres(&h),
        &[axis.span(60).0],
        "on the top edge of the C row",
    );
    assert_eq!(axis.span(60).0, axis.span(62).1);
}

#[test]
fn two_off_scale_notes_in_a_three_semitone_gap_sit_two_pixels_either_side() {
    // A minor pentatonic: B-flat (70) and B (71) between A (69) and C (72).
    let (h, clip) = rig(A_MINOR_PENTATONIC, PitchView::Scale, &[70, 71]);
    let boundary = axis_of(&h, &clip).span(69).0;
    assert_lines_at(
        &line_centres(&h),
        &[boundary - 2.0, boundary + 2.0],
        "the lower pitch below",
    );
}

#[test]
fn an_off_scale_note_below_the_lowest_row_sits_at_its_outer_edge() {
    // B major's lowest row is C#0 (13); C0 (12) has none.
    let (h, clip) = rig((11, KeyboardScale::Major), PitchView::Scale, &[12]);
    let axis = axis_of(&h, &clip);
    assert_lines_at(
        &line_centres(&h),
        &[axis.content_height() - 1.5],
        "the outer edge",
    );
}

/// The key rect of `pitch`'s row (the painted one), and its grid row's.
fn row_fills(h: &Harness, clip: &MidiClip, pitch: u8) -> (egui::Color32, egui::Color32) {
    let grid = GEOMETRY.get(&h.ctx, "note_grid");
    let top = grid.top() + axis_of(h, clip).span(pitch).0;
    let first = |left: f32| {
        rects(h)
            .into_iter()
            .find(|r| {
                (r.rect.top() - top).abs() < 1e-3
                    && (r.rect.left() - left).abs() < 1e-3
                    && (r.rect.height() - ROW_H).abs() < 1e-3
            })
            .unwrap_or_else(|| panic!("no row painted for pitch {pitch}"))
            .fill
    };
    (first(grid.left() - KEY_COL_WIDTH), first(grid.left()))
}

#[test]
fn the_scale_tab_colours_its_keys_by_pitch_and_labels_every_row_with_the_octave_line_on_each_d() {
    let key = crate::computer_keyboard::DEFAULT_KEY;
    let (h, clip) = rig(key, PitchView::Scale, &[62]);
    let visuals = h.ctx.global_style().visuals.clone();
    // B-flat is a black key on a black-key row, A and C white keys on white-key rows.
    let (bb_key, bb_row) = row_fills(&h, &clip, 70);
    assert_eq!(bb_key, BLACK_KEY);
    assert_eq!(bb_row, visuals.extreme_bg_color);
    assert_eq!(bb_row, row_background(70, &visuals));
    for white in [69, 72, 62] {
        let (k, row) = row_fills(&h, &clip, white);
        assert_eq!(
            (k, row),
            (WHITE_KEY, row_background(white, &visuals)),
            "pitch {white}"
        );
        assert_eq!(k, key_colours(white).fill);
    }
    let axis = axis_of(&h, &clip);
    let grid = GEOMETRY.get(&h.ctx, "note_grid");
    let (texts, lines) = texts_and_lines(&h);
    // A label at the top of every row, spelled in the key.
    for row in 0..axis.rows() as i32 {
        let pitch = axis.pitch_at_row(row);
        let at = egui::pos2(
            grid.left() - KEY_COL_WIDTH + 4.0,
            grid.top() + row as f32 * ROW_H + 1.0,
        );
        let name = crate::midi_clip::note_name_in_key(pitch, None);
        assert!(
            texts.iter().any(|(p, t)| *p == at && *t == name),
            "no label {name} at {at:?}"
        );
    }
    // The octave line: weak text colour, from the key column's left edge, on every D row.
    let octave_lines: Vec<f32> = lines
        .iter()
        .filter(|(p, s)| {
            s.color == visuals.weak_text_color() && p[0].x == grid.left() - KEY_COL_WIDTH
        })
        .map(|(p, _)| p[0].y - grid.top())
        .collect();
    let mut expected: Vec<f32> = (0..axis.rows() as i32)
        .map(|r| axis.pitch_at_row(r))
        .filter(|p| p % 12 == 2)
        .map(|p| axis.span(p).0)
        .collect();
    expected.sort_by(f32::total_cmp);
    let mut got = octave_lines;
    got.sort_by(f32::total_cmp);
    assert_eq!(got, expected, "one line above each D");
    assert_eq!(expected.len(), 10);
}

#[test]
fn a_sounding_and_a_held_scale_note_tint_their_row_and_key_and_a_sounding_off_scale_pitch_tints_nothing(
) {
    let key = crate::computer_keyboard::DEFAULT_KEY;
    let (mut h, mut clip) = rig(key, PitchView::Scale, &[62]);
    let tint = SoundingTint::of(crate::theme::palette().clip_fill);
    let count =
        |h: &Harness, color: egui::Color32| rects(h).iter().filter(|r| r.fill == color).count();
    assert_eq!(count(&h, tint.row), 0);
    // A (white) and B-flat (black) sound, C-sharp (no row) too.
    h.sounding = vec![69, 70, 61];
    h.frame(&mut clip, Vec::new());
    // The black key takes the row tint itself: two rows and that key, nothing for C-sharp.
    assert_eq!(count(&h, tint.row), 3);
    assert_eq!(count(&h, tint.white_key), 1);

    // A press on the B-flat key holds that row's pitch and tints the key.
    h.sounding.clear();
    let grid = GEOMETRY.get(&h.ctx, "note_grid");
    let on_key = egui::pos2(grid.left() - KEY_COL_WIDTH / 2.0, y_of(&h, &clip, 70));
    let pressed = h.frame(
        &mut clip,
        vec![
            egui::Event::PointerMoved(on_key),
            super::pointer_and_key_tests::button(true, on_key),
        ],
    );
    assert_eq!(pressed.held_piano_key, Some(70));
    assert_eq!(count(&h, tint.pressed_black_key), 1);
    h.frame(
        &mut clip,
        vec![super::pointer_and_key_tests::button(false, on_key)],
    );
}

#[test]
fn a_clip_with_named_notes_shows_the_scale_tab_inactive_and_opens_on_piano() {
    let (mut h, mut clip) = rig(C_MAJOR, PitchView::Scale, &[60]);
    assert_eq!(
        GEOMETRY.get(&h.ctx, "note_grid").height(),
        axis_of(&h, &clip).content_height()
    );
    assert!(axis_of(&h, &clip).rows() < 116, "a scale grid");
    h.note_names = vec![crate::clap_host::ClapNoteNameEntry {
        name: "Kick".to_string(),
        key: 60,
    }];
    h.frame(&mut clip, Vec::new());
    h.frame(&mut clip, Vec::new());
    assert_eq!(
        GEOMETRY.get(&h.ctx, "note_grid").height(),
        PitchAxis::Piano.content_height(),
        "the clip shows Piano although it is saved as scale"
    );
    // A click on the Scale tab does nothing, and the saved value stays.
    let tab = GEOMETRY.get(&h.ctx, "tab_Scale").center();
    click(&mut h, &mut clip, tab);
    assert_eq!(clip.pitch_view, PitchView::Scale);
    assert_eq!(
        GEOMETRY.get(&h.ctx, "note_grid").height(),
        PitchAxis::Piano.content_height()
    );
    // The hover says why.
    h.frame(
        &mut clip,
        vec![egui::Event::PointerMoved(tab + egui::vec2(3.0, 0.0))],
    );
    for _ in 0..20 {
        h.frame(&mut clip, Vec::new());
    }
    let (texts, _) = texts_and_lines(&h);
    assert!(
        texts.iter().any(|(_, t)| t.contains("named pads")),
        "{:?}",
        texts.iter().map(|(_, t)| t).collect::<Vec<_>>()
    );
    // The clip returns to its tab with a pitched instrument.
    h.note_names.clear();
    h.frame(&mut clip, Vec::new());
    assert_eq!(
        GEOMETRY.get(&h.ctx, "note_grid").height(),
        axis_of(&h, &clip).content_height()
    );
}

#[test]
fn a_tab_click_switches_the_axis_and_back_returns_the_view_to_the_same_place() {
    let (mut h, mut clip) = rig(C_MAJOR, PitchView::Piano, &[67]);
    let before = GEOMETRY.get(&h.ctx, "note_grid").top();
    let piano_height = GEOMETRY.get(&h.ctx, "note_grid").height();
    click_tab(&mut h, &mut clip, "tab_Scale");
    h.frame(&mut clip, Vec::new());
    assert_eq!(clip.pitch_view, PitchView::Scale);
    assert!(GEOMETRY.get(&h.ctx, "note_grid").height() < piano_height);
    // The pitch that was at the viewport's centre still is.
    // The row's top edge was at the viewport's middle and stays there: the switch carries the
    // point, not the row.
    let viewport = GEOMETRY.get(&h.ctx, "grid_viewport");
    let top = GEOMETRY.get(&h.ctx, "note_grid").top() + axis_of(&h, &clip).span(67).0;
    assert!(
        (top - viewport.center().y).abs() <= 1.0,
        "{top} in {viewport:?}"
    );
    click_tab(&mut h, &mut clip, "tab_Piano");
    h.frame(&mut clip, Vec::new());
    assert_eq!(clip.pitch_view, PitchView::Piano);
    let after = GEOMETRY.get(&h.ctx, "note_grid").top();
    assert!((after - before).abs() < 0.5, "{before} then {after}");
}

#[test]
fn a_clip_of_imported_pitches_edits_on_both_tabs_and_a_tab_switch_changes_no_note() {
    // As a MIDI file brings them: off the scale, below the grid.
    let (mut h, mut clip) = rig(C_MAJOR, PitchView::Piano, &[5, 61, 64, 66, 127]);
    let before = Vec::clone(&clip.notes);
    for tab in ["tab_Scale", "tab_Piano", "tab_Scale"] {
        click_tab(&mut h, &mut clip, tab);
        h.frame(&mut clip, Vec::new());
        assert_eq!(*clip.notes, before, "{tab}");
    }
    assert_eq!(clip.pitch_view, PitchView::Scale);
    // The off-scale notes in view are drawn, as lines on their row boundaries (the one below
    // C0 is `an_off_scale_note_below_the_lowest_row_sits_at_its_outer_edge`'s).
    let axis = axis_of(&h, &clip);
    assert_lines_at(
        &line_centres(&h),
        &[axis.span(65).0, axis.span(60).0],
        "F sharp and C sharp",
    );
    // E (64) is a scale note: it moves by a row, as a drag does.
    clip.selected_notes = std::iter::once(3).collect();
    h.frame(&mut clip, vec![key(egui::Key::ArrowUp)]);
    assert_eq!(clip.notes[2].note, 65);
    click_tab(&mut h, &mut clip, "tab_Piano");
    h.frame(&mut clip, vec![key(egui::Key::ArrowUp)]);
    assert_eq!(clip.notes[2].note, 66, "on Piano a semitone");
}

#[test]
fn the_window_opens_centred_on_the_first_notes_on_both_tabs() {
    for view in [PitchView::Piano, PitchView::Scale] {
        let (h, clip) = rig(C_MAJOR, view, &[84]);
        let viewport = GEOMETRY.get(&h.ctx, "grid_viewport");
        let off = (y_of(&h, &clip, 84) - viewport.center().y).abs();
        assert!(off <= ROW_H, "{view:?}: {off} px off the middle");
    }
}

#[test]
fn a_chord_dragged_to_the_edge_on_the_scale_tab_stops_as_one() {
    // Dragged far down: the lowest scale note of C major in range is C0 (12); the chord's
    // bottom note ends there and the others keep their rows (E is two rows, G four, above).
    let (mut h, mut clip) = rig(C_MAJOR, PitchView::Scale, &[60, 64, 67]);
    let from = at(&h, &clip, 2.5, 64);
    press_move_release(
        &mut h,
        &mut clip,
        from,
        from + egui::vec2(0.0, 300.0 * ROW_H),
    );
    assert_eq!(pitches(&clip), vec![12, 16, 19]);
}

#[test]
fn the_window_cannot_be_narrower_than_the_second_row_needs_and_every_item_then_fits() {
    let names = [
        "tab_Piano",
        "tab_Scale",
        "mode_Edit",
        "mode_Paint",
        "mode_Cut",
        "mode_Listen",
        "grid_snap",
        "ghost_notes",
        "tools",
        "performance_toggle",
    ];
    let row_at = |width: f32| {
        let mut h = Harness::with(crate::fonts::context(), egui::vec2(width, WINDOW_SIZE.y));
        let mut clip = MidiClip::new(1, "Row".to_string());
        h.frame(&mut clip, Vec::new());
        h.frame(&mut clip, Vec::new());
        let spacing = h.ctx.global_style().spacing.item_spacing.x;
        (names.map(|k| GEOMETRY.get(&h.ctx, k)), spacing)
    };
    let wide = 2000.0;
    let (row, spacing) = row_at(wide);
    let (tabs, tools, performance) = (row[1].right() - row[0].left(), row[8], row[9]);
    // Where the left group's last item (Tools) meets Performance, a spacing apart.
    let needed = tools.right() + spacing + performance.width() + (wide - performance.right());
    // Before the tabs the row held undo/redo after Ghost notes instead.
    let before = needed - tabs + crate::ui::widgets::undo_redo_width();
    eprintln!("row 2 collides below {needed} px now, {before} px before the tabs");
    assert!(before < needed);
    assert!(
        (MIN_WINDOW_WIDTH - needed).abs() < 1.0 && MIN_WINDOW_WIDTH >= needed,
        "the minimum is the needed width rounded up: {needed}"
    );
    let (row, _) = row_at(MIN_WINDOW_WIDTH);
    for pair in row.windows(2) {
        assert!(pair[0].right() <= pair[1].left() + 1.0, "{pair:?}");
    }
    assert!(row[9].right() <= MIN_WINDOW_WIDTH && row[0].left() >= 0.0);
    let (narrower, _) = row_at(MIN_WINDOW_WIDTH - 20.0);
    assert!(
        narrower[8].right() > narrower[9].left() + 0.5,
        "the two overlap well below the minimum"
    );
}
