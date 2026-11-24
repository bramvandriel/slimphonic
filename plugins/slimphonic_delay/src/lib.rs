//! The bundled stereo delay, a CLAP effect in Rust built on
//! `crates/biquad`/`delay_line`/`mix_law`/`ducker`. Raw ABI structs come from
//! `crates/clap_abi`; the binary is committed.
//!
//! Rebuild after editing:
//!   scripts/ritual.sh rebuild-clap delay
//!
//! Free-ms or tempo-synced time per channel, independent feedback,
//! Ping-Pong, low/high cut on the repeats, feedback saturation
//! (`dsp::soft_clip`), tape-style modulation (`dsp::Lfo`, channels 90°
//! apart, up to +-3 ms), Diffusion (`dsp::Diffuser`, level-neutral all-pass
//! sections) and Ducking of the wet (`ducker::Ducker`, as the Reverb has it;
//! the repeats keep running underneath). Freeze and Reverse were scoped out. Every parameter is a plain atomic read fresh each
//! block; the delay lines are sized once in `activate()`. Params are
//! declared in Time, Feedback, Filter, Character, Output, Ducking order.
//!
//! Main-thread callbacks (`state_load`, `params.*`) touch only the param
//! atomics; the DSP state is the audio thread's alone (see `Instance`).
//!
//! `process` returns `CLAP_PROCESS_TAIL` with `clap.tail` answering how
//! long the repeats last after the input stopped (`AudioState::tail`), so a
//! host may stop processing it once they have died away; the gaps between
//! repeats are why a tail, not the output going quiet, decides.

mod dsp;

#[cfg(test)]
mod character_tests;

use biquad::{Biquad, BiquadCoeffs, FilterKind, FilterParams, OnePoleSmoother, BUTTERWORTH_Q};
use clap_abi::*;
use clap_plugin_support::{
    does_nothing, ext, ext_lookup, param_values, passes_to_fall, returns_true, tail_frames,
    write_c_string, Instance, ParamEvents, ParamSpec, PluginInfo, PluginParams, PluginRender,
    PluginTail, RenderMode, SegmentWalker, SleepGap, TailCell, INFINITE_TAIL,
};
use dsp::{DelayLine, Diffuser, FeedbackClip, Lfo};
use ducker::{DuckSettings, Ducker};
use std::ffi::{c_char, c_void, CStr};
use waveshaping::OfflineOversampler2x;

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

const TIME_MIN_MS: f64 = 1.0;
const TIME_MAX_MS: f64 = 2000.0;
const LOW_CUT_MIN_HZ: f64 = 20.0;
const LOW_CUT_MAX_HZ: f64 = 2000.0;
const HIGH_CUT_MIN_HZ: f64 = 500.0;
const HIGH_CUT_MAX_HZ: f64 = 20_000.0;
const MOD_RATE_MIN_HZ: f64 = 0.02;
const MOD_RATE_MAX_HZ: f64 = 8.0;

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
// Appended after Output so existing indices and automation don't shift.
const PARAM_DUCK_AMOUNT_DB: u32 = 15;
const PARAM_DUCK_ATTACK_MS: u32 = 16;
const PARAM_DUCK_RELEASE_MS: u32 = 17;
const TOTAL_PARAM_COUNT: u32 = 18;

/// Every parameter in id order: name, module, range and default, the one
/// table `clap.params` and the initial values read.
static PARAM_SPECS: [ParamSpec; TOTAL_PARAM_COUNT as usize] = [
    // Synced by default.
    ParamSpec::in_module("Time", "Sync", 0.0, 1.0, 1.0).stepped(),
    ParamSpec::in_module("Time", "Time L", TIME_MIN_MS, TIME_MAX_MS, 350.0),
    ParamSpec::in_module("Time", "Time R", TIME_MIN_MS, TIME_MAX_MS, 350.0),
    // Default index 8 is "1/8".
    ParamSpec::in_module("Time", "Div L", 0.0, (DIVISIONS.len() - 1) as f64, 8.0).stepped(),
    ParamSpec::in_module("Time", "Div R", 0.0, (DIVISIONS.len() - 1) as f64, 8.0).stepped(),
    ParamSpec::in_module("Feedback", "Feedback L", 0.0, 100.0, 35.0),
    ParamSpec::in_module("Feedback", "Feedback R", 0.0, 100.0, 35.0),
    ParamSpec::in_module("Feedback", "Ping-Pong", 0.0, 1.0, 0.0).stepped(),
    // Both cuts default to effectively off.
    ParamSpec::in_module("Filter", "Low Cut", LOW_CUT_MIN_HZ, LOW_CUT_MAX_HZ, 20.0),
    ParamSpec::in_module(
        "Filter",
        "High Cut",
        HIGH_CUT_MIN_HZ,
        HIGH_CUT_MAX_HZ,
        20_000.0,
    ),
    ParamSpec::in_module("Character", "Drive", 0.0, 100.0, 0.0),
    ParamSpec::in_module(
        "Character",
        "Mod Rate",
        MOD_RATE_MIN_HZ,
        MOD_RATE_MAX_HZ,
        0.4,
    ),
    ParamSpec::in_module("Character", "Mod Depth", 0.0, 100.0, 0.0),
    ParamSpec::in_module("Character", "Diffusion", 0.0, 100.0, 0.0),
    ParamSpec::in_module("Output", "Mix", 0.0, 100.0, 30.0),
    // The Reverb's ducking, same names, ranges and defaults (`ducker`): off
    // by default; the wet ducks while the input plays and the repeats come
    // back, 300 ms to follow a phrase.
    ParamSpec::in_module("Ducking", "Duck Amount", 0.0, ducker::AMOUNT_MAX_DB, 0.0),
    ParamSpec::in_module(
        "Ducking",
        "Duck Attack",
        ducker::ATTACK_MIN_MS,
        ducker::ATTACK_MAX_MS,
        5.0,
    ),
    ParamSpec::in_module(
        "Ducking",
        "Duck Release",
        ducker::RELEASE_MIN_MS,
        ducker::RELEASE_MAX_MS,
        300.0,
    ),
];

// Plugin state

/// The furthest modulation ever pushes the read position past the base
/// time (Mod Depth 100 %, tape-wobble scale: more reads as a chorus, not a
/// delay); `activate` reserves this much extra delay-line headroom.
const MAX_MOD_DEPTH_MS: f64 = 3.0;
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
/// Ping-Pong's input gain on `L + R`: `(L + R) / 2` times `√2`. A centred
/// source used to echo on both sides at once (energy `2x²`); now its first
/// echo is on one side only, and `√2` keeps that echo's energy at `2x²`, so
/// it is as loud as before.
const PING_PONG_INPUT_GAIN: f32 = std::f32::consts::FRAC_1_SQRT_2;
/// How long Ping-Pong's input takes to move to the other line when the
/// start side changes (the Feedback knobs crossing): a ramp, not a jump,
/// so a running input doesn't click.
const PING_PONG_SIDE_RAMP_MS: f32 = 10.0;

