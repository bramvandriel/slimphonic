use super::saved::FILE;
use super::tests::settle;
use super::*;
use crate::app_state::SaveTier;
use crate::{InstrumentKind, SlimphonicApp};
use pitch_detect::{Reading, DETECTOR_VERSION};
use test_tmp::TestDir;

fn wav(path: &Path, frames: usize) -> PathBuf {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    wav_writer::write_wav_f32(path, 1, 48_000, &vec![0.1; frames]).unwrap();
    path.to_path_buf()
}

fn note(note: u8) -> [Area; 1] {
    [Area {
        from: 0.0,
        to: 1.0,
        reading: Reading::Note(note),
        certainty: 0.0,
    }]
}

fn file_in(song: &Path) -> PathBuf {
    song.join("samples").join(FILE)
}

fn table_of(song: &Path) -> std::collections::BTreeMap<String, serde_json::Value> {
    serde_json::from_slice(&std::fs::read(file_in(song)).unwrap()).unwrap()
}

fn keys(song: &Path) -> Vec<String> {
    table_of(song).into_keys().collect()
}

/// A saved entry of the current detector for the file at `path`.
fn entry(path: &Path, areas: &str) -> String {
    let size = std::fs::metadata(path).unwrap().len();
    format!(r#"{{"detector":{DETECTOR_VERSION},"size":{size},"areas":[{areas}]}}"#)
}

fn named(app: &SlimphonicApp, path: &Path) -> bool {
    matches!(app.sample_files.analyses.of(path), Analysis::Areas(_))
}

/// A saved song in `rig/song` with one clip whose names are known, not yet saved.
fn song(rig: &TestDir) -> (SlimphonicApp, PathBuf, PathBuf) {
    let mut app = SlimphonicApp::for_test();
    let idx = app.add_track(InstrumentKind::Sample);
    let dir = rig.join("song");
    app.save_project_as(dir.clone()).unwrap();
    let path = wav(&dir.join("samples/loop.wav"), 480);
    app.create_sample_instance(idx, &path, 0.0);
    app.save_project(SaveTier::Manual).unwrap();
    app.sample_files.analyses.set(&path, &note(57));
    (app, dir, path)
}

#[test]
fn a_table_saved_and_loaded_gives_the_same_names_and_the_same_bytes() {
    let rig = TestDir::new("saved_notes_round_trip");
    let used = [wav(&rig.join("samples/loop.wav"), 480)];
    let areas = [
        r#"{"from":0,"to":250,"is":{"note":57}}"#,
        r#"{"from":250,"to":500,"is":{"chord":{"root":9,"kind":"major","bass":null}}}"#,
        r#"{"from":500,"to":750,"is":{"chord":{"root":9,"kind":"minor","bass":0}}}"#,
        r#"{"from":750,"to":1000,"is":{"chord":{"root":9,"kind":"power","bass":null}}}"#,
        r#"{"from":1000,"to":1250,"is":{"chord":{"root":9,"kind":"dominant7","bass":11}}}"#,
        // Short, and still above what is refused.
        r#"{"from":1250,"to":1345,"is":"unclear"}"#,
    ];
    let saved = entry(&used[0], &areas.join(","));
    let saved = format!(r#"{{"samples/loop.wav":{saved}}}"#);
    std::fs::write(file_in(rig.path()), &saved).unwrap();
    let mut table = SampleAnalyses::default();
    table.load(rig.path(), &used, &mut Default::default());
    let names = table.names(&used[0], 0, None).into_iter().map(|a| a.name);
    assert_eq!(names.collect::<Vec<_>>().join(" "), "A3 A Am/C A5 A7/B ?");
    std::fs::remove_file(file_in(rig.path())).unwrap();
    table.save(rig.path(), &Default::default(), &used);
    assert_eq!(std::fs::read_to_string(file_in(rig.path())).unwrap(), saved);
}

#[test]
fn a_damaged_table_or_entry_costs_one_warning_and_only_its_own_names() {
    let rig = TestDir::new("saved_notes_damaged");
    let used = ["a.wav", "b.wav"].map(|name| wav(&rig.join("samples").join(name), 480));
    let good = entry(&used[0], r#"{"from":0,"to":95,"is":"unclear"}"#);
    let table = |b: &str| format!(r#"{{"samples/a.wav":{good},"samples/b.wav":{b}}}"#);
    let file = file_in(rig.path());
    let check = |row: &str, kept: [bool; 2]| {
        let mut read = SampleAnalyses::default();
        let mut warnings = Default::default();
        read.load(rig.path(), &used, &mut warnings);
        let found = used.each_ref().map(|p| read.of(p) != Analysis::Unknown);
        assert_eq!(found, kept, "{row}");
        assert_eq!(warnings.into_list().len(), 1, "{row}");
    };
    for bad in [
        r#"{"from":0,"to":500,"is":{"note":128}}"#,
        r#"{"from":0,"to":500,"is":{"chord":{"root":12,"kind":"major","bass":null}}}"#,
        r#"{"from":0,"to":500,"is":{"chord":{"root":0,"kind":"major","bass":12}}}"#,
        r#"{"from":0,"to":500,"is":{"chord":{"root":0,"kind":"sus","bass":null}}}"#,
        r#"{"from":0,"to":500,"is":"unclear"},{"from":400,"to":900,"is":"unclear"}"#,
        r#"{"from":0,"to":39,"is":"unclear"}"#,
    ] {
        std::fs::write(&file, table(&entry(&used[1], bad))).unwrap();
        check(bad, [true, false]);
    }
    std::fs::write(&file, "{not json").unwrap();
    check("garbage", [false, false]);
    let big = std::fs::File::create(&file).unwrap();
    big.set_len(16 * 1024 * 1024 + 1).unwrap();
    check("oversized", [false, false]);
    #[cfg(unix)]
    {
        std::fs::write(rig.join("elsewhere.json"), table(&good)).unwrap();
        std::fs::remove_file(&file).unwrap();
        std::os::unix::fs::symlink(rig.join("elsewhere.json"), &file).unwrap();
        check("link", [false, false]);
    }
}

#[test]
fn another_size_or_detector_analyses_again_and_a_missing_file_keeps_its_names() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("saved_notes_stale");
        let (mut app, dir, path) = song(&rig);
        app.save_project(SaveTier::Manual).unwrap();
        let reopen = |app: &mut SlimphonicApp| {
            app.open_project(dir.clone()).unwrap();
            // The clip has no overview yet, so this frame does not want the file.
            app.poll_sample_analyses();
            named(app, &path)
        };
        assert!(reopen(&mut app));
        let current = std::fs::read(file_in(&dir)).unwrap();
        let mut old = table_of(&dir);
        old.get_mut("samples/loop.wav").unwrap()["detector"] = 1.into();
        let old = serde_json::to_vec(&old).unwrap();
        std::fs::write(file_in(&dir), &old).unwrap();
        assert!(!reopen(&mut app), "an older detector");
        std::fs::write(file_in(&dir), current).unwrap();
        wav(&path, 960);
        assert!(!reopen(&mut app), "another size");
        std::fs::write(file_in(&dir), old).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert!(reopen(&mut app), "missing");
        app.save_project(SaveTier::Manual).unwrap();
        assert_eq!(table_of(&dir)["samples/loop.wav"]["detector"], 1);
        app.reset_to_blank_project();
        assert!(!named(&app, &path), "File > New");
    });
}

#[test]
fn the_names_follow_a_clip_and_a_sampler_into_the_song_and_into_a_save_as() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("saved_notes_follow");
        let mut app = SlimphonicApp::for_test();
        let clips = app.add_track(InstrumentKind::Sample);
        let sampler = app.add_track(InstrumentKind::Sampler);
        let [clip, hit, gone] = [("loop.wav", 480), ("hit.wav", 481), ("gone.wav", 482)]
            .map(|(name, frames)| wav(&rig.join("outside").join(name), frames));
        app.create_sample_instance(clips, &clip, 0.0);
        let handle = app.tracks[sampler].slot.handle().unwrap();
        *handle.sample_path.lock().unwrap() = Some(hit.clone());
        for path in [&clip, &hit, &gone] {
            app.sample_files.analyses.set(path, &note(57));
        }
        app.save.samples = crate::project::SamplesChoice::Collect;
        app.save_project_as(rig.join("first")).unwrap();
        let copy = app.sample_library[0].path.clone();
        app.sample_files.analyses.set(&copy, &note(60));
        let own = app.sample_files.analyses.of(&copy);
        let second = rig.join("second");
        app.save_project_as(second.clone()).unwrap();
        assert_eq!(app.sample_files.analyses.of(&copy), own, "not overwritten");
        assert_eq!(keys(&second).len(), 2, "not the unused one");
        app.open_project(second.clone()).unwrap();
        assert!(app.own_sample_paths().all(|path| named(&app, &path)));
        app.tracks.clear();
        app.sample_library.clear();
        app.save_project(SaveTier::Manual).unwrap();
        assert!(keys(&second).is_empty(), "emptied, not removed");
    });
}

