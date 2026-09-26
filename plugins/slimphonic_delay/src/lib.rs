//! The bundled stereo delay, a CLAP effect in Rust built on
//! `crates/biquad`/`delay_line`/`mix_law`. Raw ABI structs come from
//! `crates/clap_abi`; the binary is committed.
//!
//! Rebuild after editing:
//!   cargo build --release
//!   cp target/release/libslimphonic_delay.so delay.clap.tmp && mv delay.clap.tmp delay.clap
//!
//! Free-ms or tempo-synced time per channel, independent feedback,
//! Ping-Pong, low/high cut on the repeats, feedback saturation
//! (`dsp::soft_clip`), tape-style modulation (`dsp::Lfo`, channels 90°
//! apart) and Diffusion (`dsp::Diffuser`). Ducking, Freeze and Reverse
//! were scoped out. Every parameter is a plain atomic read fresh each
//! block; the delay lines are sized once in `activate()`. Params are
//! declared in Time, Feedback, Filter, Character, Output order.
//!
//! Main-thread callbacks (`state_load`, `params.*`) touch only the param
//! atomics; the DSP state is the audio thread's alone (see `PluginInstance`).

mod dsp;

use biquad::{
    Biquad, BiquadCoeffs, FilterKind, FilterParams, OnePoleSmoother, MAX_LOWPASS_HIGHPASS_Q,
};
use clap_abi::*;
use dsp::{soft_clip, DelayLine, Diffuser, Lfo};
use std::cell::UnsafeCell;
use std::ffi::{c_char, c_void, CStr};

// Musical divisions, parameter identity, defaults

/// (label, multiplier of a quarter note), straight/dotted/triplet down
/// to 1/16. Never reorder once shipped: a saved index depends on it.
const DIVISIONS: &[(&str, f32)] = &[
    ("1/1", 4.0),
    ("1/2.", 3.0),
    ("1/2", 2.0),
    ("1/2T", 2.0 * 2.0 / 3.0),
    ("1/4.", 1.5),
    ("1/4", 1.0),
    ("1/4T", 2.0 / 3.0),
    ("1/8.", 0.75),
    ("1/8", 0.5),
    ("1/8T", 1.0 / 3.0),
    ("1/16.", 0.375),
    ("1/16", 0.25),
    ("1/16T", 1.0 / 6.0),
];
const DEFAULT_DIVISION_INDEX: f64 = 8.0; // "1/8"

const TIME_MIN_MS: f64 = 1.0;
const TIME_MAX_MS: f64 = 2000.0;
const DEFAULT_TIME_MS: f64 = 350.0;
const FEEDBACK_MIN_PCT: f64 = 0.0;
const FEEDBACK_MAX_PCT: f64 = 100.0;
const DEFAULT_FEEDBACK_PCT: f64 = 35.0;
const LOW_CUT_MIN_HZ: f64 = 20.0;
const LOW_CUT_MAX_HZ: f64 = 2000.0;
const DEFAULT_LOW_CUT_HZ: f64 = 20.0; // effectively off
const HIGH_CUT_MIN_HZ: f64 = 500.0;
const HIGH_CUT_MAX_HZ: f64 = 20_000.0;
const DEFAULT_HIGH_CUT_HZ: f64 = 20_000.0; // effectively off
const MOD_RATE_MIN_HZ: f64 = 0.02;
const MOD_RATE_MAX_HZ: f64 = 8.0;
const DEFAULT_MOD_RATE_HZ: f64 = 0.4;
const DEFAULT_MIX_PCT: f64 = 30.0;

/// Every parameter, in `clap.params` order, grouped Time, Feedback,
/// Filter, Character, Output. Never reorder once shipped (`clap.state`
/// is positional).
const PARAM_SYNC: u32 = 0;
const PARAM_TIME_L_MS: u32 = 1;
const PARAM_TIME_R_MS: u32 = 2;
const PARAM_DIVISION_L: u32 = 3;
const PARAM_DIVISION_R: u32 = 4;
const PARAM_FEEDBACK_L: u32 = 5;
const PARAM_FEEDBACK_R: u32 = 6;
const PARAM_PING_PONG: u32 = 7;
const PARAM_LOW_CUT_HZ: u32 = 8;
const PARAM_HIGH_CUT_HZ: u32 = 9;
const PARAM_DRIVE: u32 = 10;
const PARAM_MOD_RATE_HZ: u32 = 11;
const PARAM_MOD_DEPTH: u32 = 12;
const PARAM_DIFFUSION: u32 = 13;
const PARAM_MIX: u32 = 14;
const TOTAL_PARAM_COUNT: u32 = 15;

/// Ids are already a dense `0..TOTAL_PARAM_COUNT` range, so this is the
/// identity guarded by range, kept named so every call site agrees.
fn param_id_at_index(index: u32) -> Option<u32> {
    if index < TOTAL_PARAM_COUNT {
        Some(index)
    } else {
        None
    }
}

