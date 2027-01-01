//! The Triadic Synth's parameters: their ids, the one spec table every
//! `params_*` function and the initial values read, and what a Waveform
//! value plays.

use chaos_osc::waveform::{self, waveform_at, OscWave, DEFAULT_WAVE};
use clap_plugin_support::ParamSpec;

use crate::balance::{DEFAULT_OUTPUT_GAIN_DB, MAX_OUTPUT_GAIN_DB, MIN_OUTPUT_GAIN_DB};
use crate::comb::CombKind;

/// The Voices param's maximum: what `clap.voice-info` calls the capacity.
pub(crate) const MAX_VOICES: usize = 16;
/// The Voices param's default (Bram: 8, half the capacity, so a fresh
/// patch costs half the CPU at most; a preset carries its own).
pub(crate) const DEFAULT_VOICES: usize = 8;
pub(crate) const NUM_OSC: usize = 3;
/// Oscillators that can play a chaos generator: Osc 1 and 2.
pub(crate) const NUM_CHAOS_OSC: usize = 2;
/// Matches Unison Voices' max, so no param value can index past it.
pub(crate) const MAX_UNISON: usize = 7;

/// The one oscillator with unison (Osc 3); the others are single voices.
/// It reaches only the waveforms every oscillator has (the basic five), Osc
/// 1 and 2 the whole of `chaos_osc::waveform::WAVEFORMS`.
pub(crate) const UNISON_OSC: usize = 2;

/// Whether oscillator `o` reaches the chaos generators and Noise.
pub(crate) const fn with_chaos(o: usize) -> bool {
    o != UNISON_OSC
}

/// What oscillator `o`'s Waveform `value` plays.
pub(crate) fn osc_waveform(o: usize, value: f64) -> OscWave {
    waveform_at(with_chaos(o), value)
}

/// Waveform values, for the tests.
#[cfg(test)]
pub(crate) const fn wave_value(wave: OscWave) -> f64 {
    wave.index() as f64
}
#[cfg(test)]
pub(crate) const SINE_WAVE: f64 = wave_value(OscWave::Basic(chaos_osc::basic::BasicWave::Sine));
#[cfg(test)]
pub(crate) const SAW_WAVE: f64 = DEFAULT_WAVE.index() as f64;

pub(crate) const MOD_FM: i32 = 1;
pub(crate) const MOD_AM: i32 = 2;
pub(crate) const MOD_RM: i32 = 3;

// Parameters. Ids are dense, in this order; a saved project stores them
// by id. Only Osc 3 has unison params.

