//! The Wummsgeber, a CLAP effect: a sync-locked (or audio-triggered),
//! repeating gain-ducking envelope (the Kickstart/VolumeShaper category),
//! built on `crates/wummsgeber_core` and `crates/curve`. Implements
//! `clap.state` and `com.slimphonic.dynamics.meter` so its panel can draw
//! a live meter and curve. Single band; multiband and MIDI trigger are
//! later phases.
//!
//! The envelope is a free-drawn level curve of 2 to 16 points, exposed as
//! plain params ("Shape Points" plus a Time/Level/Tension triple per
//! slot) so the host's panel can edit it, automation can reach it and
//! `clap.state` saves it with no extra format.
//!
//! Every parameter is a plain atomic read fresh each block; main-thread
//! callbacks (`state_load`, `params.*`, the meter and phase getters) touch
//! only atomics (see `PluginInstance`).
//!
//! Rebuild after editing (never `cp` straight over the `.clap`: a running
//! host has it mapped and dies with SIGBUS; a rename swaps it safely):
//!   cargo build --release
//!   cp target/release/libslimphonic_wummsgeber.so wummsgeber.clap.tmp && mv wummsgeber.clap.tmp wummsgeber.clap

use biquad::OnePoleSmoother;
use clap_abi::*;
use std::cell::UnsafeCell;
use std::ffi::{c_char, c_void, CStr};
use wummsgeber_core::{
    cycle_beats_for_rate_index, default_shape_slot, WummsgeberEngine, DEFAULT_SHAPE,
    MAX_SHAPE_POINTS, MIN_SHAPE_POINTS,
};

/// How fast `gain_smoother` chases the engine's stepped curve: short
/// enough that the duck reads as instant, long enough to remove the
/// discontinuity that was clicking ("ticks and high pitched harmonics").
const GAIN_SMOOTH_MS: f32 = 1.0;

// Parameters

const PARAM_RATE: u32 = 0;
const PARAM_DEPTH: u32 = 1;
const PARAM_OUTPUT_GAIN: u32 = 2;
/// 0 = Sync (locked to song position), 1 = Audio (retriggers off the
/// sidechain input).
const PARAM_TRIGGER_MODE: u32 = 3;
/// Audio mode only — the level (dBFS) the detector's own smoothed
/// envelope must cross to fire a new trigger.
const PARAM_SENSITIVITY: u32 = 4;
/// Audio mode only: the detector's level-follower smoothing, exposed as
/// a knob since a fixed detector feels slow on fast material.
const PARAM_SMOOTH: u32 = 5;
/// Audio mode only — the minimum gap between two triggers, so one
/// transient's own decay ripple can't double-fire.
const PARAM_RETRIGGER_GUARD: u32 = 6;
/// How many of the shape's point slots are live (`MIN_SHAPE_POINTS..=
/// MAX_SHAPE_POINTS`).
const PARAM_SHAPE_POINTS: u32 = 7;
/// Point slot `i`'s Time is `PARAM_SHAPE_BASE + 3 * i`, its Level the
/// next id and its Tension the one after. Slots at or past the live
/// count are ignored.
const PARAM_SHAPE_BASE: u32 = 8;
const PARAM_COUNT: u32 = PARAM_SHAPE_BASE + 3 * MAX_SHAPE_POINTS as u32;

/// Which field of a point slot a shape param id addresses.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ShapeField {
    Time,
    Level,
    Tension,
}

/// `(slot, field)` for a shape point param id, `None` for any other id.
fn shape_param(id: u32) -> Option<(usize, ShapeField)> {
    let offset = id.checked_sub(PARAM_SHAPE_BASE)?;
    let slot = (offset / 3) as usize;
    if slot >= MAX_SHAPE_POINTS {
        return None;
    }
    let field = match offset % 3 {
        0 => ShapeField::Time,
        1 => ShapeField::Level,
        _ => ShapeField::Tension,
    };
    Some((slot, field))
}

fn shape_param_id(slot: usize, field: ShapeField) -> u32 {
    PARAM_SHAPE_BASE
        + 3 * slot as u32
        + match field {
            ShapeField::Time => 0,
            ShapeField::Level => 1,
            ShapeField::Tension => 2,
        }
}

/// One parameter's description, the single source every `params_*`
/// function and the defaults read. Built on demand, main thread only:
/// the shape slots' names are formatted per slot.
struct ParamSpec {
    name: String,
    min: f64,
    max: f64,
    default: f64,
    stepped: bool,
}

