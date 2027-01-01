//! V5: `restartComponent` against the fake VST3 plugin, every flag, with
//! no stream (the main thread stands in for the audio half) and rendered
//! through the engine on the fake backend; and live against Surge XT.

use super::super::fake_plugin::{load, FakeConfig, FakeState, COMPONENT_CID, PARAM_IDS};
use super::*;
use crate::audio::AudioEngine;
use crate::audio_backend::fake::{FakeBackend, FakeDriver};
use crate::effects::EffectSlot;
use crate::plugin_readouts::ATTENTION_RESTART;
use crate::plugin_restart::test_support::{assert_one_gap, Pump};
use crate::plugin_restart::{MAX_RESTARTS, QUIET_TO_RECOVER, RESUME, SUSPENDED, SUSPEND_REQUESTED};
use crate::plugin_source::PluginSource;
use std::sync::atomic::Ordering;

/// The block every fake is activated for (`fake_plugin::load`) and the
/// engine pumps.
const BLOCK: usize = 256;

fn fake(audio_in: bool) -> Arc<FakeState> {
    FakeState::new(FakeConfig {
        split: false,
        audio_in,
    })
}

/// A slot around a fake effect, its GUI half in place, as the app builds one.
pub(in crate::vst3_host) fn slot_for_saved(
    state: &Arc<FakeState>,
    saved: Option<&Vst3SavedState>,
) -> Arc<EffectSlot> {
    let loaded = load(state, saved, BusKind::Audio).expect("the fake loads");
    let parts = unsafe { loaded.finish(48_000, BLOCK) };
    let effect = Vst3Effect::assemble(
        parts.core,
        Some(parts.gui),
        48_000,
        BLOCK,
        parts.param_ids,
        parts.params,
    );
    EffectSlot::new(
        "Fake VST3".to_string(),
        PluginSource::Vst3 {
            so_path: "/nowhere/fake.vst3".into(),
            class_id: COMPONENT_CID,
        },
        parts.controls,
        Box::new(effect),
        None,
    )
}

pub(in crate::vst3_host) fn slot_for(state: &Arc<FakeState>) -> Arc<EffectSlot> {
    slot_for_saved(state, None)
}

/// A fake instrument's audio half (GUI half in place) for a track.
fn instrument_for(state: &Arc<FakeState>) -> Box<dyn Instrument> {
    let loaded = load(state, None, BusKind::Event).expect("the fake loads");
    let has_event_in = loaded.has_input;
    let parts = unsafe { loaded.finish(48_000, BLOCK) };
    Box::new(Vst3Instrument::assemble(
        parts.core,
        Some(parts.gui),
        48_000,
        BLOCK,
        has_event_in,
        parts.param_ids,
        parts.params,
        Vec::new(),
        parts.midi_map,
    ))
}

/// The plugin's calls from `mark` on.
fn calls_since(state: &FakeState, mark: usize) -> Vec<String> {
    state.calls()[mark..].to_vec()
}

/// The calls one cycle makes on a stereo effect, `between` (a reload's
/// round trip, a renegotiation) after `setActive(0)`, `buses` (the
/// activations after a renegotiation) after `setupProcessing`.
fn cycle(between: &[&str], buses: &[&str]) -> Vec<String> {
    let mut calls = vec!["processor.setProcessing(0)", "component.setActive(0)"];
    calls.extend(between);
    calls.push("processor.setupProcessing(48000)");
    calls.extend(buses);
    calls.extend([
        "component.setActive(1)",
        "processor.setProcessing(1)",
        // The warm-up block and its reset.
        "processor.process",
        "processor.setProcessing(0)",
        "processor.setProcessing(1)",
    ]);
    calls.into_iter().map(String::from).collect()
}

/// The request as the per-frame pass sees it: the attention bit taken,
/// then the slot's restart serviced with no stream.
pub(in crate::vst3_host) fn serve(slot: &EffectSlot) -> Option<RestartReport> {
    slot.readouts.take_attention();
    slot.service_restart(None)
}

fn restarted(latency: u32) -> Option<RestartReport> {
    Some(RestartReport::Restarted {
        latency,
        has_sidechain: false,
    })
}

/// One stereo block through the slot's audio half, as the audio thread.
fn process(slot: &EffectSlot, buffer: &mut [f32], sidechain: Option<&[f32]>) {
    crate::lock::as_audio_thread(|| {
        let mut effect = slot.processor.try_lock_audio().expect("free");
        effect.process_with_sidechain(buffer, sidechain, 2, 48_000);
    });
}

