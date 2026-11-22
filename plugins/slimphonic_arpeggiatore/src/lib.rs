//! Slim Arpeggiatore, a CLAP note effect: the keys held come in, a pattern of steps goes out
//! on the song's grid. No audio ports; one note input, one note output. Pattern, Rate (steps
//! per beat in the grid's labels, 1/1 .. 1/12), Range (octaves) and Gate (the share of a step a
//! note sounds) are plain params, saved by the f64 state.
//!
//! While the host's transport plays, a step starts on the first frame at or past each line of
//! the grid (wherever the song's beat times the Rate is a whole number), worked out per frame
//! from the block's transport (`engine::Timeline`), so the arpeggio lines up with the song and
//! the other tracks whenever the keys went down. A host offering the song's swing
//! (`com.slimphonic.swing`, read once per block) has each step start where the song plays a
//! note written on its line, and its gate follow the swung length. Stopped (or without a beat
//! timeline) the steps run free: the first at the key press, then one every 1/rate beat at the
//! transport's tempo (120 BPM without one), straight. A start hands over to the grid at its next
//! line, a stop back to free run a step after the last; the pattern goes on through both. The
//! block is walked frame by frame between its input events: each event applies on its own frame
//! (params, presses, releases), then that frame's gate ends and step run, so the output does not
//! depend on how the host splits blocks.
//!
//! The input notes are not passed on, only the steps. Note expressions and every other MIDI
//! message (controllers, pitch bend, aftertouch) pass through at their frame.
//!
//! Rebuild after editing (never `cp` straight over the `.clap`: a running
//! host has it mapped and dies with SIGBUS; a rename swaps it safely):
//!   scripts/ritual.sh rebuild-clap slimphonic_arpeggiatore

mod engine;

use arp_patterns::Pattern;
use clap_abi::*;
use clap_plugin_support::{
    does_nothing, ext, ext_lookup, host_swing, note_events, param_values, parse_leading_number,
    push_note_off, push_note_on, returns_true, swing_ext, Instance, NoteEvent, NoteMatch, NotePort,
    OutNote, ParamEvents, ParamSpec, PluginInfo, PluginNotePorts, PluginParams,
};
use engine::{Arp, Settings, Sink, Timeline};
use std::ffi::{c_char, c_void, CStr};
use swing::Swing;

const PARAM_PATTERN: u32 = 0;
const PARAM_RATE: u32 = 1;
const PARAM_RANGE: u32 = 2;
const PARAM_GATE: u32 = 3;
const PARAM_COUNT: u32 = 4;

/// The grid's steps per beat, the app's own list; Rate is an index into it.
const RATES: [u32; 7] = [1, 2, 3, 4, 6, 8, 12];
/// 1/4 of a beat.
const DEFAULT_RATE_INDEX: f64 = 3.0;

fn param_spec(id: u32) -> Option<ParamSpec> {
    Some(match id {
        PARAM_PATTERN => {
            ParamSpec::new("Pattern", 0.0, (Pattern::ALL.len() - 1) as f64, 0.0).stepped()
        }
        PARAM_RATE => {
            ParamSpec::new("Rate", 0.0, (RATES.len() - 1) as f64, DEFAULT_RATE_INDEX).stepped()
        }
        PARAM_RANGE => {
            ParamSpec::new("Range", 1.0, f64::from(arp_patterns::MAX_RANGE), 1.0).stepped()
        }
        PARAM_GATE => ParamSpec::new("Gate", 5.0, 100.0, 80.0),
        _ => return None,
    })
}

fn index(value: f64, len: usize) -> usize {
    if value.is_finite() {
        value.round().clamp(0.0, (len - 1) as f64) as usize
    } else {
        0
    }
}

/// What both threads touch: atomics only.
struct Shared {
    params: [AtomicF32; PARAM_COUNT as usize],
}

impl Shared {
    fn get(&self, id: u32) -> f64 {
        f64::from(self.params[id as usize].get())
    }