fn param_spec(id: u32) -> Option<ParamSpec> {
    let spec = |name: &str, min: f64, max: f64, default: f64, stepped: bool| {
        Some(ParamSpec {
            name: name.to_string(),
            min,
            max,
            default,
            stepped,
        })
    };
    match id {
        // 0 = 1/1 ... 5 = 1/32 — see `RATE_LABELS` below for display text.
        PARAM_RATE => spec("Rate", 0.0, 5.0, 2.0, true),
        PARAM_DEPTH => spec("Depth", -40.0, 0.0, -12.0, false),
        PARAM_OUTPUT_GAIN => spec("Output Gain", -12.0, 12.0, 0.0, false),
        PARAM_TRIGGER_MODE => spec("Trigger Mode", 0.0, 1.0, 0.0, true),
        PARAM_SENSITIVITY => spec("Sensitivity", -40.0, 0.0, -20.0, false),
        PARAM_SMOOTH => spec(
            "Smooth",
            0.1,
            50.0,
            wummsgeber_core::DEFAULT_SMOOTH_MS as f64,
            false,
        ),
        PARAM_RETRIGGER_GUARD => spec(
            "Retrigger Guard",
            0.0,
            200.0,
            wummsgeber_core::DEFAULT_RETRIGGER_GUARD_MS as f64,
            false,
        ),
        PARAM_SHAPE_POINTS => spec(
            "Shape Points",
            MIN_SHAPE_POINTS as f64,
            MAX_SHAPE_POINTS as f64,
            DEFAULT_SHAPE.len() as f64,
            true,
        ),
        _ => {
            let (slot, field) = shape_param(id)?;
            let (time, level, tension) = default_shape_slot(slot);
            let n = slot + 1;
            match field {
                ShapeField::Time => spec(
                    &format!("Shape Point {n} Time"),
                    0.0,
                    1.0,
                    time as f64,
                    false,
                ),
                ShapeField::Level => spec(
                    &format!("Shape Point {n} Level"),
                    0.0,
                    100.0,
                    level as f64,
                    false,
                ),
                ShapeField::Tension => spec(
                    &format!("Shape Point {n} Tension"),
                    -1.0,
                    1.0,
                    tension as f64,
                    false,
                ),
            }
        }
    }
}

const RATE_LABELS: [&str; 6] = ["1/1", "1/2", "1/4", "1/8", "1/16", "1/32"];

/// What both threads touch: atomics only.
struct Shared {
    params: [AtomicF32; PARAM_COUNT as usize],
    /// The most recent reduction in dB (`<= 0.0`), for the meter.
    last_gain_reduction_db: AtomicF32,
    /// The envelope's phase and cycle length at the end of the last
    /// block, for `com.slimphonic.envelope.phase`.
    last_phase: AtomicF32,
    last_cycle_samples: AtomicF32,
}

impl Shared {
    fn param_value(&self, id: u32) -> Option<f64> {
        self.params.get(id as usize).map(|p| p.get() as f64)
    }

    fn apply_param_value(&self, id: u32, value: f64) {
        if let Some(p) = self.params.get(id as usize) {
            p.set(value as f32);
        }
    }

    fn audio_trigger_mode(&self) -> bool {
        self.params[PARAM_TRIGGER_MODE as usize].get() >= 0.5
    }
}

/// What only the audio-thread callbacks touch (see `audio_of`).
struct AudioState {
    sample_rate: f32,
    engine: WummsgeberEngine,
    was_playing: bool,
    /// Chases the engine's raw gain one sample at a time: the curve jumps
    /// to full reduction instantly at each cycle start (the sound this
    /// plugin is for), but applied raw that discontinuity is a periodic
    /// click. Kept out of the engine so the GUI draws the ideal
    /// unsmoothed shape.
    gain_smoother: OnePoleSmoother,
}

impl AudioState {
    /// Recomputes the engine's shape/rate/depth/output gain from the
    /// atomics, once per block: the envelope is a pure function of song
    /// position, so per-sample timing isn't needed.
    fn apply_derived_state(&mut self, shared: &Shared) {
        let rate_index = shared.params[PARAM_RATE as usize]
            .get()
            .round()
            .clamp(0.0, 5.0) as u32;
        self.engine.cycle_beats = cycle_beats_for_rate_index(rate_index);
        // A stack array, so rebuilding the shape never allocates.
        let count = (shared.params[PARAM_SHAPE_POINTS as usize].get().round() as usize)
            .clamp(MIN_SHAPE_POINTS, MAX_SHAPE_POINTS);
        let mut raw = [(0.0f32, 0.0f32, 0.0f32); MAX_SHAPE_POINTS];
        for (slot, point) in raw.iter_mut().enumerate().take(count) {
            let get = |field| shared.params[shape_param_id(slot, field) as usize].get();
            *point = (
                get(ShapeField::Time),
                get(ShapeField::Level),
                get(ShapeField::Tension),
            );
        }
        self.engine.set_points(&raw[..count]);
        self.engine.depth_db = shared.params[PARAM_DEPTH as usize].get();
        self.engine.output_gain_db = shared.params[PARAM_OUTPUT_GAIN as usize].get();
        self.engine.trigger.set_params(
            shared.params[PARAM_SENSITIVITY as usize].get(),
            shared.params[PARAM_SMOOTH as usize].get(),
            shared.params[PARAM_RETRIGGER_GUARD as usize].get(),
            self.sample_rate,
        );
    }
}

