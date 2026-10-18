//! Letting a VST3 plugin sleep (`sleep.rs`, `plugin_sleep.rs`), against
//! the fake VST3 plugin: when it sleeps, what wakes it, that sleeping never
//! calls `setProcessing(false)`, and that nothing it would have played is
//! lost or moved.

use super::super::fake_plugin::{FakeState, VOICE_FRAMES};
use super::super::lifecycle_tests::{config, fake_effect, fake_instrument};
use super::super::{Vst3Effect, Vst3Gui, Vst3Instrument};
use super::*;
use crate::effects::Effect;
use crate::instrument::{Instrument, TransportInfo};
use std::sync::atomic::Ordering;
use std::sync::Arc;

const BLOCK: usize = 64;
const RATE: u32 = 48_000;
/// `QUIET_SECONDS` at `RATE` in `BLOCK`s: 48000 frames, 750 blocks.
const QUIET_BLOCKS: usize = 750;

fn transport() -> TransportInfo {
    TransportInfo {
        tempo_bpm: 120.0,
        time_sig_num: 4,
        time_sig_den: 4,
        ..Default::default()
    }
}

/// The fake as an instrument with its voice, `tail` from `getTailSamples`.
fn synth(tail: u32) -> (Arc<FakeState>, Vst3Instrument, Box<Vst3Gui>) {
    let state = FakeState::new(config(false));
    state.voice.store(true, Ordering::SeqCst);
    state.tail.store(tail, Ordering::SeqCst);
    let (instrument, gui) = fake_instrument(&state);
    (state, instrument, gui)
}

fn fx(tail: u32) -> (Arc<FakeState>, Vst3Effect, Box<Vst3Gui>) {
    let state = FakeState::new(config(true));
    state.tail.store(tail, Ordering::SeqCst);
    let (effect, gui) = fake_effect(&state);
    (state, effect, gui)
}

fn processes(state: &FakeState) -> usize {
    state.count("processor.process")
}

/// One block of the instrument: its stereo output.
fn render(instrument: &mut Vst3Instrument, t: &TransportInfo) -> Vec<f32> {
    let mut out = vec![0.0f32; BLOCK * 2];
    instrument.render(&mut out, 2, RATE, 1.0, 1.0, t);
    out
}

fn asleep(instrument: &Vst3Instrument, gui: &Vst3Gui) -> bool {
    let asleep = instrument.is_asleep_for_test();
    assert_eq!(asleep, gui.readouts().is_asleep(), "the readout follows");
    asleep
}

/// One block of the effect on `input` (interleaved stereo): the buffer it
/// leaves.
fn process(effect: &mut Vst3Effect, input: &[f32]) -> Vec<f32> {
    let mut buffer = input.to_vec();
    effect.set_transport(&transport(), 0);
    effect.process(&mut buffer, 2, RATE);
    buffer
}

fn effect_asleep(effect: &Vst3Effect, gui: &Vst3Gui) -> bool {
    let asleep = effect.is_asleep_for_test();
    assert_eq!(asleep, gui.readouts().is_asleep(), "the readout follows");
    asleep
}

/// Renders until the instrument sleeps, a second of quiet; asleep after.
fn sleep_again(instrument: &mut Vst3Instrument, gui: &Vst3Gui, t: &TransportInfo) {
    for block in 0..QUIET_BLOCKS {
        assert!(!asleep(instrument, gui), "awake a second, block {block}");
        render(instrument, t);
    }
    assert!(asleep(instrument, gui), "asleep after a second of quiet");
}

#[test]
fn the_hint_follows_the_tail_the_kind_held_notes_and_event_outputs() {
    use crate::plugin_sleep::SleepHint::*;
    // Every instrument waits for quiet output, whatever its tail.
    assert_eq!(sleep_hint(0, false, false, false), ContinueIfNotQuiet);
    assert_eq!(sleep_hint(4800, false, false, false), ContinueIfNotQuiet);
    // An effect's finite tail is a tail; `kNoTail` waits for quiet.
    assert_eq!(sleep_hint(4800, true, false, false), Tail(4800));
    assert_eq!(sleep_hint(0, true, false, false), ContinueIfNotQuiet);
    // Never: an infinite tail, a held note, an event output.
    assert_eq!(sleep_hint(K_INFINITE_TAIL, true, false, false), Continue);
    assert_eq!(sleep_hint(K_INFINITE_TAIL, false, false, false), Continue);
    assert_eq!(sleep_hint(0, false, true, false), Continue);
    assert_eq!(sleep_hint(4800, true, false, true), Continue);
}

