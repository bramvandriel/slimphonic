//! Versions on disk through real project folders: when each kind is written, the keep rules and
//! Revert. `SlimphonicApp::save_project_as` makes the folders, as `save_as_tests.rs` does.

use super::app_versions::{names_to_prune, version_name, VersionWhy};
use crate::app_state::{AfterSave, BusyJob, SaveTier};
use crate::ui::versions_ui::date_text;
use crate::ui::widgets::modal_tests::key;
use crate::{InstrumentKind, SlimphonicApp};
use eframe::egui::{Context, Event, Key, ViewportId};
use std::path::{Path, PathBuf};
use test_tmp::TestDir;

/// A project saved in `rig` and opened again, so no version exists and the next write is the
/// session's first.
fn opened_project(rig: &TestDir) -> SlimphonicApp {
    let mut app = SlimphonicApp::for_test();
    app.add_track(InstrumentKind::TriadicSynth);
    app.save_project_as(rig.to_path_buf()).expect("first save");
    std::fs::remove_dir_all(rig.join("versions")).unwrap();
    app.open_project(rig.to_path_buf()).expect("reopens");
    app
}

fn manual_versions(app: &SlimphonicApp) -> Vec<crate::app_versions::Version> {
    let all = app.list_versions();
    all.into_iter()
        .filter(|v| v.why == VersionWhy::Manual)
        .collect()
}

fn version_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir.join("versions"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn ending(names: &[String], suffix: &str) -> Vec<String> {
    names
        .iter()
        .filter(|n| n.ends_with(suffix))
        .cloned()
        .collect()
}

#[test]
fn the_first_autosave_writes_an_opened_version_before_touching_the_file() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("opened");
        let mut app = opened_project(&rig);
        let before = std::fs::read(rig.join("song.json")).unwrap();
        app.tempo_bpm = 91.0;
        app.save_project(SaveTier::Full).unwrap();
        let names = version_names(rig.path());
        let opened = ending(&names, "-opened");
        assert_eq!(opened.len(), 1, "{names:?}");
        let kept = std::fs::read(rig.join("versions").join(&opened[0]).join("song.json"));
        assert_eq!(kept.unwrap(), before);
        assert_ne!(std::fs::read(rig.join("song.json")).unwrap(), before);
        app.save_project(SaveTier::Full).unwrap();
        assert_eq!(
            ending(&version_names(rig.path()), "-opened").len(),
            1,
            "once"
        );
    });
}

#[test]
fn a_manual_save_writes_a_manual_version_after() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("manual");
        let mut app = opened_project(&rig);
        app.tempo_bpm = 93.0;
        app.save_project(SaveTier::Manual).unwrap();
        let names = version_names(rig.path());
        let manual = ending(&names, "-manual");
        assert_eq!(manual.len(), 1, "{names:?}");
        let kept = std::fs::read(rig.join("versions").join(&manual[0]).join("song.json"));
        assert_eq!(kept.unwrap(), std::fs::read(rig.join("song.json")).unwrap());
    });
}

#[test]
fn fifteen_minutes_of_editing_writes_a_timed_version() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("timed");
        let mut app = opened_project(&rig);
        app.save_project(SaveTier::Full).unwrap();
        assert!(ending(&version_names(rig.path()), "-timed").is_empty());
        // 901 one-second edits.
        for second in 0..901 {
            app.save
                .autosave
                .note_change(1000.0 + f64::from(second), (second as u64, 0));
        }
        app.save_project(SaveTier::Full).unwrap();
        assert_eq!(ending(&version_names(rig.path()), "-timed").len(), 1);
        assert!(
            !app.save.autosave.timed_version_due(),
            "counting starts over"
        );
    });
}