/// The instance behind `plugin_data`, split by who may touch what. No
/// `&mut PluginInstance` is ever formed. This plugin reports no latency,
/// so it never calls the host back and keeps no host pointer.
struct PluginInstance {
    shared: Shared,
    audio: UnsafeCell<AudioState>,
}

// SAFETY: `shared` is atomics only. `audio` is only
// ever dereferenced through `audio_of`, and only from `process` and
// `reset` (audio thread) or `activate`/`deactivate`/`destroy` (main
// thread, while no processing can happen); CLAP never runs two of those at
// once, so at most one `&mut AudioState` exists. The main-thread callbacks
// that may run alongside `process` (`params.*`, `state.*` and the other
// getters) read and write only `shared`.
unsafe impl Sync for PluginInstance {}
unsafe impl Send for PluginInstance {}

impl PluginInstance {
    fn new(_host: *const ClapHost) -> Self {
        let sample_rate = 48_000.0;
        let params = std::array::from_fn(|i| {
            AtomicF32::new(param_spec(i as u32).map_or(0.0, |s| s.default as f32))
        });
        Self {
            shared: Shared {
                params,
                last_gain_reduction_db: AtomicF32::new(0.0),
                last_phase: AtomicF32::new(0.0),
                last_cycle_samples: AtomicF32::new(0.0),
            },
            audio: UnsafeCell::new(AudioState {
                sample_rate,
                engine: WummsgeberEngine::new(),
                was_playing: false,
                gain_smoother: OnePoleSmoother::new(1.0, GAIN_SMOOTH_MS, sample_rate),
            }),
        }
    }
}

/// The instance, shared: for every callback. Never `&mut`.
unsafe fn shared_of<'a>(plugin: *const ClapPlugin) -> &'a PluginInstance {
    &*((*plugin).plugin_data as *const PluginInstance)
}

/// The audio-thread state. Only from `activate`, `deactivate`, `reset`
/// and `process` (see `PluginInstance`'s `Sync` argument), once per call.
#[allow(clippy::mut_from_ref)]
unsafe fn audio_of<'a>(plugin: *const ClapPlugin) -> &'a mut AudioState {
    &mut *shared_of(plugin).audio.get()
}

// clap_plugin

unsafe extern "C" fn plugin_init(_plugin: *const ClapPlugin) -> bool {
    clap_abi::ffi_guard(false, || true)
}

unsafe extern "C" fn plugin_destroy(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        drop(Box::from_raw((*plugin).plugin_data as *mut PluginInstance));
        clap_abi::drop_guarded_plugin(plugin);
    })
}

unsafe extern "C" fn plugin_activate(
    plugin: *const ClapPlugin,
    sample_rate: f64,
    _min_frames: u32,
    _max_frames: u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let shared = &shared_of(plugin).shared;
        let inst = audio_of(plugin);
        inst.sample_rate = sample_rate.max(1.0) as f32;
        inst.apply_derived_state(shared);
        // Rebuilt at the real rate and snapped to unity: a fresh activation has
        // no stream to glide from.
        inst.gain_smoother = OnePoleSmoother::new(1.0, GAIN_SMOOTH_MS, inst.sample_rate);
        true
    })
}

unsafe extern "C" fn plugin_deactivate(_plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {})
}
unsafe extern "C" fn plugin_start_processing(_plugin: *const ClapPlugin) -> bool {
    clap_abi::ffi_guard(false, || true)
}
unsafe extern "C" fn plugin_stop_processing(_plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {})
}

unsafe extern "C" fn plugin_reset(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        let inst = audio_of(plugin);
        inst.engine.sync_free_running_to(0.0);
        inst.engine.trigger.reset();
        inst.was_playing = false;
        // Back to unity, as on activate: a reset is a fresh start.
        inst.gain_smoother = OnePoleSmoother::new(1.0, GAIN_SMOOTH_MS, inst.sample_rate);
    })
}

