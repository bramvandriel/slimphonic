//! "Delete" in a sample file's right-click menu through real frames: the file goes to the
//! wastebasket with its info file, the selection moves down, undo and redo carry both.

use super::open_folder_tests::{click, frame, menu_of, rect_of};
use super::*;
use test_tmp::TestDir;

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
