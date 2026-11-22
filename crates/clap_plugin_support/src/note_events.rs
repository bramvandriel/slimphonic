//! A block's note events as an instrument decodes them from the host's list:
//! one reader ([`note_events`]) that applies CLAP's addressing rules once, so
//! no instrument carries its own copy of them.

use clap_abi::{
    ClapEventMidi, ClapEventNote, ClapEventNoteExpression, ClapInputEvents,
    CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_MIDI, CLAP_EVENT_NOTE_CHOKE, CLAP_EVENT_NOTE_EXPRESSION,
    CLAP_EVENT_NOTE_OFF, CLAP_EVENT_NOTE_ON, CLAP_NOTE_EXPRESSION_BRIGHTNESS,
    CLAP_NOTE_EXPRESSION_PAN, CLAP_NOTE_EXPRESSION_PRESSURE, CLAP_NOTE_EXPRESSION_TUNING,
};

/// Which sounding notes a note-off, choke or expression addresses. In CLAP
/// `-1` in the key, channel or note id is a wildcard (`None` here); the note
/// id is the most exact address a host can give.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NoteMatch {
    pub key: Option<u8>,
    pub channel: Option<i16>,
    pub note_id: Option<i32>,
}

impl NoteMatch {
    fn of(key: i16, channel: i16, note_id: i32) -> Option<Self> {
        let key = match key {
            -1 => None,
            k if (0..128).contains(&k) => Some(k as u8),
            _ => return None,
        };
        Some(Self {
            key,
            channel: (channel >= 0).then_some(channel),
            note_id: (note_id >= 0).then_some(note_id),
        })
    }
}

/// Which per-note expression an event carries: the four the bundled instruments answer
/// (value ranges as CLAP sends them: pan 0..1 with 0.5 centre, tuning in semitones, pressure
/// and brightness 0..1) and any other id as it came, so a note effect can pass it on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExpressionKind {
    Pan,
    Tuning,
    Pressure,
    Brightness,
    Other(i32),
}

impl ExpressionKind {
    pub fn from_clap_id(id: i32) -> Self {
        match id {
            CLAP_NOTE_EXPRESSION_PAN => Self::Pan,
            CLAP_NOTE_EXPRESSION_TUNING => Self::Tuning,
            CLAP_NOTE_EXPRESSION_PRESSURE => Self::Pressure,
            CLAP_NOTE_EXPRESSION_BRIGHTNESS => Self::Brightness,
            other => Self::Other(other),
        }
    }

    pub fn clap_id(self) -> i32 {
        match self {
            Self::Pan => CLAP_NOTE_EXPRESSION_PAN,
            Self::Tuning => CLAP_NOTE_EXPRESSION_TUNING,
            Self::Pressure => CLAP_NOTE_EXPRESSION_PRESSURE,
            Self::Brightness => CLAP_NOTE_EXPRESSION_BRIGHTNESS,
            Self::Other(id) => id,
        }
    }

    /// The kind a voice's [`note_expression::NoteExpressions`] answers; `None` for any other.
    pub fn known(self) -> Option<note_expression::Kind> {
        match self {
            Self::Pan => Some(note_expression::Kind::Pan),
            Self::Tuning => Some(note_expression::Kind::Tuning),
            Self::Pressure => Some(note_expression::Kind::Pressure),
            Self::Brightness => Some(note_expression::Kind::Brightness),
            Self::Other(_) => None,
        }
    }
}

/// One decoded note event.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NoteEvent {
    /// A note starts. `velocity` is clamped to 0..=1; a MIDI note-on arrives
    /// here too (velocity byte / 127, no note id).
    On {
        key: u8,
        channel: i16,
        note_id: Option<i32>,
        velocity: f64,
    },
    /// A key release; a MIDI note-off (or note-on with velocity 0) arrives here.
    /// `release_velocity` is the key's release speed, 0..=1 (a CLAP note-off's `velocity`, a
    /// MIDI note-off's byte / 127); `None` when not sensed, which is how a velocity of 0
    /// arrives (a note-on with velocity 0 included).
    Off {
        note: NoteMatch,
        release_velocity: Option<f64>,
    },
    /// The notes end now, with no release tail.
    Choke(NoteMatch),
    /// A per-note expression with a finite value.
    Expression {
        note: NoteMatch,
        kind: ExpressionKind,
        value: f64,
    },
    /// Any other raw MIDI message (controller, bend, ...), for an instrument
    /// that listens to some.
    Midi([u8; 3]),
}

