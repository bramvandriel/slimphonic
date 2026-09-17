//! Slimphony Wummsgeber — a real CLAP plugin (`plans/Q.EnvelopeShaper.md`),
//! hosted the same way every other bundled effect is. A sync-locked,
//! repeating gain-ducking envelope — the same category as Nicky
//! Romero/Cableguys' Kickstart 2, Cableguys VolumeShaper, and
//! Vengeance Multiband Sidechain (see the plan doc's own research
//! section for what each of those does well/badly). Built on
//! `crates/wummsgeber_core`'s shared envelope-shape/phase-clock math,
//! itself built on `crates/curve`'s shared point+tension curve model
//! (the same one `src/automation.rs` uses for its own automation
//! clips).
//!
//! Hand-rolled `#[repr(C)]` CLAP structs live in `crates/clap_abi`, not
//! here — see that crate's own doc comment. Rebuild after editing:
//!   cargo build --release
//!   cp target/release/libslimphony_wummsgeber.so wummsgeber.clap
//!
//! Implements `clap.state` (params only, same magic/version/f64-array
//! shape `plugins/slimphony_gate` already established) and
//! `com.slimphony.dynamics.meter` (reused as-is — a ducking envelope's
//! own "how much reduction is active right now" reading is exactly the
//! same shape a compressor's gain-reduction meter already reports), so
//! this plugin's own dedicated GUI panel (`ui/wummsgeber_ui.rs`) can
//! draw a live meter/curve the same way the Dynamics plugins already
//! do.
//!
//! **v1 scope, deliberately** (`plans/Q.EnvelopeShaper.md`'s own build
//! order): single band, **Sync trigger only** — the envelope's cycle
//! locks to the host's own tempo/song position (`clap.process`'s
//! `transport`), not an audio-detected sidechain transient or a MIDI
//! note. Audio-trigger mode, multiband, and MIDI-note trigger are all
//! named, separately-scoped later phases in that plan, not silently
//! cut — Audio-trigger mode in particular is meant to build directly
//! on `plans/P.Sidechain.md`'s own Routing tab once it lands here, not
//! duplicate that plumbing.

use biquad::OnePoleSmoother;
use clap_abi::*;
use std::ffi::{c_char, c_void, CStr};
use wummsgeber_core::{cycle_beats_for_rate_index, WummsgeberEngine};

/// How fast `PluginInstance::gain_smoother` chases the engine's own
/// (deliberately stepped) gain curve — see that field's own doc
/// comment. Short enough that the duck still reads as "instant" (the
/// whole design point of this shape, per `wummsgeber_core::build_
/// shape_points`'s own doc comment), long enough to fully remove the
/// sample-to-sample discontinuity that was clicking — reported
/// directly as "ticks and high pitched harmonics".
const GAIN_SMOOTH_MS: f32 = 1.0;

// ============================================================
// Parameters
// ============================================================

const PARAM_RATE: u32 = 0;
const PARAM_DEPTH: u32 = 1;
const PARAM_ATTACK: u32 = 2;
const PARAM_HOLD: u32 = 3;
const PARAM_RELEASE: u32 = 4;
const PARAM_CURVE: u32 = 5;
const PARAM_OUTPUT_GAIN: u32 = 6;
/// 0 = Sync (locked to song position, the only mode v1 shipped with),
/// 1 = Audio (retriggers off the sidechain input — `plans/
/// Q.EnvelopeShaper.md` step 6).
const PARAM_TRIGGER_MODE: u32 = 7;
/// Audio mode only — the level (dBFS) the detector's own smoothed
/// envelope must cross to fire a new trigger.
const PARAM_SENSITIVITY: u32 = 8;
/// Audio mode only — the detector's own level-follower smoothing time;
/// see `wummsgeber_core::TransientTrigger`'s own doc comment for why
/// this is exposed as a knob (Cableguys VolumeShaper's own named
/// "detector feels slow" complaint).
const PARAM_SMOOTH: u32 = 9;
/// Audio mode only — the minimum gap between two triggers, so one
/// transient's own decay ripple can't double-fire.
const PARAM_RETRIGGER_GUARD: u32 = 10;
const PARAM_COUNT: u32 = 11;