pub(crate) const PARAM_OSC1_WAVE: usize = 0;
pub(crate) const PARAM_OSC1_LEVEL: usize = 1;
/// One envelope per oscillator, seven params each in the oscillator's module, in this order
/// (`ENV_*`; no Hold): the block ends at `PARAM_OSC1_COARSE`.
pub(crate) const PARAM_OSC1_ENV: usize = 6;
pub(crate) const ENV_ATTACK: usize = 0;
pub(crate) const ENV_ATTACK_TENSION: usize = 1;
pub(crate) const ENV_DECAY: usize = 2;
pub(crate) const ENV_DECAY_TENSION: usize = 3;
pub(crate) const ENV_SUSTAIN: usize = 4;
pub(crate) const ENV_RELEASE: usize = 5;
pub(crate) const ENV_RELEASE_TENSION: usize = 6;
pub(crate) const ENV_PARAMS: usize = 7;
/// Coarse, Fine, Pan per oscillator.
pub(crate) const PARAM_OSC1_COARSE: usize = 27;
/// Osc 3's Unison Voices, Detune, Width.
pub(crate) const PARAM_UNISON_VOICES: usize = 36;
pub(crate) const PARAM_UNISON_DETUNE: usize = 37;
pub(crate) const PARAM_UNISON_WIDTH: usize = 38;
/// Type, Amount per slot (1 -> 2, then 2 -> 3).
pub(crate) const PARAM_MOD1_TYPE: usize = 39;
pub(crate) const PARAM_FILTER_TYPE: usize = 43;
pub(crate) const PARAM_FILTER_CUTOFF: usize = 44;
pub(crate) const PARAM_FILTER_RESONANCE: usize = 45;
pub(crate) const PARAM_FILTER_KEYTRACK: usize = 46;
pub(crate) const PARAM_FILTER_FADE_IN_TIME: usize = 47;
pub(crate) const PARAM_FILTER_FADE_IN_SEMITONES: usize = 48;
pub(crate) const PARAM_FILTER_FADE_OUT_TIME: usize = 49;
pub(crate) const PARAM_FILTER_FADE_OUT_SEMITONES: usize = 50;
pub(crate) const PARAM_LFO_RATE: usize = 51;
pub(crate) const PARAM_LFO_PITCH_DEPTH: usize = 52;
pub(crate) const PARAM_LFO_FILTER_DEPTH: usize = 53;
pub(crate) const PARAM_LFO_AMP_DEPTH: usize = 54;
/// Freedom per oscillator: the chaos generators' tuning, the basic five's
/// analog character (Chaos), Noise's spectral slope (white, pink at 0.5, brown at 1).
pub(crate) const PARAM_OSC1_FREEDOM: usize = 55;
/// How many voices may sound at once (see the top of `lib.rs`).
pub(crate) const PARAM_VOICES: usize = 58;
/// Dry (0) to filtered (100 %), for every filter type.
pub(crate) const PARAM_FILTER_MIX: usize = 59;
/// The glide (portamento) time in ms: how long a voice takes to slide to
/// its note, whatever the distance (see `voice.rs`).
pub(crate) const PARAM_GLIDE: usize = 60;
/// Poly, Mono or Legato (`VoiceMode`).
pub(crate) const PARAM_VOICE_MODE: usize = 61;
/// The finished mix's gain in dB (`balance::DEFAULT_OUTPUT_GAIN_DB`): no
/// panel control, the Generic tab and automation reach it.
pub(crate) const PARAM_OUTPUT_GAIN: usize = 62;
/// The LFO -> Osc: its shape (`lfo::LfoShape::OSC_ROW`), rate in Hz, Retrig (1) or
/// Free (0) (`lfo.rs`).
pub(crate) const PARAM_OSC_LFO_SHAPE: usize = 63;
pub(crate) const PARAM_OSC_LFO_RATE: usize = 64;
pub(crate) const PARAM_OSC_LFO_RETRIG: usize = 65;
/// Per oscillator, the row's destination (`lfo::OscTarget`), then its
/// depth (-100..100 %).
pub(crate) const PARAM_OSC1_LFO_TARGET: usize = 66;
pub(crate) const PARAM_OSC1_LFO_DEPTH: usize = 69;
/// How far each voice's and row's LFO runs apart (0..1, `lfo::VoiceLfo`).
pub(crate) const PARAM_OSC_LFO_JITTER: usize = 72;
/// Sync (1) runs the LFO -> Osc at a note division of the song tempo
/// (`LFO_DIVISIONS`), Free (0) at its Rate in Hz.
pub(crate) const PARAM_OSC_LFO_SYNC: usize = 73;
pub(crate) const PARAM_OSC_LFO_DIVISION: usize = 74;
/// Filter Chaos (0..1): the filter's analog imperfections
/// (`filter_chaos.rs`), 0 the clean filter.
pub(crate) const PARAM_FILTER_CHAOS: usize = 75;
/// The LFO -> Osc's phase offset, -50..50 % of a cycle.
pub(crate) const PARAM_OSC_LFO_PHASE: usize = 76;
/// The Pitch module: a note's pitch starts `Start Semitones` off the note and lands on it
/// over `Start Time`; from the note-off it moves `End Semitones` away over `End Time`.
pub(crate) const PARAM_PITCH_START_TIME: usize = 77;
pub(crate) const PARAM_PITCH_START_SEMITONES: usize = 78;
pub(crate) const PARAM_PITCH_END_TIME: usize = 79;
pub(crate) const PARAM_PITCH_END_SEMITONES: usize = 80;
/// Drive, 0..100 %: a per-voice soft clip between the oscillators and the filter.
pub(crate) const PARAM_DRIVE: usize = 81;
pub(crate) const PARAM_COUNT: usize = 82;

