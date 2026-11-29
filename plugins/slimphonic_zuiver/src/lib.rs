//! The bundled Zuiver pitch-correct, a CLAP effect: it listens to the voice on the mono sum
//! of its input and pulls the pitch to a note of its set, in one of two engines (Mode):
//! Fast, our PSOLA (`crates/psola`, to sing through), or Precise, our phase vocoder
//! (`crates/stretch`, `pitch`, for a recorded vocal). Implements `clap.state`,
//! `clap.latency` (per Mode; a Mode change restarts the plugin once), `clap.note-ports`
//! (one note input: with MIDI on, played notes are the targets) and
//! `com.slimphonic.zuiver.readouts`.
//!
//! Rebuild after editing:
//!   scripts/ritual.sh rebuild-clap zuiver
//!
//! Every parameter is a plain atomic read fresh each chunk; main-thread callbacks
//! (`state_load`, `params.*`, `latency.get`, the readouts) touch only atomics (see `Shared`).
//! The correction is `pitch_detect::Follow` (the note) and `correction::Correction` (the pull
//! to it).

mod correction;
#[cfg(test)]
mod correction_tests;
mod engine;
#[cfg(test)]
mod high_zone_tests;
mod midi_targets;
#[cfg(test)]
mod midi_targets_tests;
#[cfg(test)]
mod midi_tests;
#[cfg(test)]
mod pause_tests;
mod readouts;
mod ring;
#[cfg(test)]
mod tests;

use clap_abi::*;
use clap_plugin_support::{
    does_nothing, event_walk, ext, ext_lookup, host_transport, returns_true, write_c_string,
    Instance, LatencyCell, NotePort, ParamSpec, PluginInfo, PluginLatency, PluginNotePorts,
    PluginParams, Step,
};
use correction::CorrectionParams;
use engine::{Engine, Mode};
use midi_targets::{MidiTargets, LATCH_FROM_MS, LINGER_DEFAULT_MS, LINGER_MAX_MS};
use readouts::Readouts;
use std::ffi::{c_char, c_void, CStr};

/// `#[cfg(test)]`-only counting allocator (`crates/alloc_counter`).
#[cfg(test)]
#[global_allocator]
static ALLOC_COUNTER: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

// Parameters (ids are saved state: never reorder).

const PARAM_NOTES: u32 = 0;
const PARAM_GLIDE: u32 = 1;
const PARAM_AMOUNT: u32 = 2;
const PARAM_HUMANIZE: u32 = 3;
const PARAM_VIBRATO: u32 = 4;
const PARAM_HOLD: u32 = 5;
const PARAM_VOICE: u32 = 6;
const PARAM_MIDI: u32 = 7;
const PARAM_LINGER: u32 = 8;
const PARAM_MODE: u32 = 9;
const PARAM_COUNT: u32 = 10;

/// D minor's seven pitch classes (D E F G A Bb C), the default set in another host; the app
/// writes the song's key into Notes when it inserts the plugin.
const DEFAULT_NOTES: f64 = (1 << 0 | 1 << 2 | 1 << 4 | 1 << 5 | 1 << 7 | 1 << 9 | 1 << 10) as f64;
const LINGER_LATCH_TEXT: &str = "Latch";

static PARAM_SPECS: [ParamSpec; PARAM_COUNT as usize] = [
    ParamSpec::new("Notes", 0.0, 4095.0, DEFAULT_NOTES).with_flags(CLAP_PARAM_IS_STEPPED),
    ParamSpec::new("Glide", 0.0, 400.0, 25.0),
    ParamSpec::new("Amount", 0.0, 100.0, 100.0),
    ParamSpec::new("Humanize", 0.0, 100.0, 0.0),
    ParamSpec::new("Vibrato", 0.0, 100.0, 0.0),
    ParamSpec::new("Hold", 0.0, 100.0, 30.0),
    ParamSpec::new("Voice", -6.0, 6.0, 0.0),
    ParamSpec::switch("MIDI", false),
    ParamSpec::new("Linger", 0.0, LINGER_MAX_MS, LINGER_DEFAULT_MS),
    ParamSpec::choice("Mode", &["Fast", "Precise"], 0).with_flags(CLAP_PARAM_IS_STEPPED),
];

