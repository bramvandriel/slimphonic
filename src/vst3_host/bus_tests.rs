//! V4: the bus model against the fake plugin with configurable buses --
//! what `setBusArrangements` asked for, which buses were switched on, and
//! that `process` gets a real buffer for every declared bus.

use super::fake_plugin::{self, load, FakeState};
use super::lifecycle_tests::{config, fake_effect, fake_instrument};
use super::*;
use std::sync::atomic::Ordering;

const MAIN: i32 = BUS_TYPE_MAIN;
const AUX: i32 = BUS_TYPE_AUX;

fn effect_state(audio_in: Vec<(i32, i32)>, audio_out: Vec<i32>, refuse: bool) -> Arc<FakeState> {
    let state = FakeState::new(config(true));
    {
        let mut layout = state.layout.lock().unwrap();
        layout.audio_in = audio_in;
        layout.audio_out = audio_out;
        layout.refuse_arrangement = refuse;
    }
    state.record_buses.store(true, Ordering::Relaxed);
    state
}

fn last_block(state: &FakeState) -> fake_plugin::BlockBuses {
    state
        .bus_blocks
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find(|b| !b.inputs.is_empty() || !b.outputs.is_empty())
        .expect("a block with buses")
        .clone()
}

fn stereo_block(left: f32, right: f32) -> Vec<f32> {
    (0..64).flat_map(|_| [left, right]).collect()
}

#[test]
fn a_mono_input_gets_the_downmix_and_stereo_was_asked_for_the_output() {
    let state = effect_state(vec![(1, MAIN)], vec![2], false);
    let (mut effect, _gui) = fake_effect(&state);
    assert_eq!(
        *state.requested.lock().unwrap(),
        vec![SPEAKER_ARR_MONO, SPEAKER_ARR_STEREO]
    );
    effect.process(&mut stereo_block(0.2, 0.6), 2, 48_000);
    let block = last_block(&state);
    assert_eq!(block.inputs.len(), 1);
    let input = &block.inputs[0];
    assert_eq!((input.channels, input.silence_flags), (1, 0));
    assert!(input.samples[0].iter().all(|&s| (s - 0.4).abs() < 1e-6));
    assert_eq!(state.count("component.activateBus(audio-in,1)"), 1);
}

#[test]
fn a_mono_output_is_duplicated_to_both_channels() {
    let state = effect_state(vec![(2, MAIN)], vec![1], true);
    *state.out_fill.lock().unwrap() = Some(0.5);
    let (mut effect, _gui) = fake_effect(&state);
    let mut buffer = stereo_block(0.0, 0.0);
    effect.process(&mut buffer, 2, 48_000);
    assert!(buffer.iter().all(|&s| s == 0.5));
}

#[test]
fn the_output_is_cleared_before_the_plugin_runs() {
    let state = effect_state(vec![(2, MAIN)], vec![2], false);
    let (mut effect, _gui) = fake_effect(&state);
    let mut buffer = stereo_block(0.3, 0.3);
    // The fake writes nothing: only the host's clearing keeps stale
    // samples out of the result.
    effect.process(&mut buffer, 2, 48_000);
    assert!(buffer.iter().all(|&s| s == 0.0));
}

#[test]
fn the_sidechain_bus_gets_the_source_audio_or_silence() {
    let state = effect_state(vec![(2, MAIN), (2, AUX)], vec![2], false);
    let (mut effect, _gui) = fake_effect(&state);
    assert!(effect.has_sidechain_port());
    assert_eq!(state.count("component.activateBus(audio-in#1,1)"), 1);

    let source = stereo_block(0.25, -0.5);
    effect.process_with_sidechain(&mut stereo_block(0.1, 0.1), Some(&source), 2, 48_000);
    let block = last_block(&state);
    assert_eq!(block.inputs.len(), 2);
    assert_eq!(block.inputs[1].silence_flags, 0);
    assert!(block.inputs[1].samples[0].iter().all(|&s| s == 0.25));
    assert!(block.inputs[1].samples[1].iter().all(|&s| s == -0.5));

    // No source: the bus stays, silent and flagged.
    effect.process_with_sidechain(&mut stereo_block(0.1, 0.1), None, 2, 48_000);
    let bus = &last_block(&state).inputs[1];
    assert_eq!(bus.silence_flags, 0b11);
    assert!(bus.samples.iter().flatten().all(|&s| s == 0.0));

    // A silent main input is flagged too.
    effect.process_with_sidechain(&mut stereo_block(0.0, 0.0), None, 2, 48_000);
    assert_eq!(last_block(&state).inputs[0].silence_flags, 0b11);
}

