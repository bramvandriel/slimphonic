use super::*;

fn texts_of(keymap: &Keymap, action: Action) -> Vec<String> {
    keymap
        .chords(action)
        .iter()
        .map(|c| c.render(false))
        .collect()
}

#[test]
fn every_default_chord_round_trips_through_its_text() {
    for row in ROWS {
        for text in row.chords {
            let chord = Chord::parse(text).unwrap_or_else(|| panic!("{text} does not parse"));
            assert_eq!(&chord.render(false), text);
        }
    }
}

#[test]
fn the_table_has_unique_ids_and_chords_and_known_groups() {
    assert_eq!(
        ROWS.len(),
        Action::GhostNotes as usize + 1,
        "a variant has no row"
    );
    let groups: Vec<&str> = crate::app_keys::FIXED_KEYS.iter().map(|g| g.0).collect();
    let roll_groups: Vec<&str> = crate::piano_roll::SHORTCUTS.iter().map(|g| g.0).collect();
    assert!(ROLL.iter().all(|r| roll_groups.contains(&r.1)));
    let (mut ids, mut bound) = (
        std::collections::HashSet::new(),
        std::collections::HashSet::new(),
    );
    for row in ROWS {
        assert!(ids.insert(row.id), "{} twice", row.id);
        assert!(
            groups.contains(&row.group) || read_in(Window::Roll, row.action),
            "{} is in no F1 group",
            row.id
        );
        for chord in row.chords {
            for window in [Window::Main, Window::Roll] {
                let new = !read_in(window, row.action) || bound.insert((window as u8, chord));
                assert!(new, "{chord} is bound twice in one window");
            }
        }
    }
}

#[test]
fn settings_override_one_action_entry_by_entry() {
    // (shortcuts as written, New track after, Save after): the defaults are Ctrl+T and Ctrl+S.
    let cases: [(&str, &[&str], &[&str]); 12] = [
        (r#"{}"#, &["Ctrl+T"], &["Ctrl+S"]),
        (
            r#"{"new_track": ["Ctrl+B", "F8"]}"#,
            &["Ctrl+B", "F8"],
            &["Ctrl+S"],
        ),
        (r#"{"new_track": "Ctrl+B"}"#, &["Ctrl+B"], &["Ctrl+S"]),
        (
            r#"{"new_track": ["Alt+Ctrl+B"]}"#,
            &["Ctrl+Alt+B"],
            &["Ctrl+S"],
        ),
        (
            r#"{"no_such_action": ["Ctrl+B"]}"#,
            &["Ctrl+T"],
            &["Ctrl+S"],
        ),
        (r#"{"new_track": ["Ctrl+Bogus"]}"#, &["Ctrl+T"], &["Ctrl+S"]),
        (r#"{"new_track": ["Ctrl+B", 3]}"#, &["Ctrl+T"], &["Ctrl+S"]),
        (r#"{"new_track": []}"#, &["Ctrl+T"], &["Ctrl+S"]),
        (r#"{"new_track": ["Ctrl+Y"]}"#, &["Ctrl+T"], &["Ctrl+S"]),
        (r#"{"new_track": ["Q"]}"#, &["Ctrl+T"], &["Ctrl+S"]),
        (
            r#"{"new_track": ["Ctrl+B"], "save": ["Ctrl+B"]}"#,
            &["Ctrl+T"],
            &["Ctrl+S"],
        ),
        (
            r#"{"new_track": ["Ctrl+Bogus"], "save": ["Ctrl+B"]}"#,
            &["Ctrl+T"],
            &["Ctrl+B"],
        ),
    ];
    crate::settings::with_temp_config_home(|| {
        for (json, new_track, save) in cases {
            let overrides = serde_json::from_str(json).unwrap();
            let keymap = Keymap::new(Some(&overrides));
            assert_eq!(texts_of(&keymap, Action::NewTrack), new_track, "{json}");
            assert_eq!(texts_of(&keymap, Action::Save), save, "{json}");
        }
    });
}

#[test]
fn a_chord_may_repeat_across_windows_but_not_within_one() {
    // (shortcuts, Glue after): Glue is the piano roll's alone, New track the main window's alone,
    // Legato the piano roll's again.
    let cases = [
        (r#"{"glue": ["Ctrl+T"]}"#, "Ctrl+T"),
        (r#"{"glue": ["Ctrl+L"]}"#, "Ctrl+G"),
        (r#"{"glue": ["Ctrl+D"]}"#, "Ctrl+G"),
    ];
    crate::settings::with_temp_config_home(|| {
        for (json, glue) in cases {
            let overrides = serde_json::from_str(json).unwrap();
            let keymap = Keymap::new(Some(&overrides));
            assert_eq!(texts_of(&keymap, Action::Glue), [glue], "{json}");
        }
    });
}

#[test]
fn an_editor_row_naming_an_action_shows_its_current_chords() {
    const GROUPS: crate::ui::ShortcutGroups =
        &[("Editor", &[("{undo}", "Undo"), ("Esc", "Close")])];
    let ctx = egui::Context::default();
    let remap = [("undo".to_string(), serde_json::json!("F5"))].into();
    install(&ctx, Keymap::new(Some(&remap)));
    let rows = &help_groups(&ctx, GROUPS, Window::Editor)[0].1;
    assert_eq!(rows[0].0, "F5");
    assert_eq!(rows[1].0, "Esc");
    // The main window's braces are control-scheme gestures, left for `controls::shortcut_keys`.
    let main = help_groups(&ctx, &[("Clips", &[("{rename}", "x")])], Window::Main);
    assert!(main[0].1.iter().any(|row| row.0 == "{rename}"));
}

#[test]
fn the_start_keys_are_one_f1_row_naming_the_precision_modifier() {
    let ctx = egui::Context::default();
    let precision = crate::controls::current().precision().label();
    const MAIN: crate::ui::ShortcutGroups = &[("Transport", &[])];
    const ROLL: crate::ui::ShortcutGroups = &[("Playback", &[])];
    for (window, groups) in [(Window::Main, MAIN), (Window::Roll, ROLL)] {
        let groups = help_groups(&ctx, groups, window);
        let row = groups[0]
            .1
            .iter()
            .find(|r| r.0 == ", / .")
            .expect("one row");
        assert_eq!(
            row.1,
            format!("Move the start position one bar left / right; {precision}: one grid step")
        );
    }
}
