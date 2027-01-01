//! The bundled algorithmic reverb, a CLAP effect in Rust superseding
//! the earlier `reverb.c` test filter. An 8-channel feedback delay
//! network (`dsp::Tank`) fed by a per-side Hadamard input diffuser
//! (`dsp::Diffuser`), chosen over a 2-line plate because echo
//! density is the biggest lever against a thin sound; predelay, the
//! diffuser's early tap balanced by Distance, HF+LF damping inside the loop (a Decay ratio
//! per band, each line's shelves sized to its length so all lines ring alike), a 12 kHz
//! input cut,
//! per-line modulation against metallic ringing, Width, and an optional
//! Shimmer return (`dsp::PitchShifterUp`, +12 semitones fed back).
//!
//! Rebuild after editing:
//!   scripts/ritual.sh rebuild-clap reverb
//!
//! Every parameter is a plain atomic read fresh each block; everything
//! is sized once in `activate()`. `ui/reverb_ui.rs` is the panel; params
//! are declared in its Space, Diffusion/Width, Modulation, Damping,
//! Output order, then Ducking (appended last: `clap.state` is positional).
//!
//! Main-thread callbacks (`state_load`, `params.*`) touch only the param
//! atomics; the DSP state is the audio thread's alone (see `Instance`).
//!
//! `process` returns `CLAP_PROCESS_TAIL` with `clap.tail` answering how
//! long the input can still be heard after it stopped (`tail_seconds`), so
//! a host may stop processing a silent reverb once its tail has rung out.

#[cfg(test)]
mod decay_tests;
mod dsp;
#[cfg(test)]
mod ducking_tests;
#[cfg(test)]
mod room_tests;

/// `#[cfg(test)]`-only counting allocator (`crates/alloc_counter`).
#[cfg(test)]
#[global_allocator]
static ALLOC_COUNTER: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

use clap_abi::*;
use clap_plugin_support::{
    does_nothing, ext, ext_lookup, port_channels, returns_true, stereo_slices, stereo_slices_mut,
    tail_frames, AudioPort, Instance, ParamEvents, ParamSpec, PluginAudioPorts, PluginInfo,
    PluginParams, PluginTail, SegmentWalker, SleepGap, TailCell,
};
use delay_line::DelayLine;
use dsp::{Diffuser, PitchShifterUp, Tank, NUM_CHANNELS};
use ducker::{
    DuckSettings, Ducker, AMOUNT_MAX_DB as DUCK_AMOUNT_MAX_DB, ATTACK_MAX_MS as DUCK_ATTACK_MAX_MS,
    ATTACK_MIN_MS as DUCK_ATTACK_MIN_MS, RELEASE_MAX_MS as DUCK_RELEASE_MAX_MS,
    RELEASE_MIN_MS as DUCK_RELEASE_MIN_MS,
};
use std::ffi::{c_char, c_void, CStr};

// Parameter identity, ranges, defaults

const PREDELAY_MIN_MS: f64 = 0.0;
const PREDELAY_MAX_MS: f64 = 200.0;
const SIZE_MIN: f64 = dsp::MIN_SIZE as f64;
const SIZE_MAX: f64 = dsp::MAX_SIZE as f64;
const DECAY_MIN_S: f64 = 0.2;
const DECAY_MAX_S: f64 = 30.0;
const MOD_RATE_MIN_HZ: f64 = 0.02;
const MOD_RATE_MAX_HZ: f64 = 2.0;

/// What a full Shimmer knob feeds back, at most: twice the older 0.15 up to 12 s of Decay.
/// Past that the loop holds less, so the top falls with it (`SHIMMER_LOOP / decay -
/// SHIMMER_LOSS`: under 0.15 past 22 s, 0.105 at 30 s), measured so that the tail still dies
/// by 3 dB in 10 s at every Size and damping.
const SHIMMER_RANGE: f32 = 0.30;
const SHIMMER_LOOP: f32 = 3.9;
const SHIMMER_LOSS: f32 = 0.025;
/// The average fall over the 150 dB to silence at the longest Decay and full Shimmer (a
/// full-scale burst was quiet after 178 s): what the reported tail counts with.
const SHIMMER_SLOW_FALL_DB_PER_S: f64 = 0.75;
/// The least Mod Depth while Shimmer sounds: with the lines dead still the loop holds far
/// less at some Sizes (100 % among them).
const SHIMMER_MIN_MOD_DEPTH: f32 = 0.02;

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
const PARAM_DUCK_AMOUNT_DB: u32 = 12;
const PARAM_DUCK_ATTACK_MS: u32 = 13;
const PARAM_DUCK_RELEASE_MS: u32 = 14;
const TOTAL_PARAM_COUNT: u32 = 15;

