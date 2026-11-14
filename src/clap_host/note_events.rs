//! Notes and MIDI as CLAP input events: the conversions the instrument
//! (its queued notes) and an effect with a note port (the notes another
//! track sends it, `note_input`) share, so both speak to a plugin the same
//! way in either dialect.

use super::*;
use crate::midi_clip::NoteExpressionKind;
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

/// `expression_to_clap` the other way: a session expression and its value, `None` for an id
/// the session has no kind for (volume, vibrato).
fn expression_from_clap(expression_id: i32, value: f64) -> Option<(NoteExpressionKind, f32)> {
    use NoteExpressionKind as K;
    let kind = K::ALL
        .into_iter()
        .find(|&kind| expression_to_clap(kind, 0.0).0 == expression_id)?;
    let value = match kind {
        K::Pan => value * 2.0 - 1.0,
        _ => value,
    };
    Some((kind, value as f32))
}

/// A note, note expression or MIDI event a plugin sent (`clap_output_events.try_push`) as the
/// session's event at its frame; `None` for any other event, or one too short for its type.
///
/// # Safety
/// `header` points at an event of `header.size` bytes.
pub(super) unsafe fn tap_of_output_event(header: &ClapEventHeader) -> Option<TapEvent> {
    let size = header.size as usize;
    let event = header as *const ClapEventHeader;
    let tap = match header.event_type {
        CLAP_EVENT_NOTE_ON | CLAP_EVENT_NOTE_OFF if size >= size_of::<ClapEventNote>() => {
            let note = &*(event as *const ClapEventNote);
            let kind = if header.event_type == CLAP_EVENT_NOTE_ON {
                TapKind::NoteOn
            } else {
                TapKind::NoteOff
            };
            let velocity = (note.velocity.clamp(0.0, 1.0) * 127.0) as f32;
            let mut tap = TapEvent::new(
                kind,
                note.key.clamp(0, 127) as u8,
                note.channel.clamp(0, 15) as u8,
                velocity,
                header.time,
            );
            tap.note_id = note.note_id;
            Some(tap)
        }
        CLAP_EVENT_NOTE_EXPRESSION if size >= size_of::<ClapEventNoteExpression>() => {
            let e = &*(event as *const ClapEventNoteExpression);
            let (kind, value) = expression_from_clap(e.expression_id, e.value)?;
            let mut tap = TapEvent::new(
                TapKind::Expression(kind),
                e.key.clamp(0, 127) as u8,
                e.channel.clamp(0, 15) as u8,
                value,
                header.time,
            );
            tap.note_id = e.note_id;
            Some(tap)
        }
        CLAP_EVENT_MIDI if size >= size_of::<ClapEventMidi>() => {
            TapEvent::from_midi((*(event as *const ClapEventMidi)).data, header.time)
        }
        _ => None,
    }?;
    // Live only when the plugin says so; never a bypass.
    Some(if header.flags & CLAP_EVENT_IS_LIVE != 0 {
        tap.with_flag(TapEvent::LIVE)
    } else {
        tap
    })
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
        // A key played just now is said to be, as the instrument path does.
        let flags = if event.is_live() {
            CLAP_EVENT_IS_LIVE
        } else {
            0
        };
        held.follow_tap(event);
        match event.kind {
            TapKind::NoteOn | TapKind::NoteOff => {
                let on = event.kind == TapKind::NoteOn;
                let velocity = event.a.clamp(0.0, 127.0) as u8;
                push_note(list, dialect, event.key, velocity, channel, on, time, flags);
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
                    flags,
                );
            }
            TapKind::ControlChange => {
                let data = [0xB0 | channel, event.key & 0x7F, (event.a as u8) & 0x7F];
                push_midi(list, data, time, flags);
            }
            TapKind::PitchBend => {
                let v = (event.a as u16).min(0x3FFF);
                push_midi(
                    list,
                    [0xE0 | channel, (v & 0x7F) as u8, ((v >> 7) & 0x7F) as u8],
                    time,
                    flags,
                );
            }
        }
    }
}