/// `kLatencyChanged` and `kPrefetchableSupportChanged` run one cycle in
/// the spec's order and threads (`setProcessing(false)` as the audio half,
/// here its stand-in; `setActive`/`setupProcessing` on this thread), and
/// the latency is read again: the slot's (what delay compensation sums
/// at the next block) follows.
#[test]
fn latency_and_prefetch_changes_run_one_cycle_and_reread_the_latency() {
    for flag in [
        RESTART_LATENCY_CHANGED,
        RESTART_PREFETCHABLE_SUPPORT_CHANGED,
    ] {
        let state = fake(true);
        let slot = slot_for(&state);
        assert_eq!(slot.latency.load(Ordering::Relaxed), 0);
        state.latency.store(64, Ordering::SeqCst);
        let mark = state.calls().len();
        state.request_restart(flag);
        assert_ne!(slot.readouts.attention_pending() & ATTENTION_RESTART, 0);
        assert_eq!(serve(&slot), restarted(64), "{flag:#x}");
        assert_eq!(calls_since(&state, mark), cycle(&[], &[]), "{flag:#x}");
        assert_eq!(slot.latency.load(Ordering::Relaxed), 64, "PDC follows");

        // The next block installs the handoff and processes again.
        let processes = state.count("processor.process");
        process(&slot, &mut [0.0; 2 * 64], None);
        assert_eq!(state.count("processor.process"), processes + 1);
    }
}

/// A VST3 effect that declares an event input has a note port on its slot,
/// and one that gains the bus in a `kIoChanged` restart gains it too.
#[test]
fn a_slot_has_a_note_port_when_the_effect_declares_an_event_input() {
    let state = fake(true);
    let slot = slot_for(&state);
    assert!(!slot.has_note_port());

    state.layout.lock().unwrap().event_in = 1;
    state.request_restart(RESTART_IO_CHANGED);
    assert!(serve(&slot).is_some());
    assert!(slot.has_note_port(), "the event input is switched on");

    let declared = fake(true);
    declared.layout.lock().unwrap().event_in = 1;
    assert!(
        slot_for(&declared).has_note_port(),
        "declared from the load"
    );
}

/// `kIoChanged` renegotiates the buses inside the cycle (after
/// `setActive(false)`, `activateBus` after `setupProcessing`) and hands
/// the audio half new buffers: a sidechain bus the plugin now declares is
/// fed from the slot's source, which the slot kept.
#[test]
fn an_io_change_rewires_the_buses_and_the_sidechain_follows() {
    let state = fake(true);
    state.record_buses.store(true, Ordering::Relaxed);
    let slot = slot_for(&state);
    slot.set_live(crate::effects::SlotInput::Sidechain, Some(7));
    assert!(!slot.has_sidechain_port());

    state
        .layout
        .lock()
        .unwrap()
        .audio_in
        .push((2, BUS_TYPE_AUX));
    let mark = state.calls().len();
    state.request_restart(RESTART_IO_CHANGED);
    assert_eq!(
        serve(&slot),
        Some(RestartReport::Restarted {
            latency: 0,
            has_sidechain: true
        })
    );
    assert_eq!(
        calls_since(&state, mark),
        cycle(
            &["processor.setBusArrangements"],
            &[
                "component.activateBus(audio-in,1)",
                "component.activateBus(audio-in#1,1)",
                "component.activateBus(audio-out,1)",
            ]
        )
    );
    assert!(slot.has_sidechain_port());
    assert_eq!(slot.sidechain_source(), Some(7), "kept");

    let side: Vec<f32> = (0..64).flat_map(|_| [0.25, -0.5]).collect();
    process(&slot, &mut vec![0.1; 2 * 64], Some(&side));
    let blocks = state.bus_blocks.lock().unwrap();
    let block = blocks.last().unwrap();
    assert_eq!(block.inputs.len(), 2, "the new bus is counted");
    assert!(block.inputs[1].samples[0].iter().all(|&s| s == 0.25));
    assert!(block.inputs[1].samples[1].iter().all(|&s| s == -0.5));
}

/// With no stream the first handoff is never taken; the second restart's must still carry
/// the renegotiated buses.
#[test]
fn a_second_restart_before_a_block_keeps_the_new_buses() {
    let state = fake(true);
    state.record_buses.store(true, Ordering::Relaxed);
    let slot = slot_for(&state);
    state
        .layout
        .lock()
        .unwrap()
        .audio_in
        .push((2, BUS_TYPE_AUX));
    for flag in [RESTART_IO_CHANGED, RESTART_LATENCY_CHANGED] {
        state.request_restart(flag);
        assert!(serve(&slot).is_some());
    }
    process(&slot, &mut [0.1; 2 * 64], None);
    let blocks = state.bus_blocks.lock().unwrap();
    assert_eq!(blocks.last().unwrap().inputs.len(), 2);
}