#[test]
fn twelve_timed_versions_leave_three_and_every_manual() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("prune");
        let mut app = opened_project(&rig);
        app.save_project(SaveTier::Full).unwrap();
        for n in 0..12 {
            app.write_version_unpruned(VersionWhy::Timed, &format!("20260101-1000{n:02}"))
                .unwrap();
        }
        for n in 0..3 {
            app.write_version_unpruned(VersionWhy::Manual, &format!("20260101-1100{n:02}"))
                .unwrap();
        }
        app.write_version(VersionWhy::Timed).unwrap();
        let names = version_names(rig.path());
        assert_eq!(ending(&names, "-timed").len(), 3, "{names:?}");
        // The newest timed ones stay.
        assert!(names.iter().any(|n| n.starts_with("20260101-100011-")));
        assert_eq!(ending(&names, "-manual").len(), 3);
        assert_eq!(ending(&names, "-opened").len(), 1);
    });
}

#[test]
fn the_keep_rules_drop_the_oldest_of_a_kind() {
    let names: Vec<String> = (0..9)
        .map(|n| format!("20260101-10000{n}-manual"))
        .chain((0..4).map(|n| format!("20260101-11000{n}-timed")))
        .chain((0..9).map(|n| format!("20260101-10000{n}-kept")))
        .chain((0..2).map(|n| format!("20260101-12000{n}-beforerevert")))
        .chain((0..22).map(|n| format!("20260101-1300{n:02}-setaside")))
        .collect();
    let dropped = names_to_prune(&names);
    let mut expected = vec!["20260101-110000-timed".to_string()];
    expected.extend((0..2).map(|n| format!("20260101-1300{n:02}-setaside")));
    expected.extend((0..4).map(|n| format!("20260101-10000{n}-manual")));
    assert_eq!(dropped, expected);
}

#[cfg(unix)]
#[test]
fn a_version_leaves_out_an_unreadable_file_only_when_it_is_set_aside() {
    use std::fs::Permissions;
    use std::os::unix::fs::PermissionsExt;
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("unreadable_piece");
        let mut app = opened_project(&rig);
        let file = crate::project::pieces::sound_file(app.tracks[0].id);
        let mode = |mode| std::fs::set_permissions(rig.join(&file), Permissions::from_mode(mode));
        mode(0o000).unwrap();
        // Running as root reads it anyway.
        if std::fs::File::open(rig.join(&file)).is_ok() {
            return;
        }
        let manual = app.write_version(VersionWhy::Manual);
        let aside = app.write_version(VersionWhy::SetAside);
        mode(0o644).unwrap();
        assert!(manual.is_err(), "any other version fails as before");
        assert!(!aside.unwrap().join(&file).exists());
    });
}

#[test]
fn revert_leaves_a_beforerevert_version_of_the_current_state_and_reloads_the_chosen_one() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("revert");
        let mut app = opened_project(&rig);
        app.tempo_bpm = 90.0;
        app.save_project(SaveTier::Manual).unwrap();
        let chosen = manual_versions(&app).remove(0);
        app.tempo_bpm = 140.0;
        app.revert_to(&chosen).unwrap();
        assert_eq!(app.tempo_bpm, 90.0);
        assert_eq!(app.save.home.saved(), Some(rig.path()));
        assert_eq!(
            app.status.text(),
            Some(format!("Reverted to {}", chosen.label()).as_str())
        );
        let names = version_names(rig.path());
        assert_eq!(manual_versions(&app).len(), 1, "{names:?}");
        let before = ending(&names, "-beforerevert");
        assert_eq!(before.len(), 1, "{names:?}");
        let current =
            std::fs::read_to_string(rig.join("versions").join(&before[0]).join("song.json"))
                .unwrap();
        assert!(
            current.contains("140"),
            "the state before the revert is kept"
        );
    });
}

#[test]
fn revert_keeps_sample_paths_intact() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("samples");
        let mut app = SlimphonicApp::for_test();
        app.save.samples = crate::project::SamplesChoice::Collect;
        let track = app.add_track(InstrumentKind::Sample);
        let wav = crate::app_samples::sample_clip_instance_tests::temp_wav("revert", 44100, 4410);
        app.create_sample_instance(track, &wav, 0.0);
        app.save_project_as(rig.to_path_buf()).expect("first save");
        // The project's own copy must carry the clip from here on.
        let _ = std::fs::remove_file(&wav);
        app.save_project(SaveTier::Manual).unwrap();
        let chosen = manual_versions(&app).remove(0);
        app.tempo_bpm = 133.0;
        app.save_project(SaveTier::Full).unwrap();
        app.revert_to(&chosen).unwrap();
        assert!(!app.sample_library.is_empty());
        for clip in &app.sample_library {
            assert!(clip.path.is_file(), "{:?} must resolve", clip.path);
            assert!(clip.path.starts_with(rig.path()), "{:?}", clip.path);
        }
    });
}