/// An idle instrument with no tail sleeps once its output has been quiet
/// for `QUIET_SECONDS`, isn't processed while asleep, and sleeping never
/// calls `setProcessing(false)` (JUCE resets there).
#[test]
fn an_idle_instrument_sleeps_after_a_quiet_second_without_stopping_processing() {
    let (state, mut instrument, gui) = synth(0);
    let stops = state.count("processor.setProcessing(0)");
    let starts = state.count("processor.setProcessing(1)");
    sleep_again(&mut instrument, &gui, &transport());
    let processed = processes(&state);
    for _ in 0..10 {
        assert!(render(&mut instrument, &transport())
            .iter()
            .all(|&s| s == 0.0));
    }
    assert_eq!(processes(&state), processed, "not processed asleep");
    instrument.note_on_at(60, 100, 0, 0, false);
    render(&mut instrument, &transport());
    assert_eq!(processes(&state), processed + 1, "woken");
    assert_eq!(state.count("processor.setProcessing(0)"), stops);
    assert_eq!(state.count("processor.setProcessing(1)"), starts);
}

/// A note wakes a sleeping instrument in the block it lands in, on its own
/// frame: the output the same as from one that never slept.
#[test]
fn a_note_wakes_a_sleeping_instrument_on_its_frame() {
    let (_state, mut sleeper, gui) = synth(0);
    let (_, mut awake, _awake_gui) = synth(0);
    awake.forbid_sleep_for_test();
    let t = transport();
    for _ in 0..QUIET_BLOCKS + 5 {
        assert_eq!(render(&mut sleeper, &t), render(&mut awake, &t));
    }
    assert!(asleep(&sleeper, &gui));
    for i in [&mut sleeper, &mut awake] {
        i.note_on_at(60, 127, 0, 17, false);
        i.note_off_at(60, 0, 0, 40, false);
    }
    let woken = render(&mut sleeper, &t);
    assert_eq!(woken, render(&mut awake, &t), "nothing lost or moved");
    assert!(woken[..17 * 2].iter().all(|&s| s == 0.0));
    assert_eq!(woken[17 * 2], 1.0, "{woken:?}");
    assert!(!asleep(&sleeper, &gui));
}

/// A param change wakes it, and goes out with the block that woke it.
#[test]
fn a_param_change_wakes_a_sleeping_instrument() {
    let (state, mut instrument, gui) = synth(0);
    sleep_again(&mut instrument, &gui, &transport());
    let processed = processes(&state);
    state.record_midi.store(true, Ordering::SeqCst);
    gui.controls[0].value.set(0.6);
    render(&mut instrument, &transport());
    assert_eq!(processes(&state), processed + 1, "woken");
    let seen = state.blocks_seen.lock().unwrap().pop().expect("processed");
    assert_eq!(
        seen.points(super::super::fake_plugin::PARAM_IDS[0]),
        Some(&[(0, 0.6f32 as f64)][..])
    );
}

/// A CC (a parameter point through the MIDI table) is input too: it wakes
/// the instrument even when the table maps it nowhere.
#[test]
fn a_cc_wakes_a_sleeping_instrument() {
    let (state, mut instrument, gui) = synth(0);
    sleep_again(&mut instrument, &gui, &transport());
    let processed = processes(&state);
    instrument.control_change_at(1, 64, 0, 3, false);
    render(&mut instrument, &transport());
    assert_eq!(processes(&state), processed + 1);
}

/// One change to the transport, for `a_transport_change_wakes_a_sleeping_instrument`.
type TransportChange = fn(&mut TransportInfo);