/// One channel's delay line, tone filters and diffuser; L and R each own
/// a full instance so independent time/feedback has independent state.
struct Channel {
    delay: DelayLine,
    low_cut: Biquad,
    high_cut: Biquad,
    diffuser: Diffuser,
    clip: FeedbackClip,
    /// Export runs the clip 2x oversampled; built at activation.
    clip_oversampler: Option<OfflineOversampler2x>,
    lfo: Lfo,
    /// Where `reset` puts the LFO back, so every Play starts the
    /// modulation in the same place.
    lfo_initial_phase: f32,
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
            clip: FeedbackClip::default(),
            clip_oversampler: None,
            lfo: Lfo::new(lfo_initial_phase),
            lfo_initial_phase,
            time_smoother: OnePoleSmoother::new(0.0, TIME_SMOOTH_MS, sample_rate),
            feedback_smoother: OnePoleSmoother::new(0.0, FEEDBACK_SMOOTH_MS, sample_rate),
        }
    }

    fn reset(&mut self) {
        self.delay.reset();
        self.low_cut.reset();
        self.high_cut.reset();
        self.diffuser.reset();
        self.clip.reset();
        if let Some(os) = &mut self.clip_oversampler {
            os.reset();
        }
        self.lfo = Lfo::new(self.lfo_initial_phase);
    }

    /// The clip through the oversampler when there is one, else straight.
    #[inline]
    fn clip(&mut self, x: f32, drive: f32) -> f32 {
        match &mut self.clip_oversampler {
            Some(os) => os.process(x, |s| self.clip.process(s, drive)),
            None => self.clip.process(x, drive),
        }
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
    duck_amount_db: AtomicF32,
    duck_attack_ms: AtomicF32,
    duck_release_ms: AtomicF32,
    /// `clap.tail`'s answer, worked out at `activate` and by every block.
    tail: TailCell,
    /// Export runs the feedback clip 2x oversampled (`clap.render`).
    render: RenderMode,
}

impl PluginRender for Shared {
    fn render_mode(&self) -> &RenderMode {
        &self.render
    }
}

impl PluginTail for Shared {
    fn tail(&self) -> &TailCell {
        &self.tail
    }
}

/// The most the Diffusion's all-pass sections can raise a frequency in the
/// loop: none (their magnitude is exactly flat).
const DIFFUSER_PEAK_GAIN: f64 = 1.0;
/// How far the input may sit over full scale, and the -120 dBFS the
/// repeats fall to: the dB a tail falls, before the loop's own build-up.
const TAIL_FALL_DB: f64 = 10.0 + 120.0;
/// Room for the diffusers' own ringing and the filters'.
const TAIL_MARGIN_S: f64 = 0.05;

/// How long the longest all-pass section rings after a repeat at this
/// Diffusion: its impulse response falls by g per section length.
fn diffuser_ring_s(diffusion: f64) -> f64 {
    let g = diffusion * dsp::DIFFUSER_MAX_G as f64;
    if g <= 0.0 {
        return 0.0;
    }
    let longest = dsp::DIFFUSER_SECTION_SAMPLES_44K[1] as f64 / 44_100.0;
    longest * (1e-6f64.ln() / g.ln()).max(0.0) + longest
}

impl PluginParams for Shared {
    const COUNT: u32 = TOTAL_PARAM_COUNT;

    fn spec(id: u32) -> Option<ParamSpec> {
        PARAM_SPECS.get(id as usize).cloned()
    }

    /// Applies one `clap.params` value change, shared by the in-block
    /// event stream and `params.flush`.
    fn set_value(&self, param_id: u32, value: f64) {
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
            PARAM_DUCK_AMOUNT_DB => self.duck_amount_db.set(value as f32),
            PARAM_DUCK_ATTACK_MS => self.duck_attack_ms.set(value as f32),
            PARAM_DUCK_RELEASE_MS => self.duck_release_ms.set(value as f32),
            _ => {}
        }
    }

    fn value(&self, param_id: u32) -> Option<f64> {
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
            PARAM_DUCK_AMOUNT_DB => self.duck_amount_db.get() as f64,
            PARAM_DUCK_ATTACK_MS => self.duck_attack_ms.get() as f64,
            PARAM_DUCK_RELEASE_MS => self.duck_release_ms.get() as f64,
            _ => return None,
        })
    }

    fn value_to_text(id: u32, value: f64) -> Option<String> {
        Some(match id {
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
            PARAM_DUCK_AMOUNT_DB => format!("{value:.1} dB"),
            PARAM_DUCK_ATTACK_MS => format!("{value:.1} ms"),
            PARAM_DUCK_RELEASE_MS => format!("{value:.0} ms"),
            _ => return None,
        })
    }
}

/// What only the audio-thread callbacks touch (see `Instance::audio_of`).
struct AudioState {
    sample_rate: f64,
    /// The last tempo seen from the transport, kept across blocks so Sync
    /// mode has a value on a block without a transport event.
    tempo_bpm: f64,

    left: Channel,
    right: Channel,
    mix_smoother: OnePoleSmoother,
    /// Ducks the wet tap on the way to the output mix, never the lines.
    ducker: Ducker,
    /// Which line Ping-Pong feeds the input into: 0 left, 1 right, in
    /// between while ramping (`PING_PONG_SIDE_RAMP_MS`).
    ping_pong_side: f32,
    /// The frames the host let the delay sleep, which the modulation
    /// catches up on as if it had run through the sleep
    /// (`SleepGap`, from `steady_time`); a muted track or a dry bypass
    /// doesn't advance `steady_time`, so the LFO waits out those as before.
    sleep_gap: SleepGap,
    /// Set by `catch_up`: the next block's glides start on their targets.
    snap_glides: bool,
    /// This block's own `(time, param_id, value)` events, collected once.
    events: ParamEvents,
}

impl AudioState {
    /// Applies `params` (indices into this block's events) to the atomics.
    fn apply_params(&mut self, shared: &Shared, params: std::ops::Range<usize>) {
        for &(_, id, value) in &self.events[params] {
            shared.set_value(id, value);
        }
    }

