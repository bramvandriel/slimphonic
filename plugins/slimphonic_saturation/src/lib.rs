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
//! `Instance`).

mod dsp;

use biquad::OnePoleSmoother;
use clap_abi::*;
use clap_plugin_support::{
    does_nothing, returns_true, write_c_string, Instance, ParamSpec, PluginInfo, PluginParams,
};
use dsp::{
    Character, CurveKind, OversamplingMode, RmsFollower, SaturationChannel,
    CUSTOM_CURVE_POINT_COUNT,
};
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

/// The fixed parameters in id order (everything before the Custom curve
/// points): name, module, range and default.
static PARAM_SPECS: [ParamSpec; PARAM_CUSTOM_POINT_VALUE_BASE as usize] = [
    // Tape (index 1), a neutral default.
    ParamSpec::in_module(
        "Character",
        "Character",
        0.0,
        (dsp::CHARACTER_COUNT - 1) as f64,
        1.0,
    )
    .stepped(),
    ParamSpec::in_module("Character", "Drive", DRIVE_MIN_DB, DRIVE_MAX_DB, 6.0),
    ParamSpec::in_module("Output", "Tone", -100.0, 100.0, 0.0),
    ParamSpec::in_module("Output", "Mix", 0.0, 100.0, 100.0),
    ParamSpec::in_module("Output", "Output", OUTPUT_MIN_DB, OUTPUT_MAX_DB, 0.0),
    ParamSpec::in_module("Output", "Auto-Gain", 0.0, 1.0, 0.0).stepped(),
    ParamSpec::in_module("Character", "Punish", 0.0, 1.0, 0.0).stepped(),
    // Light (index 1): real anti-aliasing out of the box.
    ParamSpec::in_module("Advanced", "Oversampling", 0.0, 2.0, 1.0).stepped(),
    ParamSpec::in_module("Advanced", "Custom Curve", 0.0, 1.0, 0.0).stepped(),
    ParamSpec::in_module("Custom Curve", "Curve Tension", -1.0, 1.0, 0.0),
];

/// Every parameter: the fixed table, then the Custom curve's per-point
/// value and kind, named per point.
fn param_spec(id: u32) -> Option<ParamSpec> {
    let point_of = |base: u32| {
        (base..base + CUSTOM_CURVE_POINT_COUNT as u32)
            .contains(&id)
            .then(|| (id - base) as usize)
    };
    if let Some(point) = point_of(PARAM_CUSTOM_POINT_VALUE_BASE) {
        let default = dsp::CUSTOM_CURVE_POINT_TIMES[point] as f64;
        return Some(
            ParamSpec::in_module("Custom Curve", "", -1.0, 1.0, default)
                .with_name(format!("Curve Point {} Value", point + 1)),
        );
    }
    if let Some(point) = point_of(PARAM_CUSTOM_POINT_KIND_BASE) {
        return Some(
            ParamSpec::in_module("Custom Curve", "", 0.0, 1.0, 0.0)
                .stepped()
                .with_name(format!("Curve Point {} Kind", point + 1)),
        );
    }
    PARAM_SPECS.get(id as usize).cloned()
}

const DRIVE_MIN_DB: f64 = 0.0;
const DRIVE_MAX_DB: f64 = 24.0;
const OUTPUT_MIN_DB: f64 = -24.0;
const OUTPUT_MAX_DB: f64 = 24.0;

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
}

impl PluginParams for Shared {
    const COUNT: u32 = TOTAL_PARAM_COUNT;

    fn spec(id: u32) -> Option<ParamSpec> {
        param_spec(id)
    }

