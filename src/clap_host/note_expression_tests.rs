//! Note expressions and release velocity from the instrument to a CLAP
//! plugin, against the fake plugin: which events arrive, in which order, on
//! which frame, with which values, and that a block full of them loses none.

use super::fake_plugin::{fake_instrument, FakeState, SeenNoteEvent};
use super::*;
use crate::instrument::{Instrument, TransportInfo};
use crate::midi_clip::NoteExpressionKind;

const BLOCK: usize = 512;

fn instrument() -> (Arc<FakeState>, Box<dyn Instrument>) {
    let state = Arc::new(FakeState::default());
    state.record_events.store(true, Ordering::Relaxed);
    let (instrument, _) = fake_instrument(state.clone(), "Fake Synth", BLOCK);
    (state, instrument)
}

fn render(instrument: &mut Box<dyn Instrument>) {
    let transport = TransportInfo {
        tempo_bpm: 120.0,
        time_sig_num: 4,
        time_sig_den: 4,
        ..Default::default()
    };
    let mut out = vec![0.0f32; BLOCK * 2];
    instrument.render(&mut out, 2, 48_000, 1.0, 1.0, &transport);
}

fn seen(state: &FakeState) -> Vec<SeenNoteEvent> {
    state.events_seen.lock().unwrap().clone()
}

#[test]
fn a_note_with_pan_tuning_and_pressure_sends_the_note_on_three_expressions_and_the_note_off() {
    let (state, mut synth) = instrument();
    synth.note_on_at(60, 100, 0, 40, false);
    synth.note_expression_at(60, 0, -1, NoteExpressionKind::Pan, 0.5, 40, false);
    synth.note_expression_at(60, 0, -1, NoteExpressionKind::Tuning, 2.0, 40, false);
    synth.note_expression_at(60, 0, -1, NoteExpressionKind::Pressure, 0.3, 40, false);
    synth.note_off_at(60, 100, 0, 200, false);
    render(&mut synth);
    let events = seen(&state);
    let summary: Vec<(u16, u32, i16, i32)> = events
        .iter()
        .map(|e| (e.event_type, e.time, e.key, e.expression_id))
        .collect();
    assert_eq!(
        summary,
        [
            (CLAP_EVENT_NOTE_ON, 40, 60, -1),
            (CLAP_EVENT_NOTE_EXPRESSION, 40, 60, CLAP_NOTE_EXPRESSION_PAN),
            (
                CLAP_EVENT_NOTE_EXPRESSION,
                40,
                60,
                CLAP_NOTE_EXPRESSION_TUNING
            ),
            (
                CLAP_EVENT_NOTE_EXPRESSION,
                40,
                60,
                CLAP_NOTE_EXPRESSION_PRESSURE
            ),
            (CLAP_EVENT_NOTE_OFF, 200, 60, -1),
        ]
    );
    assert!(events.iter().all(|e| e.note_id == -1 && e.channel == 0));
    // CLAP pan is 0..1: -1..1 maps to it, 0.5 to 0.75.
    assert_eq!(events[1].value, 0.75);
    assert_eq!(events[2].value, 2.0);
    assert!((events[3].value - 0.3).abs() < 1e-6);
    assert!(
        (events[4].value - 100.0 / 127.0).abs() < 1e-9,
        "release velocity"
    );
}

#[test]
fn a_brightness_expression_reaches_the_plugin_as_clap_id_5() {
    let (state, mut synth) = instrument();
    synth.note_on_at(60, 100, 0, 40, false);
    synth.note_expression_at(60, 0, -1, NoteExpressionKind::Brightness, 0.8, 40, false);
    render(&mut synth);
    let ids: Vec<i32> = seen(&state)
        .iter()
        .filter(|e| e.event_type == CLAP_EVENT_NOTE_EXPRESSION)
        .map(|e| e.expression_id)
        .collect();
    assert_eq!(ids, [5]);
}

#[test]
fn a_note_without_expressions_sends_only_its_note_on_and_note_off() {
    let (state, mut synth) = instrument();
    synth.note_on_at(64, 90, 0, 0, false);
    synth.note_off_at(64, 64, 0, 100, false);
    render(&mut synth);
    let types: Vec<u16> = seen(&state).iter().map(|e| e.event_type).collect();
    assert_eq!(types, [CLAP_EVENT_NOTE_ON, CLAP_EVENT_NOTE_OFF]);
}