/// What both threads touch: atomics only.
struct Shared {
    params: [AtomicF32; PARAM_COUNT as usize],
    /// The latency in effect: `activate` sets it, `process` publishes a Mode change's.
    latency: LatencyCell,
    readouts: Readouts,
}

impl Shared {
    fn mode(&self) -> Mode {
        Mode::from_value(self.params[PARAM_MODE as usize].get() as f64)
    }

    /// The five correction knobs and the Notes set, read once per chunk.
    fn correction_params(&self) -> CorrectionParams {
        let get = |id: u32| self.params[id as usize].get();
        CorrectionParams::new(
            get(PARAM_NOTES) as u32,
            get(PARAM_GLIDE),
            get(PARAM_AMOUNT),
            get(PARAM_HUMANIZE),
            get(PARAM_VIBRATO),
            get(PARAM_HOLD),
        )
    }

    /// The MIDI switch and Linger as they are now, for the state machine.
    fn sync_midi(&self, midi: &mut MidiTargets) {
        midi.set_params(
            self.params[PARAM_MIDI as usize].get() >= 0.5,
            f64::from(self.params[PARAM_LINGER as usize].get()),
        );
    }

    /// Voice (the formant shift) in semitones; a non-finite value (a hostile state) is none.
    fn voice_st(&self) -> f32 {
        let st = self.params[PARAM_VOICE as usize].get();
        if st.is_finite() {
            st
        } else {
            0.0
        }
    }
}

impl PluginLatency for Shared {
    fn latency(&self) -> &LatencyCell {
        &self.latency
    }
}

impl PluginNotePorts for Shared {
    const INPUTS: &'static [NotePort] = &[NotePort::clap(0, "Notes in")];
    const OUTPUTS: &'static [NotePort] = &[];
}

impl PluginParams for Shared {
    const COUNT: u32 = PARAM_COUNT;

    fn spec(id: u32) -> Option<ParamSpec> {
        PARAM_SPECS.get(id as usize).cloned()
    }

    fn value(&self, id: u32) -> Option<f64> {
        self.params.get(id as usize).map(|p| p.get() as f64)
    }

    fn set_value(&self, id: u32, value: f64) {
        // A NaN is dropped, so no parameter ever holds one.
        if let (Some(p), true) = (self.params.get(id as usize), value.is_finite()) {
            p.set(value as f32);
        }
    }

    fn value_to_text(id: u32, value: f64) -> Option<String> {
        Some(match id {
            PARAM_GLIDE => format!("{value:.0} ms"),
            PARAM_AMOUNT | PARAM_HUMANIZE | PARAM_VIBRATO | PARAM_HOLD => format!("{value:.0}%"),
            PARAM_VOICE => format!("{value:+.1} st"),
            PARAM_LINGER if value >= LATCH_FROM_MS => LINGER_LATCH_TEXT.to_string(),
            PARAM_LINGER => format!("{value:.0} ms"),
            _ => Self::spec(id)?.text(value),
        })
    }

    fn text_to_value(id: u32, text: &str) -> Option<f64> {
        if id == PARAM_LINGER && text.trim().eq_ignore_ascii_case(LINGER_LATCH_TEXT) {
            return Some(LINGER_MAX_MS);
        }
        Self::spec(id)?.value_of(text)
    }
}

/// What only the audio-thread callbacks touch (see `Instance::audio_of`).
struct AudioState {
    engine: Engine,
}

/// The instance behind `plugin_data`: `Shared` for every callback,
/// `AudioState` for the audio-thread ones (see `Instance`).
type Plugin = Instance<Shared, AudioState>;

/// The rate before the first `activate`.
const DEFAULT_SAMPLE_RATE: u32 = 48_000;

fn new_instance(host: *const ClapHost) -> Plugin {
    let params = std::array::from_fn(|i| AtomicF32::new(PARAM_SPECS[i].default as f32));
    let engine = Engine::new(DEFAULT_SAMPLE_RATE, Mode::Fast);
    let latency = LatencyCell::new(engine.latency_in(Mode::Fast));
    Instance::new(
        host,
        Shared {
            params,
            latency,
            readouts: Readouts::new(),
        },
        AudioState { engine },
    )
}

// clap_plugin

