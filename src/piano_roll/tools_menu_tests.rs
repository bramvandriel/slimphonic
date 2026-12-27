//! The Tools menu and the note commands through real frames: the menu in row 2, a click doing
//! what the key does, the whole clip when nothing is selected, the keys.

use super::edit_ops::tests::note;
use super::paint_mode_tests::click;
use super::performance_pane::GEOMETRY;
use super::pointer_and_key_tests::{undo_depth, Harness};
use super::scale_tab_tests::{rig, C_MAJOR};
use super::*;

/// Presses `k` with `mods` held, releases it, and settles one frame.
pub(super) fn chord(h: &mut Harness, clip: &mut MidiClip, mods: egui::Modifiers, k: egui::Key) {
    h.modifiers = mods;
    let event = |pressed| egui::Event::Key {
        key: k,
        physical_key: Some(k),
        pressed,
        repeat: false,
        modifiers: mods,
    };
    h.frame(clip, vec![event(true), event(false)]);
    h.modifiers = egui::Modifiers::NONE;
    h.frame(clip, Vec::new());
}

/// Opens the menu and clicks `tool`'s entry; one more frame lets the menu close.
fn pick(h: &mut Harness, clip: &mut MidiClip, tool: Tool) {
    let at = GEOMETRY.get(&h.ctx, "tools").center();
    click(h, clip, at);
    h.frame(clip, Vec::new());
    h.frame(clip, Vec::new());
    let entry = GEOMETRY.get(&h.ctx, &format!("tool_{tool:?}")).center();
    click(h, clip, entry);
    // What the menu still draws after the click shows it open.
    GEOMETRY.forget(&h.ctx, &format!("tool_{tool:?}"));
    h.frame(clip, Vec::new());
}

/// Two off-grid notes of one pitch and a third: starts 2.3, 2.9 (length 0.5) and 5.2.
fn loose_clip(view: PitchView, selected: &[u64]) -> (Harness, MidiClip) {
    let (h, mut clip) = rig(C_MAJOR, view, &[60]);
    clip.grid_division = 1;
    *clip.notes = vec![
        note(1, 60, 2.3, 0.5),
        note(2, 60, 2.9, 0.5),
        note(3, 61, 5.2, 1.0),
    ];
    clip.selected_notes = selected.iter().copied().collect();
    (h, clip)
}

fn starts(clip: &MidiClip) -> Vec<f32> {
    clip.notes.iter().map(|n| n.start_beat).collect()
}

#[test]
fn the_tools_menu_sits_in_row_two_after_ghost_notes_and_before_performance() {
    let mut h = Harness::with(crate::fonts::context(), WINDOW_SIZE);
    let mut clip = MidiClip::new(1, "Tools".to_string());
    h.frame(&mut clip, Vec::new());
    h.frame(&mut clip, Vec::new());
    let (ghost, tools, performance) = (
        GEOMETRY.get(&h.ctx, "ghost_notes"),
        GEOMETRY.get(&h.ctx, "tools"),
        GEOMETRY.get(&h.ctx, "performance_toggle"),
    );
    assert!(ghost.right() <= tools.left() && tools.right() <= performance.left());
    assert!((ghost.center().y - tools.center().y).abs() < 1.0);
}

#[test]
fn the_open_menu_lists_the_five_commands_each_with_its_keys() {
    let (mut h, mut clip) = loose_clip(PitchView::Piano, &[1]);
    let at = GEOMETRY.get(&h.ctx, "tools").center();
    click(&mut h, &mut clip, at);
    h.frame(&mut clip, Vec::new());
    for tool in Tool::ALL {
        assert!(
            GEOMETRY
                .try_get(&h.ctx, &format!("tool_{tool:?}"))
                .is_some(),
            "{tool:?}"
        );
    }
    let texts: Vec<String> = Tool::ALL.iter().map(|t| t.keys_text(&h.ctx)).collect();
    assert_eq!(
        texts,
        ["Alt+Q · Ctrl+U", "Ctrl+G", "Ctrl+L", "Alt+U", "Ctrl+D"]
    );
}

