//! The bundled algorithmic reverb, a CLAP effect in Rust superseding
//! the earlier `reverb.c` test filter. An 8-channel feedback delay
//! network (`dsp::Tank`), chosen over a 2-line plate because echo
//! density is the biggest lever against a thin sound; predelay, early
//! reflections balanced by Distance, HF+LF damping inside the loop,
//! per-line modulation against metallic ringing, Width, and an optional
//! Shimmer return (`dsp::PitchShifterUp`, +12 semitones fed back).
//!
//! Rebuild after editing:
//!   cargo build --release
//!   cp target/release/libslimphonic_reverb.so reverb.clap.tmp && mv reverb.clap.tmp reverb.clap
//!
//! Every parameter is a plain atomic read fresh each block; everything
//! is sized once in `activate()`. `ui/reverb_ui.rs` is the panel; params
//! are declared in its Space, Diffusion/Width, Modulation, Damping,
//! Output order.
//!
//! Main-thread callbacks (`state_load`, `params.*`) touch only the param
//! atomics; the DSP state is the audio thread's alone (see `PluginInstance`).

mod dsp;

use clap_abi::*;
use delay_line::DelayLine;
use dsp::{EarlyReflections, InputDiffuser, PitchShifterUp, Tank, NUM_CHANNELS};
use std::cell::UnsafeCell;
use std::ffi::{c_char, c_void, CStr};

// Parameter identity, ranges, defaults

const PREDELAY_MIN_MS: f64 = 0.0;
const PREDELAY_MAX_MS: f64 = 200.0;
const DEFAULT_PREDELAY_MS: f64 = 20.0;
const SIZE_MIN: f64 = dsp::MIN_SIZE as f64;
const SIZE_MAX: f64 = dsp::MAX_SIZE as f64;
const DEFAULT_SIZE: f64 = 1.0;
const DECAY_MIN_S: f64 = 0.2;
const DECAY_MAX_S: f64 = 30.0;
const DEFAULT_DECAY_S: f64 = 2.5;
const DEFAULT_DIFFUSION_PCT: f64 = 65.0;
const DEFAULT_HF_DAMPING_PCT: f64 = 40.0;
const DEFAULT_LF_DAMPING_PCT: f64 = 15.0;
const MOD_RATE_MIN_HZ: f64 = 0.02;
const MOD_RATE_MAX_HZ: f64 = 2.0;
const DEFAULT_MOD_RATE_HZ: f64 = 0.35;
const DEFAULT_MOD_DEPTH_PCT: f64 = 30.0;
const DEFAULT_DISTANCE_PCT: f64 = 20.0;
const DEFAULT_WIDTH_PCT: f64 = 100.0;
const DEFAULT_SHIMMER_PCT: f64 = 0.0;
const DEFAULT_MIX_PCT: f64 = 30.0;

/// Every parameter, in `clap.params` order; never reorder once shipped
/// (`clap.state` is positional).
const PARAM_PREDELAY_MS: u32 = 0;
const PARAM_SIZE: u32 = 1;
const PARAM_DECAY_S: u32 = 2;
const PARAM_DISTANCE: u32 = 3;
const PARAM_DIFFUSION: u32 = 4;
const PARAM_WIDTH: u32 = 5;
const PARAM_MOD_RATE_HZ: u32 = 6;
const PARAM_MOD_DEPTH: u32 = 7;
const PARAM_HF_DAMPING: u32 = 8;
const PARAM_LF_DAMPING: u32 = 9;
const PARAM_SHIMMER: u32 = 10;
const PARAM_MIX: u32 = 11;
const TOTAL_PARAM_COUNT: u32 = 12;

fn param_id_at_index(index: u32) -> Option<u32> {
    if index < TOTAL_PARAM_COUNT {
        Some(index)
    } else {
        None
    }
}

// Plugin state

const MAX_BLOCK_FRAMES: usize = 8192;
/// Glide time constants for the params that move a read position (a
/// jump would click); the shape controls apply at block rate.
const PREDELAY_SMOOTH_MS: f32 = 30.0;
const SIZE_SMOOTH_MS: f32 = 60.0;
const MIX_SMOOTH_MS: f32 = 10.0;

/// What both threads touch: atomics (and other `Sync` state) only.
struct Shared {
    predelay_ms: AtomicF32,
    size: AtomicF32,
    decay_s: AtomicF32,
    distance_pct: AtomicF32,
    diffusion_pct: AtomicF32,
    width_pct: AtomicF32,
    mod_rate_hz: AtomicF32,
    mod_depth_pct: AtomicF32,
    hf_damping_pct: AtomicF32,
    lf_damping_pct: AtomicF32,
    shimmer_pct: AtomicF32,
    mix_pct: AtomicF32,
}