/// `kReloadComponent` is the same cycle with a state round trip while
/// inactive (the component's own state back into it and into the
/// controller) and the values read again: the plugin keeps its state, the
/// controls their values, and nothing reads as unsaved.
#[test]
fn a_reload_cycles_in_place_and_keeps_the_state() {
    let state = fake(true);
    let saved = Vst3SavedState {
        component: vec![51, 204],
        controller: None,
    };
    let slot = slot_for_saved(&state, Some(&saved));
    let values = || {
        slot.controls
            .iter()
            .map(|c| c.value.get())
            .collect::<Vec<_>>()
    };
    let before = values();
    assert_eq!(before, [51.0 / 255.0, 204.0 / 255.0]);
    // A plugin that says it changed while it reloads: the host's doing.
    state
        .restart_on_load
        .store(RESTART_PARAM_VALUES_CHANGED, Ordering::SeqCst);
    let dirty = slot.readouts.state_dirty_epoch();

    let mark = state.calls().len();
    state.request_restart(RESTART_RELOAD_COMPONENT);
    assert_eq!(
        serve(&slot),
        Some(RestartReport::Reloaded {
            latency: 0,
            has_sidechain: false
        })
    );
    assert_eq!(
        calls_since(&state, mark),
        cycle(
            &[
                "component.getState",
                "component.setState",
                "controller.setComponentState"
            ],
            &[]
        )
    );
    assert_eq!(*state.component_state.lock().unwrap(), vec![51, 204]);
    assert_eq!(values(), before);
    assert!(slot.controls.iter().all(|c| !c.is_automation_overridden()));
    assert_eq!(slot.readouts.state_dirty_epoch(), dirty);
    assert_eq!(
        slot.readouts.attention_pending() & ATTENTION_RESTART,
        0,
        "the reload's own requests were served"
    );
}

/// The flags handled on the main thread run no cycle: values and titles
/// read again, the pitch-bend mapping asked again, the rest only
/// acknowledged.
#[test]
fn the_live_flags_run_no_cycle() {
    let state = fake(true);
    let slot = slot_for(&state);
    let cycles = || state.count("component.setActive(1)");
    let before = cycles();

    *state.values.lock().unwrap() = [0.125, 0.875];
    state.request_restart(RESTART_PARAM_VALUES_CHANGED);
    assert_eq!(serve(&slot), None);
    assert_eq!(slot.controls[0].value.get(), 0.125);
    assert_eq!(slot.controls[1].value.get(), 0.875);
    assert!(!slot.controls[0].is_automation_overridden());

    *state.title_suffix.lock().unwrap() = " (dB)".to_string();
    state.request_restart(RESTART_PARAM_TITLES_CHANGED);
    assert_eq!(serve(&slot), None);
    assert_eq!(&*slot.controls[1].name(), "Param 1 (dB)");

    for flag in [
        RESTART_NOTE_EXPRESSION_CHANGED,
        RESTART_IO_TITLES_CHANGED,
        RESTART_ROUTING_INFO_CHANGED,
        RESTART_KEYSWITCH_CHANGED,
    ] {
        state.request_restart(flag);
        assert_eq!(serve(&slot), None, "{flag:#x}");
    }
    assert_eq!(cycles(), before, "no cycle");
}

/// `kMidiCCAssignmentChanged` asks `IMidiMapping` for the whole table
/// again; the instrument's audio half installs it at its next block and
/// sends pitch bend to the newly mapped parameter, twice over (the second
/// hand-over frees the table the first one replaced).
#[test]
fn a_midi_mapping_change_rebuilds_the_table() {
    let state = fake(false);
    state.record_midi.store(true, Ordering::SeqCst);
    let track = crate::audio::TrackHandle::new(1);
    track.set_instrument(Some(instrument_for(&state)));
    let bend_block = || {
        crate::lock::as_audio_thread(|| {
            let mut guard = track.instrument_mutex_for_test().try_lock_audio().unwrap();
            let instrument = guard.as_mut().unwrap();
            instrument.pitch_bend_at(0x3FFF, 0, 7, false);
            let mut buffer = vec![0.0f32; BLOCK * 2];
            let transport = TransportInfo::default();
            instrument.render(&mut buffer, 2, 48_000, 1.0, 1.0, &transport);
        });
        state.blocks_seen.lock().unwrap().pop().unwrap()
    };
    let queries = state.midi_mapping_queries.load(Ordering::SeqCst);
    assert_eq!(queries, 16 * 130, "the table at load");
    assert!(bend_block().params.is_empty(), "unmapped");
    for id in [PARAM_IDS[1], PARAM_IDS[0]] {
        *state.midi_mapping.lock().unwrap() = vec![((0, CTRL_NUMBER_PITCH_BEND), id)];
        state.request_restart(RESTART_MIDI_CC_ASSIGNMENT_CHANGED);
        track.instrument_readouts().take_attention();
        assert_eq!(track.service_instrument_restart(None), None);
        assert_eq!(bend_block().points(id), Some(&[(7, 1.0)][..]), "{id}");
    }
    assert_eq!(
        state.midi_mapping_queries.load(Ordering::SeqCst),
        queries * 3,
        "asked again, whole"
    );
    assert_eq!(state.count("component.setActive(1)"), 1, "no cycle");
}

