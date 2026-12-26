//! The bundled saturation/distortion effect, a CLAP effect in Rust built
//! on `crates/waveshaping`/`biquad`/`curve`/`mix_law`. Seven character
//! models (`dsp::Character`), the last a free-drawn Custom curve with a
//! tension per segment, each ADAA-antialiased and always oversampled
//! (2x in playback, 4x when Export renders offline; except Crush). No `clap.gui`; `src/ui/saturation_ui.rs`
//! is the panel.
//!
//! Rebuild after editing:
//!   scripts/ritual.sh rebuild-clap saturation
//!
//! Every parameter is a plain atomic read fresh each block; the one
//! allocation is switching Character (`dsp::ActiveCurve::switch_to`), a
//! rare user-initiated event.
//!
//! Main-thread callbacks (`state_load`, `params.*`, `latency.get`) touch
//! only atomics; the DSP state is the audio thread's alone (see
//! `Instance`).

mod dsp;

use clap_abi::*;
use clap_plugin_support::{
    does_nothing, ext, ext_lookup, port_channels, returns_true, stereo_slices, stereo_slices_mut,
    AudioPort, Instance, LatencyCell, ParamEvents, ParamSpec, PluginAudioPorts, PluginInfo,
    PluginLatency, PluginParams, PluginRender, RenderMode, SegmentWalker, SleepGap,
};
use dsp::{Character, CurveKind, Oversampling, RmsFollower, SaturationChannel};
use smoothing::OnePoleSmoother;
use std::borrow::Cow;
use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicU32, Ordering};
use waveshaping::{
    default_custom_curve_slot, CUSTOM_CURVE_MAX_POINTS, CUSTOM_CURVE_MIN_POINTS,
    DEFAULT_CUSTOM_CURVE,
};

// Parameter identity

const PARAM_CHARACTER: u32 = 0;
const PARAM_DRIVE_DB: u32 = 1;
const PARAM_TONE: u32 = 2;
const PARAM_MIX: u32 = 3;
const PARAM_OUTPUT_DB: u32 = 4;
const PARAM_AUTO_GAIN: u32 = 5;
const PARAM_PUNISH: u32 = 6;
/// How many of the Custom curve's point slots are live
/// (`CUSTOM_CURVE_MIN_POINTS..=CUSTOM_CURVE_MAX_POINTS`).
const PARAM_CUSTOM_POINTS: u32 = 7;
/// Point slot `i`'s In (input level) is `PARAM_CUSTOM_SLOT_BASE + 3 * i`,
/// its Out the next id and its Tension (the bend of the segment to the
/// next point) the one after. Slots at or past the live count are
/// ignored.
const PARAM_CUSTOM_SLOT_BASE: u32 = 8;
const TOTAL_PARAM_COUNT: u32 = PARAM_CUSTOM_SLOT_BASE + 3 * CUSTOM_CURVE_MAX_POINTS as u32;

/// Which field of a Custom curve point slot a param id addresses.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SlotField {
    In,
    Out,
    Tension,
}

/// `(slot, field)` for a Custom curve point param id, `None` for any
/// other id.
fn custom_slot_param(id: u32) -> Option<(usize, SlotField)> {
    let offset = id.checked_sub(PARAM_CUSTOM_SLOT_BASE)?;
    let slot = (offset / 3) as usize;
    if slot >= CUSTOM_CURVE_MAX_POINTS {
        return None;
    }
    let field = match offset % 3 {
        0 => SlotField::In,
        1 => SlotField::Out,
        _ => SlotField::Tension,
    };
    Some((slot, field))
}

/// The fixed parameters in id order (everything before the Custom curve
/// point slots): name, module, range and default.
static PARAM_SPECS: [ParamSpec; PARAM_CUSTOM_SLOT_BASE as usize] = [
    // Tape (index 1), a neutral default.
    ParamSpec::choice_in("Character", "Character", &dsp::CHARACTER_NAMES, 1),
    ParamSpec::in_module("Character", "Drive", DRIVE_MIN_DB, DRIVE_MAX_DB, 6.0),
    ParamSpec::in_module("Output", "Tone", -100.0, 100.0, 0.0),
    ParamSpec::in_module("Output", "Mix", 0.0, 100.0, 100.0),
    ParamSpec::in_module("Output", "Output", OUTPUT_MIN_DB, OUTPUT_MAX_DB, 0.0),
    ParamSpec::switch_in("Output", "Auto-Gain", false),
    ParamSpec::switch_in("Character", "Punish", false),
    ParamSpec::in_module(
        "Custom Curve",
        "Curve Points",
        CUSTOM_CURVE_MIN_POINTS as f64,
        CUSTOM_CURVE_MAX_POINTS as f64,
        DEFAULT_CUSTOM_CURVE.len() as f64,
    )
    .stepped(),
];