impl Shared {
    fn apply_param_value(&self, param_id: u32, value: f64) {
        match param_id {
            PARAM_PREDELAY_MS => self.predelay_ms.set(value as f32),
            PARAM_SIZE => self.size.set(value as f32),
            PARAM_DECAY_S => self.decay_s.set(value as f32),
            PARAM_DISTANCE => self.distance_pct.set(value as f32),
            PARAM_DIFFUSION => self.diffusion_pct.set(value as f32),
            PARAM_WIDTH => self.width_pct.set(value as f32),
            PARAM_MOD_RATE_HZ => self.mod_rate_hz.set(value as f32),
            PARAM_MOD_DEPTH => self.mod_depth_pct.set(value as f32),
            PARAM_HF_DAMPING => self.hf_damping_pct.set(value as f32),
            PARAM_LF_DAMPING => self.lf_damping_pct.set(value as f32),
            PARAM_SHIMMER => self.shimmer_pct.set(value as f32),
            PARAM_MIX => self.mix_pct.set(value as f32),
            _ => {}
        }
    }

    fn param_value(&self, param_id: u32) -> Option<f64> {
        Some(match param_id {
            PARAM_PREDELAY_MS => self.predelay_ms.get() as f64,
            PARAM_SIZE => self.size.get() as f64,
            PARAM_DECAY_S => self.decay_s.get() as f64,
            PARAM_DISTANCE => self.distance_pct.get() as f64,
            PARAM_DIFFUSION => self.diffusion_pct.get() as f64,
            PARAM_WIDTH => self.width_pct.get() as f64,
            PARAM_MOD_RATE_HZ => self.mod_rate_hz.get() as f64,
            PARAM_MOD_DEPTH => self.mod_depth_pct.get() as f64,
            PARAM_HF_DAMPING => self.hf_damping_pct.get() as f64,
            PARAM_LF_DAMPING => self.lf_damping_pct.get() as f64,
            PARAM_SHIMMER => self.shimmer_pct.get() as f64,
            PARAM_MIX => self.mix_pct.get() as f64,
            _ => return None,
        })
    }
}

/// What only the audio-thread callbacks touch (see `audio_of`).
struct AudioState {
    sample_rate: f64,

    predelay_l: DelayLine,
    predelay_r: DelayLine,
    input_diffuser_l: InputDiffuser,
    input_diffuser_r: InputDiffuser,
    early_l: EarlyReflections,
    early_r: EarlyReflections,
    tank: Tank,
    pitch_shifter: PitchShifterUp,
    /// This sample's shimmer return, computed from the previous sample's
    /// tank output and injected into this sample's input: a genuine
    /// one-sample feedback loop, inaudible and standard.
    shimmer_feedback: f32,

    predelay_smoother: biquad::OnePoleSmoother,
    size_smoother: biquad::OnePoleSmoother,
    mix_smoother: biquad::OnePoleSmoother,
}

impl AudioState {
    fn activate(&mut self, shared: &Shared, sample_rate: f64) {
        self.sample_rate = sample_rate.max(1.0);
        let sr = self.sample_rate as f32;
        self.predelay_l = DelayLine::new(((PREDELAY_MAX_MS / 1000.0) as f32 * sr) as usize + 8);
        self.predelay_r = DelayLine::new(((PREDELAY_MAX_MS / 1000.0) as f32 * sr) as usize + 8);
        self.input_diffuser_l = InputDiffuser::new(sr, 67.0, 107.0);
        self.input_diffuser_r = InputDiffuser::new(sr, 73.0, 113.0);
        self.early_l = EarlyReflections::new(sr);
        self.early_r = EarlyReflections::new(sr);
        self.tank = Tank::new(sr);
        self.pitch_shifter = PitchShifterUp::new(sr);
        self.shimmer_feedback = 0.0;
        self.predelay_smoother = biquad::OnePoleSmoother::new(
            shared
                .predelay_ms
                .get()
                .clamp(PREDELAY_MIN_MS as f32, PREDELAY_MAX_MS as f32)
                * 0.001
                * sr,
            PREDELAY_SMOOTH_MS,
            sr,
        );
        self.size_smoother = biquad::OnePoleSmoother::new(
            shared.size.get().clamp(SIZE_MIN as f32, SIZE_MAX as f32),
            SIZE_SMOOTH_MS,
            sr,
        );
        self.mix_smoother = biquad::OnePoleSmoother::new(
            (shared.mix_pct.get() / 100.0).clamp(0.0, 1.0),
            MIX_SMOOTH_MS,
            sr,
        );
    }

    fn deactivate(&mut self) {
        self.predelay_l.reset();
        self.predelay_r.reset();
        self.tank.reset();
        self.early_l.reset();
        self.early_r.reset();
        self.pitch_shifter.reset();
        self.shimmer_feedback = 0.0;
    }

