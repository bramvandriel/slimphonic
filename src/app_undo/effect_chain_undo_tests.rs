//! Effect-chain edits as app undo steps: adding (appended or inserted),
//! removing (the plugin rebuilt with its whole state under the same slot
//! id, its bypass, sidechain source and automation targets back) and
//! reordering, on a track's chain and Master's, each one step, plus a
//! deleted track's chain coming back with it.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use eframe::egui;

use crate::audio_backend::fake::FakeBackend;
use crate::clap_host::test_probe_tests::probe_info;
use crate::editor_window::EditorWindow;
use crate::effects::{EffectChain, EffectSlot};
use crate::parameters::{ParameterId, ParameterOwner};
use crate::{AnyPluginInfo, EffectChainId, InstrumentKind, SlimphonicApp};

fn bundled(dir: &str, file: &str) -> AnyPluginInfo {
    let path = crate::plugin_library::bundled_clap(dir, file);
    let info = crate::clap_host::plugins_in_file(&path)
        .expect("the bundled plugin scans")
        .remove(0);
    AnyPluginInfo::from_arc(Arc::new(info))
}

fn gate() -> AnyPluginInfo {
    bundled("slimphonic_gate", "gate.clap")
}

fn reverb() -> AnyPluginInfo {
    bundled("slimphonic_reverb", "reverb.clap")
}

fn delay() -> AnyPluginInfo {
    bundled("slimphonic_delay", "delay.clap")
}

fn probe() -> AnyPluginInfo {
    AnyPluginInfo::from_arc(Arc::new(probe_info()))
}

/// An app with one Bus track and nothing on the undo stacks.
fn app_with_bus() -> (SlimphonicApp, usize) {
    let mut app = SlimphonicApp::for_test();
    let idx = app.add_track(InstrumentKind::Bus);
    app.undo.undo_stack.clear();
    (app, idx)
}

fn app_on_fake() -> (SlimphonicApp, crate::audio_backend::fake::FakeDriver) {
    let (backend, driver) = FakeBackend::new((48_000, 48_000));
    let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
    (
        SlimphonicApp::new(egui::Context::default(), Some(engine), None),
        driver,
    )
}

fn names(chain: &EffectChain) -> Vec<String> {
    chain
        .snapshot()
        .iter()
        .map(|s| s.display_name.clone())
        .collect()
}

fn ids(chain: &EffectChain) -> Vec<u64> {
    chain.snapshot().iter().map(|s| s.id).collect()
}

fn state_bytes(slot: &EffectSlot) -> Vec<u8> {
    slot.save_state(None)
        .expect("the plugin keeps a state")
        .encode()
}

fn control<'a>(slot: &'a EffectSlot, name: &str) -> &'a crate::effects::EffectControl {
    slot.controls
        .iter()
        .find(|c| c.has_name(name))
        .unwrap_or_else(|| panic!("no control {name}"))
}

