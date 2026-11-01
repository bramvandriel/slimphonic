//! Placed notes' expressions and release velocity on their way to the
//! instrument (`schedule_block`): 120 BPM at 48 kHz, one beat is 24 000
//! samples.

use super::*;
use crate::instrument::TransportInfo;
use crate::midi_clip::{ExpressionValues, NoteExpressionKind};

const BEAT: u32 = 24_000;

#[derive(Debug, PartialEq)]
enum Heard {
    On(u8, u8, u32),
    Expression(u8, i32, NoteExpressionKind, f32, u32),
    Off(u8, u8, u32),
}

struct Recorder(Vec<Heard>);

impl Instrument for Recorder {
    fn note_on(&mut self, note: u8, velocity: u8) {
        self.note_on_at(note, velocity, 0, 0, false);
    }
    fn note_off(&mut self, note: u8) {
        self.note_off_at(note, 0, 0, 0, false);
    }
    fn note_on_at(&mut self, note: u8, velocity: u8, _: u8, offset: u32, _: bool) {
        self.0.push(Heard::On(note, velocity, offset));
    }
    fn note_off_at(&mut self, note: u8, velocity: u8, _: u8, offset: u32, _: bool) {
        self.0.push(Heard::Off(note, velocity, offset));
    }
    fn note_expression_at(
        &mut self,
        note: u8,
        _channel: u8,
        note_id: i32,
        kind: NoteExpressionKind,
        value: f32,
        offset: u32,
        _live: bool,
    ) {
        self.0
            .push(Heard::Expression(note, note_id, kind, value, offset));
    }
    fn render(&mut self, _: &mut [f32], _: usize, _: u32, _: f32, _: f32, _: &TransportInfo) {}
    fn reset(&mut self) {}
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// One block of two beats over `notes`, as the instrument heard it.
fn heard(notes: Vec<PlacedMidiNote>) -> Vec<Heard> {
    let track = TrackHandle::new(1);
    track.set_midi_notes(notes);
    let mut recorder = Recorder(Vec::new());
    crate::lock::as_audio_thread(|| {
        track.refresh_published();
        schedule_block(
            &track,
            &mut recorder,
            &mut Vec::with_capacity(NOTES_RESERVED),
            &mut Vec::with_capacity(NOTES_RESERVED),
            0,
            2 * BEAT as usize,
            None,
            0,
            false,
            None,
            120.0,
            48_000.0,
        );
    });
    recorder.0
}

fn note(pitch: u8, release_velocity: u8, expressions: ExpressionValues) -> PlacedMidiNote {
    PlacedMidiNote {
        note: pitch,
        start_beat: 0.5,
        length_beats: 0.5,
        velocity: 90,
        release_velocity,
        expressions,
    }
}

#[test]
fn a_placed_note_with_expressions_sends_them_right_after_its_note_on_and_its_release_velocity() {
    let on = BEAT / 2;
    let expressions = ExpressionValues {
        pan: Some(0.5),
        tuning: Some(2.0),
        pressure: Some(0.3),
        brightness: None,
    };
    assert_eq!(
        heard(vec![note(60, 100, expressions)]),
        [
            Heard::On(60, 90, on),
            Heard::Expression(60, -1, NoteExpressionKind::Pan, 0.5, on),
            Heard::Expression(60, -1, NoteExpressionKind::Tuning, 2.0, on),
            Heard::Expression(60, -1, NoteExpressionKind::Pressure, 0.3, on),
            Heard::Off(60, 100, BEAT),
        ]
    );
}

#[test]
fn a_placed_note_at_the_defaults_sends_no_expression() {
    assert_eq!(
        heard(vec![note(62, 64, ExpressionValues::default())]),
        [Heard::On(62, 90, BEAT / 2), Heard::Off(62, 64, BEAT)]
    );
}

/// The note-off of a note cut by a retriggering one of the same pitch
/// carries the first note's release velocity, not the new one's.
#[test]
fn a_retriggered_pitch_releases_the_earlier_note_with_its_own_velocity() {
    let first = PlacedMidiNote {
        length_beats: 1.0,
        ..note(60, 10, ExpressionValues::default())
    };
    let second = PlacedMidiNote {
        start_beat: 1.0,
        length_beats: 0.5,
        ..note(60, 99, ExpressionValues::default())
    };
    let events = heard(vec![first, second]);
    assert!(events.contains(&Heard::Off(60, 10, BEAT)), "{events:?}");
    assert!(
        events.contains(&Heard::Off(60, 99, BEAT * 3 / 2)),
        "{events:?}"
    );
}
