//! Letting a plugin sleep (`sleep.rs`, `plugin_sleep.rs`), against the fake
//! CLAP plugin: when it sleeps, what wakes it, the spec's stop/start
//! pairing, and that nothing it would have played is lost or moved.

use super::super::fake_plugin::{fake_effect_sized, fake_instrument, FakeState};
use super::*;
use crate::instrument::{Instrument, TransportInfo};

const BLOCK: usize = 64;
const RATE: u32 = 48_000;
/// `QUIET_SECONDS` at `RATE` in `BLOCK`s: 4800 frames, 75 blocks.
const QUIET_BLOCKS: usize = 75;
const STEREO_MAIN: (u32, u32) = (2, CLAP_AUDIO_PORT_IS_MAIN);

fn transport() -> TransportInfo {
    TransportInfo {
        tempo_bpm: 120.0,
        time_sig_num: 4,
        time_sig_den: 4,
        ..Default::default()
    }
}

fn synth(status: i32) -> (Arc<FakeState>, Box<dyn Instrument>) {
    let state = Arc::new(FakeState::default());
    state.set_status(status);
    let (instrument, _) = fake_instrument(state.clone(), "Fake Synth", BLOCK);
    (state, instrument)
}

fn fx(status: i32) -> (Arc<FakeState>, Box<dyn Effect>) {
    let state = Arc::new(FakeState::default());
    state.answers.lock_ignore_poison().push(c"clap.audio-ports");
    state.answers.lock_ignore_poison().push(c"clap.tail");
    *state.ports_in.lock_ignore_poison() = vec![STEREO_MAIN];
    *state.ports_out.lock_ignore_poison() = vec![STEREO_MAIN];
    state.set_status(status);
    let (effect, _) = fake_effect_sized(state.clone(), "Fake FX", BLOCK);
    (state, effect)
}

fn count(n: &std::sync::atomic::AtomicUsize) -> usize {
    n.load(Ordering::Relaxed)
}

fn no_bad_calls(state: &FakeState) {
    assert_eq!(count(&state.bad_calls), 0, "spec violations");
    assert_eq!(
        count(&state.stops_on_main_thread),
        0,
        "stop_processing is [audio-thread]"
    );
}

/// One block of the instrument, as the audio thread: its stereo output.
fn render(instrument: &mut Box<dyn Instrument>, transport: &TransportInfo) -> Vec<f32> {
    let mut out = vec![0.0f32; BLOCK * 2];
    crate::audio_role::run_as_audio_role(|| {
        instrument.render(&mut out, 2, RATE, 1.0, 1.0, transport)
    });
    out
}

fn clap_instrument(instrument: &mut Box<dyn Instrument>) -> &mut ClapInstrument {
    instrument
        .as_any_mut()
        .downcast_mut::<ClapInstrument>()
        .unwrap()
}

fn asleep(instrument: &mut Box<dyn Instrument>) -> bool {
    let i = clap_instrument(instrument);
    let asleep = i.is_asleep_for_test();
    assert_eq!(asleep, i.readouts.is_asleep(), "the readout follows");
    asleep
}

/// One block of the effect, as the audio thread, on `input` (interleaved
/// stereo): the buffer it leaves.
fn process(effect: &mut Box<dyn Effect>, input: &[f32]) -> Vec<f32> {
    let mut buffer = input.to_vec();
    crate::audio_role::run_as_audio_role(|| {
        effect.set_transport(&transport(), 0);
        effect.process(&mut buffer, 2, RATE);
    });
    buffer
}

fn effect_asleep(effect: &mut Box<dyn Effect>) -> bool {
    let e = effect.as_any_mut().downcast_mut::<ClapEffect>().unwrap();
    let asleep = e.is_asleep_for_test();
    assert_eq!(asleep, e.readouts.is_asleep(), "the readout follows");
    asleep
}

