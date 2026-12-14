//! `--safe-mode <folder>`: the parsing, the open with every plugin kept unloaded, the save
//! that writes the kept states back and the end of safe mode.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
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

fn safe_app(dir: &Path) -> SlimphonicApp {
    SlimphonicApp::new_with(
        egui::Context::default(),
        None,
        None,
        CommandLine {
            safe_mode: Some(dir.to_path_buf()),
            ..Default::default()
        },
    )
}

#[test]
fn version_and_self_test_parse_alone_together_and_beside_safe_mode() {
    // (arguments, version, self_test, safe_mode)
    let cases: [(&[&str], bool, bool, Option<&str>); 5] = [
        (&[], false, false, None),
        (&["--version"], true, false, None),
        (&["--self-test"], false, true, None),
        (&["--self-test", "--version"], true, true, None),
        (&["--safe-mode", "x", "--self-test"], false, true, Some("x")),
    ];
    for (list, version, self_test, safe) in cases {
        let expected = CommandLine {
            safe_mode: safe.map(PathBuf::from),
            version,
            self_test,
        };
        assert_eq!(parse(args(list)), expected, "{list:?}");
    }
}

#[test]
fn the_self_test_loads_every_bundled_plugin_and_renders_the_song_audibly() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("self_test");
        let report = crate::app_self_test::run(rig.path()).expect("the self-test passes");
        assert_eq!(report.plugins_loaded, crate::plugin_library::BUNDLED.len());
        assert!(report.seconds >= 4.0, "{}", report.seconds);
        assert!(report.peak_db > -60.0, "{}", report.peak_db);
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
fn safe_mode_parses_the_folder_and_nothing_else() {
    assert_eq!(parse(args(&[])), CommandLine::default());
    assert_eq!(
        parse(args(&["--safe-mode", "/p/x"])).safe_mode,
        Some(PathBuf::from("/p/x"))
    );
    assert_eq!(
        parse(args(&["--safe-mode=/p/y"])).safe_mode,
        Some(PathBuf::from("/p/y"))
    );
    assert_eq!(
        parse(args(&["--display", ":0", "/p/x"])),
        CommandLine::default()
    );
    assert_eq!(parse(args(&["--safe-mode"])), CommandLine::default());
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
fn safe_mode_skips_crash_recovery() {
    use crate::app_state::{SessionMarker, Stage};
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("skip");
        saved_project(&rig);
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
        let mut app = safe_app(rig.path());
        assert!(app
            .status
            .text()
            .unwrap()
            .to_string()
            .starts_with("Safe mode"));
        assert!(app.save.marker.stale.is_empty());
        assert_eq!(std::fs::read(stale.path_in(&sessions)).unwrap(), before);
        app.remove_session_marker();
    });
}
