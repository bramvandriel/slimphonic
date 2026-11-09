//! `--safe-mode <folder>`: the parsing, the open with every plugin kept unloaded, the save
//! that writes the kept states back, the end of safe mode and the supervisor passing it on.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui;

use crate::app_command_line::{parse, CommandLine};
use crate::missing_plugin::MissingReason;
use crate::{AnyPluginInfo, InstrumentSlot, SlimphonicApp};

fn args(list: &[&str]) -> Vec<OsString> {
    list.iter().map(OsString::from).collect()
}

/// A temp project folder, removed on drop.
struct Rig(PathBuf);

impl Rig {
    fn new(name: &str) -> Rig {
        let dir = std::env::temp_dir().join(format!("slim_safe_{name}_{}", std::process::id()));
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

fn app() -> SlimphonicApp {
    SlimphonicApp::new(egui::Context::default(), None, None)
}

fn reverb() -> AnyPluginInfo {
    let path = crate::plugin_library::bundled_clap("slimphonic_reverb", "reverb.clap");
    let info = crate::clap_host::plugins_in_file(&path)
        .expect("the bundled plugin scans")
        .remove(0);
    AnyPluginInfo::from_arc(Arc::new(info))
}

/// A saved project with a Triadic Synth track and a Reverb on it.
fn saved_project(rig: &Rig) {
    let mut app = app();
    let idx = app.add_track_with_clap_plugin(
        &crate::bundled_triadic_synth_path(),
        crate::BUNDLED_TRIADIC_SYNTH_ID,
        "Slim Triadic Synth",
    );
    let track = app.tracks[idx].track.clone();
    app.add_effect_to_chain(&track.effects, &reverb());
    app.save_project_as(rig.0.clone()).expect("first save");
    app.remove_session_marker();
}

/// Every plugin state file's bytes (the names may renumber), sorted.
fn state_files(dir: &Path) -> Vec<Vec<u8>> {
    let mut files: Vec<_> = std::fs::read_dir(dir.join("plugins"))
        .expect("the save wrote plugin states")
        .map(|e| std::fs::read(e.unwrap().path()).unwrap())
        .collect();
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
        },
    )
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
        let rig = Rig::new("open");
        saved_project(&rig);
        let mut app = safe_app(&rig.0);
        assert_eq!(app.save.home.saved(), Some(rig.0.as_path()));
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
        let rig = Rig::new("save");
        saved_project(&rig);
        let before = state_files(&rig.0);
        assert!(!before.is_empty());
        let mut app = safe_app(&rig.0);
        app.save_project(crate::app_state::SaveTier::Manual)
            .expect("saves");
        assert_eq!(state_files(&rig.0), before);
        assert!(app.save.safe_mode && app.title_suffix().contains("safe mode"));
        app.remove_session_marker();
    });
}

#[test]
fn open_clears_safe_mode_and_loads_plugins() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("clear");
        saved_project(&rig);
        let mut app = safe_app(&rig.0);
        app.open_project(rig.0.clone()).expect("opens");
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
        let rig = Rig::new("skip");
        saved_project(&rig);
        let stale = SessionMarker {
            project_dir: rig.0.clone(),
            pid: u32::MAX - 1,
            process_start: 1,
            boot_id: crate::platform::os::boot_id(),
            stage: Stage::Open,
            takes: Vec::new(),
        };
        let sessions = crate::settings::sessions_dir().unwrap();
        stale.write(&sessions).unwrap();
        let before = std::fs::read(stale.path_in(&sessions)).unwrap();
        let mut app = safe_app(&rig.0);
        assert!(app
            .status
            .text()
            .unwrap()
            .to_string()
            .starts_with("Safe mode"));
        assert!(app.save.marker.reopening_from.is_none());
        assert_eq!(std::fs::read(stale.path_in(&sessions)).unwrap(), before);
        app.remove_session_marker();
    });
}

#[cfg(target_os = "linux")]
#[test]
fn the_supervisor_passes_safe_mode_through() {
    let dir = std::env::temp_dir().join(format!("slim_safe_args_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let out = dir.join("args");
    let script = format!("echo \"$@\" > {}", out.display());
    let child_args = args(&["-c", &script, "sh", "--safe-mode", "x"]);
    let code = crate::app_supervisor::run(
        || crate::web_catalog::tools::spawn_inheriting(Path::new("/bin/sh"), &child_args),
        |_| false,
        std::time::Duration::ZERO,
    );
    let seen = std::fs::read_to_string(&out).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(code, 0);
    assert_eq!(seen.trim(), "--safe-mode x");
}
