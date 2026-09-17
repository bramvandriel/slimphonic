//! Slimphony's own algorithmic reverb — a real CLAP plugin, hosted the
//! same way the bundled Delay/Parametric EQ are, superseding this
//! directory's earlier `reverb.c` (a small hand-rolled Schroeder comb/
//! allpass reverb explicitly written as this DAW's own "LADSPA test
//! filter," never meant to be the final bundled reverb — see that
//! file's own now-removed header comment). Authored in Rust for the
//! same reason `slimphony_delay`/`slimphony_parametric_eq` are: direct
//! access to `crates/biquad`'s already-tested filter math instead of
//! re-deriving it by hand in C a second time.
//!
//! Rebuild after editing:
//!   cargo build --release
//!   cp target/release/libslimphony_reverb.so reverb.clap
//!
//! Design, researched before building (see `plans/K.Reverb.md` for the
//! full research pass — why cheap/stock reverbs read as "thin," what
//! FabFilter Pro-R/Valhalla/Soundtoys Little Plate/Eventide Blackhole/
//! Bricasti each do differently, and the feature menu the user picked
//! from): an 8-channel feedback delay network (`dsp::Tank`) — chosen
//! over a 2-line Dattorro-style plate specifically because echo
//! *density* (how fast a tail stops sounding like discrete repeats and
//! starts sounding like a smooth wash) is the single biggest lever
//! against a thin/cheap result, and more channels reach that density
//! faster. Predelay, a small early-reflection tap cluster balanced
//! against the tank by Distance, HF+LF damping shelves *inside* the
//! feedback loop (not just an output EQ — this is what makes damping
//! change the tail's own character over time, not just its final
//! tone), per-line delay modulation (the standard fix for metallic
//! ringing — see `plans/K.Reverb.md` section 1), a Width control
//! blending the tank's own 8 channels down to mono or full stereo
//! decorrelation, and an optional Shimmer return path (a real-time
//! delay-line pitch shifter, `dsp::PitchShifterUp`, feeding a +12-
//! semitone-shifted copy of the tail back into the tank's own input —
//! the classic Eno/Lanois technique).
//!
//! Real-time safety in `process()`: same pattern as `slimphony_delay` —
//! every parameter is a plain atomic (`AtomicF32`), read fresh each
//! block on the audio thread; no locks, no allocation on that path (the
//! tank/diffusers/pitch-shifter are all sized once in `activate()`,
//! which the CLAP spec runs on the main thread).
//!
//! Panel layout: `ui/reverb_ui.rs` is this plugin's own dedicated panel
//! (not the generic slider fallback) — see that file's own doc comment.
//! Params below are still declared in the same left-to-right/top-to-
//! bottom signal-flow order that panel reads in (Space -> Diffusion/
//! Width -> Modulation -> Damping -> Output), matching `slimphony_
//! delay`'s own convention, so a host with no dedicated panel (a
//! grouped/hierarchical generic param tree) still reads sensibly.

mod dsp;

use clap_abi::*;
use delay_line::DelayLine;
use dsp::{EarlyReflections, InputDiffuser, PitchShifterUp, Tank, NUM_CHANNELS};
use std::ffi::{c_char, c_void, CStr};

// ============================================================
// Parameter identity, ranges, defaults
// ============================================================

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

/// Every parameter this plugin exposes, in the exact order `clap.
/// params` iterates them — see this crate's own top-of-file doc comment
/// for why that order is deliberately grouped (Space, Diffusion/Width,
/// Modulation, Damping, Output). Never reorder once shipped (`clap.
/// state`'s own flat save format is positional).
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

// ============================================================
// Plugin state
// ============================================================

const MAX_BLOCK_FRAMES: usize = 8192;
/// Time constants for the per-sample glides on the few params whose
/// value directly moves a read position (a sudden jump would click) —
/// see `biquad::OnePoleSmoother`'s own doc comment. Diffusion/Damping/
/// Modulation/Distance/Width/Shimmer are all "shape" controls applied
/// at block rate instead, same split `slimphony_delay` uses for its own
/// Low Cut/High Cut/Drive/Diffusion vs. Time/Feedback/Mix.
const PREDELAY_SMOOTH_MS: f32 = 30.0;
const SIZE_SMOOTH_MS: f32 = 60.0;
const MIX_SMOOTH_MS: f32 = 10.0;