/// A parameter list whose count (or ids) moved can't be re-read in place:
/// logged, and handled as a reload.
#[test]
fn a_changed_parameter_list_is_handled_as_a_reload() {
    let state = fake(true);
    let slot = slot_for(&state);
    state.extra_param.store(true, Ordering::SeqCst);
    state.request_restart(RESTART_PARAM_ID_MAPPING_CHANGED);
    assert!(matches!(serve(&slot), Some(RestartReport::Reloaded { .. })));
    assert_eq!(slot.controls.len(), 2, "the controls stay");
}

/// From the UI thread, from another thread and from inside `process`, a
/// request is the same one cycle; several requests before the GUI looks
/// are coalesced into it.
#[test]
fn requests_from_any_thread_are_coalesced_into_one_cycle() {
    let state = fake(true);
    let slot = slot_for(&state);
    let cycles = || state.count("component.setActive(1)");

    state.request_restart(RESTART_LATENCY_CHANGED);
    let other = state.clone();
    std::thread::spawn(move || other.request_restart(RESTART_IO_CHANGED))
        .join()
        .unwrap();
    state
        .restart_in_process
        .store(RESTART_PREFETCHABLE_SUPPORT_CHANGED, Ordering::SeqCst);
    process(&slot, &mut [0.0; 2 * 64], None);
    assert_eq!(state.restart_in_process.load(Ordering::SeqCst), 0, "asked");
    let before = cycles();
    assert!(serve(&slot).is_some());
    assert_eq!(cycles(), before + 1, "one cycle for all three");
    assert_eq!(state.count("processor.setBusArrangements"), 2, "load + io");
    assert_eq!(serve(&slot), None, "nothing left");
}

/// Requests the plugin raises during its own cycle (here from
/// `setActive(true)`) are the cycle's echo: the cycle bits dropped, the
/// rest (values) served, and no second cycle.
#[test]
fn a_request_during_the_cycle_is_its_echo() {
    let state = fake(true);
    let slot = slot_for(&state);
    state.restart_on_load.store(
        RESTART_LATENCY_CHANGED | RESTART_PARAM_VALUES_CHANGED,
        Ordering::SeqCst,
    );
    *state.values.lock().unwrap() = [0.5, 0.5];
    state.request_restart(RESTART_LATENCY_CHANGED);
    let cycles = state.count("component.setActive(1)");
    assert!(serve(&slot).is_some());
    assert_eq!(state.count("component.setActive(1)"), cycles + 1);
    assert_eq!(slot.readouts.attention_pending() & ATTENTION_RESTART, 0);
    assert_eq!(slot.controls[0].value.get(), 0.5, "values re-read");
    assert_eq!(serve(&slot), None);
}

/// C6: a project load whose plugin asks for cycles while it loads (JUCE's
/// way) runs none on the first frame.
#[test]
fn a_project_load_runs_no_cycle() {
    let state = fake(true);
    state.restart_on_load.store(
        RESTART_LATENCY_CHANGED | RESTART_IO_CHANGED | RESTART_RELOAD_COMPONENT,
        Ordering::SeqCst,
    );
    let saved = Vst3SavedState {
        component: vec![1, 2],
        controller: None,
    };
    let slot = slot_for_saved(&state, Some(&saved));
    let mut app = crate::SlimphonicApp::for_test();
    let idx = app.add_track(crate::InstrumentKind::Bus);
    app.tracks[idx]
        .track
        .effects
        .edit(|chain| chain.push(slot.clone()));
    app.service_plugin_callbacks();
    assert_eq!(state.count("component.setActive(1)"), 1, "the load's only");
    assert!(!app.status.text().unwrap_or_default().contains("Fake VST3"));
}

/// The shared limiter: three cycles in ten seconds, then refused (reported
/// once) until the plugin has been quiet long enough.
#[test]
fn a_restart_storm_is_limited_and_recovers() {
    let state = fake(true);
    let slot = slot_for(&state);
    let restart = || {
        state.request_restart(RESTART_LATENCY_CHANGED);
        serve(&slot)
    };
    let age = |by| {
        slot.with_native_gui_mut(|gui| gui.as_vst3_gui_mut().unwrap().restart_limiter.age(by))
            .unwrap();
    };
    for _ in 0..MAX_RESTARTS {
        assert_eq!(restart(), restarted(0));
    }
    assert_eq!(restart(), Some(RestartReport::GaveUp));
    assert_eq!(restart(), None);
    let cycles = state.count("component.setActive(1)");
    age(QUIET_TO_RECOVER);
    assert_eq!(restart(), restarted(0), "recovered");
    assert_eq!(state.count("component.setActive(1)"), cycles + 1);
}

