//! A save never destroys the project it replaces: atomic writes, sweeps that touch only the
//! project's own file names, and no rewrite of a file that did not change.

use super::*;
use crate::midi_clip::MidiNote;
use crate::InstrumentKind;
use eframe::egui;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

/// A temp folder, removed on drop (permissions restored first so the removal can work).
struct Rig(PathBuf);

impl Rig {
    fn new(name: &str) -> Rig {
        let dir = std::env::temp_dir().join(format!("slim_atomic_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Rig(dir)
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        #[cfg(unix)]
        let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn note(id: u64, pitch: u8) -> MidiNote {
    MidiNote {
        id,
        note: pitch,
        start_beat: 0.0,
        length_beats: 1.0,
        velocity: 90,
        release_velocity: 64,
        expressions: Vec::new(),
    }
}

fn app_with_clip() -> SlimphonicApp {
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    let synth = app.add_track(InstrumentKind::TriadicSynth);
    let clip = app.create_midi_clip(Some(synth));
    app.create_midi_instance(synth, clip, 0.0);
    *app.midi_library[0].notes = vec![note(1, 60)];
    app
}

fn the_mid_file(dir: &Path) -> PathBuf {
    std::fs::read_dir(dir.join("midi"))
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e == "mid"))
        .expect("a .mid file")
}

// Mode bits are what refuse the write; Windows has no equivalent.
#[cfg(unix)]
#[test]
fn a_failed_project_write_leaves_the_old_project_readable() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("failed");
        let mut app = app_with_clip();
        app.save_project_as(rig.0.clone()).expect("first save");
        let first = project::read(&rig.0).expect("read");

        app.midi_library[0].notes.push(note(2, 64));
        app.tempo_bpm += 10.0;
        std::fs::set_permissions(&rig.0, std::fs::Permissions::from_mode(0o555)).unwrap();
        let refused = app.save_project(crate::app_state::SaveTier::Manual);
        std::fs::set_permissions(&rig.0, std::fs::Permissions::from_mode(0o755)).unwrap();
        if refused.is_ok() {
            return; // running as root: the mode bits do not bind
        }
        let after = project::read(&rig.0).expect("the old project still reads");
        assert_eq!(after.tempo_bpm, first.tempo_bpm);
    });
}

#[test]
fn a_foreign_file_in_midi_and_plugins_survives_a_save() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("foreign");
        let mut app = app_with_clip();
        app.save_project_as(rig.0.clone()).expect("first save");
        std::fs::create_dir_all(rig.0.join("plugins")).unwrap();
        for foreign in ["midi/notes.txt", "midi/song.mid", "plugins/preset.bin"] {
            std::fs::write(rig.0.join(foreign), b"mine").unwrap();
        }
        let stale = rig.0.join("midi/Old_999.mid");
        let stale_state = rig.0.join("plugins/track_999.clapstate");
        std::fs::write(&stale, b"x").unwrap();
        std::fs::write(&stale_state, b"x").unwrap();

        app.save_project(crate::app_state::SaveTier::Manual)
            .expect("second save");
        for foreign in ["midi/notes.txt", "midi/song.mid", "plugins/preset.bin"] {
            assert!(rig.0.join(foreign).is_file(), "{foreign} must survive");
        }
        assert!(!stale.exists(), "the project's own stale clip file goes");
        assert!(!stale_state.exists(), "the project's own stale state goes");
    });
}

#[test]
fn save_as_refuses_a_folder_that_is_not_empty() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("not_empty");
        std::fs::write(rig.0.join("photo.jpg"), b"x").unwrap();
        let mut app = app_with_clip();
        let refused = app.save_project_as(rig.0.clone());
        assert!(refused.unwrap_err().contains("is not empty"));
        assert!(app.save.home.is_unsaved());
        assert!(!rig.0.join("project.json").exists());
    });
}

#[test]
fn save_as_into_the_current_folder_is_a_save() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("current");
        let mut app = app_with_clip();
        app.save_project_as(rig.0.clone()).expect("first");
        app.save_project_as(rig.0.clone()).expect("same folder");
    });
}

#[test]
fn an_unchanged_mid_file_is_not_rewritten() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("unchanged");
        let mut app = app_with_clip();
        app.save_project_as(rig.0.clone()).expect("first save");
        let mid = the_mid_file(&rig.0);
        let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
        let set_old = || {
            std::fs::File::options()
                .write(true)
                .open(&mid)
                .unwrap()
                .set_modified(old)
                .unwrap();
        };
        let mtime = || std::fs::metadata(&mid).unwrap().modified().unwrap();
        set_old();
        app.save_project(crate::app_state::SaveTier::Manual)
            .expect("second save");
        assert_eq!(mtime(), old, "an unchanged clip is not written again");

        app.midi_library[0].notes.push(note(2, 64));
        app.save_project(crate::app_state::SaveTier::Manual)
            .expect("third save");
        assert_ne!(mtime(), old, "a changed clip is");
    });
}

#[test]
fn only_project_named_files_are_swept() {
    for name in ["Clip_1.mid", "my_song_20.mid", "_3.mid"] {
        assert!(project::is_project_midi_name(name), "{name}");
    }
    for name in [
        "song.mid",
        "notes.txt",
        "Clip_x.mid",
        "Clip_.mid",
        "Clip_1.midi",
        "1.mid",
    ] {
        assert!(!project::is_project_midi_name(name), "{name}");
    }
    for name in ["track_1.clapstate", "effect_22.vst3state"] {
        assert!(project::is_project_state_name(name), "{name}");
    }
    for name in [
        "preset.bin",
        "track_.clapstate",
        "track_1.bin",
        "other_1.clapstate",
        "track_1x.clapstate",
        "track_1",
    ] {
        assert!(!project::is_project_state_name(name), "{name}");
    }
}