#[test]
fn the_f1_list_names_every_command_key_the_menu_shows() {
    let (h, _) = loose_clip(PitchView::Piano, &[1]);
    let groups = crate::actions::help_groups(&h.ctx, SHORTCUTS, crate::actions::Window::Roll);
    let rows: Vec<&str> = groups
        .iter()
        .flat_map(|(_, rows)| rows.iter().map(|r| r.0.as_str()))
        .collect();
    for tool in Tool::ALL {
        for chord in tool.keys_text(&h.ctx).split(" · ") {
            let found = rows
                .iter()
                .any(|keys| keys.replace(' ', "").split('/').any(|k| k == chord));
            assert!(found, "{chord} is not in the F1 list");
        }
    }
}

#[test]
fn the_shortcuts_help_file_has_the_f1_lists_groups_and_functions() {
    let groups = crate::actions::help_groups(
        &egui::Context::default(),
        SHORTCUTS,
        crate::actions::Window::Roll,
    );
    let shown = groups.into_iter().flat_map(|(group, rows)| {
        std::iter::once(format!("## {group}")).chain(rows.into_iter().map(|r| r.1))
    });
    let mut file = include_str!("../../help/PianoRollShortcuts.md")
        .lines()
        .filter(|l| !l.starts_with("| Shortcut |") && !l.starts_with("| ---"))
        .filter_map(|l| match l.strip_prefix("| ") {
            Some(row) => Some(row.strip_suffix(" |")?.split_once(" | ")?.1),
            None => l.starts_with("## ").then_some(l),
        });
    for line in shown {
        assert_eq!(file.next(), Some(line.as_str()));
    }
    assert_eq!(file.next(), None, "a row the F1 list does not have");
}

#[test]
fn clicking_a_command_does_what_its_key_does_in_one_undo_step_and_closes_the_menu() {
    let keys = [
        (Tool::Quantize, egui::Modifiers::ALT, egui::Key::Q),
        (Tool::Glue, egui::Modifiers::COMMAND, egui::Key::G),
        (Tool::Legato, egui::Modifiers::COMMAND, egui::Key::L),
        (Tool::Chop, egui::Modifiers::ALT, egui::Key::U),
        (Tool::Duplicate, egui::Modifiers::COMMAND, egui::Key::D),
    ];
    for (tool, mods, k) in keys {
        let (mut h, mut clip) = loose_clip(PitchView::Piano, &[1, 2]);
        clip.notes[0].length_beats = 2.0;
        let mut by_key = clip.clone();
        let mut key_h = Harness::with(crate::fonts::context(), WINDOW_SIZE);
        key_h.project_key = C_MAJOR;
        key_h.frame(&mut by_key, Vec::new());
        chord(&mut key_h, &mut by_key, mods, k);
        pick(&mut h, &mut clip, tool);
        let shape = |c: &MidiClip| {
            let mut v: Vec<(u8, i32, i32)> = c
                .notes
                .iter()
                .map(|n| {
                    (
                        n.note,
                        (n.start_beat * 100.0) as i32,
                        (n.length_beats * 100.0) as i32,
                    )
                })
                .collect();
            v.sort();
            v
        };
        assert_eq!(shape(&clip), shape(&by_key), "{tool:?} by menu and by key");
        assert_eq!(undo_depth(&clip), 1, "{tool:?} is one undo step");
        assert!(
            GEOMETRY
                .try_get(&h.ctx, &format!("tool_{tool:?}"))
                .is_none(),
            "{tool:?} closes the menu"
        );
    }
}