#[test]
fn a_version_reports_a_missing_companion_file() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("missing_companion");
        let mut app = opened_project(&rig);
        app.add_midi_clip_at(0, 0.0);
        app.save_project(SaveTier::Full).unwrap();
        let mid = std::fs::read_dir(rig.join("clips"))
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .find(|p| p.extension().is_some_and(|x| x == "mid"))
            .expect("the clip's notes");
        std::fs::remove_file(&mid).unwrap();

        app.write_version(VersionWhy::Manual).expect("a version");

        let status = app.status.text().unwrap_or_default().to_string();
        assert!(status.contains("missing"), "{status}");
        assert!(
            status.contains(mid.file_name().unwrap().to_str().unwrap()),
            "{status}"
        );
    });
}

#[test]
fn revert_removes_a_mid_the_version_lacks() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("mid");
        let mut app = opened_project(&rig);
        app.save_project(SaveTier::Manual).unwrap();
        let chosen = manual_versions(&app).remove(0);
        app.add_midi_clip_at(0, 0.0);
        app.save_project(SaveTier::Full).unwrap();
        let mids = |dir: &Path| {
            std::fs::read_dir(dir.join("clips"))
                .unwrap()
                .flatten()
                .filter(|e| e.path().extension().is_some_and(|x| x == "mid"))
                .count()
        };
        assert_eq!(mids(rig.path()), 1, "the clip wrote its file");
        app.revert_to(&chosen).unwrap();
        assert_eq!(mids(rig.path()), 0);
    });
}

#[test]
fn versions_copy_only_the_projects_own_files() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("own");
        let mut app = opened_project(&rig);
        app.add_midi_clip_at(0, 0.0);
        app.save_project(SaveTier::Full).unwrap();
        std::fs::write(rig.join("clips/leftover.mid.1-2.tmp"), b"x").unwrap();
        std::fs::write(rig.join("master/notes.txt"), b"x").unwrap();
        app.save_project(SaveTier::Manual).unwrap();
        let version = manual_versions(&app).remove(0);
        assert!(!version.path.join("clips/leftover.mid.1-2.tmp").exists());
        assert!(!version.path.join("master/notes.txt").exists());
    });
}

#[test]
fn an_unsaved_projects_versions_go_with_its_hidden_folder_on_save_as() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("not_moved");
        let mut app = SlimphonicApp::for_test();
        app.add_track(InstrumentKind::TriadicSynth);
        app.save_project(SaveTier::Full).unwrap();
        app.write_version_unpruned(VersionWhy::Timed, "20260101-100000")
            .unwrap();
        let hidden = app.save.home.dir().to_path_buf();
        app.save_project_as(rig.join("saved")).unwrap();
        let names = version_names(&rig.join("saved"));
        assert!(
            !names.contains(&"20260101-100000-timed".to_string()),
            "{names:?}"
        );
        assert!(!hidden.exists(), "the hidden folder is gone");
    });
}

/// Every file under `dir` with its bytes, to compare a folder before and after.
fn folder_bytes(dir: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    let mut out = std::collections::BTreeMap::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        for entry in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let path = entry.path();
            // The lock files are the collaboration's, not the song's.
            if path.ends_with("locks") {
                continue;
            }
            if path.is_dir() {
                todo.push(path);
            } else {
                out.insert(path.clone(), std::fs::read(&path).unwrap());
            }
        }
    }
    out
}

