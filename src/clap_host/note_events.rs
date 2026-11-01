//! Notes and MIDI as CLAP input events: the conversions the instrument
//! (its queued notes) and an effect with a note port (the notes another
//! track sends it, `note_input`) share, so both speak to a plugin the same
//! way in either dialect.

use super::*;
use crate::note_log::{TapEvent, TapKind};
use crate::plugin_sleep::HeldNotes;

/// Notes go to the first note input port: `port_index` is a port's position
/// in the `clap.note-ports` enumeration, not its id.
pub(super) const NOTE_PORT_INDEX: i16 = 0;

/// A note-on or -off at `time`. A MIDI-dialect port gets raw
/// `CLAP_EVENT_MIDI` bytes instead of `ClapEventNote`.
#[allow(clippy::too_many_arguments)]
pub(super) fn push_note(
    list: &mut EventList,
    dialect: u32,
    key: u8,
    velocity: u8,
    channel: u8,
    on: bool,
    time: u32,
    flags: u32,
) {
    if dialect == CLAP_NOTE_DIALECT_MIDI {
        let status = (if on { 0x90 } else { 0x80 }) | channel;
        list.push(ClapEventMidi {
            header: ClapEventHeader {
                size: std::mem::size_of::<ClapEventMidi>() as u32,
                time,
                space_id: CLAP_CORE_EVENT_SPACE_ID,
                event_type: CLAP_EVENT_MIDI,
                flags,
            },
            port_index: NOTE_PORT_INDEX as u16,
            data: [status, key, velocity],
        });
    } else {
        list.push(ClapEventNote {
            header: ClapEventHeader {
                size: std::mem::size_of::<ClapEventNote>() as u32,
                time,
                space_id: CLAP_CORE_EVENT_SPACE_ID,
                event_type: if on {
                    CLAP_EVENT_NOTE_ON
                } else {
                    CLAP_EVENT_NOTE_OFF
                },
                flags,
            },
            note_id: -1,
            port_index: NOTE_PORT_INDEX,
            channel: channel as i16,
            key: key as i16,
            velocity: velocity as f64 / 127.0,
        });
    }
}

/// CLAP's expression id and value range for a session expression: pan is
/// 0..1 (0.5 centre), tuning is semitones, pressure and brightness 0..1.
pub(super) fn expression_to_clap(
    kind: crate::midi_clip::NoteExpressionKind,
    value: f32,
) -> (i32, f64) {
    use crate::midi_clip::NoteExpressionKind as K;
    match kind {
        K::Pan => (CLAP_NOTE_EXPRESSION_PAN, (value as f64 + 1.0) / 2.0),
        K::Tuning => (CLAP_NOTE_EXPRESSION_TUNING, value as f64),
        K::Pressure => (CLAP_NOTE_EXPRESSION_PRESSURE, value as f64),
        K::Brightness => (CLAP_NOTE_EXPRESSION_BRIGHTNESS, value as f64),
    }
}

/// A note expression for the note on `key`; a MIDI-dialect port has none.
#[allow(clippy::too_many_arguments)]
pub(super) fn push_expression(
    list: &mut EventList,
    dialect: u32,
    key: u8,
    channel: u8,
    note_id: i32,
    expression_id: i32,
    value: f64,
    time: u32,
    flags: u32,
) {
    if dialect == CLAP_NOTE_DIALECT_MIDI {
        return;
    }
    list.push(ClapEventNoteExpression {
        header: ClapEventHeader {
            size: std::mem::size_of::<ClapEventNoteExpression>() as u32,
            time,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            event_type: CLAP_EVENT_NOTE_EXPRESSION,
            flags,
        },
        expression_id,
        note_id,
        port_index: NOTE_PORT_INDEX,
        channel: channel as i16,
        key: key as i16,
        value,
    });
}

/// Three raw MIDI bytes (a controller, a pitch bend).
pub(super) fn push_midi(list: &mut EventList, data: [u8; 3], time: u32, flags: u32) {
    list.push(ClapEventMidi {
        header: ClapEventHeader {
            size: std::mem::size_of::<ClapEventMidi>() as u32,
            time,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            event_type: CLAP_EVENT_MIDI,
            flags,
        },
        port_index: 0,
        data,
    });
}

/// The block's notes from another track as input events, in the order
/// given (time order); `held` follows the notes sent. An offset past the
/// block lands on `last_frame`.
pub(super) fn push_tap_events(
    list: &mut EventList,
    notes: &[TapEvent],
    dialect: u32,
    last_frame: u32,
    held: &mut HeldNotes,
) {
    for event in notes {
        let time = event.offset_frames.min(last_frame);
        let channel = event.channel & 0x0F;
        match event.kind {
            TapKind::NoteOn | TapKind::NoteOff => {
                let on = event.kind == TapKind::NoteOn;
                if on {
                    held.note_on(channel, event.key);
                } else {
                    held.note_off(channel, event.key);
                }
                let velocity = event.a.clamp(0.0, 127.0) as u8;
                push_note(list, dialect, event.key, velocity, channel, on, time, 0);
            }
            TapKind::Expression(kind) => {
                let (id, value) = expression_to_clap(kind, event.a);
                push_expression(
                    list,
                    dialect,
                    event.key,
                    channel,
                    event.note_id,
                    id,
                    value,
                    time,
                    0,
                );
            }
            TapKind::ControlChange => {
                let data = [0xB0 | channel, event.key & 0x7F, (event.a as u8) & 0x7F];
                held.follow_midi(data);
                push_midi(list, data, time, 0);
            }
            TapKind::PitchBend => {
                let v = (event.a as u16).min(0x3FFF);
                push_midi(
                    list,
                    [0xE0 | channel, (v & 0x7F) as u8, ((v >> 7) & 0x7F) as u8],
                    time,
                    0,
                );
            }
        }
    }
}
