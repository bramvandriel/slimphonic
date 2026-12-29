//! Rendering a block: what its params set, worked out once
//! ([`BlockSettings`]), the LFO and its per-frame ratios, then each
//! sounding voice frame by frame: its oscillators (a basic waveform,
//! unison and cross-mod included, or a chaos generator), the filter, the
//! envelope and tremolo, and a steal's fade-out.

use chaos_osc::basic::BasicWave;
use chaos_osc::waveform::OscWave;
use chaos_osc::{ChaosOsc, Kind};
use envelope::{AdsrParams, CurveExponents, Envelope};
use waveshaping::Adaa;

use crate::balance;
use crate::comb::{CombKind, CombSettings, VoiceLines};
use crate::dsp::{self, pan_gains, pow2, FadeSettings, NoiseState, Shape, FILTER_LP};
use crate::filter_chaos::FilterChaos;
use crate::lfo::{
    LfoShape, OscLfoSettings, OscMods, OscTarget, SyncClock, JITTER_WOBBLE_HZ, LFO_GRID,
};
use crate::params::*;
use crate::voice::Voice;
use crate::{AudioState, MAX_BLOCK_FRAMES};
use chaos_osc::analog::{AnalogOsc, AnalogSettings};

/// The MIDI default absent an RPN range message, which every keyboard
/// assumes.
const PITCH_BEND_RANGE_SEMITONES: f64 = 2.0;
/// Cycles of extra phase an FM Amount of 100 % adds: picked to span
/// barely-there to clangorous.
pub(crate) const FM_MOD_INDEX: f64 = 4.0;
/// The most an oscillator advances per sample, in cycles: 0.45 of the sample rate, just under
/// Nyquist. Note, Step, Fine, the bends, the LFO and glide only add up, so without it a high key
/// reaches past Nyquist, where the band-limited shapes' clamps (bounds computed from the step) had
/// no valid range.
pub(crate) const MAX_PHASE_STEP: f64 = 0.45;
/// The Output Gain's slew: two one-poles of this time constant, so an
/// automated or dragged gain doesn't zipper.
const OUTPUT_GAIN_SLEW_SECS: f64 = 0.005;
/// A chaos generator leaves at about `chaos_osc::TARGET_RMS` per channel;
/// this lifts it to a full-scale sine's RMS, so it sounds as loud.
const CHAOS_GAIN: f64 = std::f64::consts::FRAC_1_SQRT_2 / chaos_osc::TARGET_RMS;
/// FM into a chaos target: octaves of pitch bend per cycle of the phase
/// offset a basic target would get (4 cycles at full Amount: +/-2 octaves).
pub(crate) const CHAOS_FM_OCTAVES_PER_CYCLE: f64 = 0.5;
/// The time constant of each of the two one-poles that follow the mean of
/// an FM bend into a chaos target (see `Voice::chaos_osc_sample`): 40 ms
/// to settle on a new modulator, while the bend's own ripple at the
/// lowest audio-rate modulators (two poles, at 20 Hz about 17 dB down,
/// 48 dB at 130 Hz) barely reaches the pitch.
const FM_MEAN_SECS: f64 = 0.02;
/// A Filter Mix jump is slewed by two one-poles of this time constant (95 %
/// there in about 23 ms), so it doesn't click.
const MIX_SLEW_SECS: f64 = 0.005;
/// A switch to or from a comb fades the old filter out and the new one in,
/// each over this: a comb's output can't jump to another filter's (or
/// start from an empty line) without a click.
const FILTER_SWITCH_SECS: f64 = 0.005;
/// After a switch the new filter runs unheard for this share of
/// `FILTER_SWITCH_SECS` (2 ms) before it fades in: a resonant SVF whose
/// type or Q just changed rings for about that long.
const FILTER_SETTLE: f64 = 0.4;
/// The second stage of LP/HP/BP twice joins or leaves over this.
const TWICE_SLEW_SECS: f64 = 0.010;

/// Everything only a param changes, once per block, for every voice.
/// Unison voice k of n takes its detune and side from
/// `dsp::unison_voice`; one voice is exactly the oscillator's own tune and
/// pan, with no loudness penalty.
pub(crate) struct BlockSettings {
    /// Per oscillator, with the curve exponents worked out once for the block.
    adsr: [AdsrParams; NUM_OSC],
    exps: [CurveExponents; NUM_OSC],
    /// Per oscillator: heard, or modulating an oscillator that contributes (rule E5). Only these
    /// decide when a released voice ends and how loud it counts for stealing.
    contributes: [bool; NUM_OSC],
    fade: FadeSettings,
    pitch_fade: FadeSettings,
    sr: f64,
    dt: f32,
    steal_frames: f32,
    filter_mode: FilterMode,
    /// A comb's Resonance (0..100): its decay in periods.
    filter_resonance: f64,
    filter_q: f64,
    filter_keytrack_amt: f64,
    /// The Filter Mix as a wet share, and the coefficient of the one-poles
    /// a voice's copy follows it through.
    filter_mix: f64,
    mix_coef: f64,
    /// How far a switch to or from a comb moves `Voice::filter_gate` per
    /// sample.
    gate_step: f64,
    /// How far `Voice::filter_twice` moves per sample.
    twice_step: f64,
    /// The comb's pitch, as a ratio to the note: the first oscillator
    /// heard (Osc 1, else 2, else 3), its Coarse and Fine.
    comb_ratio: f64,
    /// The oscillator the comb follows (the first heard), whose LFO ->
    /// Osc Fine row bends the comb too.
    comb_osc: usize,
    /// Filter Chaos (`filter_chaos.rs`).
    filter_chaos: FilterChaos,
    /// The LFO -> Osc (`lfo.rs`), and whether any row does something.
    osc_lfo: OscLfoSettings,
    osc_lfo_active: bool,
    lfo_amp_depth_frac: f64,
    /// The vibrato and cutoff ratios for frames past the LFO buffer.
    vibrato_rest: f64,
    filter_lfo_rest: f64,
    /// What each oscillator plays.
    wave: [OscWave; NUM_OSC],
    shape: [Shape; NUM_OSC],
    pub(crate) freedom: [f64; NUM_OSC],
    pub(crate) chaos: [Option<Kind>; NUM_OSC],
    chaos_pan: [(f64, f64); NUM_OSC],
    osc_ratio: [f64; NUM_OSC],
    unison_n: [usize; NUM_OSC],
    unison_gain_scale: [f64; NUM_OSC],
    unison: [UnisonSpread; NUM_OSC],
    /// Osc 3's Unison Detune (cents), Width (%) and Pan, which an LFO ->
    /// Osc Detune or Width row moves the voices from.
    unison_detune: f64,
    unison_width: f64,
    unison_pan: f64,
    /// Cross-mod into each oscillator: Osc 1 is never a target, Osc 3
    /// never a source.
    mod_type_into: [i32; NUM_OSC],
    mod_amount_into: [f64; NUM_OSC],
    /// What the Amount knob of the route into each oscillator is scaled by
    /// (the mod wheel, or 1), for an LFO -> Osc Mod amount row's offset.
    mod_amount_scale: [f64; NUM_OSC],
    osc_levels: [f64; NUM_OSC],
    /// What a basic oscillator's heard signal is scaled by: its Level times
    /// its waveform's balance gain (`balance::basic_gain`).
    basic_out_gain: [f64; NUM_OSC],
    /// That balance gain alone (1 on a chaos generator), for an LFO -> Osc
    /// Level row's offset.
    wave_gain: [f64; NUM_OSC],
    /// The filter's makeup gain (`balance`) per SVF type (by its
    /// `dsp::FILTER_*`, Off's 1) and per comb (C1, C2, once or twice as
    /// Filter Type says).
    svf_makeup: [f64; 4],
    comb_makeup: [f64; 2],
    /// The target's unison voices each get their own detuned modulators
    /// (see `AudioState::block_settings`).
    stacked_mod: [bool; NUM_OSC],
    /// A chaos oscillator is only run while it is heard or modulates.
    pub(crate) chaos_needed: [bool; NUM_OSC],
    /// A basic oscillator draws samples only while it is heard or the next
    /// one reads its signal; otherwise its phases just move on (see
    /// `Voice::skip_basic_osc`).
    basic_runs: [bool; NUM_OSC],
    /// Per target, a route that does something: a type, and an Amount
    /// other than 0 unless it is RM (which silences at 0).
    mod_active: [bool; NUM_OSC],
    /// Per stack target, its modulator copies include Noise with a slope,
    /// whose state must move every sample, so the stack draws them even
    /// with its route at 0.
    stack_keeps_state: [bool; NUM_OSC],
    /// Per chaos target under an active FM route: its pitch is corrected
    /// to stay on the note.
    chaos_fm: [bool; NUM_OSC],
    /// The one-poles' step toward the bend (`FM_MEAN_SECS`).
    fm_mean_coef: f64,
}

impl BlockSettings {
    /// The rate the block renders at (the default before `activate`).
    pub(crate) fn sample_rate(&self) -> f64 {
        self.sr
    }

