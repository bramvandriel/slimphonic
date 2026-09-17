//! Slimphony's own stereo delay — a real CLAP plugin, hosted the same
//! way the bundled Sampler/TriadicSynth/Parametric EQ are. Authored in Rust
//! (like the Parametric EQ, unlike the C-authored TriadicSynth/old Sampler)
//! specifically so it can depend directly on `crates/biquad`'s already-
//! written, already-tested `Biquad`/`OnePoleSmoother` instead of
//! re-deriving that same math by hand in C a second time — everything
//! *else* about how this project builds/ships a bundled plugin still
//! applies: a small, dependency-light cdylib, hand-rolled `#[repr(C)]`
//! CLAP structs via `crates/clap_abi` (no `clap-sys`/SDK crate), built
//! via a documented manual command (see below) and the resulting binary
//! committed alongside its source, not part of the main `cargo build`.
//!
//! Rebuild after editing:
//!   cargo build --release
//!   cp target/release/libslimphony_delay.so delay.clap
//!
//! Feature set (researched against FabFilter Timeless 3, Soundtoys
//! EchoBoy, Waves H-Delay, Valhalla Delay, and Ableton's own stock
//! Echo/Delay devices before building this, per the user's own request
//! — see the chat for the full comparison): free-ms or tempo-synced
//! musical-division delay time, independently per channel; independent
//! per-channel feedback; an optional Ping-Pong cross-feed; a low-cut +
//! high-cut filter shaping the repeats (`dsp::Diffuser`'s neighbor
//! concern — tone, not smear); feedback-path saturation (`dsp::
//! soft_clip`) for warmth; delay-time modulation (`dsp::Lfo`, tape-style
//! wow/flutter, the two channels started 90 degrees out of phase for a
//! little stereo width to the wobble); and Diffusion (`dsp::Diffuser`,
//! ported from `plugins/slimphony_reverb`'s own Schroeder allpass
//! stages) to soften hard repeats toward something more reverb-like.
//! Deliberately left out after user review: Ducking, Freeze/infinite
//! repeat, and Reverse — all genuinely common in commercial delays, but
//! scoped out for this first pass rather than silently included.
//!
//! Real-time safety in `process()`: every parameter is a plain atomic
//! (`AtomicF32`, same pattern `src/atomic_value.rs`/`audio::TrackHandle`
//! use host-side) written from whichever thread a host calls `params.
//! flush`/delivers events from, and read fresh each block on the audio
//! thread — no locks, no allocation, on the audio thread's own path
//! (the delay lines/filters/diffusers are all sized once, in
//! `activate()`, which runs on the main thread per the CLAP spec).
//!
//! Panel layout: this plugin has no dedicated GUI (per the project's
//! current "assume UI is stable, don't touch it" constraint on this
//! pass) — it renders through `src/ui/effects_ui.rs`'s generic slider
//! panel, which lists params in plain declaration order with no
//! sectioning. Since a flat list is all that panel offers, the params
//! below are declared in the same Time -> Feedback -> Filter ->
//! Character -> Mix order most delay-plugin UIs use (researched
//! alongside the feature set above), so the list itself reads as
//! grouped even without visual dividers. Each one's `module` field is
//! still set correctly to its logical group name for any *other* CLAP
//! host that does render a grouped/hierarchical param tree.

mod dsp;

use biquad::{
    Biquad, BiquadCoeffs, FilterKind, FilterParams, OnePoleSmoother, MAX_LOWPASS_HIGHPASS_Q,
};
use clap_abi::*;
use dsp::{soft_clip, DelayLine, Diffuser, Lfo};
use std::ffi::{c_char, c_void, CStr};

// ============================================================
// Musical divisions, parameter identity, defaults
// ============================================================

/// (label, multiplier of one quarter note) — straight/dotted/triplet
/// down to 1/16, the same division set every tempo-synced delay offers
/// (FabFilter/Valhalla/Ableton all converge on this exact shape).
/// Fixed order: a saved project's stored index depends on it, so never
/// reorder this once shipped — same rule `plugins/slimphony_triadic_synth`'s
/// own `Waveform` encoding follows.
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