/// An instrument that returns `CONTINUE_IF_NOT_QUIET` sleeps once its
/// output has been quiet for a tenth of a second (`stop_processing` then,
/// on the audio thread), isn't processed while asleep, and a note wakes it
/// (`start_processing`) in the block it lands in: its first sample on the
/// note's own frame, the output the same as from one that never slept.
#[test]
fn an_instrument_sleeps_after_a_quiet_tenth_and_a_note_wakes_it_on_its_frame() {
    let (state, mut sleeper) = synth(CLAP_PROCESS_CONTINUE_IF_NOT_QUIET);
    let (_, mut awake) = synth(CLAP_PROCESS_CONTINUE);
    let t = transport();
    for block in 0..QUIET_BLOCKS {
        assert!(!asleep(&mut sleeper), "awake in block {block}");
        assert_eq!(render(&mut sleeper, &t), render(&mut awake, &t));
    }
    assert!(
        asleep(&mut sleeper),
        "asleep after {QUIET_BLOCKS} quiet blocks"
    );
    assert_eq!(count(&state.stops), 1);
    let processed = count(&state.processes);
    for _ in 0..10 {
        assert_eq!(render(&mut sleeper, &t), render(&mut awake, &t));
    }
    assert_eq!(count(&state.processes), processed, "not processed asleep");

    for i in [&mut sleeper, &mut awake] {
        i.note_on_at(60, 127, 0, 17, false);
    }
    let woken = render(&mut sleeper, &t);
    assert_eq!(woken, render(&mut awake, &t), "nothing lost or moved");
    assert!(woken[..17 * 2].iter().all(|&s| s == 0.0));
    assert!(woken[17 * 2..].iter().all(|&s| s == 1.0), "{woken:?}");
    assert!(!asleep(&mut sleeper));
    assert_eq!(count(&state.starts), 2, "the load's start and the wake");
    assert_eq!(count(&state.processes), processed + 1);
    // Sounding, it stays awake; released, it sleeps again a tenth later.
    for _ in 0..QUIET_BLOCKS * 2 {
        render(&mut sleeper, &t);
    }
    assert!(!asleep(&mut sleeper));
    sleeper.note_off_at(60, 0, 0, 0, false);
    // The note-off's block has input; the quiet tenth starts after it.
    for _ in 0..=QUIET_BLOCKS {
        render(&mut sleeper, &t);
    }
    assert!(asleep(&mut sleeper));
    assert_eq!((count(&state.starts), count(&state.stops)), (2, 2));
    drop(sleeper);
    // Dropped asleep: no second stop.
    assert_eq!(count(&state.stops), 2);
    no_bad_calls(&state);
}

/// A plugin that returns `CONTINUE` is never put to sleep, however quiet.
#[test]
fn a_continue_plugin_never_sleeps() {
    let (state, mut instrument) = synth(CLAP_PROCESS_CONTINUE);
    for _ in 0..QUIET_BLOCKS * 4 {
        render(&mut instrument, &transport());
    }
    assert!(!asleep(&mut instrument));
    assert_eq!(count(&state.stops), 0);
    let (fx_state, mut effect) = fx(CLAP_PROCESS_CONTINUE);
    for _ in 0..QUIET_BLOCKS * 4 {
        process(&mut effect, &[0.0; BLOCK * 2]);
    }
    assert!(!effect_asleep(&mut effect));
    assert_eq!(count(&fx_state.stops), 0);
    no_bad_calls(&state);
    no_bad_calls(&fx_state);
}

/// Puts the instrument to sleep (`SLEEP`: on its first quiet block).
fn asleep_synth() -> (Arc<FakeState>, Box<dyn Instrument>) {
    let (state, mut instrument) = synth(CLAP_PROCESS_SLEEP);
    render(&mut instrument, &transport());
    assert!(asleep(&mut instrument));
    (state, instrument)
}

/// The plugin's own `request_process` (from any thread) wakes it for the
/// next block.
#[test]
fn request_process_wakes_a_sleeping_plugin() {
    let (state, mut instrument) = asleep_synth();
    let processed = count(&state.processes);
    render(&mut instrument, &transport());
    assert_eq!(count(&state.processes), processed);
    std::thread::scope(|s| {
        s.spawn(|| state.request_process());
    });
    render(&mut instrument, &transport());
    assert_eq!(count(&state.processes), processed + 1, "woken");
    // `SLEEP` again: back to sleep, and the request was used up.
    assert!(asleep(&mut instrument));
    render(&mut instrument, &transport());
    assert_eq!(count(&state.processes), processed + 1);
    no_bad_calls(&state);
}

/// A param change wakes it, and goes out with the block that woke it.
#[test]
fn a_param_change_wakes_a_sleeping_plugin() {
    let (state, mut instrument) = asleep_synth();
    let processed = count(&state.processes);
    assert!(clap_instrument(&mut instrument).set_param_by_name("P", 0.5));
    render(&mut instrument, &transport());
    assert_eq!(count(&state.processes), processed + 1);
    let i = clap_instrument(&mut instrument);
    assert_eq!(i.params.delivered(0), Some(0.5), "delivered by that block");
    no_bad_calls(&state);
}

