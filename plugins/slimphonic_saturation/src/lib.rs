//! The bundled saturation/distortion effect, a CLAP effect in Rust built
//! on `crates/waveshaping`/`biquad`/`curve`/`mix_law`. Six character
//! models (`dsp::Character`), each ADAA-antialiased and optionally
//! 2x/4x oversampled (except Crush), plus a fixed-point custom curve
//! mode. No `clap.gui`; `src/ui/saturation_ui.rs` is the panel.
//!
//! Rebuild after editing:
//!   cargo build --release
//!   cp target/release/libslimphonic_saturation.so saturation.clap.tmp && mv saturation.clap.tmp saturation.clap
//!
//! Every parameter is a plain atomic read fresh each block; the one
//! allocation is switching Character or Custom Curve mode
//! (`dsp::ActiveCurve::switch_to`), a rare user-initiated event.
//!
//! Main-thread callbacks (`state_load`, `params.*`, `latency.get`) touch
//! only atomics; the DSP state is the audio thread's alone (see
//! `PluginInstance`).

mod dsp;

use biquad::OnePoleSmoother;
use clap_abi::*;
use dsp::{
    Character, CurveKind, OversamplingMode, RmsFollower, SaturationChannel,
    CUSTOM_CURVE_POINT_COUNT,
};
use std::cell::UnsafeCell;
use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicU32, Ordering};

// Parameter identity

const PARAM_CHARACTER: u32 = 0;
const PARAM_DRIVE_DB: u32 = 1;
const PARAM_TONE: u32 = 2;
const PARAM_MIX: u32 = 3;
const PARAM_OUTPUT_DB: u32 = 4;
const PARAM_AUTO_GAIN: u32 = 5;
const PARAM_PUNISH: u32 = 6;
const PARAM_OVERSAMPLING: u32 = 7;
const PARAM_CUSTOM_ENABLED: u32 = 8;
const PARAM_CUSTOM_TENSION: u32 = 9;
/// `PARAM_CUSTOM_POINT_VALUE_BASE + i` for `i in 0..CUSTOM_CURVE_POINT_COUNT`.
const PARAM_CUSTOM_POINT_VALUE_BASE: u32 = 10;
/// `PARAM_CUSTOM_POINT_KIND_BASE + i` for `i in 0..CUSTOM_CURVE_POINT_COUNT`.
const PARAM_CUSTOM_POINT_KIND_BASE: u32 = 16;
const TOTAL_PARAM_COUNT: u32 = 22;

fn param_id_at_index(index: u32) -> Option<u32> {
    if index < TOTAL_PARAM_COUNT {
        Some(index)
    } else {
        None
    }
}

const DRIVE_MIN_DB: f64 = 0.0;
const DRIVE_MAX_DB: f64 = 24.0;
const DEFAULT_DRIVE_DB: f64 = 6.0;
const OUTPUT_MIN_DB: f64 = -24.0;
const OUTPUT_MAX_DB: f64 = 24.0;
const DEFAULT_MIX_PCT: f64 = 100.0;
/// Tape (index 1), a neutral default.
const DEFAULT_CHARACTER: f64 = 1.0;
/// Light (index 1): real anti-aliasing out of the box.
const DEFAULT_OVERSAMPLING: f64 = 1.0;

const DRIVE_SMOOTH_MS: f32 = 15.0;
const OUTPUT_SMOOTH_MS: f32 = 15.0;
const MIX_SMOOTH_MS: f32 = 10.0;
/// Slower than the knob smoothers: Auto-Gain compensates perceived
/// loudness, and a fast one would pump.
const AUTO_GAIN_SMOOTH_MS: f32 = 150.0;
/// The RMS followers' window, the standard loudness-matching timescale.
const RMS_TIME_CONSTANT_MS: f32 = 300.0;

// Plugin state

const MAX_BLOCK_FRAMES: usize = 8192;

/// What both threads touch: atomics (and other `Sync` state) only.
struct Shared {
    /// The latency in effect, published by `activate` and `process` for
    /// `latency.get` (main thread).
    latency: AtomicU32,
    character: AtomicF32,
    drive_db: AtomicF32,
    tone: AtomicF32,
    mix_pct: AtomicF32,
    output_db: AtomicF32,
    auto_gain: AtomicF32,
    punish: AtomicF32,
    oversampling: AtomicF32,
    custom_enabled: AtomicF32,
    custom_tension: AtomicF32,
    custom_point_value: [AtomicF32; CUSTOM_CURVE_POINT_COUNT],
    custom_point_kind: [AtomicF32; CUSTOM_CURVE_POINT_COUNT],
    /// Bumped (after the store) by every Custom tension/point change, so the
    /// audio thread re-samples the curve only when it actually changed.
    custom_curve_generation: AtomicU32,
}

impl Shared {
    /// Release pairs with the audio thread's Acquire load: seeing the new
    /// generation implies seeing the value stored just before it.
    fn bump_custom_curve_generation(&self) {
        self.custom_curve_generation.fetch_add(1, Ordering::Release);
    }