    fn settings(&self) -> Settings {
        Settings {
            pattern: Pattern::ALL[index(self.get(PARAM_PATTERN), Pattern::ALL.len())],
            steps_per_beat: f64::from(RATES[index(self.get(PARAM_RATE), RATES.len())]),
            range: (index(self.get(PARAM_RANGE) - 1.0, arp_patterns::MAX_RANGE.into()) + 1) as u8,
            gate: self.get(PARAM_GATE).clamp(5.0, 100.0) / 100.0,
        }
    }
}

impl PluginParams for Shared {
    const COUNT: u32 = PARAM_COUNT;

    fn spec(id: u32) -> Option<ParamSpec> {
        param_spec(id)
    }

    fn value(&self, id: u32) -> Option<f64> {
        self.params.get(id as usize).map(|p| f64::from(p.get()))
    }

    fn set_value(&self, id: u32, value: f64) {
        if let (Some(p), Some(spec)) = (self.params.get(id as usize), param_spec(id)) {
            p.set(value.clamp(spec.min, spec.max) as f32);
        }
    }

    fn value_to_text(id: u32, value: f64) -> Option<String> {
        Some(match id {
            PARAM_PATTERN => Pattern::ALL[index(value, Pattern::ALL.len())]
                .name()
                .to_string(),
            PARAM_RATE => format!("1/{}", RATES[index(value, RATES.len())]),
            PARAM_RANGE => match value.round() as i64 {
                1 => "1 octave".to_string(),
                n => format!("{n} octaves"),
            },
            PARAM_GATE => format!("{value:.0}%"),
            _ => return None,
        })
    }

    /// A pattern by its name, a Rate as "1/N" of the grid's list, the rest by their number.
    fn text_to_value(id: u32, text: &str) -> Option<f64> {
        let text = text.trim();
        match id {
            PARAM_PATTERN => Pattern::ALL
                .iter()
                .position(|p| p.name().eq_ignore_ascii_case(text))
                .map(|i| i as f64)
                .or_else(|| parse_leading_number(text)),
            PARAM_RATE => {
                let steps: u32 = text.strip_prefix("1/")?.trim().parse().ok()?;
                RATES.iter().position(|&r| r == steps).map(|i| i as f64)
            }
            _ => parse_leading_number(text),
        }
    }
}

impl PluginNotePorts for Shared {
    const INPUTS: &'static [NotePort] = &[NotePort::clap(0, "Notes in")];
    const OUTPUTS: &'static [NotePort] = &[NotePort::clap(0, "Steps out")];
}

/// What only the audio-thread callbacks touch (see `Instance::audio_of`).
struct AudioState {
    sample_rate: f64,
    events: ParamEvents,
    arp: Arp,
    /// The gate clock (`Timeline::clock`) at the next block's first frame.
    clock: f64,
    /// The host's swing extension, looked up at activation; `None` plays straight.
    swing_ext: Option<&'static ClapHostSwing>,
}

impl AudioState {
    fn reset(&mut self) {
        self.arp.reset();
        self.clock = 0.0;
    }
}

type Plugin = Instance<Shared, AudioState>;

fn new_instance(host: *const ClapHost) -> Plugin {
    let params = std::array::from_fn(|i| {
        AtomicF32::new(param_spec(i as u32).map_or(0.0, |s| s.default as f32))
    });
    Instance::new(
        host,
        Shared { params },
        AudioState {
            sample_rate: 48_000.0,
            events: ParamEvents::new(),
            arp: Arp::new(),
            clock: 0.0,
            swing_ext: None,
        },
    )
}

/// The host's output list as the arpeggio's [`Sink`]: port 0, no note ids (a key and channel
/// name each step note), never flagged live.
struct HostOut(*const ClapOutputEvents);

impl HostOut {
    fn note(key: u8, channel: i16) -> OutNote {
        OutNote {
            port_index: 0,
            channel,
            key: i16::from(key),
            note_id: -1,
        }
    }

    /// Pushes a copy of `event` (an ABI struct starting with its header).
    unsafe fn push<T>(&self, event: &T) {
        if !self.0.is_null() {
            ((*self.0).try_push)(self.0, event as *const T as *const ClapEventHeader);
        }
    }

    fn header<T>(event_type: u16, frame: u32) -> ClapEventHeader {
        ClapEventHeader {
            size: std::mem::size_of::<T>() as u32,
            time: frame,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            event_type,
            flags: 0,
        }
    }