    /// The makeup gain filter `kind` takes this block.
    pub(crate) fn filter_makeup(&self, kind: FilterKind) -> f64 {
        match kind {
            FilterKind::Off => 1.0,
            FilterKind::Svf(t) => self.svf_makeup.get(t as usize).copied().unwrap_or(1.0),
            FilterKind::Comb(CombKind::All) => self.comb_makeup[0],
            FilterKind::Comb(CombKind::Odd) => self.comb_makeup[1],
        }
    }
}

/// The current block's per-frame values: the LFO, and the ratios
/// `AudioState::fill_frame_ratios` made of it.
struct Frames<'a> {
    lfo: &'a [f64],
    vibrato: &'a [f64],
    filter_lfo: &'a [f64],
    /// `None` while Drive rests at 0: no voice runs its stage.
    drive: Option<&'a [DriveFrame]>,
}

/// Drive's top, in dB of gain into the clip (linear in dB over the knob).
const DRIVE_MAX_DB: f32 = 24.0;
/// The per-channel peak of three centred saws at full Level and Output Gain 0 dB, measured
/// 2.395 (2026-12-14, one C3 note held, Sustain 1) and rounded to 2.4, so the knob starts
/// below the clip for an ordinary patch and only a hot one is touched at the bottom of its
/// travel.
const DRIVE_HEADROOM: f32 = 2.4;
/// The wet blends in over this first share of the knob (smoothstep, the Slim Piano's value), so
/// leaving 0 is no step on a hot patch.
const DRIVE_BLEND_AMOUNT: f32 = 0.05;
/// Drive's knob glides over this long (ms), once per frame for every voice.
pub(crate) const DRIVE_SMOOTH_MS: f32 = 20.0;

/// Half of the drive's pre-gain is given back as level (Bram, 2026-12-14: "Half given back"):
/// the clipped signal is divided by `g^(1 - DRIVE_MAKEUP)`, not `g`. At full drive a quiet patch
/// is about 12 dB louder and one full-level saw about 6 dB quieter, so loud and quiet are
/// squeezed towards each other.
const DRIVE_MAKEUP: f32 = 0.5;

/// Drive's law for one frame, worked out once for all voices: the clip's input scale
/// `g / H`, its output scale `H / g^(1 - DRIVE_MAKEUP)` and the wet share.
#[derive(Clone, Copy, Default)]
pub(crate) struct DriveFrame {
    scale_in: f32,
    scale_out: f32,
    blend: f32,
}

impl DriveFrame {
    fn at(amount: f32) -> Self {
        let gain = decibel::db_to_gain(DRIVE_MAX_DB * amount);
        let x = (amount / DRIVE_BLEND_AMOUNT).min(1.0);
        Self {
            scale_in: gain / DRIVE_HEADROOM,
            scale_out: DRIVE_HEADROOM
                * decibel::db_to_gain(-(1.0 - DRIVE_MAKEUP) * DRIVE_MAX_DB * amount),
            blend: x * x * (3.0 - 2.0 * x),
        }
    }
}

impl AudioState {
    /// Renders every sounding voice into `out_l`/`out_r` (overwritten).
    pub(crate) fn render(&mut self, out_l: &mut [f32], out_r: &mut [f32]) {
        let frame_count = out_l.len().min(out_r.len());
        let (out_l, out_r) = (&mut out_l[..frame_count], &mut out_r[..frame_count]);
        out_l.fill(0.0);
        out_r.fill(0.0);
        let lfo_frames = frame_count.min(MAX_BLOCK_FRAMES);
        self.advance_lfo(lfo_frames);
        let block = self.block_settings();
        self.fill_frame_ratios(lfo_frames, &block);
        let drive_on = self.fill_drive_frames(lfo_frames);

        let AudioState {
            voices,
            chaos_rng,
            calibrations,
            lfo_buf,
            vibrato_buf,
            filter_lfo_buf,
            drive_buf,
            comb_lines,
            ..
        } = self;
        let frames = Frames {
            lfo: &lfo_buf[..lfo_frames],
            vibrato: &vibrato_buf[..lfo_frames],
            filter_lfo: &filter_lfo_buf[..lfo_frames],
            drive: drive_on.then(|| &drive_buf[..lfo_frames]),
        };
        for (idx, voice) in voices.iter_mut().enumerate() {
            if !voice.alive {
                continue;
            }
            voice.ensure_generators(&block, chaos_rng, *calibrations);
            let mut lines = comb_lines.voice_mut(idx);
            voice.render(&block, &frames, &mut lines, out_l, out_r);
        }

        self.osc_lfo_frames += frame_count as u64;
        self.block_offset += frame_count;
        self.apply_output_gain(out_l, out_r);
    }

    /// The LFO -> Osc's settings for this block. A Rate change rebases the
    /// shared Free cursor at this frame, so it runs on from where it was.
    fn osc_lfo_settings(&mut self) -> OscLfoSettings {
        let sr = self.sample_rate_or_default();
        // Synced, the rate is the division at the song tempo: the clock
        // itself while the song plays, the Free cursor's rate while it
        // doesn't.
        let synced = self.p[PARAM_OSC_LFO_SYNC] >= 0.5;
        let beats_per_cycle = lfo_division_beats(self.p[PARAM_OSC_LFO_DIVISION]);
        let rate = if synced {
            self.transport.tempo_bpm.unwrap_or(120.0) / 60.0 / beats_per_cycle
        } else {
            self.p[PARAM_OSC_LFO_RATE]
        };
        let sync = (synced && self.transport.playing).then_some(SyncClock {
            transport: self.transport,
            offset: self.block_offset as f64,
            beats_per_cycle,
            sample_rate: sr,
        });
        if rate != self.osc_lfo_rate {
            let since = (self.osc_lfo_frames - self.osc_lfo_base_frame) as f64;
            self.osc_lfo_base = self.osc_lfo_base.shifted(self.osc_lfo_rate / sr * since);
            self.osc_lfo_base_frame = self.osc_lfo_frames;
            self.osc_lfo_rate = rate;
        }
        let p = &self.p;
        let target = std::array::from_fn(|o| OscTarget::from_value(p[osc_lfo_target(o)], o));
        OscLfoSettings {
            shape: LfoShape::from_value(p[PARAM_OSC_LFO_SHAPE]),
            step: rate / sr,
            retrig: p[PARAM_OSC_LFO_RETRIG] >= 0.5,
            target,
            depth: std::array::from_fn(|o| p[osc_lfo_depth(o)] / 100.0),
            base: std::array::from_fn(|o| target[o].knob(o).map_or(0.0, |k| p[k])),
            phase: p[PARAM_OSC_LFO_PHASE] / 100.0,
            sync,
            jitter: p[PARAM_OSC_LFO_JITTER],
            wobble_step: JITTER_WOBBLE_HZ * LFO_GRID as f64 / sr,
            free_base: self.osc_lfo_base,
            free_frames: (self.osc_lfo_frames - self.osc_lfo_base_frame) as f64,
        }
    }

    /// The Output Gain param on the finished mix, slewed through two
    /// one-poles toward it and snapped on once within a millionth, so a
    /// steady gain is one multiply a sample.
    fn apply_output_gain(&mut self, out_l: &mut [f32], out_r: &mut [f32]) {
        let target = decibel::db_to_gain_f64(self.p[PARAM_OUTPUT_GAIN]);
        if !target.is_finite() {
            return;
        }
        if self.output_gain == target && self.output_gain_follow == target {
            let g = target as f32;
            for s in out_l.iter_mut().chain(out_r.iter_mut()) {
                *s *= g;
            }
            return;
        }
        let coef =
            smoothing::one_pole_gain_secs(OUTPUT_GAIN_SLEW_SECS, self.sample_rate_or_default());
        for (l, r) in out_l.iter_mut().zip(out_r.iter_mut()) {
            self.output_gain_follow += coef * (target - self.output_gain_follow);
            self.output_gain += coef * (self.output_gain_follow - self.output_gain);
            if (target - self.output_gain_follow).abs() < 1e-6
                && (target - self.output_gain).abs() < 1e-6
            {
                self.output_gain_follow = target;
                self.output_gain = target;
            }
            let g = self.output_gain as f32;
            *l *= g;
            *r *= g;
        }
    }

    /// The LFO's value for each of the block's first `frames` frames.
    /// Advanced once per output frame here, not per voice, or it would run
    /// faster with every voice sounding.
    ///
    /// With every depth at 0, or no voice sounding, nothing reads the
    /// values, so only the phase moves (by the same steps, so a depth
    /// turned up later picks the LFO up exactly where it would have been).
    fn advance_lfo(&mut self, frames: usize) {
        let sr = self.sample_rate_or_default();
        let lfo_rate = self.p[PARAM_LFO_RATE];
        let p = &self.p;
        let read = [
            PARAM_LFO_PITCH_DEPTH,
            PARAM_LFO_FILTER_DEPTH,
            PARAM_LFO_AMP_DEPTH,
        ]
        .iter()
        .any(|&id| p[id] != 0.0)
            && self.voices.iter().any(|v| v.alive);
        let step = lfo_rate / sr;
        if !read {
            for _ in 0..frames {
                self.lfo.advance(step);
            }
            return;
        }
        for value in &mut self.lfo_buf[..frames] {
            *value = self.lfo.value(LfoShape::Sine, step);
            self.lfo.advance(step);
        }
    }

