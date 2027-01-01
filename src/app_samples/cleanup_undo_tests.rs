//! Clean Up Unused WAVs and a Project row's Delete as one undo step: files moved to the
//! wastebasket, put back by undo, moved again by redo.

// A test build has a wastebasket on Linux only (`platform::trash`).
#![cfg(target_os = "linux")]

use super::sample_clip_instance_tests::temp_wav;
use super::*;
use std::path::PathBuf;
use test_tmp::TestDir;

/// The temp project folder and source wav go when the rig drops, even after a failed assert.
struct Rig {
    app: SlimphonicApp,
    dir: TestDir,
    wav: PathBuf,
    kept: PathBuf,
}

impl Drop for Rig {
    fn drop(&mut self) {
        std::fs::remove_file(&self.wav).ok();
    }
}

/// A saved project whose one sample-track clip keeps its file, with `stray.wav` beside it.
fn rig(name: &str) -> Rig {
    let mut app = SlimphonicApp::for_test();
    app.save.samples = crate::project::SamplesChoice::Collect;
    let idx = app.add_track(InstrumentKind::Sample);
    let wav = temp_wav(&format!("cleanup_undo_{name}"), 44100, 4410);
    app.create_sample_instance(idx, &wav, 0.0);
    let dir = TestDir::new(&format!("slimphonic_cleanup_undo_{name}"));
    app.save.home = crate::app_state::ProjectHome::Saved(dir.to_path_buf());
    app.save_project(crate::app_state::SaveTier::Manual)
        .expect("save should succeed");
    let kept = app.sample_library[0].path.clone();
    std::fs::write(dir.join("samples").join("stray.wav"), b"stray bytes").unwrap();
    app.undo.undo_stack.clear();
    Rig {
        app,
        dir,
        wav,
        kept,
    }
}

/// The saves of the rig left versions that name its file; a kept version keeps what it names.
fn forget_versions(rig: &Rig) {
    std::fs::remove_dir_all(rig.dir.join("versions")).ok();
}

fn stray(rig: &Rig) -> PathBuf {
    rig.dir.join("samples").join("stray.wav")
}

fn in_bin(name: &str) -> PathBuf {
    crate::settings::trash_home()
        .unwrap()
        .join("files")
        .join(name)
}

fn binned(_: &Rig) -> PathBuf {
    in_bin("stray.wav")
}

#[test]
fn cleaning_up_then_undoing_puts_the_file_back_byte_for_byte() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig("undo");
        assert_eq!(r.app.cleanup_unused_samples(), Ok(1));
        assert!(!stray(&r).exists() && binned(&r).exists());
        assert!(r.kept.exists(), "a referenced file is never moved");

        r.app.undo();

        assert_eq!(std::fs::read(stray(&r)).unwrap(), b"stray bytes");
        assert!(!binned(&r).exists());
        assert!(r.kept.exists());
    });
}

#[test]
fn redoing_a_clean_up_moves_the_file_again() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig("redo");
        r.app.cleanup_unused_samples().unwrap();
        r.app.undo();

        r.app.redo();

        assert!(!stray(&r).exists());
        assert_eq!(std::fs::read(binned(&r)).unwrap(), b"stray bytes");
        assert!(r.kept.exists());
        r.app.undo();
        assert!(stray(&r).exists(), "and back once more");
    });
}

#[test]
fn a_clean_up_with_nothing_unused_is_no_undo_step() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig("nothing");
        std::fs::remove_file(stray(&r)).unwrap();
        assert_eq!(r.app.cleanup_unused_samples(), Ok(0));
        assert!(r.app.undo.undo_stack.is_empty());
    });
}

#[test]
fn redo_leaves_a_file_a_version_saved_since_the_undo_names() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig("redo_version");
        r.app.cleanup_unused_samples().unwrap();
        r.app.undo();
        plant_version(&r, r#"{"clips": ["samples/stray.wav"]}"#, None);
        r.app.redo();
        assert!(stray(&r).exists() && !binned(&r).exists());
    });
}