    fn activate(&mut self, shared: &Shared, sample_rate: f64) {
        self.sample_rate = sample_rate.max(1.0);
        let sr = self.sample_rate as f32;
        self.left = Channel::new(sr, 0.0);
        self.right = Channel::new(sr, std::f32::consts::FRAC_PI_2);
        // Fixed until the next activation; a render-mode change asks the host for one.
        if shared.render.is_offline() {
            self.left.clip_oversampler = Some(OfflineOversampler2x::new());
            self.right.clip_oversampler = Some(OfflineOversampler2x::new());
        }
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
        self.ducker = Ducker::new(sr);
        self.ping_pong_side = ping_pong_start_side(shared);
        self.sleep_gap.forget();
    }

    fn deactivate(&mut self) {
        self.left.reset();
        self.right.reset();
        self.ducker.reset();
        self.sleep_gap.forget();
    }

    /// Catches the modulation up on the frames the host let the delay
    /// sleep (`SleepGap`).
    fn catch_up(&mut self, shared: &Shared, frames: u64) {
        let sr = self.sample_rate as f32;
        let mod_rate_hz = shared
            .mod_rate_hz
            .get()
            .clamp(MOD_RATE_MIN_HZ as f32, MOD_RATE_MAX_HZ as f32);
        self.left.lfo.advance(frames, mod_rate_hz, sr);
        self.right.lfo.advance(frames, mod_rate_hz, sr);
        // A change that woke it alone may have left a glide halfway; with
        // nothing sounding since, it stands on its target, unheard.
        self.snap_glides = true;
    }

    /// How long the repeats can be heard after the input stopped, in
    /// frames (`clap.tail`): `TAIL_FALL_DB` plus what the loop builds up to
    /// (1 / (1 - g) under a steady input) at the loop's gain per repeat,
    /// one longest delay each, and one more for the first. The loop gain is
    /// the larger Feedback (where it is gliding to, or from) times
    /// `DIFFUSER_PEAK_GAIN` (1: the diffuser is level-neutral); at 1 or more
    /// the tail is infinite (the soft clip keeps such a loop ringing). The
    /// filters, the soft clip and the ducker only ever take gain away. The
    /// diffuser's sections ring on after each repeat, so the margin adds
    /// their fall to -120 dBFS at the current Diffusion.
    fn tail(&self, shared: &Shared) -> u32 {
        let sr = self.sample_rate;
        let longest = |c: &Channel| c.time_smoother.value().max(c.time_smoother.target()) as f64;
        let delay_s =
            longest(&self.left).max(longest(&self.right)) / sr + MAX_MOD_DEPTH_MS / 1000.0;
        let feedback = |c: &Channel, pct: f32| {
            c.feedback_smoother
                .value()
                .max((pct / 100.0).clamp(0.0, MAX_FEEDBACK)) as f64
        };
        let g = feedback(&self.left, shared.feedback_l_pct.get())
            .max(feedback(&self.right, shared.feedback_r_pct.get()));
        let diffusion = (shared.diffusion_pct.get() / 100.0).clamp(0.0, 1.0) as f64;
        let loop_gain = g * (1.0 + diffusion * (DIFFUSER_PEAK_GAIN - 1.0));
        if loop_gain >= 1.0 {
            return INFINITE_TAIL;
        }
        let build_up_db = -decibel::gain_to_db_f64(1.0 - loop_gain);
        match passes_to_fall(loop_gain, TAIL_FALL_DB + build_up_db) {
            Some(passes) => tail_frames(
                (passes + 1) as f64 * delay_s + TAIL_MARGIN_S + diffuser_ring_s(diffusion),
                sr,
            ),
            None => INFINITE_TAIL,
        }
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
        let side_target = ping_pong_start_side(shared);
        if !ping_pong {
            // Ready for the moment Ping-Pong turns on.
            self.ping_pong_side = side_target;
        }
        let side_step = 1.0 / (PING_PONG_SIDE_RAMP_MS / 1000.0 * sr).max(1.0);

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
        if std::mem::take(&mut self.snap_glides) {
            for s in [
                &mut self.left.time_smoother,
                &mut self.right.time_smoother,
                &mut self.left.feedback_smoother,
                &mut self.right.feedback_smoother,
                &mut self.mix_smoother,
            ] {
                s.snap(s.target());
            }
        }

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
                q: BUTTERWORTH_Q,
            },
            sr,
        );
        let lp_coeffs = BiquadCoeffs::from_params(
            &FilterParams {
                kind: FilterKind::LowPass,
                freq_hz: high_cut_hz,
                gain_db: 0.0,
                q: BUTTERWORTH_Q,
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

        let clip_latency = if self.left.clip_oversampler.is_some() {
            OfflineOversampler2x::latency_samples() as f32
        } else {
            0.0
        };
        // The diffuser delays every repeat by its sections' lengths (the
        // centre of its smear, at any Diffusion); read that much earlier.
        let loop_latency = clip_latency + Diffuser::latency_samples(sr) as f32;
        let duck = DuckSettings {
            amount_db: shared
                .duck_amount_db
                .get()
                .clamp(0.0, ducker::AMOUNT_MAX_DB as f32),
            attack_ms: shared
                .duck_attack_ms
                .get()
                .clamp(ducker::ATTACK_MIN_MS as f32, ducker::ATTACK_MAX_MS as f32),
            release_ms: shared
                .duck_release_ms
                .get()
                .clamp(ducker::RELEASE_MIN_MS as f32, ducker::RELEASE_MAX_MS as f32),
        };
        let duck_ms_to_ticks = Ducker::ms_to_ticks(sr);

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
            // as a comb filter, not a delay. The diffuser's and the
            // oversampler's latency is in the loop, so the line is read that
            // much early and every repeat still lands on its time (a Time
            // under that latency plus the floor cannot, and lands later).
            let eff_delay_l = (base_delay_l + lfo_l * mod_depth_samples - loop_latency).max(4.0);
            let eff_delay_r = (base_delay_r + lfo_r * mod_depth_samples - loop_latency).max(4.0);

            let raw_l = self.left.delay.read(eff_delay_l);
            let raw_r = self.right.delay.read(eff_delay_r);

            let filtered_l = self.left.high_cut.process(self.left.low_cut.process(raw_l));
            let filtered_r = self
                .right
                .high_cut
                .process(self.right.low_cut.process(raw_r));

            let diffused_l = self.left.diffuser.process(filtered_l, diffusion);
            let diffused_r = self.right.diffuser.process(filtered_r, diffusion);

            let tap_l = self.left.clip(diffused_l, drive);
            let tap_r = self.right.clip(diffused_r, drive);

            let fb_l = self.left.feedback_smoother.tick();
            let fb_r = self.right.feedback_smoother.tick();
            if ping_pong {
                // The input, summed to mono, goes into one line only (the
                // side with more feedback) and each line is fed the other's
                // tap, so even a centred source bounces: echo 1 on the start
                // side, echo 2 on the other, and so on, always full width.
                // Unequal times keep alternating, with uneven gaps (L, R, L
                // at T_start, T_L + T_R, 2 T_start + T_other).
                self.ping_pong_side +=
                    (side_target - self.ping_pong_side).clamp(-side_step, side_step);
                let mono = (in_l[i] + in_r[i]) * PING_PONG_INPUT_GAIN;
                let into_r = mono * self.ping_pong_side;
                let into_l = mono - into_r;
                self.left.delay.write(into_l + tap_r * fb_l);
                self.right.delay.write(into_r + tap_l * fb_r);
            } else {
                self.left.delay.write(in_l[i] + tap_l * fb_l);
                self.right.delay.write(in_r[i] + tap_r * fb_r);
            }

            // `mix_law::dry_wet_gains`, the spillover blend: a plain crossfade
            // dips both signals to half at 50%.
            let mix = self.mix_smoother.tick();
            let (dry_gain, wet_gain) = mix_law::dry_wet_gains(mix);
            // Only the wet tap is ducked: the lines keep running, so the
            // repeats are back when the input stops.
            let duck_gain = self
                .ducker
                .next_gain(in_l[i], in_r[i], duck, duck_ms_to_ticks);
            out_l[i] = in_l[i] * dry_gain + tap_l * wet_gain * duck_gain;
            out_r[i] = in_r[i] * dry_gain + tap_r * wet_gain * duck_gain;
        }
    }
}

