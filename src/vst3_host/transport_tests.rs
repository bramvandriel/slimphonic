//! V3: the `ProcessContext` every block carries, and the zero-sample flush
//! for a plugin that isn't processed (bypassed, muted, no stream at all).

use super::fake_plugin::{FakeState, ProcessSeen};
use super::lifecycle_tests::{config, fake_effect, fake_instrument, saved_value};
use super::*;
use std::sync::atomic::Ordering;

fn info(tempo: f32, num: u32, den: u32, beats: f64, loop_len: f64) -> TransportInfo {
    TransportInfo {
        tempo_bpm: tempo,
        time_sig_num: num,
        time_sig_den: den,
        playing: true,
        song_pos_beats: beats,
        loop_end_beats: loop_len,
        playhead_samples: (beats * 60.0 / tempo as f64 * 48_000.0) as u64,
        frame_clock: 1_000_000,
        ..Default::default()
    }
}

#[test]
fn the_context_carries_tempo_signature_positions_and_loop() {
    let flags_always = PROCESS_CONTEXT_PROJECT_TIME_MUSIC_VALID
        | PROCESS_CONTEXT_BAR_POSITION_VALID
        | PROCESS_CONTEXT_CONT_TIME_VALID
        | PROCESS_CONTEXT_TEMPO_VALID
        | PROCESS_CONTEXT_TIME_SIG_VALID;
    // Stopped, not looping.
    let mut t = info(90.0, 4, 4, 5.5, 0.0);
    t.playing = false;
    let c = process_context(&t, 77, 44_100.0);
    assert_eq!(c.state, flags_always);
    assert_eq!((c.tempo, c.sample_rate), (90.0, 44_100.0));
    assert_eq!((c.time_sig_numerator, c.time_sig_denominator), (4, 4));
    assert_eq!(
        (c.project_time_samples, c.continuous_time_samples),
        (77, 1_000_000)
    );
    assert_eq!((c.project_time_music, c.bar_position_music), (5.5, 4.0));
    // Playing and looping a range that starts past the song start.
    let mut t = info(140.0, 3, 4, 7.25, 16.0);
    t.loop_start_beats = 6.0;
    let c = process_context(&t, 5, 48_000.0);
    assert_eq!(
        c.state,
        flags_always
            | PROCESS_CONTEXT_PLAYING
            | PROCESS_CONTEXT_CYCLE_ACTIVE
            | PROCESS_CONTEXT_CYCLE_VALID
    );
    assert_eq!((c.cycle_start_music, c.cycle_end_music), (6.0, 16.0));
    assert_eq!((c.bar_position_music, c.project_time_music), (6.0, 7.25));
    // Recording: the engine never wraps, so the cycle is valid but not
    // active.
    t.recording = true;
    t.no_wrap = true;
    let c = process_context(&t, 5, 48_000.0);
    assert_eq!(
        c.state,
        flags_always
            | PROCESS_CONTEXT_PLAYING
            | PROCESS_CONTEXT_RECORDING
            | PROCESS_CONTEXT_CYCLE_VALID
    );
    assert_eq!((c.cycle_start_music, c.cycle_end_music), (6.0, 16.0));
    // Bars are true bars in quarters (`time_signature::quarters_per_bar`;
    // until 2026-10-15 a bar was `time_sig_num` quarters whatever the
    // denominator): 7/8 bars start every 3.5 quarters, 6/8 every 3.
    let c = process_context(&info(120.0, 7, 8, 15.0, 0.0), 0, 48_000.0);
    assert_eq!((c.time_sig_numerator, c.time_sig_denominator), (7, 8));
    assert_eq!(c.bar_position_music, 14.0);
    let c = process_context(&info(120.0, 7, 8, 13.99, 0.0), 0, 48_000.0);
    assert_eq!(c.bar_position_music, 10.5);
    let c = process_context(&info(120.0, 6, 8, 13.0, 0.0), 0, 48_000.0);
    assert_eq!((c.time_sig_numerator, c.time_sig_denominator), (6, 8));
    assert_eq!(c.bar_position_music, 12.0);
    let c = process_context(&info(120.0, 6, 8, 11.5, 0.0), 0, 48_000.0);
    assert_eq!(c.bar_position_music, 9.0);
    // No system time (a block rendered outside the engine): no valid flag.
    assert_eq!(
        (c.system_time, c.state & PROCESS_CONTEXT_SYSTEM_TIME_VALID),
        (0, 0)
    );
    let mut t = info(120.0, 4, 4, 0.0, 0.0);
    t.system_time_ns = 123;
    let c = process_context(&t, 0, 48_000.0);
    assert_eq!(c.system_time, 123);
    assert_ne!(c.state & PROCESS_CONTEXT_SYSTEM_TIME_VALID, 0);
}