struct PluginInstance {
    sample_rate: f64,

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

    predelay_l: DelayLine,
    predelay_r: DelayLine,
    input_diffuser_l: InputDiffuser,
    input_diffuser_r: InputDiffuser,
    early_l: EarlyReflections,
    early_r: EarlyReflections,
    tank: Tank,
    pitch_shifter: PitchShifterUp,
    /// This sample's own shimmer return, computed from the *previous*
    /// sample's tank output and injected into *this* sample's tank
    /// input — a genuine one-sample feedback loop (Shimmer needs to
    /// feed its own pitch-shifted output back into the tank, so reading
    /// "this sample's tank output" to compute "this sample's tank
    /// input" isn't available; one sample of latency on the shimmer
    /// return specifically is inaudible and standard for this
    /// technique).
    shimmer_feedback: f32,

    predelay_smoother: biquad::OnePoleSmoother,
    size_smoother: biquad::OnePoleSmoother,
    mix_smoother: biquad::OnePoleSmoother,
}

impl PluginInstance {
    fn new() -> Self {
        // A placeholder rate — real DSP sizing happens in `activate()`,
        // once the host tells us the real one, same as `slimphony_delay`.
        let sample_rate = 48_000.0f32;
        Self {
            sample_rate: sample_rate as f64,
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
        }
    }