/// The LFO -> Osc's Sync divisions: (label, beats per LFO cycle), long to
/// short, straight, dotted and triplet. The panel's division control lists
/// these labels (a test keeps the two the same).
pub(crate) const LFO_DIVISIONS: [(&str, f64); 18] = [
    ("4/1", 16.0),
    ("2/1", 8.0),
    ("1/1", 4.0),
    ("1/2.", 3.0),
    ("1/2", 2.0),
    ("1/2T", 4.0 / 3.0),
    ("1/4.", 1.5),
    ("1/4", 1.0),
    ("1/4T", 2.0 / 3.0),
    ("1/8.", 0.75),
    ("1/8", 0.5),
    ("1/8T", 1.0 / 3.0),
    ("1/16.", 0.375),
    ("1/16", 0.25),
    ("1/16T", 1.0 / 6.0),
    ("1/32.", 0.1875),
    ("1/32", 0.125),
    ("1/32T", 1.0 / 12.0),
];
/// `LFO_DIVISIONS`' words, the Division choice's labels.
const LFO_DIVISION_LABELS: [&str; LFO_DIVISIONS.len()] = {
    let mut labels = [""; LFO_DIVISIONS.len()];
    let mut i = 0;
    while i < labels.len() {
        labels[i] = LFO_DIVISIONS[i].0;
        i += 1;
    }
    labels
};
/// The default division, 1/4.
const DEFAULT_LFO_DIVISION: usize = 7;

/// The beats per cycle a Division value plays.
pub(crate) fn lfo_division_beats(value: f64) -> f64 {
    LFO_DIVISIONS[(value.round().max(0.0) as usize).min(LFO_DIVISIONS.len() - 1)].1
}

pub(crate) const fn osc_lfo_target(o: usize) -> usize {
    PARAM_OSC1_LFO_TARGET + o
}
pub(crate) const fn osc_lfo_depth(o: usize) -> usize {
    PARAM_OSC1_LFO_DEPTH + o
}

/// The Glide param's top, in ms.
pub(crate) const MAX_GLIDE_MS: f64 = 2000.0;
/// A Glide under this many ms is off: the note starts on its pitch.
pub(crate) const MIN_GLIDE_MS: f64 = 1.0;

/// How notes take voices (the Voice Mode param).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum VoiceMode {
    /// A voice per note, up to Voices; with Glide each new voice slides
    /// from the last note played.
    #[default]
    Poly,
    /// One voice: every note glides from where it is and retriggers the
    /// envelopes from their level.
    Mono,
    /// One voice: an overlapping note glides and the envelopes run on; a
    /// note after all keys are up starts fresh.
    Legato,
}

impl VoiceMode {
    /// A Voice Mode value's mode; out of range is Poly.
    pub(crate) fn from_value(value: f64) -> Self {
        match value.round() as i32 {
            1 => VoiceMode::Mono,
            2 => VoiceMode::Legato,
            _ => VoiceMode::Poly,
        }
    }

    /// One voice, a note stack, Voices ignored.
    pub(crate) fn is_mono(self) -> bool {
        self != VoiceMode::Poly
    }
}

// Filter Type values: one filter at a time, so a comb and its once/twice
// are one stepped param (the panel's C1 and C2 buttons cycle off, once,
// twice). 0-3 are Off, LP, HP, BP (`dsp::FILTER_*`).
pub(crate) const FILTER_C1: i32 = 4;
pub(crate) const FILTER_C1_TWICE: i32 = 5;
pub(crate) const FILTER_C2: i32 = 6;
pub(crate) const FILTER_C2_TWICE: i32 = 7;
/// LP, HP and BP twice are 8-10 (the `dsp::FILTER_*` type plus 7): a second
/// SVF stage behind the first.
pub(crate) const FILTER_BP_TWICE: i32 = 10;

/// What a Filter Type value selects.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum FilterMode {
    Off,
    /// The SVF, by its `dsp::FILTER_*` type (LP, HP, BP), once or twice.
    Svf(i32, bool),
    Comb {
        kind: CombKind,
        twice: bool,
    },
}

impl FilterMode {
    /// A Filter Type value's mode; out of range is Off.
    pub(crate) fn from_value(value: f64) -> Self {
        let comb = |kind, twice| FilterMode::Comb { kind, twice };
        match value as i32 {
            t @ 1..=3 => FilterMode::Svf(t, false),
            t @ 8..=FILTER_BP_TWICE => FilterMode::Svf(t - 7, true),
            FILTER_C1 => comb(CombKind::All, false),
            FILTER_C1_TWICE => comb(CombKind::All, true),
            FILTER_C2 => comb(CombKind::Odd, false),
            FILTER_C2_TWICE => comb(CombKind::Odd, true),
            _ => FilterMode::Off,
        }
    }