/// Every parameter this plugin exposes, in the exact order `clap.
/// params` iterates them — see this crate's own top-of-file doc comment
/// for why that order is deliberately grouped (Time, Feedback, Filter,
/// Character, Output) rather than arbitrary. Never reorder once shipped
/// (`clap.state`'s own flat save format is positional, keyed on this
/// same order via `param_id_at_index`).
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

/// Ids are already a flat, densely-packed `0..TOTAL_PARAM_COUNT` range
/// (no per-band id scheme needed — there's nothing here that repeats
/// per band the way the EQ's params do), so this is just the identity
/// function guarded by range — kept as a named function anyway so every
/// call site (`params_count`/`get_info`/`state_save`/`state_load`)
/// agrees on the same range check in one place.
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
/// The longest a delay-time modulation LFO is ever allowed to push the
/// read position past its own base delay time — see `PluginInstance::
/// activate`'s own delay-line sizing, which reserves this much extra
/// headroom on top of `TIME_MAX_MS` so a fully-modulated long delay
/// never reads past what's actually been written.
const MAX_MOD_DEPTH_MS: f64 = 15.0;
/// The highest feedback this plugin ever actually applies, regardless
/// of the Feedback param's own 0..100% range — see `dsp::soft_clip`'s
/// own doc comment for why staying under 1.0 here is what keeps the
/// whole feedback loop self-limiting rather than able to run away, even
/// before saturation's own hard ceiling does its part. Close enough to
/// 1.0 that a user can still push into long, near-infinite-sounding
/// build-ups if they want to.
const MAX_FEEDBACK: f32 = 0.98;
/// Time constants for the per-sample glides that keep every click-prone
/// control (delay time, feedback, dry/wet mix) from zipper-stepping on
/// a knob move or automation write — see `biquad::OnePoleSmoother`'s
/// own doc comment for what this number means. A delay-time glide
/// doubles as this plugin's answer to "retriggering the read position
/// on a time change would click": sliding smoothly to a new position
/// instead reads as the tape-style pitch-bend real delay hardware does
/// on a time change (Ableton's own Echo device calls this "Repitch"),
/// not a hard cut.
const TIME_SMOOTH_MS: f32 = 35.0;
const FEEDBACK_SMOOTH_MS: f32 = 20.0;
const MIX_SMOOTH_MS: f32 = 10.0;
/// Caps `time_smoother`'s own per-sample step (`OnePoleSmoother::
/// tick_rate_limited`) — plain exponential smoothing's step is
/// *proportional to how far the target just jumped*, which is fine for
/// Free mode's continuously-dragged ms knob (each frame's retarget is a
/// small nudge) but not for Sync mode: a division change can jump the
/// target by a *huge* distance in one go (whole musical ratios, not a
/// small increment), and since this step doubles as the delay-line
/// read position's own instantaneous playback speed for that sample
/// (see `TIME_SMOOTH_MS`'s own doc comment on the intentional "tape-
/// style repitch" glide), an uncapped jump manifested as a sharp,
/// broadband pitch-shift "zip" — reported directly as "ticks and high
/// pitched harmonics", specifically while turning the Sync knob (not
/// at rest). `2.0` bounds the worst case to roughly a 3x/still
/// playback-speed swing (a couple of octaves) — noticeable as a quick
/// pitch-bend on a big jump, same character `TIME_SMOOTH_MS` was
/// already going for, but never the raw, uncapped spike a huge jump
/// used to produce.
const MAX_TIME_SLEW_PER_SAMPLE: f32 = 2.0;

/// One channel's own delay-line + tone-filter + diffuser chain — L and
/// R each own a full instance so independent per-channel time/feedback
/// (a feature explicitly asked for over the plain-ping-pong baseline)
/// has independent filter/diffuser *state* to go with it, not just an
/// independent read position.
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

