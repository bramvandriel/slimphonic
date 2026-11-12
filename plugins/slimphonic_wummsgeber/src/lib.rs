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
//! only atomics (see `Shared`).
//!
//! The level curve, one cycle with Mix applied, is also offered to the
//! host as a `clap.mini-curve-display/3` time series (`mini_curve.rs`), so
//! its effect slot shows the duck.
//!
//! Rebuild after editing (never `cp` straight over the `.clap`: a running
//! host has it mapped and dies with SIGBUS; a rename swaps it safely):
//!   scripts/ritual.sh rebuild-clap wummsgeber

mod mini_curve;

use biquad::OnePoleSmoother;
use clap_abi::*;
use clap_plugin_support::{
    does_nothing, ext, ext_lookup, param_values, parse_leading_number, returns_true,
    write_c_string, Instance, ParamEvents, ParamSpec, PluginInfo, PluginParams, SegmentWalker,
};
use crossover::Lr4Crossover;
use std::ffi::{c_char, c_void, CStr};
use wummsgeber_core::{
    cycle_beats_for_rate_index, default_shape_slot, mix_text, WummsgeberEngine, DEFAULT_MIX_DB,
    DEFAULT_SHAPE, MAX_MIX_DB, MAX_SHAPE_POINTS, MIN_SHAPE_POINTS,
};

/// How fast `gain_smoother` chases the engine's stepped curve: short
/// enough that the duck reads as instant, long enough to remove the
/// discontinuity that was clicking ("ticks and high pitched harmonics").
const GAIN_SMOOTH_MS: f32 = 1.0;

// Parameters

const PARAM_RATE: u32 = 0;
/// How deep a level of 0 ducks, stored as a positive dB amount (0 = no
/// ducking, 40 = -40 dB) so the knob turns right for more.
const PARAM_MIX: u32 = 1;
/// 0 = Sync (locked to song position), 1 = Audio (retriggers off the
/// sidechain input).
const PARAM_TRIGGER_MODE: u32 = 2;
/// Audio mode only — the level (dBFS) the detector's own smoothed
/// envelope must cross to fire a new trigger.
const PARAM_SENSITIVITY: u32 = 3;
/// Audio mode only: the detector's level-follower smoothing, exposed as
/// a knob since a fixed detector feels slow on fast material.
const PARAM_SMOOTH: u32 = 4;
/// Audio mode only — the minimum gap between two triggers, so one
/// transient's own decay ripple can't double-fire.
const PARAM_RETRIGGER_GUARD: u32 = 5;
/// How many of the shape's point slots are live (`MIN_SHAPE_POINTS..=
/// MAX_SHAPE_POINTS`).
const PARAM_SHAPE_POINTS: u32 = 6;
/// Point slot `i`'s Time is `PARAM_SHAPE_BASE + 3 * i`, its Level the
/// next id and its Tension the one after. Slots at or past the live
/// count are ignored.
const PARAM_SHAPE_BASE: u32 = 7;
/// Plays the whole curve later, in percent of the cycle (never earlier:
/// an Audio-mode hit can't be anticipated, and Sync behaves the same).
const PARAM_OFFSET: u32 = PARAM_SHAPE_BASE + 3 * MAX_SHAPE_POINTS as u32;
/// 1 = only the low band (below `PARAM_LOWS_FREQ`) is ducked; the highs pass untouched.
const PARAM_LOWS_ONLY: u32 = PARAM_OFFSET + 1;
/// The split frequency of Lows only, in Hz.
const PARAM_LOWS_FREQ: u32 = PARAM_OFFSET + 2;
const PARAM_COUNT: u32 = PARAM_OFFSET + 3;

