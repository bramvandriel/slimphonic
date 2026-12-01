//! A save writes the project's own tempo, never the tempo a followed clock plays.

use super::*;
use eframe::egui;
use test_tmp::TestDir;

#[test]
fn a_save_while_following_writes_the_projects_own_tempo() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        app.tempo_bpm = 120.0;
        app.tempo_row.from_outside = true;
        app.tempo_row.external_bpm = Some(100.0);
        app.tempo_row.follow_trim = 0.003;
        let rig = TestDir::new("following");
        app.save_project_as(rig.to_path_buf())
            .expect("following save");
        let json = std::fs::read_to_string(rig.join("project.json")).unwrap();
        let saved: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(saved["tempo_bpm"], 120.0);
    });
}