#[test]
fn a_save_is_whole_while_somebody_else_is_there_or_the_table_cannot_be_written() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("saved_notes_unwritten");
        let (mut app, dir, _) = song(&rig);
        let held = [crate::project::pieces::PieceName::Song];
        crate::app_locks_tests::plant_holders(&dir, &held, false);
        app.reread_others();
        app.save_project(SaveTier::Manual).unwrap();
        assert!(!file_in(&dir).exists(), "somebody else is there");
        std::fs::remove_dir_all(dir.join("locks")).unwrap();
        app.reread_others();
        app.save_project(SaveTier::Manual).unwrap();
        assert_eq!(keys(&dir), ["samples/loop.wav"], "alone again");
        std::fs::remove_file(file_in(&dir)).unwrap();
        std::fs::create_dir(file_in(&dir)).unwrap();
        assert_eq!(app.save_project(SaveTier::Manual), Ok(None));
        std::fs::remove_dir(file_in(&dir)).unwrap();
        app.save_project(SaveTier::Manual).unwrap();
        assert!(!file_in(&dir).exists(), "no second try");
    });
}

#[test]
fn a_landing_result_changes_no_piece_takes_no_lock_and_waits_for_the_next_save() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("saved_notes_landing");
        let (mut app, dir, path) = song(&rig);
        app.sample_files.analyses.clear();
        app.watch_pieces(false);
        let before = test_tmp::snapshot(&dir);
        let wanted = HashSet::from([path.as_path()]);
        app.sample_files.analyses.want(&wanted, None);
        settle(&mut app.sample_files.analyses);
        app.watch_pieces(false);
        assert!(named(&app, &path) && !app.differs_from_saved());
        assert_eq!(test_tmp::snapshot(&dir), before);
        app.save_project(SaveTier::Model).unwrap();
        assert!(!file_in(&dir).exists(), "not while the transport plays");
        app.save_project(SaveTier::Full).unwrap();
        assert_eq!(keys(&dir), ["samples/loop.wav"]);
    });
}

#[test]
fn a_package_carries_the_table_a_version_does_not_and_clean_up_leaves_it() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("saved_notes_package");
        let (mut app, ..) = song(&rig);
        let package = rig.join("p.slimphonic");
        app.save_project_as_package(package.clone(), None).unwrap();
        let listed = project_package::list(&package).unwrap();
        assert!(listed.iter().any(|e| e.name == "samples/notes.json"));
        app.save_project(SaveTier::Manual).unwrap();
        let versions = app.list_versions();
        assert!(!versions.is_empty());
        assert!(versions.iter().all(|v| !v.path.join("samples").exists()));
        assert_eq!(app.cleanup_unused_samples(), Ok(0));
        assert!(file_in(app.save.home.dir()).is_file());
    });
}
