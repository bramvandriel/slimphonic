use super::edit_ops::tests::note;
use super::lower_lane::{reached_notes, velocity_scroll_targets};
use super::note_grid::{ghost_rows, note_flash};
use super::*;

/// The actual bug: two overlapping notes (e.g. a chord, sharing
/// close to the same x in the velocity lane) drew in plain list
/// order, so a selected note's own bar/outline could land underneath
/// a later, unselected one. Every selected note must sort after
/// every unselected one, and a stable sort must never reorder within
/// either group.
#[test]
fn notes_selected_last_moves_only_the_selected_ones_to_the_end() {
    let notes = vec![
        note(1, 60, 0.0, 1.0),
        note(2, 64, 0.0, 1.0),
        note(3, 67, 0.0, 1.0),
        note(4, 72, 0.0, 1.0),
    ];
    let selected: HashSet<u64> = [2, 4].into_iter().collect();
    let ordered = notes_selected_last(&notes, &selected);
    let ids: Vec<u64> = ordered.iter().map(|n| n.id).collect();
    assert_eq!(
        ids,
        vec![1, 3, 2, 4],
        "unselected notes (1, 3) keep their relative order, then selected notes (2, 4) keep theirs, drawn last"
    );
}

#[test]
fn notes_selected_last_is_a_no_op_ordering_with_no_selection() {
    let notes = vec![note(1, 60, 0.0, 1.0), note(2, 64, 0.0, 1.0)];
    let ordered = notes_selected_last(&notes, &HashSet::new());
    let ids: Vec<u64> = ordered.iter().map(|n| n.id).collect();
    assert_eq!(ids, vec![1, 2]);
}

/// Regression test for a real, reported bug and its fix: with no
/// selection, hovering a bar just nudges whichever note(s) sit at
/// that beat.
#[test]
fn scroll_with_no_selection_targets_only_the_hovered_notes() {
    let notes = vec![
        note(1, 60, 0.0, 1.0), // beats [0, 1)
        note(2, 64, 2.0, 1.0), // beats [2, 3)
    ];
    let targets = velocity_scroll_targets(
        editable_notes(&notes, PitchAxis::Piano),
        &HashSet::new(),
        0.5,
        0.0,
    );
    assert_eq!(targets, vec![1]);
    let targets_empty_space = velocity_scroll_targets(
        editable_notes(&notes, PitchAxis::Piano),
        &HashSet::new(),
        1.5,
        0.0,
    );
    assert!(targets_empty_space.is_empty());
}

/// With a selection active, hovering a *selected* note's own bar
/// must move the whole selection together, not just the hovered one.
#[test]
fn scroll_over_a_selected_notes_bar_targets_the_whole_selection() {
    let notes = vec![
        note(1, 60, 0.0, 1.0),
        note(2, 64, 2.0, 1.0),
        note(3, 67, 4.0, 1.0),
    ];
    let selected: HashSet<u64> = [1, 3].into_iter().collect();
    // Hovering note 1's own bar (selected) -> the whole selection.
    let mut targets = velocity_scroll_targets(
        editable_notes(&notes, PitchAxis::Piano),
        &selected,
        0.5,
        0.0,
    );
    targets.sort_unstable();
    assert_eq!(targets, vec![1, 3]);
}

/// With a selection active, hovering a bar that isn't part of it
/// must do nothing at all -- not nudge the unselected note under the
/// pointer, and not nudge the selection either.
#[test]
fn scroll_over_an_unselected_notes_bar_does_nothing_while_a_selection_is_active() {
    let notes = vec![
        note(1, 60, 0.0, 1.0),
        note(2, 64, 2.0, 1.0), // not selected
    ];
    let selected: HashSet<u64> = [1].into_iter().collect();
    let targets = velocity_scroll_targets(
        editable_notes(&notes, PitchAxis::Piano),
        &selected,
        2.5,
        0.0,
    );
    assert!(
        targets.is_empty(),
        "hovering an unselected note's bar while a selection is active must be a no-op"
    );
}