/// Four latency changes in a burst: the fourth is refused, yet once the
/// plugin has been quiet the slot ends on the latency it last asked for.
#[test]
fn the_owed_restart_latches_the_latency_the_plugin_last_asked_for() {
    let state = fake(true);
    let slot = slot_for(&state);
    for latency in [10, 20, 30, 40] {
        state.latency.store(latency, Ordering::SeqCst);
        state.request_restart(RESTART_LATENCY_CHANGED);
        serve(&slot);
    }
    assert_eq!(
        slot.latency.load(Ordering::Relaxed),
        30,
        "the fourth was refused"
    );
    let frame = || {
        slot.with_native_gui_mut(|gui| gui.raise_owed_restart());
        // As the per-frame pass: only an attention bit gets a restart served.
        (slot.readouts.attention_pending() & ATTENTION_RESTART != 0)
            .then(|| serve(&slot))
            .flatten()
    };
    assert_eq!(frame(), None, "not quiet yet");
    slot.with_native_gui_mut(|gui| {
        gui.as_vst3_gui_mut()
            .unwrap()
            .restart_limiter
            .age(QUIET_TO_RECOVER)
    })
    .unwrap();
    let cycles = state.count("component.setActive(1)");
    assert_eq!(frame(), restarted(40));
    assert_eq!(slot.latency.load(Ordering::Relaxed), 40);
    assert_eq!(frame(), None, "once");
    assert_eq!(state.count("component.setActive(1)"), cycles + 1);
}

/// A refused reactivation leaves the plugin inactive (E4): the effect
/// passes dry, nothing is called, the status bar says so; a later restart
/// that succeeds brings it back.
#[test]
fn a_refused_reactivation_leaves_it_inactive_with_a_status_line() {
    let state = fake(true);
    *state.out_fill.lock().unwrap() = Some(0.5);
    let slot = slot_for(&state);
    let mut app = crate::SlimphonicApp::for_test();
    let idx = app.add_track(crate::InstrumentKind::Bus);
    app.tracks[idx]
        .track
        .effects
        .edit(|chain| chain.push(slot.clone()));

    state.set_fail("component.setActive(1)");
    state.request_restart(RESTART_LATENCY_CHANGED);
    app.service_plugin_callbacks();
    let status = app.status.text().unwrap_or_default().to_string();
    assert!(
        status.contains("Fake VST3") && status.contains("refused to restart"),
        "{status}"
    );
    let processes = state.count("processor.process");
    let mut buffer = vec![0.25f32; 2 * 64];
    process(&slot, &mut buffer, None);
    assert!(buffer.iter().all(|&s| s == 0.25), "dry");
    assert_eq!(state.count("processor.process"), processes);

    state.clear_fail();
    state.request_restart(RESTART_LATENCY_CHANGED);
    // Past the notice interval the problem line started.
    app.status.tick(crate::app_plugin_host::RESTART_NOTICE_SECS);
    app.service_plugin_callbacks();
    assert_eq!(app.status.text(), Some("Fake VST3 restarted."));
    process(&slot, &mut buffer, None);
    assert!(buffer.iter().all(|&s| s == 0.5), "processing again");
}

/// A reload through the app: "<plugin> reloaded." in the status bar, the
/// same slot and controls, and an Automation track's target on it kept.
#[test]
fn a_reload_keeps_the_slot_and_its_automation_targets() {
    let state = fake(true);
    // Only a parameter automation may drive is listed, and so can be a target.
    state
        .param_flags
        .store(vst3_abi::PARAM_CAN_AUTOMATE, Ordering::SeqCst);
    let slot = slot_for(&state);
    let mut app = crate::SlimphonicApp::for_test();
    let idx = app.add_track(crate::InstrumentKind::Bus);
    let track_id = app.tracks[idx].id;
    app.tracks[idx]
        .track
        .effects
        .edit(|chain| chain.push(slot.clone()));
    let auto = app.add_automation_track();
    let owner = crate::parameters::ParameterOwner::TrackEffect(track_id, slot.id);
    let target = crate::parameters::list_parameters(&app.tracks, None)
        .into_iter()
        .map(|p| p.id)
        .find(|id| matches!(id, crate::parameters::ParameterId::PluginParam(o, _) if *o == owner))
        .expect("the fake lists a parameter");
    assert!(app.add_automation_target(auto, target));

    state.request_restart(RESTART_RELOAD_COMPONENT);
    app.service_plugin_callbacks();
    assert_eq!(app.status.text(), Some("Fake VST3 reloaded."));
    assert_eq!(app.tracks[auto].automation_targets, [target]);
    let chain = app.tracks[idx].track.effects.snapshot();
    assert!(Arc::ptr_eq(&chain[0], &slot), "the same slot");
}