unsafe extern "C" fn plugin_process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    clap_abi::guarded_process(plugin, process, || {
        const CLAP_PROCESS_CONTINUE: i32 = 1;
        let shared = &shared_of(plugin).shared;
        let inst = audio_of(plugin);
        let proc = &*process;
        let frame_count = (proc.frames_count as usize).min(8192);

        if !proc.in_events.is_null() {
            let ev_list = &*proc.in_events;
            let n = (ev_list.size)(proc.in_events);
            for i in 0..n {
                let header = (ev_list.get)(proc.in_events, i);
                if header.is_null()
                    || (*header).space_id != CLAP_CORE_EVENT_SPACE_ID
                    || (*header).event_type != CLAP_EVENT_PARAM_VALUE
                {
                    continue;
                }
                let ev = &*(header as *const ClapEventParamValue);
                shared.apply_param_value(ev.param_id, ev.value);
            }
        }
        // Re-derived every block: param changes from `state_load`/`flush`
        // (main thread) only write the atomics.
        inst.apply_derived_state(shared);

        // The host's tempo/song position from `transport`, falling back to
        // 120bpm/not playing.
        let (is_playing, song_pos_beats, tempo_bpm) = if !proc.transport.is_null() {
            let t = &*(proc.transport as *const ClapEventTransport);
            let playing = t.flags & CLAP_TRANSPORT_IS_PLAYING != 0;
            let beats = if t.flags & CLAP_TRANSPORT_HAS_BEATS_TIMELINE != 0 {
                t.song_pos_beats as f64 / CLAP_BEATTIME_FACTOR
            } else {
                0.0
            };
            let tempo = if t.flags & CLAP_TRANSPORT_HAS_TEMPO != 0 && t.tempo > 0.0 {
                t.tempo
            } else {
                120.0
            };
            (playing, beats, tempo)
        } else {
            (false, 0.0, 120.0)
        };
        let beats_per_sample = tempo_bpm / 60.0 / inst.sample_rate as f64;

        // On play (or a seek), lock the envelope to the real song position.
        if is_playing && !inst.was_playing {
            inst.engine.sync_free_running_to(song_pos_beats);
        }
        inst.was_playing = is_playing;
        let block_start_beats = if is_playing {
            song_pos_beats
        } else {
            inst.engine.free_song_pos_beats()
        };

        if proc.audio_outputs_count == 0 || frame_count == 0 {
            return CLAP_PROCESS_CONTINUE;
        }
        let output = &mut *proc.audio_outputs;
        if output.channel_count < 2 || output.data32.is_null() {
            return CLAP_PROCESS_CONTINUE;
        }
        let out_l = std::slice::from_raw_parts_mut(*output.data32, frame_count);
        let out_r = std::slice::from_raw_parts_mut(*output.data32.add(1), frame_count);

        if proc.audio_inputs_count == 0 || (*proc.audio_inputs).data32.is_null() {
            out_l.fill(0.0);
            out_r.fill(0.0);
        } else {
            let main_in = &*proc.audio_inputs;
            let in_l = std::slice::from_raw_parts(*main_in.data32, frame_count);
            let in_r = if main_in.channel_count >= 2 {
                std::slice::from_raw_parts(*main_in.data32.add(1), frame_count)
            } else {
                in_l
            };

            if shared.audio_trigger_mode() {
                // The sidechain input (port 1) when connected, else the main
                // signal so Audio mode still does something. Mono-downmixed.
                let sidechain: Option<(&[f32], &[f32])> = if proc.audio_inputs_count >= 2
                    && !(*proc.audio_inputs.add(1)).data32.is_null()
                {
                    let sc_in = &*proc.audio_inputs.add(1);
                    let sc_l = std::slice::from_raw_parts(*sc_in.data32, frame_count);
                    let sc_r = if sc_in.channel_count >= 2 {
                        std::slice::from_raw_parts(*sc_in.data32.add(1), frame_count)
                    } else {
                        sc_l
                    };
                    Some((sc_l, sc_r))
                } else {
                    None
                };
                let (detector_l, detector_r) = sidechain.unwrap_or((in_l, in_r));

                for i in 0..frame_count {
                    inst.engine
                        .feed_trigger_sample((detector_l[i] + detector_r[i]) * 0.5);
                    inst.gain_smoother
                        .set_target(inst.engine.audio_triggered_gain_linear());
                    let gain = inst.gain_smoother.tick();
                    shared
                        .last_gain_reduction_db
                        .set(inst.engine.audio_triggered_reduction_db());
                    out_l[i] = in_l[i] * gain;
                    out_r[i] = in_r[i] * gain;
                    inst.engine.advance_audio_triggered(beats_per_sample);
                }
            } else {
                for i in 0..frame_count {
                    let song_pos = block_start_beats + i as f64 * beats_per_sample;
                    let phase = inst.engine.phase_at(song_pos);
                    inst.gain_smoother
                        .set_target(inst.engine.gain_linear_at_phase(phase));
                    let gain = inst.gain_smoother.tick();
                    shared
                        .last_gain_reduction_db
                        .set(inst.engine.reduction_db_at_phase(phase));
                    out_l[i] = in_l[i] * gain;
                    out_r[i] = in_r[i] * gain;
                }
            }
        }

        let block_end_beats = block_start_beats + frame_count as f64 * beats_per_sample;
        let end_phase = if shared.audio_trigger_mode() {
            inst.engine.audio_triggered_phase()
        } else {
            inst.engine.phase_at(block_end_beats)
        };
        shared.last_phase.set(end_phase);
        shared
            .last_cycle_samples
            .set((inst.engine.cycle_beats as f64 / beats_per_sample) as f32);

        if is_playing {
            inst.engine.sync_free_running_to(block_end_beats);
        } else {
            inst.engine
                .advance_free_running(frame_count, beats_per_sample);
        }

        CLAP_PROCESS_CONTINUE
    })
}

