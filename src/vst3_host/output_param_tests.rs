//! V7: the processor's output parameter changes, against the fake VST3
//! plugin through its real interfaces: the value reaches the main thread's
//! priority read (`NativeGui::next_dirty_param`), is adopted into the
//! control and the controller, and is never sent back to the processor.

use super::fake_plugin::{FakeState, PARAM_IDS};
use super::lifecycle_tests::{config, fake_effect, fake_instrument};
use super::*;
use crate::plugin_gui::NativeGui;
use std::sync::atomic::Ordering;

const BLOCK: usize = 256;
const EPSILON: f32 = 1e-4;

fn effect_block(effect: &mut Vst3Effect) {
    let mut buffer = vec![0.0f32; BLOCK * 2];
    crate::lock::as_audio_thread(|| effect.process(&mut buffer, 2, 48_000));
}

fn instrument_block(instrument: &mut Vst3Instrument) {
    let mut buffer = vec![0.0f32; BLOCK * 2];
    crate::lock::as_audio_thread(|| {
        instrument.render(&mut buffer, 2, 48_000, 1.0, 1.0, &TransportInfo::default());
    });
}

/// What the poll does for one instance: every dirty param, adopted.
fn poll_dirty(gui: &mut Vst3Gui) -> Vec<(usize, Option<f32>)> {
    let mut read = Vec::new();
    while let Some(index) = gui.next_dirty_param() {
        read.push((index, gui.adopt_plugin_param_value(index, EPSILON)));
    }
    read
}

/// The fake's controller value for parameter `i`.
fn controller_value(state: &FakeState, i: usize) -> f64 {
    state.values.lock().unwrap()[i]
}

/// An effect's processor reports a value: the param is read first, adopted
/// into the control and pushed to the controller, and the next block sends
/// the processor nothing (no echo).
#[test]
fn an_effect_output_change_is_read_first_and_adopted_without_an_echo() {
    let state = FakeState::new(config(true));
    let (mut effect, mut gui) = fake_effect(&state);
    state.record_midi.store(true, Ordering::SeqCst);
    *state.out_points.lock().unwrap() = vec![(PARAM_IDS[1], 10, 0.9)];
    effect_block(&mut effect);
    state.out_points.lock().unwrap().clear();

    assert_eq!(poll_dirty(&mut gui), [(1, Some(0.9))]);
    assert_eq!(gui.controls[1].value.get(), 0.9);
    assert!((controller_value(&state, 1) - 0.9).abs() < 1e-6);
    assert!(state.count("controller.setParamNormalized") >= 1);
    assert!(
        gui.controls[1].is_automation_overridden(),
        "the plugin's own move latches"
    );

    effect_block(&mut effect);
    let seen = state.blocks_seen.lock().unwrap().pop().expect("processed");
    assert!(seen.params.is_empty(), "not sent back: {:?}", seen.params);
    assert_eq!(poll_dirty(&mut gui), [], "taken once");
    // The controller already holds it: the round-robin read finds nothing.
    assert_eq!(gui.adopt_plugin_param_value(1, EPSILON), None);
}

/// What the processor reports in its first block (the warm-up, JUCE's
/// way) is where the control and the controller start: no override, no
/// read queued, nothing sent back.
#[test]
fn what_the_warm_up_reports_is_where_the_controls_start() {
    let state = FakeState::new(config(true));
    *state.out_points.lock().unwrap() = vec![(PARAM_IDS[0], 0, 0.6)];
    let (mut effect, mut gui) = fake_effect(&state);
    state.out_points.lock().unwrap().clear();
    assert_eq!(gui.controls[0].value.get(), 0.6);
    assert!(!gui.controls[0].is_automation_overridden());
    assert!((controller_value(&state, 0) - 0.6).abs() < 1e-6);
    assert_eq!(poll_dirty(&mut gui), []);
    state.record_midi.store(true, Ordering::SeqCst);
    effect_block(&mut effect);
    let seen = state.blocks_seen.lock().unwrap().pop().expect("processed");
    assert!(seen.params.is_empty(), "not sent back: {:?}", seen.params);
}

/// The same for an instrument, whose list also carries MIDI points.
#[test]
fn an_instrument_output_change_is_adopted_without_an_echo() {
    let state = FakeState::new(config(false));
    let (mut instrument, mut gui) = fake_instrument(&state);
    state.record_midi.store(true, Ordering::SeqCst);
    *state.out_points.lock().unwrap() = vec![(PARAM_IDS[0], 0, 0.1)];
    instrument_block(&mut instrument);
    state.out_points.lock().unwrap().clear();
    assert_eq!(poll_dirty(&mut gui), [(0, Some(0.1))]);
    assert!((controller_value(&state, 0) - 0.1).abs() < 1e-6);
    instrument_block(&mut instrument);
    let seen = state.blocks_seen.lock().unwrap().pop().expect("processed");
    assert!(seen.params.is_empty(), "not sent back: {:?}", seen.params);
}