    /// Which filter runs, once/twice aside.
    pub(crate) fn kind(self) -> FilterKind {
        match self {
            FilterMode::Off => FilterKind::Off,
            FilterMode::Svf(t, _) => FilterKind::Svf(t),
            FilterMode::Comb { kind, .. } => FilterKind::Comb(kind),
        }
    }
}

/// A filter mode without the comb's once/twice: switching between two of
/// these takes a crossfade when a comb is involved (`render`); once to
/// twice doesn't.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum FilterKind {
    #[default]
    Off,
    Svf(i32),
    Comb(CombKind),
}

impl FilterKind {
    pub(crate) fn is_comb(self) -> bool {
        matches!(self, FilterKind::Comb(_))
    }
}

pub(crate) const fn osc_wave(o: usize) -> usize {
    PARAM_OSC1_WAVE + 2 * o
}
pub(crate) const fn osc_level(o: usize) -> usize {
    PARAM_OSC1_LEVEL + 2 * o
}
pub(crate) const fn osc_coarse(o: usize) -> usize {
    PARAM_OSC1_COARSE + 3 * o
}
pub(crate) const fn osc_fine(o: usize) -> usize {
    PARAM_OSC1_COARSE + 3 * o + 1
}
pub(crate) const fn osc_pan(o: usize) -> usize {
    PARAM_OSC1_COARSE + 3 * o + 2
}
/// Oscillator `o`'s envelope param `field` (`ENV_*`).
pub(crate) const fn osc_env(o: usize, field: usize) -> usize {
    PARAM_OSC1_ENV + ENV_PARAMS * o + field
}
pub(crate) const fn osc_freedom(o: usize) -> usize {
    PARAM_OSC1_FREEDOM + o
}
pub(crate) const fn mod_type(slot: usize) -> usize {
    PARAM_MOD1_TYPE + 2 * slot
}
pub(crate) const fn mod_amount(slot: usize) -> usize {
    PARAM_MOD1_TYPE + 2 * slot + 1
}

/// Attack/Decay/Release (and the fades) top out at 32 s:
/// the host's AHDSR knob drag curve is tuned against these maxima.
pub(crate) const MAX_STAGE_MS: f64 = 32_000.0;
/// Unison Detune is the outer voices' offset in cents. The default is
/// Vital's (2 semitones x 20 % = 40 cents), its Width (100) Vital's Stereo
/// Spread, so the two compare like for like at their defaults. A semitone
/// at most: the JP-8000 reaches about +/-190 cents at full Detune, but the
/// knob's useful range is well under 50.
pub(crate) const MAX_DETUNE_CENTS: f64 = 100.0;
pub(crate) const DEFAULT_DETUNE_CENTS: f64 = 40.0;

/// The envelope tensions' defaults: negative is fast first, then slow, as an analog envelope
/// (`envelope::envelope_curve`).
const ATTACK_TENSION: f64 = -0.3;
const FALL_TENSION: f64 = -0.5;
/// The Release default: curved, 5 ms starts about as steeply as a 2 ms straight line, so a
/// note-off doesn't click.
const DEFAULT_RELEASE_MS: f64 = 5.0;