    /// Passes a note expression on at its frame, its address as it came (port 0).
    fn expression(&self, frame: u32, note: NoteMatch, expression_id: i32, value: f64) {
        let event = ClapEventNoteExpression {
            header: Self::header::<ClapEventNoteExpression>(CLAP_EVENT_NOTE_EXPRESSION, frame),
            expression_id,
            note_id: note.note_id.unwrap_or(-1),
            port_index: 0,
            channel: note.channel.unwrap_or(-1),
            key: note.key.map_or(-1, i16::from),
            value,
        };
        // SAFETY: `self.0` is null or this `process`'s output list.
        unsafe { self.push(&event) }
    }

    /// Passes a MIDI message on at its frame.
    fn midi(&self, frame: u32, data: [u8; 3]) {
        let event = ClapEventMidi {
            header: Self::header::<ClapEventMidi>(CLAP_EVENT_MIDI, frame),
            port_index: 0,
            data,
        };
        // SAFETY: as in `expression`.
        unsafe { self.push(&event) }
    }
}

impl Sink for HostOut {
    fn note_on(&mut self, frame: u32, key: u8, channel: i16, velocity: f64) -> bool {
        // SAFETY: `self.0` is null or this `process`'s output list.
        unsafe { push_note_on(self.0, frame, Self::note(key, channel), velocity, false) }
    }

    fn note_off(&mut self, frame: u32, key: u8, channel: i16) {
        // SAFETY: as in `note_on`.
        unsafe {
            push_note_off(self.0, frame, Self::note(key, channel), 0.0, false);
        }
    }
}

// clap_plugin

unsafe extern "C" fn plugin_activate(
    plugin: *const ClapPlugin,
    sample_rate: f64,
    _min_frames: u32,
    _max_frames: u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let inst = Plugin::audio_of(plugin);
        inst.swing_ext = swing_ext(Plugin::host_of(plugin));
        inst.sample_rate = if sample_rate.is_finite() {
            sample_rate.max(1.0)
        } else {
            48_000.0
        };
        inst.reset();
        true
    })
}

unsafe extern "C" fn plugin_reset(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || Plugin::audio_of(plugin).reset())
}

unsafe extern "C" fn plugin_process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    clap_abi::guarded_process(plugin, process, || {
        let shared = Plugin::shared_of(plugin);
        let inst = Plugin::audio_of(plugin);
        let proc = &*process;
        let frame_count = proc.frames_count;
        let mut out = HostOut(proc.out_events);

        inst.events.clear();
        for event in param_values(proc.in_events) {
            inst.events.push(event);
        }
        inst.events.sort();
        // From the atomics as they stand before this block's events (a `flush` or a state
        // load wrote only those); the events follow at their frames.
        let mut settings = shared.settings();

        let transport = clap_plugin_support::host_transport(process);
        let swing = host_swing(Plugin::host_of(plugin), inst.swing_ext);
        // A value that is no number plays straight.
        let swing = Swing::STRAIGHT
            .with_amount(swing.amount)
            .and_then(|s| s.with_feel(swing.feel_ms))
            .unwrap_or(Swing::STRAIGHT);
        let timeline = Timeline::new(transport, inst.sample_rate, inst.clock, swing);

        // Every input event lands on a frame inside the block.
        let last = frame_count.saturating_sub(1);
        let mut notes = note_events(proc.in_events).peekable();
        let mut next_param = 0;
        let mut cursor = 0;
        loop {
            let param_at = inst.events.get(next_param).map(|e| e.0.min(last));
            let note_at = notes.peek().map(|e| e.0.min(last));
            let event_at = match (param_at, note_at) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            }
            .map(|t| t.max(cursor));
            let until = event_at.unwrap_or(frame_count);
            for frame in cursor..until {
                if inst.arp.has_sounding() {
                    inst.arp.end_due(timeline.clock(frame), frame, &mut out);
                }
                if inst.arp.has_held() {
                    let last = inst.arp.last_line();
                    if let Some(at) = timeline.step_at(frame, settings.steps_per_beat, last) {
                        inst.arp.step(&settings, at, frame, &mut out);
                    }
                }
            }
            cursor = until;
            let Some(at) = event_at else {
                break;
            };
            // Every event on this frame, params first, before the frame itself runs.
            let mut moved = false;
            while let Some(&(t, id, value)) = inst.events.get(next_param) {
                if t.min(last).max(cursor) != at {
                    break;
                }
                shared.set_value(id, value);
                next_param += 1;
                moved = true;
            }
            if moved {
                settings = shared.settings();
            }
            while let Some(&(t, event)) = notes.peek() {
                if t.min(last).max(cursor) != at {
                    break;
                }
                notes.next();
                match event {
                    NoteEvent::On {
                        key,
                        channel,
                        note_id,
                        velocity,
                    } => inst.arp.press(key, channel, note_id, velocity),
                    NoteEvent::Off { note: m, .. } | NoteEvent::Choke(m) => {
                        inst.arp.release(&m, at, &mut out)
                    }
                    NoteEvent::Expression { note, kind, value } => {
                        out.expression(at, note, kind.clap_id(), value)
                    }
                    NoteEvent::Midi(data) => out.midi(at, data),
                }
            }
        }
        inst.clock = timeline.clock(frame_count);
        CLAP_PROCESS_CONTINUE
    })
}