/// A track whose plugin is missing, with the state file or the bytes it kept.
fn add_missing(r: &mut Rig, file: Option<&str>, bytes: Option<&[u8]>, sample: Option<PathBuf>) {
    let kept_state = crate::app_undo::RemovedEffect {
        state: bytes.map(|b| crate::plugin_source::SavedPluginState::Clap(b.to_vec())),
        state_path: file.map(str::to_string),
        ..Default::default()
    };
    let plugin = std::sync::Arc::new(crate::missing_plugin::MissingPlugin::failed(
        &crate::plugin_source::PluginSource::clap(Path::new("/no/kit.clap"), "kit"),
        "Kit",
        kept_state,
        String::new(),
    ));
    let track = r.app.add_track(InstrumentKind::Sampler);
    r.app.tracks[track].slot = InstrumentSlot::Missing {
        plugin,
        sample_path: sample,
    };
}

#[test]
fn a_missing_plugins_state_file_skips_the_clean_up_only_when_it_is_there_and_unreadable() {
    crate::settings::with_temp_config_home(|| {
        // (state file, whether it is there: a folder, which cannot be read)
        for (file, there) in [("gone", false), ("folder", true)] {
            let mut r = rig("unread_state");
            if there {
                std::fs::create_dir(r.dir.join(file)).unwrap();
            }
            add_missing(&mut r, Some(file), None, None);
            r.app.undo.undo_stack.clear();
            assert_eq!(r.app.cleanup_unused_samples().is_err(), there, "{file}");
            assert_eq!(stray(&r).exists(), there, "{file}");
            assert_eq!(r.app.undo.undo_stack.is_empty(), there, "{file}");
        }
    });
}

#[test]
fn redo_leaves_a_file_a_pad_loaded_since_the_undo_plays() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig("redo_pad");
        std::fs::copy(&r.kept, stray(&r)).unwrap();
        let drumkit = crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap");
        let kit = r
            .app
            .add_track_with_clap_plugin(&drumkit, crate::BUNDLED_DRUMKIT_ID, "Drum Kit");
        r.app.cleanup_unused_samples().unwrap();
        r.app.undo();
        let pad = stray(&r).display().to_string();
        let loaded = r.app.tracks[kit]
            .track
            .with_clap_main_thread(|main| main.load_drum_pad(0, &pad));
        assert_eq!(loaded, Some(true));
        r.app.redo();
        assert!(stray(&r).exists() && !binned(&r).exists());
    });
}

#[test]
fn delete_keeps_a_file_a_missing_plugin_or_the_clipboard_names() {
    for clipboard in [false, true] {
        crate::settings::with_temp_config_home(|| {
            let mut r = rig("delete_missing");
            forget_versions(&r);
            if clipboard {
                let cut = r.app.tracks[0].sample_instances[0].clone();
                hold_in_clipboard(&mut r, cut);
            } else {
                let name = r.kept.file_name().unwrap().to_owned();
                add_missing(&mut r, None, Some(name.as_encoded_bytes()), None);
            }
            r.app.delete_sample_clip(r.app.sample_library[0].id);
            assert!(
                r.app.sample_library.is_empty() && r.kept.exists(),
                "{clipboard}"
            );
        });
    }
}

fn hold_in_clipboard(r: &mut Rig, cut: SampleClipInstance) {
    r.app.clip_clipboard = vec![crate::app_clips::ClipboardClip {
        kind: crate::ClipKind::Sample,
        copy: crate::app_clips::ClipInstanceCopy::Sample(cut),
        offset_beats: 0.0,
        row_offset: 0,
        top_track_id: None,
    }];
}

#[test]
fn a_wastebasket_that_cannot_be_written_says_which_files_stayed() {
    for clean_up in [true, false] {
        crate::settings::with_temp_config_home(|| {
            let mut r = rig("unwritable");
            forget_versions(&r);
            // A file where the wastebasket's folder should be.
            std::fs::write(crate::settings::trash_home().unwrap(), b"in the way").unwrap();
            let named = if clean_up {
                for n in 1..4 {
                    let more = stray(&r).with_file_name(format!("more{n}.wav"));
                    std::fs::write(more, [n]).unwrap();
                }
                r.app.clean_up_reporting();
                " and 1 more to".to_string()
            } else {
                r.app.delete_sample_clip(r.app.sample_library[0].id);
                r.kept.file_name().unwrap().to_string_lossy().into_owned()
            };
            let said = r.app.status.text().unwrap_or_default();
            assert!(
                said.starts_with("Couldn't move ")
                    && said.contains(&named)
                    && said.ends_with(" to the wastebasket."),
                "{said}"
            );
            assert!(stray(&r).exists() && r.kept.exists());
        });
    }
}