const LOWS_FREQ_MIN_HZ: f64 = 40.0;
const LOWS_FREQ_MAX_HZ: f64 = 2000.0;
const LOWS_FREQ_DEFAULT_HZ: f64 = 150.0;
/// The crossfade between the full-band and the lows-only duck when Lows only
/// is switched, so the switch does not click.
const LOWS_CROSSFADE_MS: f32 = 10.0;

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
fn param_spec(id: u32) -> Option<ParamSpec> {
    let spec = |name: &str, min: f64, max: f64, default: f64, stepped: bool| {
        let spec = ParamSpec::new("", min, max, default).with_name(name.to_string());
        Some(if stepped { spec.stepped() } else { spec })
    };
    match id {
        // 0 = 1/1 ... 5 = 1/32 — see `RATE_LABELS` below for display text.
        PARAM_RATE => spec("Rate", 0.0, 5.0, 2.0, true),
        PARAM_MIX => spec("Mix", 0.0, MAX_MIX_DB as f64, DEFAULT_MIX_DB as f64, false),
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
        PARAM_OFFSET => spec("Offset", 0.0, 50.0, 0.0, false),
        PARAM_LOWS_ONLY => spec("Lows Only", 0.0, 1.0, 0.0, true),
        PARAM_LOWS_FREQ => spec(
            "Lows Freq",
            LOWS_FREQ_MIN_HZ,
            LOWS_FREQ_MAX_HZ,
            LOWS_FREQ_DEFAULT_HZ,
            false,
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
    /// The `clap.mini-curve-display` state.
    curve: clap_plugin_support::MiniCurveHost,
}

impl Shared {
    /// The shape's live point slots as raw `(time, level, tension)`, in a
    /// stack array (never allocates), and how many are live.
    fn raw_shape(&self) -> ([(f32, f32, f32); MAX_SHAPE_POINTS], usize) {
        let count = (self.params[PARAM_SHAPE_POINTS as usize].get().round() as usize)
            .clamp(MIN_SHAPE_POINTS, MAX_SHAPE_POINTS);
        let mut raw = [(0.0f32, 0.0f32, 0.0f32); MAX_SHAPE_POINTS];
        for (slot, point) in raw.iter_mut().enumerate().take(count) {
            let get = |field| self.params[shape_param_id(slot, field) as usize].get();
            *point = (
                get(ShapeField::Time),
                get(ShapeField::Level),
                get(ShapeField::Tension),
            );
        }
        (raw, count)
    }

    fn audio_trigger_mode(&self) -> bool {
        self.params[PARAM_TRIGGER_MODE as usize].get() >= 0.5
    }
}

impl PluginParams for Shared {
    const COUNT: u32 = PARAM_COUNT;

    fn spec(id: u32) -> Option<ParamSpec> {
        param_spec(id)
    }

    fn value(&self, id: u32) -> Option<f64> {
        self.params.get(id as usize).map(|p| p.get() as f64)
    }

    fn set_value(&self, id: u32, value: f64) {
        if let Some(p) = self.params.get(id as usize) {
            p.set(value as f32);
        }
    }

    fn value_to_text(id: u32, value: f64) -> Option<String> {
        Some(match id {
            PARAM_RATE => RATE_LABELS
                .get(value.round().clamp(0.0, 5.0) as usize)
                .map(|s| s.to_string())
                .unwrap_or_default(),
            PARAM_MIX => mix_text(value as f32),
            PARAM_SENSITIVITY => format!("{value:.1} dB"),
            PARAM_SHAPE_POINTS => format!("{}", value.round()),
            PARAM_TRIGGER_MODE => {
                if value >= 0.5 {
                    "Audio".to_string()
                } else {
                    "Sync".to_string()
                }
            }
            PARAM_SMOOTH | PARAM_RETRIGGER_GUARD => format!("{value:.1} ms"),
            PARAM_OFFSET => format!("{value:.1}%"),
            PARAM_LOWS_ONLY => if value >= 0.5 { "On" } else { "Off" }.to_string(),
            PARAM_LOWS_FREQ => format!("{value:.0} Hz"),
            _ => match shape_param(id) {
                // A plain fraction of the cycle, so `text_to_value` reads it
                // straight back.
                Some((_, ShapeField::Time)) => format!("{value:.3}"),
                Some((_, ShapeField::Level)) => format!("{value:.0}%"),
                Some((_, ShapeField::Tension)) => format!("{value:.2}"),
                None => return None,
            },
        })
    }

    /// Mix reads "-12 dB" as the amount 12, so "-12", "12" and "-12 dB"
    /// all land on the same value.
    fn text_to_value(id: u32, text: &str) -> Option<f64> {
        let value = parse_leading_number(text.trim())?;
        Some(if id == PARAM_MIX { value.abs() } else { value })
    }
}

/// What only the audio-thread callbacks touch (see `Instance::audio_of`).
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
    /// One low-band splitter per channel, always running so that switching
    /// Lows only on finds a warm filter.
    lows_l: Lr4Crossover,
    lows_r: Lr4Crossover,
    /// 0 = full-band duck (`in * gain`), 1 = lows-only duck; ramps between.
    lows_mix: f32,
    lows_target: f32,
    /// This block's own `(time, param_id, value)` events, collected once.
    events: ParamEvents,
}

impl AudioState {
    /// Applies `params` (indices into this block's events) to the atomics,
    /// then re-derives from them.
    fn apply_params(&mut self, shared: &Shared, params: std::ops::Range<usize>) {
        if params.is_empty() {
            return;
        }
        for &(_, id, value) in &self.events[params] {
            shared.set_value(id, value);
        }
        self.apply_derived_state(shared);
        self.apply_lows(shared);
    }

    /// Applies the Lows controls once per block.
    fn apply_lows(&mut self, shared: &Shared) {
        let hz = shared.params[PARAM_LOWS_FREQ as usize].get();
        self.lows_l.set_frequency(hz);
        self.lows_r.set_frequency(hz);
        self.lows_target = if shared.params[PARAM_LOWS_ONLY as usize].get() >= 0.5 {
            1.0
        } else {
            0.0
        };
    }

    /// One stereo frame through the duck. Lows only off: `in * gain` exactly.
    /// On: the classic split `gain * low + high`, so only the low band is
    /// ducked; the bands carry the LR4 crossover's phase, so with gain 1 this
    /// is an all-pass (flat level), not the exact input.
    #[inline]
    fn duck(&mut self, in_l: f32, in_r: f32, gain: f32) -> (f32, f32) {
        let (low_l, high_l) = self.lows_l.split(in_l);
        let (low_r, high_r) = self.lows_r.split(in_r);
        let step = 1.0 / (LOWS_CROSSFADE_MS * 0.001 * self.sample_rate);
        if self.lows_mix < self.lows_target {
            self.lows_mix = (self.lows_mix + step).min(self.lows_target);
        } else if self.lows_mix > self.lows_target {
            self.lows_mix = (self.lows_mix - step).max(self.lows_target);
        }
        let full = (in_l * gain, in_r * gain);
        if self.lows_mix == 0.0 {
            return full;
        }
        let lows = (gain * low_l + high_l, gain * low_r + high_r);
        if self.lows_mix == 1.0 {
            return lows;
        }
        let m = self.lows_mix;
        (
            full.0 + m * (lows.0 - full.0),
            full.1 + m * (lows.1 - full.1),
        )
    }

    /// Recomputes the engine's shape/rate/mix from the
    /// atomics, once per block: the envelope is a pure function of song
    /// position, so per-sample timing isn't needed.
    fn apply_derived_state(&mut self, shared: &Shared) {
        let rate_index = shared.params[PARAM_RATE as usize]
            .get()
            .round()
            .clamp(0.0, 5.0) as u32;
        self.engine.cycle_beats = cycle_beats_for_rate_index(rate_index);
        let (raw, count) = shared.raw_shape();
        self.engine.set_points(&raw[..count]);
        self.engine.mix_db = shared.params[PARAM_MIX as usize].get();
        self.engine.offset_cycles =
            (shared.params[PARAM_OFFSET as usize].get() / 100.0).clamp(0.0, 0.5);
        self.engine.trigger.set_params(
            shared.params[PARAM_SENSITIVITY as usize].get(),
            shared.params[PARAM_SMOOTH as usize].get(),
            shared.params[PARAM_RETRIGGER_GUARD as usize].get(),
            self.sample_rate,
        );
    }
}

/// The instance behind `plugin_data`: `Shared` for every callback,
/// `AudioState` for the audio-thread ones (see `Instance`).
type Plugin = Instance<Shared, AudioState>;

fn new_instance(host: *const ClapHost) -> Plugin {
    let sample_rate = 48_000.0;
    let params = std::array::from_fn(|i| {
        AtomicF32::new(param_spec(i as u32).map_or(0.0, |s| s.default as f32))
    });
    Instance::new(
        host,
        Shared {
            params,
            last_gain_reduction_db: AtomicF32::new(0.0),
            last_phase: AtomicF32::new(0.0),
            last_cycle_samples: AtomicF32::new(0.0),
            curve: clap_plugin_support::MiniCurveHost::new(),
        },
        AudioState {
            sample_rate,
            engine: WummsgeberEngine::new(),
            was_playing: false,
            gain_smoother: OnePoleSmoother::new(1.0, GAIN_SMOOTH_MS, sample_rate),
            lows_l: Lr4Crossover::new(LOWS_FREQ_DEFAULT_HZ as f32, sample_rate),
            lows_r: Lr4Crossover::new(LOWS_FREQ_DEFAULT_HZ as f32, sample_rate),
            lows_mix: 0.0,
            lows_target: 0.0,
            events: ParamEvents::new(),
        },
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
        inst.sample_rate = sample_rate.max(1.0) as f32;
        inst.apply_derived_state(shared);
        // Rebuilt at the real rate and snapped to unity: a fresh activation has
        // no stream to glide from.
        inst.gain_smoother = OnePoleSmoother::new(1.0, GAIN_SMOOTH_MS, inst.sample_rate);
        let hz = shared.params[PARAM_LOWS_FREQ as usize].get();
        inst.lows_l = Lr4Crossover::new(hz, inst.sample_rate);
        inst.lows_r = Lr4Crossover::new(hz, inst.sample_rate);
        inst.apply_lows(shared);
        inst.lows_mix = inst.lows_target;
        true
    })
}