// clap.state: every param in id order, magic-prefixed and versioned

const STATE_MAGIC: u32 = 0x5755_4D53; // "WUMS"
/// Bumped whenever the param list changes: a blob of another layout must
/// fail cleanly rather than land its values on the wrong params.
const STATE_VERSION: u32 = 3;

unsafe fn stream_write_all(stream: *const ClapOStream, mut bytes: &[u8]) -> bool {
    let ostream = &*stream;
    while !bytes.is_empty() {
        let n = (ostream.write)(stream, bytes.as_ptr() as *const c_void, bytes.len() as u64);
        if n <= 0 {
            return false;
        }
        bytes = &bytes[n as usize..];
    }
    true
}

unsafe fn stream_read_exact(stream: *const ClapIStream, buf: &mut [u8]) -> bool {
    let istream = &*stream;
    let mut filled = 0;
    while filled < buf.len() {
        let n = (istream.read)(
            stream,
            buf[filled..].as_mut_ptr() as *mut c_void,
            (buf.len() - filled) as u64,
        );
        if n <= 0 {
            return false;
        }
        filled += n as usize;
    }
    true
}

unsafe extern "C" fn state_save(plugin: *const ClapPlugin, stream: *const ClapOStream) -> bool {
    clap_abi::ffi_guard(false, || {
        let inst = &shared_of(plugin).shared;
        if !stream_write_all(stream, &STATE_MAGIC.to_le_bytes())
            || !stream_write_all(stream, &STATE_VERSION.to_le_bytes())
        {
            return false;
        }
        for id in 0..PARAM_COUNT {
            let value = inst.param_value(id).unwrap_or(0.0);
            if !stream_write_all(stream, &value.to_le_bytes()) {
                return false;
            }
        }
        true
    })
}

unsafe extern "C" fn state_load(plugin: *const ClapPlugin, stream: *const ClapIStream) -> bool {
    clap_abi::ffi_guard(false, || {
        // Main thread, possibly during `process`: only the atomics; `process`
        // re-derives from them each block.
        let inst = &shared_of(plugin).shared;
        let mut magic_buf = [0u8; 4];
        if !stream_read_exact(stream, &mut magic_buf)
            || u32::from_le_bytes(magic_buf) != STATE_MAGIC
        {
            return false;
        }
        let mut version_buf = [0u8; 4];
        if !stream_read_exact(stream, &mut version_buf)
            || u32::from_le_bytes(version_buf) != STATE_VERSION
        {
            return false;
        }
        for id in 0..PARAM_COUNT {
            let mut buf = [0u8; 8];
            if !stream_read_exact(stream, &mut buf) {
                return false;
            }
            inst.apply_param_value(id, f64::from_le_bytes(buf));
        }
        true
    })
}

static STATE_EXT: ClapPluginState = ClapPluginState {
    save: state_save,
    load: state_load,
};

// com.slimphonic.dynamics.meter: reports `last_gain_reduction_db`

unsafe extern "C" fn dynamics_meter_get(
    plugin: *const ClapPlugin,
    out: *mut ClapDynamicsMeter,
) -> bool {
    clap_abi::ffi_guard(false, || {
        if out.is_null() {
            return false;
        }
        (*out).gain_reduction_db = shared_of(plugin).shared.last_gain_reduction_db.get();
        true
    })
}

static DYNAMICS_METER_EXT: ClapPluginDynamicsMeter = ClapPluginDynamicsMeter {
    get: dynamics_meter_get,
};

// com.slimphonic.envelope.phase: where the envelope is, for the panel's
// cycle-aligned waveform

unsafe extern "C" fn envelope_phase_get(
    plugin: *const ClapPlugin,
    out: *mut ClapEnvelopePhase,
) -> bool {
    clap_abi::ffi_guard(false, || {
        if out.is_null() {
            return false;
        }
        let inst = &shared_of(plugin).shared;
        (*out).phase = inst.last_phase.get();
        (*out).cycle_samples = inst.last_cycle_samples.get();
        true
    })
}