    /// The per-block DSP pass, a plain method so tests call it without FFI.
    fn process_block(
        &mut self,
        shared: &Shared,
        in_l: &[f32],
        in_r: &[f32],
        out_l: &mut [f32],
        out_r: &mut [f32],
    ) {
        let sr = self.sample_rate as f32;

        self.predelay_smoother.set_target(
            shared
                .predelay_ms
                .get()
                .clamp(PREDELAY_MIN_MS as f32, PREDELAY_MAX_MS as f32)
                * 0.001
                * sr,
        );
        self.size_smoother
            .set_target(shared.size.get().clamp(SIZE_MIN as f32, SIZE_MAX as f32));
        self.mix_smoother
            .set_target((shared.mix_pct.get() / 100.0).clamp(0.0, 1.0));

        let rt60 = shared
            .decay_s
            .get()
            .clamp(DECAY_MIN_S as f32, DECAY_MAX_S as f32);
        let diffusion = (shared.diffusion_pct.get() / 100.0).clamp(0.0, 1.0);
        let hf_damping = (shared.hf_damping_pct.get() / 100.0).clamp(0.0, 1.0);
        let lf_damping = (shared.lf_damping_pct.get() / 100.0).clamp(0.0, 1.0);
        let mod_rate = shared
            .mod_rate_hz
            .get()
            .clamp(MOD_RATE_MIN_HZ as f32, MOD_RATE_MAX_HZ as f32);
        let mod_depth = (shared.mod_depth_pct.get() / 100.0).clamp(0.0, 1.0);
        let distance = (shared.distance_pct.get() / 100.0).clamp(0.0, 1.0);
        let width = (shared.width_pct.get() / 100.0).clamp(0.0, 1.0);
        let shimmer_amount = (shared.shimmer_pct.get() / 100.0).clamp(0.0, 1.0);

        // Damping coefficients once per block, a shape control.
        self.tank.set_damping(hf_damping, lf_damping);
        // Distance rebalances early reflections against the tank.
        let er_gain = 1.0 - distance * 0.7;

        let n = in_l.len().min(in_r.len()).min(out_l.len()).min(out_r.len());
        for i in 0..n {
            let size = self.size_smoother.tick();
            // A floor above 0: reading a delay line before it's been written
            // that far back returns stale content, not silence.
            let predelay_samples = self.predelay_smoother.tick().max(1.0);

            let pd_l = self.predelay_l.read(predelay_samples);
            let pd_r = self.predelay_r.read(predelay_samples);
            self.predelay_l.write(in_l[i]);
            self.predelay_r.write(in_r[i]);

            let diff_l = self.input_diffuser_l.process(pd_l, diffusion);
            let diff_r = self.input_diffuser_r.process(pd_r, diffusion);

            let er_l = self.early_l.process(pd_l, size) * er_gain;
            let er_r = self.early_r.process(pd_r, size) * er_gain;

            // Shimmer: last sample's pitch-shifted output re-enters this
            // sample's input (a one-sample feedback loop, not an ordering bug).
            let net_in_l = diff_l + self.shimmer_feedback;
            let net_in_r = diff_r + self.shimmer_feedback;

            let channels = self
                .tank
                .process(net_in_l, net_in_r, size, rt60, mod_rate, mod_depth);

            // Width blends the 8-channel mono sum (0) with a decorrelated
            // even/odd split (1).
            let mono_sum: f32 = channels.iter().sum::<f32>() / NUM_CHANNELS as f32;
            let even_sum: f32 = channels.iter().step_by(2).sum::<f32>() / (NUM_CHANNELS / 2) as f32;
            let odd_sum: f32 =
                channels.iter().skip(1).step_by(2).sum::<f32>() / (NUM_CHANNELS / 2) as f32;
            let tail_l = mono_sum * (1.0 - width) + even_sum * width;
            let tail_r = mono_sum * (1.0 - width) + odd_sum * width;

            let shimmer_src = (tail_l + tail_r) * 0.5;
            self.shimmer_feedback = self.pitch_shifter.process(shimmer_src) * shimmer_amount;

            let wet_l = er_l + tail_l;
            let wet_r = er_r + tail_r;

            // `mix_law::dry_wet_gains`, the spillover blend.
            let mix = self.mix_smoother.tick();
            let (dry_gain, wet_gain) = mix_law::dry_wet_gains(mix);
            out_l[i] = in_l[i] * dry_gain + wet_l * wet_gain;
            out_r[i] = in_r[i] * dry_gain + wet_r * wet_gain;
        }
    }
}

/// The instance behind `plugin_data`, split by who may touch what. No
/// `&mut PluginInstance` is ever formed.
struct PluginInstance {
    shared: Shared,
    audio: UnsafeCell<AudioState>,
}

