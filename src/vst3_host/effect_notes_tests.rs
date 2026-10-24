//! Notes into a VST3 effect with an event input (`Vst3Effect::set_notes`),
//! against the fake plugin: the event list it is handed, a note waking a
//! sleeping plugin, and no events for an effect without the bus.

use super::fake_plugin::FakeState;
use super::lifecycle_tests::{config, fake_effect};
use super::*;
use crate::effects::Effect;
use crate::note_log::{TapEvent, TapKind};
use std::sync::atomic::Ordering;
use std::sync::Arc;

const BLOCK: usize = 64;
const RATE: u32 = 48_000;
const QUIET_BLOCKS: usize = 750;

fn fx(event_in: bool) -> (Arc<FakeState>, Vst3Effect, Box<Vst3Gui>) {
    let state = FakeState::new(config(true));
    if event_in {
        state.layout.lock().unwrap().event_in = 1;
    }
    state.record_midi.store(true, Ordering::SeqCst);
    let (effect, gui) = fake_effect(&state);
    (state, effect, gui)
}

fn tap(kind: TapKind, key: u8, a: f32, offset_frames: u32) -> TapEvent {
    TapEvent {
        kind,
        key,
        channel: 0,
        note_id: -1,
        a,
        b: 0.0,
        offset_frames,
    }
}

fn block(effect: &mut Vst3Effect, notes: &[TapEvent]) {
    let mut buffer = vec![0.0f32; BLOCK * 2];
    crate::lock::as_audio_thread(|| {
        effect.set_notes(notes);
        effect.process(&mut buffer, 2, RATE);
    });
}

fn last_events(state: &FakeState) -> Vec<(i32, bool, i16)> {
    state
        .blocks_seen
        .lock()
        .unwrap()
        .last()
        .map(|b| {
            b.events
                .iter()
                .map(|e| (e.offset, e.is_on, e.pitch))
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn an_effect_with_an_event_input_receives_the_notes_at_their_offsets() {
    let (state, mut effect, _gui) = fx(true);
    assert!(effect.has_event_in());
    block(
        &mut effect,
        &[
            tap(TapKind::NoteOn, 60, 100.0, 10),
            tap(TapKind::NoteOff, 60, 0.0, 40),
            tap(TapKind::ControlChange, 7, 99.0, 41),
        ],
    );
    assert_eq!(last_events(&state), [(10, true, 60), (40, false, 60)]);
    block(&mut effect, &[]);
    assert!(last_events(&state).is_empty(), "handed over once");
}

#[test]
fn an_effect_without_an_event_input_hears_no_notes() {
    let (state, mut effect, _gui) = fx(false);
    assert!(!effect.has_event_in());
    block(&mut effect, &[tap(TapKind::NoteOn, 60, 100.0, 10)]);
    assert!(last_events(&state).is_empty());
}

#[test]
fn a_sleeping_effect_wakes_on_a_note() {
    let (state, mut effect, _gui) = fx(true);
    state.quiet.store(true, Ordering::SeqCst);
    for _ in 0..QUIET_BLOCKS + 5 {
        block(&mut effect, &[]);
    }
    assert!(effect.is_asleep_for_test(), "it slept");
    state.quiet.store(false, Ordering::SeqCst);
    let before = state.count("processor.process");
    block(&mut effect, &[tap(TapKind::NoteOn, 64, 90.0, 7)]);
    assert!(
        state.count("processor.process") > before,
        "woken and processed"
    );
    assert_eq!(last_events(&state), [(7, true, 64)]);
}
