//! The command line: the parsing, the open of a song given as the argument, and `--safe-mode`:
//! the open with every plugin kept unloaded, the save that writes the kept states back and its
//! end.

use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use eframe::egui;
use test_tmp::TestDir;

use crate::app_command_line::{parse, CommandLine};
use crate::missing_plugin::MissingReason;
use crate::{AnyPluginInfo, InstrumentSlot, SlimphonicApp};

fn args(list: &[&str]) -> Vec<OsString> {
    list.iter().map(OsString::from).collect()
}

fn reverb() -> AnyPluginInfo {
    let path = crate::plugin_library::bundled_clap("slimphonic_reverb", "reverb.clap");
    let info = crate::clap_host::plugins_in_file(&path)
        .expect("the bundled plugin scans")
        .remove(0);
    AnyPluginInfo::from_arc(Arc::new(info))
}

/// A saved project with a Triadic Synth track and a Reverb on it.
fn saved_project(rig: &TestDir) {
    let mut app = SlimphonicApp::for_test();
    let idx = app.add_track_with_clap_plugin(
        &crate::bundled_triadic_synth_path(),
        crate::BUNDLED_TRIADIC_SYNTH_ID,
        "Slim Triadic Synth",
    );
    let track = app.tracks[idx].track.clone();
    app.add_effect_to_chain(&track.effects, &reverb());
    app.save_project_as(rig.to_path_buf()).expect("first save");
    app.remove_session_marker();
}

/// Every plugin state file's bytes (the names may renumber), sorted.
fn state_files(dir: &Path) -> Vec<Vec<u8>> {
    let mut files: Vec<_> = crate::project::pieces::state_files_in(dir)
        .iter()
        .map(|f| std::fs::read(dir.join(f)).unwrap())
        .collect();
    assert!(!files.is_empty(), "the save wrote plugin states");
    files.sort();
    files
}

fn kept_reasons(app: &SlimphonicApp) -> Vec<MissingReason> {
    let mut reasons = Vec::new();
    for track in &app.tracks {
        if let InstrumentSlot::Missing { plugin, .. } = &track.slot {
            reasons.push(plugin.reason.clone());
        }
        for slot in track.track.effects.snapshot().iter() {
            if let Some(missing) = slot.missing.as_ref() {
                reasons.push(missing.reason.clone());
            }
        }
    }
    reasons
}

fn started(command_line: CommandLine) -> SlimphonicApp {
    SlimphonicApp::new_with(egui::Context::default(), None, None, command_line)
}

fn safe_mode(dir: &Path) -> CommandLine {
    CommandLine {
        safe_mode: true,
        ..opening(dir)
    }
}

fn opening(path: &Path) -> CommandLine {
    CommandLine {
        open: Some(path.to_path_buf()),
        ..Default::default()
    }
}

fn safe_app(dir: &Path) -> SlimphonicApp {
    started(safe_mode(dir))
}

#[test]
fn the_command_line_takes_a_song_and_its_options_and_ignores_unknown_ones() {
    // (arguments, open, safe_mode, version, self_test)
    type Case<'a> = (&'a [&'a str], Option<&'a str>, bool, bool, bool);
    let cases: [Case; 11] = [
        (&[], None, false, false, false),
        (&["a.slimphonic"], Some("a.slimphonic"), false, false, false),
        (&["--version"], None, false, true, false),
        (&["--self-test", "--version"], None, false, true, true),
        (&["--safe-mode", "/p/x"], Some("/p/x"), true, false, false),
        (&["--safe-mode=/p/y"], Some("/p/y"), true, false, false),
        (&["/p/x", "--safe-mode"], Some("/p/x"), true, false, false),
        (
            &["--safe-mode", "x", "--self-test"],
            Some("x"),
            true,
            false,
            true,
        ),
        (&["/p/x", "--version"], Some("/p/x"), false, true, false),
        (&["--unknown", "/p/x"], Some("/p/x"), false, false, false),
        (&["/p/x", "/p/second"], Some("/p/x"), false, false, false),
    ];
    for (list, open, safe_mode, version, self_test) in cases {
        let expected = CommandLine {
            open: open.map(PathBuf::from),
            safe_mode,
            version,
            self_test,
        };
        assert_eq!(parse(args(list)), expected, "{list:?}");
    }
}

#[test]
fn a_package_or_a_song_folder_given_as_the_argument_opens() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("argument");
        let package = rig.join("Night Drive.slimphonic");
        let folder = rig.join("Folder Song");
        let mut app = SlimphonicApp::for_test();
        app.save_project_as_package(package.clone(), None)
            .expect("package");
        app.release_working_folder();
        app.save_project_as(folder.clone()).expect("folder");
        app.remove_session_marker();
        drop(app);
        // The package is named from the working folder, as a shell would.
        // Only the names count: a Windows path also starts with a drive.
        let cwd = std::env::current_dir().unwrap();
        let is_name = |c: &Component| matches!(c, Component::Normal(_));
        let up: PathBuf = cwd.components().filter(is_name).map(|_| "..").collect();
        let relative = up.join(package.components().filter(is_name).collect::<PathBuf>());

        for (argument, name, expected) in [
            (&relative, "Night Drive", &package),
            (&folder, "Folder Song", &folder),
        ] {
            let app = started(opening(argument));
            let home = app.save.home.known_path();
            assert!(home.is_absolute(), "{home:?}");
            assert_eq!(
                std::fs::canonicalize(home).unwrap(),
                std::fs::canonicalize(expected).unwrap()
            );
            assert_eq!(app.project_name, name);
        }
    });
}