/// Play, Stop, a tempo or a meter change wakes it; the song position
/// moving alone does not.
#[test]
fn a_transport_change_wakes_a_sleeping_instrument() {
    let (state, mut instrument, gui) = synth(0);
    let mut t = transport();
    sleep_again(&mut instrument, &gui, &t);
    let changes: [(&str, TransportChange, bool); 5] = [
        ("position", |t| t.song_pos_beats += 8.0, false),
        ("play", |t| t.playing = true, true),
        ("tempo", |t| t.tempo_bpm = 90.0, true),
        ("meter", |t| t.time_sig_num = 3, true),
        ("stop", |t| t.playing = false, true),
    ];
    for (name, change, wakes) in changes {
        let processed = processes(&state);
        change(&mut t);
        render(&mut instrument, &t);
        assert_eq!(processes(&state), processed + usize::from(wakes), "{name}");
        if wakes {
            for _ in 1..QUIET_BLOCKS {
                render(&mut instrument, &t);
            }
            assert!(asleep(&instrument, &gui), "{name}: asleep again");
        }
    }
}

/// `kInfiniteTail`, a note held (however silent) and a declared event
/// output each keep a quiet instrument awake; the held note's release lets
/// it sleep a second later.
#[test]
fn an_infinite_tail_a_held_note_and_an_event_output_never_sleep() {
    let (_, mut infinite, gui) = synth(K_INFINITE_TAIL);
    for _ in 0..QUIET_BLOCKS * 3 {
        render(&mut infinite, &transport());
    }
    assert!(!asleep(&infinite, &gui), "an infinite tail");

    let (_, mut held, gui) = synth(0);
    held.note_on_at(60, 100, 0, 0, false);
    for _ in 0..QUIET_BLOCKS * 3 {
        render(&mut held, &transport());
    }
    assert!(!asleep(&held, &gui), "held, its voice long silent");
    held.note_off_at(60, 0, 0, 0, false);
    render(&mut held, &transport());
    sleep_again(&mut held, &gui, &transport());

    let state = FakeState::new(config(false));
    state.layout.lock().unwrap().event_out = 1;
    let (mut with_event_out, gui) = fake_instrument(&state);
    for _ in 0..QUIET_BLOCKS * 3 {
        render(&mut with_event_out, &transport());
    }
    assert!(!asleep(&with_event_out, &gui), "an event output");
}

/// An effect with a finite tail keeps processing for that long after its
/// input went quiet, then sleeps; asleep it outputs silence, and input
/// wakes it in the block it arrives, processed.
#[test]
fn an_effect_with_a_finite_tail_sleeps_only_after_its_tail() {
    // Longer than the second it stays awake anyway.
    let tail = (2 * QUIET_BLOCKS * BLOCK) as u32;
    let (state, mut effect, gui) = fx(tail);
    process(&mut effect, &[0.25; BLOCK * 2]);
    for block in 0..2 * QUIET_BLOCKS - 1 {
        process(&mut effect, &[0.0; BLOCK * 2]);
        assert!(!effect_asleep(&effect, &gui), "in the tail, block {block}");
    }
    process(&mut effect, &[0.0; BLOCK * 2]);
    assert!(effect_asleep(&effect, &gui), "the tail ran out");

    let processed = processes(&state);
    assert_eq!(
        process(&mut effect, &[4.0e-7; BLOCK * 2]),
        vec![0.0; BLOCK * 2],
        "silence for quiet input"
    );
    assert_eq!(processes(&state), processed, "not processed asleep");
    let mut late = vec![0.0f32; BLOCK * 2];
    late[(BLOCK - 3) * 2..].fill(0.25);
    process(&mut effect, &late);
    assert_eq!(processes(&state), processed + 1, "input wakes it");
    assert!(!effect_asleep(&effect, &gui));
}

/// An effect with no tail sleeps after a quiet second, as an instrument
/// does; an infinite one never.
#[test]
fn an_effect_with_no_tail_sleeps_after_a_quiet_second_and_an_infinite_one_never() {
    let (_, mut effect, gui) = fx(0);
    for block in 0..QUIET_BLOCKS {
        assert!(!effect_asleep(&effect, &gui), "block {block}");
        process(&mut effect, &[0.0; BLOCK * 2]);
    }
    assert!(effect_asleep(&effect, &gui));

    let (_, mut effect, gui) = fx(K_INFINITE_TAIL);
    for _ in 0..QUIET_BLOCKS * 3 {
        process(&mut effect, &[0.0; BLOCK * 2]);
    }
    assert!(!effect_asleep(&effect, &gui));
}

