use super::*;
use crate::ui::library_dialog::{LibraryEdit, LibraryTab};

fn app() -> SlimphonicApp {
    SlimphonicApp::new(egui::Context::default(), None, None)
}

#[test]
fn the_samples_tab_button_says_manage_libraries_and_opens_on_the_add_tab() {
    assert_eq!(SAMPLE_LIBRARIES_BUTTON, "Manage libraries");
    let mut app = app();
    app.open_sample_libraries_adding();
    assert_eq!(
        app.sample_library_manager.as_ref().map(|d| d.tab()),
        Some(LibraryTab::Add)
    );
}

#[test]
fn the_right_click_entry_opens_on_the_manage_tab() {
    let mut app = app();
    app.open_sample_libraries_managing();
    assert_eq!(
        app.sample_library_manager.as_ref().map(|d| d.tab()),
        Some(LibraryTab::Manage)
    );
}

#[test]
fn removing_a_sample_library_forgets_it_and_keeps_its_files() {
    crate::settings::with_temp_config_home(|| {
        let dir = std::env::temp_dir().join(format!("slim_lib_keep_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.wav"), b"x").unwrap();
        let mut app = app();
        let before = app.sample_libraries.len();
        app.apply_sample_library_edits(vec![LibraryEdit::Add {
            name: "Mine".into(),
            path: dir.clone(),
        }]);
        assert_eq!(app.sample_libraries.len(), before + 1);
        app.apply_sample_library_edits(vec![LibraryEdit::Rename {
            index: before,
            name: "Renamed".into(),
        }]);
        assert_eq!(app.sample_libraries[before].name, "Renamed");
        app.apply_sample_library_edits(vec![LibraryEdit::Remove(before)]);
        assert_eq!(app.sample_libraries.len(), before);
        assert!(dir.join("a.wav").exists());
        let _ = std::fs::remove_dir_all(&dir);
    });
}

#[test]
fn one_dialog_serves_both() {
    // Both callers open and edit through the one shared type.
    let _: fn(&mut SlimphonicApp, Vec<LibraryEdit>) = SlimphonicApp::apply_sample_library_edits;
    let _: fn(&str, Vec<LibraryEdit>) = crate::ui::preset_ui::apply_preset_library_edits;
}
