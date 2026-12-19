//! A save never destroys the project it replaces: atomic writes, sweeps that touch only the
//! project's own file names, and no rewrite of a file that did not change.

use super::*;
use crate::midi_clip::MidiNote;
use crate::InstrumentKind;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use test_tmp::TestDir;

/// A temp folder, removed on drop (permissions restored first so the removal can work).
struct Rig(TestDir);

impl Rig {
    fn new(name: &str) -> Rig {
        Rig(TestDir::new(&format!("slim_atomic_{name}")))
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        #[cfg(unix)]
        let _ = std::fs::set_permissions(&*self.0, std::fs::Permissions::from_mode(0o755));
    }
}

pub(super) fn note(id: u64, pitch: u8) -> MidiNote {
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
    let mut app = SlimphonicApp::for_test();
    let synth = app.add_track(InstrumentKind::TriadicSynth);
    let clip = app.create_midi_clip(Some(synth));
    app.create_midi_instance(synth, clip, 0.0);
    *app.midi_library[0].notes = vec![note(1, 60)];
    app
}

fn the_mid_file(dir: &Path) -> PathBuf {
    std::fs::read_dir(dir.join("clips"))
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
        app.save_project_as(rig.0.to_path_buf())
            .expect("first save");
        let first = project::read_piece::<project::pieces::Song>(
            &rig.0.path().join(project::pieces::SONG_FILE),
        );

        app.midi_library[0].notes.push(note(2, 64));
        app.tempo_bpm += 10.0;
        std::fs::set_permissions(rig.0.path(), std::fs::Permissions::from_mode(0o555)).unwrap();
        let refused = app.save_project(crate::app_state::SaveTier::Manual);
        std::fs::set_permissions(rig.0.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        if refused.is_ok() {
            return; // running as root: the mode bits do not bind
        }
        let after = project::read_piece::<project::pieces::Song>(
            &rig.0.path().join(project::pieces::SONG_FILE),
        );
        assert_eq!(after.tempo_bpm, first.tempo_bpm);
    });
}

#[test]
fn a_foreign_file_beside_the_pieces_survives_a_save_and_a_stale_state_file_goes() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("foreign");
        let mut app = app_with_clip();
        app.save_project_as(rig.0.to_path_buf())
            .expect("first save");
        std::fs::create_dir_all(rig.0.join("master")).unwrap();
        let foreign = ["clips/notes.txt", "master/preset.bin"];
        for file in foreign {
            std::fs::write(rig.0.join(file), b"mine").unwrap();
        }
        let stale_name = format!("master/{}.clapstate", "0".repeat(64));
        let stale_state = rig.0.join(&stale_name);
        std::fs::write(&stale_state, b"x").unwrap();
        // The session wrote it itself earlier: only a known state file is swept.
        app.save.autosave.known_state.insert(stale_name.into());

        app.save_project(crate::app_state::SaveTier::Manual)
            .expect("second save");
        for file in foreign {
            assert!(rig.0.join(file).is_file(), "{file} must survive");
        }
        assert!(!stale_state.exists(), "the project's own stale state goes");
    });
}

#[test]
fn save_as_refuses_a_folder_that_is_not_empty() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("not_empty");
        std::fs::write(rig.0.join("photo.jpg"), b"x").unwrap();
        let mut app = app_with_clip();
        let refused = app.save_project_as(rig.0.to_path_buf());
        assert!(refused.unwrap_err().contains("is not empty"));
        assert!(app.save.home.is_unsaved());
        assert!(!rig.0.join("song.json").exists());
    });
}

#[test]
fn save_as_into_the_current_folder_is_a_save() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("current");
        let mut app = app_with_clip();
        app.save_project_as(rig.0.to_path_buf()).expect("first");
        app.save_project_as(rig.0.to_path_buf())
            .expect("same folder");
    });
}

#[test]
fn an_unchanged_mid_file_is_not_rewritten() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("unchanged");
        let mut app = app_with_clip();
        app.save_project_as(rig.0.to_path_buf())
            .expect("first save");
        let mid = the_mid_file(rig.0.path());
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
fn only_content_named_state_files_are_swept() {
    let hash = "ab".repeat(32);
    for name in [format!("{hash}.clapstate"), format!("{hash}.vst3state")] {
        assert!(project::pieces::is_state_file_name(&name), "{name}");
    }
    for name in [
        "preset.bin".to_string(),
        "track_1.clapstate".to_string(),
        format!("{hash}.bin"),
        format!("{}.clapstate", "AB".repeat(32)),
        format!("{}.clapstate", "ab".repeat(31)),
        hash,
    ] {
        assert!(!project::pieces::is_state_file_name(&name), "{name}");
    }
}