/// Every parameter in id order: name, module, range and default, the one
/// table `clap.params` and the initial values read.
static PARAM_SPECS: [ParamSpec; TOTAL_PARAM_COUNT as usize] = [
    ParamSpec::in_module("Space", "Predelay", PREDELAY_MIN_MS, PREDELAY_MAX_MS, 20.0),
    ParamSpec::in_module("Space", "Size", SIZE_MIN, SIZE_MAX, 1.0),
    ParamSpec::in_module("Space", "Decay", DECAY_MIN_S, DECAY_MAX_S, 2.5),
    ParamSpec::in_module("Space", "Distance", 0.0, 100.0, 20.0),
    ParamSpec::in_module("Diffusion", "Diffusion", 0.0, 100.0, 65.0),
    ParamSpec::in_module("Diffusion", "Width", 0.0, 100.0, 100.0),
    ParamSpec::in_module(
        "Modulation",
        "Mod Rate",
        MOD_RATE_MIN_HZ,
        MOD_RATE_MAX_HZ,
        0.18,
    ),
    ParamSpec::in_module("Modulation", "Mod Depth", 0.0, 100.0, 15.0),
    ParamSpec::in_module("Damping", "HF Damping", 0.0, 100.0, 40.0),
    ParamSpec::in_module("Damping", "LF Damping", 0.0, 100.0, 15.0),
    ParamSpec::in_module("Output", "Shimmer", 0.0, 100.0, 0.0),
    ParamSpec::in_module("Output", "Mix", 0.0, 100.0, 30.0),
    // Ducking (`dsp::Ducker`): off by default, like the one-knob duckers
    // it follows (FabFilter Pro-R 2, ValhallaDelay); Attack and Release
    // default to the compromise for percussion and vocals: 5 ms catches
    // a hi-hat's transient and stays inside the 20 ms default Predelay,
    // 150 ms holds the wet down across a syllable or 16th-note gap
    // (~100-200 ms) and lets it bloom in a phrase gap.
    ParamSpec::in_module("Ducking", "Duck Amount", 0.0, DUCK_AMOUNT_MAX_DB, 0.0),
    ParamSpec::in_module(
        "Ducking",
        "Duck Attack",
        DUCK_ATTACK_MIN_MS,
        DUCK_ATTACK_MAX_MS,
        5.0,
    ),
    ParamSpec::in_module(
        "Ducking",
        "Duck Release",
        DUCK_RELEASE_MIN_MS,
        DUCK_RELEASE_MAX_MS,
        150.0,
    ),
];

// Plugin state

/// Glide time constants for the params that move a read position (a
/// jump would click); the shape controls apply at block rate, Decay and the
/// Dampings at the next gain cell.
const PREDELAY_SMOOTH_MS: f32 = 30.0;
const SIZE_SMOOTH_MS: f32 = 60.0;
const MIX_SMOOTH_MS: f32 = 10.0;
/// The grid the line gains and damping are worked out on.
const GAIN_CELL_FRAMES: usize = 64;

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
    duck_amount_db: AtomicF32,
    duck_attack_ms: AtomicF32,
    duck_release_ms: AtomicF32,
    /// `clap.tail`'s answer, worked out at `activate` and by every block.
    tail: TailCell,
}

impl PluginTail for Shared {
    fn tail(&self) -> &TailCell {
        &self.tail
    }
}

/// How far above full scale the wet output may build up before it decays
/// (a full-scale noise burst peaks about 7 dB over), and the -120 dBFS it
/// decays to: the dB a tail has to fall.
const TAIL_FALL_DB: f64 = 30.0 + 120.0;
impl Shared {
    /// How long after the input stopped the output can still be heard:
    /// the predelay and the input diffuser at its longest (it has no feedback, so it only
    /// delays, and the early sound is a tap of it, so it ends with it), then `TAIL_FALL_DB`
    /// at the tank's fall (60 dB per RT60), stretched while Shimmer
    /// feeds the tank back, plus the duck's release (a ducked tail comes
    /// back up once the input lets go). The host also waits for the output
    /// to be quiet, so a tail longer than this is never cut
    /// (`the_reported_tail_covers_the_ring_out` measures it).
    fn tail_seconds(&self) -> f64 {
        let predelay = self
            .predelay_ms
            .get()
            .clamp(PREDELAY_MIN_MS as f32, PREDELAY_MAX_MS as f32) as f64
            / 1000.0;
        let rt60 = self
            .decay_s
            .get()
            .clamp(DECAY_MIN_S as f32, DECAY_MAX_S as f32) as f64;
        let shimmer = self.shimmer_amount() as f64;
        let duck_release = if self.duck_amount_db.get() > 0.0 {
            self.duck_release_ms
                .get()
                .clamp(DUCK_RELEASE_MIN_MS as f32, DUCK_RELEASE_MAX_MS as f32) as f64
                / 1000.0
        } else {
            0.0
        };
        let fall_db_per_s = 60.0 / rt60;
        // How near the Shimmer is to what the loop holds: the nearer, the slower the fall.
        let near = shimmer / (SHIMMER_LOOP as f64 / rt60 - SHIMMER_LOSS as f64);
        let shimmer_tail = TAIL_FALL_DB / SHIMMER_SLOW_FALL_DB_PER_S * near * near;
        predelay
            + dsp::diffuser_max_seconds()
            + (TAIL_FALL_DB / fall_db_per_s).max(shimmer_tail)
            + duck_release
    }