#[test]
fn undo_brings_back_what_it_can_and_names_the_files_it_could_not() {
    // What stands in the way: a new file under the old name, or an emptied wastebasket.
    for taken in [true, false] {
        crate::settings::with_temp_config_home(|| {
            let mut r = rig("collision");
            let other = stray(&r).with_file_name("other.wav");
            std::fs::write(&other, b"other").unwrap();
            assert_eq!(r.app.cleanup_unused_samples(), Ok(2));
            if taken {
                std::fs::write(stray(&r), b"new file").unwrap();
            } else {
                std::fs::remove_file(binned(&r)).unwrap();
            }

            r.app.undo();

            assert_eq!(std::fs::read(&other).unwrap(), b"other", "{taken}");
            let said = "Couldn't move stray.wav back (a file is in the way or it is gone).";
            assert_eq!(r.app.status.text(), Some(said), "{taken}");
            assert_eq!(binned(&r).exists(), taken);
            r.app.redo();
            assert!(!other.exists() && in_bin("other.wav").exists(), "{taken}");
            assert_eq!(stray(&r).exists(), taken, "what did not come back stays");
            // The way clear, the next undo brings it after all.
            if taken {
                std::fs::remove_file(stray(&r)).unwrap();
                r.app.undo();
                assert_eq!(std::fs::read(stray(&r)).unwrap(), b"stray bytes");
            }
        });
    }
}

#[test]
fn delete_removes_the_clip_its_placements_and_moves_its_file_to_the_wastebasket() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig("delete");
        forget_versions(&r);
        let id = r.app.sample_library[0].id;

        r.app.delete_sample_clip(id);

        assert!(r.app.sample_library.is_empty());
        assert!(r.app.tracks[0].sample_instances.is_empty());
        assert!(!r.kept.exists());
        let name = r.kept.file_name().unwrap();
        assert!(in_bin(&name.to_string_lossy()).exists());
        assert_eq!(r.app.undo.undo_stack.len(), 1, "one undo step");
    });
}

/// A library entry named `name` on `path`, placed nowhere.
fn push_entry(r: &mut Rig, name: &str, path: PathBuf) -> u64 {
    let id = new_id();
    r.app.sample_library.push(SampleLibraryClip {
        id,
        name: name.to_string(),
        path,
        natural_length_secs: r.app.sample_library[0].natural_length_secs,
        tempo_bpm: None,
        overview: None,
        original_frames: None,
    });
    id
}

/// A second library entry on the first one's file (the same bytes are one file by content).
fn second_clip_on_the_same_file(r: &mut Rig) -> u64 {
    push_entry(r, "twin", r.kept.clone())
}

#[test]
fn deleting_one_of_two_clips_on_one_file_keeps_the_file() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig("delete_shared");
        forget_versions(&r);
        let first = r.app.sample_library[0].id;
        let twin = second_clip_on_the_same_file(&mut r);

        r.app.delete_sample_clip(first);
        assert!(r.kept.exists(), "the other clip still plays it");

        r.app.delete_sample_clip(twin);
        assert!(!r.kept.exists(), "nothing names it now");
    });
}

#[test]
fn deleting_a_clip_another_clip_shares_asks_no_plugin_for_its_state() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig("delete_shared_no_fetch");
        forget_versions(&r);
        let drumkit = crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap");
        r.app
            .add_track_with_clap_plugin(&drumkit, crate::BUNDLED_DRUMKIT_ID, "Drum Kit");
        let first = r.app.sample_library[0].id;
        second_clip_on_the_same_file(&mut r);

        let asked = crate::app_state::state_fetches();
        r.app.delete_sample_clip(first);

        assert!(r.kept.exists(), "the other clip still plays it");
        // The test seam counts every plugin state a save or a listing fetches on this thread.
        assert_eq!(
            crate::app_state::state_fetches(),
            asked,
            "no plugin was asked"
        );
    });
}

#[test]
fn deleting_a_clip_whose_file_a_drum_kit_pad_uses_keeps_the_file() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig("delete_pad");
        forget_versions(&r);
        let drumkit = crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap");
        let idx = r
            .app
            .add_track_with_clap_plugin(&drumkit, crate::BUNDLED_DRUMKIT_ID, "Drum Kit");
        let pad = r.kept.display().to_string();
        let loaded = r.app.tracks[idx]
            .track
            .with_clap_main_thread(|main| main.load_drum_pad(0, &pad));
        assert_eq!(loaded, Some(true));
        let id = r.app.sample_library[0].id;

        r.app.delete_sample_clip(id);

        assert!(r.app.sample_library.is_empty());
        assert!(r.kept.exists(), "the pad still plays it");
    });
}

