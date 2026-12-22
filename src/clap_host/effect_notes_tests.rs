//! Notes into a CLAP effect with a note port (`ClapEffect::set_notes`,
//! `note_events.rs`), against the fake plugin: what it is handed and when,
//! that a note wakes it, and that a plugin without a note port hears
//! nothing. And back out of one with a note output (`Effect::take_notes`,
//! `events::OutputContext`): what is collected, and what is not.

use super::fake_plugin::{fake_effect_sized, FakeState};
use super::*;
use crate::note_log::{NoteList, TapEvent, TapKind, NOTE_OUT_CAPACITY};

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

/// An effect that sends back every note it is handed; with `output` it
/// declares the note output port that makes the host collect them.
fn echoing_fx(output: bool) -> (Arc<FakeState>, Box<dyn Effect>) {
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
    state.note_output.store(output, Ordering::Relaxed);
    state.echo_notes.store(true, Ordering::Relaxed);
    let (effect, _) = fake_effect_sized(state.clone(), "Fake FX", BLOCK);
    (state, effect)
}

fn taken(effect: &mut Box<dyn Effect>) -> Vec<(TapKind, u8, u32)> {
    let mut out = NoteList::preallocated();
    effect.take_notes(&mut out);
    out.events()
        .iter()
        .map(|e| (e.kind, e.key, e.offset_frames))
        .collect()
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
        flags: 0,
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
    // Both plugins share `state`, which holds the host of the one loaded last, `midi`'s, and
    // `effect` reads it as it drops: `midi` is declared first so it drops last, on unwinding
    // too (the other order read a freed host, a crash on Windows).
    let mut midi: Box<dyn Effect>;
    let (state, mut effect) = fx(true, CLAP_PROCESS_CONTINUE);
    // A fresh load picks the dialect up.
    state
        .note_dialects
        .store(CLAP_NOTE_DIALECT_MIDI, Ordering::Relaxed);
    midi = fake_effect_sized(state.clone(), "Fake FX", BLOCK).0;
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

#[test]
fn a_fake_effect_with_a_note_output_hands_back_the_notes_it_was_given_at_their_offsets() {
    let (_state, mut effect) = echoing_fx(true);
    assert!(effect.as_any_mut().downcast_mut::<ClapEffect>().is_some());
    assert!(effect.has_note_output());
    block(
        &mut effect,
        &[
            tap(TapKind::NoteOn, 60, 100.0, 10),
            tap(TapKind::NoteOn, 64, 90.0, 10),
            tap(TapKind::NoteOff, 60, 0.0, 40),
        ],
        0.1,
    );
    assert_eq!(
        taken(&mut effect),
        [
            (TapKind::NoteOn, 60, 10),
            (TapKind::NoteOn, 64, 10),
            (TapKind::NoteOff, 60, 40)
        ]
    );
}

#[test]
fn a_second_take_notes_gives_nothing_and_a_block_without_notes_hands_back_none() {
    let (_state, mut effect) = echoing_fx(true);
    block(&mut effect, &[tap(TapKind::NoteOn, 60, 100.0, 5)], 0.1);
    assert_eq!(taken(&mut effect).len(), 1);
    assert!(taken(&mut effect).is_empty(), "taken once");
    block(&mut effect, &[tap(TapKind::NoteOn, 62, 100.0, 5)], 0.1);
    block(&mut effect, &[], 0.1);
    assert!(
        taken(&mut effect).is_empty(),
        "only the last block's notes are handed back"
    );
}

#[test]
fn an_effect_without_a_note_output_hands_back_nothing_even_when_it_sends_notes() {
    let (state, mut effect) = echoing_fx(false);
    block(&mut effect, &[tap(TapKind::NoteOn, 60, 100.0, 10)], 0.1);
    assert!(
        state.processes.load(Ordering::Relaxed) > 0,
        "it ran and echoed"
    );
    assert!(taken(&mut effect).is_empty());
}

fn note_on_event(key: i16, time: u32) -> ClapEventNote {
    ClapEventNote {
        header: ClapEventHeader {
            size: std::mem::size_of::<ClapEventNote>() as u32,
            time,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            event_type: CLAP_EVENT_NOTE_ON,
            flags: 0,
        },
        note_id: -1,
        port_index: 0,
        channel: 0,
        key,
        velocity: 0.5,
    }
}

#[test]
fn notes_past_the_lists_capacity_are_dropped_and_counted_without_allocating() {
    let readouts = crate::plugin_readouts::PluginReadouts::default();
    let mut notes = NoteList::preallocated();
    let sent = NOTE_OUT_CAPACITY + 100;
    let event = note_on_event(60, 3);
    let (allocs, frees) = {
        let context = OutputContext::new(&readouts, Some(&mut notes));
        let list = context.events();
        let (a, f) = (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        );
        for _ in 0..sent {
            assert!(unsafe { (list.try_push)(&list, &event.header) });
        }
        (
            alloc_counter::thread_alloc_count() - a,
            alloc_counter::thread_free_count() - f,
        )
    };
    assert_eq!((allocs, frees), (0, 0));
    assert_eq!(notes.events().len(), NOTE_OUT_CAPACITY);
    assert_eq!(notes.take_dropped(), 100);
}

#[test]
fn a_param_change_sent_with_notes_still_reaches_the_readouts() {
    let readouts = crate::plugin_readouts::PluginReadouts::default();
    let mut notes = NoteList::preallocated();
    let param = ClapEventParamValue {
        header: ClapEventHeader {
            size: std::mem::size_of::<ClapEventParamValue>() as u32,
            time: 0,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            event_type: CLAP_EVENT_PARAM_VALUE,
            flags: 0,
        },
        param_id: 7,
        cookie: std::ptr::null_mut(),
        note_id: -1,
        port_index: -1,
        channel: -1,
        key: -1,
        value: 0.25,
    };
    let note = note_on_event(62, 9);
    {
        let context = OutputContext::new(&readouts, Some(&mut notes));
        let list = context.events();
        unsafe {
            (list.try_push)(&list, &note.header);
            (list.try_push)(&list, &param.header);
        }
    }
    assert_eq!(readouts.take_changed_param(), Some(7));
    assert_eq!(notes.events().len(), 1, "the param is no note");
    assert_eq!(
        (notes.events()[0].key, notes.events()[0].offset_frames),
        (62, 9)
    );
}