/// The audio half's side of the handshake (acknowledging a suspend with
/// `setProcessing(false)` on its own thread, installing new buses,
/// retiring the old) allocates and frees nothing.
#[test]
fn the_audio_side_of_the_handshake_allocates_nothing() {
    let state = fake(true);
    let loaded = load(&state, None, BusKind::Audio).expect("the fake loads");
    let parts = unsafe { loaded.finish(48_000, BLOCK) };
    let core = parts.core.clone();
    let mut effect = Vst3Effect::assemble(
        parts.core,
        None,
        48_000,
        BLOCK,
        parts.param_ids,
        parts.params,
    );
    state.quiet.store(true, Ordering::SeqCst);
    let hs = &core.restart;
    let visit = |effect: &mut Vst3Effect| {
        crate::audio_role::run_as_audio_role(|| {
            let (a, f) = (
                alloc_counter::thread_alloc_count(),
                alloc_counter::thread_free_count(),
            );
            let mut buffer = [0.0f32; 2 * 64];
            effect.process(&mut buffer, 2, 48_000);
            effect.deliver_pending_params();
            (
                alloc_counter::thread_alloc_count() - a,
                alloc_counter::thread_free_count() - f,
            )
        })
    };

    hs.phase.store(SUSPEND_REQUESTED, Ordering::Release);
    assert_eq!(visit(&mut effect), (0, 0), "suspending");
    assert!(hs.phase_is(SUSPENDED));
    assert!(!core.may_call_plugin(), "stopped");

    let (handoff, result) = core.restart_cycle(true, || ());
    assert!(result.started);
    hs.handoff.offer(Box::new(handoff));
    hs.phase.store(RESUME, Ordering::Release);
    assert_eq!(visit(&mut effect), (0, 0), "resuming with new buses");
    assert!(hs.is_idle());
    hs.handoff.collect_retired();
    drop(parts.gui);
}

/// An app on the fake backend with one track: the CLAP fake instrument
/// (0.25) into the VST3 fake effect (writes 0.5 to its outputs).
struct Rig {
    app: crate::SlimphonicApp,
    driver: FakeDriver,
    fx: Arc<FakeState>,
}

fn rig() -> Rig {
    let (backend, driver) = FakeBackend::new((48_000, 48_000));
    let engine = AudioEngine::with_backend(Box::new(backend)).expect("the fake device opens");
    engine.set_oversampling_factor(1);
    let mut app = crate::SlimphonicApp::new(egui::Context::default(), Some(engine), None);
    let idx = app.add_track(crate::InstrumentKind::Bus);
    let track = app.tracks[idx].track.clone();
    let synth = Arc::new(crate::clap_host::fake_plugin::FakeState::default());
    synth.set_tone(0.25);
    track.set_instrument(Some(
        crate::clap_host::fake_plugin::fake_instrument(synth, "Fake Synth", BLOCK).0,
    ));
    let fx = fake(true);
    *fx.out_fill.lock().unwrap() = Some(0.5);
    let slot = slot_for(&fx);
    track.effects.edit(|chain| chain.push(slot));
    Rig { app, driver, fx }
}

impl Rig {
    fn counter(&self, name: &str) -> u64 {
        let audio = self.app.audio.as_ref().unwrap();
        audio
            .dropouts()
            .snapshot()
            .iter()
            .find(|(n, _)| n.name == name)
            .unwrap()
            .1
    }
}

/// While the engine renders: the GUI's next pass suspends the plugin (the
/// audio thread calls `setProcessing(false)`), cycles it with no lock held
/// and the audio thread picks it up again. The track passes dry only
/// during the cycle; no lock is lost, the restart is counted, the status
/// bar says so.
#[test]
fn a_restart_while_the_engine_renders_passes_dry_only_during_the_cycle() {
    for flag in [RESTART_LATENCY_CHANGED, RESTART_RELOAD_COMPONENT] {
        let mut rig = rig();
        let pump = Pump::start(rig.driver.clone());
        pump.wait_blocks(4);
        rig.fx.request_restart(flag);
        rig.app.service_plugin_callbacks();
        pump.wait_blocks(4);
        let levels = pump.finish();

        let normal = *levels.last().unwrap();
        assert!(normal > 0.0, "{levels:?}");
        assert_one_gap(&levels, normal, normal / 2.0);
        assert_eq!(rig.counter("lost_effect_lock"), 0);
        assert_eq!(rig.counter("lost_instrument_lock"), 0);
        assert_eq!(rig.counter("plugin_restarts"), 1);
        let verb = if flag == RESTART_RELOAD_COMPONENT {
            "reloaded"
        } else {
            "restarted"
        };
        assert_eq!(
            rig.app.status.text().map(str::to_string),
            Some(format!("Fake VST3 {verb}."))
        );
    }
}