/// Every parameter: the fixed table, then the Custom curve's point slots (named per slot in
/// `Shared::names`).
fn param_spec(id: u32) -> Option<ParamSpec> {
    let Some((slot, field)) = custom_slot_param(id) else {
        return PARAM_SPECS.get(id as usize).cloned();
    };
    let (input, output, tension) = default_custom_curve_slot(slot);
    let default = match field {
        SlotField::In => input,
        SlotField::Out => output,
        SlotField::Tension => tension,
    };
    Some(ParamSpec::in_module(
        "Custom Curve",
        "",
        -1.0,
        1.0,
        default as f64,
    ))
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

/// What both threads touch: atomics (and other `Sync` state) only.
struct Shared {
    /// The latency in effect, published by `activate` and `process` for
    /// `latency.get` (main thread).
    latency: LatencyCell,
    /// Offline (Export) renders oversample 4x instead of 2x.
    render: RenderMode,
    character: AtomicF32,
    drive_db: AtomicF32,
    tone: AtomicF32,
    mix_pct: AtomicF32,
    output_db: AtomicF32,
    auto_gain: AtomicF32,
    punish: AtomicF32,
    custom_point_count: AtomicF32,
    /// Per point slot: In, Out, Tension.
    custom_slots: [[AtomicF32; 3]; CUSTOM_CURVE_MAX_POINTS],
    /// Bumped (after the store) by every Custom curve param change, so the
    /// audio thread re-samples the curve only when it actually changed.
    custom_curve_generation: AtomicU32,
}

impl Shared {
    /// Release pairs with the audio thread's Acquire load: seeing the new
    /// generation implies seeing the value stored just before it.
    fn bump_custom_curve_generation(&self) {
        self.custom_curve_generation.fetch_add(1, Ordering::Release);
    }

    fn custom_slot(&self, slot: usize, field: SlotField) -> &AtomicF32 {
        &self.custom_slots[slot][field as usize]
    }

    /// The Custom curve as the params hold it, sanitized into `out`
    /// (`waveshaping::sanitize_custom_curve`); returns the point count.
    /// Allocation-free, for the audio thread.
    fn custom_points(&self, out: &mut [curve::CurvePoint; CUSTOM_CURVE_MAX_POINTS]) -> usize {
        let count = (self.custom_point_count.get().round() as usize)
            .clamp(CUSTOM_CURVE_MIN_POINTS, CUSTOM_CURVE_MAX_POINTS);
        let raw: [(f32, f32, f32); CUSTOM_CURVE_MAX_POINTS] = std::array::from_fn(|i| {
            let [input, output, tension] = &self.custom_slots[i];
            (input.get(), output.get(), tension.get())
        });
        waveshaping::sanitize_custom_curve(&raw[..count], out)
    }
}

impl PluginRender for Shared {
    fn render_mode(&self) -> &RenderMode {
        &self.render
    }
}

impl PluginLatency for Shared {
    fn latency(&self) -> &LatencyCell {
        &self.latency
    }
}

impl PluginParams for Shared {
    const COUNT: u32 = TOTAL_PARAM_COUNT;

    fn spec(id: u32) -> Option<ParamSpec> {
        param_spec(id)
    }

    fn names(id: u32) -> Option<(Cow<'static, str>, Cow<'static, str>)> {
        let Some((slot, field)) = custom_slot_param(id) else {
            let spec = param_spec(id)?;
            return Some((spec.name.into(), spec.module.into()));
        };
        let what = match field {
            SlotField::In => "In",
            SlotField::Out => "Out",
            SlotField::Tension => "Tension",
        };
        Some((
            format!("Curve Point {} {what}", slot + 1).into(),
            "Custom Curve".into(),
        ))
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
            PARAM_CUSTOM_POINTS => {
                self.custom_point_count.set(value as f32);
                self.bump_custom_curve_generation();
            }
            _ => {
                if let Some((slot, field)) = custom_slot_param(id) {
                    self.custom_slot(slot, field).set(value as f32);
                    self.bump_custom_curve_generation();
                }
            }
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
            PARAM_CUSTOM_POINTS => self.custom_point_count.get() as f64,
            _ => {
                let (slot, field) = custom_slot_param(id)?;
                self.custom_slot(slot, field).get() as f64
            }
        })
    }

    fn value_to_text(id: u32, value: f64) -> Option<String> {
        if custom_slot_param(id).is_some() {
            return Some(format!("{value:.2}"));
        }
        Some(match id {
            PARAM_DRIVE_DB | PARAM_OUTPUT_DB => format!("{value:+.1} dB"),
            PARAM_TONE => format!("{value:+.0}"),
            PARAM_MIX => format!("{value:.0}%"),
            _ => Self::spec(id)?.text(value),
        })
    }
}

/// What only the audio-thread callbacks touch (see `Instance::audio_of`).
struct AudioState {
    sample_rate: f64,
    /// Fixed per activation (`activate`).
    oversampling: Oversampling,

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
    /// The frames the host let the plugin sleep (`SleepGap`).
    sleep_gap: SleepGap,
    /// This block's own `(time, param_id, value)` events, collected once.
    events: ParamEvents,
}

impl AudioState {
    /// Applies `params` (indices into this block's events) to the atomics.
    fn apply_params(&mut self, shared: &Shared, params: std::ops::Range<usize>) {
        for &(_, id, value) in &self.events[params] {
            shared.apply_value(id, value);
        }
    }

    /// After the host let it sleep (quiet in and out, at least a tenth of
    /// a second): Auto-Gain stands where the silence would have taken it
    /// (both loudness followers empty, the ratio at its floor), not where
    /// it was when the plugin stopped.
    fn catch_up(&mut self, shared: &Shared) {
        self.dry_rms.reset();
        self.wet_rms.reset();
        let rest = if shared.auto_gain.get() >= 0.5 {
            dsp::AUTO_GAIN_MIN
        } else {
            1.0
        };
        self.auto_gain_smoother.snap(rest);
    }

    fn activate(&mut self, shared: &Shared, sample_rate: f64) {
        self.sample_rate = sample_rate.max(1.0);
        let sr = self.sample_rate as f32;
        let kind = CurveKind::resolve(Character::from_param(shared.character.get()));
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
        self.sleep_gap.forget();
        // Fixed until the next activation; a render-mode change asks the host for one.
        self.oversampling = Oversampling::for_render(shared.render.is_offline());
        let latency = self.oversampling.latency_samples();
        self.left.dry_delay = dsp::AlignDelay::new(latency);
        self.right.dry_delay = dsp::AlignDelay::new(latency);
        self.left.driven_delay = dsp::AlignDelay::new(latency);
        self.right.driven_delay = dsp::AlignDelay::new(latency);
        self.left.crush_delay = dsp::AlignDelay::new(latency);
        self.right.crush_delay = dsp::AlignDelay::new(latency);
        shared.latency.set(latency);
    }

    fn deactivate(&mut self) {
        self.left.reset();
        self.right.reset();
        self.dry_rms.reset();
        self.wet_rms.reset();
        self.sleep_gap.forget();
    }

