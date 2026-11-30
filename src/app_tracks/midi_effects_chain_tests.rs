//! A track's MIDI effects chain in the session: the same chain and slot
//! types as the audio chain, so loading, saving and reopening, undo,
//! missing plugins, restarts, parameter polling, automation, the freeze
//! digest and the unsaved-changes hash all reach it; its slots are loaded
//! in the MIDI role and take no sidechain or MIDI source.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use eframe::egui;

use crate::app_project_io::missing_plugin_tests::{json, point_plugins_at, state_files, Scratch};
use crate::audio::TapPoint;
use crate::clap_host::test_probe_tests::probe_info;
use crate::effects::{EffectChain, EffectRole, EffectSlot, SlotInput};
use crate::parameters::{ParameterId, ParameterOwner};
use crate::plugin_source::PluginSource;
use crate::{AnyPluginInfo, EffectChainId, InstrumentKind, RouteTarget, SlimphonicApp};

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

fn delay() -> AnyPluginInfo {
    bundled("slimphonic_delay", "delay.clap")
}

fn probe() -> AnyPluginInfo {
    AnyPluginInfo::from_arc(Arc::new(probe_info()))
}

/// An app with one Bus track and nothing on the undo stacks; the track's id.
fn app_with_bus() -> (SlimphonicApp, u64) {
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    let idx = app.add_track(InstrumentKind::Bus);
    app.undo.undo_stack.clear();
    let id = app.tracks[idx].id;
    (app, id)
}

fn handle(app: &SlimphonicApp, track_id: u64) -> Arc<crate::audio::TrackHandle> {
    app.tracks
        .iter()
        .find(|t| t.id == track_id)
        .expect("the track")
        .track
        .clone()
}