    fn set_value(&self, id: u32, value: f64) {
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

    fn value(&self, id: u32) -> Option<f64> {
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

    fn value_to_text(id: u32, value: f64) -> Option<String> {
        Some(
            if (PARAM_CUSTOM_POINT_VALUE_BASE
                ..PARAM_CUSTOM_POINT_VALUE_BASE + CUSTOM_CURVE_POINT_COUNT as u32)
                .contains(&id)
            {
                format!("{value:.2}")
            } else if (PARAM_CUSTOM_POINT_KIND_BASE
                ..PARAM_CUSTOM_POINT_KIND_BASE + CUSTOM_CURVE_POINT_COUNT as u32)
                .contains(&id)
            {
                if value >= 0.5 {
                    "Corner".to_string()
                } else {
                    "Smooth".to_string()
                }
            } else {
                match id {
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
                    _ => return None,
                }
            },
        )
    }
}

/// What only the audio-thread callbacks touch (see `Instance::audio_of`).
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

/// The instance behind `plugin_data`: `Shared` for every callback,
/// `AudioState` for the audio-thread ones (see `Instance`).
type Plugin = Instance<Shared, AudioState>;

fn new_instance(host: *const ClapHost) -> Plugin {
    // A placeholder rate; real sizing happens in `activate()`.
    let sample_rate = 48_000.0f32;
    let default_kind = CurveKind::resolve(
        Character::from_param(PARAM_SPECS[PARAM_CHARACTER as usize].default as f32),
        false,
    );
    let default = |id: u32| AtomicF32::new(PARAM_SPECS[id as usize].default as f32);
    Instance::new(
        host,
        Shared {
            latency: AtomicU32::new(0),
            character: default(PARAM_CHARACTER),
            drive_db: default(PARAM_DRIVE_DB),
            tone: default(PARAM_TONE),
            mix_pct: default(PARAM_MIX),
            output_db: default(PARAM_OUTPUT_DB),
            auto_gain: default(PARAM_AUTO_GAIN),
            punish: default(PARAM_PUNISH),
            oversampling: default(PARAM_OVERSAMPLING),
            custom_enabled: default(PARAM_CUSTOM_ENABLED),
            custom_tension: default(PARAM_CUSTOM_TENSION),
            // Identity defaults: each point's value equals its time, so a
            // fresh Custom curve is a pass-through line.
            custom_point_value: std::array::from_fn(|i| {
                AtomicF32::new(dsp::CUSTOM_CURVE_POINT_TIMES[i])
            }),
            custom_point_kind: std::array::from_fn(|_| AtomicF32::new(0.0)),
            custom_curve_generation: AtomicU32::new(0),
        },
        AudioState {
            sample_rate: sample_rate as f64,
            left: SaturationChannel::new(sample_rate, default_kind),
            right: SaturationChannel::new(sample_rate, default_kind),
            current_curve_kind: default_kind,
            built_custom_generation: None,
            #[cfg(test)]
            custom_rebuilds: 0,
            drive_smoother: OnePoleSmoother::new(
                PARAM_SPECS[PARAM_DRIVE_DB as usize].default as f32,
                DRIVE_SMOOTH_MS,
                sample_rate,
            ),
            output_smoother: OnePoleSmoother::new(0.0, OUTPUT_SMOOTH_MS, sample_rate),
            mix_smoother: OnePoleSmoother::new(
                (PARAM_SPECS[PARAM_MIX as usize].default / 100.0) as f32,
                MIX_SMOOTH_MS,
                sample_rate,
            ),
            auto_gain_smoother: OnePoleSmoother::new(1.0, AUTO_GAIN_SMOOTH_MS, sample_rate),
            dry_rms: RmsFollower::new(sample_rate, RMS_TIME_CONSTANT_MS),
            wet_rms: RmsFollower::new(sample_rate, RMS_TIME_CONSTANT_MS),
        },
    )
}

/// Test conveniences over the split state: the tests drive the DSP
/// directly, without the C ABI.
#[cfg(test)]
struct PluginInstance(Plugin);

#[cfg(test)]
impl PluginInstance {
    fn new() -> Self {
        Self(new_instance(std::ptr::null()))
    }

    fn set_value(&self, id: u32, value: f64) {
        self.0.shared().set_value(id, value)
    }

    fn value(&self, id: u32) -> Option<f64> {
        self.0.shared().value(id)
    }

    fn custom_rebuilds(&mut self) -> u32 {
        self.0.audio_mut().custom_rebuilds
    }

    fn current_latency_samples(&self) -> u32 {
        self.0.shared().latency.load(Ordering::Relaxed)
    }

    fn activate(&mut self, sample_rate: f64) {
        let (shared, audio) = self.0.parts_mut();
        audio.activate(shared, sample_rate)
    }

    fn process_block(&mut self, in_l: &[f32], in_r: &[f32], out_l: &mut [f32], out_r: &mut [f32]) {
        let (shared, audio) = self.0.parts_mut();
        audio.process_block(shared, in_l, in_r, out_l, out_r)
    }
}

// clap_plugin vtable

unsafe extern "C" fn plugin_activate(
    plugin: *const ClapPlugin,
    sample_rate: f64,
    _min_frames: u32,
    _max_frames: u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        Plugin::audio_of(plugin).activate(Plugin::shared_of(plugin), sample_rate);
        true
    })
}

unsafe extern "C" fn plugin_deactivate(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        Plugin::audio_of(plugin).deactivate();
    })
}

unsafe extern "C" fn plugin_reset(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        Plugin::audio_of(plugin).deactivate();
    })
}

unsafe extern "C" fn plugin_process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    clap_abi::guarded_process(plugin, process, || {
        const CLAP_PROCESS_CONTINUE: i32 = 1;
        let shared = Plugin::shared_of(plugin);
        let inst = Plugin::audio_of(plugin);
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
                shared.set_value(ev.param_id, ev.value);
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

// clap.audio-ports: one stereo input, one stereo output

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
        Plugin::shared_of(plugin).latency.load(Ordering::Relaxed)
    })
}