/// A block of notes at one frame, each with three expressions, is five
/// events a note; the lists are sized for it, and none is dropped.
#[test]
fn a_block_full_of_notes_with_three_expressions_each_loses_no_event() {
    let (state, mut synth) = instrument();
    let notes = 100u8;
    for i in 0..notes {
        let key = 20 + i;
        let at = i as u32 * 4;
        synth.note_on_at(key, 100, 0, at, false);
        synth.note_expression_at(key, 0, -1, NoteExpressionKind::Pan, -1.0, at, false);
        synth.note_expression_at(key, 0, -1, NoteExpressionKind::Tuning, 1.0, at, false);
        synth.note_expression_at(key, 0, -1, NoteExpressionKind::Pressure, 1.0, at, false);
        synth.note_off_at(key, 64, 0, at + 2, false);
    }
    render(&mut synth);
    let events = seen(&state);
    assert_eq!(events.len(), notes as usize * 5);
    let first_expression = events
        .iter()
        .position(|e| e.event_type == CLAP_EVENT_NOTE_EXPRESSION)
        .unwrap();
    assert_eq!(first_expression, 1, "right behind the first note-on");
    assert_eq!(events[1].value, 0.0, "pan -1 is CLAP 0");
}

#[test]
fn an_expression_for_a_midi_dialect_instrument_is_dropped() {
    let state = Arc::new(FakeState::default());
    state.record_events.store(true, Ordering::Relaxed);
    state.answers.lock().unwrap().push(c"clap.note-ports");
    state
        .note_dialects
        .store(CLAP_NOTE_DIALECT_MIDI, Ordering::Relaxed);
    let (mut synth, _) = fake_instrument(state.clone(), "Fake Synth", BLOCK);
    assert_eq!(
        synth
            .as_any_mut()
            .downcast_mut::<ClapInstrument>()
            .unwrap()
            .note_dialect_for_test(),
        CLAP_NOTE_DIALECT_MIDI
    );
    synth.note_on_at(60, 100, 0, 0, false);
    synth.note_expression_at(60, 0, -1, NoteExpressionKind::Pan, 0.5, 0, false);
    render(&mut synth);
    assert!(
        seen(&state).is_empty(),
        "MIDI bytes only, no CLAP note events"
    );
}

fn dropped(synth: &mut Box<dyn Instrument>) -> u64 {
    synth
        .as_any_mut()
        .downcast_mut::<ClapInstrument>()
        .unwrap()
        .dropped_events()
}

/// More than a block's capacity of note-ons, then every note-off: the
/// ons past the capacity are dropped and counted, every off arrives.
#[test]
fn a_full_block_still_delivers_every_note_off() {
    let (state, mut synth) = instrument();
    let total = crate::note_input::NOTE_BLOCK_CAPACITY + 76;
    for i in 0..total {
        synth.note_on_at((i % 128) as u8, 100, (i / 128 % 16) as u8, 0, false);
    }
    for i in 0..total {
        synth.note_off_at((i % 128) as u8, 0, (i / 128 % 16) as u8, 1, false);
    }
    render(&mut synth);
    let events = seen(&state);
    let count = |t: u16| events.iter().filter(|e| e.event_type == t).count();
    assert_eq!(
        count(CLAP_EVENT_NOTE_ON),
        crate::note_input::NOTE_BLOCK_CAPACITY
    );
    assert_eq!(count(CLAP_EVENT_NOTE_OFF), total);
    assert_eq!(dropped(&mut synth), 76);
}

#[test]
fn a_note_on_past_capacity_is_dropped_and_counted() {
    let (state, mut synth) = instrument();
    for i in 0..crate::note_input::NOTE_BLOCK_CAPACITY {
        synth.note_on_at((i % 128) as u8, 100, 0, 0, false);
    }
    assert_eq!(dropped(&mut synth), 0);
    synth.note_on_at(1, 100, 0, 0, false);
    assert_eq!(dropped(&mut synth), 1);
    render(&mut synth);
    assert_eq!(seen(&state).len(), crate::note_input::NOTE_BLOCK_CAPACITY);
}

/// Expressions stop `NOTE_RESERVE` below the capacity; note-ons still fill
/// that reserve and every note-off still gets in.
#[test]
fn a_queue_full_of_expressions_still_takes_note_ons_and_every_note_off() {
    use crate::note_input::NOTE_BLOCK_CAPACITY;
    use crate::note_queue::{HELD_NOTE_SLOTS, NOTE_RESERVE};
    let (_state, mut synth) = instrument();
    for _ in 0..NOTE_BLOCK_CAPACITY {
        synth.pitch_bend_at(8192, 0, 0, false);
    }
    assert_eq!(dropped(&mut synth), NOTE_RESERVE as u64);
    for i in 0..NOTE_RESERVE {
        synth.note_on_at((i % 128) as u8, 100, 0, 0, false);
    }
    assert_eq!(
        dropped(&mut synth),
        NOTE_RESERVE as u64,
        "the reserve took the note-ons"
    );
    synth.note_on_at(1, 100, 0, 0, false);
    assert_eq!(dropped(&mut synth), NOTE_RESERVE as u64 + 1);
    for i in 0..HELD_NOTE_SLOTS {
        synth.note_off_at((i % 128) as u8, 0, (i / 128) as u8, 1, false);
    }
    assert_eq!(
        dropped(&mut synth),
        NOTE_RESERVE as u64 + 1,
        "every note-off fit"
    );
    render(&mut synth);
}