    /// The pitch ratio of vibrato and pitch bend (one for every
    /// oscillator and unison voice, summed in semitones before one pow)
    /// and the LFO's cutoff ratio, per frame rather than per voice-frame:
    /// they depend on the frame alone. Filled only while a voice sounds,
    /// the cutoff only with the filter on.
    fn fill_frame_ratios(&mut self, frames: usize, block: &BlockSettings) {
        if !self.voices.iter().any(|v| v.alive) {
            return;
        }
        let depths = LfoDepths::new(self);
        let lfo = &self.lfo_buf[..frames];
        fill_lfo_ratios(
            &mut self.vibrato_buf[..frames],
            lfo,
            depths.pitch_semitones,
            |v| depths.vibrato_at(v),
        );
        // A voice still fading out a comb after Filter Type went Off reads
        // the cutoff too.
        let filter_heard = block.filter_mode != FilterMode::Off
            || self
                .voices
                .iter()
                .any(|v| v.alive && v.filter_kind.is_comb());
        if filter_heard {
            fill_lfo_ratios(
                &mut self.filter_lfo_buf[..frames],
                lfo,
                depths.filter_octaves,
                |v| depths.filter_lfo_at(v),
            );
        }
    }

    /// Drive's law for each of the block's first `frames` frames, from the knob smoothed once
    /// per frame (it lands exactly on 0). False while it rests at 0, when nothing is filled and
    /// no voice runs its stage; while it rests elsewhere the law is worked out once.
    fn fill_drive_frames(&mut self, frames: usize) -> bool {
        let target = self.drive_target();
        self.drive.set_target(target);
        if target == 0.0 && self.drive.value() == 0.0 {
            return false;
        }
        let slots = &mut self.drive_buf[..frames];
        if self.drive.value() == target {
            slots.fill(DriveFrame::at(target));
        } else {
            for slot in slots {
                *slot = DriveFrame::at(self.drive.tick_arriving());
            }
        }
        true
    }

    /// The Drive knob as 0..1.
    pub(crate) fn drive_target(&self) -> f32 {
        (self.p[PARAM_DRIVE] / 100.0).clamp(0.0, 1.0) as f32
    }

    /// This block's [`BlockSettings`]; remakes Noise's slope for an
    /// oscillator whose Freedom moved.
    fn block_settings(&mut self) -> BlockSettings {
        let sr = self.sample_rate_or_default();
        let osc_lfo = self.osc_lfo_settings();
        let p = &self.p;
        // Read live every block, so a knob moved during a held note is
        // heard at once.
        let secs = |ms: f64| (ms / 1000.0) as f32;
        let mut adsr: [AdsrParams; NUM_OSC] = std::array::from_fn(|o| AdsrParams {
            delay_secs: 0.0,
            fall: envelope::Fall::Linear,
            attack_secs: secs(p[osc_env(o, ENV_ATTACK)]),
            attack_tension: p[osc_env(o, ENV_ATTACK_TENSION)] as f32,
            hold_secs: 0.0,
            decay_secs: secs(p[osc_env(o, ENV_DECAY)]),
            decay_tension: p[osc_env(o, ENV_DECAY_TENSION)] as f32,
            sustain_level: p[osc_env(o, ENV_SUSTAIN)] as f32,
            release_secs: secs(p[osc_env(o, ENV_RELEASE)]),
            release_tension: p[osc_env(o, ENV_RELEASE_TENSION)] as f32,
            ..Default::default()
        });
        let depths = LfoDepths::new(self);

        let freedom: [f64; NUM_OSC] = std::array::from_fn(|o| p[osc_freedom(o)]);
        let wave: [OscWave; NUM_OSC] = std::array::from_fn(|o| osc_waveform(o, p[osc_wave(o)]));
        for (o, slope) in self.noise_slope.iter_mut().enumerate() {
            if wave[o] == OscWave::Basic(BasicWave::Noise) {
                slope.update(freedom[o], sr);
            }
        }
        let shape: [Shape; NUM_OSC] = std::array::from_fn(|o| Shape {
            analog: AnalogSettings::new(freedom[o], sr),
            slope: self.noise_slope[o],
        });
        let chaos: [Option<Kind>; NUM_OSC] = std::array::from_fn(|o| match wave[o] {
            OscWave::Chaos(kind) => Some(kind),
            OscWave::Basic(_) => None,
        });
        let unison_n: [usize; NUM_OSC] = std::array::from_fn(|o| self.unison_count(o));
        let (unison_detune, unison_width) = (p[PARAM_UNISON_DETUNE], p[PARAM_UNISON_WIDTH]);
        let unison = std::array::from_fn(|o| {
            UnisonSpread::new(unison_n[o], unison_detune, unison_width, p[osc_pan(o)])
        });

        // With its Mod Wheel switch on, a slot's Amount is scaled by the
        // wheel (down mutes it).
        let mod_type_into = [0, p[mod_type(0)] as i32, p[mod_type(1)] as i32];
        let scale = |slot: usize| {
            if p[mod_wheel_enabled(slot)] >= 0.5 {
                self.mod_wheel
            } else {
                1.0
            }
        };
        let mod_amount_scale = [0.0, scale(0), scale(1)];
        let mod_amount_into = [
            0.0,
            p[mod_amount(0)] * scale(0),
            p[mod_amount(1)] * scale(1),
        ];
        let osc_levels = [p[osc_level(0)], p[osc_level(1)], p[osc_level(2)]];
        // An LFO -> Osc row that may raise a Level or an Amount from 0 makes
        // that oscillator or route count as heard.
        let level_heard: [bool; NUM_OSC] =
            std::array::from_fn(|o| osc_levels[o] > 0.0 || osc_lfo.may_raise(o, OscTarget::Level));
        let amount_raised = |o: usize| o > 0 && osc_lfo.may_raise(o - 1, OscTarget::ModAmount);
        // A target reads its source's one-voice signal (`osc_raw`) while it
        // and everything feeding it are single voices; once any of them is
        // a stack, each target voice gets its own detuned modulators.
        // A chaos generator has no detuned copies to hand a stack, so a
        // target fed by one (directly or through Osc 2) reads the
        // one-voice signal too.
        let mut single_chain = [false; NUM_OSC];
        let mut stacked_mod = [false; NUM_OSC];
        let mut chaos_in_chain = [false; NUM_OSC];
        for o in 0..NUM_OSC {
            let fed_by_single = o > 0 && single_chain[o - 1];
            let fed_by_chaos = o > 0 && mod_type_into[o] != 0 && chaos_in_chain[o - 1];
            chaos_in_chain[o] = chaos[o].is_some() || fed_by_chaos;
            single_chain[o] = unison_n[o] == 1 && (mod_type_into[o] == 0 || fed_by_single);
            stacked_mod[o] = mod_type_into[o] != 0
                && !(unison_n[o] == 1 && fed_by_single)
                && !fed_by_chaos
                && chaos[o].is_none();
        }
        let chaos_needed: [bool; NUM_OSC] = std::array::from_fn(|o| {
            chaos[o].is_some() && (level_heard[o] || (o + 1 < NUM_OSC && mod_type_into[o + 1] != 0))
        });
        // A route at Amount 0 changes nothing for FM (a phase offset of 0)
        // or AM (a scale of exactly 1), so it runs no modulation code; RM at
        // 0 scales its target by 0, which silences it.
        let mod_active: [bool; NUM_OSC] = std::array::from_fn(|o| {
            mod_type_into[o] != 0
                && (mod_amount_into[o] != 0.0 || mod_type_into[o] == MOD_RM || amount_raised(o))
        });
        let mut contributes = [false; NUM_OSC];
        for o in (0..NUM_OSC).rev() {
            contributes[o] =
                level_heard[o] || (o + 1 < NUM_OSC && mod_active[o + 1] && contributes[o + 1]);
        }
        // A non-contributing oscillator's envelope keeps time but not its curve: no powf for a
        // sound nobody hears. Accepted (Bram, 2026-12-14): a note-off during its Attack or Decay
        // takes the straight-line level, heard only if its Level is raised during that release.
        for (a, _) in adsr.iter_mut().zip(contributes).filter(|(_, c)| !c) {
            (a.attack_tension, a.decay_tension, a.release_tension) = (0.0, 0.0, 0.0);
        }
        let exps = adsr.map(|a| a.exponents());
        let mod_silences: [bool; NUM_OSC] = std::array::from_fn(|o| {
            mod_type_into[o] == MOD_RM && mod_amount_into[o] == 0.0 && !amount_raised(o)
        });
        // Noise with a slope keeps filter state per sample, so it always
        // runs (white Noise and the other waveforms are pure functions of
        // the phase), and so does a stack whose modulator copies include it.
        let keeps_state: [bool; NUM_OSC] = std::array::from_fn(|o| match wave[o] {
            OscWave::Basic(w) => shape[o].keeps_state(w),
            OscWave::Chaos(_) => false,
        });
        let stack_keeps_state: [bool; NUM_OSC] = std::array::from_fn(|o| {
            stacked_mod[o]
                && (keeps_state[o - 1] || (o > 1 && mod_type_into[o - 1] != 0 && keeps_state[0]))
        });
        // The next oscillator reads this one's signal (`osc_raw`) only for
        // a route that does something to a target that isn't silenced and
        // isn't a stack (a stack plays its own copies).
        let read_by_next = |o: usize| {
            o + 1 < NUM_OSC && mod_active[o + 1] && !mod_silences[o + 1] && !stacked_mod[o + 1]
        };
        let basic_runs: [bool; NUM_OSC] = std::array::from_fn(|o| {
            keeps_state[o]
                || stack_keeps_state[o]
                || (!mod_silences[o] && (level_heard[o] || read_by_next(o)))
        });

        let chaos_fm: [bool; NUM_OSC] = std::array::from_fn(|o| {
            chaos[o].is_some() && mod_type_into[o] == MOD_FM && mod_active[o]
        });
        let wave_gain: [f64; NUM_OSC] = std::array::from_fn(|o| match wave[o] {
            OscWave::Basic(w) => balance::basic_gain(w),
            OscWave::Chaos(_) => 1.0,
        });
        let basic_out_gain: [f64; NUM_OSC] = std::array::from_fn(|o| osc_levels[o] * wave_gain[o]);
        let comb_osc = (0..NUM_OSC).find(|&o| osc_levels[o] > 0.0).unwrap_or(0);
        let filter_mode = FilterMode::from_value(p[PARAM_FILTER_TYPE]);
        let filter_resonance = p[PARAM_FILTER_RESONANCE];
        let filter_q = filter_q(filter_resonance);
        let svf_makeup: [f64; 4] = std::array::from_fn(|t| {
            if t == 0 {
                1.0
            } else {
                balance::svf_makeup(t as i32, filter_q)
            }
        });
        // A comb still fading out after Filter Type moved on runs once.
        let comb_makeup = [CombKind::All, CombKind::Odd].map(|kind| {
            let twice = filter_mode == FilterMode::Comb { kind, twice: true };
            balance::comb_makeup(kind, twice, filter_resonance)
        });
        BlockSettings {
            adsr,
            exps,
            contributes,
            fade: self.fade_settings(),
            pitch_fade: self.pitch_fade_settings(),
            sr,
            dt: 1.0f32 / sr as f32,
            steal_frames: self.steal_frames() as f32,
            filter_mode,
            filter_resonance,
            filter_q,
            basic_out_gain,
            wave_gain,
            svf_makeup,
            comb_makeup,
            filter_keytrack_amt: p[PARAM_FILTER_KEYTRACK] / 100.0,
            filter_mix: filter_mix_fraction(p[PARAM_FILTER_MIX]),
            mix_coef: smoothing::one_pole_gain_secs(MIX_SLEW_SECS, sr),
            gate_step: 1.0 / (FILTER_SWITCH_SECS * sr),
            twice_step: 1.0 / (TWICE_SLEW_SECS * sr),
            comb_ratio: self.osc_ratio(comb_osc),
            comb_osc,
            filter_chaos: FilterChaos::new(p[PARAM_FILTER_CHAOS], filter_resonance, sr),
            osc_lfo,
            osc_lfo_active: osc_lfo.active(),
            lfo_amp_depth_frac: p[PARAM_LFO_AMP_DEPTH] / 100.0,
            vibrato_rest: depths.vibrato_at(0.0),
            filter_lfo_rest: depths.filter_lfo_at(0.0),
            wave,
            shape,
            freedom,
            chaos,
            chaos_pan: std::array::from_fn(|o| pan_gains(p[osc_pan(o)])),
            osc_ratio: std::array::from_fn(|o| self.osc_ratio(o)),
            unison_n,
            unison_gain_scale: std::array::from_fn(|o| 1.0 / (unison_n[o] as f64).sqrt()),
            unison,
            unison_detune,
            unison_width,
            unison_pan: p[osc_pan(UNISON_OSC)],
            mod_type_into,
            mod_amount_into,
            mod_amount_scale,
            osc_levels,
            stacked_mod,
            chaos_needed,
            basic_runs,
            mod_active,
            stack_keeps_state,
            chaos_fm,
            fm_mean_coef: smoothing::one_pole_gain_secs(FM_MEAN_SECS, sr),
        }
    }
}