#[test]
fn with_nothing_selected_quantize_glue_and_legato_act_on_every_note() {
    let (mut h, mut clip) = loose_clip(PitchView::Piano, &[]);
    pick(&mut h, &mut clip, Tool::Quantize);
    assert_eq!(starts(&clip), vec![2.0, 3.0, 5.0]);
    assert!(clip.selected_notes.is_empty());

    let (mut h, mut clip) = loose_clip(PitchView::Piano, &[]);
    clip.notes[0].length_beats = 0.7;
    pick(&mut h, &mut clip, Tool::Glue);
    assert_eq!(
        clip.notes.len(),
        2,
        "the two touching notes of one pitch merge"
    );
    assert!(clip.selected_notes.is_empty());

    let (mut h, mut clip) = loose_clip(PitchView::Piano, &[]);
    pick(&mut h, &mut clip, Tool::Legato);
    let lengths: Vec<f32> = clip.notes.iter().map(|n| n.length_beats).collect();
    assert!(
        (lengths[0] - 0.6).abs() < 1e-4 && (lengths[1] - 2.3).abs() < 1e-4,
        "{lengths:?}"
    );
}

#[test]
fn on_the_scale_tab_quantize_with_nothing_selected_moves_a_locked_note_in_time_only() {
    let (mut h, mut clip) = loose_clip(PitchView::Scale, &[]);
    pick(&mut h, &mut clip, Tool::Quantize);
    assert_eq!(
        starts(&clip),
        vec![2.0, 3.0, 5.0],
        "C# is off C major and is quantized too"
    );
    assert_eq!(clip.notes[2].note, 61);
}

#[test]
fn chop_and_duplicate_are_inactive_and_their_keys_do_nothing_with_nothing_selected() {
    let (mut h, mut clip) = loose_clip(PitchView::Piano, &[]);
    let before = clip.notes.clone();
    chord(&mut h, &mut clip, egui::Modifiers::ALT, egui::Key::U);
    chord(&mut h, &mut clip, egui::Modifiers::COMMAND, egui::Key::D);
    assert_eq!(*clip.notes, *before);
    assert_eq!(undo_depth(&clip), 0);
    let at = GEOMETRY.get(&h.ctx, "tools").center();
    click(&mut h, &mut clip, at);
    h.frame(&mut clip, Vec::new());
    for tool in [Tool::Chop, Tool::Duplicate] {
        let entry = GEOMETRY.get(&h.ctx, &format!("tool_{tool:?}")).center();
        click(&mut h, &mut clip, entry);
    }
    assert_eq!(*clip.notes, *before);
    assert_eq!(undo_depth(&clip), 0);
}

#[test]
fn glue_with_one_note_in_the_clip_is_inactive() {
    let (mut h, mut clip) = loose_clip(PitchView::Piano, &[]);
    clip.notes.truncate(1);
    chord(&mut h, &mut clip, egui::Modifiers::COMMAND, egui::Key::G);
    assert_eq!(undo_depth(&clip), 0);
}

#[test]
fn ctrl_u_quantizes_alt_u_chops_and_neither_sounds_a_note() {
    let (mut h, mut clip) = loose_clip(PitchView::Piano, &[1, 3]);
    chord(&mut h, &mut clip, egui::Modifiers::COMMAND, egui::Key::U);
    assert_eq!(
        starts(&clip),
        vec![2.0, 2.9, 5.0],
        "Ctrl+U quantizes the selection"
    );
    assert_eq!(clip.notes.len(), 3, "and does not chop");
    clip.notes[2].length_beats = 2.0;
    chord(&mut h, &mut clip, egui::Modifiers::ALT, egui::Key::U);
    assert_eq!(clip.notes.len(), 4, "Alt+U chops the 2-beat note into two");
    assert!(h.ons.borrow().is_empty(), "a modified U sounds no note");
}