// SAFETY: `shared` is atomics only. `audio` is only ever dereferenced through
// `audio_of`, and only from `process` and `reset` (audio thread) or
// `activate`/`deactivate`/`destroy` (main thread, while no processing can
// happen); CLAP never runs two of those at once, so at most one
// `&mut AudioState` exists. The main-thread callbacks that may run alongside
// `process` (`params.*`, `state.*`) read and write only `shared`.
unsafe impl Sync for PluginInstance {}
unsafe impl Send for PluginInstance {}
impl PluginInstance {
    fn new() -> Self {
        // A placeholder rate — real DSP sizing happens in `activate()`,
        // once the host tells us the real one, same as `slimphonic_delay`.
        let sample_rate = 48_000.0f32;
        Self {
            shared: Shared {
                predelay_ms: AtomicF32::new(DEFAULT_PREDELAY_MS as f32),
                size: AtomicF32::new(DEFAULT_SIZE as f32),
                decay_s: AtomicF32::new(DEFAULT_DECAY_S as f32),
                distance_pct: AtomicF32::new(DEFAULT_DISTANCE_PCT as f32),
                diffusion_pct: AtomicF32::new(DEFAULT_DIFFUSION_PCT as f32),
                width_pct: AtomicF32::new(DEFAULT_WIDTH_PCT as f32),
                mod_rate_hz: AtomicF32::new(DEFAULT_MOD_RATE_HZ as f32),
                mod_depth_pct: AtomicF32::new(DEFAULT_MOD_DEPTH_PCT as f32),
                hf_damping_pct: AtomicF32::new(DEFAULT_HF_DAMPING_PCT as f32),
                lf_damping_pct: AtomicF32::new(DEFAULT_LF_DAMPING_PCT as f32),
                shimmer_pct: AtomicF32::new(DEFAULT_SHIMMER_PCT as f32),
                mix_pct: AtomicF32::new(DEFAULT_MIX_PCT as f32),
            },
            audio: UnsafeCell::new(AudioState {
                sample_rate: sample_rate as f64,
                predelay_l: DelayLine::new(
                    ((PREDELAY_MAX_MS / 1000.0) as f32 * sample_rate) as usize + 8,
                ),
                predelay_r: DelayLine::new(
                    ((PREDELAY_MAX_MS / 1000.0) as f32 * sample_rate) as usize + 8,
                ),
                input_diffuser_l: InputDiffuser::new(sample_rate, 67.0, 107.0),
                input_diffuser_r: InputDiffuser::new(sample_rate, 73.0, 113.0),
                early_l: EarlyReflections::new(sample_rate),
                early_r: EarlyReflections::new(sample_rate),
                tank: Tank::new(sample_rate),
                pitch_shifter: PitchShifterUp::new(sample_rate),
                shimmer_feedback: 0.0,
                predelay_smoother: biquad::OnePoleSmoother::new(
                    DEFAULT_PREDELAY_MS as f32 * 0.001 * sample_rate,
                    PREDELAY_SMOOTH_MS,
                    sample_rate,
                ),
                size_smoother: biquad::OnePoleSmoother::new(
                    DEFAULT_SIZE as f32,
                    SIZE_SMOOTH_MS,
                    sample_rate,
                ),
                mix_smoother: biquad::OnePoleSmoother::new(0.0, MIX_SMOOTH_MS, sample_rate),
            }),
        }
    }
}

/// Test conveniences over the split state: the tests drive the DSP
/// directly, without the C ABI.
#[cfg(test)]
impl PluginInstance {
    fn apply_param_value(&self, param_id: u32, value: f64) {
        self.shared.apply_param_value(param_id, value)
    }

    fn activate(&mut self, sample_rate: f64) {
        self.audio.get_mut().activate(&self.shared, sample_rate)
    }

    fn process_block(&mut self, in_l: &[f32], in_r: &[f32], out_l: &mut [f32], out_r: &mut [f32]) {
        self.audio
            .get_mut()
            .process_block(&self.shared, in_l, in_r, out_l, out_r)
    }
}

// clap_plugin vtable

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

unsafe extern "C" fn plugin_init(_plugin: *const ClapPlugin) -> bool {
    clap_abi::ffi_guard(false, || true)
}

unsafe extern "C" fn plugin_destroy(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        let inst = Box::from_raw((*plugin).plugin_data as *mut PluginInstance);
        drop(inst);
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
        audio_of(plugin).activate(&shared_of(plugin).shared, sample_rate);
        true
    })
}

unsafe extern "C" fn plugin_deactivate(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        audio_of(plugin).deactivate();
    })
}

unsafe extern "C" fn plugin_start_processing(_plugin: *const ClapPlugin) -> bool {
    clap_abi::ffi_guard(false, || true)
}
unsafe extern "C" fn plugin_stop_processing(_plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {})
}

unsafe extern "C" fn plugin_reset(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        audio_of(plugin).deactivate();
    })
}

unsafe extern "C" fn plugin_process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    clap_abi::guarded_process(plugin, process, || {
        const CLAP_PROCESS_CONTINUE: i32 = 1;
        let shared = &shared_of(plugin).shared;
        let inst = audio_of(plugin);
        let proc = &*process;
        let frame_count = (proc.frames_count as usize).min(MAX_BLOCK_FRAMES);

        if !proc.in_events.is_null() {
            let events = &*proc.in_events;
            let n = (events.size)(proc.in_events);
            for i in 0..n {
                let header = (events.get)(proc.in_events, i);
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

        if proc.audio_inputs_count == 0 || proc.audio_outputs_count == 0 || frame_count == 0 {
            return CLAP_PROCESS_CONTINUE;
        }
        let input = &*proc.audio_inputs;
        let output = &mut *proc.audio_outputs;
        if input.channel_count < 2
            || output.channel_count < 2
            || input.data32.is_null()
            || output.data32.is_null()
        {
            return CLAP_PROCESS_CONTINUE;
        }
        let in_l = std::slice::from_raw_parts(*input.data32, frame_count);
        let in_r = std::slice::from_raw_parts(*input.data32.add(1), frame_count);
        let out_l = std::slice::from_raw_parts_mut(*output.data32, frame_count);
        let out_r = std::slice::from_raw_parts_mut(*output.data32.add(1), frame_count);

        inst.process_block(shared, in_l, in_r, out_l, out_r);
        CLAP_PROCESS_CONTINUE
    })
}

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

// clap.audio-ports: one stereo input, one stereo output

fn write_c_string(dst: &mut [c_char], s: &str) {
    let bytes = s.as_bytes();
    let n = bytes.len().min(dst.len() - 1);
    for (i, &b) in bytes[..n].iter().enumerate() {
        dst[i] = b as c_char;
    }
    dst[n] = 0;
}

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
        if index != 0 || info.is_null() {
            return false;
        }
        let info = &mut *info;
        info.id = 0;
        write_c_string(&mut info.name, if is_input { "Input" } else { "Output" });
        info.flags = CLAP_AUDIO_PORT_IS_MAIN;
        info.channel_count = 2;
        info.port_type = c"stereo".as_ptr();
        info.in_place_pair = 0;
        true
    })
}

