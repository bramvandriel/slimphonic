//! Drives the plugin through its real C ABI with any mix of note, param
//! and MIDI events, for the tests.

use super::*;

/// One input event; `EventList::new` puts it at frame 0, `timed` anywhere.
#[derive(Clone, Copy)]
pub enum Ev {
    On(i16, f64),
    Off(i16),
    Param(usize, f64),
    Midi([u8; 3]),
}

fn header(size: usize, event_type: u16, time: u32) -> ClapEventHeader {
    ClapEventHeader {
        size: size as u32,
        time,
        space_id: CLAP_CORE_EVENT_SPACE_ID,
        event_type,
        flags: 0,
    }
}

/// A block's events, built up front so processing them allocates
/// nothing. Each event is boxed on its own, so the header pointers stay
/// valid however the list is moved.
#[allow(clippy::vec_box)]
pub struct EventList {
    _notes: Vec<Box<ClapEventNote>>,
    _params: Vec<Box<ClapEventParamValue>>,
    _midi: Vec<Box<ClapEventMidi>>,
    headers: Vec<*const ClapEventHeader>,
}

impl EventList {
    pub fn new(events: &[Ev]) -> Self {
        let timed: Vec<(u32, Ev)> = events.iter().map(|&ev| (0, ev)).collect();
        Self::timed(&timed)
    }

    /// Events at their own frame in the block, in time order.
    pub fn timed(events: &[(u32, Ev)]) -> Self {
        let mut list = Self {
            _notes: Vec::new(),
            _params: Vec::new(),
            _midi: Vec::new(),
            headers: Vec::new(),
        };
        for &(time, ev) in events {
            let ptr = match ev {
                Ev::On(..) | Ev::Off(_) => {
                    let (event_type, key, velocity) = match ev {
                        Ev::On(key, v) => (CLAP_EVENT_NOTE_ON, key, v),
                        Ev::Off(key) => (CLAP_EVENT_NOTE_OFF, key, 0.0),
                        _ => unreachable!(),
                    };
                    let note = Box::new(ClapEventNote {
                        header: header(std::mem::size_of::<ClapEventNote>(), event_type, time),
                        note_id: -1,
                        port_index: 0,
                        channel: 0,
                        key,
                        velocity,
                    });
                    let ptr = &note.header as *const ClapEventHeader;
                    list._notes.push(note);
                    ptr
                }
                Ev::Param(id, value) => {
                    let param = Box::new(ClapEventParamValue {
                        header: header(
                            std::mem::size_of::<ClapEventParamValue>(),
                            CLAP_EVENT_PARAM_VALUE,
                            time,
                        ),
                        param_id: id as u32,
                        cookie: std::ptr::null_mut(),
                        note_id: -1,
                        port_index: -1,
                        channel: -1,
                        key: -1,
                        value,
                    });
                    let ptr = &param.header as *const ClapEventHeader;
                    list._params.push(param);
                    ptr
                }
                Ev::Midi(data) => {
                    let midi = Box::new(ClapEventMidi {
                        header: header(std::mem::size_of::<ClapEventMidi>(), CLAP_EVENT_MIDI, time),
                        port_index: 0,
                        data,
                    });
                    let ptr = &midi.header as *const ClapEventHeader;
                    list._midi.push(midi);
                    ptr
                }
            };
            list.headers.push(ptr);
        }
        list
    }
}

unsafe extern "C" fn list_size(list: *const ClapInputEvents) -> u32 {
    let events = &*((*list).ctx as *const EventList);
    events.headers.len() as u32
}

unsafe extern "C" fn list_get(list: *const ClapInputEvents, i: u32) -> *const ClapEventHeader {
    let events = &*((*list).ctx as *const EventList);
    events.headers[i as usize]
}

unsafe extern "C" fn out_try_push(_: *const ClapOutputEvents, _: *const ClapEventHeader) -> bool {
    true
}

/// A created, activated, processing plugin at 48 kHz; `destroy` on drop.
pub struct TestSynth {
    plugin: clap_test_host::TestPlugin,
}

impl TestSynth {
    pub fn new() -> Self {
        Self {
            plugin: clap_test_host::TestPlugin::new(&clap_entry, PLUGIN_ID),
        }
    }

    pub fn plugin(&self) -> &clap_test_host::TestPlugin {
        &self.plugin
    }

    /// `frames` of `patch` (its events at frame 0 of the first block),
    /// rendered in blocks of `block` frames.
    pub fn play(&self, patch: &[Ev], frames: usize, block: usize) -> (Vec<f32>, Vec<f32>) {
        let (mut out_l, mut out_r) = (Vec::new(), Vec::new());
        while out_l.len() < frames {
            let n = block.min(frames - out_l.len());
            let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
            let first: &[Ev] = if out_l.is_empty() { patch } else { &[] };
            self.process(&mut l, &mut r, &EventList::new(first));
            out_l.extend_from_slice(&l);
            out_r.extend_from_slice(&r);
        }
        (out_l, out_r)
    }

    /// One block into `l`/`r` with `events`; allocates nothing.
    pub fn process(&self, l: &mut [f32], r: &mut [f32], events: &EventList) -> i32 {
        self.process_at(l, r, events, -1)
    }

    /// `process` with the host's `steady_time` (-1: none).
    pub fn process_at(
        &self,
        l: &mut [f32],
        r: &mut [f32],
        events: &EventList,
        steady_time: i64,
    ) -> i32 {
        let in_events = ClapInputEvents {
            ctx: events as *const EventList as *mut c_void,
            size: list_size,
            get: list_get,
        };
        let out_events = ClapOutputEvents {
            ctx: std::ptr::null_mut(),
            try_push: out_try_push,
        };
        let mut channels = [l.as_mut_ptr(), r.as_mut_ptr()];
        let mut output = ClapAudioBuffer {
            data32: channels.as_mut_ptr(),
            data64: std::ptr::null_mut(),
            channel_count: 2,
            latency: 0,
            constant_mask: 0,
        };
        let process = ClapProcess {
            steady_time,
            frames_count: l.len().min(r.len()) as u32,
            transport: std::ptr::null(),
            audio_inputs: std::ptr::null(),
            audio_outputs: &mut output,
            audio_inputs_count: 0,
            audio_outputs_count: 1,
            in_events: &in_events,
            out_events: &out_events,
        };
        let plugin = self.plugin.ptr();
        unsafe { ((*plugin).process)(plugin, &process) }
    }
}