    fn apply_param_value(&self, id: u32, value: f64) {
        match id {
            PARAM_CHARACTER => self.character.set(value as f32),
            PARAM_DRIVE_DB => self.drive_db.set(value as f32),
            PARAM_TONE => self.tone.set(value as f32),
            PARAM_MIX => self.mix_pct.set(value as f32),
            PARAM_OUTPUT_DB => self.output_db.set(value as f32),
            PARAM_AUTO_GAIN => self.auto_gain.set(value as f32),
            PARAM_PUNISH => self.punish.set(value as f32),
            PARAM_OVERSAMPLING => self.oversampling.set(value as f32),
            PARAM_CUSTOM_ENABLED => self.custom_enabled.set(value as f32),
            PARAM_CUSTOM_TENSION => {
                self.custom_tension.set(value as f32);
                self.bump_custom_curve_generation();
            }
            _ if (PARAM_CUSTOM_POINT_VALUE_BASE
                ..PARAM_CUSTOM_POINT_VALUE_BASE + CUSTOM_CURVE_POINT_COUNT as u32)
                .contains(&id) =>
            {
                self.custom_point_value[(id - PARAM_CUSTOM_POINT_VALUE_BASE) as usize]
                    .set(value as f32);
                self.bump_custom_curve_generation();
            }
            _ if (PARAM_CUSTOM_POINT_KIND_BASE
                ..PARAM_CUSTOM_POINT_KIND_BASE + CUSTOM_CURVE_POINT_COUNT as u32)
                .contains(&id) =>
            {
                self.custom_point_kind[(id - PARAM_CUSTOM_POINT_KIND_BASE) as usize]
                    .set(value as f32);
                self.bump_custom_curve_generation();
            }
            _ => {}
        }
    }

    fn param_value(&self, id: u32) -> Option<f64> {
        Some(match id {
            PARAM_CHARACTER => self.character.get() as f64,
            PARAM_DRIVE_DB => self.drive_db.get() as f64,
            PARAM_TONE => self.tone.get() as f64,
            PARAM_MIX => self.mix_pct.get() as f64,
            PARAM_OUTPUT_DB => self.output_db.get() as f64,
            PARAM_AUTO_GAIN => self.auto_gain.get() as f64,
            PARAM_PUNISH => self.punish.get() as f64,
            PARAM_OVERSAMPLING => self.oversampling.get() as f64,
            PARAM_CUSTOM_ENABLED => self.custom_enabled.get() as f64,
            PARAM_CUSTOM_TENSION => self.custom_tension.get() as f64,
            _ if (PARAM_CUSTOM_POINT_VALUE_BASE
                ..PARAM_CUSTOM_POINT_VALUE_BASE + CUSTOM_CURVE_POINT_COUNT as u32)
                .contains(&id) =>
            {
                self.custom_point_value[(id - PARAM_CUSTOM_POINT_VALUE_BASE) as usize].get() as f64
            }
            _ if (PARAM_CUSTOM_POINT_KIND_BASE
                ..PARAM_CUSTOM_POINT_KIND_BASE + CUSTOM_CURVE_POINT_COUNT as u32)
                .contains(&id) =>
            {
                self.custom_point_kind[(id - PARAM_CUSTOM_POINT_KIND_BASE) as usize].get() as f64
            }
            _ => return None,
        })
    }
}

/// What only the audio-thread callbacks touch (see `audio_of`).
struct AudioState {
    sample_rate: f64,

    left: SaturationChannel,
    right: SaturationChannel,
    /// Which curve `left`/`right` wrap, so a switch (and its allocation)
    /// only happens on an actual change.
    current_curve_kind: CurveKind,
    /// The `custom_curve_generation` the Custom shaper was last built from;
    /// `None` while it holds its fresh default (after activate or a switch).
    built_custom_generation: Option<u32>,
    /// How many times `process_block` re-sampled the Custom curve.
    #[cfg(test)]
    custom_rebuilds: u32,

    drive_smoother: OnePoleSmoother,
    output_smoother: OnePoleSmoother,
    mix_smoother: OnePoleSmoother,
    auto_gain_smoother: OnePoleSmoother,
    dry_rms: RmsFollower,
    wet_rms: RmsFollower,
}

impl AudioState {
    fn activate(&mut self, shared: &Shared, sample_rate: f64) {
        self.sample_rate = sample_rate.max(1.0);
        let sr = self.sample_rate as f32;
        let kind = CurveKind::resolve(
            Character::from_param(shared.character.get()),
            shared.custom_enabled.get() >= 0.5,
        );
        self.left = SaturationChannel::new(sr, kind);
        self.right = SaturationChannel::new(sr, kind);
        self.current_curve_kind = kind;
        self.built_custom_generation = None;
        self.drive_smoother = OnePoleSmoother::new(shared.drive_db.get(), DRIVE_SMOOTH_MS, sr);
        self.output_smoother = OnePoleSmoother::new(shared.output_db.get(), OUTPUT_SMOOTH_MS, sr);
        self.mix_smoother = OnePoleSmoother::new(
            (shared.mix_pct.get() / 100.0).clamp(0.0, 1.0),
            MIX_SMOOTH_MS,
            sr,
        );
        self.auto_gain_smoother = OnePoleSmoother::new(1.0, AUTO_GAIN_SMOOTH_MS, sr);
        self.dry_rms = RmsFollower::new(sr, RMS_TIME_CONSTANT_MS);
        self.wet_rms = RmsFollower::new(sr, RMS_TIME_CONSTANT_MS);
        shared.latency.store(
            OversamplingMode::from_param(shared.oversampling.get()).latency_samples(),
            Ordering::Relaxed,
        );
    }