/// The instance behind `plugin_data`: `Shared` for every callback,
/// `AudioState` for the audio-thread ones (see `Instance`).
type Plugin = Instance<Shared, AudioState>;

fn new_instance(host: *const ClapHost) -> Plugin {
    // A placeholder rate; real sizing happens in `activate()`.
    let sample_rate = 48_000.0f32;
    let default = |id: u32| AtomicF32::new(PARAM_SPECS[id as usize].default as f32);
    Instance::new(
        host,
        Shared {
            sync: default(PARAM_SYNC),
            time_l_ms: default(PARAM_TIME_L_MS),
            time_r_ms: default(PARAM_TIME_R_MS),
            division_l: default(PARAM_DIVISION_L),
            division_r: default(PARAM_DIVISION_R),
            feedback_l_pct: default(PARAM_FEEDBACK_L),
            feedback_r_pct: default(PARAM_FEEDBACK_R),
            ping_pong: default(PARAM_PING_PONG),
            low_cut_hz: default(PARAM_LOW_CUT_HZ),
            high_cut_hz: default(PARAM_HIGH_CUT_HZ),
            drive_pct: default(PARAM_DRIVE),
            mod_rate_hz: default(PARAM_MOD_RATE_HZ),
            mod_depth_pct: default(PARAM_MOD_DEPTH),
            diffusion_pct: default(PARAM_DIFFUSION),
            mix_pct: default(PARAM_MIX),
            duck_amount_db: default(PARAM_DUCK_AMOUNT_DB),
            duck_attack_ms: default(PARAM_DUCK_ATTACK_MS),
            duck_release_ms: default(PARAM_DUCK_RELEASE_MS),
            tail: TailCell::default(),
            render: RenderMode::default(),
        },
        AudioState {
            sample_rate: sample_rate as f64,
            tempo_bpm: 120.0,
            // Started 90° apart for a little stereo width in the wobble.
            left: Channel::new(sample_rate, 0.0),
            right: Channel::new(sample_rate, std::f32::consts::FRAC_PI_2),
            mix_smoother: OnePoleSmoother::new(0.0, MIX_SMOOTH_MS, sample_rate),
            ducker: Ducker::new(sample_rate),
            ping_pong_side: 0.0,
            sleep_gap: SleepGap::default(),
            snap_glides: false,
            events: ParamEvents::new(),
        },
    )
}

/// Ping-Pong's start side from the Feedback knobs: 1.0 (right) when Feedback
/// R is higher, else 0.0 (left, also on a tie).
fn ping_pong_start_side(shared: &Shared) -> f32 {
    let fb_l = shared.feedback_l_pct.get().clamp(0.0, 100.0);
    let fb_r = shared.feedback_r_pct.get().clamp(0.0, 100.0);
    if fb_r > fb_l {
        1.0
    } else {
        0.0
    }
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

    fn audio_mut(&mut self) -> &mut AudioState {
        self.0.audio_mut()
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

    fn time_target_samples(&mut self, is_left: bool) -> f32 {
        let (shared, audio) = self.0.parts_mut();
        audio.time_target_samples(shared, is_left)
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
        let audio = Plugin::audio_of(plugin);
        audio.activate(shared, sample_rate);
        shared.tail.set(audio.tail(shared));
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
        Plugin::audio_of(plugin).deactivate();
    })
}

unsafe extern "C" fn plugin_process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    clap_abi::guarded_process(plugin, process, || {
        const CLAP_PROCESS_CONTINUE: i32 = 1;
        const CLAP_PROCESS_TAIL: i32 = 3;
        let shared = Plugin::shared_of(plugin);
        let inst = Plugin::audio_of(plugin);
        let proc = &*process;
        let frame_count = proc.frames_count as usize;

        inst.events.clear();
        for event in param_values(proc.in_events) {
            inst.events.push(event);
        }
        inst.events.sort();

        if let Some(tempo) = clap_plugin_support::transport_tempo(process) {
            inst.tempo_bpm = tempo;
        }

        let silent = proc.audio_inputs_count == 0
            || proc.audio_outputs_count == 0
            || frame_count == 0
            || (*proc.audio_inputs).channel_count < 2
            || (*proc.audio_outputs).channel_count < 2
            || (*proc.audio_inputs).data32.is_null()
            || (*proc.audio_outputs).data32.is_null();
        if silent {
            // No audio to render: every event still lands in the atomics.
            inst.apply_params(shared, 0..inst.events.len());
            return CLAP_PROCESS_CONTINUE;
        }
        let input = &*proc.audio_inputs;
        let output = &mut *proc.audio_outputs;
        let in_l = std::slice::from_raw_parts(*input.data32, frame_count);
        let in_r = std::slice::from_raw_parts(*input.data32.add(1), frame_count);
        let out_l = std::slice::from_raw_parts_mut(*output.data32, frame_count);
        let out_r = std::slice::from_raw_parts_mut(*output.data32.add(1), frame_count);

        let slept = inst.sleep_gap.skipped(proc.steady_time, frame_count as u32);
        if slept > 0 {
            inst.catch_up(shared, slept);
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
        shared.tail.set(inst.tail(shared));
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
            (CLAP_EXT_RENDER, ext(&RENDER_EXT)),
        ],
    )
}

// clap.render: the feedback clip 2x oversampled for Export, the read
// position compensating its latency so no repeat moves