/// A pitch in semitones (a MIDI note number) in Hz, A4 = 440.
fn pitch_hz(pitch: f64) -> f64 {
    440.0 * pow2((pitch - 69.0) / 12.0)
}

/// Each oscillator's phase step per sample at `freq`.
fn osc_dts(freq: f64, block: &BlockSettings) -> [f64; NUM_OSC] {
    std::array::from_fn(|o| freq * block.osc_ratio[o] / block.sr)
}

/// The cutoff's keytrack ratio at `pitch`: 1 at middle C.
fn keytrack(pitch: f64, block: &BlockSettings) -> f64 {
    pow2((pitch - 60.0) / 12.0 * block.filter_keytrack_amt)
}

/// The modified Bessel function I0, by its series: the mean of e^(x·sin θ)
/// over a cycle. Ample for the bends here (x ≤ 1.4: at most 11 terms).
pub(crate) fn bessel_i0(x: f64) -> f64 {
    let quarter_x2 = 0.25 * x * x;
    let (mut term, mut sum) = (1.0, 1.0);
    for k in 1..20 {
        term *= quarter_x2 / (k * k) as f64;
        sum += term;
        // Below half an ulp of the sum: nothing more to add (a quiet sender
        // stops after a term or two).
        if term < 1e-17 {
            break;
        }
    }
    sum
}

/// The LFO's depths on pitch and cutoff (100 % is ±50 cents of pitch, ±2
/// octaves of cutoff), with the pitch bend that shares the pitch ratio.
struct LfoDepths {
    pitch_semitones: f64,
    filter_octaves: f64,
    bend_semitones: f64,
}

impl LfoDepths {
    fn new(state: &AudioState) -> Self {
        let p = &state.p;
        Self {
            pitch_semitones: (p[PARAM_LFO_PITCH_DEPTH] / 100.0) * (50.0 / 100.0),
            filter_octaves: (p[PARAM_LFO_FILTER_DEPTH] / 100.0) * 2.0,
            bend_semitones: state.pitch_bend * PITCH_BEND_RANGE_SEMITONES,
        }
    }

    fn vibrato_at(&self, lfo_value: f64) -> f64 {
        pow2((lfo_value * self.pitch_semitones + self.bend_semitones) / 12.0)
    }

    fn filter_lfo_at(&self, lfo_value: f64) -> f64 {
        pow2(lfo_value * self.filter_octaves)
    }
}

/// `at(lfo_value)` for every frame's LFO value into `ratios`. At `depth`
/// 0 the LFO term is ±0 whatever the LFO does, so every frame gets
/// `at(0.0)`'s bits and one call does.
fn fill_lfo_ratios(ratios: &mut [f64], lfo: &[f64], depth: f64, at: impl Fn(f64) -> f64) {
    if depth == 0.0 {
        ratios.fill(at(0.0));
    } else {
        for (ratio, &lfo_value) in ratios.iter_mut().zip(lfo) {
            *ratio = at(lfo_value);
        }
    }
}