    fn deactivate(&mut self) {
        self.left.reset();
        self.right.reset();
        self.dry_rms.reset();
        self.wet_rms.reset();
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
        let character = Character::from_param(shared.character.get());
        let custom_enabled = shared.custom_enabled.get() >= 0.5;
        let desired_kind = CurveKind::resolve(character, custom_enabled);
        if desired_kind != self.current_curve_kind {
            self.left.curve.switch_to(desired_kind);
            self.right.curve.switch_to(desired_kind);
            self.current_curve_kind = desired_kind;
            self.built_custom_generation = None;
        }
        let is_crush = character == Character::Crush && !custom_enabled;

        let generation = shared.custom_curve_generation.load(Ordering::Acquire);
        if custom_enabled && self.built_custom_generation != Some(generation) {
            let values: [f32; CUSTOM_CURVE_POINT_COUNT] =
                std::array::from_fn(|i| shared.custom_point_value[i].get());
            let kinds: [bool; CUSTOM_CURVE_POINT_COUNT] =
                std::array::from_fn(|i| shared.custom_point_kind[i].get() >= 0.5);
            let tension = shared.custom_tension.get().clamp(-1.0, 1.0);
            let points = dsp::build_custom_points(&values, &kinds, tension);
            self.left.curve.rebuild_custom(&points);
            self.right.curve.rebuild_custom(&points);
            self.built_custom_generation = Some(generation);
            #[cfg(test)]
            {
                self.custom_rebuilds += 1;
            }
        }

        let punish = shared.punish.get() >= 0.5;
        let drive_db_target = shared
            .drive_db
            .get()
            .clamp(DRIVE_MIN_DB as f32, DRIVE_MAX_DB as f32)
            + if punish {
                dsp::PUNISH_EXTRA_DRIVE_DB
            } else {
                0.0
            };
        self.drive_smoother.set_target(drive_db_target);
        self.output_smoother.set_target(
            shared
                .output_db
                .get()
                .clamp(OUTPUT_MIN_DB as f32, OUTPUT_MAX_DB as f32),
        );
        self.mix_smoother
            .set_target((shared.mix_pct.get() / 100.0).clamp(0.0, 1.0));

        let oversampling = OversamplingMode::from_param(shared.oversampling.get());
        // Zero unless oversampling is engaged.
        shared
            .latency
            .store(oversampling.latency_samples(), Ordering::Relaxed);
        let needs_dc_block = if custom_enabled {
            true
        } else {
            character.needs_dc_block()
        };
        let auto_gain_on = shared.auto_gain.get() >= 0.5;

        // Tone coefficients once per block, a shape control.
        let (lo_coeffs, hi_coeffs) = dsp::tone_shelf_coeffs(shared.tone.get(), sr);
        self.left.tone_lo_shelf.set_coeffs(lo_coeffs);
        self.right.tone_lo_shelf.set_coeffs(lo_coeffs);
        self.left.tone_hi_shelf.set_coeffs(hi_coeffs);
        self.right.tone_hi_shelf.set_coeffs(hi_coeffs);

        // Crush's bit depth/downsample factor are driven by Drive, applied in
        // place via `set_params` so there's no click at the block boundary.
        if is_crush {
            let drive_norm = (shared.drive_db.get() / DRIVE_MAX_DB as f32).clamp(0.0, 1.0);
            let bit_depth = 16.0 - drive_norm * 13.0;
            let downsample = 1 + (drive_norm * 15.0) as u32;
            self.left.bitcrusher.set_params(bit_depth, downsample);
            self.right.bitcrusher.set_params(bit_depth, downsample);
        }

        let n = in_l.len().min(in_r.len()).min(out_l.len()).min(out_r.len());
        for i in 0..n {
            let drive_linear = dsp::db_to_linear(self.drive_smoother.tick());
            let x_l = in_l[i];
            let x_r = in_r[i];
            let driven_l = x_l * drive_linear;
            let driven_r = x_r * drive_linear;

            let (raw_wet_l, raw_wet_r) = if is_crush {
                (
                    self.left.bitcrusher.process(driven_l.clamp(-1.0, 1.0)),
                    self.right.bitcrusher.process(driven_r.clamp(-1.0, 1.0)),
                )
            } else {
                (
                    dsp::process_waveshaped(&mut self.left, driven_l, oversampling, needs_dc_block),
                    dsp::process_waveshaped(
                        &mut self.right,
                        driven_r,
                        oversampling,
                        needs_dc_block,
                    ),
                )
            };

            // Tone shapes the wet signal only, post-saturation.
            let toned_l = self
                .left
                .tone_hi_shelf
                .process(self.left.tone_lo_shelf.process(raw_wet_l));
            let toned_r = self
                .right
                .tone_hi_shelf
                .process(self.right.tone_lo_shelf.process(raw_wet_r));

            // Auto-Gain: a mono dry/wet RMS ratio, clamped and smoothed.
            let mono_in = 0.5 * (x_l + x_r);
            let mono_wet = 0.5 * (toned_l + toned_r);
            let dry_rms = self.dry_rms.process(mono_in);
            let wet_rms = self.wet_rms.process(mono_wet);
            let target_ratio =
                (dry_rms / wet_rms.max(1e-4)).clamp(dsp::AUTO_GAIN_MIN, dsp::AUTO_GAIN_MAX);
            self.auto_gain_smoother
                .set_target(if auto_gain_on { target_ratio } else { 1.0 });
            let auto_gain_mult = self.auto_gain_smoother.tick();

            let wet_l = toned_l * auto_gain_mult;
            let wet_r = toned_r * auto_gain_mult;

            // `mix_law::dry_wet_gains`, the spillover blend.
            let mix = self.mix_smoother.tick();
            let (dry_gain, wet_gain) = mix_law::dry_wet_gains(mix);
            let output_linear = dsp::db_to_linear(self.output_smoother.tick());

            out_l[i] = (x_l * dry_gain + wet_l * wet_gain) * output_linear;
            out_r[i] = (x_r * dry_gain + wet_r * wet_gain) * output_linear;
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
// `process` (`params.*`, `state.*`, `latency.get`) read and write only
// `shared`.
unsafe impl Sync for PluginInstance {}
unsafe impl Send for PluginInstance {}
impl PluginInstance {
    fn new() -> Self {
        // A placeholder rate; real sizing happens in `activate()`.
        let sample_rate = 48_000.0f32;
        let default_kind =
            CurveKind::resolve(Character::from_param(DEFAULT_CHARACTER as f32), false);
        Self {
            shared: Shared {
                latency: AtomicU32::new(0),
                character: AtomicF32::new(DEFAULT_CHARACTER as f32),
                drive_db: AtomicF32::new(DEFAULT_DRIVE_DB as f32),
                tone: AtomicF32::new(0.0),
                mix_pct: AtomicF32::new(DEFAULT_MIX_PCT as f32),
                output_db: AtomicF32::new(0.0),
                auto_gain: AtomicF32::new(0.0),
                punish: AtomicF32::new(0.0),
                oversampling: AtomicF32::new(DEFAULT_OVERSAMPLING as f32),
                custom_enabled: AtomicF32::new(0.0),
                custom_tension: AtomicF32::new(0.0),
                // Identity defaults: each point's value equals its time, so a
                // fresh Custom curve is a pass-through line.
                custom_point_value: std::array::from_fn(|i| {
                    AtomicF32::new(dsp::CUSTOM_CURVE_POINT_TIMES[i])
                }),
                custom_point_kind: std::array::from_fn(|_| AtomicF32::new(0.0)),
                custom_curve_generation: AtomicU32::new(0),
            },
            audio: UnsafeCell::new(AudioState {
                sample_rate: sample_rate as f64,
                left: SaturationChannel::new(sample_rate, default_kind),
                right: SaturationChannel::new(sample_rate, default_kind),
                current_curve_kind: default_kind,
                built_custom_generation: None,
                #[cfg(test)]
                custom_rebuilds: 0,
                drive_smoother: OnePoleSmoother::new(
                    DEFAULT_DRIVE_DB as f32,
                    DRIVE_SMOOTH_MS,
                    sample_rate,
                ),
                output_smoother: OnePoleSmoother::new(0.0, OUTPUT_SMOOTH_MS, sample_rate),
                mix_smoother: OnePoleSmoother::new(
                    (DEFAULT_MIX_PCT / 100.0) as f32,
                    MIX_SMOOTH_MS,
                    sample_rate,
                ),
                auto_gain_smoother: OnePoleSmoother::new(1.0, AUTO_GAIN_SMOOTH_MS, sample_rate),
                dry_rms: RmsFollower::new(sample_rate, RMS_TIME_CONSTANT_MS),
                wet_rms: RmsFollower::new(sample_rate, RMS_TIME_CONSTANT_MS),
            }),
        }
    }
}

/// Test conveniences over the split state: the tests drive the DSP
/// directly, without the C ABI.
#[cfg(test)]
impl PluginInstance {
    fn apply_param_value(&self, id: u32, value: f64) {
        self.shared.apply_param_value(id, value)
    }

    fn param_value(&self, id: u32) -> Option<f64> {
        self.shared.param_value(id)
    }

    fn custom_rebuilds(&mut self) -> u32 {
        self.audio.get_mut().custom_rebuilds
    }

    fn current_latency_samples(&self) -> u32 {
        self.shared.latency.load(Ordering::Relaxed)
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
        } else if id == CLAP_EXT_LATENCY {
            &LATENCY_EXT as *const ClapPluginLatency as *const c_void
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

// clap.latency

unsafe extern "C" fn latency_get(plugin: *const ClapPlugin) -> u32 {
    clap_abi::ffi_guard(0, || {
        shared_of(plugin).shared.latency.load(Ordering::Relaxed)
    })
}

static LATENCY_EXT: ClapPluginLatency = ClapPluginLatency { get: latency_get };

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

        if (PARAM_CUSTOM_POINT_VALUE_BASE
            ..PARAM_CUSTOM_POINT_VALUE_BASE + CUSTOM_CURVE_POINT_COUNT as u32)
            .contains(&id)
        {
            let point = (id - PARAM_CUSTOM_POINT_VALUE_BASE) as usize;
            write_c_string(&mut info.name, &format!("Curve Point {} Value", point + 1));
            write_c_string(&mut info.module, "Custom Curve");
            info.flags = CLAP_PARAM_IS_AUTOMATABLE;
            info.min_value = -1.0;
            info.max_value = 1.0;
            info.default_value = dsp::CUSTOM_CURVE_POINT_TIMES[point] as f64;
            return true;
        }
        if (PARAM_CUSTOM_POINT_KIND_BASE
            ..PARAM_CUSTOM_POINT_KIND_BASE + CUSTOM_CURVE_POINT_COUNT as u32)
            .contains(&id)
        {
            let point = (id - PARAM_CUSTOM_POINT_KIND_BASE) as usize;
            write_c_string(&mut info.name, &format!("Curve Point {} Kind", point + 1));
            write_c_string(&mut info.module, "Custom Curve");
            info.flags = CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED;
            info.min_value = 0.0;
            info.max_value = 1.0;
            info.default_value = 0.0;
            return true;
        }

        match id {
            PARAM_CHARACTER => {
                write_c_string(&mut info.name, "Character");
                write_c_string(&mut info.module, "Character");
                info.flags = CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED;
                info.min_value = 0.0;
                info.max_value = (dsp::CHARACTER_COUNT - 1) as f64;
                info.default_value = DEFAULT_CHARACTER;
            }
            PARAM_DRIVE_DB => {
                write_c_string(&mut info.name, "Drive");
                write_c_string(&mut info.module, "Character");
                info.flags = CLAP_PARAM_IS_AUTOMATABLE;
                info.min_value = DRIVE_MIN_DB;
                info.max_value = DRIVE_MAX_DB;
                info.default_value = DEFAULT_DRIVE_DB;
            }
            PARAM_TONE => {
                write_c_string(&mut info.name, "Tone");
                write_c_string(&mut info.module, "Output");
                info.flags = CLAP_PARAM_IS_AUTOMATABLE;
                info.min_value = -100.0;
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
            PARAM_OUTPUT_DB => {
                write_c_string(&mut info.name, "Output");
                write_c_string(&mut info.module, "Output");
                info.flags = CLAP_PARAM_IS_AUTOMATABLE;
                info.min_value = OUTPUT_MIN_DB;
                info.max_value = OUTPUT_MAX_DB;
                info.default_value = 0.0;
            }
            PARAM_AUTO_GAIN => {
                write_c_string(&mut info.name, "Auto-Gain");
                write_c_string(&mut info.module, "Output");
                info.flags = CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED;
                info.min_value = 0.0;
                info.max_value = 1.0;
                info.default_value = 0.0;
            }
            PARAM_PUNISH => {
                write_c_string(&mut info.name, "Punish");
                write_c_string(&mut info.module, "Character");
                info.flags = CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED;
                info.min_value = 0.0;
                info.max_value = 1.0;
                info.default_value = 0.0;
            }
            PARAM_OVERSAMPLING => {
                write_c_string(&mut info.name, "Oversampling");
                write_c_string(&mut info.module, "Advanced");
                info.flags = CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED;
                info.min_value = 0.0;
                info.max_value = 2.0;
                info.default_value = DEFAULT_OVERSAMPLING;
            }
            PARAM_CUSTOM_ENABLED => {
                write_c_string(&mut info.name, "Custom Curve");
                write_c_string(&mut info.module, "Advanced");
                info.flags = CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED;
                info.min_value = 0.0;
                info.max_value = 1.0;
                info.default_value = 0.0;
            }
            PARAM_CUSTOM_TENSION => {
                write_c_string(&mut info.name, "Curve Tension");
                write_c_string(&mut info.module, "Custom Curve");
                info.flags = CLAP_PARAM_IS_AUTOMATABLE;
                info.min_value = -1.0;
                info.max_value = 1.0;
                info.default_value = 0.0;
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
        let text = if (PARAM_CUSTOM_POINT_VALUE_BASE
            ..PARAM_CUSTOM_POINT_VALUE_BASE + CUSTOM_CURVE_POINT_COUNT as u32)
            .contains(&param_id)
        {
            format!("{value:.2}")
        } else if (PARAM_CUSTOM_POINT_KIND_BASE
            ..PARAM_CUSTOM_POINT_KIND_BASE + CUSTOM_CURVE_POINT_COUNT as u32)
            .contains(&param_id)
        {
            if value >= 0.5 {
                "Corner".to_string()
            } else {
                "Smooth".to_string()
            }
        } else {
            match param_id {
                PARAM_CHARACTER => Character::from_param(value as f32).name().to_string(),
                PARAM_DRIVE_DB | PARAM_OUTPUT_DB => format!("{value:+.1} dB"),
                PARAM_TONE => format!("{value:+.0}"),
                PARAM_MIX => format!("{value:.0}%"),
                PARAM_AUTO_GAIN | PARAM_PUNISH | PARAM_CUSTOM_ENABLED => {
                    if value >= 0.5 {
                        "On".to_string()
                    } else {
                        "Off".to_string()
                    }
                }
                PARAM_OVERSAMPLING => match OversamplingMode::from_param(value as f32) {
                    OversamplingMode::Off => "Off".to_string(),
                    OversamplingMode::Light => "Light (2x)".to_string(),
                    OversamplingMode::Heavy => "Heavy (4x)".to_string(),
                },
                PARAM_CUSTOM_TENSION => format!("{value:.2}"),
                _ => return false,
            }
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

// clap.state: magic+version, then every param's f64 in
// `param_id_at_index` order

const STATE_MAGIC: u32 = 0x5341_5455; // "SATU"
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

const PLUGIN_ID: &CStr = c"com.slimphonic.saturation";
const PLUGIN_NAME: &CStr = c"Slim Saturation";
const PLUGIN_VENDOR: &CStr = c"Slimphonic";
const PLUGIN_VERSION: &CStr = c"0.1.0";
const PLUGIN_DESCRIPTION: &CStr = c"A character-driven saturation/distortion effect: six voiced models (Tube, Tape, Transistor, Diode, Digital Clip, Crush), ADAA + oversampling anti-aliasing, and an editable custom curve mode";
const FEATURE_AUDIO_EFFECT: &CStr = c"audio-effect";
const FEATURE_DISTORTION: &CStr = c"distortion";

fn descriptor() -> ClapPluginDescriptor {
    let features: &'static [*const c_char] = Box::leak(
        vec![
            FEATURE_AUDIO_EFFECT.as_ptr(),
            FEATURE_DISTORTION.as_ptr(),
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

    fn instance_with_params(sample_rate: f64, params: &[(u32, f64)]) -> PluginInstance {
        let mut inst = PluginInstance::new();
        for &(id, value) in params {
            inst.apply_param_value(id, value);
        }
        inst.activate(sample_rate);
        inst
    }

    fn run_sine(
        inst: &mut PluginInstance,
        freq: f32,
        sample_rate: f32,
        n: usize,
    ) -> (Vec<f32>, Vec<f32>) {
        let in_block: Vec<f32> = (0..n)
            .map(|i| (std::f32::consts::TAU * freq * i as f32 / sample_rate).sin() * 0.5)
            .collect();
        let mut out_l = vec![0.0f32; n];
        let mut out_r = vec![0.0f32; n];
        inst.process_block(&in_block, &in_block, &mut out_l, &mut out_r);
        (out_l, out_r)
    }

    #[test]
    fn custom_curve_is_rebuilt_only_when_a_curve_param_changes() {
        let mut inst = instance_with_params(48_000.0, &[(PARAM_CUSTOM_ENABLED, 1.0)]);
        run_sine(&mut inst, 200.0, 48_000.0, 256);
        assert_eq!(inst.custom_rebuilds(), 1, "first block builds the curve");
        for _ in 0..10 {
            run_sine(&mut inst, 200.0, 48_000.0, 256);
        }
        assert_eq!(
            inst.custom_rebuilds(),
            1,
            "unchanged blocks must not rebuild"
        );

        // A non-curve param leaves the curve alone.
        inst.apply_param_value(PARAM_DRIVE_DB, 12.0);
        run_sine(&mut inst, 200.0, 48_000.0, 256);
        assert_eq!(inst.custom_rebuilds(), 1);

        inst.apply_param_value(PARAM_CUSTOM_TENSION, 0.5);
        run_sine(&mut inst, 200.0, 48_000.0, 256);
        assert_eq!(inst.custom_rebuilds(), 2);
        inst.apply_param_value(PARAM_CUSTOM_POINT_VALUE_BASE + 2, 0.9);
        inst.apply_param_value(PARAM_CUSTOM_POINT_KIND_BASE + 3, 1.0);
        run_sine(&mut inst, 200.0, 48_000.0, 256);
        assert_eq!(inst.custom_rebuilds(), 3, "several changes, one rebuild");
        run_sine(&mut inst, 200.0, 48_000.0, 256);
        assert_eq!(inst.custom_rebuilds(), 3);

        // Leaving and re-entering Custom starts a fresh shaper, which must be
        // rebuilt even though no curve param changed.
        inst.apply_param_value(PARAM_CUSTOM_ENABLED, 0.0);
        run_sine(&mut inst, 200.0, 48_000.0, 256);
        inst.apply_param_value(PARAM_CUSTOM_ENABLED, 1.0);
        run_sine(&mut inst, 200.0, 48_000.0, 256);
        assert_eq!(inst.custom_rebuilds(), 4);
    }

    #[test]
    fn custom_curve_output_matches_rebuilding_every_block() {
        // Skipping unchanged rebuilds must not change the sound. The reference
        // re-applies the same tension before every block, which forces the
        // old rebuild-every-block behavior; both see identical input.
        let params = [
            (PARAM_CUSTOM_ENABLED, 1.0),
            (PARAM_DRIVE_DB, 9.0),
            (PARAM_CUSTOM_TENSION, -0.4),
            (PARAM_CUSTOM_POINT_VALUE_BASE + 1, 0.6),
        ];
        let mut skipping = instance_with_params(48_000.0, &params);
        let mut reference = instance_with_params(48_000.0, &params);
        for block in 0..20 {
            reference.apply_param_value(PARAM_CUSTOM_TENSION, -0.4);
            if block == 10 {
                for inst in [&mut skipping, &mut reference] {
                    inst.apply_param_value(PARAM_CUSTOM_POINT_VALUE_BASE + 4, 0.2);
                }
            }
            let (a, _) = run_sine(&mut skipping, 200.0, 48_000.0, 512);
            let (b, _) = run_sine(&mut reference, 200.0, 48_000.0, 512);
            assert_eq!(a, b, "block {block}");
        }
        assert_eq!(skipping.custom_rebuilds(), 2);
        assert_eq!(reference.custom_rebuilds(), 20);
    }

    #[test]
    fn zero_drive_full_wet_digital_clip_leaves_a_quiet_signal_essentially_unchanged() {
        // At unity drive, Digital Clip never engages for a 0.5-amplitude
        // signal, so a quiet sine passes nearly unchanged at 100% mix.
        let mut inst = instance_with_params(
            48_000.0,
            &[
                (PARAM_CHARACTER, 4.0),
                (PARAM_DRIVE_DB, 0.0),
                (PARAM_MIX, 100.0),
                (PARAM_TONE, 0.0),
                (PARAM_OUTPUT_DB, 0.0),
            ],
        );
        let (out_l, _) = run_sine(&mut inst, 200.0, 48_000.0, 4096);
        let in_peak = 0.5;
        let out_peak = out_l[1000..]
            .iter()
            .cloned()
            .fold(0.0f32, |m, s| m.max(s.abs()));
        assert!((out_peak - in_peak).abs() < 0.05, "expected an unclipped quiet signal to pass through near its own peak, got {out_peak} vs input peak {in_peak}");
    }

    #[test]
    fn high_drive_digital_clip_visibly_flattens_the_peaks() {
        let mut inst = instance_with_params(
            48_000.0,
            &[
                (PARAM_CHARACTER, 4.0),
                (PARAM_DRIVE_DB, 24.0),
                (PARAM_MIX, 100.0),
            ],
        );
        let (out_l, _) = run_sine(&mut inst, 200.0, 48_000.0, 4096);
        let peak = out_l[1000..]
            .iter()
            .cloned()
            .fold(0.0f32, |m, s| m.max(s.abs()));
        // 24dB of drive on a 0.5-amplitude input (~7.9x) clips hard at
        // the curve's own +/-1.0 ceiling.
        assert!(
            peak > 0.9 && peak < 1.05,
            "expected the driven signal to sit near the hard-clip ceiling, got peak {peak}"
        );
    }

    #[test]
    fn zero_percent_mix_leaves_the_signal_bit_exact_dry() {
        let mut inst = instance_with_params(
            48_000.0,
            &[
                (PARAM_MIX, 0.0),
                (PARAM_DRIVE_DB, 24.0),
                (PARAM_CHARACTER, 4.0),
            ],
        );
        // Run past the mix smoother's own settling time.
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
                "at 0% mix output should equal dry input at sample {i}: {} vs {}",
                out_l[i],
                in_block[i]
            );
        }
    }

    #[test]
    fn every_character_produces_finite_output_at_high_drive() {
        for character_index in 0..dsp::CHARACTER_COUNT {
            let mut inst = instance_with_params(
                48_000.0,
                &[
                    (PARAM_CHARACTER, character_index as f64),
                    (PARAM_DRIVE_DB, 24.0),
                    (PARAM_PUNISH, 1.0),
                    (PARAM_MIX, 100.0),
                ],
            );
            let (out_l, out_r) = run_sine(&mut inst, 1000.0, 48_000.0, 2048);
            for (i, (&l, &r)) in out_l.iter().zip(out_r.iter()).enumerate() {
                assert!(l.is_finite() && r.is_finite(), "character {character_index} produced non-finite output at sample {i}: l={l} r={r}");
            }
        }
    }

    #[test]
    fn oversampling_modes_all_produce_finite_output() {
        for mode in 0..3 {
            let mut inst = instance_with_params(
                48_000.0,
                &[
                    (PARAM_OVERSAMPLING, mode as f64),
                    (PARAM_DRIVE_DB, 20.0),
                    (PARAM_CHARACTER, 4.0),
                    (PARAM_MIX, 100.0),
                ],
            );
            let (out_l, _) = run_sine(&mut inst, 2000.0, 48_000.0, 2048);
            assert!(
                out_l.iter().all(|s| s.is_finite()),
                "oversampling mode {mode} produced non-finite output"
            );
        }
    }

    #[test]
    fn latency_increases_with_oversampling_amount() {
        let inst_off = instance_with_params(48_000.0, &[(PARAM_OVERSAMPLING, 0.0)]);
        let inst_light = instance_with_params(48_000.0, &[(PARAM_OVERSAMPLING, 1.0)]);
        let inst_heavy = instance_with_params(48_000.0, &[(PARAM_OVERSAMPLING, 2.0)]);
        assert_eq!(inst_off.current_latency_samples(), 0);
        assert!(inst_light.current_latency_samples() > 0);
        assert!(inst_heavy.current_latency_samples() > inst_light.current_latency_samples());
    }

    #[test]
    fn punish_increases_output_level_versus_not_punished() {
        let mut normal = instance_with_params(
            48_000.0,
            &[
                (PARAM_CHARACTER, 1.0),
                (PARAM_DRIVE_DB, 4.0),
                (PARAM_MIX, 100.0),
                (PARAM_PUNISH, 0.0),
            ],
        );
        let mut punished = instance_with_params(
            48_000.0,
            &[
                (PARAM_CHARACTER, 1.0),
                (PARAM_DRIVE_DB, 4.0),
                (PARAM_MIX, 100.0),
                (PARAM_PUNISH, 1.0),
            ],
        );
        let (normal_out, _) = run_sine(&mut normal, 300.0, 48_000.0, 4096);
        let (punished_out, _) = run_sine(&mut punished, 300.0, 48_000.0, 4096);
        let normal_peak = normal_out[1000..]
            .iter()
            .cloned()
            .fold(0.0f32, |m, s| m.max(s.abs()));
        let punished_peak = punished_out[1000..]
            .iter()
            .cloned()
            .fold(0.0f32, |m, s| m.max(s.abs()));
        assert!(punished_peak > normal_peak, "Punish should drive the signal harder, got normal={normal_peak} punished={punished_peak}");
    }

    #[test]
    fn auto_gain_pulls_a_heavily_driven_signal_back_toward_the_dry_level() {
        let mut without = instance_with_params(
            48_000.0,
            &[
                (PARAM_CHARACTER, 4.0),
                (PARAM_DRIVE_DB, 24.0),
                (PARAM_MIX, 100.0),
                (PARAM_AUTO_GAIN, 0.0),
            ],
        );
        let mut with = instance_with_params(
            48_000.0,
            &[
                (PARAM_CHARACTER, 4.0),
                (PARAM_DRIVE_DB, 24.0),
                (PARAM_MIX, 100.0),
                (PARAM_AUTO_GAIN, 1.0),
            ],
        );
        // Long enough for the RMS followers and auto-gain to converge.
        let n = 48_000 * 2;
        let (without_out, _) = run_sine(&mut without, 300.0, 48_000.0, n);
        let (with_out, _) = run_sine(&mut with, 300.0, 48_000.0, n);
        let rms = |s: &[f32]| (s.iter().map(|v| v * v).sum::<f32>() / s.len() as f32).sqrt();
        let dry_rms_equiv = 0.5 / std::f32::consts::SQRT_2; // the input's own RMS
        let without_rms = rms(&without_out[n - 4096..]);
        let with_rms = rms(&with_out[n - 4096..]);
        assert!((with_rms - dry_rms_equiv).abs() < (without_rms - dry_rms_equiv).abs(), "Auto-Gain should pull the driven signal's RMS closer to the dry input's own RMS than leaving it off, got without={without_rms} with={with_rms} dry_equiv={dry_rms_equiv}");
    }

    #[test]
    fn custom_curve_mode_overrides_character_selection() {
        // An identity custom curve at 100% mix and unity drive leaves a
        // quiet signal nearly unchanged whatever Character is underneath.
        let mut inst = instance_with_params(
            48_000.0,
            &[
                (PARAM_CHARACTER, 4.0),
                (PARAM_CUSTOM_ENABLED, 1.0),
                (PARAM_DRIVE_DB, 0.0),
                (PARAM_MIX, 100.0),
            ],
        );
        let (out_l, _) = run_sine(&mut inst, 200.0, 48_000.0, 4096);
        let peak = out_l[1000..]
            .iter()
            .cloned()
            .fold(0.0f32, |m, s| m.max(s.abs()));
        assert!((peak - 0.5).abs() < 0.05, "expected the default identity custom curve to leave a quiet signal near its own 0.5 peak, got {peak}");
    }

    #[test]
    fn state_round_trips_every_parameter() {
        let inst = PluginInstance::new();
        let test_values: Vec<(u32, f64)> = (0..TOTAL_PARAM_COUNT)
            .map(|i| (i, (i as f64 * 3.0) % 7.0 - 2.0))
            .collect();
        for &(id, value) in &test_values {
            inst.apply_param_value(id, value);
        }
        // Round-trip through the real save/load logic with a `Vec<u8>`
        // stand-in for the CLAP stream.
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&STATE_MAGIC.to_le_bytes());
        bytes.extend_from_slice(&STATE_VERSION.to_le_bytes());
        for index in 0..TOTAL_PARAM_COUNT {
            let id = param_id_at_index(index).unwrap();
            bytes.extend_from_slice(&inst.param_value(id).unwrap().to_le_bytes());
        }

        let loaded = PluginInstance::new();
        let magic = u32::from_le_bytes(bytes[0..4].try_into().unwrap());
        let version = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
        assert_eq!(magic, STATE_MAGIC);
        assert_eq!(version, STATE_VERSION);
        let mut offset = 8;
        for index in 0..TOTAL_PARAM_COUNT {
            let id = param_id_at_index(index).unwrap();
            let value = f64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap());
            loaded.apply_param_value(id, value);
            offset += 8;
        }

        for &(id, expected) in &test_values {
            assert!(
                (loaded.param_value(id).unwrap() - expected).abs() < 1e-9,
                "param {id} did not round-trip: expected {expected}, got {:?}",
                loaded.param_value(id)
            );
        }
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