    fn activate(&mut self, sample_rate: f64) {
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
            self.predelay_ms
                .get()
                .clamp(PREDELAY_MIN_MS as f32, PREDELAY_MAX_MS as f32)
                * 0.001
                * sr,
            PREDELAY_SMOOTH_MS,
            sr,
        );
        self.size_smoother = biquad::OnePoleSmoother::new(
            self.size.get().clamp(SIZE_MIN as f32, SIZE_MAX as f32),
            SIZE_SMOOTH_MS,
            sr,
        );
        self.mix_smoother = biquad::OnePoleSmoother::new(
            (self.mix_pct.get() / 100.0).clamp(0.0, 1.0),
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

    /// The full per-block DSP pass — see `slimphony_delay::PluginInstance::
    /// process_block`'s own doc comment for why this is a plain method
    /// (test-callable without any CLAP FFI plumbing).
    fn process_block(&mut self, in_l: &[f32], in_r: &[f32], out_l: &mut [f32], out_r: &mut [f32]) {
        let sr = self.sample_rate as f32;

        self.predelay_smoother.set_target(
            self.predelay_ms
                .get()
                .clamp(PREDELAY_MIN_MS as f32, PREDELAY_MAX_MS as f32)
                * 0.001
                * sr,
        );
        self.size_smoother
            .set_target(self.size.get().clamp(SIZE_MIN as f32, SIZE_MAX as f32));
        self.mix_smoother
            .set_target((self.mix_pct.get() / 100.0).clamp(0.0, 1.0));

        let rt60 = self
            .decay_s
            .get()
            .clamp(DECAY_MIN_S as f32, DECAY_MAX_S as f32);
        let diffusion = (self.diffusion_pct.get() / 100.0).clamp(0.0, 1.0);
        let hf_damping = (self.hf_damping_pct.get() / 100.0).clamp(0.0, 1.0);
        let lf_damping = (self.lf_damping_pct.get() / 100.0).clamp(0.0, 1.0);
        let mod_rate = self
            .mod_rate_hz
            .get()
            .clamp(MOD_RATE_MIN_HZ as f32, MOD_RATE_MAX_HZ as f32);
        let mod_depth = (self.mod_depth_pct.get() / 100.0).clamp(0.0, 1.0);
        let distance = (self.distance_pct.get() / 100.0).clamp(0.0, 1.0);
        let width = (self.width_pct.get() / 100.0).clamp(0.0, 1.0);
        let shimmer_amount = (self.shimmer_pct.get() / 100.0).clamp(0.0, 1.0);

        // Damping coefficients recomputed once per block (not per-
        // sample) — a "shape the tail" tone control, same reasoning
        // `slimphony_delay`'s own Low Cut/High Cut gets.
        self.tank.set_damping(hf_damping, lf_damping);
        // Distance rebalances early reflections against the tank
        // (Pro-R's own "make a sound feel closer or further away" —
        // see `plans/K.Reverb.md` section 3) rather than changing the
        // tank itself.
        let er_gain = 1.0 - distance * 0.7;

        let n = in_l.len().min(in_r.len()).min(out_l.len()).min(out_r.len());
        for i in 0..n {
            let size = self.size_smoother.tick();
            // A minimum floor well above 0 — see `dsp::DelayLine::read`'s
            // own doc comment: reading a delay line before it has ever
            // been written that far back returns stale wrapped-around
            // content, not silence, so 0ms predelay still needs a tiny
            // nonzero floor to stay a legitimate "almost no predelay"
            // rather than a garbage read.
            let predelay_samples = self.predelay_smoother.tick().max(1.0);

            let pd_l = self.predelay_l.read(predelay_samples);
            let pd_r = self.predelay_r.read(predelay_samples);
            self.predelay_l.write(in_l[i]);
            self.predelay_r.write(in_r[i]);

            let diff_l = self.input_diffuser_l.process(pd_l, diffusion);
            let diff_r = self.input_diffuser_r.process(pd_r, diffusion);

            let er_l = self.early_l.process(pd_l, size) * er_gain;
            let er_r = self.early_r.process(pd_r, size) * er_gain;

            // Shimmer: last sample's pitch-shifted tank output re-
            // enters the tank's own input this sample — see
            // `PluginInstance::shimmer_feedback`'s own doc comment for
            // why this is a genuine (one-sample) feedback loop, not an
            // ordering bug.
            let net_in_l = diff_l + self.shimmer_feedback;
            let net_in_r = diff_r + self.shimmer_feedback;

            let channels = self
                .tank
                .process(net_in_l, net_in_r, size, rt60, mod_rate, mod_depth);

            // Width: blends between the tank's own full 8-channel mono
            // sum (width=0) and a fully decorrelated split (even
            // channels -> L, odd -> R, width=1) — see `plans/K.Reverb.md`
            // section 2's own "width/decorrelation" step.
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

            // `mix_law::dry_wet_gains` — same "spillover" blend law
            // `slimphony_delay` uses for its own Mix knob; see that
            // crate's own doc comment for why a plain crossfade would
            // dip both signals at the 50% midpoint.
            let mix = self.mix_smoother.tick();
            let (dry_gain, wet_gain) = mix_law::dry_wet_gains(mix);
            out_l[i] = in_l[i] * dry_gain + wet_l * wet_gain;
            out_r[i] = in_r[i] * dry_gain + wet_r * wet_gain;
        }
    }
}

// ============================================================
// clap_plugin vtable
// ============================================================

unsafe fn instance_of<'a>(plugin: *const ClapPlugin) -> &'a mut PluginInstance {
    &mut *((*plugin).plugin_data as *mut PluginInstance)
}

unsafe extern "C" fn plugin_init(_plugin: *const ClapPlugin) -> bool {
    true
}

unsafe extern "C" fn plugin_destroy(plugin: *const ClapPlugin) {
    let inst = Box::from_raw((*plugin).plugin_data as *mut PluginInstance);
    drop(inst);
    drop(Box::from_raw(plugin as *mut ClapPlugin));
}

unsafe extern "C" fn plugin_activate(
    plugin: *const ClapPlugin,
    sample_rate: f64,
    _min_frames: u32,
    _max_frames: u32,
) -> bool {
    instance_of(plugin).activate(sample_rate);
    true
}

unsafe extern "C" fn plugin_deactivate(plugin: *const ClapPlugin) {
    instance_of(plugin).deactivate();
}

unsafe extern "C" fn plugin_start_processing(_plugin: *const ClapPlugin) -> bool {
    true
}
unsafe extern "C" fn plugin_stop_processing(_plugin: *const ClapPlugin) {}

unsafe extern "C" fn plugin_reset(plugin: *const ClapPlugin) {
    instance_of(plugin).deactivate();
}

unsafe extern "C" fn plugin_process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    const CLAP_PROCESS_CONTINUE: i32 = 1;
    let inst = instance_of(plugin);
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
            inst.apply_param_value(ev.param_id, ev.value);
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

    inst.process_block(in_l, in_r, out_l, out_r);
    CLAP_PROCESS_CONTINUE
}

unsafe extern "C" fn plugin_get_extension(
    _plugin: *const ClapPlugin,
    id: *const c_char,
) -> *const c_void {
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
}