impl Voice {
    /// Renders this voice (sounding) into `out_l`/`out_r`, added in.
    fn render(
        &mut self,
        block: &BlockSettings,
        frames: &Frames,
        lines: &mut VoiceLines,
        out_l: &mut [f32],
        out_r: &mut [f32],
    ) {
        // Everything that follows the note follows its pitch, glide and all;
        // off a glide the pitch is the note exactly, as it always was.
        // A note's tuning expression moves the pitch (a step, set between blocks); at 0 the sum
        // is the pitch exactly.
        self.expressions.begin_playing();
        let tune = f64::from(self.expressions.tune_semitones());
        let (gains_on, bright_on) = (
            !self.expressions.gains_are_unity(),
            !self.expressions.brightness_is_neutral(),
        );
        // Brightness scales the cutoff by 2^(3 o), a ratio the expressions ramp geometrically.
        let mut bright_ratio = 1.0f64;
        let mut freq = pitch_hz(self.pitch + tune);
        let mut base_dt = osc_dts(freq, block);
        let mut chain = ModChain {
            wave: block.wave,
            shape: block.shape,
            osc_dt: base_dt,
            kind: block.mod_type_into,
            amount: block.mod_amount_into,
            active: block.mod_active,
            keeps_state: block.stack_keeps_state,
            mods: OscMods::IDENTITY,
            analog: [false; NUM_OSC],
            unison: block.unison,
            unison_lfo: None,
            env: [1.0; NUM_OSC],
        };
        // A Chaos, Detune or Width row's settings as its last grid point
        // left them.
        self.apply_lfo_chaos(block, &mut chain);
        self.apply_lfo_unison(block, &mut chain);
        let mut keytrack_ratio = keytrack(self.pitch + tune, block);
        // The comb follows the note and the first oscillator heard, with the
        // bend and vibrato, never what a chaos generator or FM makes of it.
        let mut comb_freq = freq * block.comb_ratio;
        let target_kind = block.filter_mode.kind();
        if !self.filter_kind.is_comb() && !target_kind.is_comb() {
            // Off, LP, HP and BP switch at once, as they always have.
            self.filter_kind = target_kind;
        }
        let mut comb = self.comb_settings(block, comb_freq, lines);
        // A landed fade gives the same cutoff every frame of this block.
        let landed_hz = match self.filter_kind {
            FilterKind::Svf(_) => self.fade.landed_hz(&block.fade),
            _ => None,
        };

        let landed_pitch = self.pitch_fade.landed_ratio(&block.pitch_fade);

        self.contributes = block.contributes;
        for f in 0..out_l.len() {
            if !self.alive {
                break;
            }
            if self.glide_frames > 0 {
                self.step_glide();
                freq = pitch_hz(self.pitch + tune);
                base_dt = osc_dts(freq, block);
                chain.osc_dt = base_dt;
                keytrack_ratio = keytrack(self.pitch + tune, block);
                comb_freq = freq * block.comb_ratio;
            }
            if self.velocity_left > 0 {
                self.step_velocity();
            }
            for (o, env) in self.env.iter_mut().enumerate() {
                chain.env[o] = env.advance_with(block.dt, &block.adsr[o], &block.exps[o]);
            }
            // The voice finishes with its last contributing envelope after the note-off (at once
            // when none contributes), and fades out over the steal fade, which a steal or a
            // re-strike never restarts or lengthens.
            if self.released
                && self.steal_left == 0
                && (0..NUM_OSC).all(|o| !self.contributes[o] || self.env[o].is_idle())
            {
                self.steal_left = block.steal_frames as u32;
            }
            let lfo_value = frames.lfo.get(f).copied().unwrap_or(0.0);
            // The pitch fade multiplies every consumer of the vibrato ratio (not the keytrack,
            // which reads `self.pitch`). At offset 0 its ratio is exactly 1.0 and `x * 1.0 == x`
            // bit for bit in f64, so the Pitch module at 0 semitones changes nothing.
            let pitch_ratio = match landed_pitch {
                Some(ratio) => {
                    self.pitch_fade.advance(block.dt);
                    ratio
                }
                None => self.pitch_fade.next_ratio(&block.pitch_fade, block.dt),
            };
            let vibrato_ratio =
                frames.vibrato.get(f).copied().unwrap_or(block.vibrato_rest) * pitch_ratio;

            // With no row heard the LFO -> Osc runs no code at all; a row
            // heard again picks its clock up where it stopped.
            if block.osc_lfo_active {
                if self.lfo.step(&block.osc_lfo, f) {
                    self.apply_lfo_chaos(block, &mut chain);
                    self.apply_lfo_unison(block, &mut chain);
                }
                self.apply_lfo_mods(block, &mut chain, &base_dt);
            }

            let (mut sample_l, mut sample_r) = self.oscillators(block, &chain, freq, vibrato_ratio);
            // Drive: only what is heard, before the dry copy, so Filter Mix and the comb take
            // the driven signal. A frame without the stage resets the histories, so the ADAA
            // never differences across a gap.
            match frames.drive.and_then(|d| d.get(f)) {
                Some(d) if d.blend != 0.0 => {
                    let [adaa_l, adaa_r] = &mut self.drive_adaa;
                    let wet_l = adaa_l.process(sample_l * d.scale_in) * d.scale_out;
                    let wet_r = adaa_r.process(sample_r * d.scale_in) * d.scale_out;
                    sample_l += d.blend * (wet_l - sample_l);
                    sample_r += d.blend * (wet_r - sample_r);
                }
                _ => self.drive_adaa.iter_mut().for_each(Adaa::reset),
            }

            let switching = self.filter_kind != target_kind || self.filter_gate != 1.0;
            if switching && self.step_filter_gate(target_kind, block, lines) {
                comb = self.comb_settings(block, comb_freq, lines);
            }
            if self.filter_mix != block.filter_mix || self.filter_mix_follow != block.filter_mix {
                self.slew_filter_mix(block);
            }
            // Off is dry and reads no makeup (it keeps the last one, which
            // a filter switched on again slews from).
            if self.filter_kind != FilterKind::Off {
                let target = block.filter_makeup(self.filter_kind);
                if self.filter_makeup != target || self.filter_makeup_follow != target {
                    self.slew_filter_makeup(target, block);
                }
            }
            let makeup = self.filter_makeup as f32;
            // The comb's wet share ramps in from the note start; the clock
            // runs for every kind so a switch to a comb mid-note is warm.
            let onset = (self.comb_onset * (1.0 / dsp::COMB_ONSET_SECS)).min(1.0);
            self.comb_onset += block.dt;
            let filter_lfo = || {
                frames
                    .filter_lfo
                    .get(f)
                    .copied()
                    .unwrap_or(block.filter_lfo_rest)
            };
            let (dry_l, dry_r) = (sample_l, sample_r);
            // Filter Chaos's cutoff slop and drift, one drift step a frame.
            let chaos = &block.filter_chaos;
            let cutoff_factor = if chaos.on && self.filter_kind != FilterKind::Off {
                let drift = self
                    .filter_drift
                    .next(&chaos.drift_rate, &mut self.filter_draws);
                chaos.cutoff_factor(self.filter_slop, drift)
            } else {
                1.0
            };

            // Counted every frame whatever the filter, so the ramp does not depend on it.
            if bright_on {
                self.expressions.next_brightness();
                bright_ratio = f64::from(self.expressions.cutoff_ratio());
            }

            match self.filter_kind {
                FilterKind::Off => {}
                FilterKind::Svf(filter_type) => {
                    let fade_hz = match landed_hz {
                        Some(hz) => {
                            self.fade.advance(block.dt);
                            hz
                        }
                        None => self.fade.next_hz(&block.fade, block.dt),
                    };
                    let mut cutoff_hz =
                        fade_hz * keytrack_ratio * filter_lfo() * cutoff_factor * bright_ratio;
                    if cutoff_hz < 20.0 {
                        cutoff_hz = 20.0;
                    }
                    if cutoff_hz > block.sr * 0.49 {
                        cutoff_hz = block.sr * 0.49;
                    }
                    let [filter_l, filter_r] = &mut self.filter;
                    let coefs = if chaos.on {
                        dsp::SvfCoefs::with_damping(cutoff_hz, chaos.k, block.sr)
                    } else {
                        dsp::SvfCoefs::new(cutoff_hz, block.filter_q, block.sr)
                    };
                    if chaos.on {
                        sample_l = filter_l.process_clipped(filter_type, sample_l, &coefs, chaos);
                        sample_r = filter_r.process_clipped(filter_type, sample_r, &coefs, chaos);
                    } else {
                        sample_l = filter_l.process(filter_type, sample_l, &coefs);
                        sample_r = filter_r.process(filter_type, sample_r, &coefs);
                    }
                    // LP/HP/BP twice: a second stage joins from silence (the first's state holds
                    // what an HP or BP takes out, a blip in the output).
                    let twice = block.filter_mode == FilterMode::Svf(filter_type, true);
                    if self.filter_twice != f64::from(twice) {
                        if self.filter_twice == 0.0 {
                            self.filter2 = Default::default();
                        }
                        self.filter_twice = if twice {
                            (self.filter_twice + block.twice_step).min(1.0)
                        } else {
                            (self.filter_twice - block.twice_step).max(0.0)
                        };
                    }
                    if self.filter_twice > 0.0 {
                        let c2 = coefs.second_stage();
                        let [second_l, second_r] = &mut self.filter2;
                        let share = self.filter_twice as f32;
                        let (once_l, once_r) = (sample_l, sample_r);
                        sample_l = once_l
                            + share * (second_l.process_second(filter_type, once_l, &c2) - once_l);
                        sample_r = once_r
                            + share * (second_r.process_second(filter_type, once_r, &c2) - once_r);
                    }
                    sample_l *= makeup;
                    sample_r *= makeup;
                    if self.filter_mix != 1.0 {
                        let wet = self.filter_mix as f32;
                        sample_l = dry_l + wet * (sample_l - dry_l);
                        sample_r = dry_r + wet * (sample_r - dry_r);
                    }
                }
                FilterKind::Comb(_) => {
                    // The fades sweep the comb's tuning, not its low-pass or
                    // its wet share.
                    let fade_ratio = self.fade.next_ratio(&block.fade, block.dt);
                    if let Some(settings) = &comb {
                        let f0 = comb_freq
                            * vibrato_ratio
                            * fade_ratio
                            * chain.mods.ratio[block.comb_osc];
                        let [comb_l, comb_r] =
                            self.comb.process(lines, settings, f0, [sample_l, sample_r]);
                        let wet = self.filter_mix as f32 * onset;
                        sample_l += wet * (comb_l * makeup - sample_l);
                        sample_r += wet * (comb_r * makeup - sample_r);
                    }
                    // Then the low-pass, its Resonance the comb's: Cutoff,
                    // Keytrack and the LFO still shape the brightness.
                    let cutoff_hz = (block.fade.cutoff
                        * keytrack_ratio
                        * filter_lfo()
                        * cutoff_factor
                        * bright_ratio)
                        .clamp(20.0, block.sr * 0.49);
                    let coefs =
                        dsp::SvfCoefs::new(cutoff_hz, std::f64::consts::FRAC_1_SQRT_2, block.sr);
                    let [filter_l, filter_r] = &mut self.filter;
                    sample_l = filter_l.process(FILTER_LP, sample_l, &coefs);
                    sample_r = filter_r.process(FILTER_LP, sample_r, &coefs);
                }
            }
            if self.filter_gate != 1.0 {
                let gate = dsp::smoothstep(self.filter_gate.max(0.0)) as f32;
                sample_l = dry_l + gate * (sample_l - dry_l);
                sample_r = dry_r + gate * (sample_r - dry_r);
            }

            let mut voice_l = sample_l * self.velocity;
            let mut voice_r = sample_r * self.velocity;
            if block.lfo_amp_depth_frac != 0.0 {
                // Tremolo: 1 at the LFO's peak, 1 - depth at its trough
                // (exactly 1 at depth 0, so skipped there).
                let lfo_unipolar = lfo_value * 0.5 + 0.5;
                let amp_mod = (1.0 - block.lfo_amp_depth_frac * (1.0 - lfo_unipolar)) as f32;
                voice_l *= amp_mod;
                voice_r *= amp_mod;
            }
            if self.steal_left > 0 {
                // Linear to silence; the last frame is 1/n, then idle.
                let fade = (self.steal_left as f32 / block.steal_frames).min(1.0);
                voice_l *= fade;
                voice_r *= fade;
                self.steal_left -= 1;
                if self.steal_left == 0 {
                    self.env = [Envelope::default(); NUM_OSC];
                    self.alive = false;
                }
            }
            if gains_on {
                // The balance law and pressure swell, on top of the oscillators' own pan.
                let (gain_l, gain_r) = self.expressions.next_gains();
                voice_l *= gain_l;
                voice_r *= gain_r;
            }
            out_l[f] += voice_l;
            out_r[f] += voice_r;
        }
    }

