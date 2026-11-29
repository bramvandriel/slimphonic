//! V8: parameter presentation and the plugin's own bypass, against the
//! fake VST3 plugin through its real interfaces: step counts, lists, units
//! and program changes as the generic panel reads them, value text both
//! ways through `NativeGui`, and the slot's Bypass driving a `kIsBypass`
//! param while the plugin keeps being processed.

use super::fake_plugin::{FakeConfig, FakeState, PARAM_IDS};
use super::restart::tests::{serve, slot_for, slot_for_saved};
use super::*;
use crate::effects::{EffectChain, EffectSlot};
use crate::plugin_gui::NativeGui;
use std::sync::atomic::Ordering;

const BLOCK: usize = 256;

fn fake() -> Arc<FakeState> {
    FakeState::new(FakeConfig {
        split: false,
        audio_in: true,
    })
}

/// A fake whose two params are presented as `presentation` ((stepCount,
/// added flags, unitId) each).
fn presented(presentation: [(i32, i32, i32); 2]) -> Arc<FakeState> {
    let state = fake();
    state
        .param_flags
        .store(PARAM_CAN_AUTOMATE, Ordering::SeqCst);
    *state.param_presentation.lock().unwrap() = presentation.to_vec();
    state
}

/// One block of the slot's chain, as the audio thread.
fn chain_block(chain: &EffectChain) {
    let mut buffer = vec![0.0f32; BLOCK * 2];
    let mut scratch = Vec::new();
    crate::lock::as_audio_thread(|| {
        chain.process(
            &mut buffer,
            2,
            48_000,
            &TransportInfo::default(),
            0,
            crate::effects::InputLateness::NONE,
            &mut scratch,
            &mut |_, _| None,
        );
    });
}

fn with_gui<R>(slot: &EffectSlot, f: impl FnOnce(&mut Vst3Gui) -> R) -> R {
    slot.with_native_gui_mut(|gui| f(gui.as_vst3_gui_mut().expect("a VST3 slot")))
        .expect("a GUI half")
}

/// A step count makes a param stepped with that many steps, `kIsList` an
/// enum, and the unit its module, one parent up ("Osc/Filter").
#[test]
fn steps_lists_and_units_reach_the_controls() {
    let state = presented([(4, 0, 2), (3, PARAM_IS_LIST, 3)]);
    *state.units.lock().unwrap() = vec![
        (ROOT_UNIT_ID, NO_PARENT_UNIT_ID, "Root"),
        (1, ROOT_UNIT_ID, "Osc"),
        (2, 1, "Filter"),
        (3, ROOT_UNIT_ID, "Amp"),
    ];
    let slot = slot_for(&state);
    let stepped = slot.controls[0].meta();
    assert!(stepped.flags.stepped() && !stepped.flags.is_enum());
    assert_eq!(stepped.step_count, 4);
    assert_eq!(stepped.step_size(0.0, 1.0), 0.25);
    assert_eq!(&*stepped.module, "Osc/Filter");
    let list = slot.controls[1].meta();
    assert!(list.flags.stepped() && list.flags.is_enum());
    assert_eq!(list.step_count, 3);
    assert_eq!(&*list.module, "Amp");
    assert!(slot.own_bypass().is_none());
}

/// A program-change param is hidden; a plugin without `IUnitInfo` has no
/// modules.
#[test]
fn a_program_change_is_hidden() {
    let state = presented([(127, PARAM_IS_PROGRAM_CHANGE | PARAM_IS_LIST, 0), (0, 0, 0)]);
    let slot = slot_for(&state);
    assert!(slot.controls[0].flags().hidden());
    assert!(!slot.controls[1].flags().hidden());
    assert!(slot.controls.iter().all(|c| c.meta().module.is_empty()));
}

/// The controller's text for a value (`getParamStringByValue`), asked
/// once per value; typed text read back through `getParamValueByString`;
/// a plugin without either gives none.
#[test]
fn value_text_comes_from_the_controller_both_ways() {
    let state = fake();
    let slot = slot_for(&state);
    with_gui(&slot, |gui| {
        assert_eq!(gui.param_text(0, 0.25), None, "not implemented");
        assert_eq!(gui.param_value_from_text(0, "100=0.5"), None);
    });
    state.value_text.store(true, Ordering::SeqCst);
    // A new text source: the titles change clears what was cached.
    state.request_restart(RESTART_PARAM_TITLES_CHANGED);
    assert_eq!(serve(&slot), None);
    with_gui(&slot, |gui| {
        let id = PARAM_IDS[0];
        assert_eq!(
            gui.param_text(0, 0.25).as_deref(),
            Some(&*format!("{id}=0.25"))
        );
        assert_eq!(
            gui.param_text(0, 0.25).as_deref(),
            Some(&*format!("{id}=0.25"))
        );
        assert_eq!(state.text_queries.load(Ordering::SeqCst), 1, "cached");
        assert_eq!(
            gui.param_text(0, 0.5).as_deref(),
            Some(&*format!("{id}=0.50"))
        );
        assert_eq!(state.text_queries.load(Ordering::SeqCst), 2);
        assert_eq!(
            gui.param_value_from_text(0, &format!("{id}=0.6")),
            Some(0.6)
        );
        assert_eq!(gui.param_value_from_text(0, "nonsense"), None);
        assert_eq!(gui.param_text(5, 0.5), None, "no such param");
    });
}

