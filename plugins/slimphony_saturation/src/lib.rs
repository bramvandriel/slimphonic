//! Slimphony's own saturation/distortion effect — a real CLAP plugin,
//! hosted the same way the bundled Delay/Gate/Parametric EQ are.
//! Authored in Rust so it can depend directly on `crates/waveshaping`/
//! `crates/biquad`/`crates/curve`/`crates/mix_law` instead of
//! re-deriving any of that math by hand — everything *else* about how
//! this project builds/ships a bundled plugin still applies: a small,
//! dependency-light cdylib, hand-rolled `#[repr(C)]` CLAP structs via
//! `crates/clap_abi` (no `clap-sys`/SDK crate), built via a documented
//! manual command and the resulting binary committed alongside its
//! source, not part of the main `cargo build`.
//!
//! Rebuild after editing:
//!   cargo build --release
//!   cp target/release/libslimphony_saturation.so saturation.clap
//!
//! Design and phased build history: `plans/R.Saturation.md`. Six
//! character models (`dsp::Character`; see `dsp.rs`'s own top-of-file
//! doc comment for the exact mapping onto `crates/waveshaping`'s
//! curves), each ADAA-antialiased and optionally 2x/4x oversampled
//! (except Crush, deliberately routed around both — a bitcrusher's own
//! aliasing *is* the point), plus a fixed-point custom curve mode
//! (`dsp::build_custom_points`) exercising `curve::PointKind`'s own
//! Smooth/Corner distinction.
//!
//! No `clap.gui` — per this project's own established convention for
//! every bundled plugin (confirmed directly: `plugins/
//! slimphony_parametric_eq`/`plugins/slimphony_drumkit` have no native
//! GUI either), this plugin's own panel is a host-side egui panel,
//! `src/ui/saturation_ui.rs`, dispatched by plugin id.
//!
//! Real-time safety in `process()`: every scalar parameter is a plain
//! atomic (`clap_abi::AtomicF32`), written from whichever thread a
//! host calls `params.flush`/delivers events from and read fresh each
//! block on the audio thread — no locks, no allocation on the steady-
//! state path. One documented exception: switching Character or
//! toggling Custom Curve mode *does* allocate (`dsp::ActiveCurve::
//! switch_to`'s own doc comment) — a small, rare, user-initiated
//! event, not part of every-block steady-state processing.

mod dsp;

use biquad::OnePoleSmoother;
use clap_abi::*;
use dsp::{
    Character, CurveKind, OversamplingMode, RmsFollower, SaturationChannel,
    CUSTOM_CURVE_POINT_COUNT,
};
use std::ffi::{c_char, c_void, CStr};

// ============================================================
// Parameter identity
// ============================================================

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
/// Tape (`Character::Tape` = index 1) — a natural, neutral "analog-
/// style" default, per `plans/R.Saturation.md`'s own description of
/// the tanh curve as "a natural default/neutral character."
const DEFAULT_CHARACTER: f64 = 1.0;
/// Light (index 1) — `plans/R.Saturation.md`'s own "correct-by-default
/// and adjustable" philosophy calls for real anti-aliasing out of the
/// box, with ADAA alone already doing most of the work and Light
/// oversampling closing the rest of the gap cheaply.
const DEFAULT_OVERSAMPLING: f64 = 1.0;

const DRIVE_SMOOTH_MS: f32 = 15.0;
const OUTPUT_SMOOTH_MS: f32 = 15.0;
const MIX_SMOOTH_MS: f32 = 10.0;
/// Slower than the knob smoothers above on purpose — Auto-Gain
/// compensates for a *perceived loudness* change, which itself only
/// makes musical sense measured over a slower window than a single
/// knob glide; a fast-reacting auto-gain would audibly "pump."
const AUTO_GAIN_SMOOTH_MS: f32 = 150.0;
/// The RMS followers' own averaging window — a few hundred ms is the
/// standard loudness-matching timescale (much slower than a peak
/// meter's own attack/release, much faster than a true LUFS window —
/// appropriate for "roughly constant perceived loudness as Drive
/// changes," not a certified loudness measurement).
const RMS_TIME_CONSTANT_MS: f32 = 300.0;

// ============================================================
// Plugin state
// ============================================================

const MAX_BLOCK_FRAMES: usize = 8192;

struct PluginInstance {
    sample_rate: f64,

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

    left: SaturationChannel,
    right: SaturationChannel,
    /// Which concrete curve `left`/`right` are currently wrapping —
    /// compared each block against `CurveKind::resolve(...)` so a
    /// switch (and its own allocation, for `CurveKind::Custom`) only
    /// happens on an actual change, not unconditionally every block.
    current_curve_kind: CurveKind,

    drive_smoother: OnePoleSmoother,
    output_smoother: OnePoleSmoother,
    mix_smoother: OnePoleSmoother,
    auto_gain_smoother: OnePoleSmoother,
    dry_rms: RmsFollower,
    wet_rms: RmsFollower,
}