static RENDER_EXT: ClapPluginRender = Plugin::render_ext();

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
        info.in_place_pair = u32::MAX;
        true
    })
}

static AUDIO_PORTS_EXT: ClapPluginAudioPorts = ClapPluginAudioPorts {
    count: audio_ports_count,
    get: audio_ports_get,
};

// clap.params

static PARAMS_EXT: ClapPluginParams = Plugin::params_ext();

// clap.tail: see `AudioState::tail`

static TAIL_EXT: ClapPluginTail = Plugin::tail_ext();

// clap.state: magic+version, then every param's f64 in id order.

const STATE_MAGIC: u32 = 0x5350_444c; // "SPDL"
const STATE_VERSION: u32 = 1;

static STATE_EXT: ClapPluginState = Plugin::f64_state_ext::<STATE_MAGIC, STATE_VERSION>();

// Descriptor, factory, entry point

const PLUGIN_ID: &CStr = c"com.slimphonic.delay";

static PLUGIN_INFO: PluginInfo = PluginInfo {
    id: PLUGIN_ID,
    name: c"Slim Delay",
    vendor: c"Slimphonic",
    version: c"0.1.0",
    description: c"A tempo-syncable stereo delay with feedback saturation, tone filtering, diffusion, and time modulation",
    features: &[c"audio-effect", c"delay"],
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
            inst.set_value(id, value);
        }
        inst.activate(sample_rate);
        inst
    }

    /// With Mod Depth up, the modulation starts at the same phase after
    /// every reset: two renders of the same input, each after a reset,
    /// are identical sample for sample.
    #[test]
    fn the_delay_reset_restores_its_lfo_phase() {
        let mut inst = instance_with_params(
            48_000.0,
            &[
                (PARAM_SYNC, 0.0),
                (PARAM_MIX, 100.0),
                (PARAM_TIME_L_MS, 10.0),
                (PARAM_TIME_R_MS, 13.0),
                (PARAM_MOD_RATE_HZ, 3.0),
                (PARAM_MOD_DEPTH, 100.0),
            ],
        );
        let input: Vec<f32> = (0..2048).map(|i| (i as f32 * 0.05).sin()).collect();
        let render = |inst: &mut PluginInstance| {
            inst.audio_mut().deactivate();
            let (mut l, mut r) = (vec![0.0f32; 2048], vec![0.0f32; 2048]);
            inst.process_block(&input, &input, &mut l, &mut r);
            (l, r)
        };
        let (mut l, mut r) = (vec![0.0f32; 700], vec![0.0f32; 700]);
        inst.process_block(&input[..700], &input[..700], &mut l, &mut r);
        let first = render(&mut inst);
        inst.process_block(&input[..700], &input[..700], &mut l, &mut r);
        let second = render(&mut inst);
        assert!(first.0.iter().any(|v| v.abs() > 1e-3), "something sounds");
        assert_eq!(first, second);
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
        inst.set_value(PARAM_MIX, 0.0);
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
        inst.set_value(PARAM_SYNC, 0.0); // free-ms mode, so the Time L/R values below actually apply
        inst.set_value(PARAM_MIX, 100.0);
        inst.set_value(PARAM_FEEDBACK_L, 100.0); // clamped internally to MAX_FEEDBACK
        inst.set_value(PARAM_FEEDBACK_R, 100.0);
        inst.set_value(PARAM_DRIVE, 100.0);
        inst.set_value(PARAM_TIME_L_MS, 2.0);
        inst.set_value(PARAM_TIME_R_MS, 2.0);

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
        inst.audio_mut().tempo_bpm = 120.0; // a quarter note is exactly 0.5s at 120bpm
        inst.set_value(PARAM_SYNC, 1.0);
        // Index 5 is "1/4" in `DIVISIONS` — one full quarter note.
        inst.set_value(PARAM_DIVISION_L, 5.0);
        let samples = inst.time_target_samples(true);
        assert!(
            (samples - 24_000.0).abs() < 1.0,
            "1/4 note at 120bpm @ 48kHz should be exactly 24000 samples, got {samples}"
        );
    }

    /// An impulse of `amp_l`/`amp_r` through the delay at Mix 100, Sync
    /// off, with `params` on top; returns both outputs.
    fn impulse_response(
        amp_l: f32,
        amp_r: f32,
        params: &[(u32, f64)],
        frames: usize,
    ) -> (Vec<f32>, Vec<f32>) {
        let mut all = vec![(PARAM_SYNC, 0.0), (PARAM_MIX, 100.0)];
        all.extend_from_slice(params);
        let mut inst = instance_with_params(48_000.0, &all);
        let mut in_l = vec![0.0f32; frames];
        let mut in_r = vec![0.0f32; frames];
        in_l[0] = amp_l;
        in_r[0] = amp_r;
        let mut out_l = vec![0.0f32; frames];
        let mut out_r = vec![0.0f32; frames];
        inst.process_block(&in_l, &in_r, &mut out_l, &mut out_r);
        (out_l, out_r)
    }

    /// The energy of the echo arriving at `at` samples (a window around it:
    /// the tone filters smear an impulse over a few dozen samples).
    fn echo_energy(out: &[f32], at: usize) -> f32 {
        out[at - 50..at + 150].iter().map(|s| s * s).sum()
    }

    fn db(energy_ratio: f32) -> f32 {
        10.0 * energy_ratio.log10()
    }

    /// 100 ms (4800 samples): long enough that the 20 Hz Low Cut's tail
    /// has died before the next echo.
    const ECHO: usize = 4800;

    fn ping_pong(fb_l: f64, fb_r: f64, time_l: f64, time_r: f64) -> Vec<(u32, f64)> {
        vec![
            (PARAM_PING_PONG, 1.0),
            (PARAM_FEEDBACK_L, fb_l),
            (PARAM_FEEDBACK_R, fb_r),
            (PARAM_TIME_L_MS, time_l),
            (PARAM_TIME_R_MS, time_r),
        ]
    }

    /// Echoes 1..=6 alternate sides, the first on the left if
    /// `first_left`, the other side at least 60 dB down each time.
    fn assert_alternates(out_l: &[f32], out_r: &[f32], first_left: bool, what: &str) {
        for k in 1..=6 {
            let (l, r) = (echo_energy(out_l, k * ECHO), echo_energy(out_r, k * ECHO));
            let on_left = (k % 2 == 1) == first_left;
            let (on, off) = if on_left { (l, r) } else { (r, l) };
            assert!(on > 1e-6, "{what}: echo {k} missing ({l} L, {r} R)");
            assert!(
                db(off / on) <= -60.0,
                "{what}: echo {k} should be on the {} side only, off side {:.1} dB",
                if on_left { "left" } else { "right" },
                db(off / on)
            );
        }
    }

    #[test]
    fn a_centred_source_bounces_starting_on_the_left_when_feedback_is_equal() {
        let params = ping_pong(50.0, 50.0, 100.0, 100.0);
        let (out_l, out_r) = impulse_response(1.0, 1.0, &params, 7 * ECHO);
        assert_alternates(&out_l, &out_r, true, "centred, equal feedback");
    }

    #[test]
    fn ping_pong_starts_on_the_side_with_more_feedback() {
        let params = ping_pong(40.0, 60.0, 100.0, 100.0);
        let (out_l, out_r) = impulse_response(1.0, 1.0, &params, 7 * ECHO);
        assert_alternates(&out_l, &out_r, false, "Feedback R higher");
        let params = ping_pong(60.0, 40.0, 100.0, 100.0);
        let (out_l, out_r) = impulse_response(1.0, 1.0, &params, 7 * ECHO);
        assert_alternates(&out_l, &out_r, true, "Feedback L higher");
    }

    #[test]
    fn one_sided_sources_bounce_from_the_start_side_too() {
        let params = ping_pong(50.0, 50.0, 100.0, 100.0);
        let (out_l, out_r) = impulse_response(1.0, 0.0, &params, 7 * ECHO);
        assert_alternates(&out_l, &out_r, true, "left-only impulse");
        // The input is summed to mono, so a right-only source starts on the
        // start side (left on equal feedback) too.
        let (out_l, out_r) = impulse_response(0.0, 1.0, &params, 7 * ECHO);
        assert_alternates(&out_l, &out_r, true, "right-only impulse");
    }

    #[test]
    fn a_centred_source_s_first_echo_is_as_loud_with_ping_pong_as_without() {
        // Without Ping-Pong a centred source's first echo is on both sides;
        // with it, on one side at √2: the same energy over the pair.
        let times = [(PARAM_TIME_L_MS, 100.0), (PARAM_TIME_R_MS, 100.0)];
        let (off_l, off_r) = impulse_response(1.0, 1.0, &times, 2 * ECHO);
        let params = ping_pong(35.0, 35.0, 100.0, 100.0);
        let (on_l, on_r) = impulse_response(1.0, 1.0, &params, 2 * ECHO);
        let off = echo_energy(&off_l, ECHO) + echo_energy(&off_r, ECHO);
        let on = echo_energy(&on_l, ECHO) + echo_energy(&on_r, ECHO);
        let difference = db(on / off);
        assert!(
            difference.abs() <= 0.5,
            "echo 1: {:.2} dB with Ping-Pong vs {:.2} dB without ({difference:.2} dB apart)",
            db(on),
            db(off)
        );
    }

    #[test]
    fn unequal_times_alternate_with_uneven_gaps() {
        // Start left (equal feedback), L 100 ms, R 150 ms: echoes at 100 ms
        // (L), 250 (R), 350 (L), 500 (R), each pass adding its line's time.
        let params = ping_pong(50.0, 50.0, 100.0, 150.0);
        let (out_l, out_r) = impulse_response(1.0, 1.0, &params, 11 * ECHO);
        let at_ms = |ms: usize| ms * 48;
        for (ms, left) in [(100, true), (250, false), (350, true), (500, false)] {
            let (l, r) = (
                echo_energy(&out_l, at_ms(ms)),
                echo_energy(&out_r, at_ms(ms)),
            );
            let (on, off) = if left { (l, r) } else { (r, l) };
            assert!(
                on > 1e-6 && db(off / on) <= -60.0,
                "echo at {ms} ms: {l} L, {r} R"
            );
        }
        // Nothing where equal times would have put echoes 2 and 3 (only the
        // Low Cut's tail of an earlier echo, 60 dB under echo 1).
        let first = echo_energy(&out_l, at_ms(100));
        for ms in [200, 300] {
            let e = echo_energy(&out_l, at_ms(ms)) + echo_energy(&out_r, at_ms(ms));
            assert!(
                db(e / first) <= -60.0,
                "no echo expected at {ms} ms, got {e}"
            );
        }
    }

    /// `clap.tail` covers the repeats: after a full-scale noise burst,
    /// the output falls under -120 dBFS for good before the reported tail
    /// ends, gaps between repeats and all; with Ping-Pong and unequal
    /// times, and with Diffusion on (it smears the repeats, never raises them).
    #[test]
    fn the_reported_tail_covers_the_repeats() {
        const RATE: f64 = 48_000.0;
        let cases: [&[(u32, f64)]; 3] = [
            &[(PARAM_FEEDBACK_L, 50.0), (PARAM_FEEDBACK_R, 50.0)],
            &[
                (PARAM_PING_PONG, 1.0),
                (PARAM_TIME_L_MS, 120.0),
                (PARAM_TIME_R_MS, 330.0),
                (PARAM_FEEDBACK_L, 70.0),
                (PARAM_FEEDBACK_R, 40.0),
            ],
            &[(PARAM_FEEDBACK_L, 30.0), (PARAM_DIFFUSION, 60.0)],
        ];
        for params in cases {
            let mut all = vec![
                (PARAM_SYNC, 0.0),
                (PARAM_MIX, 100.0),
                (PARAM_TIME_L_MS, 300.0),
                (PARAM_TIME_R_MS, 300.0),
            ];
            all.extend_from_slice(params);
            let mut inst = instance_with_params(RATE, &all);
            let tail = {
                let (shared, audio) = inst.0.parts_mut();
                audio.tail(shared) as usize
            };
            let mut seed = 7u32;
            let mut burst = vec![0.0f32; 4800];
            for s in burst.iter_mut() {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                *s = (seed >> 8) as f32 / (1u32 << 23) as f32 - 1.0;
            }
            let (mut out_l, mut out_r) = (vec![0.0f32; 4800], vec![0.0f32; 4800]);
            inst.process_block(&burst, &burst, &mut out_l, &mut out_r);
            let silence = vec![0.0f32; 4800];
            let (mut last_loud, mut at) = (0, 0);
            while at < tail + RATE as usize {
                inst.process_block(&silence, &silence, &mut out_l, &mut out_r);
                for (i, (l, r)) in out_l.iter().zip(&out_r).enumerate() {
                    if l.abs().max(r.abs()) > clap_plugin_support::QUIET_PEAK {
                        last_loud = at + i;
                    }
                }
                at += silence.len();
            }
            assert!(
                last_loud > 0 && last_loud < tail,
                "{params:?}: loud until {last_loud}, tail {tail}"
            );
        }
        // The diffuser is level-neutral and Feedback stops at 0.98, so no
        // setting makes the loop gain reach 1: the tail is long but finite.
        let mut inst =
            instance_with_params(RATE, &[(PARAM_FEEDBACK_L, 100.0), (PARAM_DIFFUSION, 100.0)]);
        let (shared, audio) = inst.0.parts_mut();
        assert!(audio.tail(shared) < INFINITE_TAIL);
    }

    /// A sleeping delay woken by a Time change alone processes a block or
    /// so and sleeps again with the time still gliding; the glide must not
    /// be heard on the next input after the sleep: after a sleep gap the
    /// smoothers stand on their targets (nothing sounded meanwhile).
    #[test]
    fn after_a_sleep_the_smoothers_stand_on_their_targets() {
        let mut inst = instance_with_params(
            48_000.0,
            &[
                (PARAM_SYNC, 0.0),
                (PARAM_TIME_L_MS, 300.0),
                (PARAM_MIX, 30.0),
            ],
        );
        let silence = vec![0.0f32; 256];
        let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
        inst.process_block(&silence, &silence, &mut l, &mut r);
        // The param that wakes it, one block, then the host sleeps it.
        inst.set_value(PARAM_TIME_L_MS, 1500.0);
        inst.set_value(PARAM_MIX, 80.0);
        inst.set_value(PARAM_FEEDBACK_L, 70.0);
        inst.process_block(&silence, &silence, &mut l, &mut r);
        let (shared, audio) = inst.0.parts_mut();
        assert_ne!(
            audio.left.time_smoother.value(),
            audio.left.time_smoother.target()
        );
        audio.catch_up(shared, 48_000);
        inst.process_block(&silence, &silence, &mut l, &mut r);
        let audio = inst.audio_mut();
        let target = audio.left.time_smoother.target();
        assert_eq!(audio.left.time_smoother.value(), target, "time");
        assert!((target - 1500.0 * 48.0).abs() < 1.0);
        assert_eq!(audio.mix_smoother.value(), 0.8, "mix");
        assert_eq!(audio.left.feedback_smoother.value(), 0.7, "feedback");
    }
}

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
            100.0,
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
mod playback_identity_tests {
    use super::*;