fn names(chain: &EffectChain) -> Vec<String> {
    chain
        .snapshot()
        .iter()
        .map(|s| s.display_name.clone())
        .collect()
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

/// A fake CLAP effect slot, for a test that needs the plugin's own counters.
fn fake_slot(state: Arc<crate::clap_host::fake_plugin::FakeState>) -> Arc<EffectSlot> {
    let (processor, controls) = crate::clap_host::fake_plugin::fake_effect(state, "Fake");
    EffectSlot::new(
        "Fake".to_string(),
        PluginSource::Clap {
            path: "/nowhere/fake.clap".into(),
            plugin_id: "com.slimphonic.fake".to_string(),
        },
        controls,
        processor,
        None,
    )
}

/// A Gate on the MIDI chain, with a parameter moved and the chain switched
/// off, comes back from the file with the same state bytes, the value and
/// the switch, the audio chain still empty; the file without the field at
/// all opens with an empty MIDI chain that is on.
#[test]
fn a_midi_chain_slot_and_its_plugin_state_survive_save_and_reopen_and_a_file_without_the_field_loads_an_empty_chain(
) {
    crate::settings::with_temp_config_home(|| {
        let (first, second) = (Scratch::new("midi_chain_a"), Scratch::new("midi_chain_b"));
        let (mut app, track_id) = app_with_bus();
        let track = handle(&app, track_id);
        app.add_effect_to_chain(&track.midi_effects, &gate());
        let slot = track.midi_effects.snapshot()[0].clone();
        control(&slot, "Threshold").value.set(-20.0);
        track.midi_effects.set_enabled(false);
        let bytes = state_bytes(&slot);
        app.save_project_as(first.path().to_path_buf())
            .expect("save");

        let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
        reopened
            .open_project(first.path().to_path_buf())
            .expect("open");
        let track = reopened.tracks[0].track.clone();
        assert_eq!(names(&track.midi_effects), ["Gate"]);
        assert!(track.effects.snapshot().is_empty(), "the audio chain");
        assert!(!track.midi_effects.is_enabled());
        let back = track.midi_effects.snapshot()[0].clone();
        assert_eq!(state_bytes(&back), bytes);
        assert_eq!(control(&back, "Threshold").value.get(), -20.0);

        // Written once, empty or not, by no other key.
        let mut file = json(first.path());
        let saved = &mut file["tracks"][0];
        assert_eq!(saved["midi_effects"].as_array().map(Vec::len), Some(1));
        assert_eq!(saved["midi_effects_off"], true);
        let saved = saved.as_object_mut().unwrap();
        saved.remove("midi_effects");
        saved.remove("midi_effects_off");
        std::fs::create_dir_all(second.path()).unwrap();
        std::fs::write(
            second.path().join("project.json"),
            serde_json::to_vec_pretty(&file).unwrap(),
        )
        .unwrap();
        let mut without = SlimphonicApp::new(egui::Context::default(), None, None);
        without
            .open_project(second.path().to_path_buf())
            .expect("a project without the field opens");
        let track = &without.tracks[0].track;
        assert!(track.midi_effects.snapshot().is_empty());
        assert!(track.midi_effects.is_enabled());
    });
}

/// Adding, removing and reordering on the MIDI chain are one step each;
/// undo and redo bring a removed slot back under its id with its whole
/// state, and the audio chain's slot stays the same instance throughout.
#[test]
fn adding_removing_and_reordering_a_midi_chain_slot_each_undo_and_redo_with_the_audio_chain_untouched(
) {
    crate::settings::with_temp_config_home(|| {
        let (mut app, track_id) = app_with_bus();
        let track = handle(&app, track_id);
        let chain = &track.midi_effects;
        app.add_effect_to_chain(&track.effects, &delay());
        let audio_slot = track.effects.snapshot()[0].clone();
        let steps = app.undo.undo_stack.len();

        app.add_effect_to_chain(chain, &gate());
        app.add_effect_to_chain(chain, &delay());
        assert_eq!(app.undo.undo_stack.len(), steps + 2, "one step per add");
        assert_eq!(names(chain), ["Gate", "Delay"]);
        app.undo();
        assert_eq!(names(chain), ["Gate"]);
        app.redo();
        assert_eq!(names(chain), ["Gate", "Delay"]);

        let before: Vec<u64> = chain.snapshot().iter().map(|s| s.id).collect();
        chain.edit(|s| s.swap(0, 1));
        app.effect_chain_reordered(EffectChainId::TrackMidi(track_id), &before);
        assert_eq!(names(chain), ["Delay", "Gate"]);
        app.undo();
        assert_eq!(names(chain), ["Gate", "Delay"]);
        app.redo();
        assert_eq!(names(chain), ["Delay", "Gate"]);

        let removed = chain.snapshot()[1].clone();
        control(&removed, "Threshold").value.set(-30.0);
        let bytes = state_bytes(&removed);
        app.remove_effect(EffectChainId::TrackMidi(track_id), removed.id);
        assert_eq!(names(chain), ["Delay"]);
        for round in 0..2 {
            app.undo();
            assert_eq!(names(chain), ["Delay", "Gate"], "round {round}");
            let back = chain.snapshot()[1].clone();
            assert_eq!(back.id, removed.id, "the same slot id");
            assert_eq!(state_bytes(&back), bytes, "the whole state");
            app.redo();
            assert_eq!(names(chain), ["Delay"]);
        }

        let audio_now = track.effects.snapshot();
        assert_eq!(audio_now.len(), 1);
        assert!(Arc::ptr_eq(&audio_now[0], &audio_slot), "the audio chain");
    });
}

/// A plugin the MIDI chain names that no longer loads stays on that chain
/// as a placeholder and is saved back with the same state.
#[test]
fn an_unknown_plugin_on_the_midi_chain_loads_as_a_kept_placeholder_and_saves_the_same_state_back() {
    crate::settings::with_temp_config_home(|| {
        let (first, second) = (
            Scratch::new("midi_missing_a"),
            Scratch::new("midi_missing_b"),
        );
        let (mut app, track_id) = app_with_bus();
        let track = handle(&app, track_id);
        app.add_effect_to_chain(&track.midi_effects, &probe());
        app.save_project_as(first.path().to_path_buf())
            .expect("save");
        let before = state_files(first.path());
        assert_eq!(before.len(), 1, "the probe keeps a state");
        point_plugins_at(first.path(), "unknown.plugin.id", None);

        let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
        reopened
            .open_project(first.path().to_path_buf())
            .expect("open");
        let track = reopened.tracks[0].track.clone();
        assert!(track.effects.snapshot().is_empty());
        let slots = track.midi_effects.snapshot();
        assert_eq!(slots.len(), 1);
        assert!(slots[0].missing.is_some(), "kept as a placeholder");

        reopened
            .save_project_as(second.path().to_path_buf())
            .expect("save again");
        assert_eq!(state_files(second.path()), before, "the state bytes");
        assert_eq!(
            json(second.path())["tracks"][0]["midi_effects"][0]["plugin"]["source"]["plugin_id"],
            "unknown.plugin.id"
        );
    });
}

/// A MIDI-chain slot's parameter is polled, listed and resolvable as an
/// automation target; the target and a controller link on it come back
/// from the file aimed at the same slot, saved as the MIDI chain's.
#[test]
fn a_midi_chain_slots_parameter_is_polled_automatable_and_its_target_survives_save_and_reopen() {
    crate::settings::with_temp_config_home(|| {
        let dir = Scratch::new("midi_target");
        let (mut app, track_id) = app_with_bus();
        let track = handle(&app, track_id);
        app.add_effect_to_chain(&track.effects, &delay());
        app.add_effect_to_chain(&track.midi_effects, &gate());
        let slot = track.midi_effects.snapshot()[0].clone();
        let target = ParameterId::PluginParam(ParameterOwner::TrackEffect(track_id, slot.id), 0);

        assert!(app
            .param_poll_targets()
            .iter()
            .any(|t| matches!(&t.owner, super::ParamPollOwner::TrackEffect { slot: s, .. } if s.id == slot.id)));
        assert!(crate::parameters::list_parameters(&app.tracks, None)
            .iter()
            .any(|p| p.id == target));
        let control = crate::parameters::control_of(&app.tracks, None, target).expect("resolves");
        assert!(Arc::ptr_eq(&control.value, &slot.controls[0].value));

        let auto = app.add_automation_track();
        assert!(app.tracks[auto].add_automation_target(target));
        app.resolve_targets();
        app.add_link(crate::midi_links::ControllerLink {
            device: crate::midi::DeviceId::new("pad".to_string()),
            channel: 0,
            cc: 7,
            target,
            mode: crate::midi_links::LinkMode::Absolute,
            mode_overridden: false,
            saved: None,
            redetect_after_ns: None,
            active: true,
        });
        app.save_project_as(dir.path().to_path_buf()).expect("save");
        let saved = json(dir.path());
        // A MIDI-chain slot is named by its id like an audio slot: ids are unique per track.
        let saved_target = &saved["tracks"][1]["automation_targets"][0]["target"];
        assert_eq!(saved_target["owner_kind"], "TrackEffect");
        assert_eq!(saved_target["slot_id"], slot.id);

        let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
        reopened
            .open_project(dir.path().to_path_buf())
            .expect("open");
        let track = &reopened.tracks[0];
        let slot = track.track.midi_effects.snapshot()[0].clone();
        let expected = ParameterId::PluginParam(ParameterOwner::TrackEffect(track.id, slot.id), 0);
        assert_eq!(reopened.tracks[1].automation_targets, [expected]);
        assert_eq!(
            reopened.links.iter().map(|l| l.target).collect::<Vec<_>>(),
            [expected]
        );
    });
}

/// The Automation targets dialog's tree lists a MIDI-chain slot's parameters like an audio
/// slot's, under its track's name and its plugin's (no heading of its own), for a track and
/// for a Group alike; an Automation track linked to the track is offered its slot, not the
/// Group's.
#[test]
fn a_midi_chain_slots_parameters_are_listed_under_its_track_and_plugin_on_a_track_and_a_group_and_offered_to_a_linked_automation_track(
) {
    crate::settings::with_temp_config_home(|| {
        let (mut app, track_id) = app_with_bus();
        let group_idx = app.add_group_track();
        let group_id = app.tracks[group_idx].id;
        let mut slots = Vec::new();
        for id in [track_id, group_id] {
            let chain = &handle(&app, id).midi_effects;
            app.add_effect_to_chain(chain, &gate());
            slots.push(chain.snapshot()[0].clone());
        }
        let linked = app.add_automation_for(track_id, false).expect("offered");
        assert_eq!(
            app.tracks
                .iter()
                .find(|t| t.id == linked)
                .unwrap()
                .linked_to,
            Some(track_id)
        );
        let params = crate::parameters::list_parameters(&app.tracks, None);
        let of_slot = |track: u64, slot: u64| -> Vec<&crate::parameters::Parameter> {
            params
                .iter()
                .filter(|p| {
                    let ParameterId::PluginParam(owner, _) = p.id;
                    owner == ParameterOwner::TrackEffect(track, slot)
                })
                .collect()
        };
        for (id, slot) in [(track_id, &slots[0]), (group_id, &slots[1])] {
            let listed = of_slot(id, slot.id);
            assert!(!listed.is_empty(), "the slot's parameters are listed");
            let name = &app.tracks.iter().find(|t| t.id == id).unwrap().name;
            assert!(listed
                .iter()
                .all(|p| &p.element == name && p.plugin == "Gate"));
        }
        let offered = crate::ui::automation_targets_ui::offered_params(&params, Some(track_id));
        let owners: Vec<ParameterOwner> = offered
            .iter()
            .map(|p| {
                let ParameterId::PluginParam(owner, _) = p.id;
                owner
            })
            .collect();
        assert!(owners.contains(&ParameterOwner::TrackEffect(track_id, slots[0].id)));
        assert!(!owners.contains(&ParameterOwner::TrackEffect(group_id, slots[1].id)));
    });
}

/// Removing a MIDI-chain slot disconnects the Automation track's target on it, named in its
/// lost targets as for a removed audio slot; undo brings the target back, redo takes it again.
#[test]
fn removing_a_midi_chain_slot_disconnects_its_automation_target_and_undo_and_redo_follow() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, track_id) = app_with_bus();
        let chain = &handle(&app, track_id).midi_effects;
        app.add_effect_to_chain(chain, &gate());
        let slot = chain.snapshot()[0].clone();
        let target = ParameterId::PluginParam(ParameterOwner::TrackEffect(track_id, slot.id), 0);
        let auto = app.add_automation_track();
        assert!(app.tracks[auto].add_automation_target(target));
        app.resolve_targets();

        app.remove_effect(EffectChainId::TrackMidi(track_id), slot.id);
        assert_eq!(app.tracks[auto].live_targets().count(), 0);
        assert_eq!(
            app.tracks[auto].automation_targets.len(),
            1,
            "the target waits"
        );
        for round in 0..2 {
            app.undo();
            assert!(
                app.tracks[auto].live_targets().eq([target]),
                "round {round}"
            );
            app.redo();
            assert_eq!(app.tracks[auto].live_targets().count(), 0);
        }
    });
}