static ENVELOPE_PHASE_EXT: ClapPluginEnvelopePhase = ClapPluginEnvelopePhase {
    get: envelope_phase_get,
};

unsafe extern "C" fn plugin_get_extension(
    _plugin: *const ClapPlugin,
    id: *const c_char,
) -> *const c_void {
    clap_abi::ffi_guard(std::ptr::null(), || {
        let id = CStr::from_ptr(id).to_bytes_with_nul();
        if id == CLAP_EXT_AUDIO_PORTS {
            &AUDIO_PORTS_EXT as *const ClapPluginAudioPorts as *const c_void
        } else if id == CLAP_EXT_PARAMS {
            &PARAMS_EXT as *const ClapPluginParams as *const c_void
        } else if id == CLAP_EXT_DYNAMICS_METER {
            &DYNAMICS_METER_EXT as *const ClapPluginDynamicsMeter as *const c_void
        } else if id == CLAP_EXT_ENVELOPE_PHASE {
            &ENVELOPE_PHASE_EXT as *const ClapPluginEnvelopePhase as *const c_void
        } else if id == CLAP_EXT_STATE {
            &STATE_EXT as *const ClapPluginState as *const c_void
        } else {
            std::ptr::null()
        }
    })
}

unsafe extern "C" fn plugin_on_main_thread(_plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {})
}

// clap.audio-ports: one main stereo pair plus an optional sidechain

fn write_c_string(dst: &mut [c_char], s: &str) {
    let bytes = s.as_bytes();
    let n = bytes.len().min(dst.len() - 1);
    for (i, &b) in bytes[..n].iter().enumerate() {
        dst[i] = b as c_char;
    }
    dst[n] = 0;
}

unsafe extern "C" fn audio_ports_count(_plugin: *const ClapPlugin, is_input: bool) -> u32 {
    clap_abi::ffi_guard(0, || if is_input { 2 } else { 1 })
}

unsafe extern "C" fn audio_ports_get(
    _plugin: *const ClapPlugin,
    index: u32,
    is_input: bool,
    info: *mut ClapAudioPortInfo,
) -> bool {
    clap_abi::ffi_guard(false, || {
        if info.is_null() {
            return false;
        }
        let info = &mut *info;
        if !is_input {
            if index != 0 {
                return false;
            }
            info.id = 0;
            write_c_string(&mut info.name, "Output");
            info.flags = CLAP_AUDIO_PORT_IS_MAIN;
            info.channel_count = 2;
            info.port_type = c"stereo".as_ptr();
            info.in_place_pair = 0;
            return true;
        }
        match index {
            0 => {
                info.id = 0;
                write_c_string(&mut info.name, "Input");
                info.flags = CLAP_AUDIO_PORT_IS_MAIN;
                info.channel_count = 2;
                info.port_type = c"stereo".as_ptr();
                info.in_place_pair = 0;
                true
            }
            // The Audio-trigger detector input, declared regardless of the
            // current mode; gates the host's Routing tab.
            1 => {
                info.id = 1;
                write_c_string(&mut info.name, "Sidechain");
                info.flags = 0; // not the main port — optional
                info.channel_count = 2;
                info.port_type = c"stereo".as_ptr();
                info.in_place_pair = u32::MAX;
                true
            }
            _ => false,
        }
    })
}

static AUDIO_PORTS_EXT: ClapPluginAudioPorts = ClapPluginAudioPorts {
    count: audio_ports_count,
    get: audio_ports_get,
};

// clap.params

unsafe extern "C" fn params_count(_plugin: *const ClapPlugin) -> u32 {
    clap_abi::ffi_guard(0, || PARAM_COUNT)
}

unsafe extern "C" fn params_get_info(
    _plugin: *const ClapPlugin,
    index: u32,
    info: *mut ClapParamInfo,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let Some(spec) = param_spec(index) else {
            return false;
        };
        if info.is_null() {
            return false;
        }
        let info = &mut *info;
        info.id = index;
        info.cookie = std::ptr::null_mut();
        write_c_string(&mut info.name, &spec.name);
        write_c_string(&mut info.module, "");
        info.flags = CLAP_PARAM_IS_AUTOMATABLE
            | if spec.stepped {
                CLAP_PARAM_IS_STEPPED
            } else {
                0
            };
        info.min_value = spec.min;
        info.max_value = spec.max;
        info.default_value = spec.default;
        true
    })
}

unsafe extern "C" fn params_get_value(
    plugin: *const ClapPlugin,
    param_id: u32,
    out_value: *mut f64,
) -> bool {
    clap_abi::ffi_guard(false, || {
        match shared_of(plugin).shared.param_value(param_id) {
            Some(v) => {
                *out_value = v;
                true
            }
            None => false,
        }
    })
}