static AUDIO_PORTS_EXT: ClapPluginAudioPorts = ClapPluginAudioPorts {
    count: audio_ports_count,
    get: audio_ports_get,
};

// clap.params

unsafe extern "C" fn params_count(_plugin: *const ClapPlugin) -> u32 {
    clap_abi::ffi_guard(0, || TOTAL_PARAM_COUNT)
}

unsafe extern "C" fn params_get_info(
    _plugin: *const ClapPlugin,
    index: u32,
    info: *mut ClapParamInfo,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let Some(id) = param_id_at_index(index) else {
            return false;
        };
        if info.is_null() {
            return false;
        }
        let info = &mut *info;
        info.id = id;
        info.cookie = std::ptr::null_mut();

        match id {
            PARAM_PREDELAY_MS => {
                write_c_string(&mut info.name, "Predelay");
                write_c_string(&mut info.module, "Space");
                info.flags = CLAP_PARAM_IS_AUTOMATABLE;
                info.min_value = PREDELAY_MIN_MS;
                info.max_value = PREDELAY_MAX_MS;
                info.default_value = DEFAULT_PREDELAY_MS;
            }
            PARAM_SIZE => {
                write_c_string(&mut info.name, "Size");
                write_c_string(&mut info.module, "Space");
                info.flags = CLAP_PARAM_IS_AUTOMATABLE;
                info.min_value = SIZE_MIN;
                info.max_value = SIZE_MAX;
                info.default_value = DEFAULT_SIZE;
            }
            PARAM_DECAY_S => {
                write_c_string(&mut info.name, "Decay");
                write_c_string(&mut info.module, "Space");
                info.flags = CLAP_PARAM_IS_AUTOMATABLE;
                info.min_value = DECAY_MIN_S;
                info.max_value = DECAY_MAX_S;
                info.default_value = DEFAULT_DECAY_S;
            }
            PARAM_DISTANCE => {
                write_c_string(&mut info.name, "Distance");
                write_c_string(&mut info.module, "Space");
                info.flags = CLAP_PARAM_IS_AUTOMATABLE;
                info.min_value = 0.0;
                info.max_value = 100.0;
                info.default_value = DEFAULT_DISTANCE_PCT;
            }
            PARAM_DIFFUSION => {
                write_c_string(&mut info.name, "Diffusion");
                write_c_string(&mut info.module, "Diffusion");
                info.flags = CLAP_PARAM_IS_AUTOMATABLE;
                info.min_value = 0.0;
                info.max_value = 100.0;
                info.default_value = DEFAULT_DIFFUSION_PCT;
            }
            PARAM_WIDTH => {
                write_c_string(&mut info.name, "Width");
                write_c_string(&mut info.module, "Diffusion");
                info.flags = CLAP_PARAM_IS_AUTOMATABLE;
                info.min_value = 0.0;
                info.max_value = 100.0;
                info.default_value = DEFAULT_WIDTH_PCT;
            }
            PARAM_MOD_RATE_HZ => {
                write_c_string(&mut info.name, "Mod Rate");
                write_c_string(&mut info.module, "Modulation");
                info.flags = CLAP_PARAM_IS_AUTOMATABLE;
                info.min_value = MOD_RATE_MIN_HZ;
                info.max_value = MOD_RATE_MAX_HZ;
                info.default_value = DEFAULT_MOD_RATE_HZ;
            }
            PARAM_MOD_DEPTH => {
                write_c_string(&mut info.name, "Mod Depth");
                write_c_string(&mut info.module, "Modulation");
                info.flags = CLAP_PARAM_IS_AUTOMATABLE;
                info.min_value = 0.0;
                info.max_value = 100.0;
                info.default_value = DEFAULT_MOD_DEPTH_PCT;
            }
            PARAM_HF_DAMPING => {
                write_c_string(&mut info.name, "HF Damping");
                write_c_string(&mut info.module, "Damping");
                info.flags = CLAP_PARAM_IS_AUTOMATABLE;
                info.min_value = 0.0;
                info.max_value = 100.0;
                info.default_value = DEFAULT_HF_DAMPING_PCT;
            }
            PARAM_LF_DAMPING => {
                write_c_string(&mut info.name, "LF Damping");
                write_c_string(&mut info.module, "Damping");
                info.flags = CLAP_PARAM_IS_AUTOMATABLE;
                info.min_value = 0.0;
                info.max_value = 100.0;
                info.default_value = DEFAULT_LF_DAMPING_PCT;
            }
            PARAM_SHIMMER => {
                write_c_string(&mut info.name, "Shimmer");
                write_c_string(&mut info.module, "Output");
                info.flags = CLAP_PARAM_IS_AUTOMATABLE;
                info.min_value = 0.0;
                info.max_value = 100.0;
                info.default_value = DEFAULT_SHIMMER_PCT;
            }
            PARAM_MIX => {
                write_c_string(&mut info.name, "Mix");
                write_c_string(&mut info.module, "Output");
                info.flags = CLAP_PARAM_IS_AUTOMATABLE;
                info.min_value = 0.0;
                info.max_value = 100.0;
                info.default_value = DEFAULT_MIX_PCT;
            }
            _ => return false,
        }
        true
    })
}

