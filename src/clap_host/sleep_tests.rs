//! Letting a plugin sleep (`sleep.rs`, `plugin_sleep.rs`), against the fake
//! CLAP plugin: when it sleeps, what wakes it, the spec's stop/start
//! pairing, and that nothing it would have played is lost or moved.

use super::super::fake_plugin::{fake_effect_sized, fake_instrument, FakeState};
use super::*;
use crate::instrument::{Instrument, TransportInfo};

const BLOCK: usize = 64;
const RATE: u32 = 48_000;
/// `QUIET_SECONDS` at `RATE` in `BLOCK`s: 48000 frames, 750 blocks.
const QUIET_BLOCKS: usize = 750;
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
    fx_with(status, true, false)
}

/// The fake effect: stereo in and out, `clap.tail` if `tail`, a stereo
/// sidechain input if `sidechain`.
fn fx_with(status: i32, tail: bool, sidechain: bool) -> (Arc<FakeState>, Box<dyn Effect>) {
    let state = Arc::new(FakeState::default());
    state.answers.lock_ignore_poison().push(c"clap.audio-ports");
    if tail {
        state.answers.lock_ignore_poison().push(c"clap.tail");
    }
    *state.ports_in.lock_ignore_poison() = if sidechain {
        vec![STEREO_MAIN, (2, 0)]
    } else {
        vec![STEREO_MAIN]
    };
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
/// output has been quiet for a second (`stop_processing` then,
/// on the audio thread), isn't processed while asleep, and a note wakes it
/// (`start_processing`) in the block it lands in: its first sample on the
/// note's own frame, the output the same as from one that never slept.
#[test]
fn an_instrument_sleeps_after_a_quiet_second_and_a_note_wakes_it_on_its_frame() {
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
    // Sounding, it stays awake; released, it sleeps again a second later.
    for _ in 0..QUIET_BLOCKS * 2 {
        render(&mut sleeper, &t);
    }
    assert!(!asleep(&mut sleeper));
    sleeper.note_off_at(60, 0, 0, 0, false);
    // The note-off's block has input; the quiet second starts after it.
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

/// An effect that returns `CONTINUE` is never put to sleep, however quiet; an instrument
/// that does is, if it is loud (the silence rule needs a quiet output).
#[test]
fn a_continue_effect_and_a_loud_continue_instrument_never_sleep() {
    let (state, mut instrument) = synth(CLAP_PROCESS_CONTINUE);
    state.set_tone(0.5);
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

/// Silence sleep: an instrument answering plain `CONTINUE` sleeps after a second of silent,
/// event-free blocks, and not before.
#[test]
fn a_silent_continue_instrument_sleeps_after_a_second_and_not_before() {
    let (state, mut instrument) = synth(CLAP_PROCESS_CONTINUE);
    for block in 0..QUIET_BLOCKS - 1 {
        render(&mut instrument, &transport());
        assert!(!asleep(&mut instrument), "awake in block {block}");
    }
    render(&mut instrument, &transport());
    assert!(asleep(&mut instrument), "asleep after a silent second");
    assert_eq!(count(&state.stops), 1);
    let processed = count(&state.processes);
    render(&mut instrument, &transport());
    assert_eq!(count(&state.processes), processed, "not processed asleep");
    no_bad_calls(&state);
}

/// A note wakes a silence-sleeping instrument and is processed in that very block.
#[test]
fn a_note_wakes_a_silence_sleeping_instrument_and_is_processed_at_once() {
    let (state, mut instrument) = synth(CLAP_PROCESS_CONTINUE);
    for _ in 0..QUIET_BLOCKS {
        render(&mut instrument, &transport());
    }
    assert!(asleep(&mut instrument));
    let processed = count(&state.processes);
    instrument.note_on_at(60, 127, 0, 17, false);
    let woken = render(&mut instrument, &transport());
    assert!(!asleep(&mut instrument));
    assert_eq!(count(&state.processes), processed + 1);
    assert_eq!(count(&state.starts), 2, "the load's start and the wake");
    assert!(woken[..17 * 2].iter().all(|&s| s == 0.0));
    assert!(woken[17 * 2..].iter().all(|&s| s == 1.0), "{woken:?}");
    no_bad_calls(&state);
}

/// A parameter change is an event too: it wakes the sleeper and keeps a silent plugin awake.
#[test]
fn a_param_change_wakes_a_silence_sleeping_instrument() {
    let (state, mut instrument) = synth(CLAP_PROCESS_CONTINUE);
    for _ in 0..QUIET_BLOCKS {
        render(&mut instrument, &transport());
    }
    assert!(asleep(&mut instrument));
    assert!(clap_instrument(&mut instrument).set_param_by_name("P", 0.25));
    render(&mut instrument, &transport());
    assert!(!asleep(&mut instrument));
    no_bad_calls(&state);
}

/// While a note is held (even a silent one) the plugin stays awake, and the sleep switch
/// off keeps a silent `CONTINUE` instrument awake too.
#[test]
fn a_held_note_or_the_sleep_switch_off_keeps_a_silent_continue_instrument_awake() {
    let (state, mut instrument) = synth(CLAP_PROCESS_CONTINUE);
    instrument.note_on_at(60, 1, 0, 0, false);
    state.note_level.store(0, Ordering::Relaxed);
    for _ in 0..QUIET_BLOCKS * 3 {
        render(&mut instrument, &transport());
        state.note_level.store(0, Ordering::Relaxed);
    }
    assert!(!asleep(&mut instrument), "a held note");
    instrument.note_off_at(60, 0, 0, 0, false);
    state.note_level.store(0, Ordering::Relaxed);
    clap_instrument(&mut instrument)
        .readouts
        .set_may_sleep(false);
    for _ in 0..QUIET_BLOCKS * 3 {
        render(&mut instrument, &transport());
    }
    assert!(!asleep(&mut instrument), "the switch is off");
    assert_eq!(count(&state.stops), 0);
    clap_instrument(&mut instrument)
        .readouts
        .set_may_sleep(true);
    for _ in 0..QUIET_BLOCKS {
        render(&mut instrument, &transport());
    }
    assert!(asleep(&mut instrument), "and sleeps once allowed");
    no_bad_calls(&state);
}

/// The wrapper's "May be put to sleep when silent" off keeps a plugin that answers `SLEEP`
/// processing; on, it sleeps again after a quiet second; a plugin asleep when it goes off
/// wakes in the next block. An effect follows the same flag.
#[test]
fn the_sleep_flag_off_keeps_a_sleep_plugin_processing_and_wakes_a_sleeping_one() {
    let (state, mut instrument) = synth(CLAP_PROCESS_SLEEP);
    clap_instrument(&mut instrument)
        .readouts
        .set_may_sleep(false);
    for _ in 0..QUIET_BLOCKS * 2 {
        render(&mut instrument, &transport());
    }
    assert!(!asleep(&mut instrument), "kept awake");
    assert_eq!(count(&state.stops), 0);
    clap_instrument(&mut instrument)
        .readouts
        .set_may_sleep(true);
    for _ in 0..QUIET_BLOCKS {
        render(&mut instrument, &transport());
    }
    assert!(asleep(&mut instrument), "sleeps once allowed");

    clap_instrument(&mut instrument)
        .readouts
        .set_may_sleep(false);
    render(&mut instrument, &transport());
    assert!(!asleep(&mut instrument), "woken in the next block");
    for _ in 0..QUIET_BLOCKS * 2 {
        render(&mut instrument, &transport());
    }
    assert!(!asleep(&mut instrument), "and stays awake");
    no_bad_calls(&state);

    let (fx_state, mut effect) = fx(CLAP_PROCESS_SLEEP);
    effect
        .as_any_mut()
        .downcast_mut::<ClapEffect>()
        .unwrap()
        .readouts
        .set_may_sleep(false);
    for _ in 0..QUIET_BLOCKS * 2 {
        process(&mut effect, &[0.0; BLOCK * 2]);
    }
    assert!(!effect_asleep(&mut effect));
    assert_eq!(count(&fx_state.stops), 0);
    no_bad_calls(&fx_state);
}

/// Puts the instrument to sleep (`SLEEP`: on its first quiet block).
fn asleep_synth() -> (Arc<FakeState>, Box<dyn Instrument>) {
    let (state, mut instrument) = synth(CLAP_PROCESS_SLEEP);
    sleep_again(&mut instrument, &transport());
    (state, instrument)
}

/// Renders the second a plugin stays awake after it was made or woken
/// (`SLEEP`: on quiet blocks it then sleeps); asleep after it.
fn sleep_again(instrument: &mut Box<dyn Instrument>, t: &TransportInfo) {
    for block in 0..QUIET_BLOCKS {
        assert!(!asleep(instrument), "awake a second, block {block}");
        render(instrument, t);
    }
    assert!(asleep(instrument), "asleep after a second");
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
    // `SLEEP` again a second later, and the request was used up.
    for _ in 1..QUIET_BLOCKS {
        render(&mut instrument, &transport());
    }
    assert!(asleep(&mut instrument));
    let processed = count(&state.processes);
    render(&mut instrument, &transport());
    assert_eq!(count(&state.processes), processed);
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

/// One change to the transport, for `a_transport_change_wakes_a_sleeping_plugin`.
type TransportChange = fn(&mut TransportInfo);

/// Play, Stop, a tempo or a meter change wakes it; the song position
/// moving alone does not.
#[test]
fn a_transport_change_wakes_a_sleeping_plugin() {
    let (state, mut instrument) = asleep_synth();
    let mut t = transport();
    let changes: [(&str, TransportChange, bool); 6] = [
        ("position", |t| t.song_pos_beats += 8.0, false),
        ("play", |t| t.playing = true, true),
        ("position while playing", |t| t.song_pos_beats += 1.0, false),
        ("tempo", |t| t.tempo_bpm = 90.0, true),
        ("meter", |t| t.time_sig_num = 3, true),
        ("stop", |t| t.playing = false, true),
    ];
    for (name, change, wakes) in changes {
        let processed = count(&state.processes);
        change(&mut t);
        render(&mut instrument, &t);
        assert_eq!(
            count(&state.processes),
            processed + usize::from(wakes),
            "{name}"
        );
        if wakes {
            for _ in 1..QUIET_BLOCKS {
                render(&mut instrument, &t);
            }
            assert!(asleep(&mut instrument), "{name}: asleep again");
        }
    }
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
    // The second awake, ten blocks asleep, then this one.
    assert_eq!(
        state.last_steady_time.load(Ordering::Relaxed),
        ((QUIET_BLOCKS + 10) * BLOCK) as i64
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
    // Input under the quiet line: asleep a second later.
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
    // Longer than the second it stays awake anyway.
    state
        .tail
        .store((2 * QUIET_BLOCKS * BLOCK) as u32, Ordering::Relaxed);
    process(&mut effect, &[0.25; BLOCK * 2]);
    for block in 0..2 * QUIET_BLOCKS - 1 {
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
    for _ in 0..QUIET_BLOCKS {
        process(&mut effect, &[0.0; BLOCK * 2]);
    }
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

/// An instrument holding a note never sleeps on `CONTINUE_IF_NOT_QUIET`,
/// however long the note stays silent (a sample's lead-in, a slow
/// attack: here a velocity-0 note the fake plays as silence); it sleeps a
/// second after the note-off, and an all-notes-off (CC 123) or a reset
/// lets go of every held note too.
#[test]
fn a_held_note_keeps_a_quiet_instrument_awake() {
    let (state, mut instrument) = synth(CLAP_PROCESS_CONTINUE_IF_NOT_QUIET);
    let t = transport();
    instrument.note_on_at(60, 0, 2, 5, false);
    for _ in 0..QUIET_BLOCKS * 3 {
        assert!(render(&mut instrument, &t).iter().all(|&s| s == 0.0));
    }
    assert!(!asleep(&mut instrument), "held");
    instrument.note_off_at(60, 0, 2, 0, false);
    for _ in 0..=QUIET_BLOCKS {
        render(&mut instrument, &t);
    }
    assert!(asleep(&mut instrument), "released");

    instrument.note_on_at(61, 0, 0, 0, false);
    for _ in 0..QUIET_BLOCKS * 2 {
        render(&mut instrument, &t);
    }
    assert!(!asleep(&mut instrument), "held again");
    instrument.control_change_at(123, 0, 0, 0, false);
    for _ in 0..=QUIET_BLOCKS {
        render(&mut instrument, &t);
    }
    assert!(asleep(&mut instrument), "all notes off");

    instrument.note_on_at(62, 0, 0, 0, false);
    render(&mut instrument, &t);
    crate::audio_role::run_as_audio_role(|| instrument.reset());
    // The block that carries the reset's note-off is input, so the quiet
    // second starts after it.
    for _ in 0..=QUIET_BLOCKS {
        render(&mut instrument, &t);
    }
    assert!(asleep(&mut instrument), "a reset lets go");
    no_bad_calls(&state);
}

/// `TAIL` from a plugin without `clap.tail` is taken as
/// `CONTINUE_IF_NOT_QUIET`, never as a tail of 0: a block with output in
/// it starts the quiet second over.
#[test]
fn tail_without_the_extension_counts_as_continue_if_not_quiet() {
    let (state, mut effect) = fx_with(CLAP_PROCESS_TAIL, false, false);
    let quiet = [0.0f32; BLOCK * 2];
    for _ in 0..QUIET_BLOCKS - 1 {
        process(&mut effect, &quiet);
    }
    // Output with no input (the fake's tone), then quiet again: a tail of
    // 0 would sleep on the next quiet block, the quiet second does not.
    state.set_tone(0.5);
    process(&mut effect, &quiet);
    state.set_tone(0.0);
    process(&mut effect, &quiet);
    assert!(!effect_asleep(&mut effect), "the quiet count started over");
    for _ in 0..QUIET_BLOCKS {
        process(&mut effect, &quiet);
    }
    assert!(effect_asleep(&mut effect));
    no_bad_calls(&state);
}

/// A param event every block on a sleeping plugin (automation ramping on
/// an idle synth, a knob dragged): one stop and start per second at
/// most, never one per block.
#[test]
fn a_param_moving_every_block_stops_it_at_most_once_a_second() {
    let (state, mut instrument) = asleep_synth();
    let stops = count(&state.stops);
    let blocks = QUIET_BLOCKS * 4;
    for block in 0..blocks {
        let value = (block % 2) as f32 * 0.5 + 0.25;
        assert!(clap_instrument(&mut instrument).set_param_by_name("P", value));
        render(&mut instrument, &transport());
    }
    let more = count(&state.stops) - stops;
    assert!(
        more <= blocks / QUIET_BLOCKS,
        "{more} stops in {blocks} blocks"
    );
    assert!(more >= 1, "it still sleeps between");
    no_bad_calls(&state);
}

/// Puts the effect to sleep on quiet input.
fn asleep_fx(sidechain: bool) -> (Arc<FakeState>, Box<dyn Effect>) {
    let (state, mut effect) = fx_with(CLAP_PROCESS_SLEEP, true, sidechain);
    for _ in 0..QUIET_BLOCKS {
        process(&mut effect, &[0.0; BLOCK * 2]);
    }
    assert!(effect_asleep(&mut effect));
    (state, effect)
}

/// A sidechain above the quiet line wakes an effect whose main input is
/// silent (a ducker keyed from another track), in the block it arrives.
#[test]
fn a_loud_sidechain_wakes_a_sleeping_effect() {
    let (state, mut effect) = asleep_fx(true);
    let processed = count(&state.processes);
    let mut buffer = vec![0.0f32; BLOCK * 2];
    let quiet_sc = vec![0.0f32; BLOCK * 2];
    crate::audio_role::run_as_audio_role(|| {
        effect.process_with_sidechain(&mut buffer, Some(&quiet_sc), 2, RATE)
    });
    assert_eq!(count(&state.processes), processed, "a quiet sidechain");
    let sc = vec![0.25f32; BLOCK * 2];
    crate::audio_role::run_as_audio_role(|| {
        effect.process_with_sidechain(&mut buffer, Some(&sc), 2, RATE)
    });
    assert_eq!(count(&state.processes), processed + 1, "woken");
    // The fake adds the sidechain to its output: processed, not passed.
    assert!(buffer.iter().all(|&s| s == 0.25), "{buffer:?}");
    no_bad_calls(&state);
}

/// A flush the plugin asked for (`clap_host_params.request_flush`) wakes
/// it, and the block that woke it serves the flush.
#[test]
fn a_requested_flush_wakes_a_sleeping_effect() {
    let (state, mut effect) = asleep_fx(false);
    let processed = count(&state.processes);
    let core = clap_effect(&mut effect).core.clone();
    core.host_data.flush_forced.store(true, Ordering::Release);
    process(&mut effect, &[0.0; BLOCK * 2]);
    assert_eq!(count(&state.processes), processed + 1);
    assert!(
        !core.host_data.flush_forced.load(Ordering::Acquire),
        "served"
    );
    no_bad_calls(&state);
}

fn clap_effect(effect: &mut Box<dyn Effect>) -> &mut ClapEffect {
    effect.as_any_mut().downcast_mut::<ClapEffect>().unwrap()
}

/// A reactivation (a new sample rate) of a sleeping plugin doesn't stop
/// it again, and it comes back awake and processing.
#[test]
fn a_reactivation_while_asleep_stops_it_once() {
    let (state, mut effect) = asleep_fx(false);
    let stops = count(&state.stops);
    assert!(effect.reactivate(44_100));
    assert_eq!(count(&state.stops), stops, "already stopped");
    assert!(!effect_asleep(&mut effect));
    let processed = count(&state.processes);
    process(&mut effect, &[0.0; BLOCK * 2]);
    assert_eq!(count(&state.processes), processed + 1);
    drop(effect);
    no_bad_calls(&state);
}

/// Through the engine: a sleeping instrument on a track wakes for every
/// live event the MIDI thread or the GUI sends (note-on, CC, pitch bend,
/// note-off, all-notes-off), each drained by the callback into the block
/// that renders it; the note-on is heard in that block.
#[test]
fn live_events_wake_a_sleeping_instrument_through_the_engine() {
    use crate::audio_backend::fake::FakeBackend;
    const ENGINE_BLOCK: usize = 256;
    let (backend, driver) = FakeBackend::new((48_000, 48_000));
    let engine =
        crate::audio::AudioEngine::with_backend(Box::new(backend)).expect("the fake device opens");
    engine.set_oversampling_factor(1);
    let mut app = crate::SlimphonicApp::new(eframe::egui::Context::default(), Some(engine), None);
    let idx = app.add_track(crate::InstrumentKind::Bus);
    let track = app.tracks[idx].track.clone();
    let state = Arc::new(FakeState::default());
    state.set_status(CLAP_PROCESS_SLEEP);
    track.set_instrument(Some(
        fake_instrument(state.clone(), "Fake Synth", ENGINE_BLOCK).0,
    ));
    let blocks_per_second = 48_000 / ENGINE_BLOCK + 2;
    // The callback's thread is not the one that loaded the plugin.
    let pump = |blocks: usize| {
        crate::audio_role::run_as_audio_role(|| driver.pump_blocks(blocks, ENGINE_BLOCK))
    };
    let asleep = || track.instrument_readouts().is_asleep();
    pump(blocks_per_second);
    assert!(asleep(), "asleep while idle");
    let sends: [(&str, &dyn Fn()); 5] = [
        ("note-on", &|| track.note_on(60, 127)),
        ("CC", &|| {
            track.push_live(
                crate::live_events::LiveEvent::ControlChange { cc: 1, value: 64 },
                crate::live_events::LiveSource::NONE,
            )
        }),
        ("pitch bend", &|| {
            track.push_live(
                crate::live_events::LiveEvent::PitchBend(9000),
                crate::live_events::LiveSource::NONE,
            )
        }),
        ("note-off", &|| track.note_off(60)),
        ("all notes off", &|| {
            track.push_live(
                crate::live_events::LiveEvent::ControlChange { cc: 123, value: 0 },
                crate::live_events::LiveSource::NONE,
            )
        }),
    ];
    for (name, send) in sends {
        let processed = count(&state.processes);
        send();
        pump(1);
        assert_eq!(count(&state.processes), processed + 1, "{name} wakes it");
        if name == "note-on" {
            assert!(driver.output().iter().any(|&s| s != 0.0), "heard at once");
            track.note_off(60);
        }
        pump(blocks_per_second * 2);
        assert!(asleep(), "{name}: asleep again");
    }
    no_bad_calls(&state);
    drop(app);
}

/// The fake as a MIDI effect: stereo in and out, a note input and output, and a note of its
/// own every `every` blocks with none handed in; `CONTINUE_IF_NOT_QUIET`, so its silent audio
/// alone would let it sleep.
fn free_running_midi_fx(every: usize) -> (Arc<FakeState>, Box<dyn Effect>) {
    let state = Arc::new(FakeState::default());
    {
        let mut answers = state.answers.lock_ignore_poison();
        answers.push(c"clap.audio-ports");
        answers.push(c"clap.note-ports");
    }
    state
        .note_dialects
        .store(CLAP_NOTE_DIALECT_CLAP, Ordering::Relaxed);
    *state.ports_in.lock_ignore_poison() = vec![STEREO_MAIN];
    *state.ports_out.lock_ignore_poison() = vec![STEREO_MAIN];
    state.note_output.store(true, Ordering::Relaxed);
    state.emit_every.store(every, Ordering::Relaxed);
    state.set_status(CLAP_PROCESS_CONTINUE_IF_NOT_QUIET);
    let (effect, _) = fake_effect_sized(state.clone(), "Fake Arp", BLOCK);
    (state, effect)
}

/// A MIDI-chain slot loads with the sleep flag off (`instantiate_effect_slot`): over three
/// quiet seconds with no note in it keeps processing and sending its own notes. The same
/// plugin allowed to sleep, as on an audio chain, sleeps after a second and stops sending.
#[test]
fn a_midi_effect_kept_awake_sends_its_own_notes_over_silent_blocks_and_sleeps_when_allowed() {
    let run = |may_sleep: bool| {
        let (state, mut effect) = free_running_midi_fx(10);
        clap_effect(&mut effect).readouts.set_may_sleep(may_sleep);
        let mut notes = crate::note_log::NoteList::preallocated();
        let mut sent = 0;
        for _ in 0..QUIET_BLOCKS * 3 {
            process(&mut effect, &[0.0; BLOCK * 2]);
            notes.clear();
            effect.take_notes(&mut notes);
            sent += notes.events().len();
        }
        no_bad_calls(&state);
        (effect_asleep(&mut effect), sent, count(&state.stops))
    };
    let (asleep, sent, stops) = run(false);
    assert!(!asleep, "kept awake");
    assert_eq!(stops, 0);
    assert_eq!(sent, QUIET_BLOCKS * 3 / 10, "a note every ten blocks");
    let (asleep, sent, stops) = run(true);
    assert!(asleep, "allowed, it sleeps as today");
    assert_eq!(stops, 1);
    assert!(sent <= QUIET_BLOCKS / 10 + 1, "silent once asleep: {sent}");
}