unsafe extern "C" fn plugin_activate(
    plugin: *const ClapPlugin,
    sample_rate: f64,
    _min_frames: u32,
    _max_frames: u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let shared = Plugin::shared_of(plugin);
        let inst = Plugin::audio_of(plugin);
        let sample_rate = sample_rate.round().clamp(8_000.0, 384_000.0) as u32;
        // The one place the engine is built (tracker, shifter, ring: they allocate and touch
        // their pages here, never in the callback). The Mode in effect is the one now set.
        let mode = shared.mode();
        inst.engine = Engine::new(sample_rate, mode);
        shared.latency.set(inst.engine.latency_in(mode));
        true
    })
}

unsafe extern "C" fn plugin_reset(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        let shared = Plugin::shared_of(plugin);
        Plugin::audio_of(plugin).engine.reset();
        shared.readouts.publish(0.0, 0.0, false);
        shared.readouts.publish_midi(&Default::default());
    })
}

/// The first two channel pointers of the first of `count` ports (the first one twice for a
/// one-channel port), or `None` when there is no port, fewer than `min_channels` channels, or
/// a null array or channel pointer: a block that fails the check is never read.
///
/// # Safety
/// `ports` is null or points to `count` buffers whose `data32` holds `channel_count` pointers.
unsafe fn port_channels(
    ports: *const ClapAudioBuffer,
    count: u32,
    min_channels: u32,
) -> Option<(*mut f32, *mut f32)> {
    if count == 0 || ports.is_null() {
        return None;
    }
    let port = &*ports;
    if port.channel_count < min_channels || port.data32.is_null() {
        return None;
    }
    let left = *port.data32;
    let right = if port.channel_count >= 2 {
        *port.data32.add(1)
    } else {
        left
    };
    (!left.is_null() && !right.is_null()).then_some((left, right))
}

unsafe extern "C" fn plugin_process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    clap_abi::guarded_process(plugin, process, || {
        const CLAP_PROCESS_CONTINUE: i32 = 1;
        let shared = Plugin::shared_of(plugin);
        let inst = Plugin::audio_of(plugin);
        let proc = &*process;
        let frame_count = proc.frames_count as usize;

        // A Mode change cannot swap the engine here (it allocates): it publishes the new
        // Mode's latency, which asks the host for ONE restart; `activate` builds the engine.
        // Until the host restarts, the old Mode's engine keeps running while the new latency
        // is already published: a short stretch of audio at the wrong delay, by design.
        shared.latency.publish(
            Plugin::host_of(plugin),
            inst.engine.latency_in(shared.mode()),
        );

        let outputs = port_channels(proc.audio_outputs, proc.audio_outputs_count, 2);
        let inputs = port_channels(proc.audio_inputs, proc.audio_inputs_count, 1)
            .map(|(left, right)| (left as *const f32, right as *const f32));

        let transport = host_transport(process);
        inst.engine.midi().begin_block(&transport, frame_count);
        for step in event_walk(proc.in_events, frame_count) {
            match step {
                Step::Param(id, value) => shared.apply_value(id, value),
                Step::Note(event) => {
                    let midi = inst.engine.midi();
                    shared.sync_midi(midi);
                    midi.event(&event);
                }
                Step::Render(range) => {
                    let Some((out_l, out_r)) = outputs else {
                        continue;
                    };
                    let mut start = range.start;
                    while start < range.end {
                        let len = (range.end - start).min(inst.engine.chunk());
                        // The input is staged (copied) before the output slices exist: a host
                        // may use one buffer for both.
                        let input = inputs.map(|(l, r)| {
                            (
                                std::slice::from_raw_parts(l.add(start), len),
                                std::slice::from_raw_parts(r.add(start), len),
                            )
                        });
                        shared.sync_midi(inst.engine.midi());
                        inst.engine.stage_input(input, len);
                        let heard = inst.engine.process_staged(
                            std::slice::from_raw_parts_mut(out_l.add(start), len),
                            std::slice::from_raw_parts_mut(out_r.add(start), len),
                            &shared.correction_params(),
                            shared.voice_st(),
                        );
                        shared
                            .readouts
                            .publish(heard.heard_hz, heard.output_hz, heard.voiced);
                        start += len;
                    }
                }
            }
        }
        // A stop, start or seek clears what lingers only after the block's own events.
        let midi = inst.engine.midi();
        midi.end_block();
        shared.readouts.publish_midi(&midi.readout());
        // Idle (no key, no linger running, no latch in a playing song) the host may stop
        // calling `process` once input and output have been quiet for a second, far more
        // than the latency; a note, a parameter change, audio or a transport change wakes it.
        // Keys held are also the host's to see (it keeps an effect with a held note awake).
        if midi.is_idle(transport.playing) {
            CLAP_PROCESS_CONTINUE_IF_NOT_QUIET
        } else {
            CLAP_PROCESS_CONTINUE
        }
    })
}