    /// Mod Depth, 0 to 1, held off 0 while Shimmer sounds.
    fn mod_depth(&self) -> f32 {
        let depth = (self.mod_depth_pct.get() / 100.0).clamp(0.0, 1.0);
        if self.shimmer_amount() > 0.0 {
            depth.max(SHIMMER_MIN_MOD_DEPTH)
        } else {
            depth
        }
    }

    /// The feedback amount the Shimmer knob stands for, 0 to what the Decay allows.
    fn shimmer_amount(&self) -> f32 {
        let decay = self.decay_s.get();
        let decay = decay.clamp(DECAY_MIN_S as f32, DECAY_MAX_S as f32);
        let top = (SHIMMER_LOOP / decay - SHIMMER_LOSS).min(SHIMMER_RANGE);
        (self.shimmer_pct.get() / 100.0).clamp(0.0, 1.0) * top
    }

    fn update_tail(&self, sample_rate: f64) {
        self.tail.set(tail_frames(self.tail_seconds(), sample_rate));
    }
}

impl PluginParams for Shared {
    const COUNT: u32 = TOTAL_PARAM_COUNT;

    fn spec(id: u32) -> Option<ParamSpec> {
        PARAM_SPECS.get(id as usize).cloned()
    }

    fn set_value(&self, param_id: u32, value: f64) {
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
            PARAM_DUCK_AMOUNT_DB => self.duck_amount_db.set(value as f32),
            PARAM_DUCK_ATTACK_MS => self.duck_attack_ms.set(value as f32),
            PARAM_DUCK_RELEASE_MS => self.duck_release_ms.set(value as f32),
            _ => {}
        }
    }

    fn value(&self, param_id: u32) -> Option<f64> {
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
            PARAM_DUCK_AMOUNT_DB => self.duck_amount_db.get() as f64,
            PARAM_DUCK_ATTACK_MS => self.duck_attack_ms.get() as f64,
            PARAM_DUCK_RELEASE_MS => self.duck_release_ms.get() as f64,
            _ => return None,
        })
    }

    fn value_to_text(id: u32, value: f64) -> Option<String> {
        Some(match id {
            PARAM_PREDELAY_MS => format!("{value:.0} ms"),
            PARAM_SIZE => format!("{:.0}%", value * 100.0),
            PARAM_DECAY_S => format!("{value:.1} s"),
            PARAM_DISTANCE | PARAM_DIFFUSION | PARAM_WIDTH | PARAM_MOD_DEPTH | PARAM_HF_DAMPING
            | PARAM_LF_DAMPING | PARAM_SHIMMER | PARAM_MIX => format!("{value:.0}%"),
            PARAM_MOD_RATE_HZ => format!("{value:.2} Hz"),
            PARAM_DUCK_AMOUNT_DB => format!("{value:.1} dB"),
            PARAM_DUCK_ATTACK_MS => format!("{value:.1} ms"),
            PARAM_DUCK_RELEASE_MS => format!("{value:.0} ms"),
            _ => return None,
        })
    }

    /// Size shows as a percent of 1.0, so a typed percent is scaled back.
    fn text_to_value(id: u32, text: &str) -> Option<f64> {
        let value = Self::spec(id)?.value_of(text)?;
        Some(if id == PARAM_SIZE {
            value / 100.0
        } else {
            value
        })
    }
}

/// What only the audio-thread callbacks touch (see `Instance::audio_of`).
struct AudioState {
    sample_rate: f64,

    predelay_l: DelayLine,
    predelay_r: DelayLine,
    input_cut_l: biquad::Biquad,
    input_cut_r: biquad::Biquad,
    diffuser_l: Diffuser,
    diffuser_r: Diffuser,
    tank: Tank,
    pitch_shifter: PitchShifterUp,
    /// This sample's shimmer return, computed from the previous sample's
    /// tank output and injected into this sample's input: a genuine
    /// one-sample feedback loop, inaudible and standard.
    shimmer_feedback: f32,
    ducker: Ducker,
    /// The frames the host let the reverb sleep, which the modulation
    /// catches up on as if it had run through the sleep
    /// (`SleepGap`, from `steady_time`); a muted track or a dry bypass
    /// doesn't advance `steady_time`, so the LFO waits out those as before.
    sleep_gap: SleepGap,
    /// Set by a reset and `catch_up`: the next block's glides start on their targets.
    snap_glides: bool,
    /// The running cell of line gains (`next_cell`): its first frame's, their step per
    /// frame, and the frames it still covers.
    cell_gains: [f32; NUM_CHANNELS],
    cell_steps: [f32; NUM_CHANNELS],
    cell_left: usize,
    /// This block's own `(time, param_id, value)` events, collected once.
    events: ParamEvents,
    /// Tests measure the tank alone (`early_muted`) or the early part alone (`tail_muted`).
    #[cfg(test)]
    early_muted: bool,
    #[cfg(test)]
    tail_muted: bool,