/// The same for an instrument: silent only during its cycle.
#[test]
fn an_instrument_restart_is_silent_only_during_the_cycle() {
    let (backend, driver) = FakeBackend::new((48_000, 48_000));
    let engine = AudioEngine::with_backend(Box::new(backend)).expect("the fake device opens");
    engine.set_oversampling_factor(1);
    let mut app = crate::SlimphonicApp::new(egui::Context::default(), Some(engine), None);
    let idx = app.add_track(crate::InstrumentKind::Bus);
    let synth = fake(false);
    *synth.out_fill.lock().unwrap() = Some(0.25);
    app.tracks[idx]
        .track
        .set_instrument(Some(instrument_for(&synth)));
    let pump = Pump::start(driver);
    pump.wait_blocks(4);
    synth.request_restart(RESTART_LATENCY_CHANGED);
    app.service_plugin_callbacks();
    pump.wait_blocks(4);
    let levels = pump.finish();
    let normal = *levels.last().unwrap();
    assert!(normal > 0.0, "{levels:?}");
    assert_one_gap(&levels, normal, 0.0);
    assert_eq!(synth.count("component.setActive(1)"), 2, "load + one");
}

/// Export: the plugin goes `kOffline` through a restart cycle before the
/// render starts (the cycle's dry blocks are never in the file), every
/// block the render processes says `kOffline`, and it is `kRealtime` again
/// after the render.
#[test]
fn a_render_runs_the_vst3_plugin_offline_and_restores_realtime_after() {
    let mut rig = rig();
    rig.app.audio.as_ref().unwrap().set_oversampling_factor(2);
    let pump = Pump::start(rig.driver.clone());
    pump.wait_blocks(4);
    let prep = rig.app.prepare_render();
    assert_eq!(prep.paced_by, None);
    pump.wait_blocks(2);
    pump.finish();
    assert_eq!(
        *rig.fx.setup_modes.lock().unwrap(),
        [0, PROCESS_MODE_OFFLINE]
    );

    let dir = std::env::temp_dir().join(format!("slimphonic-vst3-render-{}", std::process::id()));
    let audio = rig.app.audio.as_mut().unwrap();
    let progress = audio
        .begin_render(crate::audio::RenderJob {
            start_beats: 0.0,
            end_beats: 0.5,
            tail: crate::audio::TailMode::Cut,
            temp_dir: dir.clone(),
            master: true,
            stems: Vec::new(),
            stems_through_master: false,
            paced_by: prep.paced_by,
        })
        .expect("the render starts");
    assert_eq!(audio.oversampling_factor(), 8, "8x during the render");
    drop(progress);
    let end = audio.wait_render().expect("a render ran");
    end.result.expect("rendered").remove_files();
    assert_eq!(
        audio.oversampling_factor(),
        2,
        "back to the setting from before"
    );
    assert_eq!(
        rig.counter("plugin_restarts"),
        0,
        "not a plugin's own request"
    );
    {
        // Blocks the stream pumped before the cycle were realtime; from the
        // cycle's warm-up block on, everything says kOffline.
        let processes = rig.fx.processes.lock().unwrap();
        let first = processes
            .iter()
            .position(|p| p.process_mode == PROCESS_MODE_OFFLINE)
            .expect("offline blocks");
        let during = &processes[first..];
        assert!(during.len() > 20, "the render processed blocks");
        assert!(
            during
                .iter()
                .all(|p| p.process_mode == PROCESS_MODE_OFFLINE),
            "warm-up and render blocks all say kOffline"
        );
    }

    let mark = rig.fx.processes.lock().unwrap().len();
    let pump = Pump::start(rig.driver.clone());
    pump.wait_blocks(2);
    rig.app.restore_after_render();
    pump.wait_blocks(4);
    pump.finish();
    assert_eq!(
        *rig.fx.setup_modes.lock().unwrap(),
        [0, PROCESS_MODE_OFFLINE, 0]
    );
    let processes = rig.fx.processes.lock().unwrap();
    assert!(processes[mark..]
        .last()
        .is_some_and(|p| p.process_mode == 0));
    let first_realtime = processes[mark..]
        .iter()
        .position(|p| p.process_mode == 0)
        .expect("realtime blocks follow");
    assert!(processes[mark + first_realtime..]
        .iter()
        .all(|p| p.process_mode == 0));
}

