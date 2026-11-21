//! E4 on the VST3 host: a plugin that isn't processing is never called
//! from the audio thread (`process`, `setProcessing`), whatever refused it.

use super::fake_plugin::{load, FakeConfig, FakeState};
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

/// An effect audio half around the fake, with the GUI half kept alive
/// beside it (as a track holds both).
pub(super) fn fake_effect(state: &Arc<FakeState>) -> (Vst3Effect, Box<Vst3Gui>) {
    let loaded = load(state, None, BusKind::Audio).expect("the fake loads");
    let parts = unsafe { loaded.finish(48_000, 256) };
    let effect = Vst3Effect::assemble(parts.core, None, 48_000, 256, parts.param_ids, parts.params);
    (effect, parts.gui)
}

pub(super) fn fake_instrument(state: &Arc<FakeState>) -> (Vst3Instrument, Box<Vst3Gui>) {
    let loaded = load(state, None, BusKind::Event).expect("the fake loads");
    let parts = unsafe { loaded.finish(48_000, 256) };
    let instrument = Vst3Instrument::assemble(
        parts.core,
        None,
        48_000,
        256,
        true,
        parts.param_ids,
        parts.params,
        Vec::new(),
        parts.midi_map,
    );
    (instrument, parts.gui)
}

/// The facts the app reads from a loaded VST3 plugin, from the fake: the GUI half moves out
/// of the plugin, and the fake's buses give no sidechain and no event input to an effect.
#[test]
fn a_vst3_effect_hands_over_its_gui_and_reports_its_buses() {
    let state = FakeState::new(config(true));
    let loaded = load(&state, None, BusKind::Audio).expect("the fake loads");
    let parts = unsafe { loaded.finish(48_000, 256) };
    let effect = Vst3Effect::assemble(
        parts.core,
        Some(parts.gui),
        48_000,
        256,
        parts.param_ids,
        parts.params,
    );
    let mut plugin: Box<dyn Effect> = Box::new(effect);
    let (gui, facts) = crate::plugin_source::detach_effect(&mut plugin);
    assert!(gui.is_some());
    assert!(!facts.has_sidechain_port && !facts.has_note_port);
    assert!(facts.loads_files && !facts.context_menu_supported);
    let effect = plugin.as_any_mut().downcast_mut::<Vst3Effect>().unwrap();
    assert!(effect.take_gui_state().is_none(), "nothing left behind");
}

#[test]
fn a_vst3_instrument_hands_over_its_gui() {
    let state = FakeState::new(config(false));
    let (instrument, gui) = fake_instrument(&state);
    // `fake_instrument` keeps the GUI half beside the plugin, as a track holds both;
    // the plugin itself then has none to give.
    let mut plugin: Box<dyn crate::instrument::Instrument> = Box::new(instrument);
    let (taken, facts) = crate::plugin_source::detach_instrument(&mut plugin);
    assert!(taken.is_none());
    assert!(!facts.loads_files);
    drop(gui);
}

/// A VST3 plugin's window takes a `.vstpreset` and nothing else: any other file is not
/// offered, and an unreadable preset is refused with the reason (`plugin_file_drop`).
#[test]
fn a_vst3_plugin_takes_only_a_vstpreset() {
    use crate::plugin_gui::{FileLoad, NativeGui};
    let state = FakeState::new(config(false));
    let (_instrument, mut gui) = fake_instrument(&state);
    assert!(gui.loads_files());
    assert_eq!(
        gui.load_file(std::path::Path::new("/presets/Warm.fxp")),
        FileLoad::NotOffered("it lists only .vstpreset files".to_string())
    );
    let FileLoad::Refused(Some(reason)) =
        gui.load_file(std::path::Path::new("/nowhere/Warm.vstpreset"))
    else {
        panic!("a missing file is refused");
    };
    assert!(reason.starts_with("it cannot be read"), "{reason}");
}

pub(super) fn config(audio_in: bool) -> FakeConfig {
    FakeConfig {
        split: false,
        audio_in,
    }
}

/// A reactivation the plugin refuses leaves it inactive; the effect then
/// passes dry and never calls `process`, and a later successful
/// activation turns it back on.
#[test]
fn an_effect_whose_reactivation_is_refused_passes_dry_and_recovers() {
    let state = FakeState::new(config(true));
    let (mut effect, _gui) = fake_effect(&state);
    let mut block = vec![0.5f32; 64 * 2];
    effect.process(&mut block, 2, 48_000);
    assert!(state.count("processor.process") > 0);

    state.set_fail("component.setActive(1)");
    assert!(!effect.reactivate(44_100));
    let (starts, processes) = (
        state.count("processor.setProcessing(1)"),
        state.count("processor.process"),
    );
    for _ in 0..3 {
        let mut block = vec![0.25f32; 64 * 2];
        effect.process(&mut block, 2, 44_100);
        assert!(block.iter().all(|&v| v == 0.25), "dry");
    }
    assert_eq!(
        state.count("processor.process"),
        processes,
        "never processed"
    );
    assert_eq!(state.count("processor.setProcessing(1)"), starts);

    state.clear_fail();
    assert!(effect.reactivate(44_100));
    let after_warm_up = state.count("processor.process");
    effect.process(&mut block, 2, 44_100);
    assert_eq!(state.count("processor.process"), after_warm_up + 1);
}