#[test]
fn a_discarded_take_that_landed_on_an_existing_file_leaves_it() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig("discard_shared");
        let take = second_clip_on_the_same_file(&mut r);

        r.app.discard_take_sample_clip(take);

        assert_eq!(r.app.sample_library.len(), 1);
        assert!(r.kept.exists(), "the first clip still names the file");
    });
}

#[test]
fn deleting_a_clip_whose_file_a_kept_version_names_keeps_the_file() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig("delete_versioned");
        let id = r.app.sample_library[0].id;
        r.app.delete_sample_clip(id);
        assert!(r.kept.exists(), "a version of the project still names it");
    });
}

#[test]
fn undo_brings_a_deleted_sample_and_its_file_back() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig("delete_undo");
        let id = r.app.sample_library[0].id;
        r.app.delete_sample_clip(id);

        r.app.undo();

        assert_eq!(r.app.sample_library.len(), 1);
        assert_eq!(r.app.tracks[0].sample_instances.len(), 1);
        assert!(r.kept.exists());
    });
}

#[test]
fn delete_leaves_a_file_outside_the_project_alone() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig("delete_outside");
        let id = r.app.sample_library[0].id;
        r.app.sample_library[0].path = r.wav.clone();

        r.app.delete_sample_clip(id);

        assert!(r.app.sample_library.is_empty());
        assert!(r.wav.exists(), "a file outside samples/ stays put");
    });
}

/// A version folder `20200101-000000-manual` whose project file holds `project_json` and, when
/// given, a Master piece naming a state file that holds `state` (in the song folder, where
/// versions leave their state files).
fn plant_version(rig: &Rig, project_json: &str, state: Option<&str>) -> PathBuf {
    let version = rig.dir.join("versions").join("20200101-000000-manual");
    std::fs::create_dir_all(version.join("master")).unwrap();
    std::fs::create_dir_all(rig.dir.join("master")).unwrap();
    std::fs::write(version.join("song.json"), project_json).unwrap();
    if let Some(state) = state {
        // The Master's piece names the state file, as a save's manifest does.
        let name = format!("{}.clapstate", "ab".repeat(32));
        std::fs::write(rig.dir.join("master").join(&name), state).unwrap();
        let master = serde_json::json!({"manifest": {name: "ab".repeat(32)}, "piece": {}});
        std::fs::write(version.join("master/master.json"), master.to_string()).unwrap();
    }
    version
}

#[test]
fn a_file_only_a_version_names_is_not_cleaned_up_until_the_version_is_gone() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig("version_names");
        let version = plant_version(&r, r#"{"clips": ["samples/stray.wav"]}"#, None);

        assert_eq!(r.app.cleanup_unused_samples(), Ok(0));
        assert!(stray(&r).exists() && !binned(&r).exists());

        std::fs::remove_dir_all(&version).unwrap();
        assert_eq!(r.app.cleanup_unused_samples(), Ok(1));
        assert!(!stray(&r).exists() && binned(&r).exists());
    });
}

#[test]
fn a_file_only_a_versions_plugin_state_names_is_kept_too() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig("version_plugin");
        plant_version(&r, "{}", Some(r#"{"pads":[{"file":"samples/stray.wav"}]}"#));

        assert_eq!(r.app.cleanup_unused_samples(), Ok(0));
        assert!(stray(&r).exists());
    });
}

#[test]
fn a_file_no_version_names_is_cleaned_up_as_before() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig("version_other");
        plant_version(&r, r#"{"clips": ["samples/other.wav"]}"#, Some("nothing"));

        assert_eq!(r.app.cleanup_unused_samples(), Ok(1));
        assert!(binned(&r).exists());
    });
}