unsafe extern "C" fn params_get_value(
    plugin: *const ClapPlugin,
    param_id: u32,
    out_value: *mut f64,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let inst = &shared_of(plugin).shared;
        match inst.param_value(param_id) {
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
            PARAM_PREDELAY_MS => format!("{value:.0} ms"),
            PARAM_SIZE => format!("{:.0}%", value * 100.0),
            PARAM_DECAY_S => format!("{value:.1} s"),
            PARAM_DISTANCE | PARAM_DIFFUSION | PARAM_WIDTH | PARAM_MOD_DEPTH | PARAM_HF_DAMPING
            | PARAM_LF_DAMPING | PARAM_SHIMMER | PARAM_MIX => format!("{value:.0}%"),
            PARAM_MOD_RATE_HZ => format!("{value:.2} Hz"),
            _ => return false,
        };
        let out = std::slice::from_raw_parts_mut(out_buf as *mut u8, out_size as usize);
        let bytes = text.as_bytes();
        let n = bytes.len().min(out.len().saturating_sub(1));
        out[..n].copy_from_slice(&bytes[..n]);
        if n < out.len() {
            out[n] = 0;
        }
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

// clap.state: the same fixed-layout format as the Delay

const STATE_MAGIC: u32 = 0x5350_5256; // "SPRV"
const STATE_VERSION: u32 = 1;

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
        for index in 0..TOTAL_PARAM_COUNT {
            let id = param_id_at_index(index).unwrap();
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
        let inst = &shared_of(plugin).shared;
        let mut header = [0u8; 8];
        if !stream_read_exact(stream, &mut header) {
            return false;
        }
        let magic = u32::from_le_bytes(header[0..4].try_into().unwrap());
        let version = u32::from_le_bytes(header[4..8].try_into().unwrap());
        if magic != STATE_MAGIC || version != STATE_VERSION {
            return false;
        }
        for index in 0..TOTAL_PARAM_COUNT {
            let mut buf = [0u8; 8];
            if !stream_read_exact(stream, &mut buf) {
                return false;
            }
            let value = f64::from_le_bytes(buf);
            let id = param_id_at_index(index).unwrap();
            inst.apply_param_value(id, value);
        }
        true
    })
}

static STATE_EXT: ClapPluginState = ClapPluginState {
    save: state_save,
    load: state_load,
};

// Descriptor, factory, entry point

const PLUGIN_ID: &CStr = c"com.slimphonic.reverb";
const PLUGIN_NAME: &CStr = c"Slim Reverb";
const PLUGIN_VENDOR: &CStr = c"Slimphonic";
const PLUGIN_VERSION: &CStr = c"0.1.0";
const PLUGIN_DESCRIPTION: &CStr = c"An 8-channel feedback delay network reverb with early reflections, frequency-dependent damping, and shimmer";
const FEATURE_AUDIO_EFFECT: &CStr = c"audio-effect";
const FEATURE_REVERB: &CStr = c"reverb";