/// A 4-beat bass note under short notes starting at beats 1, 2 and 3 (a half beat long).
fn bass_and_melody() -> Vec<MidiNote> {
    vec![
        note(1, 36, 0.0, 4.0),
        note(2, 60, 1.0, 0.5),
        note(3, 62, 2.0, 0.5),
        note(4, 64, 3.0, 0.5),
    ]
}

#[test]
fn a_note_owns_the_lane_from_its_column_to_the_next_column() {
    let notes = bass_and_melody();
    let none = HashSet::new();
    let at = |beat| reached_notes(editable_notes(&notes, PitchAxis::Piano), &none, beat, 0.0);
    assert_eq!(at(0.5), vec![1]);
    assert_eq!(at(1.2), vec![2]);
    assert_eq!(at(2.25), vec![3]);
    assert_eq!(at(3.4), vec![4]);
    // The short notes have ended: the gap belongs to no one, not the long note below.
    assert!(at(1.7).is_empty());
    assert!(at(3.7).is_empty());
}

#[test]
fn a_chord_is_reached_together() {
    let notes = vec![
        note(1, 60, 1.0, 1.0),
        note(2, 64, 1.0, 1.0),
        note(3, 36, 0.0, 4.0),
    ];
    let none = HashSet::new();
    assert_eq!(
        reached_notes(editable_notes(&notes, PitchAxis::Piano), &none, 1.5, 0.0),
        vec![1, 2]
    );
    // Before the chord the long note under it is still the one reached.
    assert_eq!(
        reached_notes(editable_notes(&notes, PitchAxis::Piano), &none, 0.97, 0.0),
        vec![3]
    );
}

#[test]
fn with_a_selection_only_selected_notes_own_the_lane() {
    let notes = bass_and_melody();
    let long_and_last: HashSet<u64> = [1, 4].into_iter().collect();
    // The unselected short notes do not cut the selected long note's reach short.
    assert_eq!(
        reached_notes(
            editable_notes(&notes, PitchAxis::Piano),
            &long_and_last,
            2.5,
            0.0
        ),
        vec![1]
    );
    assert_eq!(
        reached_notes(
            editable_notes(&notes, PitchAxis::Piano),
            &long_and_last,
            3.2,
            0.0
        ),
        vec![4]
    );
    let melody: HashSet<u64> = [2, 3].into_iter().collect();
    assert!(reached_notes(editable_notes(&notes, PitchAxis::Piano), &melody, 0.5, 0.0).is_empty());
}

#[test]
fn undo_after_paste_restores_the_selection_that_existed_before_the_paste() {
    // Undoing a Paste must restore the pre-paste selection, not leave
    // ids that no longer exist.
    let mut notes = vec![note(1, 60, 0.0, 1.0), note(2, 64, 0.0, 1.0)];
    let mut selected: HashSet<u64> = [1, 2].into_iter().collect();
    let mut history = crate::edit_history::EditHistory::new();
    let mut next_id = 3;

    push_undo(&notes, &selected, &mut history);
    let clipboard = notes.clone();
    paste_notes(&mut notes, &mut selected, &clipboard, &mut next_id, 2);
    assert_eq!(
        selected,
        [3, 4].into_iter().collect(),
        "paste selects only the fresh copies"
    );

    // What the undo button/shortcut actually does (see `draw_panel`):
    // push the current state onto redo, pop the snapshot, restore both fields from it.
    let prev = history
        .undo(UndoSnapshot {
            notes: notes.clone(),
            selected: selected.clone(),
            loop_markers: None,
            performance: None,
        })
        .expect("paste pushed one undo entry");
    notes = prev.notes;
    selected = prev.selected;

    assert_eq!(
        notes,
        vec![note(1, 60, 0.0, 1.0), note(2, 64, 0.0, 1.0)],
        "the pasted notes are gone"
    );
    assert_eq!(
        selected,
        [1, 2].into_iter().collect(),
        "the original pre-paste selection is back, not the (now-vanished) pasted ids"
    );
}