    /// Pinned by a checksum: the oversampler left playback as it was. Retaken
    /// when the diffuser became level-neutral all-pass sections and Drive and
    /// Mod Depth lost range (the plugin's sound changed on purpose), and again when
    /// `DelayLine::read` stopped quantising its fraction (peak difference -64 dBFS
    /// relative to the render's peak).
    #[test]
    fn the_playback_output_is_bit_identical_to_the_one_before_oversampling_existed() {
        let mut inst = PluginInstance::new();
        for (id, v) in [
            (PARAM_SYNC, 0.0),
            (PARAM_TIME_L_MS, 37.0),
            (PARAM_TIME_R_MS, 53.0),
            (PARAM_FEEDBACK_L, 70.0),
            (PARAM_FEEDBACK_R, 60.0),
            (PARAM_DRIVE, 80.0),
            (PARAM_MOD_DEPTH, 30.0),
            (PARAM_DIFFUSION, 40.0),
            (PARAM_MIX, 60.0),
        ] {
            inst.set_value(id, v);
        }
        inst.activate(48_000.0);
        let x: Vec<f32> = (0..16_384)
            .map(|i| {
                let burst = if (i / 4096) % 2 == 0 { 0.8 } else { 0.0 };
                burst * (std::f32::consts::TAU * 777.7 * i as f32 / 48_000.0).sin()
            })
            .collect();
        let (mut l, mut r) = (vec![0.0f32; x.len()], vec![0.0f32; x.len()]);
        for ((xi, li), ri) in x.chunks(256).zip(l.chunks_mut(256)).zip(r.chunks_mut(256)) {
            inst.process_block(xi, xi, li, ri);
        }
        let hash = l.iter().chain(&r).fold(0xcbf2_9ce4_8422_2325u64, |h, v| {
            (h ^ v.to_bits() as u64).wrapping_mul(0x100_0000_01b3)
        });
        // Pins the playback render of the tone bursts above.
        assert_eq!(hash, 0xca8d_3b0b_98d0_fb4c);
    }
}

