//! A note effect's side of notes: its `clap.note-ports` table ([`NotePort`],
//! [`PluginNotePorts`], [`Instance::note_ports_ext`]) and the notes it sends out of
//! `process` at a frame offset ([`push_note_on`], [`push_note_off`]). Reading the notes
//! that come in is [`crate::note_events`].

use crate::Instance;
use clap_abi::{
    ffi_guard, ClapEventHeader, ClapEventNote, ClapNotePortInfo, ClapOutputEvents, ClapPlugin,
    ClapPluginNotePorts, CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_IS_LIVE, CLAP_EVENT_NOTE_OFF,
    CLAP_EVENT_NOTE_ON, CLAP_NOTE_DIALECT_CLAP, CLAP_NOTE_DIALECT_MIDI,
};

/// One note port as `clap.note-ports` describes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotePort {
    pub id: u32,
    pub name: &'static str,
    /// `CLAP_NOTE_DIALECT_*` bits.
    pub supported_dialects: u32,
    pub preferred_dialect: u32,
}

impl NotePort {
    /// A port speaking CLAP's own note events only.
    pub const fn clap(id: u32, name: &'static str) -> Self {
        Self {
            id,
            name,
            supported_dialects: CLAP_NOTE_DIALECT_CLAP,
            preferred_dialect: CLAP_NOTE_DIALECT_CLAP,
        }
    }

    /// A port taking CLAP note events, and MIDI bytes as the fallback.
    pub const fn clap_and_midi(id: u32, name: &'static str) -> Self {
        Self {
            supported_dialects: CLAP_NOTE_DIALECT_CLAP | CLAP_NOTE_DIALECT_MIDI,
            ..Self::clap(id, name)
        }
    }
}

/// Shared state of a plugin with note ports, for [`Instance::note_ports_ext`]: the ports
/// are fixed per plugin type, so the table is two constants.
pub trait PluginNotePorts {
    const INPUTS: &'static [NotePort];
    const OUTPUTS: &'static [NotePort];
}

impl<S: PluginNotePorts, A> Instance<S, A> {
    /// A whole `clap.note-ports` answering from `S::INPUTS` and `S::OUTPUTS`.
    pub const fn note_ports_ext() -> ClapPluginNotePorts {
        ClapPluginNotePorts {
            count: Self::note_ports_count,
            get: Self::note_ports_get,
        }
    }

    fn note_ports(is_input: bool) -> &'static [NotePort] {
        if is_input {
            S::INPUTS
        } else {
            S::OUTPUTS
        }
    }

    unsafe extern "C" fn note_ports_count(_plugin: *const ClapPlugin, is_input: bool) -> u32 {
        ffi_guard(0, || Self::note_ports(is_input).len() as u32)
    }

    unsafe extern "C" fn note_ports_get(
        _plugin: *const ClapPlugin,
        index: u32,
        is_input: bool,
        info: *mut ClapNotePortInfo,
    ) -> bool {
        ffi_guard(false, || {
            let Some(port) = Self::note_ports(is_input).get(index as usize) else {
                return false;
            };
            if info.is_null() {
                return false;
            }
            let info = &mut *info;
            info.id = port.id;
            info.supported_dialects = port.supported_dialects;
            info.preferred_dialect = port.preferred_dialect;
            crate::write_c_string(&mut info.name, port.name);
            true
        })
    }
}

/// Which note an outgoing event names. `-1` is CLAP's "any" for the channel and the note
/// id; a note effect usually passes on the id of the note that started it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutNote {
    pub port_index: i16,
    pub channel: i16,
    pub key: i16,
    pub note_id: i32,
}

/// Pushes a note event `frame` frames into the block. `live` sets `CLAP_EVENT_IS_LIVE`
/// (played now, by a person, not read from a sequence). Returns the list's answer: `false`
/// when the host's list is full. Nothing allocates; a null list takes nothing.
///
/// # Safety
/// `out` is null or the `out_events` the host passed to this `process` or `flush`.
unsafe fn push_note(
    out: *const ClapOutputEvents,
    event_type: u16,
    frame: u32,
    note: OutNote,
    velocity: f64,
    live: bool,
) -> bool {
    if out.is_null() {
        return false;
    }
    let event = ClapEventNote {
        header: ClapEventHeader {
            size: std::mem::size_of::<ClapEventNote>() as u32,
            time: frame,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            event_type,
            flags: if live { CLAP_EVENT_IS_LIVE } else { 0 },
        },
        note_id: note.note_id,
        port_index: note.port_index,
        channel: note.channel,
        key: note.key,
        velocity: velocity.clamp(0.0, 1.0),
    };
    ((*out).try_push)(out, &event.header)
}

/// A note-on at `frame`, `velocity` clamped to 0..=1. See [`push_note`]'s rules.
///
/// # Safety
/// `out` is null or the `out_events` the host passed to this `process` or `flush`.
pub unsafe fn push_note_on(
    out: *const ClapOutputEvents,
    frame: u32,
    note: OutNote,
    velocity: f64,
    live: bool,
) -> bool {
    push_note(out, CLAP_EVENT_NOTE_ON, frame, note, velocity, live)
}