    predelay_smoother: smoothing::OnePoleSmoother,
    size_smoother: smoothing::OnePoleSmoother,
    diffusion_smoother: smoothing::OnePoleSmoother,
    mix_smoother: smoothing::OnePoleSmoother,
    mod_depth_smoother: smoothing::OnePoleSmoother,
}

impl AudioState {
    /// Applies `params` (indices into this block's events) to the atomics.
    fn apply_params(&mut self, shared: &Shared, params: std::ops::Range<usize>) {
        for &(_, id, value) in &self.events[params] {
            shared.apply_value(id, value);
        }
    }

    fn activate(&mut self, shared: &Shared, sample_rate: f64) {
        self.sample_rate = sample_rate.max(1.0);
        let sr = self.sample_rate as f32;
        self.predelay_l = DelayLine::new(((PREDELAY_MAX_MS / 1000.0) as f32 * sr) as usize + 8);
        self.predelay_r = DelayLine::new(((PREDELAY_MAX_MS / 1000.0) as f32 * sr) as usize + 8);
        let cut = biquad::Biquad::new(dsp::input_cut_coeffs(sr));
        (self.input_cut_l, self.input_cut_r) = (cut, cut);
        self.diffuser_l = Diffuser::new(0, sr);
        self.diffuser_r = Diffuser::new(1, sr);
        self.tank = Tank::new(sr);
        self.pitch_shifter = PitchShifterUp::new(sr);
        self.shimmer_feedback = 0.0;
        self.ducker = Ducker::new(sr);
        self.sleep_gap.forget();
        self.cell_left = 0;
        self.predelay_smoother = smoothing::OnePoleSmoother::new(
            shared
                .predelay_ms
                .get()
                .clamp(PREDELAY_MIN_MS as f32, PREDELAY_MAX_MS as f32)
                * 0.001
                * sr,
            PREDELAY_SMOOTH_MS,
            sr,
        );
        self.size_smoother = smoothing::OnePoleSmoother::new(
            shared.size.get().clamp(SIZE_MIN as f32, SIZE_MAX as f32),
            SIZE_SMOOTH_MS,
            sr,
        );
        self.diffusion_smoother = smoothing::OnePoleSmoother::new(
            (shared.diffusion_pct.get() / 100.0).clamp(0.0, 1.0),
            SIZE_SMOOTH_MS,
            sr,
        );
        self.mix_smoother = smoothing::OnePoleSmoother::new(
            (shared.mix_pct.get() / 100.0).clamp(0.0, 1.0),
            MIX_SMOOTH_MS,
            sr,
        );
        self.mod_depth_smoother =
            smoothing::OnePoleSmoother::new(shared.mod_depth(), SIZE_SMOOTH_MS, sr);
    }

    fn deactivate(&mut self) {
        self.predelay_l.reset();
        self.predelay_r.reset();
        self.input_cut_l.reset();
        self.input_cut_r.reset();
        self.diffuser_l.reset();
        self.diffuser_r.reset();
        self.tank.reset();
        self.pitch_shifter.reset();
        self.shimmer_feedback = 0.0;
        self.ducker.reset();
        self.sleep_gap.forget();
        self.snap_glides = true;
    }

    /// Catches the modulation up on the frames the host let the reverb
    /// sleep (`SleepGap`).
    fn catch_up(&mut self, shared: &Shared, frames: u64) {
        let mod_rate = shared
            .mod_rate_hz
            .get()
            .clamp(MOD_RATE_MIN_HZ as f32, MOD_RATE_MAX_HZ as f32);
        self.tank.advance_modulation(frames, mod_rate);
        self.pitch_shifter.advance(frames);
        // A change that woke it alone may have left a glide halfway; with
        // nothing sounding since, it stands on its target, unheard.
        self.snap_glides = true;
    }