/// Opens the dialog through the menu entry and lets it draw.
fn open_dialog(h: &mut Harness, clip: &mut MidiClip) {
    let at = GEOMETRY.get(&h.ctx, "tools").center();
    click(h, clip, at);
    h.frame(clip, Vec::new());
    h.frame(clip, Vec::new());
    let entry = GEOMETRY.get(&h.ctx, "quantize_dialog_entry").center();
    click(h, clip, entry);
    h.frame(clip, Vec::new());
    h.frame(clip, Vec::new());
}

fn press(h: &mut Harness, clip: &mut MidiClip, k: egui::Key) {
    chord(h, clip, egui::Modifiers::NONE, k);
}

fn click_on(h: &mut Harness, clip: &mut MidiClip, name: &str) {
    let at = GEOMETRY.get(&h.ctx, &format!("quantize_{name}")).center();
    click(h, clip, at);
    h.frame(clip, Vec::new());
}

fn dialog_shown(h: &Harness) -> bool {
    GEOMETRY.try_get(&h.ctx, "quantize_Apply").is_some()
}

#[test]
fn quantize_dialog_apply_quantizes_in_one_undo_step_saves_and_closes() {
    crate::settings::with_temp_config_home(|| {
        let (mut h, mut clip) = loose_clip(PitchView::Piano, &[1, 3]);
        open_dialog(&mut h, &mut clip);
        assert!(dialog_shown(&h));
        click_on(&mut h, &mut clip, "Keep length");
        click_on(&mut h, &mut clip, "Apply");
        assert_eq!(starts(&clip), vec![2.0, 2.9, 5.0]);
        // The end stayed at 2.8, which the one-step floor lifts to 3.0.
        assert_eq!(clip.notes[0].length_beats, 1.0);
        assert_eq!(undo_depth(&clip), 1);
        assert!(!dialog_shown(&h));
        assert!(!crate::settings::load_quantize().keep_length);
        // The next Quantize now uses it, also from a fresh window (an app restart).
        let mut fresh = Harness::with(crate::fonts::context(), WINDOW_SIZE);
        fresh.project_key = C_MAJOR;
        let mut again = clip.clone();
        fresh.frame(&mut again, Vec::new());
        chord(&mut fresh, &mut again, egui::Modifiers::ALT, egui::Key::Q);
        assert_eq!(again.notes[1].start_beat, 2.9, "unselected notes stay");
        assert!(!crate::settings::load_quantize().keep_length);
    });
}

#[test]
fn quantize_dialog_cancel_escape_and_a_click_outside_change_nothing() {
    crate::settings::with_temp_config_home(|| {
        for how in 0..3 {
            let (mut h, mut clip) = loose_clip(PitchView::Piano, &[]);
            open_dialog(&mut h, &mut clip);
            match how {
                0 => click_on(&mut h, &mut clip, "Cancel"),
                1 => press(&mut h, &mut clip, egui::Key::Escape),
                _ => click(&mut h, &mut clip, egui::pos2(5.0, 5.0)),
            }
            assert!(!dialog_shown(&h), "closed by way {how}");
            assert_eq!(starts(&clip), vec![2.3, 2.9, 5.2]);
            assert_eq!(undo_depth(&clip), 0);
        }
    });
}

#[test]
fn quantize_dialog_greys_keep_length_with_ends_and_apply_with_both_off() {
    crate::settings::with_temp_config_home(|| {
        let (mut h, mut clip) = loose_clip(PitchView::Piano, &[]);
        open_dialog(&mut h, &mut clip);
        click_on(&mut h, &mut clip, "Ends");
        let before = starts(&clip);
        click_on(&mut h, &mut clip, "Keep length");
        click_on(&mut h, &mut clip, "Starts");
        click_on(&mut h, &mut clip, "Ends");
        click_on(&mut h, &mut clip, "Apply");
        assert!(dialog_shown(&h), "Apply is inactive with both off");
        assert_eq!(starts(&clip), before);
        assert_eq!(undo_depth(&clip), 0);
        // The greyed Apply says why on hover.
        h.ctx
            .global_style_mut(|s| s.interaction.tooltip_delay = 0.0);
        let apply = GEOMETRY.get(&h.ctx, "quantize_Apply").center();
        h.frame(&mut clip, vec![egui::Event::PointerMoved(apply)]);
        h.frame(&mut clip, Vec::new());
        h.frame(&mut clip, Vec::new());
        let why = crate::texts::text("quantize.nothing_to_do");
        assert!(crate::ui::panel_probe::find_text(&h.shapes, why).is_some());
        press(&mut h, &mut clip, egui::Key::Enter);
        assert!(dialog_shown(&h), "so is Enter");
    });
}

