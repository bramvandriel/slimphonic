//! An effect slot's bypass through a project file: the dry bypass of a
//! plugin without a bypass param, the plugin's own bypass param (whose
//! value also travels inside the plugin's saved state), Master's chain, and
//! a just-opened project with bypassed slots reading as saved.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui;

use crate::audio_backend::fake::FakeBackend;
use crate::clap_host::test_probe_tests::probe_info;
use crate::{AnyPluginInfo, InstrumentKind, SlimphonicApp};

fn empty_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slimphonic_bypass_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn bundled(dir: &str, file: &str) -> AnyPluginInfo {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("plugins")
        .join(dir)
        .join(file);
    let info = crate::clap_host::plugins_in_file(&path)
        .expect("the bundled plugin scans")
        .remove(0);
    AnyPluginInfo::from_arc(Arc::new(info))
}

fn probe() -> AnyPluginInfo {
    AnyPluginInfo::from_arc(Arc::new(probe_info()))
}

fn app_on_fake() -> SlimphonicApp {
    let (backend, _driver) = FakeBackend::new((48_000, 48_000), 0);
    let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
    SlimphonicApp::new(egui::Context::default(), Some(engine), None)
}

fn save_and_reopen(app: &mut SlimphonicApp, dir: &Path, reopened: SlimphonicApp) -> SlimphonicApp {
    app.save_project_as(dir.to_path_buf()).expect("save");
    let mut reopened = reopened;
    reopened.open_project(dir.to_path_buf()).expect("open");
    reopened
}

/// (bypassed, passes dry) per slot of track `idx`.
fn bypass_states(app: &SlimphonicApp, idx: usize) -> Vec<(bool, bool)> {
    app.tracks[idx]
        .track
        .effects
        .snapshot()
        .iter()
        .map(|s| (s.is_bypassed(), s.passes_dry()))
        .collect()
}

/// The probe slot's own bypass param as the plugin itself holds it.
fn plugin_side_bypass(slot: &crate::effects::EffectSlot) -> f32 {
    let index = slot
        .controls
        .iter()
        .position(|c| c.flags().bypass())
        .expect("the probe's bypass param");
    slot.with_clap_main_thread(|main| main.live_param_value(index))
        .flatten()
        .expect("the probe reads its params back")
}

/// A Gate (no bypass param of its own: the slot bypasses dry) comes back
/// bypassed, the Reverb beside it not, and the opened project reads as
/// saved.
#[test]
fn a_dry_bypassed_slot_saves_and_loads() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let idx = app.add_track(InstrumentKind::Bus);
        let chain = app.tracks[idx].track.clone();
        app.add_effect_to_chain(&chain.effects, &bundled("slimphonic_gate", "gate.clap"));
        app.add_effect_to_chain(&chain.effects, &bundled("slimphonic_reverb", "reverb.clap"));
        let gate = chain.effects.snapshot()[0].clone();
        assert!(gate.own_bypass().is_none(), "the Gate has no bypass param");
        gate.toggle_bypass_by_user();
        assert_eq!(bypass_states(&app, idx), [(true, true), (false, false)]);

        let dir = empty_dir("dry");
        let reopened = save_and_reopen(
            &mut app,
            &dir,
            SlimphonicApp::new(egui::Context::default(), None, None),
        );
        assert_eq!(bypass_states(&reopened, 0), [(true, true), (false, false)]);
        assert!(!reopened.has_unsaved_work(), "an opened project is saved");
        let _ = std::fs::remove_dir_all(&dir);
    });
}