    /// This block's settings for the comb the voice runs, if it runs one
    /// (and has lines), its gains set from the note's pitch `comb_freq`
    /// with the bend. A comb still fading out after Filter Type moved on
    /// keeps its kind; it runs twice only while Filter Type says so.
    fn comb_settings(
        &mut self,
        block: &BlockSettings,
        comb_freq: f64,
        lines: &VoiceLines,
    ) -> Option<CombSettings> {
        let FilterKind::Comb(kind) = self.filter_kind else {
            return None;
        };
        if lines.is_empty() {
            return None;
        }
        let twice = block.filter_mode == FilterMode::Comb { kind, twice: true };
        let settings = CombSettings::new(kind, twice, block.filter_resonance, block.sr);
        self.comb
            .begin_block(&settings, comb_freq * block.vibrato_rest, lines.max_loop());
        Some(settings)
    }

    /// One sample of the Filter Mix's slew toward the param: two one-poles
    /// in a row, so it starts and lands without a corner, snapped onto the
    /// target once within a millionth (so 100 % is exactly 1 again).
    fn slew_filter_mix(&mut self, block: &BlockSettings) {
        let target = block.filter_mix;
        self.filter_mix_follow += block.mix_coef * (target - self.filter_mix_follow);
        self.filter_mix += block.mix_coef * (self.filter_mix_follow - self.filter_mix);
        if (target - self.filter_mix_follow).abs() < 1e-6 && (target - self.filter_mix).abs() < 1e-6
        {
            self.filter_mix_follow = target;
            self.filter_mix = target;
        }
    }

    /// One sample of the filter makeup's slew toward `target`, as the Filter
    /// Mix's (`slew_filter_mix`): a switch between LP, HP and BP, or a moved
    /// Resonance, changes the makeup without a step.
    fn slew_filter_makeup(&mut self, target: f64, block: &BlockSettings) {
        self.filter_makeup_follow += block.mix_coef * (target - self.filter_makeup_follow);
        self.filter_makeup += block.mix_coef * (self.filter_makeup_follow - self.filter_makeup);
        if (target - self.filter_makeup_follow).abs() < 1e-6
            && (target - self.filter_makeup).abs() < 1e-6
        {
            self.filter_makeup_follow = target;
            self.filter_makeup = target;
        }
    }

    /// One sample of a switch to or from a comb (`target`): the old
    /// filter fades out (at once from Off, which has nothing to fade), the
    /// voice switches, cold, and the new one fades in. True when it has
    /// just switched, so the caller remakes its comb settings.
    fn step_filter_gate(
        &mut self,
        target: FilterKind,
        block: &BlockSettings,
        lines: &mut VoiceLines,
    ) -> bool {
        if self.filter_kind == target {
            self.filter_gate = (self.filter_gate + block.gate_step).min(1.0);
            return false;
        }
        self.filter_gate = if self.filter_kind == FilterKind::Off {
            0.0
        } else {
            (self.filter_gate - block.gate_step).max(0.0)
        };
        if self.filter_gate > 0.0 {
            return false;
        }
        // The SVF keeps its state: it filtered this voice's sound until a
        // moment ago (as the old filter or a comb's low-pass), so the new
        // filter starts warm.
        self.filter_kind = target;
        // A second stage left from before is stale: it joins again.
        self.filter_twice = 0.0;
        // Unheard for a moment first: the SVF's state settles to its new
        // type and resonance, a cold comb to its input.
        self.filter_gate = -FILTER_SETTLE;
        if let FilterKind::Comb(kind) = target {
            if !lines.is_empty() {
                let twice = block.filter_mode == FilterMode::Comb { kind, twice: true };
                let settings = CombSettings::new(kind, twice, block.filter_resonance, block.sr);
                self.comb.reset(lines, &settings);
            }
        }
        true
    }

    /// One frame of the three oscillators, each at its Level and pan,
    /// summed: (left, right), pre-filter.
    fn oscillators(
        &mut self,
        block: &BlockSettings,
        chain: &ModChain,
        freq: f64,
        vibrato_ratio: f64,
    ) -> (f32, f32) {
        let mut out = (0.0f32, 0.0f32);
        // Each oscillator's mono, pre-Level, pre-pan signal: what the next
        // oscillator's cross-mod reads while the chain is all single
        // voices (`stacked_mod` otherwise).
        let mut osc_raw = [0.0f32; NUM_OSC];
        // The voice's temperature moves once per frame while any of its
        // oscillators plays an analog model (the drift's rate is the same
        // for each).
        let temperature = match (0..NUM_OSC).find(|&o| chain.analog_on(o) && block.basic_runs[o]) {
            Some(o) => AnalogOsc::temperature(
                &mut self.temperature,
                &mut self.temperature_draws,
                &chain.shape[o].analog,
            ),
            None => 0.0,
        };
        for o in 0..NUM_OSC {
            let modulator = if o > 0 { osc_raw[o - 1] } else { 0.0 };
            osc_raw[o] = chain.env[o]
                * match block.wave[o] {
                    OscWave::Chaos(_) => self.chaos_osc_sample(
                        o,
                        block,
                        chain,
                        modulator,
                        freq,
                        vibrato_ratio,
                        &mut out,
                    ),
                    OscWave::Basic(wave) if block.basic_runs[o] => {
                        let osc = BasicOsc {
                            o,
                            wave,
                            temperature,
                        };
                        self.basic_osc_sample(osc, block, chain, modulator, vibrato_ratio, &mut out)
                    }
                    OscWave::Basic(_) => {
                        self.skip_basic_osc(o, block, chain, vibrato_ratio);
                        0.0
                    }
                };
        }
        out
    }

    /// The LFO -> Osc's modulation for this frame into the chain: pitch
    /// ratios into the oscillators' steps, Mod amount gains into the
    /// routes' Amounts, the rest kept for the oscillators to read.
    fn apply_lfo_mods(
        &self,
        block: &BlockSettings,
        chain: &mut ModChain,
        base_dt: &[f64; NUM_OSC],
    ) {
        let m = self.lfo.mods();
        chain.osc_dt = std::array::from_fn(|o| base_dt[o] * m.ratio[o]);
        for o in 1..NUM_OSC {
            chain.amount[o] =
                block.mod_amount_into[o] + block.mod_amount_scale[o] * m.mod_amount_offset[o - 1];
        }
        chain.mods = m;
        if let Some((from, to)) = &chain.unison_lfo {
            let n = block.unison_n[UNISON_OSC];
            chain.unison[UNISON_OSC] = UnisonSpread::between(from, to, self.lfo.grid_t(), n);
        }
    }

    /// Osc 3's unison voices at both ends of a Detune or Width row's grid
    /// step, which `apply_lfo_mods` interpolates per frame (two `pow2` and
    /// pan laws per voice per grid step, none per sample). Without such a
    /// row the block's voices stand, bit for bit.
    fn apply_lfo_unison(&self, block: &BlockSettings, chain: &mut ModChain) {
        let offsets = self.lfo.unison_offsets().filter(|_| block.osc_lfo_active);
        chain.unison_lfo = offsets.map(|(target, from, to)| {
            (
                block.unison_moved(target, from),
                block.unison_moved(target, to),
            )
        });
        if chain.unison_lfo.is_none() {
            chain.unison[UNISON_OSC] = block.unison[UNISON_OSC];
        }
    }