#[cfg(test)]
mod offline_render_tests {
    use super::*;

    const N: usize = 2048;

    fn instance(offline: bool, params: &[(u32, f64)]) -> PluginInstance {
        let mut inst = PluginInstance::new();
        inst.0.shared().render.set(offline);
        for &(id, v) in params {
            inst.set_value(id, v);
        }
        inst.activate(48_000.0);
        inst
    }

    fn run(inst: &mut PluginInstance, x: &[f32]) -> Vec<f32> {
        let (mut out_l, mut out_r) = (vec![0.0f32; x.len()], vec![0.0f32; x.len()]);
        for ((xi, li), ri) in x
            .chunks(256)
            .zip(out_l.chunks_mut(256))
            .zip(out_r.chunks_mut(256))
        {
            inst.process_block(xi, xi, li, ri);
        }
        out_l
    }

    /// Energy, in dB, of the harmonics (of a sine on DFT bin `k0`) above Nyquist, which fold
    /// back into the band: pure aliasing. Coherent sampling, no window.
    fn alias_energy_db(signal: &[f32], k0: usize) -> f64 {
        let mut total = 0.0;
        for h in 1..=60usize {
            if h * k0 <= N / 2 {
                continue;
            }
            let m = (h * k0) % N;
            let k = if m > N / 2 { N - m } else { m };
            let (mut re, mut im) = (0.0f64, 0.0f64);
            for (i, &v) in signal.iter().enumerate() {
                let a = -std::f64::consts::TAU * ((k * i) % N) as f64 / N as f64;
                re += v as f64 * a.cos();
                im += v as f64 * a.sin();
            }
            total += re * re + im * im;
        }
        10.0 * (total + 1e-30).log10()
    }

    #[test]
    fn offline_aliasing_of_the_driven_clip_is_at_least_10_db_below_playback() {
        // Bins 227, 331, 479 and 613 of 2048 at 48 kHz: 5.3, 7.7, 11.2 and 14.4 kHz.
        for k0 in [227usize, 331, 479, 613] {
            let x: Vec<f32> = (0..3 * N)
                .map(|i| (std::f64::consts::TAU * ((k0 * i) % N) as f64 / N as f64).sin() as f32)
                .collect();
            // Wet only, no repeats, 5 ms, full Drive: the clip alone shapes the output.
            let params = [
                (PARAM_SYNC, 0.0),
                (PARAM_MIX, 100.0),
                (PARAM_TIME_L_MS, 5.0),
                (PARAM_TIME_R_MS, 5.0),
                (PARAM_FEEDBACK_L, 0.0),
                (PARAM_FEEDBACK_R, 0.0),
                (PARAM_DRIVE, 70.0),
                (PARAM_MOD_DEPTH, 0.0),
                (PARAM_HIGH_CUT_HZ, HIGH_CUT_MAX_HZ),
            ];
            let plain = run(&mut instance(false, &params), &x);
            let over = run(&mut instance(true, &params), &x);
            let (a, b) = (
                alias_energy_db(&plain[2 * N..], k0),
                alias_energy_db(&over[2 * N..], k0),
            );
            println!(
                "delay alias bin {k0}: playback {a:.1} dB, 2x {b:.1} dB, gain {:.1} dB",
                a - b
            );
            assert!(a - b >= 10.0, "bin {k0}: playback {a} dB vs 2x {b} dB");
        }
    }