/// With a `kIsBypass` param the slot's Bypass is that param: the plugin
/// keeps being processed and gets the value, its latency still counts,
/// and the plugin's own change of it (its GUI) shows on the slot.
#[test]
fn the_slot_bypass_drives_the_plugins_own_bypass_param() {
    let state = presented([(0, 0, 0), (1, PARAM_IS_BYPASS, 0)]);
    state.latency.store(64, Ordering::SeqCst);
    state.record_midi.store(true, Ordering::SeqCst);
    *state.values.lock().unwrap() = [0.25, 0.0];
    let slot = slot_for(&state);
    assert!(!slot.is_bypassed());
    let bypass = slot.own_bypass().expect("its own bypass");
    assert!(std::ptr::eq(bypass, &slot.controls[1]));
    assert!(bypass.flags().stepped(), "a toggle");
    let chain = EffectChain::new();
    chain.edit(|slots| slots.push(slot.clone()));
    chain_block(&chain);
    let processed = state.count("processor.process");

    slot.toggle_bypass_by_user();
    assert!(slot.is_bypassed());
    assert_eq!(slot.controls[1].value.get(), 1.0);
    assert!(slot.controls[1].is_automation_overridden(), "a user edit");
    chain_block(&chain);
    assert_eq!(
        state.count("processor.process"),
        processed + 1,
        "still processed"
    );
    let block = state.blocks_seen.lock().unwrap().pop().unwrap();
    assert_eq!(block.points(PARAM_IDS[1]), Some(&[(0, 1.0)][..]));
    assert_eq!(chain.total_latency_samples(), 64, "latency-correct");

    // The controller learns the host's value, then the plugin's own GUI
    // turns it off again: the slot follows.
    assert_eq!(
        with_gui(&slot, |gui| gui.adopt_plugin_param_value(1, 1e-4)),
        None
    );
    assert_eq!(state.values.lock().unwrap()[1], 1.0);
    state.values.lock().unwrap()[1] = 0.0;
    assert_eq!(
        with_gui(&slot, |gui| gui.adopt_plugin_param_value(1, 1e-4)),
        Some(0.0)
    );
    assert!(!slot.is_bypassed());
    slot.set_bypassed(true);
    assert_eq!(slot.controls[1].value.get(), 1.0, "a load sets the param");
}

/// Without one, the slot's Bypass passes the signal dry: the plugin isn't
/// called and its latency drops out.
#[test]
fn without_its_own_bypass_the_slot_bypasses_dry() {
    let state = fake();
    state.latency.store(64, Ordering::SeqCst);
    let slot = slot_for(&state);
    assert!(slot.own_bypass().is_none());
    let chain = EffectChain::new();
    chain.edit(|slots| slots.push(slot.clone()));
    slot.toggle_bypass_by_user();
    assert!(slot.is_bypassed());
    // The plugin runs on through the 3 ms crossfade to its latency line, then sleeps.
    for _ in 0..(48_000 / BLOCK) {
        chain_block(&chain);
    }
    let processed = state.count("processor.process");
    chain_block(&chain);
    assert_eq!(state.count("processor.process"), processed);
    assert_eq!(
        chain.total_latency_samples(),
        64,
        "a dry slot keeps its latency"
    );
}

/// A plugin that gains a bypass param on `kParamTitlesChanged` takes the
/// slot's Bypass over, bypassed as the slot was.
#[test]
fn a_bypass_param_that_appears_takes_the_slot_bypass_over() {
    let state = presented([(0, 0, 0), (0, 0, 0)]);
    let slot = slot_for(&state);
    slot.set_bypassed(true);
    assert!(slot.passes_dry());
    state.param_presentation.lock().unwrap()[1] = (1, PARAM_IS_BYPASS, 0);
    state.request_restart(RESTART_PARAM_TITLES_CHANGED);
    assert_eq!(serve(&slot), None);
    assert!(slot.own_bypass().is_some());
    assert!(slot.is_bypassed() && !slot.passes_dry());
    assert_eq!(slot.controls[1].value.get(), 1.0);
}

/// A project load restores the plugin's state first (inside its bring-up)
/// and the slot's saved `bypassed` flag after it, as `load_effect_onto_chain`
/// and an undo rebuild do. With a `kIsBypass` param both carry the bypass;
/// saved together they agree, and should they not, the flag wins: the slot
/// reads it and the processor gets it at the next block.
#[test]
fn a_bypass_flag_applied_after_the_state_is_what_the_plugin_gets() {
    // (bypass in the saved component state, the saved flag)
    for (state_on, flag) in [(true, true), (false, true), (true, false), (false, false)] {
        let state = presented([(0, 0, 0), (1, PARAM_IS_BYPASS, 0)]);
        let saved = Vst3SavedState {
            component: vec![64, if state_on { 255 } else { 0 }],
            controller: None,
        };
        let slot = slot_for_saved(&state, Some(&saved));
        assert_eq!(slot.is_bypassed(), state_on, "read back from the state");
        slot.set_bypassed(flag);
        assert_eq!(slot.is_bypassed(), flag);
        assert!(!slot.passes_dry(), "the plugin bypasses itself");
        state.record_midi.store(true, Ordering::SeqCst);
        let chain = EffectChain::new();
        chain.edit(|slots| slots.push(slot.clone()));
        chain_block(&chain);
        let block = state.blocks_seen.lock().unwrap().pop().unwrap();
        let sent = block.points(PARAM_IDS[1]).map(|p| p.to_vec());
        if state_on == flag {
            assert_eq!(
                sent, None,
                "state {state_on}, flag {flag}: nothing to change"
            );
        } else {
            let on = if flag { 1.0 } else { 0.0 };
            assert_eq!(sent, Some(vec![(0, on)]), "state {state_on}, flag {flag}");
        }
    }
}