/// An add is one step, appended or inserted; undo takes the new slot out
/// and leaves the others the same instances, redo brings it back at its
/// position under the same id with its parameters as they were. A plugin
/// that fails to load leaves no step.
#[test]
fn adding_an_effect_is_one_undo_step() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, idx) = app_with_bus();
        let track = app.tracks[idx].track.clone();
        let chain = &track.effects;
        app.add_effect_to_chain(chain, &gate());
        assert_eq!(app.undo.undo_stack.len(), 1);
        app.add_effect_to_chain(chain, &reverb());
        let kept = chain.snapshot();

        app.add_effect_to_chain_at(chain, &delay(), Some(1));
        assert_eq!(app.undo.undo_stack.len(), 3, "one step per add");
        assert_eq!(names(chain), ["Gate", "Delay", "Reverb"]);
        let added = chain.snapshot()[1].clone();
        // Sync is stepped: a whole step.
        let set_to = ((added.controls[0].min() * 2.0 + added.controls[0].max()) / 3.0).round();
        added.controls[0].value.set(set_to);

        app.undo();
        assert_eq!(names(chain), ["Gate", "Reverb"]);
        let now = chain.snapshot();
        assert!(Arc::ptr_eq(&now[0], &kept[0]) && Arc::ptr_eq(&now[1], &kept[1]));

        app.redo();
        assert_eq!(names(chain), ["Gate", "Delay", "Reverb"]);
        let back = chain.snapshot()[1].clone();
        assert_eq!(back.id, added.id, "the same slot id");
        assert!(!Arc::ptr_eq(&back, &added), "a rebuilt plugin");
        assert_eq!(back.controls[0].value.get(), set_to);
        assert_eq!(app.undo.undo_stack.len(), 3);

        app.undo();
        app.undo();
        app.undo();
        assert!(chain.snapshot().is_empty());

        let mut broken = probe_info();
        broken.path = "/nowhere/missing.clap".into();
        app.add_effect_to_chain(chain, &AnyPluginInfo::from_arc(Arc::new(broken)));
        assert!(chain.snapshot().is_empty());
        assert!(
            app.undo.undo_stack.is_empty(),
            "a failed load leaves no step"
        );
        assert_eq!(app.undo.redo_stack.len(), 3, "nor clears the redo stack");
    });
}

/// A remove is one step. Undo rebuilds the plugin at its position under
/// the same slot id with its whole state byte for byte, its (dry) bypass,
/// its sidechain source and the Automation track's target on it, which
/// stayed through the removal reading "removed"; its editor window key opens it. Redo removes
/// it again, and a second undo still brings it back whole.
#[test]
fn removing_an_effect_undoes_with_its_whole_state() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, idx) = app_with_bus();
        let source = app.add_track(InstrumentKind::Bus);
        let source_id = app.tracks[source].id;
        let track_id = app.tracks[idx].id;
        let track = app.tracks[idx].track.clone();
        let chain = &track.effects;
        app.add_effect_to_chain(chain, &reverb());
        app.add_effect_to_chain(chain, &gate());
        app.add_effect_to_chain(chain, &delay());
        let removed = chain.snapshot()[1].clone();
        control(&removed, "Threshold").value.set(-20.0);
        removed.toggle_bypass_by_user();
        removed.set_live(crate::effects::SlotInput::Sidechain, Some(source_id));
        let bytes = state_bytes(&removed);
        let auto = app.add_automation_track();
        let target = ParameterId::PluginParam(ParameterOwner::TrackEffect(track_id, removed.id), 0);
        assert!(app.add_automation_target(auto, target));
        let steps = app.undo.undo_stack.len();

        app.remove_effect(EffectChainId::Track(track_id), removed.id);
        assert_eq!(app.undo.undo_stack.len(), steps + 1, "one step");
        assert_eq!(names(chain), ["Reverb", "Delay"]);
        assert_eq!(app.tracks[auto].automation_targets.len(), 1, "it stays");
        assert!(app.tracks[auto].live_targets().next().is_none());
        // Only the removed slot's state rides on the checkpoint.
        let checkpoint = app.undo.undo_stack.last().unwrap();
        let stashed: Vec<_> = checkpoint
            .tracks
            .iter()
            .find(|t| t.id == track_id)
            .unwrap()
            .chains[0]
            .slots
            .iter()
            .map(|e| e.removed.is_some())
            .collect();
        assert_eq!(stashed, [false, true, false]);

        for round in 0..2 {
            app.undo();
            assert_eq!(names(chain), ["Reverb", "Gate", "Delay"], "round {round}");
            let back = chain.snapshot()[1].clone();
            assert_eq!(back.id, removed.id);
            assert_eq!(state_bytes(&back), bytes, "the state byte for byte");
            assert_eq!(control(&back, "Threshold").value.get(), -20.0);
            assert!(back.is_bypassed() && back.passes_dry());
            assert_eq!(back.sidechain_source(), Some(source_id));
            assert!(app.tracks[auto].live_targets().eq([target]));
            app.open_editor(EditorWindow::Effect(removed.id));
            assert_eq!(
                app.open_editor_window(),
                Some(EditorWindow::Effect(removed.id))
            );
            assert!(back.show_editor.load(Ordering::Relaxed));

            app.redo();
            assert_eq!(names(chain), ["Reverb", "Delay"]);
            assert_eq!(app.tracks[auto].live_targets().count(), 0);
            assert!(app.open_editor_window().is_none(), "its editor closed");
        }
    });
}