#[test]
fn revert_refuses_a_version_this_build_cannot_open_and_changes_nothing() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("unopenable");
        let mut app = opened_project(&rig);
        app.save_project(SaveTier::Manual).unwrap();
        let chosen = manual_versions(&app).remove(0);
        // A version from before the schema's required `samples_choice`.
        let song = chosen.path.join("song.json");
        let text = std::fs::read_to_string(&song).unwrap();
        std::fs::write(&song, text.replace("samples_choice", "other_field")).unwrap();
        app.tempo_bpm = 140.0;
        app.save_project(SaveTier::Full).unwrap();
        let before = folder_bytes(rig.path());
        let tracks = app.tracks.len();
        let err = app.revert_to(&chosen).unwrap_err();
        assert_eq!(
            err,
            "this version cannot be opened by this build of Slimphonic; nothing was changed"
        );
        assert_eq!(folder_bytes(rig.path()), before, "the folder is untouched");
        assert_eq!((app.tempo_bpm, app.tracks.len()), (140.0, tracks));
        // A piece another holds is refused before anything is read.
        app.save
            .locks
            .others
            .insert(crate::project::pieces::PieceName::Song, "studio-pc".into());
        let err = app.revert_to(&chosen).unwrap_err();
        assert_eq!(err, "studio-pc holds the Song settings: revert later");
        app.save.locks.others.clear();
        // So is one a save left unwritten, whose holder has gone.
        app.save
            .locks
            .diverged
            .insert(crate::project::pieces::PieceName::Song);
        let err = app.revert_to(&chosen).unwrap_err();
        assert_eq!(
            err,
            "Your change to the Song settings is not saved: revert later"
        );
        app.save.locks.diverged.clear();
        app.open_project(rig.to_path_buf())
            .expect("the project still reopens");
    });
}

#[test]
fn a_tempo_saved_before_a_revert_and_set_again_after_it_is_written_again() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("after_revert");
        let mut app = opened_project(&rig);
        app.save_project(SaveTier::Manual).unwrap();
        let chosen = manual_versions(&app).remove(0);
        app.tempo_bpm = 141.0;
        app.save_project(SaveTier::Full).unwrap();
        app.revert_to(&chosen).unwrap();
        assert_ne!(app.tempo_bpm, 141.0);
        app.tempo_bpm = 141.0;
        app.save_project(SaveTier::Full).unwrap();
        let song = crate::project::read_song(rig.path()).unwrap().song;
        assert_eq!(
            song.tempo_bpm, 141.0,
            "not skipped as the last write's bytes"
        );
    });
}

fn frame(app: &mut SlimphonicApp, ctx: &Context, events: Vec<Event>) {
    crate::app_busy_tests::frame_on(app, ctx, ViewportId::ROOT, None, events, |_| {});
}

fn kept_names(dir: &Path) -> Vec<String> {
    let name = |folder: &String| version_name(&dir.join("versions").join(folder));
    ending(&version_names(dir), "-kept")
        .iter()
        .filter_map(name)
        .collect()
}

#[test]
fn save_version_names_the_version_its_save_wrote() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("save_version");
        let mut app = opened_project(&rig);
        let ctx = crate::fonts::context();
        let (enter, typed) = (|| vec![key(Key::Enter)], vec![Event::Text(" mix ".into())]);
        app.open_save_version_dialog();
        for events in [vec![], enter(), typed, enter(), vec![], vec![]] {
            frame(&mut app, &ctx, events);
        }
        assert_eq!(kept_names(rig.path()), ["mix"]);
        assert!(ending(&version_names(rig.path()), "-manual").is_empty());
        assert_eq!(app.status.text(), Some("Saved version \"mix\""));
        app.open_save_version_dialog();
        frame(&mut app, &ctx, vec![key(Key::Escape)]);
        assert!(app.dialogs.save_version.is_none());
        // A save's own notes follow the sentence.
        app.save.left_outside = 1;
        app.post_saved(None, Some(&AfterSave::KeepVersion("mix".into())));
        let text = app.status.text().unwrap();
        assert!(
            text.starts_with("Saved version \"mix\". 1 sample stays"),
            "{text}"
        );
    });
}