/// The same song rendered with sleep allowed and with it forbidden comes
/// out the same bit for bit, though the sleeper skipped its silent blocks.
#[test]
fn a_render_with_sleep_equals_one_without_bit_for_bit() {
    let (sleeper_state, mut sleeper, _gui) = synth(0);
    let (awake_state, mut awake, _awake_gui) = synth(0);
    awake.forbid_sleep_for_test();
    let t = transport();
    // Notes at uneven offsets, some close together, some seconds apart.
    let notes: [(usize, u32); 5] = [(3, 5), (40, 63), (1600, 0), (1610, 33), (4000, 17)];
    for block in 0..5000 {
        for &(at, offset) in &notes {
            if at == block {
                for i in [&mut sleeper, &mut awake] {
                    i.note_on_at(60, 100, 0, offset, false);
                    i.note_off_at(60, 0, 0, offset, false);
                }
            }
        }
        assert_eq!(
            render(&mut sleeper, &t),
            render(&mut awake, &t),
            "block {block}"
        );
    }
    let (slept, ran) = (processes(&sleeper_state), processes(&awake_state));
    assert!(slept + 2000 < ran, "skipped the silence: {slept} of {ran}");
    assert!(VOICE_FRAMES as usize / BLOCK < QUIET_BLOCKS);
}

/// A reactivation reads the tail again and starts awake.
#[test]
fn a_reactivation_reads_the_tail_again_and_wakes_it() {
    let (state, mut effect, gui) = fx(0);
    for _ in 0..QUIET_BLOCKS {
        process(&mut effect, &[0.0; BLOCK * 2]);
    }
    assert!(effect_asleep(&effect, &gui));
    state.tail.store(K_INFINITE_TAIL, Ordering::SeqCst);
    assert!(effect.reactivate(44_100));
    assert!(!effect_asleep(&effect, &gui));
    assert_eq!(effect.core.tail_samples(), K_INFINITE_TAIL);
    for _ in 0..QUIET_BLOCKS * 3 {
        process(&mut effect, &[0.0; BLOCK * 2]);
    }
    assert!(!effect_asleep(&effect, &gui), "now infinite");
}

/// Asleep or waking, the audio halves allocate and free nothing.
#[test]
fn sleeping_and_waking_allocate_nothing() {
    let (state, mut effect, _gui) = fx(0);
    let (synth_state, mut instrument, _synth_gui) = synth(0);
    state.quiet.store(true, Ordering::SeqCst);
    synth_state.quiet.store(true, Ordering::SeqCst);
    let mut buffer = [0.0f32; BLOCK * 2];
    let mut out = [0.0f32; BLOCK * 2];
    let t = transport();
    let (changes, asleep) = crate::lock::as_audio_thread(|| {
        let counts = || alloc_counter::thread_alloc_count() + alloc_counter::thread_free_count();
        let before = counts();
        let mut asleep = 0;
        for round in 0..3 {
            for _ in 0..QUIET_BLOCKS + 5 {
                buffer = [0.0; BLOCK * 2];
                effect.set_transport(&t, 0);
                effect.process(&mut buffer, 2, RATE);
                instrument.render(&mut out, 2, RATE, 1.0, 1.0, &t);
            }
            asleep += usize::from(effect.is_asleep_for_test())
                + usize::from(instrument.is_asleep_for_test());
            buffer = [0.25; BLOCK * 2];
            effect.process(&mut buffer, 2, RATE);
            instrument.note_on_at(60, 64, 0, round, false);
            instrument.render(&mut out, 2, RATE, 1.0, 1.0, &t);
            instrument.note_off_at(60, 0, 0, 0, false);
        }
        (counts() - before, asleep)
    });
    assert_eq!(changes, 0, "allocations and frees");
    assert_eq!(asleep, 6, "both slept every round");
}
