use super::*;
use eframe::egui;

/// Removes the project folder, even when an assert fails.
struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

fn lines(bpm: f32) -> (f32, Option<String>) {
    let mut warnings = LoadWarnings::default();
    let fixed = song_tempo_from_data(bpm, &mut warnings);
    (fixed, warnings.into_status_message("x"))
}

#[test]
fn a_song_tempo_outside_the_range_loads_clamped_with_one_warning_line() {
    for (saved, expected) in [
        (0.0, 40.0),
        (1000.0, 300.0),
        (f32::NAN, 120.0),
        (f32::INFINITY, 300.0),
    ] {
        let (fixed, message) = lines(saved);
        assert_eq!(fixed, expected, "{saved}");
        let message = message.expect("a warning");
        assert_eq!(
            message.matches("BPM is outside").count(),
            1,
            "one line: {message}"
        );
        assert!(message.contains("40 to 300"), "{message}");
    }
    assert_eq!(lines(128.5), (128.5, None));
    assert_eq!(lines(40.0), (40.0, None));
    assert_eq!(lines(300.0), (300.0, None));
}

#[test]
fn a_project_file_with_a_tempo_of_1000_opens_at_300() {
    crate::settings::with_temp_config_home(|| {
        let dir = Dir(
            std::env::temp_dir().join(format!("slimphonic_tempo_range_{}", std::process::id()))
        );
        std::fs::remove_dir_all(&dir.0).ok();
        std::fs::create_dir_all(&dir.0).unwrap();
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        app.save_project_as(dir.0.clone()).expect("save");
        let path = dir.0.join("project.json");
        let mut json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        json["tempo_bpm"] = serde_json::json!(1000.0);
        std::fs::write(&path, json.to_string()).unwrap();
        let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
        reopened.open_project(dir.0.clone()).expect("open");
        assert_eq!(reopened.tempo_bpm, 300.0);
        let message = reopened.status.text().unwrap().to_string();
        assert!(message.contains("1000 BPM is outside"), "{message}");
    });
}
