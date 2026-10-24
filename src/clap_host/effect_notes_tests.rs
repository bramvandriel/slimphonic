//! Notes into a CLAP effect with a note port (`ClapEffect::set_notes`,
//! `note_events.rs`), against the fake plugin: what it is handed and when,
//! that a note wakes it, and that a plugin without a note port hears
//! nothing.

use super::fake_plugin::{fake_effect_sized, FakeState};
use super::*;
use crate::note_log::{TapEvent, TapKind};

const BLOCK: usize = 64;
const RATE: u32 = 48_000;
const QUIET_BLOCKS: usize = 750;
const STEREO_MAIN: (u32, u32) = (2, CLAP_AUDIO_PORT_IS_MAIN);

fn fx(note_port: bool, status: i32) -> (Arc<FakeState>, Box<dyn Effect>) {
    let state = Arc::new(FakeState::default());
    {
        let mut answers = state.answers.lock_ignore_poison();
        answers.push(c"clap.audio-ports");
        if note_port {
            answers.push(c"clap.note-ports");
        }
    }
    state
        .note_dialects
        .store(CLAP_NOTE_DIALECT_CLAP, Ordering::Relaxed);
    *state.ports_in.lock_ignore_poison() = vec![STEREO_MAIN];
    *state.ports_out.lock_ignore_poison() = vec![STEREO_MAIN];
    state.set_status(status);
    state.record_events.store(true, Ordering::Relaxed);
    let (effect, _) = fake_effect_sized(state.clone(), "Fake FX", BLOCK);
    (state, effect)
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

fn block(effect: &mut Box<dyn Effect>, notes: &[TapEvent], level: f32) {
    let mut buffer = vec![level; BLOCK * 2];
    crate::audio_role::run_as_audio_role(|| {
        effect.set_notes(notes);
        effect.process(&mut buffer, 2, RATE);
    });
}

fn seen(state: &FakeState) -> Vec<(u16, u32, i16)> {
    state
        .events_seen
        .lock_ignore_poison()
        .iter()
        .map(|e| (e.event_type, e.time, e.key))
        .collect()
}

#[test]
fn an_effect_with_a_note_port_receives_the_notes_at_their_offsets() {
    let (state, mut effect) = fx(true, CLAP_PROCESS_CONTINUE);
    block(
        &mut effect,
        &[
            tap(TapKind::NoteOn, 60, 100.0, 10),
            tap(TapKind::NoteOff, 60, 0.0, 40),
        ],
        0.1,
    );
    assert_eq!(
        seen(&state),
        [(CLAP_EVENT_NOTE_ON, 10, 60), (CLAP_EVENT_NOTE_OFF, 40, 60)]
    );
    let velocity = state.events_seen.lock_ignore_poison()[0].value;
    assert!((velocity - 100.0 / 127.0).abs() < 1e-9);
    // Handed over once: the next block has none.
    block(&mut effect, &[], 0.1);
    assert_eq!(seen(&state).len(), 2);
}

#[test]
fn an_effect_without_a_note_port_hears_no_notes() {
    let (state, mut effect) = fx(false, CLAP_PROCESS_CONTINUE);
    block(&mut effect, &[tap(TapKind::NoteOn, 60, 100.0, 10)], 0.1);
    assert!(seen(&state).is_empty());
}

#[test]
fn a_sleeping_effect_wakes_on_a_note_and_hears_it() {
    let (state, mut effect) = fx(true, CLAP_PROCESS_CONTINUE_IF_NOT_QUIET);
    for _ in 0..QUIET_BLOCKS + 5 {
        block(&mut effect, &[], 0.0);
    }
    let starts = state.starts.load(Ordering::Relaxed);
    assert!(state.stops.load(Ordering::Relaxed) > 0, "it slept");
    block(&mut effect, &[tap(TapKind::NoteOn, 64, 90.0, 7)], 0.0);
    assert!(state.starts.load(Ordering::Relaxed) > starts, "woken");
    assert_eq!(seen(&state), [(CLAP_EVENT_NOTE_ON, 7, 64)]);
    assert_eq!(state.bad_calls.load(Ordering::Relaxed), 0);
}

#[test]
fn a_midi_dialect_port_gets_no_note_expression() {
    let (state, mut effect) = fx(true, CLAP_PROCESS_CONTINUE);
    // A fresh load picks the dialect up.
    state
        .note_dialects
        .store(CLAP_NOTE_DIALECT_MIDI, Ordering::Relaxed);
    let (_, mut midi) = {
        let (e, _) = fake_effect_sized(state.clone(), "Fake FX", BLOCK);
        (0, e)
    };
    let pan = tap(
        TapKind::Expression(crate::midi_clip::NoteExpressionKind::Pan),
        60,
        0.5,
        3,
    );
    block(&mut midi, &[pan], 0.1);
    assert!(seen(&state).is_empty(), "a MIDI port has no expressions");
    block(&mut effect, &[pan], 0.1);
    assert_eq!(seen(&state).len(), 1, "the CLAP-dialect one does");
}