/// Play, Stop, a tempo or a meter change wakes it; the song position
/// moving alone does not.
#[test]
fn a_transport_change_wakes_a_sleeping_plugin() {
    let (state, mut instrument) = asleep_synth();
    let mut t = transport();
    let mut processed = count(&state.processes);
    let mut expect = |instrument: &mut Box<dyn Instrument>, t: &TransportInfo, woken: bool| {
        render(instrument, t);
        processed += usize::from(woken);
        assert_eq!(count(&state.processes), processed);
    };
    t.song_pos_beats = 8.0;
    expect(&mut instrument, &t, false);
    t.playing = true;
    expect(&mut instrument, &t, true);
    t.song_pos_beats = 9.0;
    expect(&mut instrument, &t, false);
    t.tempo_bpm = 90.0;
    expect(&mut instrument, &t, true);
    t.time_sig_num = 3;
    expect(&mut instrument, &t, true);
    t.playing = false;
    expect(&mut instrument, &t, true);
    no_bad_calls(&state);
}

/// `steady_time` keeps counting the frames a plugin slept through, so the
/// block that wakes it carries the time it would have had awake.
#[test]
fn steady_time_keeps_advancing_while_asleep() {
    let (state, mut instrument) = asleep_synth();
    for _ in 0..10 {
        render(&mut instrument, &transport());
    }
    instrument.note_on_at(60, 64, 0, 0, false);
    render(&mut instrument, &transport());
    // The first block, ten asleep, then this one.
    assert_eq!(
        state.last_steady_time.load(Ordering::Relaxed),
        (11 * BLOCK) as i64
    );
    assert_eq!(count(&state.steady_time_regressions), 0);
    no_bad_calls(&state);
}

/// A reset (the engine's Stop) on a sleeping plugin is made right after
/// its wake, before the next `process`, never while it is stopped.
#[test]
fn a_reset_while_asleep_waits_for_the_wake() {
    let (state, mut instrument) = asleep_synth();
    let resets = count(&state.resets);
    crate::audio_role::run_as_audio_role(|| instrument.reset());
    assert_eq!(count(&state.resets), resets, "not while stopped");
    instrument.note_on_at(60, 64, 0, 0, false);
    render(&mut instrument, &transport());
    assert_eq!(count(&state.resets), resets + 1, "at the wake");
    no_bad_calls(&state);
}

/// A plugin that refuses to start again on its wake is left stopped and
/// silent, its gate shut, as after a refused reactivation.
#[test]
fn a_refused_wake_leaves_it_silent() {
    let (state, mut instrument) = asleep_synth();
    state.set_tone(0.5);
    state.fail_start.store(true, Ordering::Relaxed);
    instrument.note_on_at(60, 64, 0, 0, false);
    assert!(render(&mut instrument, &transport())
        .iter()
        .all(|&s| s == 0.0));
    let i = clap_instrument(&mut instrument);
    assert!(!i.core.is_processing() && !i.core.is_asleep());
    assert!(!i.readouts.is_asleep());
    drop(instrument);
    no_bad_calls(&state);
}

/// An effect sleeps only while its input is quiet too: `CONTINUE_IF_NOT_
/// QUIET` with signal coming in keeps it awake however long. Asleep, it
/// outputs silence; input wakes it in the block it arrives, processed.
#[test]
fn an_effect_sleeps_only_on_quiet_input_and_input_wakes_it() {
    let (state, mut effect) = fx(CLAP_PROCESS_CONTINUE_IF_NOT_QUIET);
    let loud = [0.25f32; BLOCK * 2];
    for _ in 0..QUIET_BLOCKS * 3 {
        assert_eq!(process(&mut effect, &loud), vec![0.5; BLOCK * 2]);
    }
    assert!(!effect_asleep(&mut effect));
    // Input under the quiet line: asleep a tenth later.
    let whisper = [4.0e-7f32; BLOCK * 2];
    for _ in 0..QUIET_BLOCKS {
        process(&mut effect, &whisper);
    }
    assert!(effect_asleep(&mut effect));
    let processed = count(&state.processes);
    assert_eq!(process(&mut effect, &whisper), vec![0.0; BLOCK * 2]);
    assert_eq!(count(&state.processes), processed);
    // Input arriving late in a block wakes it for that block.
    let mut late = vec![0.0f32; BLOCK * 2];
    late[(BLOCK - 3) * 2..].fill(0.25);
    let out = process(&mut effect, &late);
    assert_eq!(&out[(BLOCK - 3) * 2..], &[0.5; 6]);
    assert!(!effect_asleep(&mut effect));
    assert_eq!(count(&state.processes), processed + 1);
    drop(effect);
    no_bad_calls(&state);
}