fn last(state: &FakeState) -> ProcessSeen {
    *state.processes.lock().unwrap().last().expect("a process")
}

#[test]
fn an_effect_and_an_instrument_hand_the_plugin_the_blocks_context() {
    for t in [
        info(120.0, 4, 4, 0.0, 16.0),
        info(93.5, 7, 8, 15.0, 28.0),
        info(60.0, 3, 4, 100.25, 0.0),
    ] {
        // The engine's clock at the block start reaches the plugin.
        let t = TransportInfo {
            system_time_ns: 7_000_000_123,
            ..t
        };
        let expected = process_context(&t, t.playhead_samples, 48_000.0);
        let state = FakeState::new(config(true));
        let (mut effect, _gui) = fake_effect(&state);
        effect.set_transport(&t, t.playhead_samples);
        effect.process(&mut vec![0.1f32; 64 * 2], 2, 48_000);
        assert_eq!(last(&state).context, Some(expected));
        assert_eq!(expected.system_time, 7_000_000_123);

        let state = FakeState::new(config(false));
        let (mut instrument, _gui) = fake_instrument(&state);
        instrument.render(&mut vec![0.0f32; 64 * 2], 2, 48_000, 1.0, 1.0, &t);
        assert_eq!(last(&state).context, Some(expected));
    }
}

fn zero_channel_flush(seen: ProcessSeen) {
    assert_eq!(seen.num_samples, 0);
    assert!(seen.lists_non_null, "bus and event lists are never null");
    assert_eq!((seen.in0_channels, seen.out0_channels), (0, 0));
    assert_eq!((seen.num_inputs, seen.num_outputs), (0, 0));
}

#[test]
fn a_bypassed_slot_gets_its_pending_value_by_a_zero_sample_flush() {
    let state = FakeState::new(config(true));
    let (mut effect, gui) = fake_effect(&state);
    let controls = gui.controls.clone();
    controls[0].value.set(0.625);
    assert_eq!(saved_value(&gui), None);
    effect.deliver_pending_params();
    zero_channel_flush(last(&state));
    assert_eq!(saved_value(&gui), Some(0.625));
    // Nothing pending any more: a visit does not call in again.
    let calls = state.count("processor.process");
    effect.deliver_pending_params();
    assert_eq!(state.count("processor.process"), calls);

    let state = FakeState::new(config(false));
    let (mut instrument, gui) = fake_instrument(&state);
    gui.controls[0].value.set(0.375);
    instrument.deliver_pending_params();
    zero_channel_flush(last(&state));
    assert_eq!(saved_value(&gui), Some(0.375));
}

#[test]
fn a_save_with_no_stream_holds_the_delivered_value() {
    let state = FakeState::new(config(true));
    let (mut effect, gui) = fake_effect(&state);
    gui.controls[0].value.set(0.875);
    effect.flush_pending_params_offline();
    zero_channel_flush(last(&state));
    assert_eq!(saved_value(&gui), Some(0.875));

    let state = FakeState::new(config(false));
    let (mut instrument, gui) = fake_instrument(&state);
    gui.controls[0].value.set(0.125);
    instrument.flush_pending_params_offline();
    assert_eq!(saved_value(&gui), Some(0.125));
}

#[test]
fn the_flush_is_not_made_into_a_plugin_that_may_not_be_called() {
    let state = FakeState::new(config(true));
    let (mut effect, gui) = fake_effect(&state);
    state.set_fail("component.setActive(1)");
    assert!(!effect.reactivate(44_100));
    let calls = state.count("processor.process");
    gui.controls[0].value.set(0.5);
    effect.flush_pending_params_offline();
    effect.deliver_pending_params();
    assert_eq!(state.count("processor.process"), calls);
}

#[test]
fn the_block_context_and_the_flush_do_not_allocate() {
    let state = FakeState::new(config(true));
    let (mut effect, gui) = fake_effect(&state);
    let (mut instrument, _igui) = fake_instrument(&FakeState::new(config(false)));
    state.quiet.store(true, Ordering::Relaxed);
    let t = info(120.0, 7, 8, 15.0, 28.0);
    let mut block = vec![0.1f32; 64 * 2];
    // Warm the first-use paths, then count.
    effect.set_transport(&t, 1);
    effect.process(&mut block, 2, 48_000);
    let counts = || {
        (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        )
    };
    let before = counts();
    for i in 0..100 {
        effect.set_transport(&t, i);
        effect.process(&mut block, 2, 48_000);
        gui.controls[0].value.set(i as f32 / 100.0);
        effect.deliver_pending_params();
    }
    assert_eq!(counts(), before);
    let _ = &mut instrument;
}
