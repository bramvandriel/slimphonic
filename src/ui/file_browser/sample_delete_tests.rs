//! "Delete" in a sample file's right-click menu through real frames: the file goes to the
//! wastebasket with its info file, the selection moves down, undo and redo carry both.

use super::open_folder_tests::{click, frame, menu_of, rect_of};
use super::*;
use test_tmp::TestDir;

#[test]
fn a_row_dragged_onto_a_folder_row_moves_there_and_elsewhere_stays_a_drag() {
    crate::settings::with_temp_config_home(|| {
        let dir = TestDir::new("slim_drag_to_folder");
        dir.file("a.wav", b"");
        std::fs::create_dir(dir.join("dest")).unwrap();
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        app.left_tab = LeftTab::Samples;
        app.sample_libraries = vec![SampleLibrary::new("Lib".into(), dir.to_path_buf())];
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        for onto_the_folder in [false, true] {
            let drawn = frame(&mut app, &ctx, Vec::new());
            let from = rect_of(&drawn, "a.wav").center();
            let to = match onto_the_folder {
                true => rect_of(&drawn, "dest").center(),
                false => egui::pos2(900.0, 500.0),
            };
            let press = vec![egui::Event::PointerMoved(from), button(from, true)];
            frame(&mut app, &ctx, press);
            frame(&mut app, &ctx, vec![egui::Event::PointerMoved(to)]);
            frame(&mut app, &ctx, vec![button(to, false)]);
            if onto_the_folder {
                assert!(app.dragging.is_none());
                assert!(dir.join("dest/a.wav").exists() && !dir.join("a.wav").exists());
            } else {
                // Still the drag the Tracks pane makes a track of.
                let wav = dir.join("a.wav");
                assert!(matches!(&app.dragging, Some(DragPayload::Wav(p)) if *p == wav));
                app.dragging = None;
            }
        }
    });
}

#[test]
fn the_delete_entry_moves_the_file_to_the_wastebasket_and_undo_and_redo_follow_it() {
    crate::settings::with_temp_config_home(|| {
        let dir = TestDir::new("slim_delete_menu");
        for name in ["a.wav", "b.wav", "c.wav"] {
            dir.file(name, b"");
        }
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        app.left_tab = LeftTab::Samples;
        app.sample_libraries = vec![SampleLibrary::new("Lib".into(), dir.to_path_buf())];
        let drawn = frame(&mut app, &ctx, Vec::new());
        let pos = rect_of(&drawn, "b.wav").center();
        click(&mut app, &ctx, pos, egui::PointerButton::Primary);
        assert_eq!(app.browser_selection.sample, Some(dir.join("b.wav")));

        let menu = menu_of(&mut app, &ctx, "b.wav");
        let pos = rect_of(&menu, "Delete").center();
        click(&mut app, &ctx, pos, egui::PointerButton::Primary);

        let trash = crate::settings::trash_home().unwrap();
        let (kept, info) = (
            trash.join("files/b.wav"),
            trash.join("info/b.wav.trashinfo"),
        );
        assert!(!dir.join("b.wav").exists() && kept.exists());
        let text = std::fs::read_to_string(&info).unwrap();
        assert!(
            text.starts_with("[Trash Info]\nPath=") && text.contains("/b.wav\n"),
            "{text}"
        );
        assert_eq!(app.browser_selection.sample, Some(dir.join("c.wav")));

        app.undo();
        assert!(dir.join("b.wav").exists() && !kept.exists() && !info.exists());
        app.browser_selection.sample = Some(dir.join("b.wav"));
        app.redo();
        assert!(!dir.join("b.wav").exists() && kept.exists() && info.exists());
        assert_eq!(app.browser_selection.sample, Some(dir.join("c.wav")));
    });
}