/// A restart a plugin on the MIDI chain asks for is run by the per-frame
/// pass; `all_effect_slots` lists the slot; removing the track takes the
/// slot out of every list and undo brings it back with its state.
#[test]
fn a_midi_chain_plugins_restart_is_served_and_removing_the_track_retires_its_slots() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, track_id) = app_with_bus();
        let track = handle(&app, track_id);
        let fx = Arc::new(crate::clap_host::fake_plugin::FakeState::default());
        let slot = fake_slot(fx.clone());
        track.midi_effects.edit(|s| s.push(slot.clone()));
        assert!(app.all_effect_slots().iter().any(|s| s.id == slot.id));

        let activates = fx.activates.load(Ordering::SeqCst);
        fx.request_restart();
        app.service_plugin_callbacks();
        assert_eq!(
            fx.activates.load(Ordering::SeqCst),
            activates + 1,
            "one restart cycle"
        );
        assert_eq!(
            slot.readouts.attention_pending() & crate::plugin_readouts::ATTENTION_RESTART,
            0
        );

        app.add_effect_to_chain(&track.midi_effects, &gate());
        let gate_slot = track.midi_effects.snapshot()[1].clone();
        control(&gate_slot, "Threshold").value.set(-25.0);
        let bytes = state_bytes(&gate_slot);
        let idx = app.tracks.iter().position(|t| t.id == track_id).unwrap();
        app.remove_track(idx);
        assert!(!app
            .all_effect_slots()
            .iter()
            .any(|s| s.id == slot.id || s.id == gate_slot.id));
        drop((track, slot, gate_slot));

        app.undo();
        let back = handle(&app, track_id).midi_effects.snapshot();
        assert_eq!(back.len(), 2);
        assert_eq!(state_bytes(&back[1]), bytes, "the stashed state");
    });
}

