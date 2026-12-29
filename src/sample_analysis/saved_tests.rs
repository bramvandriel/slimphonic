use super::saved::FILE;
use super::tests::settle;
use super::*;
use crate::app_state::SaveTier;
use crate::{InstrumentKind, SlimphonicApp};
use pitch_detect::{Reading, DETECTOR_VERSION};
use test_tmp::TestDir;

fn wav(path: &Path) -> PathBuf {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    wav_writer::write_wav_f32(path, 1, 48_000, &[0.1; 480]).unwrap();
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

fn table(detector: u32, areas: &str) -> String {
    format!(r#"[{detector},{{"loop.wav":[{areas}]}}]"#)
}

/// A saved song in `rig/song` with one clip whose names are known, not yet saved.
fn song(rig: &TestDir) -> (SlimphonicApp, PathBuf, PathBuf) {
    let mut app = SlimphonicApp::for_test();
    let idx = app.add_track(InstrumentKind::Sample);
    let dir = rig.join("song");
    app.save_project_as(dir.clone()).unwrap();
    let path = wav(&dir.join("samples/loop.wav"));
    app.create_sample_instance(idx, &path, 0.0);
    app.save_project(SaveTier::Manual).unwrap();
    app.sample_files.analyses.set(&path, &note(57));
    (app, dir, path)
}

#[test]
fn a_manual_save_keeps_the_names_of_the_songs_own_samples_for_the_next_open() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("saved_notes_round_trip");
        let (mut app, dir, path) = song(&rig);
        let outside = wav(&rig.join("outside/hit.wav"));
        app.create_sample_instance(0, &outside, 4.0);
        app.sample_files.analyses.set(&outside, &note(60));
        app.save.samples = crate::project::SamplesChoice::Reference;
        app.save_project(SaveTier::Full).unwrap();
        assert!(!file_in(&dir).exists(), "an autosave writes none");
        app.save_project(SaveTier::Manual).unwrap();
        let saved = std::fs::read_to_string(file_in(&dir)).unwrap();
        let area = r#"{"from":0.0,"to":1.0,"reading":{"Note":57}}"#;
        assert_eq!(saved, table(DETECTOR_VERSION, area));
        assert_eq!(app.cleanup_unused_samples(), Ok(0));
        app.open_project(dir.clone()).unwrap();
        // The clip has no overview yet, so this frame wants no file.
        app.poll_sample_analyses();
        let kept = app.sample_files.analyses.of(&path);
        assert_eq!(kept, Analysis::Areas(note(57).into()));
    });
}

#[test]
fn a_table_of_another_form_or_that_cannot_be_trusted_is_ignored_and_the_song_opens() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("saved_notes_ignored");
        let (mut app, dir, path) = song(&rig);
        let good = table(DETECTOR_VERSION, "");
        // As first saved: keyed by the song-relative path, a detector and size per entry.
        let first = format!(
            r#"{{"samples/loop.wav":{{"detector":{DETECTOR_VERSION},"size":1004,"areas":[]}}}}"#
        );
        for (row, text) in [
            ("no table", None),
            ("the first form", Some(first)),
            ("another detector", Some(table(DETECTOR_VERSION - 1, ""))),
            ("over 4 MB", Some(good + &" ".repeat(4 << 20))),
        ] {
            if let Some(text) = text {
                std::fs::write(file_in(&dir), text).unwrap();
            }
            app.open_project(dir.clone()).unwrap();
            let analyses = &mut app.sample_files.analyses;
            assert_eq!(analyses.of(&path), Analysis::Unknown, "{row}");
            analyses.want(&HashSet::from([path.as_path()]), None);
            settle(analyses);
            assert!(matches!(analyses.of(&path), Analysis::Areas(_)), "{row}");
        }
        // Values no detector writes are used, and naming them must not panic.
        let wild = r#"{"from":1e300,"to":-1e300,"reading":{"Note":255}},
            {"from":0,"to":1,"reading":{"Chord":{"root":200,"kind":"Major","bass":255}}}"#;
        std::fs::write(file_in(&dir), table(DETECTOR_VERSION, wild)).unwrap();
        app.open_project(dir.clone()).unwrap();
        assert_eq!(app.sample_files.analyses.names(&path, 100, None).len(), 2);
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
        std::fs::create_dir(file_in(&dir)).unwrap();
        assert_eq!(app.save_project(SaveTier::Manual), Ok(None));
    });
}