/// One entry per parameter, in `PARAM_*` id order — same "single table
/// every `params_*` function reads from" convention `plugins/
/// slimphony_gate`'s own `PARAM_SPECS` established, so nothing can
/// silently disagree between them.
struct ParamSpec {
    name: &'static str,
    min: f64,
    max: f64,
    default: f64,
    stepped: bool,
}

const PARAM_SPECS: [ParamSpec; PARAM_COUNT as usize] = [
    // 0 = 1/1 ... 5 = 1/32 — see `RATE_LABELS` below for display text.
    ParamSpec {
        name: "Rate",
        min: 0.0,
        max: 5.0,
        default: 2.0,
        stepped: true,
    },
    ParamSpec {
        name: "Depth",
        min: -40.0,
        max: 0.0,
        default: -12.0,
        stepped: false,
    },
    ParamSpec {
        name: "Attack",
        min: 0.0,
        max: 30.0,
        default: 2.0,
        stepped: false,
    },
    ParamSpec {
        name: "Hold",
        min: 0.0,
        max: 50.0,
        default: 0.0,
        stepped: false,
    },
    ParamSpec {
        name: "Release",
        min: 1.0,
        max: 90.0,
        default: 70.0,
        stepped: false,
    },
    ParamSpec {
        name: "Curve",
        min: -1.0,
        max: 1.0,
        default: 0.3,
        stepped: false,
    },
    ParamSpec {
        name: "Output Gain",
        min: -12.0,
        max: 12.0,
        default: 0.0,
        stepped: false,
    },
    ParamSpec {
        name: "Trigger Mode",
        min: 0.0,
        max: 1.0,
        default: 0.0,
        stepped: true,
    },
    ParamSpec {
        name: "Sensitivity",
        min: -40.0,
        max: 0.0,
        default: -20.0,
        stepped: false,
    },
    ParamSpec {
        name: "Smooth",
        min: 0.1,
        max: 50.0,
        default: 3.0,
        stepped: false,
    },
    ParamSpec {
        name: "Retrigger Guard",
        min: 0.0,
        max: 200.0,
        default: 30.0,
        stepped: false,
    },
];

const RATE_LABELS: [&str; 6] = ["1/1", "1/2", "1/4", "1/8", "1/16", "1/32"];

struct PluginInstance {
    /// Unlike `plugins/slimphony_gate`'s own identically-shaped field,
    /// never actually read: this plugin reports no `clap.latency` (a
    /// pure function of song position, no lookahead/smoothing delay to
    /// declare), so there's nothing that ever needs `request_restart`.
    /// Kept (not read) rather than dropped, since `factory_create_
    /// plugin` is handed a real host pointer regardless and a future
    /// phase (Audio-trigger mode's own sidechain filtering, say) may
    /// end up needing it the same way Gate's does.
    #[allow(dead_code)]
    host: *const ClapHost,
    params: [AtomicF32; PARAM_COUNT as usize],
    sample_rate: f32,
    engine: WummsgeberEngine,
    /// The most recently computed reduction (dB, always `<= 0.0`) —
    /// see `PluginInstance::engine`'s own field on `wummsgeber_core::
    /// WummsgeberEngine::reduction_db_at_phase`. An atomic for the same
    /// reason `plugins/slimphony_gate`'s own identically-named field
    /// is: written every sample from the audio thread, read from the
    /// main thread by `com.slimphony.dynamics.meter`.
    last_gain_reduction_db: AtomicF32,
    was_playing: bool,
    /// Chases `engine.gain_linear_at_phase(...)`'s own raw value one
    /// sample at a time (`GAIN_SMOOTH_MS`) before it's actually
    /// multiplied into the audio — the *engine*'s own curve deliberately
    /// jumps to full reduction instantly at each cycle's start (`build_
    /// shape_points`'s own doc comment: "not a ramp up to reduction the
    /// way a compressor's attack is"), which is exactly the sound this
    /// plugin is for, but a genuine sample-to-sample amplitude
    /// discontinuity injects broadband energy into the signal when
    /// applied raw — audible as a click, and (since it happens once
    /// every cycle, a periodic click train) as high-pitched harmonics on
    /// top. This smoother is audio-thread-only state, deliberately kept
    /// out of `wummsgeber_core::WummsgeberEngine` itself: the GUI reads
    /// that engine's own raw curve to draw the *ideal*, unsmoothed shape
    /// the user is editing, which must stay exactly as sharp as the
    /// knobs say.
    gain_smoother: OnePoleSmoother,
}