#[test]
fn quantize_dialog_takes_the_keys_while_it_is_open() {
    crate::settings::with_temp_config_home(|| {
        let (mut h, mut clip) = loose_clip(PitchView::Piano, &[]);
        open_dialog(&mut h, &mut clip);
        press(&mut h, &mut clip, egui::Key::A);
        chord(&mut h, &mut clip, egui::Modifiers::ALT, egui::Key::Q);
        assert!(h.ons.borrow().is_empty(), "no note sounds");
        assert_eq!(starts(&clip), vec![2.3, 2.9, 5.2]);
        press(&mut h, &mut clip, egui::Key::Enter);
        assert_eq!(starts(&clip), vec![2.0, 3.0, 5.0], "Enter applies");
        assert!(!dialog_shown(&h));
        open_dialog(&mut h, &mut clip);
        chord(&mut h, &mut clip, egui::Modifiers::COMMAND, egui::Key::Z);
        assert!(dialog_shown(&h));
        assert_eq!(starts(&clip), vec![2.0, 3.0, 5.0], "Ctrl+Z undoes nothing");
    });
}

#[test]
fn a_tool_that_changes_nothing_opens_no_undo_step() {
    // Glue on two pitches, Quantize on the grid, Legato on one note.
    let (mut h, mut clip) = loose_clip(PitchView::Piano, &[1, 3]);
    chord(&mut h, &mut clip, egui::Modifiers::COMMAND, egui::Key::G);
    assert_eq!(undo_depth(&clip), 0, "glue");
    let (mut h, mut clip) = loose_clip(PitchView::Piano, &[]);
    *clip.notes = vec![note(1, 60, 1.0, 1.0), note(2, 62, 2.0, 1.0)];
    chord(&mut h, &mut clip, egui::Modifiers::ALT, egui::Key::Q);
    assert_eq!(undo_depth(&clip), 0, "quantize");
    clip.notes.truncate(1);
    chord(&mut h, &mut clip, egui::Modifiers::COMMAND, egui::Key::L);
    assert_eq!(undo_depth(&clip), 0, "legato");
}

#[test]
fn the_quantize_now_hover_states_the_settings() {
    let s = crate::grid_assist::QuantizeSettings::default();
    assert_eq!(s.summary(), "starts, 100 %");
    let half = crate::grid_assist::QuantizeSettings {
        strength: 0.5,
        ends: true,
        ..s
    };
    assert_eq!(half.summary(), "starts and ends, 50 %");
}

#[test]
fn a_remapped_shared_action_fires_on_its_new_chord_in_the_piano_roll() {
    let (mut h, mut clip) = loose_clip(PitchView::Piano, &[1]);
    let remap = [("duplicate".to_string(), serde_json::json!("Ctrl+B"))].into();
    crate::actions::install(&h.ctx, crate::actions::Keymap::new(Some(&remap)));
    chord(&mut h, &mut clip, egui::Modifiers::COMMAND, egui::Key::D);
    assert_eq!(clip.notes.len(), 3, "the old chord does nothing");
    chord(&mut h, &mut clip, egui::Modifiers::COMMAND, egui::Key::B);
    assert_eq!(
        clip.notes.len(),
        4,
        "the new chord duplicates the selection"
    );
    assert_eq!(Tool::Duplicate.keys_text(&h.ctx), "Ctrl+B");
}