/// The test probe declares `IS_BYPASS`: the slot's Bypass is that param,
/// saved both as the slot's `bypassed` flag and inside the probe's own
/// state. Reopened, the two agree (the flag is applied after the state):
/// the slot reads bypassed, the plugin holds the param on, and the plugin
/// is still processed (not dry). An unbypassed probe stays unbypassed.
#[test]
fn an_own_bypass_param_slot_saves_and_loads() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let idx = app.add_track(InstrumentKind::Bus);
        let chain = app.tracks[idx].track.clone();
        app.add_effect_to_chain(&chain.effects, &probe());
        app.add_effect_to_chain(&chain.effects, &probe());
        let on = chain.effects.snapshot()[0].clone();
        assert!(on.own_bypass().is_some());
        on.toggle_bypass_by_user();
        assert_eq!(bypass_states(&app, idx), [(true, false), (false, false)]);

        let dir = empty_dir("own");
        let reopened = save_and_reopen(
            &mut app,
            &dir,
            SlimphonicApp::new(egui::Context::default(), None, None),
        );
        assert_eq!(bypass_states(&reopened, 0), [(true, false), (false, false)]);
        let slots = reopened.tracks[0].track.effects.snapshot();
        assert_eq!(plugin_side_bypass(&slots[0]), 1.0, "the state agrees");
        assert_eq!(plugin_side_bypass(&slots[1]), 0.0);
        assert!(!reopened.has_unsaved_work(), "an opened project is saved");
        let _ = std::fs::remove_dir_all(&dir);
    });
}

/// The saved flag wins over a state that disagrees (a state file another
/// session wrote, or a hand edit): it is applied after the state, so the
/// slot, its control and, at the next delivery, the plugin all read it.
#[test]
fn the_saved_flag_is_applied_after_the_plugin_state() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let idx = app.add_track(InstrumentKind::Bus);
        let chain = app.tracks[idx].track.clone();
        app.add_effect_to_chain(&chain.effects, &probe());
        let dir = empty_dir("flag_after_state");
        app.save_project_as(dir.clone()).expect("save");
        // The state says off; flip only the flag in the file.
        let file = dir.join("project.json");
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(text.matches("\"bypassed\": false").count(), 1, "{text}");
        std::fs::write(
            &file,
            text.replace("\"bypassed\": false", "\"bypassed\": true"),
        )
        .unwrap();

        let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
        reopened.open_project(dir.clone()).expect("open");
        let slot = reopened.tracks[0].track.effects.snapshot()[0].clone();
        assert!(slot.is_bypassed() && !slot.passes_dry());
        // Delivered to the plugin the way a save does it.
        assert!(slot.save_state(None).is_some());
        assert_eq!(plugin_side_bypass(&slot), 1.0, "the plugin got the flag");
        let _ = std::fs::remove_dir_all(&dir);
    });
}

/// Master's chain: a dry-bypassed Gate and a probe bypassing itself both
/// come back bypassed, and the opened project reads as saved.
#[test]
fn master_chain_bypass_saves_and_loads() {
    crate::settings::with_temp_config_home(|| {
        let mut app = app_on_fake();
        let master = app.audio.as_ref().unwrap().master_effects.clone();
        app.add_effect_to_chain(&master, &bundled("slimphonic_gate", "gate.clap"));
        app.add_effect_to_chain(&master, &probe());
        app.add_effect_to_chain(&master, &probe());
        for slot in &master.snapshot()[..2] {
            slot.toggle_bypass_by_user();
        }

        let dir = empty_dir("master");
        let reopened = save_and_reopen(&mut app, &dir, app_on_fake());
        let slots = reopened.audio.as_ref().unwrap().master_effects.snapshot();
        let states: Vec<_> = slots
            .iter()
            .map(|s| (s.is_bypassed(), s.passes_dry()))
            .collect();
        assert_eq!(states, [(true, true), (true, false), (false, false)]);
        assert!(!reopened.has_unsaved_work(), "an opened project is saved");
        let _ = std::fs::remove_dir_all(&dir);
    });
}

/// A plugin with its own bypass parameter is restored by the app undo too.
#[test]
fn undo_of_a_bypass_click_restores_a_slot_with_its_own_bypass_param() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let idx = app.add_track(InstrumentKind::Bus);
        let chain = app.tracks[idx].track.clone();
        app.add_effect_to_chain(&chain.effects, &probe());
        let slot = chain.effects.snapshot()[0].clone();
        assert!(slot.own_bypass().is_some());
        app.app_undo_stack.clear();
        slot.toggle_bypass_by_user();
        app.push_effect_step(crate::app_undo::EffectStep::Bypass(slot.id, false));
        assert!(slot.is_bypassed());
        app.undo();
        assert!(!slot.is_bypassed());
        app.redo();
        assert!(slot.is_bypassed());
    });
}