/// Export: Surge XT (VST3) plays a note through an offline render after a
/// `kOffline` cycle, and is cycled back to `kRealtime`.
#[test]
#[ignore = "needs Surge XT's VST3; run with --ignored --test-threads=1"]
fn live_surge_xt_vst3_renders_offline() {
    let Some(info) = scan_plugins()
        .into_iter()
        .find(|p| p.name == "Surge XT" && p.is_instrument)
    else {
        panic!("Surge XT's VST3 instrument is not installed");
    };
    let (instrument, _) = instantiate_instrument(&info, 48_000, 512, None).expect("Surge XT loads");
    let samples = crate::app_export::live_support::render_note_offline(instrument);
    let peak = samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    eprintln!(
        "Surge XT VST3 offline render: {} samples, peak {peak}",
        samples.len()
    );
    assert!(samples.iter().all(|s| s.is_finite()));
    assert!(peak > 0.001, "the note is heard");
}

/// Live: Surge XT's VST3 instrument cycled (a latency change, then a
/// reload with its own state) while another thread renders a held note:
/// each runs, the output resumes and stays finite.
#[test]
#[ignore = "needs Surge XT's VST3; run with --ignored --test-threads=1"]
fn live_surge_xt_vst3_restart_cycle_while_rendering() {
    use crate::lock::LockIgnorePoison;
    use std::sync::atomic::{AtomicBool, AtomicU64};
    let Some(info) = scan_plugins()
        .into_iter()
        .find(|p| p.name == "Surge XT" && p.is_instrument)
    else {
        panic!("Surge XT's VST3 instrument is not installed");
    };
    let (instrument, _) = instantiate_instrument(&info, 48_000, 512, None).expect("Surge XT loads");
    let track = crate::audio::TrackHandle::new(1);
    track.set_instrument(Some(instrument));
    let handler = track
        .with_native_gui_mut(|gui| gui.as_vst3_gui_mut().unwrap().host_handler_ptr as usize)
        .unwrap();
    let heartbeat = Arc::new(AtomicU64::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let peaks = Arc::new(std::sync::Mutex::new(Vec::<f32>::new()));
    let not_finite = Arc::new(AtomicBool::new(false));
    let render = {
        let (track, heartbeat, stop, peaks, not_finite) = (
            track.clone(),
            heartbeat.clone(),
            stop.clone(),
            peaks.clone(),
            not_finite.clone(),
        );
        std::thread::spawn(move || {
            let mut out = vec![0.0f32; 2 * 512];
            while !stop.load(Ordering::Relaxed) {
                out.fill(0.0);
                crate::lock::as_audio_thread(|| {
                    track.render_for_test(&mut out, 2, 48_000, 1.0, 1.0)
                });
                if out.iter().any(|s| !s.is_finite()) {
                    not_finite.store(true, Ordering::Relaxed);
                }
                peaks
                    .lock_ignore_poison()
                    .push(out.iter().fold(0.0f32, |m, s| m.max(s.abs())));
                heartbeat.fetch_add(1, Ordering::Relaxed);
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        })
    };
    let wait_blocks = |n: usize| {
        let target = peaks.lock_ignore_poison().len() + n;
        while peaks.lock_ignore_poison().len() < target {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };
    track.note_on(60, 100);
    wait_blocks(30);
    for (flag, want_reload) in [
        (RESTART_LATENCY_CHANGED, false),
        (RESTART_RELOAD_COMPONENT, true),
    ] {
        unsafe {
            let handler = handler as *mut c_void;
            let vtbl = &*(*(handler as *const *const IComponentHandlerVtbl));
            (vtbl.restart_component)(handler, flag);
        }
        track.instrument_readouts().take_attention();
        let started = std::time::Instant::now();
        let report = track.service_instrument_restart(Some(&heartbeat));
        let took = started.elapsed();
        println!("Surge XT VST3 restart {flag:#x}: {report:?} in {took:?}");
        match report {
            Some(RestartReport::Reloaded { .. }) => assert!(want_reload),
            Some(RestartReport::Restarted { .. }) => assert!(!want_reload),
            other => panic!("{flag:#x}: {other:?}"),
        }
        track.note_off(60);
        track.note_on(60, 100);
        let from = peaks.lock_ignore_poison().len() + 5;
        wait_blocks(40);
        let after = peaks.lock_ignore_poison()[from..].to_vec();
        let peak = after.iter().fold(0.0f32, |m, p| m.max(*p));
        assert!(peak > 1e-4, "{flag:#x}: sounds again ({peak})");
    }
    stop.store(true, Ordering::Relaxed);
    render.join().expect("the render thread ran clean");
    assert!(!not_finite.load(Ordering::Relaxed), "finite throughout");
}