#[test]
fn a_never_saved_song_keeps_the_version_its_first_save_writes() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("save_version_first");
        let mut app = SlimphonicApp::for_test();
        app.save.after_save_as = Some(AfterSave::KeepVersion("first".into()));
        let (samples, folder) = (Default::default(), crate::app_state::SaveFormat::Folder);
        let job = BusyJob::SaveAs(rig.to_path_buf(), "song".into(), samples, folder);
        app.queue_busy_job(job);
        let ctx = crate::fonts::context();
        frame(&mut app, &ctx, vec![]);
        frame(&mut app, &ctx, vec![]);
        assert_eq!(kept_names(rig.path()), ["first"]);
    });
}

#[test]
fn a_name_file_is_read_as_one_short_clean_line() {
    let long = "x".repeat(70);
    let cases: [(Option<&str>, Option<&str>); 6] = [
        (None, None),
        (Some(""), None),
        (Some("a\u{7}b\u{1b}c"), Some("abc")),
        (Some("first\nsecond"), Some("first")),
        (Some(&long), Some(&long[..60])),
        (Some("  spaced  \n"), Some("spaced")),
    ];
    for (file, expected) in cases {
        let rig = TestDir::new("name_file");
        if let Some(text) = file {
            std::fs::write(rig.join("name.txt"), text).unwrap();
        }
        assert_eq!(version_name(rig.path()).as_deref(), expected, "{file:?}");
    }
}

#[test]
fn save_version_is_refused_while_recording_and_for_a_version_naming_a_loose_take() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("keep_refused");
        let mut app = opened_project(&rig);
        (app.recording, app.playing) = (true, true);
        app.open_save_version_dialog();
        assert!(app.dialogs.save_version.is_none());
        assert_eq!(app.status.text(), Some("Stop recording first."));
        (app.recording, app.playing) = (false, false);
        let version = app.write_version(VersionWhy::Manual).unwrap();
        let takes = crate::project::pieces::machine_folder_or_temp(rig.path(), app.save.project_id)
            .join("takes");
        std::fs::create_dir_all(&takes).unwrap();
        std::fs::write(takes.join("loose_take.wav"), b"x").unwrap();
        std::fs::write(version.join("song.json"), r#"{"take":"loose_take.wav"}"#).unwrap();
        let refused = app.keep_version(&version, "no", true).unwrap_err();
        assert!(refused.contains("uses a recording"), "{refused}");
        assert!(version.is_dir() && !version.join("name.txt").exists());
        app.plugin_file_copies
            .insert(takes.join("loose_take.wav"), rig.join("samples/x.wav"));
        // An old version is not covered by this save's copies.
        assert!(app.keep_version(&version, "no", false).is_err());
        app.keep_version(&version, "yes", true).unwrap();
    });
}

#[test]
fn a_date_reads_today_yesterday_or_in_full() {
    let cases = [
        ("20261208-143000", "Today 14:30"),
        ("20261207-210500", "Yesterday 21:05"),
        ("20261101-090000", "2026-11-01 09:00"),
    ];
    for (stamp, text) in cases {
        assert_eq!(date_text(stamp, "20261208", "20261207"), text);
    }
}

/// Two kept and three automatic versions, oldest first; the stamps are 20260101-100001 on.
fn app_with_versions(rig: &TestDir) -> SlimphonicApp {
    let mut app = opened_project(rig);
    let made = [
        (VersionWhy::Timed, None),
        (VersionWhy::Manual, Some("one")),
        (VersionWhy::Manual, None),
        (VersionWhy::Manual, Some("two")),
        (VersionWhy::Opened, None),
    ];
    for (n, (why, keep)) in made.into_iter().enumerate() {
        let path = app.write_version_unpruned(why, &format!("20260101-10000{}", n + 1));
        if let Some(name) = keep {
            app.keep_version(&path.unwrap(), name, true).unwrap();
        }
    }
    app
}

/// Opens the Versions dialog if it is closed, then runs each event in a frame of its own, an
/// empty frame after it (a queued Revert runs in the frame after its key).
fn dialog(app: &mut SlimphonicApp, events: Vec<Event>) {
    let ctx = crate::fonts::context();
    if app.dialogs.versions.is_none() {
        app.open_versions_dialog();
    }
    for event in events {
        frame(app, &ctx, vec![event]);
        frame(app, &ctx, vec![]);
    }
}