    /// The host's `reset` (every Stop): the DSP memory is cleared, so Auto-Gain stands at its
    /// rest as after a sleep, not where the last loud passage left it.
    fn reset(&mut self, shared: &Shared) {
        self.deactivate();
        self.catch_up(shared);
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
        let desired_kind = CurveKind::resolve(character);
        if desired_kind != self.current_curve_kind {
            self.left.curve.switch_to(desired_kind);
            self.right.curve.switch_to(desired_kind);
            self.current_curve_kind = desired_kind;
            self.built_custom_generation = None;
        }
        let is_crush = character == Character::Crush;

        let generation = shared.custom_curve_generation.load(Ordering::Acquire);
        if character == Character::Custom && self.built_custom_generation != Some(generation) {
            let mut points = [curve::CurvePoint {
                id: 0,
                time: 0.0,
                value: 0.0,
                tension: 0.0,
                kind: curve::PointKind::Smooth,
            }; CUSTOM_CURVE_MAX_POINTS];
            let count = shared.custom_points(&mut points);
            self.left.curve.rebuild_custom(&points[..count]);
            self.right.curve.rebuild_custom(&points[..count]);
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

        let oversampling = self.oversampling;
        let needs_dc_block = character.needs_dc_block();
        let slope = self.left.curve.small_signal_slope();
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
            let drive_linear = decibel::db_to_gain(self.drive_smoother.tick());
            let x_l = in_l[i];
            let x_r = in_r[i];
            let driven_l = x_l * drive_linear;
            let driven_r = x_r * drive_linear;

            let (raw_wet_l, raw_wet_r) = if is_crush {
                let crushed_l = self.left.bitcrusher.process(driven_l.clamp(-1.0, 1.0));
                let crushed_r = self.right.bitcrusher.process(driven_r.clamp(-1.0, 1.0));
                (
                    self.left.crush_delay.push(crushed_l),
                    self.right.crush_delay.push(crushed_r),
                )
            } else {
                (
                    dsp::process_waveshaped(
                        &mut self.left,
                        driven_l,
                        oversampling,
                        needs_dc_block,
                        slope,
                    ),
                    dsp::process_waveshaped(
                        &mut self.right,
                        driven_r,
                        oversampling,
                        needs_dc_block,
                        slope,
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
            let output_linear = decibel::db_to_gain(self.output_smoother.tick());

            // The dry waits as long as the wet path, or Mix would comb.
            let dry_l = self.left.dry_delay.push(x_l);
            let dry_r = self.right.dry_delay.push(x_r);
            out_l[i] = (dry_l * dry_gain + wet_l * wet_gain) * output_linear;
            out_r[i] = (dry_r * dry_gain + wet_r * wet_gain) * output_linear;
        }
    }
}

/// The instance behind `plugin_data`: `Shared` for every callback,
/// `AudioState` for the audio-thread ones (see `Instance`).
type Plugin = Instance<Shared, AudioState>;

fn new_instance(host: *const ClapHost) -> Plugin {
    // A placeholder rate; real sizing happens in `activate()`.
    let sample_rate = 48_000.0f32;
    let default_kind = CurveKind::resolve(Character::from_param(
        PARAM_SPECS[PARAM_CHARACTER as usize].default as f32,
    ));
    let default = |id: u32| AtomicF32::new(PARAM_SPECS[id as usize].default as f32);
    Instance::new(
        host,
        Shared {
            latency: LatencyCell::new(0),
            render: RenderMode::default(),
            character: default(PARAM_CHARACTER),
            drive_db: default(PARAM_DRIVE_DB),
            tone: default(PARAM_TONE),
            mix_pct: default(PARAM_MIX),
            output_db: default(PARAM_OUTPUT_DB),
            auto_gain: default(PARAM_AUTO_GAIN),
            punish: default(PARAM_PUNISH),
            custom_point_count: default(PARAM_CUSTOM_POINTS),
            custom_slots: std::array::from_fn(|slot| {
                let (input, output, tension) = default_custom_curve_slot(slot);
                [input, output, tension].map(AtomicF32::new)
            }),
            custom_curve_generation: AtomicU32::new(0),
        },
        AudioState {
            sample_rate: sample_rate as f64,
            oversampling: Oversampling::X2,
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
            sleep_gap: SleepGap::default(),
            events: ParamEvents::new(),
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

    fn custom_rebuilds(&mut self) -> u32 {
        self.0.audio_mut().custom_rebuilds
    }

    fn current_latency_samples(&self) -> u32 {
        self.0.shared().latency.get()
    }

    fn activate(&mut self, sample_rate: f64) {
        let (shared, audio) = self.0.parts_mut();
        audio.activate(shared, sample_rate)
    }

    fn process_block(&mut self, in_l: &[f32], in_r: &[f32], out_l: &mut [f32], out_r: &mut [f32]) {
        let (shared, audio) = self.0.parts_mut();
        audio.process_block(shared, in_l, in_r, out_l, out_r)
    }

    fn reset(&mut self) {
        let (shared, audio) = self.0.parts_mut();
        audio.reset(shared)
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
        let shared = Plugin::shared_of(plugin);
        Plugin::audio_of(plugin).activate(shared, sample_rate);
        shared.render.set_active(true);
        true
    })
}

unsafe extern "C" fn plugin_deactivate(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        Plugin::shared_of(plugin).render.set_active(false);
        Plugin::audio_of(plugin).deactivate();
    })
}

unsafe extern "C" fn plugin_reset(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        Plugin::audio_of(plugin).reset(Plugin::shared_of(plugin));
    })
}

unsafe extern "C" fn plugin_process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    clap_abi::guarded_process(plugin, process, || {
        let shared = Plugin::shared_of(plugin);
        let inst = Plugin::audio_of(plugin);
        let proc = &*process;
        let frame_count = proc.frames_count as usize;

        inst.events.fill(proc.in_events);

        let io = port_channels(proc.audio_inputs, proc.audio_inputs_count, 0, 2)
            .zip(port_channels(
                proc.audio_outputs,
                proc.audio_outputs_count,
                0,
                2,
            ))
            .filter(|_| frame_count > 0);
        let Some((inputs, outputs)) = io else {
            // No audio to render: every event still lands in the atomics.
            inst.apply_params(shared, 0..inst.events.len());
            return CLAP_PROCESS_CONTINUE;
        };
        let (in_l, in_r) = stereo_slices(inputs, frame_count);
        let (out_l, out_r) = stereo_slices_mut(outputs, frame_count);

        if inst.sleep_gap.skipped(proc.steady_time, frame_count as u32) > 0 {
            inst.catch_up(shared);
        }
        let mut walk = SegmentWalker::new(frame_count);
        while let Some(segment) = walk.next(&inst.events) {
            inst.apply_params(shared, segment.params);
            let f = segment.frames;
            inst.process_block(
                shared,
                &in_l[f.clone()],
                &in_r[f.clone()],
                &mut out_l[f.clone()],
                &mut out_r[f],
            );
        }
        // Nothing here outlasts its input by more than its filters'
        // ringing: once input and output are quiet, the host may stop
        // calling until input returns.
        CLAP_PROCESS_CONTINUE_IF_NOT_QUIET
    })
}

