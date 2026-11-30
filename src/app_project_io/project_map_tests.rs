//! A save writes the project's own tempo, never the tempo a followed clock plays.

use super::*;
use eframe::egui;

/// A temp folder, removed on drop.
struct Rig(PathBuf);

impl Rig {
    fn new(name: &str) -> Rig {
        let dir = std::env::temp_dir().join(format!("slim_pmap_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Rig(dir)
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_save_while_following_writes_the_projects_own_tempo() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        app.tempo_bpm = 120.0;
        app.tempo_row.from_outside = true;
        app.tempo_row.external_bpm = Some(100.0);
        app.tempo_row.follow_trim = 0.003;
        let rig = Rig::new("following");
        app.save_project_as(rig.0.clone()).expect("following save");
        let json = std::fs::read_to_string(rig.0.join("project.json")).unwrap();
        let saved: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(saved["tempo_bpm"], 120.0);
    });
}