#[test]
fn the_versions_dialog_lists_kept_first_and_reverts_only_a_selected_row() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("dialog_revert");
        let mut app = app_with_versions(&rig);
        let rows: Vec<_> = app.version_rows().into_iter().map(|r| r.label).collect();
        assert_eq!(rows, ["two", "one", "Opened", "Saved", "Autosave"]);
        dialog(&mut app, vec![key(Key::Enter)]);
        assert!(app.dialogs.versions.is_some(), "nothing selected yet");
        dialog(&mut app, vec![key(Key::ArrowDown), key(Key::Enter)]);
        assert!(app.dialogs.versions.is_none());
        assert_eq!(app.status.text(), Some("Reverted to two"));
        assert_eq!(ending(&version_names(rig.path()), "-beforerevert").len(), 1);
        dialog(&mut app, vec![key(Key::Escape)]);
        assert!(app.dialogs.versions.is_none());
    });
}

#[test]
fn f2_names_an_automatic_row_into_a_kept_one_and_renames_a_kept_row_in_place() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("dialog_rename");
        let mut app = app_with_versions(&rig);
        let (up, f2, enter) = (key(Key::ArrowUp), key(Key::F2), key(Key::Enter));
        // Up selects the last row, Autosave; Escape in the field leaves the dialog open.
        dialog(&mut app, vec![up.clone(), f2.clone(), key(Key::Escape)]);
        assert!(app.dialogs.versions.is_some());
        dialog(
            &mut app,
            vec![f2.clone(), Event::Text("mine".into()), enter.clone()],
        );
        let kept = ending(&version_names(rig.path()), "-kept");
        assert_eq!(kept.len(), 3);
        assert!(kept_names(rig.path()).contains(&"mine".into()));
        // The renamed row is selected, third of the kept ones: Up twice reaches "two", a kept row.
        dialog(
            &mut app,
            vec![up.clone(), up, f2, Event::Text("!".into()), enter],
        );
        assert!(kept_names(rig.path()).contains(&"two!".into()));
        assert_eq!(ending(&version_names(rig.path()), "-kept"), kept);
    });
}

#[test]
fn delete_removes_only_the_selected_version_and_says_so() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("dialog_delete");
        let mut app = app_with_versions(&rig);
        let clip = app.create_kept_midi_clip(Some(0));
        app.create_midi_instance(0, clip, 0.0);
        let inst = app.tracks[0].midi_instances[0].id;
        let on = crate::app_clips::SelectedClipInstance::on_track;
        app.clip_selection
            .single(on(app.tracks[0].id, crate::ClipKind::Midi, inst));
        let before = folder_bytes(rig.path());
        dialog(&mut app, vec![key(Key::ArrowUp), key(Key::Delete)]);
        assert_eq!(
            app.tracks[0].midi_instances.len(),
            1,
            "Delete reached Tracks"
        );
        let gone = rig.join("versions/20260101-100001-timed");
        let expected: Vec<_> = before.keys().filter(|p| !p.starts_with(&gone)).collect();
        assert_eq!(
            folder_bytes(rig.path()).keys().collect::<Vec<_>>(),
            expected
        );
        let line = "Deleted version \"Autosave 2026-01-01 10:00\"";
        assert_eq!(app.status.text(), Some(line));
    });
}

#[test]
fn keeping_or_deleting_a_kept_version_in_a_package_marks_the_package_behind() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("dialog_package_behind");
        let mut app = app_with_versions(&rig);
        app.save.home = crate::app_state::ProjectHome::Package {
            package: rig.join("song.slimphonic"),
            working: rig.to_path_buf(),
        };
        // Up selects the last row, an automatic one, which F2 keeps; Delete then removes it.
        let rename = vec![key(Key::ArrowUp), key(Key::F2), Event::Text("a".into())];
        for events in [
            [rename, vec![key(Key::Enter)]].concat(),
            vec![key(Key::Delete)],
        ] {
            app.save.mark_packed(app.change_pair());
            assert!(!app.differs_from_saved());
            dialog(&mut app, events);
            assert!(app.differs_from_saved(), "{:?}", app.status.text());
        }
    });
}