/// A change on the MIDI chain moves the unsaved-changes hash and the
/// track's freeze digest, the dry one too: the MIDI effects play before
/// the instrument.
#[test]
fn the_freeze_digest_and_the_unsaved_changes_hash_move_when_the_midi_chain_changes() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, track_id) = app_with_bus();
        let track = handle(&app, track_id);
        let read = |app: &SlimphonicApp| {
            (
                app.plugin_hash(),
                app.freeze_digest(track_id, TapPoint::Dry),
                app.freeze_digest(track_id, TapPoint::Wet),
            )
        };
        let empty = read(&app);
        app.add_effect_to_chain(&track.midi_effects, &gate());
        let added = read(&app);
        assert_ne!(added.0, empty.0, "the hash");
        assert_ne!(added.1, empty.1, "the dry digest");
        assert_ne!(added.2, empty.2, "the wet digest");

        track.midi_effects.snapshot()[0].toggle_bypass_by_user();
        let bypassed = read(&app);
        assert_ne!(bypassed.0, added.0);
        assert_ne!(bypassed.1, added.1);

        track.midi_effects.set_enabled(false);
        let off = read(&app);
        assert_ne!(off.0, bypassed.0);
        assert_ne!(off.1, bypassed.1);
    });
}

/// The role comes from the chain: a VST3 plugin loaded onto the MIDI chain
/// has its event output on, onto the audio chain off, and a reload (which
/// rebuilds the slot) keeps each.
#[test]
fn a_vst3_plugin_on_the_midi_chain_has_its_event_output_on_and_on_the_audio_chain_off_also_after_a_rebuild(
) {
    crate::settings::with_temp_config_home(|| {
        let (mut app, track_id) = app_with_bus();
        let track = handle(&app, track_id);
        let event_output_on = |slot: &EffectSlot| {
            let mut processor = slot.processor.lock_for_test();
            assert!(processor
                .as_any_mut()
                .downcast_mut::<crate::vst3_host::Vst3Effect>()
                .is_some());
            processor.has_note_output()
        };
        for (chain, chain_id, on) in [
            (
                &track.midi_effects,
                EffectChainId::TrackMidi(track_id),
                true,
            ),
            (&track.effects, EffectChainId::Track(track_id), false),
        ] {
            let so_path = crate::vst3_host::fake_plugin::register_note_effect();
            let info = crate::vst3_host::Vst3PluginInfo {
                so_path,
                class_id: [1; 16],
                name: "Echo".to_string(),
                is_instrument: false,
                sub_categories: "Fx".to_string(),
                replaces: Vec::new(),
            };
            let id = app
                .add_effect_to_chain_at(chain, &AnyPluginInfo::from_arc(Arc::new(info)), None)
                .expect("the fake loads");
            assert_eq!(chain.role() == EffectRole::Midi, on);
            let slot = chain.snapshot().into_iter().find(|s| s.id == id).unwrap();
            assert_eq!(event_output_on(&slot), on, "{chain_id:?} at load");
            app.reload_effect(chain_id, id);
            let rebuilt = chain.snapshot().into_iter().find(|s| s.id == id).unwrap();
            assert!(!Arc::ptr_eq(&rebuilt, &slot), "a new instance");
            assert_eq!(
                event_output_on(&rebuilt),
                on,
                "{chain_id:?} after a rebuild"
            );
        }
    });
}