    /// Starts the next cell of line gains. A gain costs a `powf`, so they are computed at the
    /// cell's first and last tank scale and stepped linearly between; with Size still the
    /// step is 0 and every sample gets exactly the per-sample value. The damping follows the
    /// cell's last scale and only recomputes when an input changed. The cells count frames
    /// across calls, so a gliding Size sounds the same however the blocks are cut.
    fn next_cell(&mut self, rt60: f32, hf_damping: f32, lf_damping: f32) {
        let mut size_probe = self.size_smoother;
        let first_size = size_probe.tick();
        for _ in 1..GAIN_CELL_FRAMES {
            size_probe.tick();
        }
        let last_scale = dsp::tank_scale(size_probe.value());
        self.tank
            .update_damping(last_scale, rt60, hf_damping, lf_damping);
        self.cell_gains = self.tank.line_gains(dsp::tank_scale(first_size), rt60);
        let last = self.tank.line_gains(last_scale, rt60);
        let steps = (GAIN_CELL_FRAMES - 1) as f32;
        self.cell_steps = std::array::from_fn(|k| (last[k] - self.cell_gains[k]) / steps);
        self.cell_left = GAIN_CELL_FRAMES;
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
        self.diffusion_smoother
            .set_target((shared.diffusion_pct.get() / 100.0).clamp(0.0, 1.0));
        self.mix_smoother
            .set_target((shared.mix_pct.get() / 100.0).clamp(0.0, 1.0));
        self.mod_depth_smoother.set_target(shared.mod_depth());
        if std::mem::take(&mut self.snap_glides) {
            for s in [
                &mut self.predelay_smoother,
                &mut self.size_smoother,
                &mut self.diffusion_smoother,
                &mut self.mix_smoother,
                &mut self.mod_depth_smoother,
            ] {
                s.snap(s.target());
            }
            self.cell_left = 0;
        }

        let rt60 = shared
            .decay_s
            .get()
            .clamp(DECAY_MIN_S as f32, DECAY_MAX_S as f32);
        let hf_damping = (shared.hf_damping_pct.get() / 100.0).clamp(0.0, 1.0);
        let lf_damping = (shared.lf_damping_pct.get() / 100.0).clamp(0.0, 1.0);
        let mod_rate = shared
            .mod_rate_hz
            .get()
            .clamp(MOD_RATE_MIN_HZ as f32, MOD_RATE_MAX_HZ as f32);
        let distance = (shared.distance_pct.get() / 100.0).clamp(0.0, 1.0);
        let width = (shared.width_pct.get() / 100.0).clamp(0.0, 1.0);
        let shimmer_amount = shared.shimmer_amount();
        let duck = DuckSettings {
            amount_db: shared
                .duck_amount_db
                .get()
                .clamp(0.0, DUCK_AMOUNT_MAX_DB as f32),
            attack_ms: shared
                .duck_attack_ms
                .get()
                .clamp(DUCK_ATTACK_MIN_MS as f32, DUCK_ATTACK_MAX_MS as f32),
            release_ms: shared
                .duck_release_ms
                .get()
                .clamp(DUCK_RELEASE_MIN_MS as f32, DUCK_RELEASE_MAX_MS as f32),
        };
        let duck_ms_to_ticks = Ducker::ms_to_ticks(sr);

        // Distance rebalances the early sound against the tank.
        let er_gain = 1.0 - distance * 0.7;

        let n = in_l.len().min(in_r.len()).min(out_l.len()).min(out_r.len());
        for i in 0..n {
            if self.cell_left == 0 {
                self.next_cell(rt60, hf_damping, lf_damping);
            }
            let at = (GAIN_CELL_FRAMES - self.cell_left) as f32;
            self.cell_left -= 1;
            let gains: [f32; NUM_CHANNELS] =
                std::array::from_fn(|k| self.cell_gains[k] + self.cell_steps[k] * at);
            let size = self.size_smoother.tick();
            // A floor above 0: reading a delay line before it's been written
            // that far back returns stale content, not silence.
            let predelay_samples = self.predelay_smoother.tick().max(1.0);

            let pd_l = self
                .input_cut_l
                .process(self.predelay_l.read(predelay_samples));
            let pd_r = self
                .input_cut_r
                .process(self.predelay_r.read(predelay_samples));
            self.predelay_l.write(in_l[i]);
            self.predelay_r.write(in_r[i]);

            let diffusion = self.diffusion_smoother.tick();
            let diffuser_length = dsp::diffuser_length_samples(size, diffusion, sr);
            let (diff_l, early_l) = self.diffuser_l.process(pd_l, diffuser_length);
            let (diff_r, early_r) = self.diffuser_r.process(pd_r, diffuser_length);

            // Shimmer: last sample's pitch-shifted output joins the tank injection
            // after the diffuser (a one-sample feedback loop, not an ordering bug).
            let injection = dsp::tank_injection(&diff_l, &diff_r, self.shimmer_feedback);

            let channels = self.tank.process(
                &injection,
                dsp::tank_scale(size),
                &gains,
                mod_rate,
                self.mod_depth_smoother.tick(),
            );

            // Width blends the 8-channel mono sum (0) with a decorrelated
            // even/odd split (1).
            let mono_sum: f32 = channels.iter().sum::<f32>() / NUM_CHANNELS as f32;
            let even_sum: f32 = channels.iter().step_by(2).sum::<f32>() / (NUM_CHANNELS / 2) as f32;
            let odd_sum: f32 =
                channels.iter().skip(1).step_by(2).sum::<f32>() / (NUM_CHANNELS / 2) as f32;
            let tail_l = mono_sum * (1.0 - width) + even_sum * width;
            let tail_r = mono_sum * (1.0 - width) + odd_sum * width;
            // The early part takes the same blend: Width 0 is mono for it too.
            let early_mono = 0.5 * (early_l + early_r);
            let er_l = (early_mono * (1.0 - width) + early_l * width) * er_gain;
            let er_r = (early_mono * (1.0 - width) + early_r * width) * er_gain;

            let shimmer_src = (tail_l + tail_r) * 0.5;
            self.shimmer_feedback = if shimmer_amount > 0.0 {
                self.pitch_shifter.process(shimmer_src) * shimmer_amount
            } else {
                self.pitch_shifter.write_only(shimmer_src);
                0.0
            };

            // Only the wet output is ducked: the tank keeps building, so
            // the tail is there in full when the input lets go.
            let duck_gain = self
                .ducker
                .next_gain(in_l[i], in_r[i], duck, duck_ms_to_ticks);
            #[cfg(test)]
            let (er_l, er_r) = if self.early_muted {
                (0.0, 0.0)
            } else {
                (er_l, er_r)
            };
            #[cfg(test)]
            let (tail_l, tail_r) = if self.tail_muted {
                (0.0, 0.0)
            } else {
                (tail_l, tail_r)
            };
            let wet_l = (er_l + tail_l) * duck_gain;
            let wet_r = (er_r + tail_r) * duck_gain;

            // `mix_law::dry_wet_gains`, the spillover blend.
            let mix = self.mix_smoother.tick();
            let (dry_gain, wet_gain) = mix_law::dry_wet_gains(mix);
            out_l[i] = in_l[i] * dry_gain + wet_l * wet_gain;
            out_r[i] = in_r[i] * dry_gain + wet_r * wet_gain;
        }
    }
}