impl PluginInstance {
    fn new(host: *const ClapHost) -> Self {
        let sample_rate = 48_000.0;
        let params = std::array::from_fn(|i| AtomicF32::new(PARAM_SPECS[i].default as f32));
        Self {
            host,
            params,
            sample_rate,
            engine: WummsgeberEngine::new(),
            last_gain_reduction_db: AtomicF32::new(0.0),
            was_playing: false,
            gain_smoother: OnePoleSmoother::new(1.0, GAIN_SMOOTH_MS, sample_rate),
        }
    }

    fn param_value(&self, id: u32) -> Option<f64> {
        self.params.get(id as usize).map(|p| p.get() as f64)
    }

    fn apply_param_value(&self, id: u32, value: f64) {
        if let Some(p) = self.params.get(id as usize) {
            p.set(value as f32);
        }
    }

    /// Recomputes the engine's own shape/rate/depth/output-gain from
    /// the current atomics — called once per block (see `plugin_
    /// process`), not per sample: none of this needs sample-accurate
    /// timing the way an envelope-follower's attack/release state
    /// does (this plugin has no such state — the envelope is a pure
    /// function of song position, not a smoothed follower), so a
    /// once-per-block refresh is both correct and cheap.
    fn apply_derived_state(&mut self) {
        let rate_index = self.params[PARAM_RATE as usize]
            .get()
            .round()
            .clamp(0.0, 5.0) as u32;
        self.engine.cycle_beats = cycle_beats_for_rate_index(rate_index);
        let attack_frac = self.params[PARAM_ATTACK as usize].get() / 100.0;
        let hold_frac = self.params[PARAM_HOLD as usize].get() / 100.0;
        let release_frac = self.params[PARAM_RELEASE as usize].get() / 100.0;
        let tension = self.params[PARAM_CURVE as usize].get();
        self.engine
            .set_shape(attack_frac, hold_frac, release_frac, tension);
        self.engine.depth_db = self.params[PARAM_DEPTH as usize].get();
        self.engine.output_gain_db = self.params[PARAM_OUTPUT_GAIN as usize].get();
        self.engine.trigger.set_params(
            self.params[PARAM_SENSITIVITY as usize].get(),
            self.params[PARAM_SMOOTH as usize].get(),
            self.params[PARAM_RETRIGGER_GUARD as usize].get(),
            self.sample_rate,
        );
    }

    fn audio_trigger_mode(&self) -> bool {
        self.params[PARAM_TRIGGER_MODE as usize].get() >= 0.5
    }
}

unsafe fn instance_of<'a>(plugin: *const ClapPlugin) -> &'a mut PluginInstance {
    &mut *((*plugin).plugin_data as *mut PluginInstance)
}

// ============================================================
// clap_plugin
// ============================================================

unsafe extern "C" fn plugin_init(_plugin: *const ClapPlugin) -> bool {
    true
}

unsafe extern "C" fn plugin_destroy(plugin: *const ClapPlugin) {
    drop(Box::from_raw((*plugin).plugin_data as *mut PluginInstance));
    drop(Box::from_raw(plugin as *mut ClapPlugin));
}

unsafe extern "C" fn plugin_activate(
    plugin: *const ClapPlugin,
    sample_rate: f64,
    _min_frames: u32,
    _max_frames: u32,
) -> bool {
    let inst = instance_of(plugin);
    inst.sample_rate = sample_rate.max(1.0) as f32;
    inst.apply_derived_state();
    // Rebuilt at the real sample rate (the `PluginInstance::new` one is
    // just a 48kHz placeholder) and snapped to unity rather than left
    // wherever a previous activation's own last value was — a fresh
    // activation has no continuous audio stream to glide from anyway.
    inst.gain_smoother = OnePoleSmoother::new(1.0, GAIN_SMOOTH_MS, inst.sample_rate);
    true
}