/// A MIDI-chain slot takes no input from another track: a picked source is
/// refused with a status line and no route, and a slot copied onto the
/// MIDI chain leaves its sidechain and MIDI sources behind.
#[test]
fn a_midi_chain_slot_refuses_a_sidechain_and_a_midi_source() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, track_id) = app_with_bus();
        let source_idx = app.add_track(InstrumentKind::Bus);
        let source_id = app.tracks[source_idx].id;
        let track = handle(&app, track_id);
        app.add_effect_to_chain(&track.midi_effects, &gate());
        let slot = track.midi_effects.snapshot()[0].clone();
        for kind in [SlotInput::Sidechain, SlotInput::Midi] {
            app.add_slot_route(kind, &slot, RouteTarget::Track(track_id), source_id);
            assert_eq!(slot.input(kind).get(), None, "{kind:?}");
            assert!(!app.routes_between(source_id, RouteTarget::Track(track_id)));
            assert!(app.status.text().is_some_and(|t| t.contains("MIDI effect")));
        }

        app.add_effect_to_chain(&track.effects, &gate());
        let audio_gate = track.effects.snapshot()[0].clone();
        app.add_slot_route(
            SlotInput::Sidechain,
            &audio_gate,
            RouteTarget::Track(track_id),
            source_id,
        );
        assert_eq!(audio_gate.sidechain_source(), Some(source_id));
        assert!(app.copy_effect_to(
            EffectChainId::Track(track_id),
            audio_gate.id,
            EffectChainId::TrackMidi(track_id),
        ));
        let copy = track.midi_effects.snapshot()[1].clone();
        assert_eq!(copy.sidechain_source(), None);
        assert_eq!(copy.midi_source(), None);
    });
}