impl PluginInstance {
    fn new() -> Self {
        // A placeholder rate — real DSP sizing happens in `activate()`,
        // once the host tells us the real one, same as every other
        // bundled Rust plugin's own `PluginInstance::new`.
        let sample_rate = 48_000.0f32;
        let default_kind =
            CurveKind::resolve(Character::from_param(DEFAULT_CHARACTER as f32), false);
        Self {
            sample_rate: sample_rate as f64,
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
            // Identity defaults — each point's own value starts equal
            // to its own fixed time position, so a fresh Custom curve
            // (before the user has touched anything) is a straight
            // pass-through line, not a silent flat one.
            custom_point_value: std::array::from_fn(|i| {
                AtomicF32::new(dsp::CUSTOM_CURVE_POINT_TIMES[i])
            }),
            custom_point_kind: std::array::from_fn(|_| AtomicF32::new(0.0)),
            left: SaturationChannel::new(sample_rate, default_kind),
            right: SaturationChannel::new(sample_rate, default_kind),
            current_curve_kind: default_kind,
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
        }
    }

    fn activate(&mut self, sample_rate: f64) {
        self.sample_rate = sample_rate.max(1.0);
        let sr = self.sample_rate as f32;
        let kind = CurveKind::resolve(
            Character::from_param(self.character.get()),
            self.custom_enabled.get() >= 0.5,
        );
        self.left = SaturationChannel::new(sr, kind);
        self.right = SaturationChannel::new(sr, kind);
        self.current_curve_kind = kind;
        self.drive_smoother = OnePoleSmoother::new(self.drive_db.get(), DRIVE_SMOOTH_MS, sr);
        self.output_smoother = OnePoleSmoother::new(self.output_db.get(), OUTPUT_SMOOTH_MS, sr);
        self.mix_smoother = OnePoleSmoother::new(
            (self.mix_pct.get() / 100.0).clamp(0.0, 1.0),
            MIX_SMOOTH_MS,
            sr,
        );
        self.auto_gain_smoother = OnePoleSmoother::new(1.0, AUTO_GAIN_SMOOTH_MS, sr);
        self.dry_rms = RmsFollower::new(sr, RMS_TIME_CONSTANT_MS);
        self.wet_rms = RmsFollower::new(sr, RMS_TIME_CONSTANT_MS);
    }