    /// A Chaos row's offset at its grid point: the oscillator's analog
    /// settings remade at its Chaos plus the offset, Noise's slope remade
    /// as if its slider moved, a chaos generator's Freedom moved
    /// (`ensure_generators` reads the same offset, so a block boundary
    /// changes nothing). Without a Chaos row the block's settings stand,
    /// bit for bit.
    pub(crate) fn apply_lfo_chaos(&mut self, block: &BlockSettings, chain: &mut ModChain) {
        for o in 0..NUM_OSC {
            let offset = self.lfo.chaos_offset(o);
            let noise = chain.wave[o] == OscWave::Basic(BasicWave::Noise);
            let moved = (block.freedom[o] + offset).clamp(0.0, 1.0);
            chain.shape[o].analog = if offset == 0.0 || noise {
                block.shape[o].analog
            } else {
                AnalogSettings::new(moved, block.sr)
            };
            // The slope integrates its loudness gain (a few microseconds),
            // once per grid step and voice, never per sample.
            chain.shape[o].slope = if offset == 0.0 || !noise {
                block.shape[o].slope
            } else {
                dsp::NoiseSlope::new(moved, block.sr)
            };
            // Chaos above 0 on a basic waveform but Noise plays the analog
            // model; at 0 the clean waveform, bit for bit.
            chain.analog[o] = chain.shape[o].analog.is_on()
                && matches!(chain.wave[o], OscWave::Basic(w) if w != BasicWave::Noise);
            if offset != 0.0 {
                if let Some(Some(generator)) = self.chaos.get_mut(o) {
                    generator.set_freedom((block.freedom[o] + offset).clamp(0.0, 1.0));
                }
            }
        }
    }

    /// Chaos oscillator `o`'s frame, added to `out` at its Level and pan
    /// (its L and R); returns its mid, (L + R)/2, for the next
    /// oscillator's cross-mod. 0 while its generator isn't run.
    #[allow(clippy::too_many_arguments)]
    fn chaos_osc_sample(
        &mut self,
        o: usize,
        block: &BlockSettings,
        chain: &ModChain,
        modulator: f32,
        freq: f64,
        vibrato_ratio: f64,
        out: &mut (f32, f32),
    ) -> f32 {
        let generator = match self.chaos.get_mut(o).and_then(Option::as_mut) {
            Some(g) if block.chaos_needed[o] => g,
            _ => return 0.0,
        };
        let (mut bend, mut am_rm_scale) = (0.0, 1.0);
        if chain.active[o] {
            (bend, am_rm_scale) = chain.terms(o, modulator);
        }
        let mut f0 = freq * block.osc_ratio[o] * vibrato_ratio * chain.mods.ratio[o];
        if block.chaos_fm[o] {
            // FM bends the pitch exponentially, 2^(c·m), and an exponential
            // averages sharp (for a sine, by I0(c·ln 2): +33 cents at
            // Amount 0.2, +200 at 0.5). Dividing by the bend's own mean
            // keeps the average pitch on the note for any modulator: first
            // by the mean a sine as loud as the sender's envelope gives,
            // exactly (so a sine needs nothing more, a mod-wheel sweep is
            // followed at once, and a sender's Attack or Release is no
            // scoop), then
            // by what two slow one-poles measure is left (an analog or
            // non-sine waveform, noise, a chaos source, whose means differ
            // and which may carry DC). A linear law, 1 + k·m, would be
            // neutral only for a modulator with no DC and would need a
            // floor where k·m reaches -1 (a chaos generator's time runs
            // forward only); this keeps the exponential's ±2 octaves and a
            // rate that is never zero or negative.
            let fm_octaves = FM_MOD_INDEX * chain.amount[o] * CHAOS_FM_OCTAVES_PER_CYCLE;
            let sine_mean =
                bessel_i0(fm_octaves * std::f64::consts::LN_2 * chain.env[o - 1] as f64);
            let ratio = (bend * CHAOS_FM_OCTAVES_PER_CYCLE).exp2() / sine_mean;
            let mean = &mut self.fm_mean[o];
            mean[0] += block.fm_mean_coef * (ratio - mean[0]);
            mean[1] += block.fm_mean_coef * (mean[0] - mean[1]);
            f0 *= ratio / mean[1];
        }
        generator.set_note(f0.min(MAX_PHASE_STEP * block.sr));
        let (x, y) = generator.next();
        let g = CHAOS_GAIN * am_rm_scale;
        let (x, y) = (x as f64 * g, y as f64 * g);
        let lvl = (block.osc_levels[o] + chain.mods.level_offset[o]) * chain.env[o] as f64;
        if lvl > 0.0 {
            let (bl, br) = chain.mods.balance[o];
            out.0 += (x * lvl * block.chaos_pan[o].0 * bl) as f32;
            out.1 += (y * lvl * block.chaos_pan[o].1 * br) as f32;
        }
        (0.5 * (x + y)) as f32
    }

    /// Basic oscillator `o`'s frame, every unison voice of it, added to
    /// `out` at its Level and each voice's pan; returns its mono sum for
    /// the next oscillator's cross-mod.
    fn basic_osc_sample(
        &mut self,
        BasicOsc {
            o,
            wave,
            temperature,
        }: BasicOsc,
        block: &BlockSettings,
        chain: &ModChain,
        modulator: f32,
        vibrato_ratio: f64,
        out: &mut (f32, f32),
    ) -> f32 {
        let (mut phase_mod, mut am_rm_scale) = (0.0, 1.0);
        let stacked = block.stacked_mod[o];
        if chain.active[o] && !stacked {
            (phase_mod, am_rm_scale) = chain.terms(o, modulator);
        }
        let lvl = (block.basic_out_gain[o] + block.wave_gain[o] * chain.mods.level_offset[o])
            * chain.env[o] as f64;
        // The LFO's balance folded into the Level per channel: at rest both
        // are the Level itself, bit for bit.
        let (bl, br) = chain.mods.balance[o];
        let (lvl_l, lvl_r) = ((lvl * bl) as f32, (lvl * br) as f32);
        if block.unison_n[o] == 1 && !stacked {
            // One voice: no detune ratio, gain scale or per-voice pan to
            // apply (each exactly 1 or the oscillator's own, so the same
            // bits as the stack's loop gives).
            let voice_dt = (chain.osc_dt[o] * vibrato_ratio).min(MAX_PHASE_STEP);
            if chain.analog_on(o) {
                let analog = &mut self.analog[o][0];
                let phase = self.phases[o][0] + phase_mod;
                let (l, r) =
                    analog.sample(wave, phase, voice_dt, &chain.shape[o].analog, temperature);
                let scale = am_rm_scale as f32;
                let (l, r) = (l * scale, r * scale);
                if lvl > 0.0 {
                    out.0 += l * lvl_l * chain.unison[o].gain_l[0] as f32;
                    out.1 += r * lvl_r * chain.unison[o].gain_r[0] as f32;
                }
                self.phases[o][0] += voice_dt * analog.rate();
                return 0.5 * (l + r);
            }
            let raw = chain.shape[o].sample(
                wave,
                self.phases[o][0] + phase_mod,
                voice_dt,
                &mut self.noise[o],
            ) * am_rm_scale as f32;
            if lvl > 0.0 {
                out.0 += raw * lvl_l * chain.unison[o].gain_l[0] as f32;
                out.1 += raw * lvl_r * chain.unison[o].gain_r[0] as f32;
            }
            self.phases[o][0] += voice_dt;
            // As the loop's sum starting from 0 (a -0.0 comes out +0.0).
            return 0.0 + raw;
        }
        let gain_scale = block.unison_gain_scale[o] as f32;
        let mut mono_sum = 0.0f32;
        for k in 0..block.unison_n[o] {
            if stacked {
                let rate = chain.unison[o].ratio[k] * vibrato_ratio;
                let mod_phases = &mut self.mod_phases[o][k];
                if chain.active[o] || chain.keeps_state[o] {
                    let m = chain.stacked(o, mod_phases, &mut self.mod_noise[k], rate);
                    (phase_mod, am_rm_scale) = chain.terms(o, m);
                } else {
                    // A route at Amount 0: the copies' phases move on, the
                    // voice plays unmodulated, as `terms` would leave it.
                    chain.skip_stacked(o, mod_phases, rate);
                }
            }
            let voice_dt =
                (chain.osc_dt[o] * chain.unison[o].ratio[k] * vibrato_ratio).min(MAX_PHASE_STEP);
            if chain.analog_on(o) {
                let analog = &mut self.analog[o][k];
                let phase = self.phases[o][k] + phase_mod;
                let (l, r) =
                    analog.sample(wave, phase, voice_dt, &chain.shape[o].analog, temperature);
                let scale = am_rm_scale as f32;
                let (l, r) = (l * scale, r * scale);
                mono_sum += 0.5 * (l + r) * gain_scale;
                if lvl > 0.0 {
                    out.0 += l * (lvl_l * gain_scale) * chain.unison[o].gain_l[k] as f32;
                    out.1 += r * (lvl_r * gain_scale) * chain.unison[o].gain_r[k] as f32;
                }
                self.phases[o][k] += voice_dt * analog.rate();
                continue;
            }
            // Noise is never stacked (Osc 3 has no Noise), so one slope
            // state per oscillator serves.
            let raw = chain.shape[o].sample(
                wave,
                self.phases[o][k] + phase_mod,
                voice_dt,
                &mut self.noise[o],
            ) * am_rm_scale as f32;
            mono_sum += raw * gain_scale;
            if lvl > 0.0 {
                out.0 += raw * (lvl_l * gain_scale) * chain.unison[o].gain_l[k] as f32;
                out.1 += raw * (lvl_r * gain_scale) * chain.unison[o].gain_r[k] as f32;
            }
            self.phases[o][k] += voice_dt;
        }
        mono_sum
    }

