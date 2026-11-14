use super::*;
use crate::computer_keyboard::{KeyboardScale, DEFAULT_KEY};
use eframe::egui;

/// Removes the project folder, even when an assert fails.
struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

/// A project saved in A Dorian, its `project.json` passed through `edit`, then opened by a
/// fresh app in C major (so a key that loads is the file's, not the default): the opened app.
fn reopened(name: &str, edit: impl FnOnce(&mut serde_json::Value)) -> SlimphonicApp {
    let dir = Dir(
        std::env::temp_dir().join(format!("slimphonic_song_key_{name}_{}", std::process::id()))
    );
    std::fs::remove_dir_all(&dir.0).ok();
    std::fs::create_dir_all(&dir.0).unwrap();
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    app.key = (9, KeyboardScale::Dorian);
    app.save_project_as(dir.0.clone()).expect("save");
    let path = dir.0.join("project.json");
    let mut json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    edit(&mut json);
    std::fs::write(&path, json.to_string()).unwrap();
    let mut opened = SlimphonicApp::new(egui::Context::default(), None, None);
    opened.key = (0, KeyboardScale::Major);
    opened.open_project(dir.0.clone()).expect("open");
    opened
}

fn status(app: &SlimphonicApp) -> String {
    app.status.text().unwrap_or_default().to_string()
}

#[test]
fn save_and_reopen_keeps_the_key() {
    crate::settings::with_temp_config_home(|| {
        let app = reopened("kept", |json| {
            assert_eq!(
                json["key"],
                serde_json::json!({"root": 9, "scale": "dorian"})
            );
        });
        assert_eq!(app.key, (9, KeyboardScale::Dorian));
        assert!(!status(&app).contains("key"), "{}", status(&app));
    });
}

#[test]
fn a_project_file_without_a_key_opens_in_d_minor_without_a_warning() {
    crate::settings::with_temp_config_home(|| {
        let app = reopened("missing", |json| {
            json.as_object_mut().unwrap().remove("key");
        });
        assert_eq!(app.key, DEFAULT_KEY);
        assert!(!status(&app).contains("key"), "{}", status(&app));
    });
}

#[test]
fn a_bad_root_and_an_unknown_scale_each_warn_once_and_keep_the_other_half() {
    crate::settings::with_temp_config_home(|| {
        let app = reopened("bad_root", |json| {
            json["key"] = serde_json::json!({"root": 12, "scale": "dorian"});
        });
        assert_eq!(app.key, (2, KeyboardScale::Dorian));
        assert_eq!(
            status(&app).matches("The key's root 12").count(),
            1,
            "{}",
            status(&app)
        );

        let app = reopened("bad_scale", |json| {
            json["key"] = serde_json::json!({"root": 7, "scale": "blues"});
        });
        assert_eq!(app.key, (7, KeyboardScale::NaturalMinor));
        let message = status(&app);
        assert_eq!(
            message.matches("The key's scale \"blues\"").count(),
            1,
            "{message}"
        );
        assert!(!message.contains("The key's root"), "{message}");
    });
}

#[test]
fn file_new_is_d_minor() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        assert_eq!(app.key, DEFAULT_KEY);
        app.key = (0, KeyboardScale::Major);
        app.reset_to_blank_project();
        assert_eq!(app.key, DEFAULT_KEY);
    });
}
