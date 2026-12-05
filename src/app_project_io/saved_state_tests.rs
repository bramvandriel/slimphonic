//! A plugin state file a project names but cannot give back is one load warning.

use super::*;
use crate::AnyPluginInfo;
use eframe::egui;
use test_tmp::TestDir;

fn clap_source() -> PluginSource {
    PluginSource::Clap {
        path: PathBuf::from("x.clap"),
        plugin_id: "x".to_string(),
    }
}

fn read(
    dir: &Path,
    source: &PluginSource,
    state_path: Option<&str>,
) -> (Option<SavedPluginState>, Option<String>) {
    let mut warnings = LoadWarnings::default();
    let state = read_saved_state(dir, source, state_path, "track 3: Surge XT", &mut warnings);
    (state, warnings.into_status_message("load"))
}

fn state_files(dir: &Path) -> Vec<PathBuf> {
    crate::project::pieces::state_files_in(dir)
        .into_iter()
        .map(|f| dir.join(f))
        .collect()
}

fn reopen(app: &mut SlimphonicApp, dir: &TestDir, delete_states: bool) -> SlimphonicApp {
    app.save_project_as(dir.to_path_buf(), None).expect("save");
    if delete_states {
        for file in state_files(dir.path()) {
            std::fs::remove_file(file).unwrap();
        }
    }
    let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
    reopened.open_project(dir.to_path_buf()).expect("open");
    reopened
}

#[test]
fn a_missing_plugin_state_file_is_reported_and_the_plugin_loads_its_parameters() {
    crate::settings::with_temp_config_home(|| {
        let dir = TestDir::new("instrument");
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let drumkit = crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap");
        app.add_track_with_clap_plugin(&drumkit, crate::BUNDLED_DRUMKIT_ID, "Drum Kit");
        let reopened = reopen(&mut app, &dir, true);
        let msg = reopened.status.text().unwrap_or_default();
        assert!(msg.contains("saved state file"), "got: {msg:?}");
        assert!(msg.contains("track 1: Drum Kit"), "got: {msg:?}");
        assert!(
            reopened.tracks[0].slot.handle().is_some(),
            "the plugin loads"
        );
    });
}

#[test]
fn a_missing_effect_state_file_is_reported() {
    crate::settings::with_temp_config_home(|| {
        let dir = TestDir::new("effect");
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let idx = app.add_empty_instrument_track();
        let gate = crate::clap_host::plugins_in_file(&crate::plugin_library::bundled_clap(
            "slimphonic_gate",
            "gate.clap",
        ))
        .expect("the bundled Gate scans")
        .remove(0);
        let chain = app.tracks[idx].track.clone();
        app.add_effect_to_chain(&chain.effects, &AnyPluginInfo::from_arc(Arc::new(gate)));
        let reopened = reopen(&mut app, &dir, true);
        let msg = reopened.status.text().unwrap_or_default();
        assert!(msg.contains("saved state file"), "got: {msg:?}");
        assert!(msg.contains("effect "), "got: {msg:?}");
        assert_eq!(reopened.tracks[0].track.effects.snapshot().len(), 1);
    });
}

#[test]
fn a_corrupt_vst3_state_file_is_reported() {
    let dir = TestDir::new("vst3");
    std::fs::write(dir.join("s.vst3state"), b"garbage").unwrap();
    let source = PluginSource::Vst3 {
        so_path: PathBuf::from("x.vst3"),
        class_id: [0; 16],
    };
    let (state, msg) = read(dir.path(), &source, Some("s.vst3state"));
    assert!(state.is_none());
    let msg = msg.expect("a warning");
    assert!(
        msg.contains("track 3: Surge XT's saved state file"),
        "got: {msg:?}"
    );
}

#[test]
fn a_plugin_without_a_state_path_loads_silently() {
    let dir = TestDir::new("no_path");
    let (state, msg) = read(dir.path(), &clap_source(), None);
    assert!(state.is_none());
    assert!(msg.is_none(), "got: {msg:?}");
}

#[test]
fn a_readable_plugin_state_file_loads_silently() {
    let dir = TestDir::new("readable");
    std::fs::write(dir.join("s.clapstate"), b"bytes").unwrap();
    let (state, msg) = read(dir.path(), &clap_source(), Some("s.clapstate"));
    assert!(state.is_some());
    assert!(msg.is_none(), "got: {msg:?}");
}