/// A note-off's velocity as a release velocity: `None` for 0 or a value that is not finite.
fn release_velocity(velocity: f64) -> Option<f64> {
    (velocity.is_finite() && velocity > 0.0).then(|| velocity.min(1.0))
}

/// `(frame offset, event)` of one decoded event.
pub type TimedNoteEvent = (u32, NoteEvent);

/// Every core-space note event of `in_events`, in the host's order. Dropped:
/// a note-on whose key is not 0..128, an address naming a key outside it
/// (the wildcard `-1` is fine), a non-finite expression value. A null list
/// is empty.
///
/// # Safety
/// `in_events` is null or the host's list for this call, and outlives the
/// iterator.
pub unsafe fn note_events(
    in_events: *const ClapInputEvents,
) -> impl Iterator<Item = TimedNoteEvent> {
    // SAFETY: the caller's contract; every deref below is behind the null check.
    let count = if in_events.is_null() {
        0
    } else {
        unsafe { ((*in_events).size)(in_events) }
    };
    (0..count).filter_map(move |i| unsafe {
        let header = ((*in_events).get)(in_events, i);
        if header.is_null() || (*header).space_id != CLAP_CORE_EVENT_SPACE_ID {
            return None;
        }
        let time = (*header).time;
        let event = match (*header).event_type {
            CLAP_EVENT_NOTE_ON => {
                let ev = &*(header as *const ClapEventNote);
                if !(0..128).contains(&ev.key) {
                    return None;
                }
                NoteEvent::On {
                    key: ev.key as u8,
                    channel: ev.channel,
                    note_id: (ev.note_id >= 0).then_some(ev.note_id),
                    velocity: if ev.velocity.is_finite() {
                        ev.velocity.clamp(0.0, 1.0)
                    } else {
                        0.0
                    },
                }
            }
            CLAP_EVENT_NOTE_OFF | CLAP_EVENT_NOTE_CHOKE => {
                let ev = &*(header as *const ClapEventNote);
                let note = NoteMatch::of(ev.key, ev.channel, ev.note_id)?;
                if (*header).event_type == CLAP_EVENT_NOTE_OFF {
                    NoteEvent::Off {
                        note,
                        release_velocity: release_velocity(ev.velocity),
                    }
                } else {
                    NoteEvent::Choke(note)
                }
            }
            CLAP_EVENT_NOTE_EXPRESSION => {
                let ev = &*(header as *const ClapEventNoteExpression);
                if !ev.value.is_finite() {
                    return None;
                }
                NoteEvent::Expression {
                    note: NoteMatch::of(ev.key, ev.channel, ev.note_id)?,
                    kind: ExpressionKind::from_clap_id(ev.expression_id),
                    value: ev.value,
                }
            }
            CLAP_EVENT_MIDI => {
                let data = (*(header as *const ClapEventMidi)).data;
                let [status, key, velocity] = data;
                let channel = (status & 0x0f) as i16;
                let key = key & 0x7f;
                match status & 0xf0 {
                    0x90 if velocity > 0 => NoteEvent::On {
                        key,
                        channel,
                        note_id: None,
                        velocity: f64::from(velocity.min(127)) / 127.0,
                    },
                    0x80 | 0x90 => NoteEvent::Off {
                        note: NoteMatch {
                            key: Some(key),
                            channel: Some(channel),
                            note_id: None,
                        },
                        release_velocity: release_velocity(f64::from(velocity.min(127)) / 127.0),
                    },
                    _ => NoteEvent::Midi(data),
                }
            }
            _ => return None,
        };
        Some((time, event))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap_abi::{ClapEventHeader, CLAP_EVENT_PARAM_VALUE};
    use std::ffi::c_void;

    /// One event of each shape, as raw bytes the list hands out by pointer.
    enum Raw {
        Note(ClapEventNote),
        Expression(ClapEventNoteExpression),
        Midi(ClapEventMidi),
    }

    fn header<T>(event_type: u16, time: u32) -> ClapEventHeader {
        ClapEventHeader {
            size: std::mem::size_of::<T>() as u32,
            time,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            event_type,
            flags: 0,
        }
    }

    fn note(event_type: u16, time: u32, key: i16, channel: i16, id: i32, velocity: f64) -> Raw {
        Raw::Note(ClapEventNote {
            header: header::<ClapEventNote>(event_type, time),
            note_id: id,
            port_index: 0,
            channel,
            key,
            velocity,
        })
    }

    fn midi(time: u32, data: [u8; 3]) -> Raw {
        Raw::Midi(ClapEventMidi {
            header: header::<ClapEventMidi>(CLAP_EVENT_MIDI, time),
            port_index: 0,
            data,
        })
    }

    unsafe extern "C" fn size(list: *const ClapInputEvents) -> u32 {
        (&*((*list).ctx as *const Vec<Raw>)).len() as u32
    }
    unsafe extern "C" fn get(list: *const ClapInputEvents, i: u32) -> *const ClapEventHeader {
        match &(&*((*list).ctx as *const Vec<Raw>))[i as usize] {
            Raw::Note(e) => &e.header,
            Raw::Expression(e) => &e.header,
            Raw::Midi(e) => &e.header,
        }
    }

    fn decode(events: &Vec<Raw>) -> Vec<TimedNoteEvent> {
        let list = ClapInputEvents {
            ctx: events as *const _ as *mut c_void,
            size,
            get,
        };
        unsafe { note_events(&list) }.collect()
    }

    const ON: u16 = CLAP_EVENT_NOTE_ON;
    const OFF: u16 = CLAP_EVENT_NOTE_OFF;
    const CHOKE: u16 = CLAP_EVENT_NOTE_CHOKE;

    #[test]
    fn a_null_list_is_empty() {
        assert_eq!(unsafe { note_events(std::ptr::null()) }.count(), 0);
    }

    #[test]
    fn a_note_on_keeps_its_address_and_clamps_the_velocity() {
        let got = decode(&vec![
            note(ON, 4, 60, 2, 9, 1.5),
            note(ON, 5, 61, 0, -1, f64::NAN),
            note(ON, 6, -1, 0, -1, 1.0),
            note(ON, 7, 128, 0, -1, 1.0),
        ]);
        assert_eq!(
            got,
            vec![
                (
                    4,
                    NoteEvent::On {
                        key: 60,
                        channel: 2,
                        note_id: Some(9),
                        velocity: 1.0
                    }
                ),
                (
                    5,
                    NoteEvent::On {
                        key: 61,
                        channel: 0,
                        note_id: None,
                        velocity: 0.0
                    }
                ),
            ]
        );
    }

    #[test]
    fn wildcards_in_a_note_off_or_choke_become_none() {
        let got = decode(&vec![
            note(OFF, 0, -1, -1, -1, 0.0),
            note(CHOKE, 1, 64, -1, 7, 0.0),
            note(OFF, 2, 200, 0, -1, 0.0),
        ]);
        let all = NoteMatch::default();
        let key_and_id = NoteMatch {
            key: Some(64),
            channel: None,
            note_id: Some(7),
        };
        assert_eq!(
            got,
            vec![
                (
                    0,
                    NoteEvent::Off {
                        note: all,
                        release_velocity: None
                    }
                ),
                (1, NoteEvent::Choke(key_and_id))
            ]
        );
    }

    #[test]
    fn an_expression_is_addressed_like_a_note_off_and_must_be_finite() {
        let expr = |value| {
            Raw::Expression(ClapEventNoteExpression {
                header: header::<ClapEventNoteExpression>(CLAP_EVENT_NOTE_EXPRESSION, 3),
                expression_id: 2,
                note_id: -1,
                port_index: 0,
                channel: -1,
                key: 60,
                value,
            })
        };
        let got = decode(&vec![expr(0.5), expr(f64::INFINITY)]);
        assert_eq!(
            got,
            vec![(
                3,
                NoteEvent::Expression {
                    note: NoteMatch {
                        key: Some(60),
                        channel: None,
                        note_id: None
                    },
                    kind: ExpressionKind::Tuning,
                    value: 0.5
                }
            )]
        );
    }

    #[test]
    fn midi_notes_become_notes_and_the_rest_stays_raw() {
        let got = decode(&vec![
            midi(0, [0x93, 64, 127]),
            midi(1, [0x93, 64, 0]),
            midi(2, [0x83, 64, 40]),
            midi(3, [0xB0, 1, 90]),
        ]);
        let off = |release_velocity| NoteEvent::Off {
            note: NoteMatch {
                key: Some(64),
                channel: Some(3),
                note_id: None,
            },
            release_velocity,
        };
        assert_eq!(
            got,
            vec![
                (
                    0,
                    NoteEvent::On {
                        key: 64,
                        channel: 3,
                        note_id: None,
                        velocity: 1.0
                    }
                ),
                (1, off(None)),
                (2, off(Some(40.0 / 127.0))),
                (3, NoteEvent::Midi([0xB0, 1, 90])),
            ]
        );
    }

    #[test]
    fn a_release_velocity_comes_from_a_clap_off_a_midi_off_and_is_none_when_zero() {
        let got = decode(&vec![
            note(OFF, 0, 60, 0, -1, 0.25),
            note(OFF, 1, 60, 0, -1, 0.0),
            note(OFF, 2, 60, 0, -1, 7.0),
            note(OFF, 3, 60, 0, -1, f64::NAN),
            midi(4, [0x80, 60, 127]),
            midi(5, [0x90, 60, 0]),
        ]);
        let velocities: Vec<_> = got
            .iter()
            .map(|(_, e)| match e {
                NoteEvent::Off {
                    release_velocity, ..
                } => *release_velocity,
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(
            velocities,
            vec![Some(0.25), None, Some(1.0), None, Some(1.0), None]
        );
    }

    #[test]
    fn expression_ids_decode_to_typed_kinds_and_other_ids_round_trip() {
        let kind_of = |id| {
            let raw = Raw::Expression(ClapEventNoteExpression {
                header: header::<ClapEventNoteExpression>(CLAP_EVENT_NOTE_EXPRESSION, 0),
                expression_id: id,
                note_id: -1,
                port_index: 0,
                channel: -1,
                key: 60,
                value: 0.5,
            });
            match decode(&vec![raw])[0].1 {
                NoteEvent::Expression { kind, .. } => kind,
                other => panic!("{other:?}"),
            }
        };
        use clap_abi::{
            CLAP_NOTE_EXPRESSION_BRIGHTNESS as BRIGHTNESS, CLAP_NOTE_EXPRESSION_PAN as PAN,
            CLAP_NOTE_EXPRESSION_PRESSURE as PRESSURE, CLAP_NOTE_EXPRESSION_TUNING as TUNING,
        };
        assert_eq!(kind_of(PAN), ExpressionKind::Pan);
        assert_eq!(kind_of(TUNING), ExpressionKind::Tuning);
        assert_eq!(kind_of(PRESSURE), ExpressionKind::Pressure);
        assert_eq!(kind_of(BRIGHTNESS), ExpressionKind::Brightness);
        assert_eq!(kind_of(0), ExpressionKind::Other(0));
        for id in [PAN, TUNING, PRESSURE, BRIGHTNESS, 0, 3, 4] {
            assert_eq!(kind_of(id).clap_id(), id);
        }
        assert!(kind_of(3).known().is_none());
        assert_eq!(
            kind_of(PRESSURE).known(),
            Some(note_expression::Kind::Pressure)
        );
    }

    #[test]
    fn other_spaces_and_event_types_are_skipped() {
        let mut other_space = note(ON, 0, 60, 0, -1, 1.0);
        if let Raw::Note(e) = &mut other_space {
            e.header.space_id = 7;
        }
        let param_type = note(CLAP_EVENT_PARAM_VALUE, 1, 60, 0, -1, 1.0);
        assert!(decode(&vec![other_space, param_type]).is_empty());
    }
}