// Plugin state

const MAX_BLOCK_FRAMES: usize = 8192;
/// The furthest modulation ever pushes the read position past the base
/// time; `activate` reserves this much extra delay-line headroom.
const MAX_MOD_DEPTH_MS: f64 = 15.0;
/// The highest feedback actually applied regardless of the 0..100%
/// param: staying under 1.0 keeps the loop self-limiting, while still
/// allowing near-infinite build-ups.
const MAX_FEEDBACK: f32 = 0.98;
/// Time constants for the per-sample glides on delay time, feedback and
/// mix. A gliding delay time reads as the tape-style pitch bend real
/// hardware does on a time change ("Repitch" in Ableton's Echo).
const TIME_SMOOTH_MS: f32 = 35.0;
const FEEDBACK_SMOOTH_MS: f32 = 20.0;
const MIX_SMOOTH_MS: f32 = 10.0;
/// Caps `time_smoother`'s per-sample step: exponential smoothing's step
/// is proportional to the jump, and a Sync division change jumps far
/// enough that the read position's playback speed spiked ("ticks and
/// high pitched harmonics" while turning Sync). `2.0` bounds the worst
/// case to a quick pitch bend.
const MAX_TIME_SLEW_PER_SAMPLE: f32 = 2.0;

/// One channel's delay line, tone filters and diffuser; L and R each own
/// a full instance so independent time/feedback has independent state.
struct Channel {
    delay: DelayLine,
    low_cut: Biquad,
    high_cut: Biquad,
    diffuser: Diffuser,
    lfo: Lfo,
    time_smoother: OnePoleSmoother,
    feedback_smoother: OnePoleSmoother,
}

impl Channel {
    fn new(sample_rate: f32, lfo_initial_phase: f32) -> Self {
        let capacity =
            (((TIME_MAX_MS + MAX_MOD_DEPTH_MS) / 1000.0) as f32 * sample_rate).ceil() as usize + 8;
        Self {
            delay: DelayLine::new(capacity),
            low_cut: Biquad::new(BiquadCoeffs::default()),
            high_cut: Biquad::new(BiquadCoeffs::default()),
            diffuser: Diffuser::new(sample_rate),
            lfo: Lfo::new(lfo_initial_phase),
            time_smoother: OnePoleSmoother::new(0.0, TIME_SMOOTH_MS, sample_rate),
            feedback_smoother: OnePoleSmoother::new(0.0, FEEDBACK_SMOOTH_MS, sample_rate),
        }
    }

    fn reset(&mut self) {
        self.delay.reset();
        self.low_cut.reset();
        self.high_cut.reset();
        self.diffuser.reset();
    }
}

/// What both threads touch: atomics (and other `Sync` state) only.
struct Shared {
    sync: AtomicF32,
    time_l_ms: AtomicF32,
    time_r_ms: AtomicF32,
    division_l: AtomicF32,
    division_r: AtomicF32,
    feedback_l_pct: AtomicF32,
    feedback_r_pct: AtomicF32,
    ping_pong: AtomicF32,
    low_cut_hz: AtomicF32,
    high_cut_hz: AtomicF32,
    drive_pct: AtomicF32,
    mod_rate_hz: AtomicF32,
    mod_depth_pct: AtomicF32,
    diffusion_pct: AtomicF32,
    mix_pct: AtomicF32,
}

impl Shared {
    /// Applies one `clap.params` value change, shared by the in-block
    /// event stream and `params.flush`.
    fn apply_param_value(&self, param_id: u32, value: f64) {
        match param_id {
            PARAM_SYNC => self.sync.set(value as f32),
            PARAM_TIME_L_MS => self.time_l_ms.set(value as f32),
            PARAM_TIME_R_MS => self.time_r_ms.set(value as f32),
            PARAM_DIVISION_L => self.division_l.set(value as f32),
            PARAM_DIVISION_R => self.division_r.set(value as f32),
            PARAM_FEEDBACK_L => self.feedback_l_pct.set(value as f32),
            PARAM_FEEDBACK_R => self.feedback_r_pct.set(value as f32),
            PARAM_PING_PONG => self.ping_pong.set(value as f32),
            PARAM_LOW_CUT_HZ => self.low_cut_hz.set(value as f32),
            PARAM_HIGH_CUT_HZ => self.high_cut_hz.set(value as f32),
            PARAM_DRIVE => self.drive_pct.set(value as f32),
            PARAM_MOD_RATE_HZ => self.mod_rate_hz.set(value as f32),
            PARAM_MOD_DEPTH => self.mod_depth_pct.set(value as f32),
            PARAM_DIFFUSION => self.diffusion_pct.set(value as f32),
            PARAM_MIX => self.mix_pct.set(value as f32),
            _ => {}
        }
    }