unsafe extern "C" fn params_value_to_text(
    _plugin: *const ClapPlugin,
    param_id: u32,
    value: f64,
    out_buf: *mut c_char,
    out_size: u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let text = match param_id {
            PARAM_RATE => RATE_LABELS
                .get(value.round().clamp(0.0, 5.0) as usize)
                .map(|s| s.to_string())
                .unwrap_or_default(),
            PARAM_DEPTH | PARAM_OUTPUT_GAIN | PARAM_SENSITIVITY => format!("{value:.1} dB"),
            PARAM_SHAPE_POINTS => format!("{}", value.round()),
            PARAM_TRIGGER_MODE => {
                if value >= 0.5 {
                    "Audio".to_string()
                } else {
                    "Sync".to_string()
                }
            }
            PARAM_SMOOTH | PARAM_RETRIGGER_GUARD => format!("{value:.1} ms"),
            _ => match shape_param(param_id) {
                // A plain fraction of the cycle, so `text_to_value` reads it
                // straight back.
                Some((_, ShapeField::Time)) => format!("{value:.3}"),
                Some((_, ShapeField::Level)) => format!("{value:.0}%"),
                Some((_, ShapeField::Tension)) => format!("{value:.2}"),
                None => return false,
            },
        };
        let dst = std::slice::from_raw_parts_mut(out_buf, out_size as usize);
        write_c_string(dst, &text);
        true
    })
}

unsafe extern "C" fn params_text_to_value(
    _plugin: *const ClapPlugin,
    _param_id: u32,
    text: *const c_char,
    out_value: *mut f64,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let Ok(text) = CStr::from_ptr(text).to_str() else {
            return false;
        };
        let numeric: String = text
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-' || *c == '+')
            .collect();
        match numeric.parse::<f64>() {
            Ok(v) => {
                *out_value = v;
                true
            }
            Err(_) => false,
        }
    })
}

unsafe extern "C" fn params_flush(
    plugin: *const ClapPlugin,
    in_events: *const ClapInputEvents,
    _out_events: *const ClapOutputEvents,
) {
    clap_abi::ffi_guard((), || {
        if in_events.is_null() {
            return;
        }
        // Either thread; only the atomics (`process` re-derives each block).
        let inst = &shared_of(plugin).shared;
        let events = &*in_events;
        let n = (events.size)(in_events);
        for i in 0..n {
            let header = (events.get)(in_events, i);
            if header.is_null() || (*header).event_type != CLAP_EVENT_PARAM_VALUE {
                continue;
            }
            let ev = &*(header as *const ClapEventParamValue);
            inst.apply_param_value(ev.param_id, ev.value);
        }
    })
}

static PARAMS_EXT: ClapPluginParams = ClapPluginParams {
    count: params_count,
    get_info: params_get_info,
    get_value: params_get_value,
    value_to_text: params_value_to_text,
    text_to_value: params_text_to_value,
    flush: params_flush,
};

// Descriptor, factory, entry point

const PLUGIN_ID: &CStr = c"com.slimphonic.wummsgeber";
const PLUGIN_NAME: &CStr = c"Slim Wummsgeber";
const PLUGIN_VENDOR: &CStr = c"Slimphonic";
const PLUGIN_VERSION: &CStr = c"0.1.0";
const PLUGIN_DESCRIPTION: &CStr = c"A sync-locked ducking/pumping envelope shaper";
const FEATURE_AUDIO_EFFECT: &CStr = c"audio-effect";
const FEATURE_UTILITY: &CStr = c"utility";

fn descriptor() -> ClapPluginDescriptor {
    let features: &'static [*const c_char] = Box::leak(
        vec![
            FEATURE_AUDIO_EFFECT.as_ptr(),
            FEATURE_UTILITY.as_ptr(),
            std::ptr::null(),
        ]
        .into_boxed_slice(),
    );
    ClapPluginDescriptor {
        clap_version: CLAP_VERSION,
        id: PLUGIN_ID.as_ptr(),
        name: PLUGIN_NAME.as_ptr(),
        vendor: PLUGIN_VENDOR.as_ptr(),
        url: std::ptr::null(),
        manual_url: std::ptr::null(),
        support_url: std::ptr::null(),
        version: PLUGIN_VERSION.as_ptr(),
        description: PLUGIN_DESCRIPTION.as_ptr(),
        features: features.as_ptr(),
    }
}

unsafe extern "C" fn factory_get_plugin_count(_factory: *const ClapPluginFactory) -> u32 {
    clap_abi::ffi_guard(0, || 1)
}