/// A probe bypassing itself (its `IS_BYPASS` param, also inside its
/// state) is removed and brought back by undo still bypassed, plugin side
/// too, and still processed.
#[test]
fn a_removed_self_bypassed_slot_comes_back_bypassed() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, idx) = app_with_bus();
        let track_id = app.tracks[idx].id;
        let track = app.tracks[idx].track.clone();
        app.add_effect_to_chain(&track.effects, &probe());
        let slot = track.effects.snapshot()[0].clone();
        slot.toggle_bypass_by_user();
        app.remove_effect(EffectChainId::Track(track_id), slot.id);
        assert!(track.effects.snapshot().is_empty());

        app.undo();
        let back = track.effects.snapshot()[0].clone();
        assert_eq!(back.id, slot.id);
        assert!(back.is_bypassed() && !back.passes_dry());
        let index = back
            .controls
            .iter()
            .position(|c| c.flags().bypass())
            .unwrap();
        let plugin_side = back
            .with_clap_main_thread(|main| main.live_param_value(index))
            .flatten();
        assert_eq!(plugin_side, Some(1.0));
    });
}

/// A reorder is one step back to the order it started from; undo and redo
/// only reorder, every slot the same instance.
#[test]
fn a_reorder_is_one_undo_step() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, idx) = app_with_bus();
        let track_id = app.tracks[idx].id;
        let track = app.tracks[idx].track.clone();
        let chain = &track.effects;
        for plugin in [gate(), reverb(), delay()] {
            app.add_effect_to_chain(chain, &plugin);
        }
        let slots = chain.snapshot();
        let before = ids(chain);
        let steps = app.undo.undo_stack.len();
        // The drag's live reflow, then its end.
        chain.edit(|s| {
            let moved = s.remove(0);
            s.insert(2, moved);
        });
        app.effect_chain_reordered(EffectChainId::Track(track_id), &before);
        assert_eq!(app.undo.undo_stack.len(), steps + 1);
        assert_eq!(names(chain), ["Reverb", "Delay", "Gate"]);

        app.undo();
        assert_eq!(ids(chain), before);
        assert!(chain
            .snapshot()
            .iter()
            .zip(&slots)
            .all(|(a, b)| Arc::ptr_eq(a, b)));
        app.redo();
        assert_eq!(names(chain), ["Reverb", "Delay", "Gate"]);
        assert!(chain
            .snapshot()
            .iter()
            .all(|a| slots.iter().any(|b| Arc::ptr_eq(a, b))));
    });
}