    fn param_value(&self, param_id: u32) -> Option<f64> {
        Some(match param_id {
            PARAM_SYNC => self.sync.get() as f64,
            PARAM_TIME_L_MS => self.time_l_ms.get() as f64,
            PARAM_TIME_R_MS => self.time_r_ms.get() as f64,
            PARAM_DIVISION_L => self.division_l.get() as f64,
            PARAM_DIVISION_R => self.division_r.get() as f64,
            PARAM_FEEDBACK_L => self.feedback_l_pct.get() as f64,
            PARAM_FEEDBACK_R => self.feedback_r_pct.get() as f64,
            PARAM_PING_PONG => self.ping_pong.get() as f64,
            PARAM_LOW_CUT_HZ => self.low_cut_hz.get() as f64,
            PARAM_HIGH_CUT_HZ => self.high_cut_hz.get() as f64,
            PARAM_DRIVE => self.drive_pct.get() as f64,
            PARAM_MOD_RATE_HZ => self.mod_rate_hz.get() as f64,
            PARAM_MOD_DEPTH => self.mod_depth_pct.get() as f64,
            PARAM_DIFFUSION => self.diffusion_pct.get() as f64,
            PARAM_MIX => self.mix_pct.get() as f64,
            _ => return None,
        })
    }
}

/// What only the audio-thread callbacks touch (see `audio_of`).
struct AudioState {
    sample_rate: f64,
    /// The last tempo seen from the transport, kept across blocks so Sync
    /// mode has a value on a block without a transport event.
    tempo_bpm: f64,

    left: Channel,
    right: Channel,
    mix_smoother: OnePoleSmoother,
}

impl AudioState {
    fn activate(&mut self, shared: &Shared, sample_rate: f64) {
        self.sample_rate = sample_rate.max(1.0);
        let sr = self.sample_rate as f32;
        self.left = Channel::new(sr, 0.0);
        self.right = Channel::new(sr, std::f32::consts::FRAC_PI_2);
        self.mix_smoother = OnePoleSmoother::new(
            (shared.mix_pct.get() / 100.0).clamp(0.0, 1.0),
            MIX_SMOOTH_MS,
            sr,
        );
        self.left
            .time_smoother
            .snap(self.time_target_samples(shared, true));
        self.right
            .time_smoother
            .snap(self.time_target_samples(shared, false));
        self.left
            .feedback_smoother
            .snap((shared.feedback_l_pct.get() / 100.0).clamp(0.0, MAX_FEEDBACK));
        self.right
            .feedback_smoother
            .snap((shared.feedback_r_pct.get() / 100.0).clamp(0.0, MAX_FEEDBACK));
    }

    fn deactivate(&mut self) {
        self.left.reset();
        self.right.reset();
    }

    /// One channel's target delay in samples from Sync/Time/Division and
    /// the last tempo; both channels funnel through this formula.
    fn time_target_samples(&self, shared: &Shared, is_left: bool) -> f32 {
        let synced = shared.sync.get() >= 0.5;
        let seconds = if synced {
            let division_index = (if is_left {
                shared.division_l.get()
            } else {
                shared.division_r.get()
            })
            .round()
            .clamp(0.0, (DIVISIONS.len() - 1) as f32) as usize;
            let quarter_note_multiplier = DIVISIONS[division_index].1;
            let quarter_note_secs = 60.0 / self.tempo_bpm.max(1.0);
            quarter_note_multiplier as f64 * quarter_note_secs
        } else {
            (if is_left {
                shared.time_l_ms.get()
            } else {
                shared.time_r_ms.get()
            }) as f64
                / 1000.0
        };
        (seconds.clamp(TIME_MIN_MS / 1000.0, TIME_MAX_MS / 1000.0) * self.sample_rate) as f32
    }