unsafe extern "C" fn plugin_deactivate(_plugin: *const ClapPlugin) {}
unsafe extern "C" fn plugin_start_processing(_plugin: *const ClapPlugin) -> bool {
    true
}
unsafe extern "C" fn plugin_stop_processing(_plugin: *const ClapPlugin) {}

unsafe extern "C" fn plugin_reset(plugin: *const ClapPlugin) {
    let inst = instance_of(plugin);
    inst.engine.sync_free_running_to(0.0);
    inst.engine.trigger.reset();
    inst.was_playing = false;
}

unsafe extern "C" fn plugin_process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    const CLAP_PROCESS_CONTINUE: i32 = 1;
    let inst = instance_of(plugin);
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
            inst.apply_param_value(ev.param_id, ev.value);
        }
    }
    inst.apply_derived_state();

    // Real host tempo/song-position when available (`clap.process`'s
    // own `transport` field, the same real event `src/clap_host.rs`'s
    // own `Effect::set_transport` always sends) — falls back to
    // 120bpm/not-playing, same convention `plugins/slimphony_recorder`
    // already uses for an absent transport.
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

    // The instant playback starts (or restarts after a seek), lock the
    // envelope to the real song position rather than wherever the
    // free-running preview clock happened to drift to — see `engine`'s
    // own field doc comment on `WummsgeberEngine::sync_free_running_to`.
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

        if inst.audio_trigger_mode() {
            // The real sidechain input (port index 1) when a host has
            // one connected — or, absent one, the plugin's own main
            // signal, so "Audio" mode still does something useful
            // rather than never triggering at all (same "an
            // unconnected sidechain reflects 'no sidechain connected,'
            // not silent misbehavior" contract `plugins/slimphony_gate`
            // already established). Mono-downmixed either way — the
            // detector only cares about level, not stereo image.
            let sidechain: Option<(&[f32], &[f32])> =
                if proc.audio_inputs_count >= 2 && !(*proc.audio_inputs.add(1)).data32.is_null() {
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
                let phase = inst.engine.audio_triggered_phase();
                inst.gain_smoother
                    .set_target(inst.engine.gain_linear_at_phase(phase));
                let gain = inst.gain_smoother.tick();
                inst.last_gain_reduction_db
                    .set(inst.engine.reduction_db_at_phase(phase));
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
                inst.last_gain_reduction_db
                    .set(inst.engine.reduction_db_at_phase(phase));
                out_l[i] = in_l[i] * gain;
                out_r[i] = in_r[i] * gain;
            }
        }
    }

    if is_playing {
        inst.engine
            .sync_free_running_to(block_start_beats + frame_count as f64 * beats_per_sample);
    } else {
        inst.engine
            .advance_free_running(frame_count, beats_per_sample);
    }

    CLAP_PROCESS_CONTINUE
}

// ============================================================
// clap.state — every param, in id order, magic-prefixed and versioned,
// same shape `plugins/slimphony_gate`'s own `state_save`/`state_load`
// already established.
// ============================================================

const STATE_MAGIC: u32 = 0x5755_4D53; // "WUMS"
                                      // Bumped from 1: PARAM_COUNT grew from 7 to 11 (Trigger Mode/
                                      // Sensitivity/Smooth/Retrigger Guard, `plans/Q.EnvelopeShaper.md`
                                      // step 6) — an old v1 state blob is shorter than this version now
                                      // expects, so `state_load`'s own `stream_read_exact` would otherwise
                                      // either fail on a real length mismatch or (worse) succeed by reading
                                      // into the next unrelated stream data. Bumping means an old save
                                      // cleanly fails to load (the plugin just keeps its defaults) instead
                                      // of either.
const STATE_VERSION: u32 = 2;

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
    let inst = instance_of(plugin);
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
}