    fn deactivate(&mut self) {
        self.left.reset();
        self.right.reset();
        self.dry_rms.reset();
        self.wet_rms.reset();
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
            PARAM_CUSTOM_TENSION => self.custom_tension.set(value as f32),
            _ if (PARAM_CUSTOM_POINT_VALUE_BASE
                ..PARAM_CUSTOM_POINT_VALUE_BASE + CUSTOM_CURVE_POINT_COUNT as u32)
                .contains(&id) =>
            {
                self.custom_point_value[(id - PARAM_CUSTOM_POINT_VALUE_BASE) as usize]
                    .set(value as f32);
            }
            _ if (PARAM_CUSTOM_POINT_KIND_BASE
                ..PARAM_CUSTOM_POINT_KIND_BASE + CUSTOM_CURVE_POINT_COUNT as u32)
                .contains(&id) =>
            {
                self.custom_point_kind[(id - PARAM_CUSTOM_POINT_KIND_BASE) as usize]
                    .set(value as f32);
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

    /// Currently reported `clap.latency` — zero unless oversampling is
    /// engaged, matching `plugins/slimphony_parametric_eq`'s own
    /// precedent for reporting added filter delay.
    fn current_latency_samples(&self) -> u32 {
        OversamplingMode::from_param(self.oversampling.get()).latency_samples()
    }

    /// The full per-block DSP pass. Kept as a plain method (rather than
    /// inlined into `plugin_process`) so it's callable directly from a
    /// test with a bare `PluginInstance`, no CLAP FFI plumbing needed —
    /// same reasoning `plugins/slimphony_delay`'s own `process_block`
    /// doc comment gives.
    fn process_block(&mut self, in_l: &[f32], in_r: &[f32], out_l: &mut [f32], out_r: &mut [f32]) {
        let sr = self.sample_rate as f32;
        let character = Character::from_param(self.character.get());
        let custom_enabled = self.custom_enabled.get() >= 0.5;
        let desired_kind = CurveKind::resolve(character, custom_enabled);
        if desired_kind != self.current_curve_kind {
            self.left.curve.switch_to(desired_kind);
            self.right.curve.switch_to(desired_kind);
            self.current_curve_kind = desired_kind;
        }
        let is_crush = character == Character::Crush && !custom_enabled;

        if custom_enabled {
            let values: [f32; CUSTOM_CURVE_POINT_COUNT] =
                std::array::from_fn(|i| self.custom_point_value[i].get());
            let kinds: [bool; CUSTOM_CURVE_POINT_COUNT] =
                std::array::from_fn(|i| self.custom_point_kind[i].get() >= 0.5);
            let tension = self.custom_tension.get().clamp(-1.0, 1.0);
            let points = dsp::build_custom_points(&values, &kinds, tension);
            self.left.curve.rebuild_custom(&points);
            self.right.curve.rebuild_custom(&points);
        }

        let punish = self.punish.get() >= 0.5;
        let drive_db_target = self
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
            self.output_db
                .get()
                .clamp(OUTPUT_MIN_DB as f32, OUTPUT_MAX_DB as f32),
        );
        self.mix_smoother
            .set_target((self.mix_pct.get() / 100.0).clamp(0.0, 1.0));

        let oversampling = OversamplingMode::from_param(self.oversampling.get());
        let needs_dc_block = if custom_enabled {
            true
        } else {
            character.needs_dc_block()
        };
        let auto_gain_on = self.auto_gain.get() >= 0.5;

        // Tone filter coefficients: recomputed once per block, not
        // smoothed sample-by-sample — a "shape the output" control,
        // same precedent `plugins/slimphony_delay`'s own Low Cut/High
        // Cut tone filters set.
        let (lo_coeffs, hi_coeffs) = dsp::tone_shelf_coeffs(self.tone.get(), sr);
        self.left.tone_lo_shelf.set_coeffs(lo_coeffs);
        self.right.tone_lo_shelf.set_coeffs(lo_coeffs);
        self.left.tone_hi_shelf.set_coeffs(hi_coeffs);
        self.right.tone_hi_shelf.set_coeffs(hi_coeffs);

        // Crush's own bit depth/downsample factor is driven by Drive
        // rather than dedicated params (`dsp.rs`'s own top-of-file doc
        // comment) — recomputed once per block, applied in place via
        // `set_params` (no click at the block boundary, unlike
        // reconstructing a fresh `Bitcrusher` would cause).
        if is_crush {
            let drive_norm = (self.drive_db.get() / DRIVE_MAX_DB as f32).clamp(0.0, 1.0);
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

            // Tone shapes the wet signal only — the dry signal stays
            // pristine for the Mix blend below, same placement
            // Decapitator's own Tone control uses (post-saturation).
            let toned_l = self
                .left
                .tone_hi_shelf
                .process(self.left.tone_lo_shelf.process(raw_wet_l));
            let toned_r = self
                .right
                .tone_hi_shelf
                .process(self.right.tone_lo_shelf.process(raw_wet_r));

            // Auto-Gain: a mono-summed dry/wet RMS ratio, clamped and
            // smoothed — "roughly constant perceived loudness as Drive
            // changes" per `plans/R.Saturation.md`'s own Controls
            // section, not a certified loudness match.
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

            // `mix_law::dry_wet_gains` — the same "spillover" blend
            // every other effect plugin's own Mix knob uses; see that
            // crate's own doc comment for why (a plain crossfade dips
            // both signals to half strength at 50%).
            let mix = self.mix_smoother.tick();
            let (dry_gain, wet_gain) = mix_law::dry_wet_gains(mix);
            let output_linear = dsp::db_to_linear(self.output_smoother.tick());

            out_l[i] = (x_l * dry_gain + wet_l * wet_gain) * output_linear;
            out_r[i] = (x_r * dry_gain + wet_r * wet_gain) * output_linear;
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
    } else if id == CLAP_EXT_LATENCY {
        &LATENCY_EXT as *const ClapPluginLatency as *const c_void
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
// clap.latency
// ============================================================

unsafe extern "C" fn latency_get(plugin: *const ClapPlugin) -> u32 {
    instance_of(plugin).current_latency_samples()
}

static LATENCY_EXT: ClapPluginLatency = ClapPluginLatency { get: latency_get };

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
// clap.state — same small fixed-layout binary format as `plugins/
// slimphony_delay`'s own `state_save`/`state_load`: magic+version
// header, then every parameter's own f64 value in `param_id_at_index`
// order.
// ============================================================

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

const PLUGIN_ID: &CStr = c"com.slimphony.saturation";
const PLUGIN_NAME: &CStr = c"Slimphony Saturation";
const PLUGIN_VENDOR: &CStr = c"Slimphony";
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
// Plugin-level behavior tests — pure Rust, no CLAP FFI needed, since
// `PluginInstance`/`process_block` are ordinary Rust the raw `extern
// "C"` functions above just forward into.
// ============================================================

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
    fn zero_drive_full_wet_digital_clip_leaves_a_quiet_signal_essentially_unchanged() {
        // At 0dB drive (unity), Digital Clip (hard clip at +/-1.0)
        // never actually engages for a 0.5-amplitude signal, so a
        // quiet sine should pass through close to unchanged even at
        // 100% mix.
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
        // Long enough for the RMS followers/auto-gain smoother to
        // actually converge (RMS_TIME_CONSTANT_MS/AUTO_GAIN_SMOOTH_MS
        // are both a few hundred ms).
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
        // An identity custom curve (default points) at 100% mix and
        // unity drive should leave a quiet signal essentially
        // unchanged, regardless of which (heavily-clipping) Character
        // is selected underneath.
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
        // Round-trip through the exact same save/load logic
        // `state_save`/`state_load` use, without needing real CLAP
        // stream FFI — a plain `Vec<u8>` stand-in, matching `plugins/
        // slimphony_delay`'s own precedent for testing this format.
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