/// One entry per parameter in id order, the single table every
/// `params_*` function and the initial values read.
pub(crate) static PARAM_SPECS: [ParamSpec; PARAM_COUNT] = [
    ParamSpec::choice_in(
        "Osc 1",
        "Osc 1 Waveform",
        waveform::names(with_chaos(0)),
        DEFAULT_WAVE.index(),
    ),
    ParamSpec::in_module("Osc 1", "Osc 1 Level", 0.0, 1.0, 1.0),
    ParamSpec::choice_in(
        "Osc 2",
        "Osc 2 Waveform",
        waveform::names(with_chaos(1)),
        DEFAULT_WAVE.index(),
    ),
    ParamSpec::in_module("Osc 2", "Osc 2 Level", 0.0, 1.0, 0.0),
    ParamSpec::choice_in(
        "Osc 3",
        "Osc 3 Waveform",
        waveform::names(with_chaos(2)),
        DEFAULT_WAVE.index(),
    ),
    ParamSpec::in_module("Osc 3", "Osc 3 Level", 0.0, 1.0, 0.0),
    ParamSpec::in_module("Osc 1", "Osc 1 Attack", 0.0, MAX_STAGE_MS, 0.0),
    ParamSpec::in_module("Osc 1", "Osc 1 Attack Tension", -1.0, 1.0, ATTACK_TENSION),
    ParamSpec::in_module("Osc 1", "Osc 1 Decay", 0.0, MAX_STAGE_MS, 5.0),
    ParamSpec::in_module("Osc 1", "Osc 1 Decay Tension", -1.0, 1.0, FALL_TENSION),
    ParamSpec::in_module("Osc 1", "Osc 1 Sustain", 0.0, 1.0, 1.0),
    ParamSpec::in_module(
        "Osc 1",
        "Osc 1 Release",
        0.0,
        MAX_STAGE_MS,
        DEFAULT_RELEASE_MS,
    ),
    ParamSpec::in_module("Osc 1", "Osc 1 Release Tension", -1.0, 1.0, FALL_TENSION),
    ParamSpec::in_module("Osc 2", "Osc 2 Attack", 0.0, MAX_STAGE_MS, 0.0),
    ParamSpec::in_module("Osc 2", "Osc 2 Attack Tension", -1.0, 1.0, ATTACK_TENSION),
    ParamSpec::in_module("Osc 2", "Osc 2 Decay", 0.0, MAX_STAGE_MS, 5.0),
    ParamSpec::in_module("Osc 2", "Osc 2 Decay Tension", -1.0, 1.0, FALL_TENSION),
    ParamSpec::in_module("Osc 2", "Osc 2 Sustain", 0.0, 1.0, 1.0),
    ParamSpec::in_module(
        "Osc 2",
        "Osc 2 Release",
        0.0,
        MAX_STAGE_MS,
        DEFAULT_RELEASE_MS,
    ),
    ParamSpec::in_module("Osc 2", "Osc 2 Release Tension", -1.0, 1.0, FALL_TENSION),
    ParamSpec::in_module("Osc 3", "Osc 3 Attack", 0.0, MAX_STAGE_MS, 0.0),
    ParamSpec::in_module("Osc 3", "Osc 3 Attack Tension", -1.0, 1.0, ATTACK_TENSION),
    ParamSpec::in_module("Osc 3", "Osc 3 Decay", 0.0, MAX_STAGE_MS, 5.0),
    ParamSpec::in_module("Osc 3", "Osc 3 Decay Tension", -1.0, 1.0, FALL_TENSION),
    ParamSpec::in_module("Osc 3", "Osc 3 Sustain", 0.0, 1.0, 1.0),
    ParamSpec::in_module(
        "Osc 3",
        "Osc 3 Release",
        0.0,
        MAX_STAGE_MS,
        DEFAULT_RELEASE_MS,
    ),
    ParamSpec::in_module("Osc 3", "Osc 3 Release Tension", -1.0, 1.0, FALL_TENSION),
    ParamSpec::in_module("Osc 1", "Osc 1 Coarse", -24.0, 24.0, 0.0).stepped(),
    ParamSpec::in_module("Osc 1", "Osc 1 Fine", -100.0, 100.0, 0.0),
    ParamSpec::in_module("Osc 1", "Osc 1 Pan", -1.0, 1.0, 0.0),
    ParamSpec::in_module("Osc 2", "Osc 2 Coarse", -24.0, 24.0, 0.0).stepped(),
    ParamSpec::in_module("Osc 2", "Osc 2 Fine", -100.0, 100.0, 0.0),
    ParamSpec::in_module("Osc 2", "Osc 2 Pan", -1.0, 1.0, 0.0),
    ParamSpec::in_module("Osc 3", "Osc 3 Coarse", -24.0, 24.0, 0.0).stepped(),
    ParamSpec::in_module("Osc 3", "Osc 3 Fine", -100.0, 100.0, 0.0),
    ParamSpec::in_module("Osc 3", "Osc 3 Pan", -1.0, 1.0, 0.0),
    // Unison defaults to one voice (off), with a detune and width ready
    // so turning voices up sounds right at once.
    ParamSpec::in_module("Osc 3", "Osc 3 Unison Voices", 1.0, MAX_UNISON as f64, 1.0).stepped(),
    ParamSpec::in_module(
        "Osc 3",
        "Osc 3 Unison Detune",
        0.0,
        MAX_DETUNE_CENTS,
        DEFAULT_DETUNE_CENTS,
    ),
    ParamSpec::in_module("Osc 3", "Osc 3 Unison Width", 0.0, 100.0, 100.0),
    ParamSpec::choice_in("Mix", "Mod Osc 1 -> Osc 2 Type", &MOD_TYPE_LABELS, 0),
    ParamSpec::in_module("Mix", "Mod Osc 1 -> Osc 2 Amount", 0.0, 1.0, 0.0),
    ParamSpec::choice_in("Mix", "Mod Osc 2 -> Osc 3 Type", &MOD_TYPE_LABELS, 0),
    ParamSpec::in_module("Mix", "Mod Osc 2 -> Osc 3 Amount", 0.0, 1.0, 0.0),
    // Off and fully open by default.
    ParamSpec::choice_in("Filter", "Filter Type", &FILTER_TYPE_LABELS, 0),
    ParamSpec::in_module("Filter", "Filter Cutoff", 20.0, 20_000.0, 20_000.0),
    ParamSpec::in_module("Filter", "Filter Resonance", 0.0, 100.0, 0.0),
    ParamSpec::in_module("Filter", "Filter Keytrack", 0.0, 100.0, 0.0),
    // Fade semitones of 0 are no sweep; the times are nonzero so turning a
    // distance needs no dialled time (a Fade Out is heard as far as the Release reaches).
    ParamSpec::in_module("Filter", "Filter Fade In Time", 0.0, MAX_STAGE_MS, 200.0),
    ParamSpec::in_module("Filter", "Filter Fade In Semitones", -48.0, 48.0, 0.0).stepped(),
    ParamSpec::in_module("Filter", "Filter Fade Out Time", 0.0, MAX_STAGE_MS, 200.0),
    ParamSpec::in_module("Filter", "Filter Fade Out Semitones", -48.0, 48.0, 0.0).stepped(),
    ParamSpec::in_module("Filter LFO", "LFO Rate", 0.05, 20.0, 2.0),
    ParamSpec::in_module("Filter LFO", "LFO Pitch Depth", 0.0, 100.0, 0.0),
    ParamSpec::in_module("Filter LFO", "LFO Filter Depth", 0.0, 100.0, 0.0),
    ParamSpec::in_module("Filter LFO", "LFO Amp Depth", 0.0, 100.0, 0.0),
    ParamSpec::in_module("Osc 1", "Osc 1 Freedom", 0.0, 1.0, 0.0),
    ParamSpec::in_module("Osc 2", "Osc 2 Freedom", 0.0, 1.0, 0.0),
    ParamSpec::in_module("Osc 3", "Osc 3 Freedom", 0.0, 1.0, 0.0),
    ParamSpec::in_module(
        "Voice",
        "Voices",
        1.0,
        MAX_VOICES as f64,
        DEFAULT_VOICES as f64,
    )
    .stepped(),
    ParamSpec::in_module("Filter", "Filter Mix", 0.0, 100.0, 100.0),
    ParamSpec::in_module("Voice", "Glide", 0.0, MAX_GLIDE_MS, 0.0),
    ParamSpec::choice_in("Voice", "Voice Mode", &VOICE_MODE_LABELS, 0),
    ParamSpec::in_module(
        "Output",
        "Output Gain",
        MIN_OUTPUT_GAIN_DB,
        MAX_OUTPUT_GAIN_DB,
        DEFAULT_OUTPUT_GAIN_DB,
    ),
    ParamSpec::choice_in("LFO→Osc", "Osc LFO Shape", &LFO_SHAPE_LABELS, 0),
    ParamSpec::in_module("LFO→Osc", "Osc LFO Rate", 0.05, 20.0, 2.0),
    ParamSpec::choice_in("LFO→Osc", "Osc LFO Retrig", &["Free", "Retrig"], 0),
    ParamSpec::choice_in("LFO→Osc", "Osc 1 LFO Target", &MOD_ROW_TARGET_LABELS, 0),
    ParamSpec::choice_in("LFO→Osc", "Osc 2 LFO Target", &MOD_ROW_TARGET_LABELS, 0),
    // Osc 3 sends no cross-mod; it has Detune and Width instead.
    ParamSpec::choice_in("LFO→Osc", "Osc 3 LFO Target", &UNISON_ROW_TARGET_LABELS, 0),
    ParamSpec::in_module("LFO→Osc", "Osc 1 LFO Depth", -100.0, 100.0, 0.0),
    ParamSpec::in_module("LFO→Osc", "Osc 2 LFO Depth", -100.0, 100.0, 0.0),
    ParamSpec::in_module("LFO→Osc", "Osc 3 LFO Depth", -100.0, 100.0, 0.0),
    ParamSpec::in_module("LFO→Osc", "Osc LFO Jitter", 0.0, 1.0, 0.0),
    ParamSpec::choice_in("LFO→Osc", "Osc LFO Sync", &["Free", "Sync"], 0),
    ParamSpec::choice_in(
        "LFO→Osc",
        "Osc LFO Division",
        &LFO_DIVISION_LABELS,
        DEFAULT_LFO_DIVISION,
    ),
    ParamSpec::in_module("Filter", "Filter Chaos", 0.0, 1.0, 0.0),
    ParamSpec::in_module("LFO→Osc", "Osc LFO Phase", -50.0, 50.0, 0.0),
    ParamSpec::in_module("Pitch", "Pitch Start Time", 0.0, MAX_STAGE_MS, 30.0),
    ParamSpec::in_module("Pitch", "Pitch Start Semitones", -48.0, 48.0, 0.0).stepped(),
    ParamSpec::in_module("Pitch", "Pitch End Time", 0.0, MAX_STAGE_MS, 200.0),
    ParamSpec::in_module("Pitch", "Pitch End Semitones", -48.0, 48.0, 0.0).stepped(),
    ParamSpec::in_module("Filter", "Drive", 0.0, 100.0, 0.0),
];