/// A bypassed effect's zero-sample flush carries the output list too.
#[test]
fn a_flush_collects_output_changes() {
    let state = FakeState::new(config(true));
    let (mut effect, mut gui) = fake_effect(&state);
    *state.out_points.lock().unwrap() = vec![(PARAM_IDS[1], 0, 0.6)];
    gui.controls[0].value.set(0.4);
    crate::lock::as_audio_thread(|| effect.deliver_requested_params());
    state.out_points.lock().unwrap().clear();
    assert_eq!(poll_dirty(&mut gui), [(1, Some(0.6))]);
}

/// A host write still on its way wins over what the processor reported:
/// not adopted, and the controller gets the host's value.
#[test]
fn a_host_write_in_flight_wins_over_the_processor() {
    let state = FakeState::new(config(true));
    let (mut effect, mut gui) = fake_effect(&state);
    *state.out_points.lock().unwrap() = vec![(PARAM_IDS[0], 0, 0.8)];
    effect_block(&mut effect);
    gui.controls[0].value.set(0.3);
    assert_eq!(poll_dirty(&mut gui), [(0, None)]);
    assert_eq!(gui.controls[0].value.get(), 0.3);
    assert!((controller_value(&state, 0) - 0.3).abs() < 1e-6);
}

/// An id that isn't the plugin's and a non-finite value are refused; many
/// points on one parameter make one queue holding the last.
#[test]
fn unknown_ids_and_non_finite_values_are_refused() {
    let state = FakeState::new(config(true));
    let (mut effect, mut gui) = fake_effect(&state);
    *state.out_points.lock().unwrap() = vec![
        (999, 0, 0.5),
        (PARAM_IDS[0], 0, f64::NAN),
        (PARAM_IDS[1], 0, 0.2),
        (PARAM_IDS[1], 5, 0.3),
        (PARAM_IDS[1], 9, 0.4),
    ];
    effect_block(&mut effect);
    assert_eq!(state.out_refused.load(Ordering::SeqCst), 2);
    assert_eq!(poll_dirty(&mut gui), [(1, Some(0.4))]);
}

/// More changed params than the ring holds between two polls fall back to
/// one full pass: bounded, and every param still read.
#[test]
fn a_full_ring_falls_back_to_one_full_pass() {
    let state = FakeState::new(config(true));
    let (mut effect, mut gui) = fake_effect(&state);
    *state.out_points.lock().unwrap() = vec![(PARAM_IDS[0], 0, 0.6), (PARAM_IDS[1], 0, 0.7)];
    for _ in 0..40 {
        effect_block(&mut effect);
    }
    let read = poll_dirty(&mut gui);
    // 64 queued ids, then one pass over both params.
    assert_eq!(read.len(), 64 + 2, "{read:?}");
    let adopted: Vec<_> = read
        .iter()
        .filter_map(|&(i, v)| v.map(|v| (i, v)))
        .collect();
    assert_eq!(adopted, [(0, 0.6), (1, 0.7)]);
    assert_eq!(gui.next_dirty_param(), None);
}

/// Blocks with output changes, refused ones included, neither allocate
/// nor free on the audio thread.
#[test]
fn a_render_with_output_changes_does_not_allocate() {
    let state = FakeState::new(config(false));
    let (mut instrument, gui) = fake_instrument(&state);
    let mut points = vec![(PARAM_IDS[0], 3, 0.2), (PARAM_IDS[1], 7, 0.9)];
    points.extend((0..100).map(|i| (1000 + i, 0, 0.5)));
    *state.out_points.lock().unwrap() = points;
    state.quiet.store(true, Ordering::SeqCst);
    let mut buffer = vec![0.0f32; BLOCK * 2];
    let transport = TransportInfo::default();
    let mut run = |instrument: &mut Vst3Instrument, value: f32| {
        crate::lock::as_audio_thread(|| {
            let (allocs, frees) = (
                alloc_counter::thread_alloc_count(),
                alloc_counter::thread_free_count(),
            );
            gui.controls[1].value.set(value);
            for _ in 0..4 {
                instrument.render(&mut buffer, 2, 48_000, 1.0, 1.0, &transport);
            }
            instrument.deliver_requested_params();
            (
                alloc_counter::thread_alloc_count() - allocs,
                alloc_counter::thread_free_count() - frees,
            )
        })
    };
    run(&mut instrument, 0.1);
    assert_eq!(run(&mut instrument, 0.2), (0, 0));
    assert!(state.out_refused.load(Ordering::SeqCst) >= 100);
}