unsafe extern "C" fn plugin_reset(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        let inst = Plugin::audio_of(plugin);
        inst.engine.sync_free_running_to(0.0);
        inst.engine.trigger.reset();
        inst.was_playing = false;
        // Back to unity, as on activate: a reset is a fresh start.
        inst.gain_smoother = OnePoleSmoother::new(1.0, GAIN_SMOOTH_MS, inst.sample_rate);
        inst.lows_l.reset();
        inst.lows_r.reset();
    })
}

unsafe extern "C" fn plugin_process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    clap_abi::guarded_process(plugin, process, || {
        const CLAP_PROCESS_CONTINUE: i32 = 1;
        let shared = Plugin::shared_of(plugin);
        let inst = Plugin::audio_of(plugin);
        let proc = &*process;
        let frame_count = proc.frames_count as usize;

        inst.events.clear();
        for event in param_values(proc.in_events) {
            inst.events.push(event);
        }
        inst.events.sort();
        if inst.events.iter().any(|e| mini_curve::moves_curve(e.1)) {
            mini_curve::note_changed(plugin);
        }
        // Re-derived every block from the atomics as they stand before this
        // block's events: param changes from `state_load`/`flush` (main
        // thread) only write the atomics. The events follow at their frames.
        inst.apply_derived_state(shared);
        inst.apply_lows(shared);

        // The host's transport, falling back to 120 BPM, not playing. The
        // song position at a frame comes from `HostTransport::beat_at`, so a
        // tempo ramp is followed inside the block and a loop wraps where it
        // ends, at any buffer size.
        let transport = clap_plugin_support::host_transport(process);
        let is_playing = transport.playing;
        let song_pos_beats = transport.song_pos_beats.unwrap_or(0.0);
        let sr = inst.sample_rate as f64;
        // The tempo's beats per sample at the block's start (the cycle
        // readout), and the beats between two frames along the ramp, the
        // loop left out (the audio-triggered cycle and the free clock run on
        // through a wrap).
        let beats_per_sample = transport.tempo_bpm.unwrap_or(FALLBACK_BPM) / 60.0 / sr;
        let unlooped = clap_plugin_support::HostTransport {
            loop_beats: None,
            ..transport
        };
        let beats_between = |from: usize, to: usize| {
            unlooped.beat_at(to as f64, sr, FALLBACK_BPM)
                - unlooped.beat_at(from as f64, sr, FALLBACK_BPM)
        };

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

        if proc.audio_outputs_count == 0
            || frame_count == 0
            || (*proc.audio_outputs).channel_count < 2
            || (*proc.audio_outputs).data32.is_null()
        {
            // No audio to render: every event still lands in the atomics.
            inst.apply_params(shared, 0..inst.events.len());
            return CLAP_PROCESS_CONTINUE;
        }
        let output = &mut *proc.audio_outputs;
        let out_l = std::slice::from_raw_parts_mut(*output.data32, frame_count);
        let out_r = std::slice::from_raw_parts_mut(*output.data32.add(1), frame_count);

        let main: Option<(&[f32], &[f32])> =
            if proc.audio_inputs_count == 0 || (*proc.audio_inputs).data32.is_null() {
                None
            } else {
                let main_in = &*proc.audio_inputs;
                let in_l = std::slice::from_raw_parts(*main_in.data32, frame_count);
                let in_r = if main_in.channel_count >= 2 {
                    std::slice::from_raw_parts(*main_in.data32.add(1), frame_count)
                } else {
                    in_l
                };
                Some((in_l, in_r))
            };
        // The sidechain input (port 1) when connected, for Audio mode; else
        // the main signal so that mode still does something.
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

        let mut walk = SegmentWalker::new(frame_count);
        while let Some(segment) = walk.next(&inst.events) {
            inst.apply_params(shared, segment.params);
            let Some((in_l, in_r)) = main else {
                out_l[segment.frames.clone()].fill(0.0);
                out_r[segment.frames].fill(0.0);
                continue;
            };
            if shared.audio_trigger_mode() {
                // Mono-downmixed.
                let (detector_l, detector_r) = sidechain.unwrap_or((in_l, in_r));
                for i in segment.frames {
                    inst.engine
                        .feed_trigger_sample((detector_l[i] + detector_r[i]) * 0.5);
                    inst.gain_smoother
                        .set_target(inst.engine.audio_triggered_gain_linear());
                    let gain = inst.gain_smoother.tick();
                    shared
                        .last_gain_reduction_db
                        .set(inst.engine.audio_triggered_reduction_db());
                    (out_l[i], out_r[i]) = inst.duck(in_l[i], in_r[i], gain);
                    inst.engine.advance_audio_triggered(beats_between(i, i + 1));
                }
            } else {
                for i in segment.frames {
                    let song_pos = if is_playing {
                        transport.beat_at(i as f64, sr, FALLBACK_BPM)
                    } else {
                        block_start_beats + beats_between(0, i)
                    };
                    let phase = inst.engine.phase_at(song_pos);
                    inst.gain_smoother
                        .set_target(inst.engine.gain_linear_at_phase(phase));
                    let gain = inst.gain_smoother.tick();
                    shared
                        .last_gain_reduction_db
                        .set(inst.engine.reduction_db_at_phase(phase));
                    (out_l[i], out_r[i]) = inst.duck(in_l[i], in_r[i], gain);
                }
            }
        }

        let block_end_beats = if is_playing {
            transport.beat_at(frame_count as f64, sr, FALLBACK_BPM)
        } else {
            block_start_beats + beats_between(0, frame_count)
        };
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
            // The block's own beats, a ramp included, spread over its frames.
            let block_beats_per_sample = beats_between(0, frame_count) / frame_count as f64;
            inst.engine
                .advance_free_running(frame_count, block_beats_per_sample);
        }

        CLAP_PROCESS_CONTINUE
    })
}