#[test]
fn a_pasted_or_duplicated_note_keeps_its_expressions_and_release_velocity() {
    let mut original = note(1, 60, 0.0, 1.0);
    original.release_velocity = 11;
    original.set_expression(crate::midi_clip::NoteExpressionKind::Tuning, 2.0);
    for way in ["paste", "duplicate"] {
        let mut notes = vec![original.clone()];
        let mut selected: HashSet<u64> = [1].into_iter().collect();
        let mut next_id = 2;
        match way {
            "paste" => {
                let clipboard = notes.clone();
                paste_notes(&mut notes, &mut selected, &clipboard, &mut next_id, 2);
            }
            _ => duplicate_notes(&mut notes, &mut selected, &mut next_id, 4.0),
        }
        let copy = &notes[1];
        assert_eq!(
            (&copy.expressions, copy.release_velocity),
            (&original.expressions, 11),
            "{way}"
        );
    }
}

#[test]
fn apply_preview_only_retriggers_on_an_actual_pitch_change() {
    use std::cell::RefCell;
    let mut sounding = Vec::new();
    let on_calls = RefCell::new(Vec::new());
    let off_calls = RefCell::new(Vec::new());
    let mut on = |p: u8, _v: u8| on_calls.borrow_mut().push(p);
    let mut off = |p: u8| off_calls.borrow_mut().push(p);

    apply_preview(&[60], 100, &mut sounding, &mut on, &mut off);
    assert_eq!(*on_calls.borrow(), vec![60]);
    assert!(off_calls.borrow().is_empty());

    // Same pitch again — no retrigger.
    apply_preview(&[60], 100, &mut sounding, &mut on, &mut off);
    assert_eq!(*on_calls.borrow(), vec![60]);

    // Different pitch — releases the old one, sounds the new one.
    apply_preview(&[64], 100, &mut sounding, &mut on, &mut off);
    assert_eq!(*on_calls.borrow(), vec![60, 64]);
    assert_eq!(*off_calls.borrow(), vec![60]);

    // Empty set — releases everything, sounds nothing.
    apply_preview(&[], 100, &mut sounding, &mut on, &mut off);
    assert_eq!(*off_calls.borrow(), vec![60, 64]);
    assert!(sounding.is_empty());
}