/// Master's chain: add, remove and reorder, one step each, undone and
/// redone in turn.
#[test]
fn master_chain_edits_undo_and_redo() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, driver) = app_on_fake();
        let master = app.audio.as_ref().unwrap().master_effects.clone();
        app.add_effect_to_chain(&master, &gate());
        app.add_effect_to_chain(&master, &reverb());
        assert_eq!(app.undo.undo_stack.len(), 2);
        let gate_slot = master.snapshot()[0].clone();
        control(&gate_slot, "Threshold").value.set(-30.0);
        // The callback delivers it, as it would long before any edit.
        assert!(driver.pump(256));
        let target = ParameterId::PluginParam(ParameterOwner::MasterEffect(gate_slot.id), 0);
        let auto = app.add_automation_track();
        assert!(app.add_automation_target(auto, target));
        let steps = app.undo.undo_stack.len();

        let before = ids(&master);
        master.edit(|s| s.swap(0, 1));
        app.effect_chain_reordered(EffectChainId::Master, &before);
        app.remove_effect(EffectChainId::Master, gate_slot.id);
        assert_eq!(app.undo.undo_stack.len(), steps + 2);
        assert_eq!(names(&master), ["Reverb"]);
        assert_eq!(app.tracks[auto].live_targets().count(), 0);

        app.undo();
        assert_eq!(names(&master), ["Reverb", "Gate"]);
        let back = master.snapshot()[1].clone();
        assert_eq!(back.id, gate_slot.id);
        assert_eq!(control(&back, "Threshold").value.get(), -30.0);
        assert!(app.tracks[auto].live_targets().eq([target]));
        app.undo();
        assert_eq!(names(&master), ["Gate", "Reverb"]);
        assert!(Arc::ptr_eq(&master.snapshot()[0], &back), "only reordered");
        app.redo();
        app.redo();
        assert_eq!(names(&master), ["Reverb"]);
        while !app.undo.undo_stack.is_empty() {
            app.undo();
        }
        assert!(master.snapshot().is_empty(), "both adds undone");
    });
}

/// Undoing a track's deletion brings its effect chain back: the same
/// slot ids, each plugin with its whole state.
#[test]
fn undoing_a_track_deletion_brings_its_effects_back() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, idx) = app_with_bus();
        let track = app.tracks[idx].track.clone();
        app.add_effect_to_chain(&track.effects, &gate());
        app.add_effect_to_chain(&track.effects, &reverb());
        let slots = track.effects.snapshot();
        control(&slots[0], "Threshold").value.set(-25.0);
        slots[1].toggle_bypass_by_user();
        let bytes: Vec<_> = slots.iter().map(|s| state_bytes(s)).collect();
        app.remove_track(idx);
        assert!(app.tracks.is_empty());

        app.undo();
        let back = app.tracks[0].track.effects.snapshot();
        assert_eq!(
            back.iter().map(|s| s.id).collect::<Vec<_>>(),
            slots.iter().map(|s| s.id).collect::<Vec<_>>()
        );
        let back_bytes: Vec<_> = back.iter().map(|s| state_bytes(s)).collect();
        assert_eq!(back_bytes, bytes);
        assert!(!back[0].is_bypassed() && back[1].is_bypassed());
    });
}

/// The plugin vanished between the removal and the undo (uninstalled, a
/// project moved): the slot still comes back, under its id, bypass and
/// connections, as a pass-through that keeps the state it had, and the
/// state survives another remove and undo.
#[test]
fn an_undone_removal_whose_plugin_vanished_comes_back_as_a_missing_slot() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, idx) = app_with_bus();
        let track_id = app.tracks[idx].id;
        let track = app.tracks[idx].track.clone();
        let chain = &track.effects;
        app.add_effect_to_chain(chain, &reverb());
        app.add_effect_to_chain(chain, &gate());
        let removed = chain.snapshot()[1].clone();
        control(&removed, "Threshold").value.set(-20.0);
        removed.toggle_bypass_by_user();
        let bytes = state_bytes(&removed);

        app.remove_effect(EffectChainId::Track(track_id), removed.id);
        // The plugin is gone by the time of the undo.
        let entry = app
            .undo
            .undo_stack
            .last_mut()
            .unwrap()
            .chain_mut(EffectChainId::Track(track_id))
            .unwrap()
            .iter_mut()
            .find(|e| e.id == removed.id)
            .unwrap();
        entry.source = crate::plugin_source::PluginSource::clap(
            std::path::Path::new("/nonexistent/Gate.clap"),
            "gone.gate",
        );

        for round in 0..2 {
            app.undo();
            assert_eq!(names(chain), ["Reverb", "Gate"], "round {round}");
            let back = chain.snapshot()[1].clone();
            assert_eq!(back.id, removed.id);
            let missing = back.missing.as_ref().expect("a missing slot");
            assert!(back.controls.is_empty() && back.is_bypassed());
            assert_eq!(
                missing.saved.state.as_ref().map(|s| s.encode()),
                Some(bytes.clone()),
                "the state kept byte for byte"
            );
            assert!(missing
                .saved
                .params
                .iter()
                .any(|(name, value)| name == "Threshold" && *value == -20.0));
            app.redo();
            assert_eq!(names(chain), ["Reverb"]);
        }
    });
}