// clap.state: every param in id order, magic-prefixed and versioned

const STATE_MAGIC: u32 = 0x4152_5047; // "ARPG"
/// Bumped whenever the param list changes.
const STATE_VERSION: u32 = 1;

static STATE_EXT: ClapPluginState = Plugin::f64_state_ext::<STATE_MAGIC, STATE_VERSION>();
static PARAMS_EXT: ClapPluginParams = Plugin::params_ext();
static NOTE_PORTS_EXT: ClapPluginNotePorts = Plugin::note_ports_ext();

// clap.audio-ports: none, said outright, so no host assumes a stereo pair.

unsafe extern "C" fn audio_ports_count(_plugin: *const ClapPlugin, _is_input: bool) -> u32 {
    0
}

unsafe extern "C" fn audio_ports_get(
    _plugin: *const ClapPlugin,
    _index: u32,
    _is_input: bool,
    _info: *mut ClapAudioPortInfo,
) -> bool {
    false
}

static AUDIO_PORTS_EXT: ClapPluginAudioPorts = ClapPluginAudioPorts {
    count: audio_ports_count,
    get: audio_ports_get,
};

unsafe extern "C" fn plugin_get_extension(
    _plugin: *const ClapPlugin,
    id: *const c_char,
) -> *const c_void {
    ext_lookup(
        id,
        &[
            (CLAP_EXT_AUDIO_PORTS, ext(&AUDIO_PORTS_EXT)),
            (CLAP_EXT_NOTE_PORTS, ext(&NOTE_PORTS_EXT)),
            (CLAP_EXT_PARAMS, ext(&PARAMS_EXT)),
            (CLAP_EXT_STATE, ext(&STATE_EXT)),
        ],
    )
}

// Descriptor, factory, entry point

const PLUGIN_ID: &CStr = c"com.slimphonic.arpeggiatore";

static PLUGIN_INFO: PluginInfo = PluginInfo {
    id: PLUGIN_ID,
    name: c"Slim Arpeggiatore",
    vendor: c"Slimphonic",
    version: c"0.1.0",
    description: c"An arpeggiator: the keys held play as a pattern of steps on the song's grid",
    // A note effect: the host scans it as a MIDI effect.
    features: &[c"note-effect"],
};

fn new_plugin(host: *const ClapHost, desc: *const ClapPluginDescriptor) -> ClapPlugin {
    ClapPlugin {
        desc,
        plugin_data: new_instance(host).into_plugin_data(),
        init: returns_true,
        destroy: Plugin::destroy,
        activate: plugin_activate,
        deactivate: plugin_reset,
        start_processing: returns_true,
        stop_processing: does_nothing,
        reset: plugin_reset,
        process: plugin_process,
        get_extension: plugin_get_extension,
        on_main_thread: does_nothing,
    }
}

clap_plugin_support::single_plugin_entry!(info: PLUGIN_INFO, create: new_plugin);

#[cfg(test)]
mod tests;