/// Regression test for a real, reported bug: Ctrl+C/Ctrl+V did
/// nothing in the piano roll. The old code checked `ctrl && i.key_
/// pressed(egui::Key::C)` (and `X`/`V`), but egui-winit's own
/// keyboard handler intercepts Ctrl+C/X/V at the OS-event layer and
/// pushes `egui::Event::Copy`/`Cut`/`Paste` instead of a plain
/// `Key::C`/`X`/`V` press, consuming the key event entirely -- so
/// that check could never fire, on any platform. This drives
/// `draw_panel` itself (not just the already-tested pure `paste_
/// notes` function) through a real `ctx.run` frame with an injected
/// `Event::Copy`, then a second frame with an injected `Event::
/// Paste`, so a regression in the actual `ui.input()` event wiring
/// would be caught here even if `paste_notes` itself stayed correct.
/// The piano roll's safety net for splitting `draw_panel`: hover,
/// click and drag across the whole window, in Velocity mode and in a
/// clip-bound automation mode, must never panic, and must reach the
/// note grid for real (a click on empty grid space adds a note).
/// With two notes selected, the first click on empty grid space only drops
/// the selection; the second places a note.
#[test]
fn with_two_notes_selected_a_click_on_empty_space_deselects_and_the_next_places_a_note() {
    let ctx = egui::Context::default();
    let mut clip = MidiClip::new(1, "OneClick".to_string());
    *clip.notes = vec![note(90, 60, 0.0, 1.0), note(91, 72, 0.0, 1.0)];
    clip.selected_notes = [90u64, 91].into_iter().collect();
    let mut snap_enabled = true;
    let mut time = 0.0;
    let mut frame = |events: Vec<egui::Event>, clip: &mut MidiClip| {
        time += 0.05;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 700.0),
            )),
            time: Some(time),
            events,
            ..Default::default()
        };
        let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                draw_panel(
                    ui,
                    clip,
                    TimeSignature::COMMON,
                    &[],
                    None,
                    EditorTime::default(),
                    None,
                    120.0,
                    &[],
                    &[],
                    4,
                    None,
                    crate::computer_keyboard::DEFAULT_KEY,
                    &mut snap_enabled,
                    &mut EditTool::Edit,
                    |_note: u8| false,
                    |_pitch: u8, _vel: u8| {},
                    |_pitch: u8| {},
                );
            });
        });
    };
    let button = |pressed, pos| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(Vec::new(), &mut clip);
    // Right in the grid, left of the performance pane: well past the one short note at beat 0.
    let pos = egui::pos2(550.0, 200.0);
    frame(
        vec![egui::Event::PointerMoved(pos), button(true, pos)],
        &mut clip,
    );
    frame(vec![button(false, pos)], &mut clip);
    assert_eq!(clip.notes.len(), 2, "the first click places nothing");
    assert!(clip.selected_notes.is_empty(), "it drops the selection");
    frame(
        vec![egui::Event::PointerMoved(pos), button(true, pos)],
        &mut clip,
    );
    frame(vec![button(false, pos)], &mut clip);
    assert_eq!(clip.notes.len(), 3, "the second click places a note");
}

#[test]
fn a_note_clicked_in_at_sixty_percent_of_a_cell_takes_the_left_line_and_at_eighty_the_right() {
    let grid = SnapGrid::new(4, TimeSignature::COMMON);
    assert_eq!(snap_place(3.0 + 0.6 * 0.25, grid), 3.0);
    assert_eq!(snap_place(3.0 + 0.8 * 0.25, grid), 3.25);
    assert_eq!(
        snap(3.0 + 0.6 * 0.25, grid),
        3.25,
        "a move still rounds to nearest"
    );
}

#[test]
fn hover_click_and_drag_sweep_survives_both_lower_lane_modes() {
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 700.0));
    for target in [
        LowerLane::Velocity,
        LowerLane::Automation(MidiAutomationTarget::ModWheel),
        LowerLane::Release,
        LowerLane::Expression(NoteExpressionKind::Pan),
        LowerLane::Expression(NoteExpressionKind::Tuning),
        LowerLane::Expression(NoteExpressionKind::Pressure),
        LowerLane::Expression(NoteExpressionKind::Brightness),
    ] {
        let ctx = egui::Context::default();
        let mut clip = MidiClip::new(1, "Sweep".to_string());
        *clip.notes = vec![note(90, 60, 0.0, 1.0), note(91, 64, 1.0, 2.0)];
        clip.lower_lane = target;
        let mut snap_enabled = true;
        let mut frame = |events: Vec<egui::Event>, clip: &mut MidiClip| {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            };
            let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    draw_panel(
                        ui,
                        clip,
                        TimeSignature::COMMON,
                        &[],
                        Some(1.5),
                        EditorTime::default(),
                        None,
                        120.0,
                        &[],
                        &[],
                        4,
                        None,
                        crate::computer_keyboard::DEFAULT_KEY,
                        &mut snap_enabled,
                        &mut EditTool::Edit,
                        |_note: u8| false,
                        |_pitch: u8, _vel: u8| {},
                        |_pitch: u8| {},
                    );
                });
            });
        };
        let button = |button, pressed, pos| egui::Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(Vec::new(), &mut clip);
        let start_notes = clip.notes.len();
        for y in (10..690).step_by(40) {
            for x in (10..890).step_by(80) {
                let pos = egui::pos2(x as f32, y as f32);
                let press = egui::PointerButton::Primary;
                // A plain click, then a short drag from the same spot.
                frame(
                    vec![egui::Event::PointerMoved(pos), button(press, true, pos)],
                    &mut clip,
                );
                frame(vec![button(press, false, pos)], &mut clip);
                frame(vec![button(press, true, pos)], &mut clip);
                let to = pos + egui::vec2(15.0, 8.0);
                frame(vec![egui::Event::PointerMoved(to)], &mut clip);
                frame(vec![button(press, false, to)], &mut clip);
            }
        }
        for y in (10..690).step_by(60) {
            let from = egui::pos2(400.0, y as f32);
            let middle = egui::PointerButton::Middle;
            frame(
                vec![egui::Event::PointerMoved(from), button(middle, true, from)],
                &mut clip,
            );
            frame(
                vec![egui::Event::PointerMoved(from + egui::vec2(-60.0, 30.0))],
                &mut clip,
            );
            frame(
                vec![button(middle, false, from + egui::vec2(-60.0, 30.0))],
                &mut clip,
            );
        }
        assert_ne!(
            clip.notes.len(),
            start_notes,
            "{target:?}: the sweep never reached the grid"
        );
    }
}

