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
    synth.note_expression_at(60, 0, -1, NoteExpressionKind::Pan, 0.5, 40);
    synth.note_expression_at(60, 0, -1, NoteExpressionKind::Tuning, 2.0, 40);
    synth.note_expression_at(60, 0, -1, NoteExpressionKind::Pressure, 0.3, 40);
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
        synth.note_expression_at(key, 0, -1, NoteExpressionKind::Pan, -1.0, at);
        synth.note_expression_at(key, 0, -1, NoteExpressionKind::Tuning, 1.0, at);
        synth.note_expression_at(key, 0, -1, NoteExpressionKind::Pressure, 1.0, at);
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
    synth.note_expression_at(60, 0, -1, NoteExpressionKind::Pan, 0.5, 0);
    render(&mut synth);
    assert!(
        seen(&state).is_empty(),
        "MIDI bytes only, no CLAP note events"
    );
}