#[test]
fn every_declared_bus_has_a_real_buffer_and_the_extra_ones_are_off_and_silent() {
    let state = effect_state(vec![(2, MAIN), (2, AUX), (4, AUX)], vec![2, 6], false);
    state.scribble_inputs.store(true, Ordering::Relaxed);
    let (mut effect, _gui) = fake_effect(&state);
    assert_eq!(state.count("component.activateBus(audio-in#2,0)"), 1);
    assert_eq!(state.count("component.activateBus(audio-out#1,0)"), 1);
    assert_eq!(state.count("component.activateBus(audio-out,1)"), 1);
    for _ in 0..2 {
        effect.process(&mut stereo_block(0.1, 0.1), 2, 48_000);
        let block = last_block(&state);
        assert_eq!(block.inputs.len(), 3);
        assert_eq!(block.outputs.len(), 2);
        assert_eq!(
            block.inputs.iter().map(|b| b.channels).collect::<Vec<_>>(),
            [2, 2, 4]
        );
        assert_eq!(block.outputs[1].channels, 6);
        assert!(block
            .inputs
            .iter()
            .chain(&block.outputs)
            .all(|b| b.non_null));
        // The plugin scribbled over its inputs last block; they are silent again.
        assert!(block.inputs[1].samples.iter().flatten().all(|&s| s == 0.0));
        assert_eq!(block.inputs[2].silence_flags, 0b1111);
        assert!(block.inputs[2].samples.iter().flatten().all(|&s| s == 0.0));
    }
}

#[test]
fn an_instrument_gets_silent_buffers_for_the_inputs_it_declares() {
    let state = FakeState::new(config(false));
    {
        let mut layout = state.layout.lock().unwrap();
        layout.audio_in = vec![(2, MAIN), (2, AUX)];
        layout.audio_out = vec![2, 2];
    }
    state.record_buses.store(true, Ordering::Relaxed);
    let (mut instrument, _gui) = fake_instrument(&state);
    instrument.render(
        &mut vec![0.0; 128],
        2,
        48_000,
        1.0,
        1.0,
        &TransportInfo::default(),
    );
    let block = last_block(&state);
    assert_eq!((block.inputs.len(), block.outputs.len()), (2, 2));
    assert!(block
        .inputs
        .iter()
        .all(|b| b.non_null && b.silence_flags == 0b11));
    assert_eq!(state.count("component.activateBus(audio-in,0)"), 1);
    assert_eq!(state.count("component.activateBus(event-in,1)"), 1);
}

#[test]
fn a_refused_arrangement_falls_back_to_what_the_plugin_has() {
    // Main input stays mono: still fed, with the downmix.
    let state = effect_state(vec![(1, MAIN)], vec![2], true);
    let (mut effect, _gui) = fake_effect(&state);
    assert_eq!(state.count("processor.setBusArrangements"), 1);
    effect.process(&mut stereo_block(0.2, 0.6), 2, 48_000);
    assert_eq!(last_block(&state).inputs[0].channels, 1);

    // A 6-channel main input it won't change: switched off, silent, but
    // still counted with its real channel count.
    let state = effect_state(vec![(6, MAIN)], vec![2], true);
    let (mut effect, _gui) = fake_effect(&state);
    assert_eq!(state.count("component.activateBus(audio-in,0)"), 1);
    effect.process(&mut stereo_block(0.2, 0.6), 2, 48_000);
    let bus = &last_block(&state).inputs[0];
    assert_eq!(
        (bus.channels, bus.silence_flags, bus.non_null),
        (6, 0b11_1111, true)
    );
    assert!(bus.samples.iter().flatten().all(|&s| s == 0.0));

    // A main output that stays 6-channel can't be served.
    let state = effect_state(vec![(2, MAIN)], vec![6], true);
    assert!(load(&state, None, BusKind::Audio)
        .err()
        .is_some_and(|e| e.contains("main output")));
    assert!(state.all_released());
}

#[test]
fn a_plugin_declaring_too_many_buses_or_channels_is_refused() {
    let state = effect_state(vec![(2, MAIN); MAX_BUSES + 1], vec![2], false);
    assert!(load(&state, None, BusKind::Audio).is_err());
    assert!(state.all_released());
    let state = effect_state(vec![(2, MAIN)], vec![MAX_CHANNELS as i32 + 1], false);
    assert!(load(&state, None, BusKind::Audio).is_err());
    assert!(state.all_released());
}

#[test]
fn processing_with_extra_buses_and_a_sidechain_does_not_allocate() {
    let state = effect_state(vec![(2, MAIN), (2, AUX), (4, AUX)], vec![2, 6], false);
    let (mut effect, _gui) = fake_effect(&state);
    state.quiet.store(true, Ordering::Relaxed);
    let mut block = stereo_block(0.1, 0.2);
    let source = stereo_block(0.3, 0.4);
    effect.process_with_sidechain(&mut block, Some(&source), 2, 48_000);
    let counts = || {
        (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        )
    };
    let before = counts();
    for _ in 0..100 {
        effect.process_with_sidechain(&mut block, Some(&source), 2, 48_000);
        effect.process(&mut block, 2, 48_000);
    }
    assert_eq!(counts(), before);
}