#[test]
fn ctrl_c_then_ctrl_v_copies_and_pastes_a_selected_note_through_real_input_events() {
    let ctx = egui::Context::default();
    // id 99: deliberately distinct from `MidiClip::new`'s own fresh
    // `next_note_id` (1), so the pasted copy's freshly assigned id
    // can never accidentally collide with the original's.
    let mut clip = MidiClip::new(1, "Test".to_string());
    *clip.notes = vec![note(99, 60, 0.0, 1.0)];
    clip.selected_notes = [99u64].into_iter().collect();
    let mut snap_enabled = true;

    let draw = |ui: &mut egui::Ui, clip: &mut MidiClip, snap_enabled: &mut bool| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            draw_panel(
                ui,
                clip,
                TimeSignature::COMMON,
                &[],
                None,
                EditorTime::default(),
                None,
                120.0,
                &[],
                &[],
                4,
                None,
                crate::computer_keyboard::DEFAULT_KEY,
                snap_enabled,
                &mut EditTool::Edit,
                |_note: u8| false,
                |_pitch: u8, _vel: u8| {},
                |_pitch: u8| {},
            );
        });
    };

    // Ctrl+C: egui-winit would deliver this as a bare `Event::Copy`,
    // never a `Key::C` press -- exactly what's injected here.
    let copy_input = egui::RawInput {
        events: vec![egui::Event::Copy],
        ..Default::default()
    };
    let copied = crate::headless_frame::run_frame(&ctx, copy_input, |ui| {
        draw(ui, &mut clip, &mut snap_enabled)
    });
    assert_eq!(
        crate::headless_frame::copied_texts(&copied),
        ["Slimphonic notes"],
        "Paste only arrives when the OS clipboard holds text"
    );

    let clipboard: Vec<MidiNote> = ctx
        .memory(|m| m.data.get_temp(egui::Id::new("piano_roll_clipboard")))
        .unwrap_or_default();
    assert_eq!(
        clipboard.len(),
        1,
        "Ctrl+C must copy the selected note into the piano roll's own clipboard"
    );
    assert_eq!(clipboard[0].id, 99);

    // Deselect, so a successful paste's selection can only have come
    // from the pasted copy, not a leftover from Copy.
    clip.selected_notes.clear();

    // Ctrl+V: egui-winit delivers this as `Event::Paste(<clipboard
    // text>)`; the payload itself is irrelevant here since this
    // editor's own clipboard lives in `ctx` memory, not the OS text
    // clipboard.
    let paste_input = egui::RawInput {
        events: vec![egui::Event::Paste(String::new())],
        ..Default::default()
    };
    let _ = crate::headless_frame::run_frame(&ctx, paste_input, |ui| {
        draw(ui, &mut clip, &mut snap_enabled)
    });

    assert_eq!(
        clip.notes.len(),
        2,
        "Ctrl+V must append a pasted copy alongside the original note"
    );
    assert_eq!(
        clip.selected_notes.len(),
        1,
        "the paste must select only the newly pasted copy"
    );
    assert!(
        !clip.selected_notes.contains(&99),
        "the original note (id 99) must not end up selected by the paste"
    );
}