// The choices' words, the ones the panel shows (`ui/triadic_synth_ui.rs`, `lfo_pane.rs`: its
// pills and Target menus), one per value; `plugin_tests` keeps their lengths those of the
// enums they name.

/// Mod type: none, frequency, amplitude or ring modulation.
pub(crate) const MOD_TYPE_LABELS: [&str; 4] = ["Off", "FM", "AM", "RM"];
/// Filter Type's values 0..=10; the filter pills cycle off, once, twice.
pub(crate) const FILTER_TYPE_LABELS: [&str; 11] = [
    "Off", "LP", "HP", "BP", "C1", "C1 x2", "C2", "C2 x2", "LP x2", "HP x2", "BP x2",
];
/// `VoiceMode`'s variants in order.
pub(crate) const VOICE_MODE_LABELS: [&str; 3] = ["Poly", "Mono", "Legato"];
/// `lfo::LfoShape::OSC_ROW`'s shapes in order.
pub(crate) const LFO_SHAPE_LABELS: [&str; 4] = ["TRI", "SAW", "SQR", "RND"];
/// `lfo::OscTarget::MOD_ROW` (Osc 1 and 2) and `UNISON_ROW` (Osc 3).
pub(crate) const MOD_ROW_TARGET_LABELS: [&str; 6] =
    ["None", "Chaos", "Level", "Pan", "Fine", "Mod amt"];