struct PluginInstance {
    sample_rate: f64,
    /// Last tempo actually seen from the host transport (`clap.
    /// transport`'s own `tempo` field, beats per minute) — kept across
    /// blocks so Sync mode still has a sensible value to compute from
    /// on a block that happens not to carry a transport event.
    tempo_bpm: f64,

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

    left: Channel,
    right: Channel,
    mix_smoother: OnePoleSmoother,
}

impl PluginInstance {
    fn new() -> Self {
        // A placeholder rate — real DSP sizing happens in `activate()`,
        // once the host tells us the real one, same as `PluginInstance::
        // new` in `plugins/slimphony_parametric_eq` does for its own
        // filter cascade.
        let sample_rate = 48_000.0f32;
        Self {
            sample_rate: sample_rate as f64,
            tempo_bpm: 120.0,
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
            // Started 90 degrees apart — see `Lfo::new`'s own doc
            // comment for why (a little stereo width to the wobble
            // rather than both channels moving in lockstep).
            left: Channel::new(sample_rate, 0.0),
            right: Channel::new(sample_rate, std::f32::consts::FRAC_PI_2),
            mix_smoother: OnePoleSmoother::new(0.0, MIX_SMOOTH_MS, sample_rate),
        }
    }

    fn activate(&mut self, sample_rate: f64) {
        self.sample_rate = sample_rate.max(1.0);
        let sr = self.sample_rate as f32;
        self.left = Channel::new(sr, 0.0);
        self.right = Channel::new(sr, std::f32::consts::FRAC_PI_2);
        self.mix_smoother = OnePoleSmoother::new(
            (self.mix_pct.get() / 100.0).clamp(0.0, 1.0),
            MIX_SMOOTH_MS,
            sr,
        );
        self.left.time_smoother.snap(self.time_target_samples(true));
        self.right
            .time_smoother
            .snap(self.time_target_samples(false));
        self.left
            .feedback_smoother
            .snap((self.feedback_l_pct.get() / 100.0).clamp(0.0, MAX_FEEDBACK));
        self.right
            .feedback_smoother
            .snap((self.feedback_r_pct.get() / 100.0).clamp(0.0, MAX_FEEDBACK));
    }

    fn deactivate(&mut self) {
        self.left.reset();
        self.right.reset();
    }

    /// One channel's target delay length, in samples, from the current
    /// Sync/Time/Division parameters and the last-known tempo — `is_left`
    /// picks which channel's own Time/Division atomics to read, so both
    /// channels funnel through this one formula rather than two
    /// hand-duplicated copies of it.
    fn time_target_samples(&self, is_left: bool) -> f32 {
        let synced = self.sync.get() >= 0.5;
        let seconds = if synced {
            let division_index = (if is_left {
                self.division_l.get()
            } else {
                self.division_r.get()
            })
            .round()
            .clamp(0.0, (DIVISIONS.len() - 1) as f32) as usize;
            let quarter_note_multiplier = DIVISIONS[division_index].1;
            let quarter_note_secs = 60.0 / self.tempo_bpm.max(1.0);
            quarter_note_multiplier as f64 * quarter_note_secs
        } else {
            (if is_left {
                self.time_l_ms.get()
            } else {
                self.time_r_ms.get()
            }) as f64
                / 1000.0
        };
        (seconds.clamp(TIME_MIN_MS / 1000.0, TIME_MAX_MS / 1000.0) * self.sample_rate) as f32
    }

    /// Applies one `clap.params` value-change event — shared by
    /// `process()`'s own in-block event stream and `params.flush`, so
    /// both paths agree on what a given parameter id actually controls.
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