unsafe extern "C" fn factory_get_plugin_descriptor(
    _factory: *const ClapPluginFactory,
    index: u32,
) -> *const ClapPluginDescriptor {
    clap_abi::ffi_guard(std::ptr::null(), || {
        if index != 0 {
            return std::ptr::null();
        }
        static DESC: std::sync::OnceLock<ClapPluginDescriptor> = std::sync::OnceLock::new();
        DESC.get_or_init(descriptor) as *const ClapPluginDescriptor
    })
}

unsafe extern "C" fn factory_create_plugin(
    _factory: *const ClapPluginFactory,
    host: *const ClapHost,
    plugin_id: *const c_char,
) -> *const ClapPlugin {
    clap_abi::ffi_guard(std::ptr::null(), || {
        let Ok(id) = CStr::from_ptr(plugin_id).to_str() else {
            return std::ptr::null();
        };
        if id != PLUGIN_ID.to_str().unwrap() {
            return std::ptr::null();
        }
        let instance = Box::new(PluginInstance::new(host));
        let plugin = ClapPlugin {
            desc: factory_get_plugin_descriptor(std::ptr::null(), 0),
            plugin_data: Box::into_raw(instance) as *mut c_void,
            init: plugin_init,
            destroy: plugin_destroy,
            activate: plugin_activate,
            deactivate: plugin_deactivate,
            start_processing: plugin_start_processing,
            stop_processing: plugin_stop_processing,
            reset: plugin_reset,
            process: plugin_process,
            get_extension: plugin_get_extension,
            on_main_thread: plugin_on_main_thread,
        };
        clap_abi::into_guarded_plugin(plugin)
    })
}

static FACTORY: ClapPluginFactory = ClapPluginFactory {
    get_plugin_count: factory_get_plugin_count,
    get_plugin_descriptor: factory_get_plugin_descriptor,
    create_plugin: factory_create_plugin,
};

unsafe extern "C" fn entry_init(_plugin_path: *const c_char) -> bool {
    clap_abi::ffi_guard(false, || true)
}
unsafe extern "C" fn entry_deinit() {
    clap_abi::ffi_guard((), || {})
}
unsafe extern "C" fn entry_get_factory(factory_id: *const c_char) -> *const c_void {
    clap_abi::ffi_guard(std::ptr::null(), || {
        let id = CStr::from_ptr(factory_id).to_bytes_with_nul();
        if id == CLAP_PLUGIN_FACTORY_ID {
            &FACTORY as *const ClapPluginFactory as *const c_void
        } else {
            std::ptr::null()
        }
    })
}

#[no_mangle]
#[allow(non_upper_case_globals)]
pub static clap_entry: ClapPluginEntry = ClapPluginEntry {
    clap_version: CLAP_VERSION,
    init: entry_init,
    deinit: entry_deinit,
    get_factory: entry_get_factory,
};

#[cfg(test)]
mod param_tests {
    use super::*;

    #[test]
    fn every_param_id_has_a_unique_named_in_range_spec() {
        let mut names = std::collections::HashSet::new();
        for id in 0..PARAM_COUNT {
            let spec = param_spec(id).unwrap_or_else(|| panic!("no spec for {id}"));
            assert!(names.insert(spec.name.clone()), "duplicate {}", spec.name);
            assert!(
                (spec.min..=spec.max).contains(&spec.default),
                "{}",
                spec.name
            );
        }
        assert!(param_spec(PARAM_COUNT).is_none());
        assert_eq!(
            param_spec(shape_param_id(2, ShapeField::Level))
                .unwrap()
                .name,
            "Shape Point 3 Level"
        );
    }

    #[test]
    fn shape_param_ids_round_trip() {
        for slot in 0..MAX_SHAPE_POINTS {
            for field in [ShapeField::Time, ShapeField::Level, ShapeField::Tension] {
                assert_eq!(
                    shape_param(shape_param_id(slot, field)),
                    Some((slot, field))
                );
            }
        }
        assert_eq!(shape_param(PARAM_SHAPE_POINTS), None);
    }

    /// The default params rebuild exactly `DEFAULT_SHAPE`.
    #[test]
    fn default_params_build_the_default_shape() {
        let instance = PluginInstance::new(std::ptr::null());
        // SAFETY: nothing else touches this fresh instance.
        let audio = unsafe { &mut *instance.audio.get() };
        audio.apply_derived_state(&instance.shared);
        let points: Vec<(f32, f32, f32)> = audio
            .engine
            .points()
            .iter()
            .map(|p| (p.time, p.value, p.tension))
            .collect();
        assert_eq!(points, DEFAULT_SHAPE.to_vec());
    }
}

#[cfg(test)]
mod thread_safety_tests {
    #[test]
    fn process_runs_safely_while_state_is_loaded_and_read() {
        clap_test_host::process_while_loading_states(
            &super::clap_entry,
            super::PLUGIN_ID,
            false,
            std::time::Duration::from_secs(1),
        );
    }
}