/// A note-off at `frame`, its release velocity clamped to 0..=1.
///
/// # Safety
/// As for [`push_note_on`].
pub unsafe fn push_note_off(
    out: *const ClapOutputEvents,
    frame: u32,
    note: OutNote,
    velocity: f64,
    live: bool,
) -> bool {
    push_note(out, CLAP_EVENT_NOTE_OFF, frame, note, velocity, live)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap_abi::CLAP_NOTE_DIALECT_MIDI;
    use std::ffi::{c_char, c_void, CStr};

    struct Ports;
    impl PluginNotePorts for Ports {
        const INPUTS: &'static [NotePort] = &[NotePort {
            id: 7,
            name: "Notes in",
            supported_dialects: CLAP_NOTE_DIALECT_CLAP | CLAP_NOTE_DIALECT_MIDI,
            preferred_dialect: CLAP_NOTE_DIALECT_CLAP,
        }];
        const OUTPUTS: &'static [NotePort] = &[NotePort::clap(8, "Notes out")];
    }

    type Plugin = Instance<Ports, ()>;
    static NOTE_PORTS: ClapPluginNotePorts = Plugin::note_ports_ext();

    /// A note port as a host reads it: count, then each index into a fresh info.
    fn read_ports(plugin: *const ClapPlugin, is_input: bool) -> Vec<(u32, u32, u32, String)> {
        unsafe {
            (0..(NOTE_PORTS.count)(plugin, is_input) + 1)
                .map_while(|i| {
                    let mut info: ClapNotePortInfo = std::mem::zeroed();
                    (NOTE_PORTS.get)(plugin, i, is_input, &mut info).then(|| {
                        let name = CStr::from_ptr(info.name.as_ptr() as *const c_char);
                        (
                            info.id,
                            info.supported_dialects,
                            info.preferred_dialect,
                            name.to_string_lossy().into_owned(),
                        )
                    })
                })
                .collect()
        }
    }

    #[test]
    fn a_plugin_built_with_the_note_port_helper_declares_its_ports_as_the_host_reads_them() {
        // The table is the plugin type's: the calls never read the instance.
        let ptr = std::ptr::null::<ClapPlugin>();
        assert_eq!(
            read_ports(ptr, true),
            vec![(7, 3, CLAP_NOTE_DIALECT_CLAP, "Notes in".to_string())]
        );
        assert_eq!(
            read_ports(ptr, false),
            vec![(8, 1, CLAP_NOTE_DIALECT_CLAP, "Notes out".to_string())]
        );
        unsafe {
            assert!(!(NOTE_PORTS.get)(ptr, 0, true, std::ptr::null_mut()));
        }
    }

    /// What a host's output list collected: (frame, type, flags, key, channel, id, velocity).
    type Seen = Vec<(u32, u16, u32, i16, i16, i32, f64)>;

    unsafe extern "C" fn collect(list: *const ClapOutputEvents, h: *const ClapEventHeader) -> bool {
        let seen = &mut *((*list).ctx as *mut Seen);
        if seen.len() == 3 {
            return false;
        }
        let n = &*(h as *const ClapEventNote);
        assert_eq!((*h).size as usize, std::mem::size_of::<ClapEventNote>());
        assert_eq!((*h).space_id, CLAP_CORE_EVENT_SPACE_ID);
        seen.push((
            (*h).time,
            (*h).event_type,
            (*h).flags,
            n.key,
            n.channel,
            n.note_id,
            n.velocity,
        ));
        true
    }

    #[test]
    fn a_note_pushed_with_the_output_helper_arrives_in_the_hosts_list_at_its_frame() {
        let mut seen: Seen = Vec::new();
        let out = ClapOutputEvents {
            ctx: &mut seen as *mut Seen as *mut c_void,
            try_push: collect,
        };
        let note = OutNote {
            port_index: 0,
            channel: 2,
            key: 64,
            note_id: 11,
        };
        unsafe {
            assert!(push_note_on(&out, 17, note, 0.75, false));
            assert!(push_note_off(&out, 301, note, 2.0, true));
            assert!(push_note_on(&out, 302, note, -1.0, true));
            assert!(
                !push_note_on(&out, 303, note, 0.5, false),
                "a full list says so"
            );
            assert!(!push_note_on(std::ptr::null(), 0, note, 0.5, false));
        }
        assert_eq!(
            seen,
            vec![
                (17, CLAP_EVENT_NOTE_ON, 0, 64, 2, 11, 0.75),
                (301, CLAP_EVENT_NOTE_OFF, CLAP_EVENT_IS_LIVE, 64, 2, 11, 1.0),
                (302, CLAP_EVENT_NOTE_ON, CLAP_EVENT_IS_LIVE, 64, 2, 11, 0.0),
            ]
        );
    }
}
