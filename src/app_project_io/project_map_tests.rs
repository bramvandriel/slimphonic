//! A save writes the project's own tempo, never the tempo a followed clock plays.

use super::*;
use crate::midi_clip::MidiNote;
use crate::InstrumentKind;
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

fn the_mid_bytes(dir: &Path) -> Vec<u8> {
    let path = std::fs::read_dir(dir.join("midi"))
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e == "mid"))
        .expect("a .mid file");
    std::fs::read(path).unwrap()
}

#[test]
fn a_save_while_following_writes_the_midi_files_of_an_internal_save() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        app.tempo_bpm = 120.0;
        let synth = app.add_track(InstrumentKind::TriadicSynth);
        let clip = app.create_midi_clip(Some(synth));
        app.create_midi_instance(synth, clip, 0.0);
        *app.midi_library[0].notes = vec![MidiNote {
            id: 1,
            note: 60,
            start_beat: 0.0,
            length_beats: 1.0,
            velocity: 90,
            release_velocity: 64,
            expressions: Vec::new(),
        }];
        let internal = Rig::new("internal");
        app.save_project_as(internal.0.clone())
            .expect("internal save");

        app.tempo_row.clock_follow = true;
        app.tempo_row.external_bpm = Some(100.0);
        app.tempo_row.follow_trim = 0.003;
        let following = Rig::new("following");
        app.save_project_as(following.0.clone())
            .expect("following save");

        assert_eq!(the_mid_bytes(&internal.0), the_mid_bytes(&following.0));
    });
}