    /// The full per-block DSP pass — recomputes every block-rate value
    /// (tone-filter coefficients, smoother targets) once up front, then
    /// runs the per-sample loop. Kept as a plain method (rather than
    /// inlined into `plugin_process`) so it's callable directly from a
    /// test with a bare `PluginInstance`, no CLAP FFI plumbing needed.
    fn process_block(&mut self, in_l: &[f32], in_r: &[f32], out_l: &mut [f32], out_r: &mut [f32]) {
        let sr = self.sample_rate as f32;
        let ping_pong = self.ping_pong.get() >= 0.5;

        self.left
            .time_smoother
            .set_target(self.time_target_samples(true));
        self.right
            .time_smoother
            .set_target(self.time_target_samples(false));
        self.left
            .feedback_smoother
            .set_target((self.feedback_l_pct.get() / 100.0).clamp(0.0, MAX_FEEDBACK));
        self.right
            .feedback_smoother
            .set_target((self.feedback_r_pct.get() / 100.0).clamp(0.0, MAX_FEEDBACK));
        self.mix_smoother
            .set_target((self.mix_pct.get() / 100.0).clamp(0.0, 1.0));

        // Tone filter coefficients: recomputed once per block (not
        // smoothed sample-by-sample) — a "shape the repeats" tone
        // control, not a precision automation target, so the EQ's own
        // per-sample-smoothed coefficient approach would be more
        // machinery than this knob's actual use case calls for. Kept
        // at least 10Hz apart so Low Cut can never be dialed above High
        // Cut into a degenerate/silent band.
        let low_cut_hz = self
            .low_cut_hz
            .get()
            .clamp(LOW_CUT_MIN_HZ as f32, LOW_CUT_MAX_HZ as f32);
        let high_cut_hz = self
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

        let drive = (self.drive_pct.get() / 100.0).clamp(0.0, 1.0);
        let diffusion = (self.diffusion_pct.get() / 100.0).clamp(0.0, 1.0);
        let mod_rate_hz = self
            .mod_rate_hz
            .get()
            .clamp(MOD_RATE_MIN_HZ as f32, MOD_RATE_MAX_HZ as f32);
        let mod_depth_samples = (self.mod_depth_pct.get() / 100.0).clamp(0.0, 1.0)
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
            // A minimum floor well above 0 — both for interpolation
            // sanity and because a delay time crushed to ~0 by a large
            // negative modulation swing would read back as a comb-
            // filtered near-copy of the input, not silence or an error,
            // but still not a musically sane "delay."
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
            // Ping-Pong crosses which channel's own tap feeds which
            // channel's write — the dual-delay-line implementation of
            // Ping-Pong several commercial delays use (Waves H-Delay,
            // Valhalla Delay among them), rather than the single-line-
            // plus-alternating-output-toggle version some hardware
            // units use. Left as-is (not disabled) when combined with
            // independent per-channel times: an intentional, more
            // advanced combination that produces an evolving polyrhythm
            // rather than a plain alternating bounce.
            let feed_into_l = if ping_pong { tap_r } else { tap_l };
            let feed_into_r = if ping_pong { tap_l } else { tap_r };
            self.left.delay.write(in_l[i] + feed_into_l * fb_l);
            self.right.delay.write(in_r[i] + feed_into_r * fb_r);

            // `mix_law::dry_wet_gains` — a "spillover" blend, not a
            // plain linear crossfade: dry stays at full gain through
            // the whole first half while wet ramps up, reaching *both*
            // at full gain at the center, then wet stays full while
            // dry ramps down through the second half. See that crate's
            // own doc comment for why (a plain crossfade dips to half
            // strength on both signals at 50%, which reads as the
            // effect going quiet right through the middle of the
            // knob's own range — this law never attenuates a signal
            // until the knob has actually moved past the point it
            // should start giving way).
            let mix = self.mix_smoother.tick();
            let (dry_gain, wet_gain) = mix_law::dry_wet_gains(mix);
            out_l[i] = in_l[i] * dry_gain + tap_l * wet_gain;
            out_r[i] = in_r[i] * dry_gain + tap_r * wet_gain;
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
    // Defensive only — a well-behaved host never exceeds this, but
    // nothing here is sized ahead of time by it the way the EQ's
    // oversampled scratch buffers are; it just bounds worst-case
    // per-block work against a misbehaving host.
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
        PARAM_SYNC => {
            write_c_string(&mut info.name, "Sync");
            write_c_string(&mut info.module, "Time");
            info.flags = CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED;
            info.min_value = 0.0;
            info.max_value = 1.0;
            // Synced by default, per the user's own call — a fresh
            // instance's delay time tracks the host tempo out of the
            // box rather than needing Sync turned on by hand first.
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
        PARAM_FEEDBACK_L | PARAM_FEEDBACK_R | PARAM_DRIVE | PARAM_MOD_DEPTH | PARAM_DIFFUSION
        | PARAM_MIX => format!("{value:.0}%"),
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
    // Accepts a plain leading number ("50", "1200 Hz", "35%", ...) —
    // good enough for a host's generic type-a-value box, same as the
    // Parametric EQ's own `params_text_to_value`.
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
// clap.state — same small fixed-layout binary format as the Parametric
// EQ's own `state_save`/`state_load`: magic+version header, then every
// parameter's own f64 value in `param_id_at_index` order. No serde/
// JSON — a flat list of known-count floats doesn't need one.
// ============================================================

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

const PLUGIN_ID: &CStr = c"com.slimphony.delay";
const PLUGIN_NAME: &CStr = c"Slimphony Delay";
const PLUGIN_VENDOR: &CStr = c"Slimphony";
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

    fn instance_at(sample_rate: f64) -> PluginInstance {
        let mut inst = PluginInstance::new();
        inst.activate(sample_rate);
        inst
    }

    /// Applies `params` (each a `(param_id, value)` pair) and *then*
    /// calls `activate()` — matching a real host's own lifecycle (load
    /// defaults/saved state, then activate) and, more importantly for a
    /// test, meaning `activate()`'s own smoother-snap picks up the
    /// values under test immediately rather than only chasing them
    /// through a slow glide (`TIME_SMOOTH_MS`/`FEEDBACK_SMOOTH_MS`) that
    /// a short test block wouldn't have time to settle through. Setting
    /// params *after* `activate()` instead (an earlier version of these
    /// tests did) is a common trap: it's still fully correct production
    /// behavior (a live param change should glide, not jump), it just
    /// makes for a flaky/misleading test unless the test itself accounts
    /// for the glide time.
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
        // All-wet, no feedback, 10ms (480 samples @ 48kHz) on both
        // channels — set before `activate()` so the delay-time smoother
        // snaps straight to it (see `instance_with_params`'s own doc
        // comment) instead of needing a multi-thousand-sample glide to
        // settle before the impulse this test measures.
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
        // The behavior the user asked to verify: at 0% only dry is
        // audible, at 100% only wet is, and at the 50% midpoint both
        // are audible at *full* strength (not half, the way a plain
        // linear crossfade would leave them) — see `mix_law`'s own
        // doc comment for why. No feedback, so the delayed repeat is a
        // single clean tap, not a decaying series.
        //
        // Asserted *relatively* (50%'s own peak against 0%'s/100%'s),
        // not against a hard-coded absolute number: even at Low Cut/
        // High Cut's own most-open settings, a real filter still
        // smears a broadband impulse's peak somewhat (energy spread
        // over the filter's own impulse response, not lost) — measured
        // directly, that natural floor is close to 0.69, comfortably
        // short of a naive ">0.9" absolute threshold despite the mix
        // law itself working perfectly. Comparing 50% against the
        // 0%/100% extremes (identical filter chain either way) is what
        // actually isolates the mix law's own contribution.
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
            // 5ms @ 48kHz = 240 samples; a small window around it for
            // the delay-time smoother's own tiny settling/
            // interpolation slop.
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
        inst.tempo_bpm = 120.0; // a quarter note is exactly 0.5s at 120bpm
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

        // With Ping-Pong on, the right channel (which received no
        // direct input at all) should still show energy from the
        // left-channel impulse bouncing across via the crossed
        // feedback path.
        let right_energy: f32 = out_r.iter().map(|s| s.abs()).sum();
        assert!(right_energy > 0.01, "expected the right channel to carry energy bounced over from the left-only impulse via Ping-Pong, got total energy {right_energy}");
    }
}