// clap.state

const STATE_MAGIC: u32 = 0x5a55_4952; // "ZUIR"
/// 2: Linger is milliseconds (1 held it in sixteenths); a version 1 state is refused.
const STATE_VERSION: u32 = 2;

static STATE_EXT: ClapPluginState = Plugin::f64_state_ext::<STATE_MAGIC, STATE_VERSION>();

// clap.latency: per Mode, fixed for a rate and a Mode until the next activation

static LATENCY_EXT: ClapPluginLatency = Plugin::latency_ext();

// clap.note-ports: one note input

static NOTE_PORTS_EXT: ClapPluginNotePorts = Plugin::note_ports_ext();

// com.slimphonic.zuiver.readouts

unsafe extern "C" fn readouts_get(plugin: *const ClapPlugin, out: *mut ClapZuiverReadouts) -> bool {
    clap_abi::ffi_guard(false, || {
        if out.is_null() || (*out).size < std::mem::size_of::<ClapZuiverReadouts>() as u32 {
            return false;
        }
        Plugin::shared_of(plugin).readouts.fill(&mut *out);
        true
    })
}

static READOUTS_EXT: ClapPluginZuiverReadouts = ClapPluginZuiverReadouts { get: readouts_get };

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
            (CLAP_EXT_LATENCY, ext(&LATENCY_EXT)),
            (CLAP_EXT_ZUIVER_READOUTS, ext(&READOUTS_EXT)),
        ],
    )
}

// clap.audio-ports: one main stereo pair, no sidechain

unsafe extern "C" fn audio_ports_count(_plugin: *const ClapPlugin, _is_input: bool) -> u32 {
    clap_abi::ffi_guard(0, || 1)
}

unsafe extern "C" fn audio_ports_get(
    _plugin: *const ClapPlugin,
    index: u32,
    is_input: bool,
    info: *mut ClapAudioPortInfo,
) -> bool {
    clap_abi::ffi_guard(false, || {
        if info.is_null() || index != 0 {
            return false;
        }
        let info = &mut *info;
        info.id = 0;
        write_c_string(&mut info.name, if is_input { "Input" } else { "Output" });
        info.flags = CLAP_AUDIO_PORT_IS_MAIN;
        info.channel_count = 2;
        info.port_type = c"stereo".as_ptr();
        // Not declared in place, as in every bundled plugin. A host that hands one buffer for
        // both anyway is safe: the input is staged before the output is written.
        info.in_place_pair = u32::MAX;
        true
    })
}

static AUDIO_PORTS_EXT: ClapPluginAudioPorts = ClapPluginAudioPorts {
    count: audio_ports_count,
    get: audio_ports_get,
};

// clap.params

static PARAMS_EXT: ClapPluginParams = Plugin::params_ext();

// Descriptor, factory, entry point

const PLUGIN_ID: &CStr = c"com.slimphonic.zuiver";

static PLUGIN_INFO: PluginInfo = PluginInfo {
    id: PLUGIN_ID,
    name: c"Slim Zuiver pitch-correct",
    vendor: c"Slimphonic",
    version: c"0.1.0",
    description: c"Zuiver pitch-correct: pulls a voice to the notes of a key or to played MIDI",
    features: &[c"audio-effect", c"pitch-correction", c"stereo"],
};

fn new_plugin(host: *const ClapHost, desc: *const ClapPluginDescriptor) -> ClapPlugin {
    ClapPlugin {
        desc,
        plugin_data: new_instance(host).into_plugin_data(),
        init: returns_true,
        destroy: Plugin::destroy,
        activate: plugin_activate,
        deactivate: does_nothing,
        start_processing: returns_true,
        stop_processing: does_nothing,
        reset: plugin_reset,
        process: plugin_process,
        get_extension: plugin_get_extension,
        on_main_thread: does_nothing,
    }
}

clap_plugin_support::single_plugin_entry!(info: PLUGIN_INFO, create: new_plugin);
