use super::*;
use crate::plugin_source::SavedPluginState;
use crate::AnyPluginInfo;
use eframe::egui;

fn empty_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "slimphonic_plugin_state_{name}_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn save_and_reopen(app: &mut SlimphonicApp, dir: &Path) -> SlimphonicApp {
    app.save_project_as(dir.to_path_buf()).expect("save");
    let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
    reopened.open_project(dir.to_path_buf()).expect("open");
    reopened
}

fn encoded(state: Option<SavedPluginState>) -> Option<Vec<u8>> {
    state.map(|state| state.encode())
}

fn instrument_state(app: &SlimphonicApp, idx: usize) -> Option<Vec<u8>> {
    encoded(app.tracks[idx].track.save_instrument_state(None))
}

fn effect_state(app: &SlimphonicApp, idx: usize, slot: usize) -> Option<Vec<u8>> {
    encoded(app.tracks[idx].track.effects.snapshot()[slot].save_state(None))
}

fn first_value(controls: &[effects::EffectControl]) -> f32 {
    controls[0].value.get()
}

/// A CLAP instrument and a CLAP effect come back with their whole
/// state byte for byte; a LADSPA effect, which keeps none, with its
/// parameter values.
#[test]
fn clap_and_ladspa_state_round_trips_through_a_project() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let drumkit = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("plugins/slimphonic_drumkit/drumkit.clap");
        let idx = app.add_track_with_clap_plugin(&drumkit, crate::BUNDLED_DRUMKIT_ID, "Drum Kit");
        let handle = app.tracks[idx].slot.handle().unwrap().clone();
        handle.controls[0].value.set(handle.controls[0].min());
        let gate = crate::clap_host::plugins_in_file(
            &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("plugins/slimphonic_gate/gate.clap"),
        )
        .expect("the bundled Gate scans")
        .remove(0);
        let chain = app.tracks[idx].track.clone();
        app.add_effect_to_chain(&chain.effects, &AnyPluginInfo::from_arc(Arc::new(gate)));
        chain.effects.snapshot()[0]
            .controls
            .iter()
            .find(|c| c.has_name("Threshold"))
            .expect("the Gate's Threshold")
            .value
            .set(-20.0);
        let ladspa = crate::ladspa::scan_plugins()
            .into_iter()
            .find(|p| p.control_count > 0 && p.audio_in_count > 0);
        if let Some(info) = &ladspa {
            app.add_effect_to_chain(
                &chain.effects,
                &AnyPluginInfo::from_arc(Arc::new(info.clone())),
            );
            let slot = &chain.effects.snapshot()[1];
            let control = &slot.controls[0];
            control.value.set((control.min() + control.max()) / 2.0);
        } else {
            eprintln!("no LADSPA effect installed: only the CLAP half is checked");
        }

        let synth_state = instrument_state(&app, idx).expect("the Drum Kit keeps a state");
        let gate_state = effect_state(&app, idx, 0).expect("the Gate keeps a state");
        let ladspa_value = ladspa
            .as_ref()
            .map(|_| first_value(&chain.effects.snapshot()[1].controls));

        let dir = empty_dir("clap_ladspa");
        let reopened = save_and_reopen(&mut app, &dir);
        assert_eq!(instrument_state(&reopened, 0), Some(synth_state));
        assert_eq!(effect_state(&reopened, 0, 0), Some(gate_state));
        let slots = reopened.tracks[0].track.effects.snapshot();
        if let Some(value) = ladspa_value {
            assert_eq!(slots.len(), 2);
            assert!(slots[1].save_state(None).is_none(), "LADSPA keeps no state");
            assert_eq!(first_value(&slots[1].controls), value);
        }
        let msg = reopened.status_message.as_deref().unwrap_or_default();
        assert!(!msg.contains("refused"), "got: {msg:?}");
        std::fs::remove_dir_all(&dir).ok();
    });
}