    /// The per-block DSP pass: block-rate values once up front, then the
    /// per-sample loop. A plain method so tests call it without FFI.
    fn process_block(
        &mut self,
        shared: &Shared,
        in_l: &[f32],
        in_r: &[f32],
        out_l: &mut [f32],
        out_r: &mut [f32],
    ) {
        let sr = self.sample_rate as f32;
        let ping_pong = shared.ping_pong.get() >= 0.5;

        self.left
            .time_smoother
            .set_target(self.time_target_samples(shared, true));
        self.right
            .time_smoother
            .set_target(self.time_target_samples(shared, false));
        self.left
            .feedback_smoother
            .set_target((shared.feedback_l_pct.get() / 100.0).clamp(0.0, MAX_FEEDBACK));
        self.right
            .feedback_smoother
            .set_target((shared.feedback_r_pct.get() / 100.0).clamp(0.0, MAX_FEEDBACK));
        self.mix_smoother
            .set_target((shared.mix_pct.get() / 100.0).clamp(0.0, 1.0));

        // Tone coefficients recomputed once per block, not smoothed per
        // sample: a shape control, not an automation target. Kept 10Hz apart
        // so Low Cut can't cross High Cut.
        let low_cut_hz = shared
            .low_cut_hz
            .get()
            .clamp(LOW_CUT_MIN_HZ as f32, LOW_CUT_MAX_HZ as f32);
        let high_cut_hz = shared
            .high_cut_hz
            .get()
            .clamp(HIGH_CUT_MIN_HZ as f32, HIGH_CUT_MAX_HZ as f32)
            .max(low_cut_hz + 10.0);
        let hp_coeffs = BiquadCoeffs::from_params(
            &FilterParams {
                kind: FilterKind::HighPass,
                freq_hz: low_cut_hz,
                gain_db: 0.0,
                q: MAX_LOWPASS_HIGHPASS_Q,
            },
            sr,
        );
        let lp_coeffs = BiquadCoeffs::from_params(
            &FilterParams {
                kind: FilterKind::LowPass,
                freq_hz: high_cut_hz,
                gain_db: 0.0,
                q: MAX_LOWPASS_HIGHPASS_Q,
            },
            sr,
        );
        self.left.low_cut.set_coeffs(hp_coeffs);
        self.right.low_cut.set_coeffs(hp_coeffs);
        self.left.high_cut.set_coeffs(lp_coeffs);
        self.right.high_cut.set_coeffs(lp_coeffs);

        let drive = (shared.drive_pct.get() / 100.0).clamp(0.0, 1.0);
        let diffusion = (shared.diffusion_pct.get() / 100.0).clamp(0.0, 1.0);
        let mod_rate_hz = shared
            .mod_rate_hz
            .get()
            .clamp(MOD_RATE_MIN_HZ as f32, MOD_RATE_MAX_HZ as f32);
        let mod_depth_samples = (shared.mod_depth_pct.get() / 100.0).clamp(0.0, 1.0)
            * (MAX_MOD_DEPTH_MS as f32 / 1000.0)
            * sr;

        let n = in_l.len().min(in_r.len()).min(out_l.len()).min(out_r.len());
        for i in 0..n {
            let base_delay_l = self
                .left
                .time_smoother
                .tick_rate_limited(MAX_TIME_SLEW_PER_SAMPLE);
            let base_delay_r = self
                .right
                .time_smoother
                .tick_rate_limited(MAX_TIME_SLEW_PER_SAMPLE);
            let lfo_l = self.left.lfo.tick(mod_rate_hz, sr);
            let lfo_r = self.right.lfo.tick(mod_rate_hz, sr);
            // A floor well above 0: a delay crushed to ~0 by modulation reads
            // as a comb filter, not a delay.
            let eff_delay_l = (base_delay_l + lfo_l * mod_depth_samples).max(4.0);
            let eff_delay_r = (base_delay_r + lfo_r * mod_depth_samples).max(4.0);

            let raw_l = self.left.delay.read(eff_delay_l);
            let raw_r = self.right.delay.read(eff_delay_r);

            let filtered_l = self.left.high_cut.process(self.left.low_cut.process(raw_l));
            let filtered_r = self
                .right
                .high_cut
                .process(self.right.low_cut.process(raw_r));

            let diffused_l = self.left.diffuser.process(filtered_l, diffusion);
            let diffused_r = self.right.diffuser.process(filtered_r, diffusion);

            let tap_l = soft_clip(diffused_l, drive);
            let tap_r = soft_clip(diffused_r, drive);

            let fb_l = self.left.feedback_smoother.tick();
            let fb_r = self.right.feedback_smoother.tick();
            // Ping-Pong crosses which tap feeds which write (the dual-line
            // implementation Waves H-Delay/Valhalla use). Left enabled with
            // independent times: an evolving polyrhythm.
            let feed_into_l = if ping_pong { tap_r } else { tap_l };
            let feed_into_r = if ping_pong { tap_l } else { tap_r };
            self.left.delay.write(in_l[i] + feed_into_l * fb_l);
            self.right.delay.write(in_r[i] + feed_into_r * fb_r);

            // `mix_law::dry_wet_gains`, the spillover blend: a plain crossfade
            // dips both signals to half at 50%.
            let mix = self.mix_smoother.tick();
            let (dry_gain, wet_gain) = mix_law::dry_wet_gains(mix);
            out_l[i] = in_l[i] * dry_gain + tap_l * wet_gain;
            out_r[i] = in_r[i] * dry_gain + tap_r * wet_gain;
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
        // A placeholder rate; real sizing happens in `activate()`.
        let sample_rate = 48_000.0f32;
        Self {
            shared: Shared {
                // Matches `PARAM_SYNC`'s own `default_value` in `params_
                // get_info` — synced by default.
                sync: AtomicF32::new(1.0),
                time_l_ms: AtomicF32::new(DEFAULT_TIME_MS as f32),
                time_r_ms: AtomicF32::new(DEFAULT_TIME_MS as f32),
                division_l: AtomicF32::new(DEFAULT_DIVISION_INDEX as f32),
                division_r: AtomicF32::new(DEFAULT_DIVISION_INDEX as f32),
                feedback_l_pct: AtomicF32::new(DEFAULT_FEEDBACK_PCT as f32),
                feedback_r_pct: AtomicF32::new(DEFAULT_FEEDBACK_PCT as f32),
                ping_pong: AtomicF32::new(0.0),
                low_cut_hz: AtomicF32::new(DEFAULT_LOW_CUT_HZ as f32),
                high_cut_hz: AtomicF32::new(DEFAULT_HIGH_CUT_HZ as f32),
                drive_pct: AtomicF32::new(0.0),
                mod_rate_hz: AtomicF32::new(DEFAULT_MOD_RATE_HZ as f32),
                mod_depth_pct: AtomicF32::new(0.0),
                diffusion_pct: AtomicF32::new(0.0),
                mix_pct: AtomicF32::new(DEFAULT_MIX_PCT as f32),
            },
            audio: UnsafeCell::new(AudioState {
                sample_rate: sample_rate as f64,
                tempo_bpm: 120.0,
                // Started 90° apart for a little stereo width in the wobble.
                left: Channel::new(sample_rate, 0.0),
                right: Channel::new(sample_rate, std::f32::consts::FRAC_PI_2),
                mix_smoother: OnePoleSmoother::new(0.0, MIX_SMOOTH_MS, sample_rate),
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

    fn time_target_samples(&mut self, is_left: bool) -> f32 {
        self.audio
            .get_mut()
            .time_target_samples(&self.shared, is_left)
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
        // Defensive: bounds worst-case work against a misbehaving host.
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

        if !proc.transport.is_null() {
            let t = &*(proc.transport as *const ClapEventTransport);
            if t.flags & CLAP_TRANSPORT_HAS_TEMPO != 0 && t.tempo > 0.0 {
                inst.tempo_bpm = t.tempo;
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
            PARAM_SYNC => {
                write_c_string(&mut info.name, "Sync");
                write_c_string(&mut info.module, "Time");
                info.flags = CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED;
                info.min_value = 0.0;
                info.max_value = 1.0;
                // Synced by default.
                info.default_value = 1.0;
            }
            PARAM_TIME_L_MS => {
                write_c_string(&mut info.name, "Time L");
                write_c_string(&mut info.module, "Time");
                info.flags = CLAP_PARAM_IS_AUTOMATABLE;
                info.min_value = TIME_MIN_MS;
                info.max_value = TIME_MAX_MS;
                info.default_value = DEFAULT_TIME_MS;
            }
            PARAM_TIME_R_MS => {
                write_c_string(&mut info.name, "Time R");
                write_c_string(&mut info.module, "Time");
                info.flags = CLAP_PARAM_IS_AUTOMATABLE;
                info.min_value = TIME_MIN_MS;
                info.max_value = TIME_MAX_MS;
                info.default_value = DEFAULT_TIME_MS;
            }
            PARAM_DIVISION_L => {
                write_c_string(&mut info.name, "Div L");
                write_c_string(&mut info.module, "Time");
                info.flags = CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED;
                info.min_value = 0.0;
                info.max_value = (DIVISIONS.len() - 1) as f64;
                info.default_value = DEFAULT_DIVISION_INDEX;
            }
            PARAM_DIVISION_R => {
                write_c_string(&mut info.name, "Div R");
                write_c_string(&mut info.module, "Time");
                info.flags = CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED;
                info.min_value = 0.0;
                info.max_value = (DIVISIONS.len() - 1) as f64;
                info.default_value = DEFAULT_DIVISION_INDEX;
            }
            PARAM_FEEDBACK_L => {
                write_c_string(&mut info.name, "Feedback L");
                write_c_string(&mut info.module, "Feedback");
                info.flags = CLAP_PARAM_IS_AUTOMATABLE;
                info.min_value = FEEDBACK_MIN_PCT;
                info.max_value = FEEDBACK_MAX_PCT;
                info.default_value = DEFAULT_FEEDBACK_PCT;
            }
            PARAM_FEEDBACK_R => {
                write_c_string(&mut info.name, "Feedback R");
                write_c_string(&mut info.module, "Feedback");
                info.flags = CLAP_PARAM_IS_AUTOMATABLE;
                info.min_value = FEEDBACK_MIN_PCT;
                info.max_value = FEEDBACK_MAX_PCT;
                info.default_value = DEFAULT_FEEDBACK_PCT;
            }
            PARAM_PING_PONG => {
                write_c_string(&mut info.name, "Ping-Pong");
                write_c_string(&mut info.module, "Feedback");
                info.flags = CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED;
                info.min_value = 0.0;
                info.max_value = 1.0;
                info.default_value = 0.0;
            }
            PARAM_LOW_CUT_HZ => {
                write_c_string(&mut info.name, "Low Cut");
                write_c_string(&mut info.module, "Filter");
                info.flags = CLAP_PARAM_IS_AUTOMATABLE;
                info.min_value = LOW_CUT_MIN_HZ;
                info.max_value = LOW_CUT_MAX_HZ;
                info.default_value = DEFAULT_LOW_CUT_HZ;
            }
            PARAM_HIGH_CUT_HZ => {
                write_c_string(&mut info.name, "High Cut");
                write_c_string(&mut info.module, "Filter");
                info.flags = CLAP_PARAM_IS_AUTOMATABLE;
                info.min_value = HIGH_CUT_MIN_HZ;
                info.max_value = HIGH_CUT_MAX_HZ;
                info.default_value = DEFAULT_HIGH_CUT_HZ;
            }
            PARAM_DRIVE => {
                write_c_string(&mut info.name, "Drive");
                write_c_string(&mut info.module, "Character");
                info.flags = CLAP_PARAM_IS_AUTOMATABLE;
                info.min_value = 0.0;
                info.max_value = 100.0;
                info.default_value = 0.0;
            }
            PARAM_MOD_RATE_HZ => {
                write_c_string(&mut info.name, "Mod Rate");
                write_c_string(&mut info.module, "Character");
                info.flags = CLAP_PARAM_IS_AUTOMATABLE;
                info.min_value = MOD_RATE_MIN_HZ;
                info.max_value = MOD_RATE_MAX_HZ;
                info.default_value = DEFAULT_MOD_RATE_HZ;
            }
            PARAM_MOD_DEPTH => {
                write_c_string(&mut info.name, "Mod Depth");
                write_c_string(&mut info.module, "Character");
                info.flags = CLAP_PARAM_IS_AUTOMATABLE;
                info.min_value = 0.0;
                info.max_value = 100.0;
                info.default_value = 0.0;
            }
            PARAM_DIFFUSION => {
                write_c_string(&mut info.name, "Diffusion");
                write_c_string(&mut info.module, "Character");
                info.flags = CLAP_PARAM_IS_AUTOMATABLE;
                info.min_value = 0.0;
                info.max_value = 100.0;
                info.default_value = 0.0;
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
            PARAM_SYNC => {
                if value >= 0.5 {
                    "Synced".to_string()
                } else {
                    "Free".to_string()
                }
            }
            PARAM_TIME_L_MS | PARAM_TIME_R_MS => format!("{value:.0} ms"),
            PARAM_DIVISION_L | PARAM_DIVISION_R => {
                let index = (value.round() as usize).min(DIVISIONS.len() - 1);
                DIVISIONS[index].0.to_string()
            }
            PARAM_FEEDBACK_L | PARAM_FEEDBACK_R | PARAM_DRIVE | PARAM_MOD_DEPTH
            | PARAM_DIFFUSION | PARAM_MIX => format!("{value:.0}%"),
            PARAM_PING_PONG => {
                if value >= 0.5 {
                    "On".to_string()
                } else {
                    "Off".to_string()
                }
            }
            PARAM_LOW_CUT_HZ | PARAM_HIGH_CUT_HZ => format!("{value:.0} Hz"),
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
        // Accepts a plain leading number ("50", "1200 Hz", "35%").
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

// clap.state: magic+version, then every param's f64 in
// `param_id_at_index` order.

const STATE_MAGIC: u32 = 0x5350_444c; // "SPDL"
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

const PLUGIN_ID: &CStr = c"com.slimphonic.delay";
const PLUGIN_NAME: &CStr = c"Slim Delay";
const PLUGIN_VENDOR: &CStr = c"Slimphonic";
const PLUGIN_VERSION: &CStr = c"0.1.0";
const PLUGIN_DESCRIPTION: &CStr = c"A tempo-syncable stereo delay with feedback saturation, tone filtering, diffusion, and time modulation";
const FEATURE_AUDIO_EFFECT: &CStr = c"audio-effect";
const FEATURE_DELAY: &CStr = c"delay";

fn descriptor() -> ClapPluginDescriptor {
    let features: &'static [*const c_char] = Box::leak(
        vec![
            FEATURE_AUDIO_EFFECT.as_ptr(),
            FEATURE_DELAY.as_ptr(),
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

// Plugin-level behavior tests, pure Rust, no CLAP FFI.

#[cfg(test)]
mod tests {
    use super::*;

    fn instance_at(sample_rate: f64) -> PluginInstance {
        let mut inst = PluginInstance::new();
        inst.activate(sample_rate);
        inst
    }

    /// Applies `params` and then calls `activate()`, matching a real
    /// host's lifecycle and letting `activate()`'s smoother snap pick the
    /// values up immediately; setting params after `activate()` makes a
    /// test chase a slow glide instead.
    fn instance_with_params(sample_rate: f64, params: &[(u32, f64)]) -> PluginInstance {
        let mut inst = PluginInstance::new();
        for &(id, value) in params {
            inst.apply_param_value(id, value);
        }
        inst.activate(sample_rate);
        inst
    }

    #[test]
    fn a_single_impulse_produces_a_delayed_repeat_at_the_configured_time() {
        // All-wet, no feedback, 10ms (480 samples @ 48kHz) both channels,
        // set before `activate()` so the smoother snaps to it.
        let mut inst = instance_with_params(
            48_000.0,
            &[
                (PARAM_SYNC, 0.0),
                (PARAM_MIX, 100.0),
                (PARAM_FEEDBACK_L, 0.0),
                (PARAM_FEEDBACK_R, 0.0),
                (PARAM_TIME_L_MS, 10.0),
                (PARAM_TIME_R_MS, 10.0),
            ],
        );

        let mut in_block = vec![0.0f32; 1024];
        in_block[0] = 1.0;
        let mut out_l = vec![0.0f32; 1024];
        let mut out_r = vec![0.0f32; 1024];
        inst.process_block(&in_block, &in_block, &mut out_l, &mut out_r);

        let peak_index = out_l
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
            .map(|(i, _)| i)
            .unwrap();
        // 480 samples +/- a few for the smoother's own tiny settling
        // window and the tone filters' group delay.
        assert!((470..=495).contains(&peak_index), "expected the repeat's peak within a few samples of the 480-sample (10ms @ 48kHz) target, got index {peak_index}");
    }

    #[test]
    fn feedback_produces_multiple_decaying_repeats() {
        let mut inst = instance_with_params(
            48_000.0,
            &[
                (PARAM_SYNC, 0.0),
                (PARAM_MIX, 100.0),
                (PARAM_FEEDBACK_L, 50.0),
                (PARAM_FEEDBACK_R, 50.0),
                (PARAM_TIME_L_MS, 5.0),
                (PARAM_TIME_R_MS, 5.0),
            ],
        );

        let mut in_block = vec![0.0f32; 8192];
        in_block[0] = 1.0;
        let mut out_l = vec![0.0f32; 8192];
        let mut out_r = vec![0.0f32; 8192];
        inst.process_block(&in_block, &in_block, &mut out_l, &mut out_r);

        // Three repeats, each roughly 240 samples apart, each smaller
        // than the last (50% feedback).
        let window = |center: usize| {
            out_l[center.saturating_sub(20)..(center + 20).min(out_l.len())]
                .iter()
                .cloned()
                .fold(0.0f32, |m, s| m.max(s.abs()))
        };
        let peak1 = window(240);
        let peak2 = window(480);
        let peak3 = window(720);
        assert!(
            peak1 > 0.3,
            "expected a clear first repeat near sample 240, got peak {peak1}"
        );
        assert!(peak2 > 0.05 && peak2 < peak1, "expected a smaller second repeat near sample 480, got peak {peak2} (first was {peak1})");
        assert!(peak3 > 0.0 && peak3 < peak2, "expected an even smaller third repeat near sample 720, got peak {peak3} (second was {peak2})");
    }

    #[test]
    fn zero_feedback_and_full_dry_mix_leaves_the_signal_unchanged() {
        let mut inst = instance_at(48_000.0);
        inst.apply_param_value(PARAM_MIX, 0.0);
        // Run past the mix smoother's own settling time so the dry
        // signal isn't still gliding down from its 30% default.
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
    fn mix_at_50_percent_holds_both_dry_and_wet_near_full_strength() {
        // At 0% only dry is audible, at 100% only wet, at 50% both at full
        // strength. Asserted relatively: even fully open filters smear an
        // impulse's peak to ~0.69, so an absolute threshold would fail.
        let peak_at = |mix: f64| {
            let mut inst = instance_with_params(
                48_000.0,
                &[
                    (PARAM_SYNC, 0.0),
                    (PARAM_MIX, mix),
                    (PARAM_FEEDBACK_L, 0.0),
                    (PARAM_FEEDBACK_R, 0.0),
                    (PARAM_TIME_L_MS, 5.0),
                    (PARAM_TIME_R_MS, 5.0),
                ],
            );
            let mut in_block = vec![0.0f32; 2048];
            in_block[0] = 1.0;
            let mut out_l = vec![0.0f32; 2048];
            let mut out_r = vec![0.0f32; 2048];
            inst.process_block(&in_block, &in_block, &mut out_l, &mut out_r);
            let dry_peak = out_l[..50]
                .iter()
                .cloned()
                .fold(0.0f32, |m, s| m.max(s.abs()));
            // 5ms @ 48kHz = 240 samples, with a small window for smoother
            // slop.
            let wet_peak = out_l[220..260]
                .iter()
                .cloned()
                .fold(0.0f32, |m, s| m.max(s.abs()));
            (dry_peak, wet_peak)
        };

        let (dry_at_0, _) = peak_at(0.0);
        let (dry_at_50, wet_at_50) = peak_at(50.0);
        let (_, wet_at_100) = peak_at(100.0);

        assert!((dry_at_50 - dry_at_0).abs() < 0.02, "dry at 50% ({dry_at_50}) should match dry at 0% ({dry_at_0}) — both are full-gain dry under this law");
        assert!((wet_at_50 - wet_at_100).abs() < 0.02, "wet at 50% ({wet_at_50}) should match wet at 100% ({wet_at_100}) — both are full-gain wet under this law");
        // And a sanity floor so this can't pass by both sides
        // coincidentally rounding to ~0.
        assert!(dry_at_50 > 0.5 && wet_at_50 > 0.5, "expected both dry and wet to be clearly audible at 50% mix, got dry={dry_at_50} wet={wet_at_50}");
    }

    #[test]
    fn feedback_loop_never_runs_away_even_at_max_feedback_and_drive() {
        let mut inst = instance_at(48_000.0);
        inst.apply_param_value(PARAM_SYNC, 0.0); // free-ms mode, so the Time L/R values below actually apply
        inst.apply_param_value(PARAM_MIX, 100.0);
        inst.apply_param_value(PARAM_FEEDBACK_L, 100.0); // clamped internally to MAX_FEEDBACK
        inst.apply_param_value(PARAM_FEEDBACK_R, 100.0);
        inst.apply_param_value(PARAM_DRIVE, 100.0);
        inst.apply_param_value(PARAM_TIME_L_MS, 2.0);
        inst.apply_param_value(PARAM_TIME_R_MS, 2.0);

        let mut in_block = vec![0.0f32; 8192];
        in_block[0] = 1.0;
        let mut out_l = vec![0.0f32; 8192];
        let mut out_r = vec![0.0f32; 8192];
        // Several blocks' worth of continuous recirculation.
        for _ in 0..8 {
            inst.process_block(&in_block, &in_block, &mut out_l, &mut out_r);
            in_block.iter_mut().for_each(|s| *s = 0.0); // only the very first block injects the impulse
        }
        let peak = out_l.iter().cloned().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!(peak.is_finite() && peak < 2.0, "a self-limiting feedback loop (soft-clip ceiling + feedback < 1.0) should never blow up even at max feedback/drive, got peak {peak}");
    }

    #[test]
    fn sync_mode_computes_delay_time_from_tempo_and_division() {
        let mut inst = instance_at(48_000.0);
        inst.audio.get_mut().tempo_bpm = 120.0; // a quarter note is exactly 0.5s at 120bpm
        inst.apply_param_value(PARAM_SYNC, 1.0);
        // Index 5 is "1/4" in `DIVISIONS` — one full quarter note.
        inst.apply_param_value(PARAM_DIVISION_L, 5.0);
        let samples = inst.time_target_samples(true);
        assert!(
            (samples - 24_000.0).abs() < 1.0,
            "1/4 note at 120bpm @ 48kHz should be exactly 24000 samples, got {samples}"
        );
    }

    #[test]
    fn ping_pong_crosses_the_feedback_path_between_channels() {
        let mut inst = instance_with_params(
            48_000.0,
            &[
                (PARAM_SYNC, 0.0),
                (PARAM_MIX, 100.0),
                (PARAM_PING_PONG, 1.0),
                (PARAM_FEEDBACK_L, 90.0),
                (PARAM_FEEDBACK_R, 90.0),
                (PARAM_TIME_L_MS, 5.0),
                (PARAM_TIME_R_MS, 5.0),
            ],
        );

        // An impulse on the left channel only.
        let mut in_l = vec![0.0f32; 4096];
        let in_r = vec![0.0f32; 4096];
        in_l[0] = 1.0;
        let mut out_l = vec![0.0f32; 4096];
        let mut out_r = vec![0.0f32; 4096];
        inst.process_block(&in_l, &in_r, &mut out_l, &mut out_r);

        // With Ping-Pong on, the right channel (no direct input) shows
        // energy bouncing across from the left impulse.
        let right_energy: f32 = out_r.iter().map(|s| s.abs()).sum();
        assert!(right_energy > 0.01, "expected the right channel to carry energy bounced over from the left-only impulse via Ping-Pong, got total energy {right_energy}");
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