unsafe extern "C" fn plugin_on_main_thread(_plugin: *const ClapPlugin) {}

// ============================================================
// clap.audio-ports — one stereo input, one stereo output
// ============================================================

fn write_c_string(dst: &mut [c_char], s: &str) {
    let bytes = s.as_bytes();
    let n = bytes.len().min(dst.len() - 1);
    for (i, &b) in bytes[..n].iter().enumerate() {
        dst[i] = b as c_char;
    }
    dst[n] = 0;
}

unsafe extern "C" fn audio_ports_count(_plugin: *const ClapPlugin, _is_input: bool) -> u32 {
    1
}

unsafe extern "C" fn audio_ports_get(
    _plugin: *const ClapPlugin,
    index: u32,
    is_input: bool,
    info: *mut ClapAudioPortInfo,
) -> bool {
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
}

static AUDIO_PORTS_EXT: ClapPluginAudioPorts = ClapPluginAudioPorts {
    count: audio_ports_count,
    get: audio_ports_get,
};

// ============================================================
// clap.params
// ============================================================

unsafe extern "C" fn params_count(_plugin: *const ClapPlugin) -> u32 {
    TOTAL_PARAM_COUNT
}

unsafe extern "C" fn params_get_info(
    _plugin: *const ClapPlugin,
    index: u32,
    info: *mut ClapParamInfo,
) -> bool {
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
}

unsafe extern "C" fn params_get_value(
    plugin: *const ClapPlugin,
    param_id: u32,
    out_value: *mut f64,
) -> bool {
    let inst = instance_of(plugin);
    match inst.param_value(param_id) {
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
// clap.state — same small fixed-layout binary format as `slimphony_
// delay`'s own `state_save`/`state_load`.
// ============================================================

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
    let inst = instance_of(plugin);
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
}

unsafe extern "C" fn state_load(plugin: *const ClapPlugin, stream: *const ClapIStream) -> bool {
    let inst = instance_of(plugin);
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
}

static STATE_EXT: ClapPluginState = ClapPluginState {
    save: state_save,
    load: state_load,
};

// ============================================================
// Descriptor, factory, entry point
// ============================================================

const PLUGIN_ID: &CStr = c"com.slimphony.reverb";
const PLUGIN_NAME: &CStr = c"Slimphony Reverb";
const PLUGIN_VENDOR: &CStr = c"Slimphony";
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
    _host: *const ClapHost,
    plugin_id: *const c_char,
) -> *const ClapPlugin {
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

// ============================================================
// Plugin-level behavior tests
// ============================================================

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
        // Diffusion at 0% and Distance/early-reflections left out of
        // the energy comparison below on purpose: the early-reflection
        // cluster's own taps are sharp, near-instantaneous spikes (a
        // genuinely different signal shape from the tank's own smooth,
        // spread-out diffuse tail), so comparing "energy in the first
        // 50ms" against "energy at 300ms" — an earlier version of this
        // test did — mostly measured the size of those spikes, not
        // whether the tank itself was building density. Comparing two
        // *later* windows (both well past the early-reflection cluster
        // and past the tank's own ~50ms fill-up time, see `dsp::tests::
        // tank_builds_dense_echoes_quickly_from_a_single_impulse`)
        // against each other isolates the tank's own decay instead.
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
        // At RT60=1.5s, 950ms is ~63% of the way to -60dB (~-38dB, an
        // amplitude ratio of ~0.0126, energy ratio ~1.6e-4) versus 350ms
        // (~23% of the way, ~-14dB, energy ratio ~0.04) — so late/mid
        // should be at least an order of magnitude down, comfortably
        // clear of any measurement noise.
        assert!(late_energy < mid_energy * 0.1, "expected the tail to have decayed substantially by 900ms-1s given a 1.5s Decay setting: mid={mid_energy} late={late_energy}");
    }

    #[test]
    fn mix_at_50_percent_holds_both_dry_and_wet_near_full_strength() {
        // Same law, same reasoning as `slimphony_delay`'s own identical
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
        // A coarse end-to-end sanity check on top of `dsp`'s own more
        // precise `decay_time_at_freq` unit tests: with heavy damping,
        // a mid-length tail should carry visibly less late-tail energy
        // than the same setup with no damping at all.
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