/// A refused setup, or a refused start, also shuts the gate.
#[test]
fn a_refused_setup_or_start_shuts_the_gate_too() {
    for fail in ["processor.setupProcessing", "processor.setProcessing(1)"] {
        let state = FakeState::new(config(true));
        let (mut effect, _gui) = fake_effect(&state);
        state.set_fail(fail);
        assert!(!effect.reactivate(44_100), "{fail}");
        let processes = state.count("processor.process");
        let mut block = vec![0.25f32; 64 * 2];
        effect.process(&mut block, 2, 44_100);
        assert!(block.iter().all(|&v| v == 0.25), "{fail}");
        assert_eq!(state.count("processor.process"), processes, "{fail}");
    }
}

/// The same for an instrument: silent, nothing delivered, notes dropped,
/// and it plays again after a good activation.
#[test]
fn an_instrument_whose_reactivation_is_refused_is_silent_and_recovers() {
    let state = FakeState::new(config(false));
    let (mut instrument, _gui) = fake_instrument(&state);
    let transport = crate::instrument::TransportInfo::default();
    state.set_fail("component.setActive(1)");
    assert!(!instrument.reactivate(44_100));
    let processes = state.count("processor.process");
    instrument.note_on(60, 100);
    let mut out = vec![0.0f32; 64 * 2];
    instrument.render(&mut out, 2, 44_100, 1.0, 1.0, &transport);
    instrument.reset();
    assert!(out.iter().all(|&v| v == 0.0), "silent");
    assert_eq!(state.count("processor.process"), processes);

    state.clear_fail();
    assert!(instrument.reactivate(44_100));
    let after_warm_up = state.count("processor.process");
    instrument.render(&mut out, 2, 44_100, 1.0, 1.0, &transport);
    assert_eq!(state.count("processor.process"), after_warm_up + 1);
}

// ---- E7: a save waits for pending param values ---------------------------

/// What `getState` returned, as the value the fake's `process` applied.
pub(super) fn saved_value(gui: &Vst3Gui) -> Option<f64> {
    let bytes = gui.get_component_state()?;
    Some(f64::from_le_bytes(bytes.try_into().ok()?))
}

/// Runs `block` on a stand-in audio thread (a heartbeat bump per call)
/// while `f` runs on this one.
fn with_audio_thread<T: Send + 'static, R>(
    mut audio: T,
    block: impl Fn(&mut T) + Send + 'static,
    f: impl FnOnce(&std::sync::atomic::AtomicU64) -> R,
) -> R {
    let heartbeat = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let thread = {
        let (heartbeat, stop) = (heartbeat.clone(), stop.clone());
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                block(&mut audio);
                heartbeat.fetch_add(1, Ordering::Relaxed);
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        })
    };
    let result = f(&heartbeat);
    stop.store(true, Ordering::Relaxed);
    thread.join().unwrap();
    result
}

/// A param changed just before a save is in the saved state, not the stale
/// one: the save waited for the next block to deliver it.
#[test]
fn a_save_holds_the_delivered_value_not_the_stale_one() {
    let state = FakeState::new(config(true));
    let loaded = load(&state, None, BusKind::Audio).expect("the fake loads");
    let parts = unsafe { loaded.finish(48_000, 256) };
    let controls = parts.controls.clone();
    let effect = Vst3Effect::assemble(parts.core, None, 48_000, 256, parts.param_ids, parts.params);
    let gui = parts.gui;
    assert_eq!(saved_value(&gui), None, "nothing delivered yet");
    controls[0].value.set(0.625);
    let saved = with_audio_thread(
        effect,
        |e| {
            let mut block = vec![0.0f32; 64 * 2];
            e.process(&mut block, 2, 48_000);
        },
        |heartbeat| {
            assert!(gui.await_param_delivery(heartbeat), "acknowledged in time");
            saved_value(&gui)
        },
    );
    assert_eq!(saved, Some(0.625));
}

/// A slot the host may not call acknowledges without being called: a
/// bypassed one (never processed, only visited) and an inactive one.
#[test]
fn a_slot_that_may_not_be_called_acknowledges_without_a_call() {
    let state = FakeState::new(config(true));
    let (mut effect, gui) = fake_effect(&state);
    let processes = state.count("processor.process");
    // Bypassed: the chain visits instead of processing.
    let request = gui_request(&effect);
    effect.deliver_pending_params();
    assert_eq!(effect.core.param_delivery.acknowledged(), request);
    // Inactive: process itself acknowledges.
    state.set_fail("component.setActive(1)");
    assert!(!effect.reactivate(44_100));
    let request = gui_request(&effect);
    let mut block = vec![0.5f32; 64 * 2];
    effect.process(&mut block, 2, 44_100);
    assert_eq!(effect.core.param_delivery.acknowledged(), request);
    assert_eq!(state.count("processor.process"), processes, "never called");
    drop(gui);
}

fn gui_request(effect: &Vst3Effect) -> u64 {
    effect.core.param_delivery.request_delivery()
}

/// No allocation on the audio side of the handshake (the fake's own call
/// log allocates, so `process` is not inside the count).
#[test]
fn the_audio_side_of_the_handshake_does_not_allocate() {
    let state = FakeState::new(config(true));
    let (mut effect, _gui) = fake_effect(&state);
    let (allocs, frees) = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    for _ in 0..100 {
        effect.core.param_delivery.request_delivery();
        effect.deliver_pending_params();
    }
    assert_eq!(alloc_counter::thread_alloc_count(), allocs);
    assert_eq!(alloc_counter::thread_free_count(), frees);
}