/// The engine's dropout counter gets each refused event once: the trait hands
/// over what was dropped since its last call.
#[test]
fn dropped_events_reach_the_dropout_counter_once() {
    let (_state, mut synth) = instrument();
    for i in 0..crate::note_input::NOTE_BLOCK_CAPACITY + 3 {
        synth.note_on_at((i % 128) as u8, 100, 0, 0, false);
    }
    assert_eq!(synth.take_dropped_events(), 3);
    assert_eq!(synth.take_dropped_events(), 0, "handed over once");
}

/// Sustain off and all-notes-off are releases and still get in; sustain
/// on is not and is refused.
#[test]
fn sustain_off_gets_through_a_full_queue() {
    let (_state, mut synth) = instrument();
    for i in 0..crate::note_input::NOTE_BLOCK_CAPACITY {
        synth.note_on_at((i % 128) as u8, 100, 0, 0, false);
    }
    synth.control_change_at(64, 127, 0, 0, false);
    assert_eq!(dropped(&mut synth), 1, "sustain on is refused");
    synth.control_change_at(64, 0, 0, 0, false);
    synth.control_change_at(123, 0, 0, 0, false);
    synth.control_change_at(120, 0, 3, 0, false);
    assert_eq!(
        dropped(&mut synth),
        1,
        "sustain off and all notes off got in"
    );
    render(&mut synth);
}

/// A dense block over three channels: neither the queueing nor the
/// render allocates.
#[test]
fn a_block_of_1024_ons_and_300_offs_on_3_channels() {
    let (state, mut synth) = instrument();
    // The fake's recording allocates.
    state.record_events.store(false, Ordering::Relaxed);
    render(&mut synth);
    let mut out = vec![0.0f32; BLOCK * 2];
    let transport = TransportInfo {
        tempo_bpm: 120.0,
        time_sig_num: 4,
        time_sig_den: 4,
        ..Default::default()
    };
    let (allocs, frees) = crate::audio_role::run_as_audio_role(|| {
        let a = (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        );
        for i in 0..1024usize {
            synth.note_on_at(
                (i % 128) as u8,
                100,
                (i / 128 % 3) as u8,
                i as u32 % 500,
                false,
            );
        }
        for i in 0..300usize {
            synth.note_off_at((i % 128) as u8, 0, (i / 128 % 3) as u8, 500, false);
        }
        synth.render(&mut out, 2, 48_000, 1.0, 1.0, &transport);
        (
            alloc_counter::thread_alloc_count() - a.0,
            alloc_counter::thread_free_count() - a.1,
        )
    });
    assert_eq!((allocs, frees), (0, 0));
    assert_eq!(dropped(&mut synth), 0);
}

#[test]
fn live_events_on_channel_3_reach_the_plugin_on_channel_3_and_the_expression_is_live() {
    use crate::live_events::{BlockCapture, LiveEvent, LiveSource, LiveTiming};
    let (state, synth) = instrument();
    let track = crate::audio::TrackHandle::new(1);
    track.set_instrument(Some(synth));
    for event in [
        LiveEvent::NoteOn {
            note: 60,
            velocity: 100,
            channel: 3,
        },
        LiveEvent::NoteExpression {
            note: 60,
            channel: 3,
            kind: NoteExpressionKind::Pressure,
            value: 0.5,
        },
        LiveEvent::NoteOff {
            note: 60,
            channel: 3,
        },
    ] {
        track.live_events.push_at(event, 0, LiveSource::NONE);
    }
    {
        let mut slot = track.instrument.lock_for_test();
        track.drain_live_events(
            slot.as_mut().unwrap().as_mut(),
            &LiveTiming::IMMEDIATE,
            &BlockCapture::NONE,
            &crate::audio::DropoutCounters::default(),
        );
        render(slot.as_mut().unwrap());
    }
    let summary: Vec<(u16, i16, bool)> = seen(&state)
        .iter()
        .map(|e| (e.event_type, e.channel, e.flags & CLAP_EVENT_IS_LIVE != 0))
        .collect();
    assert_eq!(
        summary,
        [
            (CLAP_EVENT_NOTE_ON, 3, true),
            (CLAP_EVENT_NOTE_EXPRESSION, 3, true),
            (CLAP_EVENT_NOTE_OFF, 3, true),
        ]
    );
}

#[test]
fn a_placed_notes_expression_is_not_flagged_live() {
    let (state, mut synth) = instrument();
    synth.note_on_at(60, 100, 0, 0, false);
    synth.note_expression_at(60, 0, -1, NoteExpressionKind::Pan, 0.5, 0, false);
    render(&mut synth);
    let expression = seen(&state)
        .into_iter()
        .find(|e| e.event_type == CLAP_EVENT_NOTE_EXPRESSION)
        .unwrap();
    assert_eq!(expression.flags & CLAP_EVENT_IS_LIVE, 0);
}