unsafe extern "C" fn plugin_get_extension(
    _plugin: *const ClapPlugin,
    id: *const c_char,
) -> *const c_void {
    ext_lookup(
        id,
        &[
            (CLAP_EXT_AUDIO_PORTS, ext(&AUDIO_PORTS_EXT)),
            (CLAP_EXT_PARAMS, ext(&PARAMS_EXT)),
            (CLAP_EXT_STATE, ext(&STATE_EXT)),
            (CLAP_EXT_LATENCY, ext(&LATENCY_EXT)),
            (CLAP_EXT_RENDER, ext(&RENDER_EXT)),
        ],
    )
}

// clap.audio-ports: one stereo input, one stereo output

impl PluginAudioPorts for Shared {
    const INPUTS: &'static [AudioPort] = &[AudioPort::stereo("Input")];
    const OUTPUTS: &'static [AudioPort] = &[AudioPort::stereo("Output")];
}

static AUDIO_PORTS_EXT: ClapPluginAudioPorts = Plugin::audio_ports_ext();

// clap.latency

static LATENCY_EXT: ClapPluginLatency = Plugin::latency_ext();

// clap.render: 4x oversampling for Export

static RENDER_EXT: ClapPluginRender = Plugin::render_ext();

// clap.params

static PARAMS_EXT: ClapPluginParams = Plugin::params_ext();

// clap.state: magic+version, then every param's f64 in
// id order

const STATE_MAGIC: u32 = 0x5341_5455; // "SATU"
/// 3: the Oversampling parameter was removed (fixed 2x, 4x for Export).
const STATE_VERSION: u32 = 3;

static STATE_EXT: ClapPluginState = Plugin::f64_state_ext::<STATE_MAGIC, STATE_VERSION>();

// Descriptor, factory, entry point

const PLUGIN_ID: &CStr = c"com.slimphonic.saturation";