static LATENCY_EXT: ClapPluginLatency = ClapPluginLatency { get: latency_get };

// clap.params

static PARAMS_EXT: ClapPluginParams = Plugin::params_ext();

// clap.state: magic+version, then every param's f64 in
// id order

const STATE_MAGIC: u32 = 0x5341_5455; // "SATU"
const STATE_VERSION: u32 = 1;

static STATE_EXT: ClapPluginState = Plugin::f64_state_ext::<STATE_MAGIC, STATE_VERSION>();

// Descriptor, factory, entry point

const PLUGIN_ID: &CStr = c"com.slimphonic.saturation";

static PLUGIN_INFO: PluginInfo = PluginInfo {
    id: PLUGIN_ID,
    name: c"Slim Saturation",
    vendor: c"Slimphonic",
    version: c"0.1.0",
    description: c"A character-driven saturation/distortion effect: six voiced models (Tube, Tape, Transistor, Diode, Digital Clip, Crush), ADAA + oversampling anti-aliasing, and an editable custom curve mode",
    features: &[c"audio-effect", c"distortion"],
};

fn new_plugin(host: *const ClapHost, desc: *const ClapPluginDescriptor) -> ClapPlugin {
    ClapPlugin {
        desc,
        plugin_data: new_instance(host).into_plugin_data(),
        init: returns_true,
        destroy: Plugin::destroy,
        activate: plugin_activate,
        deactivate: plugin_deactivate,
        start_processing: returns_true,
        stop_processing: does_nothing,
        reset: plugin_reset,
        process: plugin_process,
        get_extension: plugin_get_extension,
        on_main_thread: does_nothing,
    }
}

clap_plugin_support::single_plugin_entry!(info: PLUGIN_INFO, create: new_plugin);

// Plugin-level behavior tests, pure Rust, no CLAP FFI.

#[cfg(test)]
mod tests {
    use super::*;

    fn instance_with_params(sample_rate: f64, params: &[(u32, f64)]) -> PluginInstance {
        let mut inst = PluginInstance::new();
        for &(id, value) in params {
            inst.set_value(id, value);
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
        inst.set_value(PARAM_DRIVE_DB, 12.0);
        run_sine(&mut inst, 200.0, 48_000.0, 256);
        assert_eq!(inst.custom_rebuilds(), 1);

        inst.set_value(PARAM_CUSTOM_TENSION, 0.5);
        run_sine(&mut inst, 200.0, 48_000.0, 256);
        assert_eq!(inst.custom_rebuilds(), 2);
        inst.set_value(PARAM_CUSTOM_POINT_VALUE_BASE + 2, 0.9);
        inst.set_value(PARAM_CUSTOM_POINT_KIND_BASE + 3, 1.0);
        run_sine(&mut inst, 200.0, 48_000.0, 256);
        assert_eq!(inst.custom_rebuilds(), 3, "several changes, one rebuild");
        run_sine(&mut inst, 200.0, 48_000.0, 256);
        assert_eq!(inst.custom_rebuilds(), 3);

        // Leaving and re-entering Custom starts a fresh shaper, which must be
        // rebuilt even though no curve param changed.
        inst.set_value(PARAM_CUSTOM_ENABLED, 0.0);
        run_sine(&mut inst, 200.0, 48_000.0, 256);
        inst.set_value(PARAM_CUSTOM_ENABLED, 1.0);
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
            reference.set_value(PARAM_CUSTOM_TENSION, -0.4);
            if block == 10 {
                for inst in [&mut skipping, &mut reference] {
                    inst.set_value(PARAM_CUSTOM_POINT_VALUE_BASE + 4, 0.2);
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
            inst.set_value(id, value);
        }
        // Round-trip through the real save/load logic with a `Vec<u8>`
        // stand-in for the CLAP stream.
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&STATE_MAGIC.to_le_bytes());
        bytes.extend_from_slice(&STATE_VERSION.to_le_bytes());
        for index in 0..TOTAL_PARAM_COUNT {
            let id = index;
            bytes.extend_from_slice(&inst.value(id).unwrap().to_le_bytes());
        }

        let loaded = PluginInstance::new();
        let magic = u32::from_le_bytes(bytes[0..4].try_into().unwrap());
        let version = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
        assert_eq!(magic, STATE_MAGIC);
        assert_eq!(version, STATE_VERSION);
        let mut offset = 8;
        for index in 0..TOTAL_PARAM_COUNT {
            let id = index;
            let value = f64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap());
            loaded.set_value(id, value);
            offset += 8;
        }

        for &(id, expected) in &test_values {
            assert!(
                (loaded.value(id).unwrap() - expected).abs() < 1e-9,
                "param {id} did not round-trip: expected {expected}, got {:?}",
                loaded.value(id)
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