/// `TAIL`: an effect keeps processing for `clap.tail`'s frames after its
/// input went quiet, then sleeps; an infinite tail never does.
#[test]
fn a_tail_runs_out_before_an_effect_sleeps() {
    let (state, mut effect) = fx(CLAP_PROCESS_TAIL);
    state.tail.store((10 * BLOCK) as u32, Ordering::Relaxed);
    process(&mut effect, &[0.25; BLOCK * 2]);
    for block in 0..9 {
        process(&mut effect, &[0.0; BLOCK * 2]);
        assert!(!effect_asleep(&mut effect), "in the tail, block {block}");
    }
    process(&mut effect, &[0.0; BLOCK * 2]);
    assert!(effect_asleep(&mut effect), "the tail ran out");

    let (state, mut effect) = fx(CLAP_PROCESS_TAIL);
    state.tail.store(u32::MAX, Ordering::Relaxed);
    for _ in 0..QUIET_BLOCKS * 4 {
        process(&mut effect, &[0.0; BLOCK * 2]);
    }
    assert!(!effect_asleep(&mut effect), "an infinite tail");
    no_bad_calls(&state);
}

/// A restart while the plugin sleeps: the suspend doesn't stop it a
/// second time, and it comes back awake.
#[test]
fn a_restart_while_asleep_stops_it_once() {
    let (state, mut effect) = fx(CLAP_PROCESS_SLEEP);
    process(&mut effect, &[0.0; BLOCK * 2]);
    assert!(effect_asleep(&mut effect));
    let core = effect
        .as_any_mut()
        .downcast_mut::<ClapEffect>()
        .unwrap()
        .core
        .clone();
    // What the restart's suspend does on the audio thread.
    crate::audio_role::run_as_audio_role(|| core.stop_processing_here());
    assert_eq!(count(&state.stops), 1);
    assert!(!core.is_asleep() && !core.is_processing());
    assert!(core.activate_and_start(RATE, BLOCK));
    let processed = count(&state.processes);
    process(&mut effect, &[0.0; BLOCK * 2]);
    assert_eq!(count(&state.processes), processed + 1, "awake again");
    drop(effect);
    no_bad_calls(&state);
}

/// Asleep or waking, the audio half allocates and frees nothing.
#[test]
fn sleeping_and_waking_allocate_nothing() {
    let (state, mut effect) = fx(CLAP_PROCESS_CONTINUE_IF_NOT_QUIET);
    let (_, mut instrument) = synth(CLAP_PROCESS_CONTINUE_IF_NOT_QUIET);
    let quiet = [0.0f32; BLOCK * 2];
    let loud = [0.25f32; BLOCK * 2];
    let mut buffer = [0.0f32; BLOCK * 2];
    let mut out = [0.0f32; BLOCK * 2];
    let t = transport();
    let changes = crate::audio_role::run_as_audio_role(|| {
        let counts = || alloc_counter::thread_alloc_count() + alloc_counter::thread_free_count();
        let before = counts();
        for round in 0..3 {
            for _ in 0..QUIET_BLOCKS + 5 {
                buffer = quiet;
                effect.set_transport(&t, 0);
                effect.process(&mut buffer, 2, RATE);
                instrument.render(&mut out, 2, RATE, 1.0, 1.0, &t);
            }
            buffer = loud;
            effect.process(&mut buffer, 2, RATE);
            instrument.note_on_at(60, 64, 0, round, false);
            instrument.render(&mut out, 2, RATE, 1.0, 1.0, &t);
            instrument.note_off_at(60, 0, 0, 0, false);
        }
        counts() - before
    });
    assert_eq!(changes, 0, "allocations and frees");
    assert_eq!(count(&state.stops), 3, "slept every round");
    no_bad_calls(&state);
}