static PLUGIN_INFO: PluginInfo = PluginInfo {
    id: PLUGIN_ID,
    name: c"Slim Saturation",
    vendor: c"Slimphonic",
    version: c"0.1.0",
    description: c"A character-driven saturation/distortion effect: six voiced models (Tube, Tape, Transistor, Diode, Digital Clip, Crush) plus a free-drawn Custom curve, with ADAA + oversampling anti-aliasing",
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

    const CUSTOM: f64 = 6.0;

    fn slot_id(slot: usize, field: SlotField) -> u32 {
        PARAM_CUSTOM_SLOT_BASE + 3 * slot as u32 + field as u32
    }

    /// A tenth of silence leaves Auto-Gain partway down; after a sleep it
    /// stands where the whole silence would have taken it (the floor),
    /// as a plugin that never slept would on the next input.
    #[test]
    fn after_a_sleep_auto_gain_stands_where_the_silence_took_it() {
        let mut inst = PluginInstance::new();
        inst.set_value(PARAM_AUTO_GAIN, 1.0);
        inst.activate(48_000.0);
        let loud: Vec<f32> = (0..4800).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        let quiet = vec![0.0f32; 4800];
        let (mut l, mut r) = (vec![0.0f32; 4800], vec![0.0f32; 4800]);
        inst.process_block(&loud, &loud, &mut l, &mut r);
        inst.process_block(&quiet, &quiet, &mut l, &mut r);
        let (shared, audio) = inst.0.parts_mut();
        assert!(audio.auto_gain_smoother.value() > dsp::AUTO_GAIN_MIN + 0.01);
        audio.catch_up(shared);
        assert_eq!(audio.auto_gain_smoother.value(), dsp::AUTO_GAIN_MIN);
    }

    /// `reset` (every Stop) leaves Auto-Gain at its rest, as a fresh sleep would.
    #[test]
    fn reset_returns_to_the_start_up_state() {
        let mut inst = PluginInstance::new();
        inst.set_value(PARAM_AUTO_GAIN, 1.0);
        inst.activate(48_000.0);
        let loud: Vec<f32> = (0..4800).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        let (mut l, mut r) = (vec![0.0f32; 4800], vec![0.0f32; 4800]);
        inst.process_block(&loud, &loud, &mut l, &mut r);
        inst.reset();
        let (_, audio) = inst.0.parts_mut();
        assert_eq!(audio.auto_gain_smoother.value(), dsp::AUTO_GAIN_MIN);
    }

    /// Tape and Tube at the top of Drive with Punish, fed a hot input, never produce inf or NaN
    /// (the antiderivative's `cosh` overflowed past |x| of 89), and a later quiet block is clean.
    #[test]
    fn tape_and_tube_stay_finite_at_full_drive_and_punish_on_a_hot_input() {
        for character in [0.0, 1.0] {
            let mut inst = instance_with_params(
                48_000.0,
                &[
                    (PARAM_CHARACTER, character),
                    (PARAM_DRIVE_DB, 24.0),
                    (PARAM_PUNISH, 1.0),
                    (PARAM_MIX, 100.0),
                    (PARAM_AUTO_GAIN, 1.0),
                ],
            );
            let n = 4096;
            let hot: Vec<f32> = (0..n).map(|i| (i as f32 * 0.1).sin() * 1.0e4).collect();
            let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
            inst.process_block(&hot, &hot, &mut l, &mut r);
            assert!(
                l.iter().chain(&r).all(|s| s.is_finite()),
                "character {character}: hot burst"
            );
            // A NaN would have latched in the offset mean and survive into quiet input.
            let quiet = vec![0.0f32; n];
            inst.process_block(&quiet, &quiet, &mut l, &mut r);
            assert!(
                l.iter().chain(&r).all(|s| s.is_finite()),
                "character {character}: after"
            );
        }
    }

    #[test]
    fn slot_ids_round_trip_through_custom_slot_param() {
        assert_eq!(Character::Custom.to_param() as f64, CUSTOM);
        for slot in 0..CUSTOM_CURVE_MAX_POINTS {
            for field in [SlotField::In, SlotField::Out, SlotField::Tension] {
                assert_eq!(custom_slot_param(slot_id(slot, field)), Some((slot, field)));
            }
        }
        assert_eq!(custom_slot_param(TOTAL_PARAM_COUNT), None);
        assert_eq!(custom_slot_param(PARAM_CUSTOM_POINTS), None);
        assert_eq!(
            Shared::names(TOTAL_PARAM_COUNT - 1).unwrap().0,
            "Curve Point 16 Tension"
        );
    }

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
        let mut inst = instance_with_params(48_000.0, &[(PARAM_CHARACTER, CUSTOM)]);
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

        inst.set_value(slot_id(0, SlotField::Tension), 0.5);
        run_sine(&mut inst, 200.0, 48_000.0, 256);
        assert_eq!(inst.custom_rebuilds(), 2);
        inst.set_value(slot_id(1, SlotField::Out), 0.4);
        inst.set_value(slot_id(1, SlotField::In), 0.1);
        run_sine(&mut inst, 200.0, 48_000.0, 256);
        assert_eq!(inst.custom_rebuilds(), 3, "several changes, one rebuild");
        run_sine(&mut inst, 200.0, 48_000.0, 256);
        assert_eq!(inst.custom_rebuilds(), 3);

        // Leaving and re-entering Custom starts a fresh shaper, which must be
        // rebuilt even though no curve param changed.
        inst.set_value(PARAM_CHARACTER, 1.0);
        run_sine(&mut inst, 200.0, 48_000.0, 256);
        inst.set_value(PARAM_CHARACTER, CUSTOM);
        run_sine(&mut inst, 200.0, 48_000.0, 256);
        assert_eq!(inst.custom_rebuilds(), 4);
    }

    #[test]
    fn custom_curve_output_matches_rebuilding_every_block() {
        // Skipping unchanged rebuilds must not change the sound. The reference
        // re-applies the same tension before every block, which forces the
        // old rebuild-every-block behavior; both see identical input.
        let params = [
            (PARAM_CHARACTER, CUSTOM),
            (PARAM_DRIVE_DB, 9.0),
            (slot_id(0, SlotField::Tension), -0.4),
            (slot_id(1, SlotField::Out), 0.6),
        ];
        let mut skipping = instance_with_params(48_000.0, &params);
        let mut reference = instance_with_params(48_000.0, &params);
        for block in 0..20 {
            reference.set_value(slot_id(0, SlotField::Tension), -0.4);
            if block == 10 {
                for inst in [&mut skipping, &mut reference] {
                    inst.set_value(slot_id(1, SlotField::Tension), 0.2);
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
    fn zero_percent_mix_is_the_input_delayed_by_the_reported_latency_bit_exact() {
        for (offline, character) in (0..dsp::CHARACTER_COUNT).flat_map(|c| [(false, c), (true, c)])
        {
            let mut inst = PluginInstance::new();
            inst.set_value(PARAM_MIX, 0.0);
            inst.set_value(PARAM_DRIVE_DB, 24.0);
            inst.set_value(PARAM_CHARACTER, character as f64);
            inst.0.shared().render.set(offline);
            inst.activate(48_000.0);
            let latency = inst.current_latency_samples() as usize;
            assert!(latency > 0);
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
                let expected = if i >= latency {
                    in_block[i - latency]
                } else {
                    0.0
                };
                assert_eq!(
                    out_l[i], expected,
                    "left at {i}, offline {offline}, char {character}"
                );
                assert_eq!(
                    out_r[i], expected,
                    "right at {i}, offline {offline}, char {character}"
                );
            }
        }
    }

    /// One mono-in-both-channels pass at the given Mix, Drive 0 dB, Tone
    /// neutral, Auto-Gain off, after a settling block of silence.
    fn mixed(character: u32, mix: f64, offline: bool, input: &[f32]) -> Vec<f32> {
        let mut inst = PluginInstance::new();
        inst.set_value(PARAM_CHARACTER, character as f64);
        inst.set_value(PARAM_DRIVE_DB, 0.0);
        inst.set_value(PARAM_TONE, 0.0);
        inst.set_value(PARAM_AUTO_GAIN, 0.0);
        inst.set_value(PARAM_MIX, mix);
        inst.0.shared().render.set(offline);
        inst.activate(48_000.0);
        let silence = vec![0.0f32; 4096];
        let mut sink_l = vec![0.0f32; 4096];
        let mut sink_r = vec![0.0f32; 4096];
        inst.process_block(&silence, &silence, &mut sink_l, &mut sink_r);
        let mut out_l = vec![0.0f32; input.len()];
        let mut out_r = vec![0.0f32; input.len()];
        inst.process_block(input, input, &mut out_l, &mut out_r);
        out_l
    }

    /// The complex amplitude of `x`'s second half at `freq` (a one-bin DFT).
    fn fundamental(x: &[f32], freq: f32) -> (f32, f32) {
        let w = std::f32::consts::TAU * freq / 48_000.0;
        let start = x.len() / 2;
        let (mut re, mut im) = (0.0f32, 0.0f32);
        for (n, v) in x.iter().enumerate().skip(start) {
            re += v * (w * n as f32).cos();
            im -= v * (w * n as f32).sin();
        }
        (re, im)
    }

    fn magnitude_db((re, im): (f32, f32)) -> f32 {
        10.0 * (re * re + im * im).log10()
    }

    #[test]
    fn a_half_mix_adds_the_aligned_wet_to_the_dry_without_phasing() {
        // Spillover law: at 50 % both paths are at full gain, so the
        // fundamental is the complex sum of the dry and the wet one; a
        // wet path out of step with the dry would not match it.
        for offline in [false, true] {
            for character in 0..dsp::CHARACTER_COUNT as u32 {
                for nominal in [50.0f32, 200.0, 1000.0, 5000.0, 15_000.0] {
                    // A whole number of cycles in the measured half.
                    let freq = (nominal * 8192.0 / 48_000.0).round() * 48_000.0 / 8192.0;
                    let input: Vec<f32> = (0..16_384)
                        .map(|i| (std::f32::consts::TAU * freq * i as f32 / 48_000.0).sin() * 0.05)
                        .collect();
                    let dry = fundamental(&mixed(character, 0.0, offline, &input), freq);
                    let wet = fundamental(&mixed(character, 100.0, offline, &input), freq);
                    let half = fundamental(&mixed(character, 50.0, offline, &input), freq);
                    let angle =
                        (wet.1 * dry.0 - wet.0 * dry.1).atan2(wet.0 * dry.0 + wet.1 * dry.1);
                    assert!(
                        angle.abs() < 0.02,
                        "character {character} at {freq} Hz, offline {offline}: \
                         wet leads the dry by {angle:.3} rad"
                    );
                    let wet_over_dry = (magnitude_db(wet) - magnitude_db(dry)) / 2.0;
                    let expected =
                        magnitude_db(dry) + 20.0 * (1.0 + 10f32.powf(wet_over_dry / 10.0)).log10();
                    assert!(
                        (magnitude_db(half) - expected).abs() < 0.1,
                        "character {character} at {freq} Hz, offline {offline}: \
                         half mix {:.2} dB, in-phase sum {expected:.2} dB",
                        magnitude_db(half)
                    );
                }
            }
        }
    }

    #[test]
    fn the_dc_blocker_leaves_the_linear_part_in_phase() {
        // Tube is a DC-blocked character; at Drive 0 and a quiet level the wet
        // is its linear part, which the offset removal must not turn.
        assert!(Character::Tube.needs_dc_block());
        for offline in [false, true] {
            for nominal in [20.0f32, 50.0] {
                let freq = (nominal * 8192.0 / 48_000.0).round() * 48_000.0 / 8192.0;
                let input: Vec<f32> = (0..16_384)
                    .map(|i| (std::f32::consts::TAU * freq * i as f32 / 48_000.0).sin() * 0.01)
                    .collect();
                let dry = fundamental(&mixed(0, 0.0, offline, &input), freq);
                let wet = fundamental(&mixed(0, 100.0, offline, &input), freq);
                let angle = (wet.1 * dry.0 - wet.0 * dry.1).atan2(wet.0 * dry.0 + wet.1 * dry.1);
                assert!(
                    angle.abs() < 0.02,
                    "{freq} Hz, offline {offline}: wet leads the dry by {angle:.4} rad"
                );
            }
        }
    }

    #[test]
    fn a_half_mix_impulse_response_has_no_comb_notches() {
        // Digital Clip at Drive 0 and a tiny impulse is a unity wet path.
        let mut input = vec![0.0f32; 4096];
        input[100] = 0.01;
        let half = mixed(4, 50.0, false, &input);
        let wet = mixed(4, 100.0, false, &input);
        let at = |response: &[f32], w: f32| {
            let (mut re, mut im) = (0.0f32, 0.0f32);
            for (n, v) in response.iter().enumerate() {
                re += v * (w * n as f32).cos();
                im -= v * (w * n as f32).sin();
            }
            (re * re + im * im).sqrt() / 0.01
        };
        let mut lo = f32::MAX;
        let mut hi = f32::MIN;
        let mut worst = 0.0;
        for k in 0..60 {
            let f = 20.0 * (1000.0f32).powf(k as f32 / 59.0);
            let w = std::f32::consts::TAU * f / 48_000.0;
            // Against the wet path's own response: a dry in step with it
            // adds to it everywhere, a misaligned one leaves notches.
            let db = 20.0 * (at(&half, w) / (1.0 + at(&wet, w))).log10();
            if db < lo {
                lo = db;
                worst = f;
            }
            hi = hi.max(db);
        }
        assert!(
            hi - lo < 0.2,
            "magnitude spans {lo:.2}..{hi:.2} dB (at {worst} Hz lowest)"
        );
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
    fn playback_latency_is_the_2x_oversamplers_and_offline_is_the_4x() {
        let playback = instance_with_params(48_000.0, &[]);
        assert_eq!(
            playback.current_latency_samples(),
            waveshaping::Oversampler2x::latency_samples()
        );
        let mut offline = PluginInstance::new();
        assert!(
            !offline.0.shared().render.set(true),
            "not active yet: no restart"
        );
        offline.activate(48_000.0);
        assert_eq!(
            offline.current_latency_samples(),
            waveshaping::Oversampler4x::latency_samples()
        );
        assert!(offline.current_latency_samples() > playback.current_latency_samples());
    }

    #[test]
    fn oversampling_is_finite_at_both_factors() {
        for offline in [false, true] {
            let mut inst = PluginInstance::new();
            inst.0.shared().render.set(offline);
            for (id, v) in [
                (PARAM_DRIVE_DB, 20.0),
                (PARAM_CHARACTER, 4.0),
                (PARAM_MIX, 100.0),
            ] {
                inst.set_value(id, v);
            }
            inst.activate(48_000.0);
            let (out_l, _) = run_sine(&mut inst, 2000.0, 48_000.0, 2048);
            assert!(out_l.iter().all(|s| s.is_finite()), "offline {offline}");
        }
    }

    #[test]
    fn a_render_mode_change_while_active_asks_the_host_to_restart_and_reports_the_new_latency() {
        use clap_test_host::TestPlugin;
        let plugin = TestPlugin::new(&super::clap_entry, super::PLUGIN_ID);
        let render = unsafe { plugin.extension::<ClapPluginRender>(CLAP_EXT_RENDER) }
            .expect("the plugin supports clap.render");
        assert_eq!(
            plugin.latency(),
            Some(waveshaping::Oversampler2x::latency_samples())
        );
        assert!(unsafe { (render.set)(plugin.ptr(), CLAP_RENDER_OFFLINE) });
        assert_eq!(plugin.restart_requests(), 1);
        unsafe {
            let p = plugin.ptr();
            ((*p).stop_processing)(p);
            ((*p).deactivate)(p);
            assert!(((*p).activate)(p, 48_000.0, 1, 8192));
            assert!(((*p).start_processing)(p));
        }
        assert_eq!(
            plugin.latency(),
            Some(waveshaping::Oversampler4x::latency_samples())
        );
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

    /// A straight identity curve through three points: point 2 at the
    /// origin, both segments at `tension`.
    fn identity_custom_curve(tension: f64) -> Vec<(u32, f64)> {
        vec![
            (PARAM_CHARACTER, CUSTOM),
            (PARAM_CUSTOM_POINTS, 3.0),
            (slot_id(0, SlotField::In), -1.0),
            (slot_id(0, SlotField::Out), -1.0),
            (slot_id(0, SlotField::Tension), tension),
            (slot_id(1, SlotField::In), 0.0),
            (slot_id(1, SlotField::Out), 0.0),
            (slot_id(1, SlotField::Tension), -tension),
            (slot_id(2, SlotField::In), 1.0),
            (slot_id(2, SlotField::Out), 1.0),
            (PARAM_DRIVE_DB, 0.0),
            (PARAM_MIX, 100.0),
        ]
    }

    fn peak_after_settling(out: &[f32]) -> f32 {
        out[1000..].iter().fold(0.0f32, |m, s| m.max(s.abs()))
    }

    fn peak_to_peak(out: &[f32]) -> f32 {
        let max = out[1000..].iter().cloned().fold(f32::MIN, f32::max);
        let min = out[1000..].iter().cloned().fold(f32::MAX, f32::min);
        max - min
    }

    #[test]
    fn a_straight_custom_curve_passes_a_quiet_signal_through() {
        let mut inst = instance_with_params(48_000.0, &identity_custom_curve(0.0));
        let (out_l, _) = run_sine(&mut inst, 200.0, 48_000.0, 4096);
        let peak = peak_after_settling(&out_l);
        assert!((peak - 0.5).abs() < 0.02, "identity curve, peak {peak}");
    }

    #[test]
    fn per_segment_tension_is_applied_to_the_signal() {
        // The same three points, both segments bowed away from the origin,
        // so small signals gain like a soft clip...
        let mut soft = instance_with_params(48_000.0, &identity_custom_curve(0.5));
        let (out, _) = run_sine(&mut soft, 200.0, 48_000.0, 4096);
        let soft_peak = peak_after_settling(&out);
        // ...and the opposite bend squashes them.
        let mut hard = instance_with_params(48_000.0, &identity_custom_curve(-0.5));
        let (out, _) = run_sine(&mut hard, 200.0, 48_000.0, 4096);
        let squashed_peak = peak_after_settling(&out);
        // The curve maps 0.5 to 1 - 0.5^k (k = 2^1.5) and 0.5^k.
        let k = 2f32.powf(1.5);
        let lifted = 1.0 - 0.5f32.powf(k);
        let lowered = 0.5f32.powf(k);
        assert!((soft_peak - lifted).abs() < 0.03, "{soft_peak} vs {lifted}");
        assert!(
            (squashed_peak - lowered).abs() < 0.03,
            "{squashed_peak} vs {lowered}"
        );

        // Only one segment bent: the positive half-wave follows it, the
        // negative stays straight. Peak to peak, since the offset removal
        // recentres the now asymmetric output.
        let mut params = identity_custom_curve(0.0);
        params.push((slot_id(1, SlotField::Tension), -0.5));
        let mut one = instance_with_params(48_000.0, &params);
        let (out, _) = run_sine(&mut one, 200.0, 48_000.0, 4096);
        let span = peak_to_peak(&out);
        assert!((span - (lifted + 0.5)).abs() < 0.04, "{span}");
    }

    #[test]
    fn custom_curve_points_move_along_the_input_axis() {
        // The middle point moved to input 0.25, output 1.
        let mut params = identity_custom_curve(0.0);
        params.push((slot_id(1, SlotField::In), 0.25));
        params.push((slot_id(1, SlotField::Out), 1.0));
        let mut inst = instance_with_params(48_000.0, &params);
        let mut points = [curve::CurvePoint {
            id: 0,
            time: 0.0,
            value: 0.0,
            tension: 0.0,
            kind: curve::PointKind::Smooth,
        }; CUSTOM_CURVE_MAX_POINTS];
        assert_eq!(inst.0.shared().custom_points(&mut points), 3);
        let played: Vec<(f32, f32)> = points[..3].iter().map(|p| (p.time, p.value)).collect();
        assert_eq!(played, [(-1.0, -1.0), (0.25, 1.0), (1.0, 1.0)]);
        // A 0.5 sine's positive peak now holds at 1 and its negative one
        // reads the line from (-1, -1) to (0.25, 1) at -0.5, i.e. -0.2: 1.2
        // peak to peak. The identity curve gives 1.0.
        let (out, _) = run_sine(&mut inst, 200.0, 48_000.0, 4096);
        let span = peak_to_peak(&out);
        assert!(span > 1.15, "{span}");
    }

    #[test]
    fn a_driven_custom_curve_holds_its_end_value_instead_of_dropping_out() {
        // 24 dB of drive pushes a 0.5 sine far past ±1 for many samples in a
        // row; the output must sit at the curve's end, not fall to zero.
        let mut params = identity_custom_curve(0.0);
        params.push((PARAM_DRIVE_DB, 24.0));
        let mut inst = instance_with_params(48_000.0, &params);
        let (out, _) = run_sine(&mut inst, 200.0, 48_000.0, 4096);
        let near_top = out[1000..].iter().filter(|s| s.abs() > 0.9).count();
        assert!(near_top > 1500, "only {near_top} samples near the rail");
    }

    #[test]
    fn a_driven_bass_note_stays_on_the_curve_in_every_blocked_character() {
        // Tube, Diode and Custom (the default soft clip) end near 1: a 40 Hz sine at full level
        // and Drive 24 must not carry its linear part past the curve (it peaked at 5.7).
        // A steep curve (slope 10 at the origin) and Punish must not leak it either.
        let steep: Vec<(u32, f64)> = [(-1.0, -1.0), (-0.1, -1.0), (0.1, 1.0), (1.0, 1.0)]
            .iter()
            .enumerate()
            .flat_map(|(i, &(x, y))| {
                [
                    (slot_id(i, SlotField::In), x),
                    (slot_id(i, SlotField::Out), y),
                    (slot_id(i, SlotField::Tension), 0.0),
                ]
            })
            .chain([(PARAM_CHARACTER, CUSTOM), (PARAM_CUSTOM_POINTS, 4.0)])
            .collect();
        let rows: [(Vec<(u32, f64)>, f32); 5] = [
            (vec![(PARAM_CHARACTER, 0.0)], 1.5),
            (vec![(PARAM_CHARACTER, 3.0)], 1.5),
            (vec![(PARAM_CHARACTER, CUSTOM)], 1.5),
            (vec![(PARAM_CHARACTER, 0.0), (PARAM_PUNISH, 1.0)], 1.1),
            (steep, 1.1),
        ];
        for (n, (extra, limit)) in rows.into_iter().enumerate() {
            let mut params = vec![
                (PARAM_DRIVE_DB, 24.0),
                (PARAM_MIX, 100.0),
                (PARAM_AUTO_GAIN, 0.0),
            ];
            params.extend(extra);
            let mut inst = instance_with_params(48_000.0, &params);
            let input: Vec<f32> = (0..96_000)
                .map(|i| (std::f32::consts::TAU * 40.0 * i as f32 / 48_000.0).sin())
                .collect();
            let (mut l, mut r) = (vec![0.0f32; 96_000], vec![0.0f32; 96_000]);
            inst.process_block(&input, &input, &mut l, &mut r);
            let peak = l[48_000..].iter().fold(0.0f32, |m, s| m.max(s.abs()));
            assert!(peak < limit, "row {n}: peak {peak}");
        }
    }

    #[test]
    fn a_character_without_offset_removal_leaves_no_offset_behind() {
        // Tube builds an offset, Tape (unblocked) runs, and Tube back in silence stays silent.
        let mut inst = instance_with_params(
            48_000.0,
            &[
                (PARAM_CHARACTER, 0.0),
                (PARAM_DRIVE_DB, 12.0),
                (PARAM_MIX, 100.0),
                (PARAM_AUTO_GAIN, 0.0),
            ],
        );
        run_sine(&mut inst, 200.0, 48_000.0, 24_000);
        inst.set_value(PARAM_CHARACTER, 1.0);
        run_sine(&mut inst, 200.0, 48_000.0, 4096);
        inst.set_value(PARAM_CHARACTER, 0.0);
        let quiet = vec![0.0f32; 4096];
        let (mut l, mut r) = (vec![0.0f32; 4096], vec![0.0f32; 4096]);
        inst.process_block(&quiet, &quiet, &mut l, &mut r);
        let peak = l[512..].iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!(peak < 0.01, "{peak} left after the switch");
    }

    #[test]
    fn silence_after_sound_on_an_off_centre_curve_falls_under_the_sleep_limit() {
        // The curve's centre sits at 0.3: its offset is all that is left in silence, and the
        // mean that removes it must reach it, or the plugin never sleeps.
        let mut params = identity_custom_curve(0.0);
        params.push((slot_id(1, SlotField::Out), 0.3));
        let mut inst = instance_with_params(48_000.0, &params);
        run_sine(&mut inst, 200.0, 48_000.0, 48_000);
        let n = 8 * 48_000;
        let quiet = vec![0.0f32; n];
        let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
        inst.process_block(&quiet, &quiet, &mut l, &mut r);
        let left = l[n - 48_000..].iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!(
            left <= clap_plugin_support::QUIET_PEAK,
            "{left} left in silence"
        );
    }

    #[test]
    fn a_fresh_custom_curve_is_the_default_soft_clip() {
        let mut inst = instance_with_params(
            48_000.0,
            &[
                (PARAM_CHARACTER, CUSTOM),
                (PARAM_DRIVE_DB, 0.0),
                (PARAM_MIX, 100.0),
            ],
        );
        let (out_l, _) = run_sine(&mut inst, 200.0, 48_000.0, 4096);
        let peak = peak_after_settling(&out_l);
        assert!(peak > 0.6 && peak < 1.0, "soft clip lifts 0.5, got {peak}");
    }
}

#[cfg(test)]
mod standard_tests {
    /// `#[cfg(test)]`-only counting allocator (`crates/alloc_counter`).
    #[global_allocator]
    static ALLOC_COUNTER: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

    clap_test_host::standard_plugin_tests! {
        entry: &super::clap_entry, id: super::PLUGIN_ID, instrument: false,
        shared: super::Shared,
        step: (super::PARAM_MIX, 0.0),
    }
}

#[cfg(test)]
mod render_pin_tests {
    use super::*;

    /// A 440 Hz sine at -12 dBFS through the plugin at +12 dB Drive, fully wet: 100 ms, in
    /// blocks of 256 so the smoothers and the oversampler run as they do live.
    fn render(character: f64) -> (Vec<f32>, Vec<f32>) {
        let mut inst = PluginInstance::new();
        for (id, v) in [
            (PARAM_CHARACTER, character),
            (PARAM_DRIVE_DB, 12.0),
            (PARAM_MIX, 100.0),
        ] {
            inst.set_value(id, v);
        }
        inst.activate(48_000.0);
        let x: Vec<f32> = (0..4800)
            .map(|i| 0.251 * (std::f32::consts::TAU * 440.0 * i as f32 / 48_000.0).sin())
            .collect();
        let (mut l, mut r) = (vec![0.0f32; x.len()], vec![0.0f32; x.len()]);
        for ((xi, li), ri) in x.chunks(256).zip(l.chunks_mut(256)).zip(r.chunks_mut(256)) {
            inst.process_block(xi, xi, li, ri);
        }
        (l, r)
    }

    /// What each pin below holds: the rendered bits of one mode on the fixed input above,
    /// so a change that moves a mode's sound shows here.
    fn hash(character: f64) -> u64 {
        let (l, r) = render(character);
        l.iter().chain(&r).fold(0xcbf2_9ce4_8422_2325u64, |h, v| {
            (h ^ u64::from(v.to_bits())).wrapping_mul(0x100_0000_01b3)
        })
    }

    /// Per system: the platform's C maths library rounds the last bit differently.
    fn pin(linux: u64, windows: u64) -> u64 {
        if cfg!(windows) {
            windows
        } else {
            linux
        }
    }

    #[test]
    fn the_tube_renders_to_its_pinned_bits() {
        // Tube and Custom pin the offset's removal: a slow mean of the distortion (0.5 Hz).
        assert_eq!(hash(0.0), pin(0x4fc8fbf064ee309d, 0xba5dfd786c7dbcc1));
    }

    #[test]
    fn the_tape_renders_to_its_pinned_bits() {
        assert_eq!(hash(1.0), pin(0x85bbded749d20b25, 0x060797131c6f3e2d));
    }

    #[test]
    fn the_transistor_renders_to_its_pinned_bits() {
        assert_eq!(hash(2.0), pin(0xfb6c33e795714069, 0x9f5d9f03a4b8763d));
    }

    #[test]
    fn the_custom_curve_renders_to_its_pinned_bits() {
        assert_eq!(hash(6.0), pin(0x600862b17af957a1, 0x1c852418d4eaa899));
    }
}