#[test]
fn an_argument_that_cannot_be_opened_leaves_an_empty_song_and_says_why() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("gone");
        let app = started(opening(&rig.join("gone.slimphonic")));
        assert!(app.save.home.is_unsaved() && app.tracks.is_empty());
        let status = app.status.text().unwrap();
        assert!(status.starts_with("Couldn't open \"gone\": "), "{status}");
        let said = app.dialogs.question.as_ref().map(|q| q.message.as_str());
        assert_eq!(said, Some(status));
    });
}

#[test]
fn the_self_test_loads_every_bundled_plugin_and_renders_the_song_audibly() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("self_test");
        let (plugins, seconds, peak_db) =
            crate::app_self_test::run(rig.path()).expect("the self-test passes");
        assert_eq!(plugins, crate::plugin_library::BUNDLED.len());
        assert!(seconds >= 4.0, "{seconds}");
        assert!(peak_db > -60.0, "{peak_db}");
    });
}

#[test]
fn the_self_test_names_a_plugin_file_that_is_missing() {
    let missing = PathBuf::from("/nonexistent/slimphonic/missing.clap");
    let err = crate::app_self_test::load_all(&[missing]).unwrap_err();
    assert!(
        err.contains("/nonexistent/slimphonic/missing.clap"),
        "{err}"
    );
}

#[test]
fn safe_mode_opens_the_folder_with_every_plugin_kept_unloaded() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("open");
        saved_project(&rig);
        let mut app = safe_app(rig.path());
        assert_eq!(app.save.home.saved(), Some(rig.path()));
        assert_eq!(kept_reasons(&app), vec![MissingReason::SafeMode; 2]);
        let status = app.status.text().unwrap().to_string();
        assert_eq!(
            status,
            "Safe mode: 2 plugins kept but not loaded; File > Open loads them again"
        );
        assert!(app.title_suffix().contains("safe mode"));
        app.ui_time += 1.0e9;
        assert!(app.title_suffix().contains("safe mode"));
        app.remove_session_marker();
    });
}

#[test]
fn a_save_in_safe_mode_writes_the_kept_state_unchanged() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("save");
        saved_project(&rig);
        let before = state_files(rig.path());
        assert!(!before.is_empty());
        let mut app = safe_app(rig.path());
        app.save_project(crate::app_state::SaveTier::Manual)
            .expect("saves");
        assert_eq!(state_files(rig.path()), before);
        assert!(app.save.safe_mode && app.title_suffix().contains("safe mode"));
        app.remove_session_marker();
    });
}

#[test]
fn open_clears_safe_mode_and_loads_plugins() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("clear");
        saved_project(&rig);
        let mut app = safe_app(rig.path());
        app.open_project(rig.to_path_buf()).expect("opens");
        assert!(!app.save.safe_mode);
        assert!(kept_reasons(&app).is_empty());
        assert!(app.tracks[0].slot.handle().is_some());
        assert!(!app.title_suffix().contains("safe mode"));
        app.remove_session_marker();
    });
}

#[test]
fn safe_mode_and_an_asked_for_song_leave_a_crashed_session_waiting() {
    use crate::app_state::{SessionMarker, Stage};
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("skip");
        saved_project(&rig);
        let other = TestDir::new("other");
        saved_project(&other);
        let gone = other.join("gone");
        let stale = SessionMarker {
            project_dir: rig.to_path_buf(),
            package: None,
            pid: u32::MAX - 1,
            nonce: 1,
            process_start: 1,
            boot_id: crate::platform::os::boot_id(),
            stage: Stage::Open,
            takes: Vec::new(),
        };
        let sessions = crate::settings::sessions_dir().unwrap();
        stale.write(&sessions).unwrap();
        let before = std::fs::read(stale.path_in(&sessions)).unwrap();
        // (start, whether the Status line says that a crashed session waits, whether the
        // marker goes with the first frame)
        for (command_line, says, goes) in [
            (safe_mode(rig.path()), false, false),
            (opening(other.path()), true, false),
            (opening(&gone), true, false),
            // The crashed song itself is what is now open: that was its recovery.
            (opening(rig.path()), false, true),
        ] {
            let case = format!("{command_line:?}");
            let mut app = started(command_line);
            let status = app.status.text().unwrap();
            let waits = status.ends_with("start it without a file to recover that song");
            assert_eq!(waits, says, "{case}: {status}");
            assert_eq!(app.save.marker.stale.is_empty(), !goes, "{case}");
            let after = std::fs::read(stale.path_in(&sessions)).unwrap();
            assert_eq!(after, before, "{case}");
            app.session_marker_frame();
            assert_eq!(!stale.path_in(&sessions).exists(), goes, "{case}");
            app.remove_session_marker();
        }
    });
}