/// The same for an instrument: the checkpoint's plugin cannot load, the
/// track keeps a silent placeholder with the checkpoint's parameters and
/// state, and a placeholder that was there at the checkpoint comes back as
/// is.
#[test]
fn an_undone_instrument_change_whose_plugin_vanished_comes_back_as_a_missing_slot() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::for_test();
        let idx = app.add_track(InstrumentKind::Sampler);
        let id = app.tracks[idx].id;
        app.push_app_undo();
        app.stash_outgoing_instrument_state(idx);
        app.tracks[idx].track.set_instrument(None);
        app.tracks[idx].slot = crate::InstrumentSlot::Empty;
        let snapshot = app.undo.undo_stack.last_mut().unwrap();
        let entry = snapshot.tracks.iter_mut().find(|t| t.id == id).unwrap();
        let super::SlotSnap::Plugin { source, .. } = &mut entry.slot else {
            panic!("the checkpoint holds the Sampler");
        };
        *source = crate::plugin_source::PluginSource::clap(
            std::path::Path::new("/nonexistent/Sampler.clap"),
            "gone.sampler",
        );

        app.undo();
        let crate::InstrumentSlot::Missing { plugin, .. } = &app.tracks[idx].slot else {
            panic!("the placeholder");
        };
        assert!(plugin.saved.state.is_some(), "the checkpoint's state kept");
        assert!(!plugin.saved.params.is_empty());
        app.redo();
        assert!(matches!(app.tracks[idx].slot, crate::InstrumentSlot::Empty));
        app.undo();
        assert!(matches!(
            app.tracks[idx].slot,
            crate::InstrumentSlot::Missing { .. }
        ));
        // A placeholder survives a checkpoint taken while it is there.
        app.push_app_undo();
        app.tracks[idx].slot = crate::InstrumentSlot::Empty;
        app.undo();
        assert!(matches!(
            app.tracks[idx].slot,
            crate::InstrumentSlot::Missing { .. }
        ));
    });
}

#[test]
fn undo_restores_the_chosen_pick() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, idx) = app_with_bus();
        let source = app.add_track(InstrumentKind::Bus);
        let source_id = app.tracks[source].id;
        let track = app.tracks[idx].track.clone();
        app.add_effect_to_chain(&track.effects, &gate());
        let slot = track.effects.snapshot()[0].clone();
        slot.set_source(crate::effects::SlotInput::Sidechain, Some(source_id));
        app.stage_routes();
        app.remove_effect(EffectChainId::Track(app.tracks[idx].id), slot.id);
        assert!(track.effects.snapshot().is_empty());
        app.undo();
        let back = track.effects.snapshot()[0].clone();
        assert_eq!(
            back.chosen(crate::effects::SlotInput::Sidechain),
            Some(source_id)
        );
        app.stage_routes();
        assert_eq!(back.sidechain_source(), Some(source_id));
        app.graceful_shutdown_plugins();
    });
}