    /// A basic oscillator nobody hears or reads (`BlockSettings::
    /// basic_runs`): its phases, and its stack's modulator copies', move on
    /// by the steps its samples would have taken, so it comes back exactly
    /// where it would have been when it is heard again. Nothing else of it
    /// has state (Noise with a slope always runs).
    fn skip_basic_osc(
        &mut self,
        o: usize,
        block: &BlockSettings,
        chain: &ModChain,
        vibrato_ratio: f64,
    ) {
        for k in 0..block.unison_n[o] {
            if block.stacked_mod[o] {
                let rate = chain.unison[o].ratio[k] * vibrato_ratio;
                chain.skip_stacked(o, &mut self.mod_phases[o][k], rate);
            }
            // An analog copy keeps its last cycle's rate while unheard.
            let rate = if chain.analog_on(o) {
                self.analog[o][k].rate()
            } else {
                1.0
            };
            self.phases[o][k] += (chain.osc_dt[o] * chain.unison[o].ratio[k] * vibrato_ratio)
                .min(MAX_PHASE_STEP)
                * rate;
        }
    }
}

/// A basic oscillator: which one, its waveform, and the voice's
/// temperature this frame (for an analog model).
#[derive(Clone, Copy)]
struct BasicOsc {
    o: usize,
    wave: BasicWave,
    temperature: f64,
}

/// One voice's cross-mod settings for a block.
pub(crate) struct ModChain {
    wave: [OscWave; NUM_OSC],
    shape: [Shape; NUM_OSC],
    osc_dt: [f64; NUM_OSC],
    /// Per target oscillator (Osc 1's is always 0).
    kind: [i32; NUM_OSC],
    amount: [f64; NUM_OSC],
    /// `BlockSettings::mod_active`: the route into `o` does something.
    active: [bool; NUM_OSC],
    /// `BlockSettings::stack_keeps_state`: a stack's copies must be drawn.
    keeps_state: [bool; NUM_OSC],
    /// The LFO -> Osc's modulation this frame (its pitch ratios are
    /// already in `osc_dt`, its Mod amount gains in `amount`).
    mods: OscMods,
    /// Per oscillator, it plays its analog model (`analog_on`), kept with
    /// `shape` by `Voice::apply_lfo_chaos`.
    analog: [bool; NUM_OSC],
    /// Each oscillator's unison voices this frame: the block's, but for a
    /// Detune or Width row's Osc 3.
    unison: [UnisonSpread; NUM_OSC],
    /// That row's Osc 3 voices at the last and the next grid point.
    unison_lfo: Option<(UnisonSpread, UnisonSpread)>,
    /// Each oscillator's envelope this frame: it scales what the oscillator sends as
    /// cross-modulation (its stack copies' too) and what is heard of it.
    env: [f32; NUM_OSC],
}

/// One oscillator's unison voices: each one's pitch ratio and pan gains.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct UnisonSpread {
    ratio: [f64; MAX_UNISON],
    gain_l: [f64; MAX_UNISON],
    gain_r: [f64; MAX_UNISON],
}

impl UnisonSpread {
    /// `n` voices at Detune `detune` cents and Width `width` %; one voice
    /// alone sits at the oscillator's `pan`.
    fn new(n: usize, detune: f64, width: f64, pan: f64) -> Self {
        let mut s = Self::default();
        for k in 0..n {
            let (position, side) = dsp::unison_voice(n, k);
            let voice_pan = if n > 1 {
                // The voices spread evenly over pan +/- Width, kept in the field.
                let (lo, hi) = (
                    (pan - width / 100.0).max(-1.0),
                    (pan + width / 100.0).min(1.0),
                );
                (lo + hi) / 2.0 + side * (hi - lo) / 2.0
            } else {
                pan
            };
            s.ratio[k] = pow2(detune * position / 1200.0);
            (s.gain_l[k], s.gain_r[k]) = pan_gains(voice_pan);
        }
        s
    }

    /// The first `n` voices `t` (0..1) of the way from `from` to `to`.
    #[inline]
    fn between(from: &Self, to: &Self, t: f64, n: usize) -> Self {
        let mut s = *from;
        for k in 0..n {
            s.ratio[k] += (to.ratio[k] - from.ratio[k]) * t;
            s.gain_l[k] += (to.gain_l[k] - from.gain_l[k]) * t;
            s.gain_r[k] += (to.gain_r[k] - from.gain_r[k]) * t;
        }
        s
    }
}

impl BlockSettings {
    /// Osc 3's voices with a Detune or Width row's `offset` (in the knob's
    /// units, already kept in its range by `OscTarget::applied`) added to
    /// that knob; the clamp only absorbs rounding.
    fn unison_moved(&self, target: OscTarget, offset: f64) -> UnisonSpread {
        let (mut detune, mut width) = (self.unison_detune, self.unison_width);
        match target {
            OscTarget::Detune => detune = (detune + offset).clamp(0.0, MAX_DETUNE_CENTS),
            OscTarget::Width => width = (width + offset).clamp(0.0, 100.0),
            _ => {}
        }
        UnisonSpread::new(self.unison_n[UNISON_OSC], detune, width, self.unison_pan)
    }
}

impl ModChain {
    /// Oscillator `o` plays its analog model: Chaos above 0 (an LFO ->
    /// Osc Chaos row included) on a basic waveform but Noise. At 0 the
    /// clean waveform, bit for bit.
    fn analog_on(&self, o: usize) -> bool {
        self.analog[o]
    }

    /// What modulator value `m` does to target `o`: (phase offset in
    /// cycles, amplitude scale).
    fn terms(&self, o: usize, m: f32) -> (f64, f64) {
        match self.kind[o] {
            MOD_FM => (FM_MOD_INDEX * self.amount[o] * m as f64, 1.0),
            MOD_AM => (0.0, 1.0 + m as f64 * self.amount[o]),
            MOD_RM => (0.0, m as f64 * self.amount[o]),
            _ => (0.0, 1.0),
        }
    }

    /// Target `o`'s modulator for one of its unison voices: its source
    /// oscillator, itself modulated by Osc 1 when Osc 2 is the source,
    /// both at the voice's `rate` (detune times vibrato), from that
    /// voice's own `phases` (Osc 1, Osc 2), which it advances, and Noise
    /// slope states.
    fn stacked(
        &self,
        o: usize,
        phases: &mut [f64; 2],
        noise: &mut [NoiseState; 2],
        rate: f64,
    ) -> f32 {
        // A stack is never fed by a chaos generator (`stacked_mod`); were
        // one asked for, it would read as silence, never as some basic
        // waveform.
        let basic = |i: usize| match self.wave[i] {
            OscWave::Basic(wave) => Some(wave),
            OscWave::Chaos(_) => None,
        };
        let src = o - 1;
        let (phase_mod, am_rm_scale) = match basic(0) {
            Some(wave) if src > 0 && self.kind[src] != 0 => {
                let dt = self.step(0, rate);
                // A route at Amount 0 leaves the copy of Osc 2 as it is:
                // only the phase moves (unless the copy of Osc 1 keeps
                // Noise state).
                let terms = if self.active[src] || self.shape[0].keeps_state(wave) {
                    let m = self.shape[0].sample(wave, phases[0], dt, &mut noise[0]);
                    self.terms(src, m * self.env[0])
                } else {
                    (0.0, 1.0)
                };
                phases[0] += dt;
                terms
            }
            _ => (0.0, 1.0),
        };
        let Some(wave) = basic(src) else {
            return 0.0;
        };
        let dt = self.step(src, rate);
        let m = self.shape[src].sample(wave, phases[src] + phase_mod, dt, &mut noise[src]);
        phases[src] += dt;
        m * self.env[src] * am_rm_scale as f32
    }

    /// What [`Self::stacked`] does to `phases`, drawing nothing: for a
    /// stack whose route does nothing, or that isn't heard.
    fn skip_stacked(&self, o: usize, phases: &mut [f64; 2], rate: f64) {
        let is_basic = |i: usize| matches!(self.wave[i], OscWave::Basic(_));
        let src = o - 1;
        if is_basic(0) && src > 0 && self.kind[src] != 0 {
            phases[0] += self.step(0, rate);
        }
        if is_basic(src) {
            phases[src] += self.step(src, rate);
        }
    }

    /// Oscillator `o`'s phase step at pitch ratio `rate`, under the ceiling.
    fn step(&self, o: usize, rate: f64) -> f64 {
        (self.osc_dt[o] * rate).min(MAX_PHASE_STEP)
    }
}