    /// The centroid of the energy in `out[from..to]`: where an echo sits, to a fraction of a
    /// sample.
    fn centroid(out: &[f32], from: usize, to: usize) -> f64 {
        let (num, den) = (from..to).fold((0.0f64, 0.0f64), |(n, d), i| {
            let e = (out[i] as f64).powi(2);
            (n + i as f64 * e, d + e)
        });
        num / den
    }

    /// Where the repeats of an impulse sit (energy centroids), playback then offline.
    fn repeat_times(drive: f64) -> Vec<(f64, f64)> {
        // 20 ms (960 samples), 60 % feedback, an impulse small enough to stay in the clip's
        // linear range; four repeats.
        let mut x = vec![0.0f32; 5 * 960 + 400];
        x[0] = 0.02;
        let params = [
            (PARAM_SYNC, 0.0),
            (PARAM_MIX, 100.0),
            (PARAM_TIME_L_MS, 20.0),
            (PARAM_TIME_R_MS, 20.0),
            (PARAM_FEEDBACK_L, 60.0),
            (PARAM_FEEDBACK_R, 60.0),
            (PARAM_DRIVE, drive),
            (PARAM_MOD_DEPTH, 0.0),
            (PARAM_HIGH_CUT_HZ, HIGH_CUT_MAX_HZ),
        ];
        let plain = run(&mut instance(false, &params), &x);
        let over = run(&mut instance(true, &params), &x);
        (1..=4usize)
            .map(|repeat| {
                let (from, to) = (repeat * 960 - 200, repeat * 960 + 200);
                (centroid(&plain, from, to), centroid(&over, from, to))
            })
            .collect()
    }

    #[test]
    fn offline_repeats_land_on_exactly_the_same_times_as_in_playback_with_drive_off() {
        for (repeat, (a, b)) in repeat_times(0.0).into_iter().enumerate() {
            assert!((a - b).abs() < 0.01, "repeat {}: {a} vs {b}", repeat + 1);
        }
    }

    /// With Drive on, each pass through the clip's ADAA delays a repeat by a fraction of a
    /// sample (about 0.45 at the playback rate, 0.2 at 2x), so the offline repeats sit closer to
    /// the nominal times than the playback ones, and drift by under a quarter of a sample a
    /// repeat. The quietest repeat (the fourth) is given more: its centroid is limited by the
    /// rounding noise of the Drive clip's ADAA quotient, and its bound returns to a quarter when
    /// that quotient is computed without cancellation.
    #[test]
    fn offline_repeats_with_drive_on_sit_closer_to_the_nominal_times_than_playback_s() {
        let nominal = repeat_times(0.0);
        for (i, ((a, b), (n, _))) in repeat_times(50.0).into_iter().zip(nominal).enumerate() {
            let repeat = i + 1;
            println!("repeat {repeat}: nominal {n:.2}, playback {a:.2}, 2x {b:.2}");
            assert!(
                b - n < a - n,
                "repeat {repeat}: offline {b}, playback {a}, nominal {n}"
            );
            let per_repeat = if repeat == 4 { 0.3 } else { 0.25 };
            assert!(
                (b - n).abs() < per_repeat * repeat as f64 + 0.1,
                "repeat {repeat}: offline {b} vs nominal {n}"
            );
        }
    }

    #[test]
    fn processing_offline_neither_allocates_nor_frees() {
        let mut inst = instance(
            true,
            &[
                (PARAM_DRIVE, 70.0),
                (PARAM_FEEDBACK_L, 60.0),
                (PARAM_MIX, 50.0),
            ],
        );
        let x = vec![0.3f32; 1024];
        let (mut l, mut r) = (vec![0.0f32; 1024], vec![0.0f32; 1024]);
        inst.process_block(&x, &x, &mut l, &mut r);
        let before = (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        );
        inst.process_block(&x, &x, &mut l, &mut r);
        assert_eq!(
            before,
            (
                alloc_counter::thread_alloc_count(),
                alloc_counter::thread_free_count()
            )
        );
    }

    #[test]
    fn a_render_mode_change_while_active_asks_the_host_to_restart_and_keeps_the_latency_at_zero() {
        use clap_test_host::TestPlugin;
        let plugin = TestPlugin::new(&super::clap_entry, super::PLUGIN_ID);
        let render = unsafe { plugin.extension::<ClapPluginRender>(CLAP_EXT_RENDER) }
            .expect("the plugin supports clap.render");
        assert!(unsafe { (render.set)(plugin.ptr(), CLAP_RENDER_OFFLINE) });
        assert_eq!(plugin.restart_requests(), 1);
        unsafe {
            let p = plugin.ptr();
            ((*p).stop_processing)(p);
            ((*p).deactivate)(p);
            assert!(((*p).activate)(p, 48_000.0, 1, 8192));
            assert!(((*p).start_processing)(p));
        }
        // The loop's oversampler is compensated in the read position: no latency to report.
        assert_eq!(plugin.latency(), None);
    }

    /// `cargo test --release bench_ -- --ignored --nocapture`: plain against oversampled,
    /// interleaved in one process, ns per stereo frame, Drive and feedback on.
    #[test]
    #[ignore]
    fn bench_the_oversampled_delay_against_the_plain_one() {
        let x: Vec<f32> = (0..96_000).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        let params = [
            (PARAM_DRIVE, 70.0),
            (PARAM_FEEDBACK_L, 60.0),
            (PARAM_FEEDBACK_R, 60.0),
            (PARAM_MIX, 50.0),
        ];
        let time = |offline: bool| {
            let mut inst = instance(offline, &params);
            let t = std::time::Instant::now();
            std::hint::black_box(run(&mut inst, &x));
            t.elapsed().as_nanos() as f64 / x.len() as f64
        };
        let (mut plain, mut over) = (f64::MAX, f64::MAX);
        for _ in 0..7 {
            plain = plain.min(time(false));
            over = over.min(time(true));
        }
        println!(
            "delay: plain {plain:.1} ns/frame, 2x {over:.1} ns/frame ({:.1}x)",
            over / plain
        );
    }
}