/// The instance behind `plugin_data`: `Shared` for every callback,
/// `AudioState` for the audio-thread ones (see `Instance`).
type Plugin = Instance<Shared, AudioState>;

fn new_instance(host: *const ClapHost) -> Plugin {
    // A placeholder rate — real DSP sizing happens in `activate()`,
    // once the host tells us the real one, same as `slimphonic_delay`.
    let sample_rate = 48_000.0f32;
    let default = |id: u32| AtomicF32::new(PARAM_SPECS[id as usize].default as f32);
    Instance::new(
        host,
        Shared {
            predelay_ms: default(PARAM_PREDELAY_MS),
            size: default(PARAM_SIZE),
            decay_s: default(PARAM_DECAY_S),
            distance_pct: default(PARAM_DISTANCE),
            diffusion_pct: default(PARAM_DIFFUSION),
            width_pct: default(PARAM_WIDTH),
            mod_rate_hz: default(PARAM_MOD_RATE_HZ),
            mod_depth_pct: default(PARAM_MOD_DEPTH),
            hf_damping_pct: default(PARAM_HF_DAMPING),
            lf_damping_pct: default(PARAM_LF_DAMPING),
            shimmer_pct: default(PARAM_SHIMMER),
            mix_pct: default(PARAM_MIX),
            duck_amount_db: default(PARAM_DUCK_AMOUNT_DB),
            duck_attack_ms: default(PARAM_DUCK_ATTACK_MS),
            duck_release_ms: default(PARAM_DUCK_RELEASE_MS),
            tail: TailCell::default(),
        },
        AudioState {
            sample_rate: sample_rate as f64,
            predelay_l: DelayLine::new(
                ((PREDELAY_MAX_MS / 1000.0) as f32 * sample_rate) as usize + 8,
            ),
            predelay_r: DelayLine::new(
                ((PREDELAY_MAX_MS / 1000.0) as f32 * sample_rate) as usize + 8,
            ),
            input_cut_l: biquad::Biquad::new(dsp::input_cut_coeffs(sample_rate)),
            input_cut_r: biquad::Biquad::new(dsp::input_cut_coeffs(sample_rate)),
            diffuser_l: Diffuser::new(0, sample_rate),
            diffuser_r: Diffuser::new(1, sample_rate),
            tank: Tank::new(sample_rate),
            pitch_shifter: PitchShifterUp::new(sample_rate),
            shimmer_feedback: 0.0,
            ducker: Ducker::new(sample_rate),
            sleep_gap: SleepGap::default(),
            snap_glides: false,
            cell_gains: [0.0; NUM_CHANNELS],
            cell_steps: [0.0; NUM_CHANNELS],
            cell_left: 0,
            events: ParamEvents::new(),
            #[cfg(test)]
            early_muted: false,
            #[cfg(test)]
            tail_muted: false,
            predelay_smoother: smoothing::OnePoleSmoother::new(
                PARAM_SPECS[PARAM_PREDELAY_MS as usize].default as f32 * 0.001 * sample_rate,
                PREDELAY_SMOOTH_MS,
                sample_rate,
            ),
            size_smoother: smoothing::OnePoleSmoother::new(
                PARAM_SPECS[PARAM_SIZE as usize].default as f32,
                SIZE_SMOOTH_MS,
                sample_rate,
            ),
            diffusion_smoother: smoothing::OnePoleSmoother::new(
                PARAM_SPECS[PARAM_DIFFUSION as usize].default as f32 / 100.0,
                SIZE_SMOOTH_MS,
                sample_rate,
            ),
            mix_smoother: smoothing::OnePoleSmoother::new(0.0, MIX_SMOOTH_MS, sample_rate),
            mod_depth_smoother: smoothing::OnePoleSmoother::new(0.0, SIZE_SMOOTH_MS, sample_rate),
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

    fn set_value(&self, param_id: u32, value: f64) {
        self.0.shared().set_value(param_id, value)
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
        let shared = Plugin::shared_of(plugin);
        Plugin::audio_of(plugin).activate(shared, sample_rate);
        shared.update_tail(sample_rate);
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
        let slept = inst.sleep_gap.skipped(proc.steady_time, frame_count as u32);
        if slept > 0 {
            inst.catch_up(shared, slept);
        }
        let (in_l, in_r) = stereo_slices(inputs, frame_count);
        let (out_l, out_r) = stereo_slices_mut(outputs, frame_count);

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
        // After the block's param changes: the tail they leave.
        shared.update_tail(inst.sample_rate);
        CLAP_PROCESS_TAIL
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
            (CLAP_EXT_TAIL, ext(&TAIL_EXT)),
        ],
    )
}

// clap.audio-ports: one stereo input, one stereo output

impl PluginAudioPorts for Shared {
    const INPUTS: &'static [AudioPort] = &[AudioPort::stereo("Input")];
    const OUTPUTS: &'static [AudioPort] = &[AudioPort::stereo("Output")];
}

static AUDIO_PORTS_EXT: ClapPluginAudioPorts = Plugin::audio_ports_ext();

// clap.params

static PARAMS_EXT: ClapPluginParams = Plugin::params_ext();

// clap.tail: see `Shared::tail_seconds`

static TAIL_EXT: ClapPluginTail = Plugin::tail_ext();

// clap.state: the same fixed-layout format as the Delay

const STATE_MAGIC: u32 = 0x5350_5256; // "SPRV"
const STATE_VERSION: u32 = 1;

static STATE_EXT: ClapPluginState = Plugin::f64_state_ext::<STATE_MAGIC, STATE_VERSION>();

// Descriptor, factory, entry point

const PLUGIN_ID: &CStr = c"com.slimphonic.reverb";

static PLUGIN_INFO: PluginInfo = PluginInfo {
    id: PLUGIN_ID,
    name: c"Slim Reverb",
    vendor: c"Slimphonic",
    version: c"0.1.0",
    description: c"An 8-channel feedback delay network reverb with a Hadamard input diffuser that also gives the early sound, frequency-dependent damping, and shimmer",
    features: &[c"audio-effect", c"reverb"],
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

#[cfg(test)]
mod standard_tests {
    clap_test_host::standard_plugin_tests! {
        entry: &super::clap_entry, id: super::PLUGIN_ID, instrument: false,
        shared: super::Shared,
        step: (super::PARAM_MIX, 100.0),
    }
}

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
            inst.set_value(id, value);
        }
        inst.activate(sample_rate);
        inst
    }

    #[test]
    fn zero_mix_leaves_the_signal_unchanged() {
        let mut inst = instance_at(48_000.0);
        inst.set_value(PARAM_MIX, 0.0);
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

    /// Two renders of the same input, each after a reset, are identical sample for sample:
    /// the tank's modulation starts at the same phase, and a Size still gliding at the reset
    /// stands on its target.
    #[test]
    fn a_reset_restores_the_start_up_state() {
        let mut inst = instance_with_params(48_000.0, &[(PARAM_MOD_DEPTH, 100.0)]);
        let input: Vec<f32> = (0..4096).map(|i| (i as f32 * 0.05).sin()).collect();
        let render = |inst: &mut PluginInstance| {
            inst.0.audio_mut().deactivate();
            let (mut l, mut r) = (vec![0.0f32; 4096], vec![0.0f32; 4096]);
            inst.process_block(&input, &input, &mut l, &mut r);
            (l, r)
        };
        inst.set_value(PARAM_SIZE, 2.0);
        let first = render(&mut inst);
        let second = render(&mut inst);
        assert!(first.0.iter().any(|v| v.abs() > 1e-3), "something sounds");
        assert_eq!(first, second);
    }

    #[test]
    fn an_impulse_produces_a_decaying_tail_consistent_with_its_own_decay_setting() {
        // Diffusion at 0% and the early part left out: it is
        // sharp arrivals, and comparing the first 50ms against 300ms mostly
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
        // The worst corners of the measured grid, no damping: (decay, size, mod depth).
        for (decay, size, depth) in [(30.0, 1.2, 15.0), (15.0, 1.0, 0.0)] {
            let mut inst = instance_with_params(
                48_000.0,
                &[
                    (PARAM_MIX, 100.0),
                    (PARAM_SHIMMER, 100.0),
                    (PARAM_DECAY_S, decay),
                    (PARAM_SIZE, size),
                    (PARAM_HF_DAMPING, 0.0),
                    (PARAM_LF_DAMPING, 0.0),
                    (PARAM_MOD_DEPTH, depth),
                    (PARAM_PREDELAY_MS, 0.0),
                ],
            );
            let mut in_block = vec![0.0f32; 4800];
            in_block[0] = 1.0;
            let (mut out_l, mut out_r) = (in_block.clone(), in_block.clone());
            // The energy of each 10 s; by the last two the Shimmer's own fall has taken over.
            let mut energy = [0.0f32; 6];
            for block in 0..600 {
                inst.process_block(&in_block, &in_block, &mut out_l, &mut out_r);
                in_block[0] = 0.0;
                for &s in out_l.iter().chain(out_r.iter()) {
                    energy[block / 100] += s * s;
                }
            }
            // The claim: at least 3 dB down per 10 s.
            let fall = 10.0 * (energy[4] / energy[5]).log10();
            assert!(
                fall >= 3.0,
                "decay {decay}, size {size}: down {fall} dB, {energy:?}"
            );
        }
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

    /// `clap.tail` covers the ring-out: after a full-scale noise burst, the
    /// wet output falls under -120 dBFS for good before the reported tail
    /// ends, at short and long Decays and Sizes, with the longest Predelay
    /// and undamped (the slowest decay).
    #[test]
    fn the_reported_tail_covers_the_ring_out() {
        const RATE: f64 = 48_000.0;
        for (decay, size, shimmer) in [
            (0.5, SIZE_MIN, 0.0),
            (0.5, SIZE_MAX, 0.0),
            (2.5, 1.0, 0.0),
            (8.0, SIZE_MAX, 0.0),
            (12.0, 1.2, 100.0),
        ] {
            let mut inst = instance_with_params(
                RATE,
                &[
                    (PARAM_DECAY_S, decay),
                    (PARAM_MIX, 100.0),
                    (PARAM_PREDELAY_MS, PREDELAY_MAX_MS),
                    (PARAM_HF_DAMPING, 0.0),
                    (PARAM_LF_DAMPING, 0.0),
                    (PARAM_SIZE, size),
                    (PARAM_SHIMMER, shimmer),
                ],
            );
            inst.0.shared().update_tail(RATE);
            let tail = inst.0.shared().tail.get() as usize;
            let mut seed = 1u32;
            let mut burst = vec![0.0f32; 4800];
            for s in burst.iter_mut() {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                *s = (seed >> 8) as f32 / (1u32 << 23) as f32 - 1.0;
            }
            let (mut out_l, mut out_r) = (vec![0.0f32; 4800], vec![0.0f32; 4800]);
            inst.process_block(&burst, &burst, &mut out_l, &mut out_r);
            // From the burst's end, the last frame above the quiet line.
            let silence = vec![0.0f32; 4800];
            let mut last_loud = 0;
            let total = tail + RATE as usize;
            let mut at = 0;
            while at < total {
                inst.process_block(&silence, &silence, &mut out_l, &mut out_r);
                for (i, (l, r)) in out_l.iter().zip(&out_r).enumerate() {
                    if l.abs().max(r.abs()) > clap_plugin_support::QUIET_PEAK {
                        last_loud = at + i;
                    }
                }
                at += silence.len();
            }
            assert!(
                last_loud < tail,
                "decay {decay} s, size {size}: loud until frame {last_loud}, tail {tail}"
            );
            assert!(last_loud > 0, "decay {decay} s: the tail was heard at all");
        }
    }

    /// After a sleep gap the Size, Predelay and Mix glides stand on their
    /// targets, so a change that woke the reverb for a block and let it
    /// sleep again mid-glide is not heard gliding on the next input.
    #[test]
    fn after_a_sleep_the_smoothers_stand_on_their_targets() {
        let mut inst = instance_at(48_000.0);
        let silence = vec![0.0f32; 256];
        let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
        inst.set_value(PARAM_SIZE, SIZE_MAX);
        inst.set_value(PARAM_PREDELAY_MS, 150.0);
        inst.set_value(PARAM_MIX, 90.0);
        inst.process_block(&silence, &silence, &mut l, &mut r);
        let (shared, audio) = inst.0.parts_mut();
        assert_ne!(audio.size_smoother.value(), audio.size_smoother.target());
        audio.catch_up(shared, 48_000);
        inst.process_block(&silence, &silence, &mut l, &mut r);
        let (_, audio) = inst.0.parts_mut();
        assert_eq!(audio.size_smoother.value(), SIZE_MAX as f32);
        assert_eq!(
            audio.predelay_smoother.value(),
            audio.predelay_smoother.target()
        );
        assert_eq!(audio.mix_smoother.value(), 0.9);
    }
}