unsafe extern "C" fn state_load(plugin: *const ClapPlugin, stream: *const ClapIStream) -> bool {
    let inst = instance_of(plugin);
    let mut magic_buf = [0u8; 4];
    if !stream_read_exact(stream, &mut magic_buf) || u32::from_le_bytes(magic_buf) != STATE_MAGIC {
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
    inst.apply_derived_state();
    true
}

static STATE_EXT: ClapPluginState = ClapPluginState {
    save: state_save,
    load: state_load,
};

// ============================================================
// com.slimphony.dynamics.meter — reused as-is (see `crates/clap_abi`'s
// own doc comment); reports `last_gain_reduction_db`, written every
// sample by `plugin_process`.
// ============================================================

unsafe extern "C" fn dynamics_meter_get(
    plugin: *const ClapPlugin,
    out: *mut ClapDynamicsMeter,
) -> bool {
    if out.is_null() {
        return false;
    }
    (*out).gain_reduction_db = instance_of(plugin).last_gain_reduction_db.get();
    true
}

static DYNAMICS_METER_EXT: ClapPluginDynamicsMeter = ClapPluginDynamicsMeter {
    get: dynamics_meter_get,
};

unsafe extern "C" fn plugin_get_extension(
    _plugin: *const ClapPlugin,
    id: *const c_char,
) -> *const c_void {
    let id = CStr::from_ptr(id).to_bytes_with_nul();
    if id == CLAP_EXT_AUDIO_PORTS {
        &AUDIO_PORTS_EXT as *const ClapPluginAudioPorts as *const c_void
    } else if id == CLAP_EXT_PARAMS {
        &PARAMS_EXT as *const ClapPluginParams as *const c_void
    } else if id == CLAP_EXT_DYNAMICS_METER {
        &DYNAMICS_METER_EXT as *const ClapPluginDynamicsMeter as *const c_void
    } else if id == CLAP_EXT_STATE {
        &STATE_EXT as *const ClapPluginState as *const c_void
    } else {
        std::ptr::null()
    }
}

unsafe extern "C" fn plugin_on_main_thread(_plugin: *const ClapPlugin) {}

// ============================================================
// clap.audio-ports — one main stereo in/out pair. No sidechain port in
// v1 (see this file's own top-of-file doc comment) — Audio-trigger
// mode is a later phase that adds one, the same declared-2-optional-
// ports shape `plugins/slimphony_gate`/`_compressor` already use.
// ============================================================

fn write_c_string(dst: &mut [c_char], s: &str) {
    let bytes = s.as_bytes();
    let n = bytes.len().min(dst.len() - 1);
    for (i, &b) in bytes[..n].iter().enumerate() {
        dst[i] = b as c_char;
    }
    dst[n] = 0;
}

unsafe extern "C" fn audio_ports_count(_plugin: *const ClapPlugin, is_input: bool) -> u32 {
    if is_input {
        2
    } else {
        1
    }
}

unsafe extern "C" fn audio_ports_get(
    _plugin: *const ClapPlugin,
    index: u32,
    is_input: bool,
    info: *mut ClapAudioPortInfo,
) -> bool {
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
        // The Audio-trigger mode's own detector input (`plans/
        // Q.EnvelopeShaper.md` step 6) — declared regardless of which
        // Trigger Mode is currently selected, same "declared, handled
        // honestly if unconnected" convention `plugins/slimphony_gate`/
        // `_compressor` already use for their own sidechain port, and
        // what gates `ui/effects_ui.rs`'s Routing tab on
        // (`ClapEffect::has_sidechain_port`).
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
}

static AUDIO_PORTS_EXT: ClapPluginAudioPorts = ClapPluginAudioPorts {
    count: audio_ports_count,
    get: audio_ports_get,
};

// ============================================================
// clap.params
// ============================================================

unsafe extern "C" fn params_count(_plugin: *const ClapPlugin) -> u32 {
    PARAM_COUNT
}

unsafe extern "C" fn params_get_info(
    _plugin: *const ClapPlugin,
    index: u32,
    info: *mut ClapParamInfo,
) -> bool {
    let Some(spec) = PARAM_SPECS.get(index as usize) else {
        return false;
    };
    if info.is_null() {
        return false;
    }
    let info = &mut *info;
    info.id = index;
    info.cookie = std::ptr::null_mut();
    write_c_string(&mut info.name, spec.name);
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
}

unsafe extern "C" fn params_get_value(
    plugin: *const ClapPlugin,
    param_id: u32,
    out_value: *mut f64,
) -> bool {
    match instance_of(plugin).param_value(param_id) {
        Some(v) => {
            *out_value = v;
            true
        }
        None => false,
    }
}

unsafe extern "C" fn params_value_to_text(
    _plugin: *const ClapPlugin,
    param_id: u32,
    value: f64,
    out_buf: *mut c_char,
    out_size: u32,
) -> bool {
    let text = match param_id {
        PARAM_RATE => RATE_LABELS
            .get(value.round().clamp(0.0, 5.0) as usize)
            .map(|s| s.to_string())
            .unwrap_or_default(),
        PARAM_DEPTH | PARAM_OUTPUT_GAIN | PARAM_SENSITIVITY => format!("{value:.1} dB"),
        PARAM_ATTACK | PARAM_HOLD | PARAM_RELEASE => format!("{value:.0}%"),
        PARAM_CURVE => format!("{value:.2}"),
        PARAM_TRIGGER_MODE => {
            if value >= 0.5 {
                "Audio".to_string()
            } else {
                "Sync".to_string()
            }
        }
        PARAM_SMOOTH | PARAM_RETRIGGER_GUARD => format!("{value:.1} ms"),
        _ => return false,
    };
    let dst = std::slice::from_raw_parts_mut(out_buf, out_size as usize);
    write_c_string(dst, &text);
    true
}

unsafe extern "C" fn params_text_to_value(
    _plugin: *const ClapPlugin,
    _param_id: u32,
    text: *const c_char,
    out_value: *mut f64,
) -> bool {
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
}

unsafe extern "C" fn params_flush(
    plugin: *const ClapPlugin,
    in_events: *const ClapInputEvents,
    _out_events: *const ClapOutputEvents,
) {
    if in_events.is_null() {
        return;
    }
    let inst = instance_of(plugin);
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
    inst.apply_derived_state();
}

static PARAMS_EXT: ClapPluginParams = ClapPluginParams {
    count: params_count,
    get_info: params_get_info,
    get_value: params_get_value,
    value_to_text: params_value_to_text,
    text_to_value: params_text_to_value,
    flush: params_flush,
};

// ============================================================
// Descriptor, factory, entry point
// ============================================================

const PLUGIN_ID: &CStr = c"com.slimphony.wummsgeber";
const PLUGIN_NAME: &CStr = c"Slimphony Wummsgeber";
const PLUGIN_VENDOR: &CStr = c"Slimphony";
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
    1
}