pub(crate) const UNISON_ROW_TARGET_LABELS: [&str; 7] =
    ["None", "Chaos", "Level", "Pan", "Fine", "Detune", "Width"];

/// The SVF's quality at Filter Resonance `resonance` (0..100): 0.5 to 8.
pub(crate) fn filter_q(resonance: f64) -> f64 {
    0.5 + (resonance / 100.0) * (8.0 - 0.5)
}

/// The Filter Mix param (percent) as a wet share, 0..1.
pub(crate) fn filter_mix_fraction(value: f64) -> f64 {
    (value / 100.0).clamp(0.0, 1.0)
}

/// A glide's length in frames at `sample_rate`; 0 (no glide) below
/// `MIN_GLIDE_MS` or for a non-finite value.
pub(crate) fn glide_frames(glide_ms: f64, sample_rate: f64) -> u32 {
    if glide_ms.is_nan() || glide_ms < MIN_GLIDE_MS {
        return 0;
    }
    (glide_ms.min(MAX_GLIDE_MS) / 1000.0 * sample_rate).round() as u32
}

/// The Voices param's value as a voice count, 1..=`MAX_VOICES`.
pub(crate) fn voice_limit(value: f64) -> usize {
    (value.round() as i64).clamp(1, MAX_VOICES as i64) as usize
}