/// An effect inserted before an automated one moves it up a position;
/// the project stores the target by the position it has at save time,
/// so it comes back on the same plugin, not on the newcomer.
#[test]
fn an_effect_inserted_before_an_automated_one_keeps_the_target_on_it() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let bundled = |dir: &str, file: &str| {
            let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("plugins")
                .join(dir)
                .join(file);
            let info = crate::clap_host::plugins_in_file(&path)
                .expect("the bundled plugin scans")
                .remove(0);
            AnyPluginInfo::from_arc(Arc::new(info))
        };
        let idx = app.add_empty_instrument_track();
        let chain = app.tracks[idx].track.clone();
        app.add_effect_to_chain(&chain.effects, &bundled("slimphonic_reverb", "reverb.clap"));
        let reverb = chain.effects.snapshot()[0].id;
        let auto = app.add_automation_track();
        let target = parameters::ParameterId::PluginParam(
            parameters::ParameterOwner::TrackEffect(app.tracks[idx].id, reverb),
            0,
        );
        assert!(app.tracks[auto].add_automation_target(target));
        app.add_effect_to_chain_at(
            &chain.effects,
            &bundled("slimphonic_gate", "gate.clap"),
            Some(0),
        );

        let dir = empty_dir("insert_before_automated");
        let reopened = save_and_reopen(&mut app, &dir);
        let ridx = reopened
            .tracks
            .iter()
            .position(|t| t.id == app.tracks[idx].id)
            .unwrap();
        let slots = reopened.tracks[ridx].track.effects.snapshot();
        let names: Vec<&str> = slots.iter().map(|s| s.display_name.as_str()).collect();
        assert_eq!(names, ["Gate", "Reverb"]);
        let rauto = reopened
            .tracks
            .iter()
            .position(|t| t.id == app.tracks[auto].id)
            .unwrap();
        assert_eq!(
            reopened.tracks[rauto].automation_targets,
            vec![parameters::ParameterId::PluginParam(
                parameters::ParameterOwner::TrackEffect(reopened.tracks[ridx].id, slots[1].id),
                0,
            )]
        );
        std::fs::remove_dir_all(&dir).ok();
    });
}

/// The same for VST3: Surge XT as the instrument, Surge XT Effects on
/// its chain, each coming back with its component and controller
/// state.
#[test]
#[ignore = "needs Surge XT VST3 installed"]
fn live_surge_xt_vst3_state_round_trips_through_a_project() {
    let plugins = crate::vst3_host::scan_plugins();
    let instrument = plugins
        .iter()
        .find(|p| p.is_instrument && p.name == "Surge XT")
        .cloned();
    let effect = plugins
        .iter()
        .find(|p| p.name == "Surge XT Effects")
        .cloned();
    let (Some(instrument), Some(effect)) = (instrument, effect) else {
        eprintln!("skipping: Surge XT VST3 not installed");
        return;
    };
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let instrument = AnyPluginInfo::from_arc(Arc::new(instrument));
        let idx = app.add_track_with_plugin(&instrument.source(), instrument.name());
        let chain = app.tracks[idx].track.clone();
        app.add_effect_to_chain(&chain.effects, &AnyPluginInfo::from_arc(Arc::new(effect)));
        assert_eq!(chain.effects.snapshot().len(), 1, "Surge XT Effects loaded");

        let synth_state = instrument_state(&app, idx).expect("Surge XT keeps a state");
        let effect_state_before =
            effect_state(&app, idx, 0).expect("Surge XT Effects keeps a state");
        assert!(matches!(
            app.tracks[idx].track.save_instrument_state(None),
            Some(SavedPluginState::Vst3(_))
        ));

        let dir = empty_dir("vst3");
        let reopened = save_and_reopen(&mut app, &dir);
        let ridx = reopened.tracks.len() - 1;
        assert_eq!(instrument_state(&reopened, ridx), Some(synth_state));
        assert_eq!(effect_state(&reopened, ridx, 0), Some(effect_state_before));
        let msg = reopened.status_message.as_deref().unwrap_or_default();
        assert!(!msg.contains("refused"), "got: {msg:?}");
        reopened
            .tracks
            .iter()
            .for_each(|t| t.track.set_instrument(None));
        app.graceful_shutdown_plugins();
        std::fs::remove_dir_all(&dir).ok();
    });
}