/// The tempo when the host gives none.
const FALLBACK_BPM: f64 = 120.0;

// clap.state: every param in id order, magic-prefixed and versioned

const STATE_MAGIC: u32 = 0x5755_4D53; // "WUMS"
/// Bumped whenever the param list changes: a blob of another layout must
/// fail cleanly rather than land its values on the wrong params.
const STATE_VERSION: u32 = 6;

/// The generic f64 state, with `load` also marking the curve (a preset
/// loaded into a bypassed slot).
static STATE_EXT: ClapPluginState = ClapPluginState {
    load: state_load,
    ..Plugin::f64_state_ext::<STATE_MAGIC, STATE_VERSION>()
};

unsafe extern "C" fn state_load(plugin: *const ClapPlugin, stream: *const ClapIStream) -> bool {
    let loaded = (Plugin::f64_state_ext::<STATE_MAGIC, STATE_VERSION>().load)(plugin, stream);
    if loaded {
        clap_abi::ffi_guard((), || mini_curve::note_changed(plugin));
    }
    loaded
}

// com.slimphonic.dynamics.meter: reports `last_gain_reduction_db`

unsafe extern "C" fn dynamics_meter_get(
    plugin: *const ClapPlugin,
    out: *mut ClapDynamicsMeter,
) -> bool {
    clap_abi::ffi_guard(false, || {
        if out.is_null() {
            return false;
        }
        (*out).gain_reduction_db = Plugin::shared_of(plugin).last_gain_reduction_db.get();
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
        let inst = Plugin::shared_of(plugin);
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
    ext_lookup(
        id,
        &[
            (CLAP_EXT_AUDIO_PORTS, ext(&AUDIO_PORTS_EXT)),
            (CLAP_EXT_PARAMS, ext(&PARAMS_EXT)),
            (CLAP_EXT_DYNAMICS_METER, ext(&DYNAMICS_METER_EXT)),
            (CLAP_EXT_ENVELOPE_PHASE, ext(&ENVELOPE_PHASE_EXT)),
            (CLAP_EXT_STATE, ext(&STATE_EXT)),
            (
                CLAP_EXT_MINI_CURVE_DISPLAY,
                ext(clap_plugin_support::mini_curve_ext::<mini_curve::Curve>()),
            ),
        ],
    )
}

// clap.audio-ports: one main stereo pair plus an optional sidechain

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
            info.in_place_pair = u32::MAX;
            return true;
        }
        match index {
            0 => {
                info.id = 0;
                write_c_string(&mut info.name, "Input");
                info.flags = CLAP_AUDIO_PORT_IS_MAIN;
                info.channel_count = 2;
                info.port_type = c"stereo".as_ptr();
                info.in_place_pair = u32::MAX;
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

/// The generic `clap.params`, with `flush` also marking the curve: a
/// bypassed slot gets its param changes through `flush` alone, with no
/// `process` to notice the shape moved.
static PARAMS_EXT: ClapPluginParams = ClapPluginParams {
    flush: params_flush,
    ..Plugin::params_ext()
};

unsafe extern "C" fn params_flush(
    plugin: *const ClapPlugin,
    in_events: *const ClapInputEvents,
    out_events: *const ClapOutputEvents,
) {
    (Plugin::params_ext().flush)(plugin, in_events, out_events);
    clap_abi::ffi_guard((), || {
        let moved = param_values(in_events).any(|(_, id, _)| mini_curve::moves_curve(id));
        if moved {
            mini_curve::note_changed(plugin);
        }
    })
}

// Descriptor, factory, entry point

const PLUGIN_ID: &CStr = c"com.slimphonic.wummsgeber";

static PLUGIN_INFO: PluginInfo = PluginInfo {
    id: PLUGIN_ID,
    name: c"Slim Wummsgeber",
    vendor: c"Slimphonic",
    version: c"0.1.0",
    description: c"A sync-locked ducking/pumping envelope shaper",
    // A sidechain ducker is a dynamics processor: the Browser groups it with the
    // compressors (see `clap_host::category_group_label`).
    features: &[c"audio-effect", c"compressor"],
};

fn new_plugin(host: *const ClapHost, desc: *const ClapPluginDescriptor) -> ClapPlugin {
    ClapPlugin {
        desc,
        plugin_data: new_instance(host).into_plugin_data(),
        init: plugin_init,
        destroy: Plugin::destroy,
        activate: plugin_activate,
        deactivate: does_nothing,
        start_processing: returns_true,
        stop_processing: does_nothing,
        reset: plugin_reset,
        process: plugin_process,
        get_extension: plugin_get_extension,
        on_main_thread: plugin_on_main_thread,
    }
}

unsafe extern "C" fn plugin_init(plugin: *const ClapPlugin) -> bool {
    clap_abi::ffi_guard(false, || {
        mini_curve::init(plugin);
        true
    })
}

unsafe extern "C" fn plugin_on_main_thread(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || mini_curve::on_main_thread(plugin))
}

clap_plugin_support::single_plugin_entry!(info: PLUGIN_INFO, create: new_plugin);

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
        let mut instance = new_instance(std::ptr::null());
        let (shared, audio) = instance.parts_mut();
        audio.apply_derived_state(shared);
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
mod mix_and_state_tests {
    use super::*;

    /// No gain param any more; Mix is a positive 0..40 dB amount shown
    /// as the reduction it gives.
    #[test]
    fn mix_replaces_depth_and_output_gain() {
        let names: Vec<String> = (0..PARAM_COUNT)
            .map(|id| param_spec(id).unwrap().name.to_string())
            .collect();
        assert!(!names.iter().any(|n| n == "Output Gain" || n == "Depth"));
        let mix = param_spec(PARAM_MIX).unwrap();
        assert_eq!(mix.name, "Mix");
        assert_eq!((mix.min, mix.max, mix.default), (0.0, 40.0, 12.0));
        assert_eq!(Shared::value_to_text(PARAM_MIX, 12.0).unwrap(), "-12.0 dB");
        assert_eq!(Shared::value_to_text(PARAM_MIX, 0.0).unwrap(), "0.0 dB");
        for text in ["-12", "12", "-12 dB", " -12.0 dB"] {
            assert_eq!(Shared::text_to_value(PARAM_MIX, text), Some(12.0), "{text}");
        }
        assert_eq!(
            Shared::text_to_value(PARAM_SENSITIVITY, "-20 dB"),
            Some(-20.0)
        );
    }

    /// The engine ducks by exactly `-Mix` dB at level 0.
    #[test]
    fn mix_param_reaches_the_engine() {
        let mut instance = new_instance(std::ptr::null());
        let (shared, audio) = instance.parts_mut();
        shared.set_value(PARAM_MIX, 30.0);
        shared.set_value(PARAM_SHAPE_POINTS, 2.0);
        shared.set_value(shape_param_id(0, ShapeField::Level), 0.0);
        audio.apply_derived_state(shared);
        assert!((audio.engine.reduction_db_at_phase(0.5) + 30.0).abs() < 1e-4);
    }

    /// Offset cannot go below zero.
    #[test]
    fn offset_param_never_goes_earlier() {
        let spec = param_spec(PARAM_OFFSET).unwrap();
        assert_eq!(spec.min, 0.0);
        let mut instance = new_instance(std::ptr::null());
        let (shared, audio) = instance.parts_mut();
        shared.set_value(PARAM_OFFSET, -20.0);
        audio.apply_derived_state(shared);
        assert_eq!(audio.engine.offset_cycles, 0.0);
    }

    /// The Offset param is a percentage of the cycle in the engine, and
    /// it moves a flat-then-low curve's low part later.
    #[test]
    fn offset_param_reaches_the_engine() {
        let mut instance = new_instance(std::ptr::null());
        let (shared, audio) = instance.parts_mut();
        shared.set_value(PARAM_MIX, 30.0);
        shared.set_value(PARAM_SHAPE_POINTS, 3.0);
        for (slot, level) in [(0, 100.0), (1, 0.0), (2, 100.0)] {
            shared.set_value(shape_param_id(slot, ShapeField::Level), level);
            shared.set_value(shape_param_id(slot, ShapeField::Tension), 0.0);
        }
        shared.set_value(shape_param_id(1, ShapeField::Time), 0.5);
        shared.set_value(PARAM_OFFSET, 25.0);
        audio.apply_derived_state(shared);
        assert_eq!(audio.engine.offset_cycles, 0.25);
        // The dip, at 0.5 on the stored curve, now sits at 0.75.
        assert!((audio.engine.reduction_db_at_phase(0.75) + 30.0).abs() < 1e-3);
        assert!((audio.engine.reduction_db_at_phase(0.5) + 15.0).abs() < 1e-3);
    }

    /// Every param survives `clap.state` through the real C ABI.
    #[test]
    fn state_round_trips_every_param() {
        let plugin = clap_test_host::TestPlugin::new(&clap_entry, PLUGIN_ID);
        let values: Vec<(u32, f64)> = plugin
            .params()
            .into_iter()
            .map(|(id, min, max)| (id, min + (max - min) * ((id % 7) as f64 + 1.0) / 9.0))
            .collect();
        plugin.flush_values(&values);
        let bytes = plugin.save().expect("save");
        let other = clap_test_host::TestPlugin::new(&clap_entry, PLUGIN_ID);
        assert!(other.load(&bytes));
        for (id, value) in values {
            let loaded = other.get_value(id).unwrap();
            assert!(
                (loaded - value).abs() < 1e-5 * value.abs().max(1.0),
                "param {id}: {loaded} != {value}"
            );
        }
    }
}

#[cfg(test)]
mod transport_tests;

#[cfg(test)]
mod alloc_tests {
    /// `#[cfg(test)]`-only counting allocator (`crates/alloc_counter`).
    #[global_allocator]
    static ALLOC_COUNTER: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

    /// Once warmed up, `process` neither allocates nor frees, with every
    /// param moving mid-block.
    #[test]
    fn process_neither_allocates_nor_frees() {
        clap_test_host::assert_process_never_allocates(&super::clap_entry, super::PLUGIN_ID, false);
    }

    /// A param step at frame N takes effect at frame N, not at frame 0.
    #[test]
    fn a_param_step_lands_on_its_own_frame() {
        let input: Vec<f32> = (0..1024u32)
            .map(|i| (((i * 7919) % 211) as f32 / 211.0 - 0.5) * 0.8)
            .collect();
        clap_test_host::assert_param_step_lands_on_its_frame(
            || clap_test_host::TestPlugin::new(&super::clap_entry, super::PLUGIN_ID),
            super::PARAM_MIX,
            40.0,
            &input,
        );
    }

    /// A block of 5000 param events allocates nothing: the event list was
    /// built with its capacity and the rest is dropped.
    #[test]
    fn process_with_5000_param_events_allocates_nothing() {
        clap_test_host::assert_dense_param_events_never_allocate(
            &super::clap_entry,
            super::PLUGIN_ID,
            false,
            5000,
        );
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

#[cfg(test)]
mod lows_only_tests {
    use super::*;

    const BLOCK: usize = 512;
    const PINNED_DEFAULT_HASH: u64 = 14_730_314_023_985_157_046;

    fn sine(hz: f32, start: usize, out: &mut [f32]) {
        for (i, s) in out.iter_mut().enumerate() {
            let t = (start + i) as f32 / 48_000.0;
            *s = 0.5 * (std::f32::consts::TAU * hz * t).sin();
        }
    }

    /// Mono-in-both-channels `hz` sine for `blocks` blocks through the plugin;
    /// returns the (input, output) left channels.
    fn run(
        plugin: &clap_test_host::TestPlugin,
        hz: f32,
        blocks: usize,
        events_for: impl Fn(usize) -> Vec<(u32, f64)>,
    ) -> (Vec<f32>, Vec<f32>) {
        let (mut all_in, mut all_out) = (Vec::new(), Vec::new());
        for b in 0..blocks {
            let mut input = vec![0.0f32; BLOCK];
            sine(hz, b * BLOCK, &mut input);
            let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
            let events: Vec<_> = events_for(b)
                .into_iter()
                .map(|(id, v)| clap_test_host::param_event(0, id, v))
                .collect();
            plugin.process_params(Some((&input, &input)), &mut l, &mut r, &events);
            all_in.extend_from_slice(&input);
            all_out.extend_from_slice(&l);
        }
        (all_in, all_out)
    }

    /// Mix 40 dB over a flat zero-level shape: a constant -40 dB duck.
    fn full_duck() -> Vec<(u32, f64)> {
        vec![
            (PARAM_MIX, 40.0),
            (PARAM_SHAPE_POINTS, 2.0),
            (shape_param_id(0, ShapeField::Level), 0.0),
            (shape_param_id(1, ShapeField::Level), 0.0),
        ]
    }

    fn fnv(samples: &[f32]) -> u64 {
        samples.iter().fold(0xcbf2_9ce4_8422_2325, |h, s| {
            (h ^ s.to_bits() as u64).wrapping_mul(0x0100_0000_01b3)
        })
    }

    fn fresh() -> clap_test_host::TestPlugin {
        clap_test_host::TestPlugin::new(&clap_entry, PLUGIN_ID)
    }

    /// With Lows only off the output is `in * gain` exactly, whatever Lows Freq is.
    #[test]
    fn lows_only_off_is_bit_identical_to_today() {
        let pinned = fnv(&run(&fresh(), 110.0, 8, |_| Vec::new()).1);
        assert_eq!(pinned, PINNED_DEFAULT_HASH);
        let retuned = fnv(&run(&fresh(), 110.0, 8, |_| vec![(PARAM_LOWS_FREQ, 900.0)]).1);
        assert_eq!(
            retuned, PINNED_DEFAULT_HASH,
            "Lows Freq alone changes nothing"
        );
    }

    fn peak_after(samples: &[f32], from: usize) -> f32 {
        samples[from..].iter().fold(0.0, |m, s| m.max(s.abs()))
    }

    /// With Lows Freq at its 150 Hz default, a -40 dB duck takes the bass
    /// down and leaves the highs at their level.
    #[test]
    fn lows_only_ducks_the_bass_and_keeps_the_highs() {
        let on = |_: usize| {
            let mut e = full_duck();
            e.push((PARAM_LOWS_ONLY, 1.0));
            e
        };
        let settled = 20 * BLOCK;
        let (input, output) = run(&fresh(), 5000.0, 40, on);
        let db = 20.0 * (peak_after(&output, settled) / peak_after(&input, settled)).log10();
        assert!(db.abs() < 0.1, "5 kHz level moved by {db} dB");
        let (input, output) = run(&fresh(), 60.0, 40, on);
        let db = 20.0 * (peak_after(&output, settled) / peak_after(&input, settled)).log10();
        assert!(db <= -20.0, "60 Hz only {db} dB");
    }

    /// Gain 1 (Mix 0) is the LR4 all-pass: not bit-exact (the bands carry the
    /// crossover's phase), but flat in level.
    #[test]
    fn lows_only_unducked_has_a_flat_level() {
        let settled = 20 * BLOCK;
        for hz in [30.0, 80.0, 150.0, 400.0, 1000.0, 5000.0, 15000.0] {
            let (input, output) = run(&fresh(), hz, 40, |_| {
                vec![(PARAM_MIX, 0.0), (PARAM_LOWS_ONLY, 1.0)]
            });
            let db = 20.0 * (peak_after(&output, settled) / peak_after(&input, settled)).log10();
            assert!(db.abs() < 0.1, "{hz} Hz off by {db} dB");
        }
    }

    /// Switching Lows only mid-stream crossfades: no sample step beyond what
    /// the same signal makes without the switch (the bound is 0.05, a click
    /// would be the whole ducked amplitude, ~0.5).
    #[test]
    fn switching_lows_only_does_not_click() {
        let (_, output) = run(&fresh(), 60.0, 40, |b| {
            let mut e = full_duck();
            e.push((PARAM_LOWS_ONLY, if b >= 20 { 1.0 } else { 0.0 }));
            e
        });
        let max_step = output[10 * BLOCK..]
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f32::max);
        assert!(max_step < 0.05, "max step {max_step}");
    }
}
