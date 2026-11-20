//! The one admission rule of every note queue: what a full queue keeps an event for, by what
//! the event is worth (a release, a note-on, an expression). The queues differ only in the
//! named capacity they are built for (`admit_with`'s `cap`); the room kept for releases is
//! the same for all, so a note that sounds can always be ended.

use crate::note_log::{TapEvent, TapKind};

/// The notes an instrument can hold at once: 16 channels of 128 keys, the
/// size `HeldNotes` tracks. Every one of them can need a release in a block.
pub const HELD_NOTE_SLOTS: usize = 16 * 128;

/// Expression traffic (bends, pressure, CCs, curve points) stops this many
/// events below a queue's capacity, so a burst of it at a loop wrap never
/// crowds out the note-ons that follow.
pub const NOTE_RESERVE: usize = 256;

/// What an event is worth to a full queue (`admit`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventClass {
    /// Ends sound (see `is_release_midi`): always taken.
    Release,
    /// Starts a note.
    Note,
    /// Bends, pressure, CCs and note expressions: the first to go.
    Expression,
}

/// Whether a queue holding `len` events takes one of `class`: a release below `cap +
/// release_reserve` (so a full block never leaves a note hanging), a note-on below `cap`, an
/// expression below `cap - NOTE_RESERVE`. `cap` is the named capacity the queue was built for,
/// never `Vec::capacity()`, which may be larger; storage is `cap + release_reserve`.
#[inline]
pub fn admit_with(len: usize, cap: usize, release_reserve: usize, class: EventClass) -> bool {
    match class {
        EventClass::Release => len < cap + release_reserve,
        EventClass::Note => len < cap,
        EventClass::Expression => len < cap.saturating_sub(NOTE_RESERVE),
    }
}

/// `admit_with` for the queues that can hold a release for every note an instrument holds.
#[inline]
pub fn admit(len: usize, cap: usize, class: EventClass) -> bool {
    admit_with(len, cap, HELD_NOTE_SLOTS, class)
}

/// The class of a raw MIDI message.
pub fn class_of_midi(data: [u8; 3]) -> EventClass {
    if is_release_midi(data) {
        EventClass::Release
    } else if data[0] & 0xF0 == 0x90 {
        EventClass::Note
    } else {
        EventClass::Expression
    }
}

/// The class of a logged event.
pub fn class_of_tap(event: &TapEvent) -> EventClass {
    match event.kind {
        TapKind::NoteOff => EventClass::Release,
        TapKind::NoteOn => EventClass::Note,
        TapKind::ControlChange if is_release_cc(event.key, event.a as u8) => EventClass::Release,
        TapKind::ControlChange | TapKind::Expression(_) | TapKind::PitchBend => {
            EventClass::Expression
        }
    }
}

/// Whether a raw MIDI message ends sound: note-off, note-on with velocity 0,
/// sustain off (CC 64 below 64), all sound off (CC 120), all notes off (CC 123).
pub fn is_release_midi(data: [u8; 3]) -> bool {
    match data[0] & 0xF0 {
        0x80 => true,
        0x90 => data[2] == 0,
        0xB0 => is_release_cc(data[1], data[2]),
        _ => false,
    }
}

/// `is_release_midi` for a control change.
pub fn is_release_cc(cc: u8, value: u8) -> bool {
    (cc == 64 && value < 64) || cc == 120 || cc == 123
}