unsafe extern "C" fn factory_get_plugin_descriptor(
    _factory: *const ClapPluginFactory,
    index: u32,
) -> *const ClapPluginDescriptor {
    if index != 0 {
        return std::ptr::null();
    }
    static DESC: std::sync::OnceLock<ClapPluginDescriptor> = std::sync::OnceLock::new();
    DESC.get_or_init(descriptor) as *const ClapPluginDescriptor
}

unsafe extern "C" fn factory_create_plugin(
    _factory: *const ClapPluginFactory,
    host: *const ClapHost,
    plugin_id: *const c_char,
) -> *const ClapPlugin {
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
    Box::into_raw(Box::new(plugin))
}

static FACTORY: ClapPluginFactory = ClapPluginFactory {
    get_plugin_count: factory_get_plugin_count,
    get_plugin_descriptor: factory_get_plugin_descriptor,
    create_plugin: factory_create_plugin,
};

unsafe extern "C" fn entry_init(_plugin_path: *const c_char) -> bool {
    true
}
unsafe extern "C" fn entry_deinit() {}
unsafe extern "C" fn entry_get_factory(factory_id: *const c_char) -> *const c_void {
    let id = CStr::from_ptr(factory_id).to_bytes_with_nul();
    if id == CLAP_PLUGIN_FACTORY_ID {
        &FACTORY as *const ClapPluginFactory as *const c_void
    } else {
        std::ptr::null()
    }
}

#[no_mangle]
#[allow(non_upper_case_globals)]
pub static clap_entry: ClapPluginEntry = ClapPluginEntry {
    clap_version: CLAP_VERSION,
    init: entry_init,
    deinit: entry_deinit,
    get_factory: entry_get_factory,
};