#[test]
fn clean_up_removes_the_list_entries_nothing_uses_and_undo_brings_them_back() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig("entries");
        forget_versions(&r);
        let samples = r.dir.join("samples");
        let takes = crate::project::pieces::machine_folder_or_temp(&r.dir, r.app.save.project_id)
            .join("takes");
        std::fs::create_dir_all(&takes).unwrap();
        let drumkit = crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap");
        let kit = r
            .app
            .add_track_with_clap_plugin(&drumkit, crate::BUNDLED_DRUMKIT_ID, "Drum Kit");
        // (name, file, whether Clean Up takes the entry, and the file); "placed" is the rig's own.
        let rows = [
            ("silent", samples.join("silent.wav"), false, false),
            ("instrument", samples.join("instrument.wav"), false, false),
            ("pad", samples.join("pad.wav"), false, false),
            ("versioned", samples.join("versioned.wav"), true, false),
            ("take", takes.join("take.wav"), false, false),
            ("unused", samples.join("unused.wav"), true, true),
            ("outside", r.wav.clone(), true, false),
            ("cut", samples.join("cut.wav"), false, false),
            ("loaded", samples.join("loaded.wav"), false, false), // by a missing instrument
            ("named", samples.join("named.wav"), false, false),   // by its kept state file
            ("memory", samples.join("memory.wav"), false, false), // by its state in memory
            ("padname", samples.join("padname.wav"), false, false), // in a state that lists it not
        ];
        for (name, file, _, _) in &rows {
            if !file.exists() {
                std::fs::copy(&r.kept, file).unwrap();
            }
            push_entry(&mut r, name, file.clone());
        }
        let mut silent = r.app.tracks[0].sample_instances[0].clone();
        (silent.sample_id, silent.plays) = (r.app.sample_library[1].id, false);
        silent.id = new_id();
        r.app.tracks[0].sample_instances.push(silent);
        let handle = r.app.tracks[kit].track.clone();
        if let InstrumentSlot::Plugin(plugin) = &r.app.tracks[kit].slot {
            *plugin.sample_path.lock_ignore_poison() = Some(rows[1].1.clone());
        }
        let pad = rows[2].1.display().to_string();
        let loaded = handle.with_clap_main_thread(|main| main.load_drum_pad(0, &pad));
        assert_eq!(loaded, Some(true));
        handle.with_clap_main_thread(|main| main.set_drum_pad_name(1, "padname.wav"));
        plant_version(&r, r#"{"clips": ["samples/versioned.wav"]}"#, None);
        let mut cut = r.app.tracks[0].sample_instances[0].clone();
        cut.sample_id = r.app.sample_library[8].id;
        hold_in_clipboard(&mut r, cut);
        std::fs::write(r.dir.join("kit"), "samples/named.wav samples/stray.wav").unwrap();
        add_missing(&mut r, Some("kit"), None, Some(rows[8].1.clone())); // "loaded"
        add_missing(&mut r, None, Some(b"samples/memory.wav"), None);
        r.app.undo.undo_stack.clear();
        let check = |r: &Rig, cleaned: bool| {
            for (name, file, entry, parks) in &rows {
                let listed = r.app.sample_library.iter().any(|c| c.name == *name);
                let there = (listed, file.exists()) == (!(cleaned && *entry), !(cleaned && *parks));
                assert!(there, "{name}");
            }
        };
        r.app.clean_up_reporting();
        let said = "1 file moved to the wastebasket";
        assert_eq!(r.app.status.text(), Some(said));
        check(&r, true);
        assert_eq!(r.app.undo.undo_stack.len(), 1, "one undo step");
        r.app.undo();
        check(&r, false);
        r.app.redo();
        check(&r, true);
    });
}

#[test]
fn a_saved_take_off_every_lane_is_cleaned_up_and_its_version_brings_it_back() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig("saved_take");
        r.app.tracks[0].sample_instances.clear();
        r.app
            .save_project(crate::app_state::SaveTier::Manual)
            .unwrap();
        r.app.clean_up_reporting();
        assert!(r.app.sample_library.is_empty());
        assert!(r.kept.exists(), "the versions still name its file");
        let version = r.app.list_versions().remove(0);
        r.app.revert_to(&version).unwrap();
        assert_eq!(r.app.sample_library.len(), 1);
    });
}

#[test]
fn an_unreadable_version_skips_the_clean_up_and_moves_nothing() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig("version_broken");
        plant_version(&r, "{ half written", None);

        let result = r.app.cleanup_unused_samples();

        assert_eq!(
            result,
            Err("Clean Up skipped: version 20200101-000000-manual could not be read".to_string())
        );
        assert!(stray(&r).exists() && !binned(&r).exists());
        assert!(r.app.undo.undo_stack.is_empty());
    });
}