/// An open and an undo of a removal build the same slot (`load_restored_effect`): the saved
/// values over the state, a placeholder for a plugin that is gone or held back by safe mode.
#[test]
fn an_open_and_an_undo_load_the_same_effect_slot() {
    use crate::plugin_source::SavedPluginState;
    // (case, plugin gone, safe mode, state refused, saved Threshold; the state holds -20)
    let cases = [
        ("works", false, false, false, -20.0),
        ("values differ from state", false, false, false, -30.0),
        ("refused state", false, false, true, -30.0),
        ("missing plugin", true, false, false, -20.0),
        ("safe mode", false, true, false, -20.0),
    ];
    for (case, gone, safe_mode, refused, saved) in cases {
        let expected = (!gone && !safe_mode).then_some(saved);
        crate::settings::with_temp_config_home(|| {
            let (mut app, idx) = app_with_bus();
            let (track_id, track) = (app.tracks[idx].id, app.tracks[idx].track.clone());
            let other = app.add_track(InstrumentKind::Bus);
            let other = app.tracks[other].track.clone();
            app.add_effect_to_chain(&track.effects, &gate());
            let slot = track.effects.snapshot()[0].clone();
            control(&slot, "Threshold").value.set(-20.0);
            slot.toggle_bypass_by_user();
            app.apply_keep_on_one_core_pick(slot.source.key(), true);
            app.remove_effect(EffectChainId::Track(track_id), slot.id);
            let entry = app
                .undo
                .undo_stack
                .last_mut()
                .unwrap()
                .chain_mut(EffectChainId::Track(track_id))
                .unwrap()
                .iter_mut()
                .find(|e| e.id == slot.id)
                .unwrap();
            if gone {
                entry.source = crate::plugin_source::PluginSource::clap(
                    std::path::Path::new("/nonexistent/Gate.clap"),
                    "gone.gate",
                );
            }
            let removed = entry.removed.as_mut().unwrap();
            if refused {
                removed.state = Some(SavedPluginState::Clap(b"not a gate state".to_vec()));
            }
            removed.params = vec![("Threshold".into(), saved)];
            let (params, state) = (removed.params.clone(), removed.state.clone());
            let source = entry.source.clone();
            app.save.safe_mode = safe_mode;

            app.undo();
            let undone = track.effects.snapshot()[0].clone();
            // A kept plugin's track is on the caller before the slot is published.
            assert_eq!(track.process_on_caller(), expected.is_some(), "{case}");

            let rig = test_tmp::TestDir::new("same_effect_slot");
            rig.file("gate.state", state.unwrap().encode());
            let data = crate::project::EffectSlotData {
                id: Some(slot.id),
                plugin: crate::project::PluginData {
                    source: crate::app_project_io::source_to_data(&source),
                    display_name: "Gate".into(),
                    params,
                    state_path: Some("gate.state".into()),
                },
                bypassed: true,
                sidechain_source_track_id: None,
                midi_source_track_id: None,
                follows_reference: None,
            };
            let mut warnings = crate::load_safety::LoadWarnings::default();
            let opened = app
                .load_effect_onto_chain(&other.effects, &data, slot.id, rig.path(), &mut warnings)
                .unwrap();

            let seen = |s: &EffectSlot| {
                let threshold = s.controls.iter().find(|c| c.has_name("Threshold"));
                (
                    s.id,
                    s.is_bypassed(),
                    s.missing.as_ref().map(|m| m.reason.describe()),
                    threshold.map(|c| c.value.get()),
                )
            };
            // An open writes the saved values over the state, an undo only when it is refused.
            let (u, o) = (seen(&undone), seen(&opened));
            assert_eq!((u.0, u.1, &u.2), (o.0, o.1, &o.2), "{case}");
            assert_eq!(o.3, expected, "{case}");
            assert_eq!(
                u.3,
                expected.map(|v| if refused { v } else { -20.0 }),
                "{case}"
            );
            let refusals = warnings
                .into_list()
                .iter()
                .filter(|w| w.contains("refused"))
                .count();
            assert_eq!(refusals, usize::from(refused), "{case}");
            app.graceful_shutdown_plugins();
        });
    }
}
