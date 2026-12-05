use super::*;
use test_tmp::TestDir;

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
        let dir = TestDir::new("slimphonic_tempo_range");
        let mut app = SlimphonicApp::for_test();
        app.save_project_as(dir.to_path_buf(), None).expect("save");
        let song = dir.path().join(crate::project::pieces::SONG_FILE);
        crate::project::edit_piece(&song, |json: &mut serde_json::Value| {
            json["tempo_bpm"] = serde_json::json!(1000.0);
        });
        let mut reopened = SlimphonicApp::for_test();
        reopened.open_project(dir.to_path_buf()).expect("open");
        assert_eq!(reopened.tempo_bpm, 300.0);
        let message = reopened.status.text().unwrap().to_string();
        assert!(message.contains("1000 BPM is outside"), "{message}");
    });
}
