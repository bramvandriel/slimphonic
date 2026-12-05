//! Tests: every Drum Kit pad edit on the committed `drumkit.clap` marks the plugin's state
//! changed, so the project reads unsaved and autosave writes it; a pad's name survives a save
//! and reopen; a pad edit from the panel makes no undo step (the instrument's own state is
//! not in the undo snapshot, a load and a clear make none either).

use std::path::PathBuf;
use std::sync::Arc;

use clap_abi::ClapDrumkitLayer;

use crate::audio::TrackHandle;
use crate::clap_host::ClapMainThread;
use crate::ui::drumkit_ui;
use crate::SlimphonicApp;

/// A Drum Kit track, a temporary WAV and a project folder; both go with the rig.
struct Rig {
    app: SlimphonicApp,
    idx: usize,
    wav: PathBuf,
    project: PathBuf,
}

impl Rig {
    fn new(tag: &str) -> Self {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let idx = app.add_track_with_clap_plugin(
            &crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap"),
            crate::BUNDLED_DRUMKIT_ID,
            "Kit",
        );
        let base = std::env::temp_dir().join(format!(
            "slimphonic_test_pad_state_{tag}_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let wav = base.join("tone.wav");
        let tone: Vec<f32> = (0..4800).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        wav_writer::write_wav_f32(&wav, 1, 48_000, &tone).unwrap();
        Self {
            app,
            idx,
            wav,
            project: base.join("project"),
        }
    }

    fn track(&self) -> Arc<TrackHandle> {
        self.app.tracks[self.idx].track.clone()
    }

    fn wav(&self) -> String {
        self.wav.display().to_string()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        if let Some(base) = self.wav.parent() {
            let _ = std::fs::remove_dir_all(base);
        }
    }
}

/// Pad 0's name as the kit reports it.
fn pad_0_name(track: &Arc<TrackHandle>) -> Option<String> {
    drumkit_ui::pad_names(track)
        .into_iter()
        .find(|e| e.key == 36)
        .map(|e| e.name)
}

#[test]
fn renaming_a_drum_kit_pad_reads_unsaved_and_a_save_and_reopen_keeps_the_name() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("rename");
        let track = rig.track();
        assert!(drumkit_ui::load_pad(&track, 0, &rig.wav()));
        rig.app
            .save_project_as(rig.project.clone(), None)
            .expect("save");
        assert!(!rig.app.differs_from_saved());

        let mark = rig.app.undo_mark();
        assert!(drumkit_ui::set_pad_name(&track, 0, "Boom"));
        assert!(
            rig.app.differs_from_saved(),
            "a renamed pad is unsaved work"
        );
        assert!(
            !rig.app.made_step_since(mark),
            "a pad rename makes no undo step, as a pad load or clear makes none"
        );

        rig.app
            .save_project_as(rig.project.clone(), None)
            .expect("save");
        let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
        reopened.open_project(rig.project.clone()).expect("open");
        let idx = reopened
            .tracks
            .iter()
            .position(|t| t.name == "Kit")
            .expect("the kit track");
        assert_eq!(
            pad_0_name(&reopened.tracks[idx].track).as_deref(),
            Some("Boom")
        );
    });
}

/// One pad edit on the plugin's main-thread half.
type PadEdit<'a> = &'a dyn Fn(&mut ClapMainThread) -> bool;

#[test]
fn every_pad_edit_marks_the_plugin_state_changed() {
    let rig = Rig::new("edits");
    let track = rig.track();
    let wav = rig.wav();
    let layer = (wav.clone(), ClapDrumkitLayer::default());
    let edits: [(&str, PadEdit); 6] = [
        ("load", &|main| main.load_drum_pad(0, &wav)),
        ("clear", &|main| main.clear_drum_pad(0)),
        ("layers", &|main| {
            main.load_drum_pad_layers(0, std::slice::from_ref(&layer))
        }),
        ("key", &|main| main.set_drum_pad_key(0, Some(40))),
        ("cc", &|main| main.set_drum_cc_default(7, 100)),
        ("name", &|main| main.set_drum_pad_name(0, "Boom")),
    ];
    for (what, edit) in edits {
        let before = track.instrument_state_dirty_epoch();
        assert_eq!(track.with_clap_main_thread(edit), Some(true), "{what}");
        assert!(
            track.instrument_state_dirty_epoch() > before,
            "{what} leaves the state reading unchanged"
        );
    }
}

/// A Save that copies a file in names the copy in every undo step, a kit's sample path among
/// them, so an Undo never brings back a path the save deleted.
#[test]
fn repointing_the_undo_steps_reaches_a_kits_sample_path() {
    let mut rig = Rig::new("repoint");
    let copy = rig.wav.with_file_name("copy.wav");
    let crate::InstrumentSlot::Plugin(handle) = &rig.app.tracks[rig.idx].slot else {
        panic!("the kit is a plugin slot");
    };
    *crate::lock::LockIgnorePoison::lock_ignore_poison(&handle.sample_path) = Some(rig.wav.clone());
    rig.app.push_app_undo();
    rig.app
        .repoint_undo_files(&[(rig.wav.clone(), copy.clone())]);
    let step = rig.app.undo.undo_stack.last().unwrap();
    let super::SlotSnap::Plugin { sample_path, .. } = &step.tracks[rig.idx].slot else {
        panic!("the kit is a plugin slot");
    };
    assert_eq!(sample_path.as_ref(), Some(&copy));
}