#[test]
fn the_flash_is_full_at_a_notes_start_about_half_half_way_through_a_sixteenth_of_a_bar_and_gone_after_it(
) {
    // 4/4: a sixteenth of the bar is a quarter beat.
    assert_eq!(note_flash(Some(2.0), 2.0, 4.0), 1.0);
    assert!((note_flash(Some(2.125), 2.0, 4.0) - 0.5).abs() < 1e-6);
    assert_eq!(note_flash(Some(2.25), 2.0, 4.0), 0.0);
    assert_eq!(note_flash(Some(3.0), 2.0, 4.0), 0.0);
    // 3/4: a sixteenth of the bar is 3/16 beat.
    assert!((note_flash(Some(2.0 + 3.0 / 32.0), 2.0, 3.0) - 0.5).abs() < 1e-6);
}

#[test]
fn the_flash_is_0_before_a_notes_start_and_with_no_playhead() {
    assert_eq!(note_flash(Some(1.99), 2.0, 4.0), 0.0);
    assert_eq!(note_flash(None, 2.0, 4.0), 0.0);
}

#[test]
fn the_row_tint_is_the_muted_note_colour_and_not_the_selection_stroke() {
    let accent = crate::theme::palette().clip_fill;
    let tint = SoundingTint::of(accent);
    assert_eq!(tint.row, crate::theme::muted_accent(accent));
    assert_eq!(tint.black_key, tint.row);
    assert_ne!(tint.white_key, tint.row, "the keys stay apart");
    assert_ne!(tint.row, crate::theme::palette().selection_stroke);
    assert_eq!(
        tint.pressed_black_key,
        crate::blend_color(tint.row, accent, 0.7),
        "a press is well above the sounding tint"
    );
    assert_eq!(
        tint.pressed_white_key,
        crate::blend_color(tint.row, accent, 0.35),
        "a white key's press is subtler"
    );
    assert_ne!(tint.pressed_white_key, tint.pressed_black_key);
}

#[test]
fn ghost_notes_step_off_on_expand_and_a_clip_copy_keeps_the_state() {
    assert_eq!(GhostNotes::default(), GhostNotes::On);
    assert_eq!(GhostNotes::Off.next(), GhostNotes::On);
    assert_eq!(GhostNotes::On.next(), GhostNotes::Expand);
    assert_eq!(GhostNotes::Expand.next(), GhostNotes::Off);
    let mut clip = MidiClip::new(1, "P".to_string());
    clip.ghost_notes = GhostNotes::Expand;
    assert_eq!(clip.snapshot_clone().ghost_notes, GhostNotes::Expand);
}

#[test]
fn an_expanded_ghost_adds_a_dimmer_octave_above_and_below_inside_the_keyboard() {
    let rows = |p, s| ghost_rows(p, s).collect::<Vec<_>>();
    assert_eq!(rows(60, GhostNotes::On), vec![(60, false)]);
    assert_eq!(rows(60, GhostNotes::Off), vec![]);
    assert_eq!(
        rows(60, GhostNotes::Expand),
        vec![(60, false), (48, true), (72, true)]
    );
    assert_eq!(
        rows(120, GhostNotes::Expand),
        vec![(120, false), (108, true)]
    );
    assert_eq!(rows(5, GhostNotes::Expand), vec![(5, false), (17, true)]);
}