fn descriptor() -> ClapPluginDescriptor {
    let features: &'static [*const c_char] = Box::leak(
        vec![
            FEATURE_AUDIO_EFFECT.as_ptr(),
            FEATURE_REVERB.as_ptr(),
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
    _host: *const ClapHost,
    plugin_id: *const c_char,
) -> *const ClapPlugin {
    clap_abi::ffi_guard(std::ptr::null(), || {
        let Ok(id) = CStr::from_ptr(plugin_id).to_str() else {
            return std::ptr::null();
        };
        if id != PLUGIN_ID.to_str().unwrap() {
            return std::ptr::null();
        }
        let instance = Box::new(PluginInstance::new());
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

/// The one symbol a CLAP host looks for by name (`b"clap_entry\0"`) in a
/// `.clap` file — a `static`, not a function, per the CLAP spec.
#[no_mangle]
#[allow(non_upper_case_globals)] // the CLAP spec's own required symbol name
static clap_entry: ClapPluginEntry = ClapPluginEntry {
    clap_version: CLAP_VERSION,
    init: entry_init,
    deinit: entry_deinit,
    get_factory: entry_get_factory,
};

// Plugin-level behavior tests

#[cfg(test)]
mod tests {
    use super::*;

    fn instance_at(sample_rate: f64) -> PluginInstance {
        let mut inst = PluginInstance::new();
        inst.activate(sample_rate);
        inst
    }

    fn instance_with_params(sample_rate: f64, params: &[(u32, f64)]) -> PluginInstance {
        let mut inst = PluginInstance::new();
        for &(id, value) in params {
            inst.apply_param_value(id, value);
        }
        inst.activate(sample_rate);
        inst
    }

    #[test]
    fn zero_mix_leaves_the_signal_unchanged() {
        let mut inst = instance_at(48_000.0);
        inst.apply_param_value(PARAM_MIX, 0.0);
        let warm_up = vec![0.0f32; 4096];
        let mut scratch_l = vec![0.0f32; 4096];
        let mut scratch_r = vec![0.0f32; 4096];
        inst.process_block(&warm_up, &warm_up, &mut scratch_l, &mut scratch_r);

        let in_block: Vec<f32> = (0..512).map(|i| (i as f32 * 0.1).sin() * 0.5).collect();
        let mut out_l = vec![0.0f32; 512];
        let mut out_r = vec![0.0f32; 512];
        inst.process_block(&in_block, &in_block, &mut out_l, &mut out_r);
        for i in 0..512 {
            assert!(
                (out_l[i] - in_block[i]).abs() < 1e-4,
                "at 0% mix the output should equal the dry input, sample {i}: {} vs {}",
                out_l[i],
                in_block[i]
            );
        }
    }

    #[test]
    fn an_impulse_produces_a_decaying_tail_consistent_with_its_own_decay_setting() {
        // Diffusion at 0% and early reflections left out: the ER taps are
        // sharp spikes, and comparing the first 50ms against 300ms mostly
        // measured them. Two later windows isolate the tank's decay.
        let mut inst = instance_with_params(
            48_000.0,
            &[
                (PARAM_MIX, 100.0),
                (PARAM_PREDELAY_MS, 0.0),
                (PARAM_DECAY_S, 1.5),
                (PARAM_DIFFUSION, 0.0),
            ],
        );
        let mut in_block = vec![0.0f32; 48_000];
        in_block[0] = 1.0;
        let mut out_l = vec![0.0f32; 48_000];
        let mut out_r = vec![0.0f32; 48_000];
        inst.process_block(&in_block, &in_block, &mut out_l, &mut out_r);

        for (i, s) in out_l.iter().enumerate() {
            assert!(s.is_finite(), "reverb output went non-finite at sample {i}");
        }
        let mid_energy: f32 = out_l[14400..19200].iter().map(|s| s * s).sum(); // 300-400ms
        let late_energy: f32 = out_l[43200..48000].iter().map(|s| s * s).sum(); // 900ms-1s
        assert!(
            mid_energy > 1e-6,
            "expected the tank to still carry meaningful energy at 300-400ms, got {mid_energy}"
        );
        // At RT60=1.5s, 950ms is ~-38dB vs 350ms at ~-14dB, so late/mid is
        // at least an order of magnitude down.
        assert!(late_energy < mid_energy * 0.1, "expected the tail to have decayed substantially by 900ms-1s given a 1.5s Decay setting: mid={mid_energy} late={late_energy}");
    }

    #[test]
    fn mix_at_50_percent_holds_both_dry_and_wet_near_full_strength() {
        // Same law, same reasoning as `slimphonic_delay`'s own identical
        // test — see `mix_law`'s own doc comment.
        let peak_at = |mix: f64| {
            let mut inst = instance_with_params(
                48_000.0,
                &[
                    (PARAM_MIX, mix),
                    (PARAM_PREDELAY_MS, 0.0),
                    (PARAM_DIFFUSION, 0.0),
                    (PARAM_DECAY_S, 0.3),
                ],
            );
            let mut in_block = vec![0.0f32; 4096];
            in_block[0] = 1.0;
            let mut out_l = vec![0.0f32; 4096];
            let mut out_r = vec![0.0f32; 4096];
            inst.process_block(&in_block, &in_block, &mut out_l, &mut out_r);
            let dry_peak = out_l[..2]
                .iter()
                .cloned()
                .fold(0.0f32, |m, s| m.max(s.abs()));
            let wet_peak = out_l[2..4096]
                .iter()
                .cloned()
                .fold(0.0f32, |m, s| m.max(s.abs()));
            (dry_peak, wet_peak)
        };
        let (dry_at_0, _) = peak_at(0.0);
        let (dry_at_50, wet_at_50) = peak_at(50.0);
        let (_, wet_at_100) = peak_at(100.0);
        assert!(
            (dry_at_50 - dry_at_0).abs() < 0.02,
            "dry at 50% ({dry_at_50}) should match dry at 0% ({dry_at_0})"
        );
        assert!(
            (wet_at_50 - wet_at_100).abs() < 0.05,
            "wet at 50% ({wet_at_50}) should match wet at 100% ({wet_at_100})"
        );
        assert!(dry_at_50 > 0.5 && wet_at_50 > 0.05, "expected both dry and wet clearly audible at 50% mix, got dry={dry_at_50} wet={wet_at_50}");
    }

    #[test]
    fn predelay_pushes_the_wet_onset_later() {
        let peak_index_at = |predelay_ms: f64| {
            let mut inst = instance_with_params(
                48_000.0,
                &[
                    (PARAM_MIX, 100.0),
                    (PARAM_PREDELAY_MS, predelay_ms),
                    (PARAM_DIFFUSION, 0.0),
                    (PARAM_DECAY_S, 3.0),
                ],
            );
            let mut in_block = vec![0.0f32; 8192];
            in_block[0] = 1.0;
            let mut out_l = vec![0.0f32; 8192];
            let mut out_r = vec![0.0f32; 8192];
            inst.process_block(&in_block, &in_block, &mut out_l, &mut out_r);
            out_l
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
                .map(|(i, _)| i)
                .unwrap()
        };
        let onset_short = peak_index_at(0.0);
        let onset_long = peak_index_at(100.0);
        assert!(onset_long > onset_short + 2000, "100ms more predelay should push the wet onset noticeably later, got {onset_short} vs {onset_long}");
    }

    #[test]
    fn width_zero_produces_an_identical_left_and_right_tail() {
        let mut inst = instance_with_params(
            48_000.0,
            &[
                (PARAM_MIX, 100.0),
                (PARAM_WIDTH, 0.0),
                (PARAM_PREDELAY_MS, 0.0),
                (PARAM_DECAY_S, 2.0),
            ],
        );
        let mut in_block = vec![0.0f32; 4096];
        in_block[0] = 1.0;
        let mut out_l = vec![0.0f32; 4096];
        let mut out_r = vec![0.0f32; 4096];
        inst.process_block(&in_block, &in_block, &mut out_l, &mut out_r);
        for i in 200..4096 {
            assert!((out_l[i] - out_r[i]).abs() < 1e-4, "width=0 should collapse L/R to an identical mono sum, diverged at sample {i}: {} vs {}", out_l[i], out_r[i]);
        }
    }

    #[test]
    fn width_one_produces_a_decorrelated_left_and_right_tail() {
        let mut inst = instance_with_params(
            48_000.0,
            &[
                (PARAM_MIX, 100.0),
                (PARAM_WIDTH, 100.0),
                (PARAM_PREDELAY_MS, 0.0),
                (PARAM_DECAY_S, 2.0),
            ],
        );
        let mut in_block = vec![0.0f32; 4096];
        in_block[0] = 1.0;
        let mut out_l = vec![0.0f32; 4096];
        let mut out_r = vec![0.0f32; 4096];
        inst.process_block(&in_block, &in_block, &mut out_l, &mut out_r);
        let mut saw_a_difference = false;
        for i in 200..4096 {
            if (out_l[i] - out_r[i]).abs() > 1e-3 {
                saw_a_difference = true;
                break;
            }
        }
        assert!(saw_a_difference, "width=100% should produce a genuinely decorrelated L/R tail, but they matched throughout");
    }

    #[test]
    fn shimmer_at_full_amount_stays_bounded_over_a_long_run() {
        let mut inst = instance_with_params(
            48_000.0,
            &[
                (PARAM_MIX, 100.0),
                (PARAM_SHIMMER, 100.0),
                (PARAM_DECAY_S, 4.0),
                (PARAM_PREDELAY_MS, 0.0),
            ],
        );
        let mut in_block = vec![0.0f32; 8192];
        in_block[0] = 1.0;
        let mut out_l = vec![0.0f32; 8192];
        let mut out_r = vec![0.0f32; 8192];
        let mut peak = 0.0f32;
        for block in 0..12 {
            inst.process_block(&in_block, &in_block, &mut out_l, &mut out_r);
            if block == 0 {
                in_block.iter_mut().for_each(|s| *s = 0.0);
            }
            for &s in out_l.iter().chain(out_r.iter()) {
                assert!(
                    s.is_finite(),
                    "shimmer feedback loop produced a non-finite sample"
                );
                peak = peak.max(s.abs());
            }
        }
        assert!(
            peak < 4.0,
            "shimmer feedback loop (100% amount) should stay bounded over ~1s, peak was {peak}"
        );
    }

    #[test]
    fn hf_and_lf_damping_shorten_decay_relative_to_no_damping() {
        // A coarse end-to-end check: heavy damping carries less late-tail
        // energy than none.
        let late_energy = |hf: f64, lf: f64| {
            let mut inst = instance_with_params(
                48_000.0,
                &[
                    (PARAM_MIX, 100.0),
                    (PARAM_DECAY_S, 2.0),
                    (PARAM_PREDELAY_MS, 0.0),
                    (PARAM_HF_DAMPING, hf),
                    (PARAM_LF_DAMPING, lf),
                ],
            );
            let mut in_block = vec![0.0f32; 48_000];
            in_block[0] = 1.0;
            let mut out_l = vec![0.0f32; 48_000];
            let mut out_r = vec![0.0f32; 48_000];
            inst.process_block(&in_block, &in_block, &mut out_l, &mut out_r);
            out_l[38400..48000].iter().map(|s| s * s).sum::<f32>() // 800ms-1s
        };
        let undamped = late_energy(0.0, 0.0);
        let damped = late_energy(90.0, 90.0);
        assert!(damped < undamped, "heavy HF+LF damping should leave less late-tail energy than no damping at all: damped={damped} undamped={undamped}");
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
