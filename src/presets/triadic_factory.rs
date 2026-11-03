//! The Triadic Synth's factory presets: each one's parameter set, by
//! parameter name, written as a `.triadic` preset file into
//! `assets/presets/triadic_synth/` (every parameter explicit: the plugin's
//! own defaults, then the preset's settings over them), and a check that
//! every committed preset renders a short phrase at a sane level through
//! the real `.clap`.
//!
//! Bram owns the presets and tunes them by ear: the generator only adds
//! new ones and missing params. It writes a preset only when its file
//! doesn't exist yet (an existing one is "kept"), never deletes, and never
//! touches a file that isn't in this list.
//!
//! `SLIMPHONIC_PRESETS_OUT=assets/presets/triadic_synth cargo test
//! write_triadic_factory_presets -- --ignored --nocapture`
//!
//! After the synth gains a parameter, the migration adds it (at the
//! synth's default, every other value and the key order kept) to every
//! preset file in the folder, Bram's own included:
//!
//! `SLIMPHONIC_PRESETS_OUT=assets/presets/triadic_synth cargo test
//! add_missing_params_to_triadic_presets -- --ignored --nocapture`
//!
//! `SLIMPHONIC_PRESETS_WAV=<dir>` also writes each preset's phrase as a
//! WAV to listen to. The check below reads the files, not this list.

use std::path::{Path, PathBuf};

use chaos_osc::basic::BasicWave;
use chaos_osc::waveform::OscWave;
use chaos_osc::Kind;

use crate::effects::EffectControl;
use crate::instrument::{Instrument, TransportInfo};
use crate::presets::{self, PresetFile};

const ID: &str = crate::BUNDLED_TRIADIC_SYNTH_ID;
const RATE: u32 = 48_000;
const FRAMES: usize = 256;

/// The Waveform value that plays `wave` (its index in
/// `chaos_osc::waveform::WAVEFORMS`, never a number written here).
const fn wave(wave: OscWave) -> f32 {
    wave.index() as f32
}
const SINE: f32 = wave(OscWave::Basic(BasicWave::Sine));
const TRIANGLE: f32 = wave(OscWave::Basic(BasicWave::Triangle));
const BLOCK: f32 = wave(OscWave::Basic(BasicWave::Block));
const SAW: f32 = wave(OscWave::Basic(BasicWave::Saw));
const SAW_BLOCK: f32 = wave(OscWave::Basic(BasicWave::SawBlock));
const NOISE: f32 = wave(OscWave::Basic(BasicWave::Noise));
const ROSSLER: f32 = wave(OscWave::Chaos(Kind::Rossler));
const DUFFING: f32 = wave(OscWave::Chaos(Kind::Duffing));
const HENON: f32 = wave(OscWave::Chaos(Kind::Henon));
// Lorenz and Logistic left the waveform list: the presets that used them
// are voiced on Rössler and Hénon, the same family of generator.

// Filter Type and Mod Type values (`params.rs`).
const LP: f32 = 1.0;
const BP: f32 = 3.0;
const C1: f32 = 4.0;
const C1_TWICE: f32 = 5.0;
const C2: f32 = 6.0;
const C2_TWICE: f32 = 7.0;
const FM: f32 = 1.0;
// LFO -> Osc Shape and Target values (`lfo.rs`'s `LfoShape::ALL`,
// `OscTarget::MOD_ROW` and `UNISON_ROW`).
const LFO_SINE: f32 = 0.0;
const LFO_TRIANGLE: f32 = 1.0;
const LFO_SMOOTH_NOISE: f32 = 5.0;
const TO_CHAOS: f32 = 1.0;
const TO_PAN: f32 = 3.0;
const TO_DETUNE: f32 = 5.0;
const TO_WIDTH: f32 = 6.0;
// Voice Mode values (`params.rs`'s `VoiceMode`).
const MONO: f32 = 1.0;
const LEGATO: f32 = 2.0;

struct Preset {
    name: &'static str,
    category: &'static str,
    comment: &'static str,
    /// Settings over the plugin's defaults.
    set: &'static [(&'static str, f32)],
}

const PRESETS: &[Preset] = &[
    Preset {
        name: "Init",
        category: "Template",
        comment: "The plugin's defaults: one saw, the filter off.",
        set: &[],
    },
    Preset {
        name: "Warm Pad",
        category: "Pad",
        comment: "A saw and a five-voice Osc 3 stack under a slow low-pass that opens as \
                  the note swells. Play chords; the mod wheel does nothing here.",
        set: &[
            ("Osc 1 Waveform", SAW),
            ("Osc 1 Level", 0.2),
            ("Osc 1 Fine", -6.0),
            ("Osc 1 Pan", -0.3),
            ("Osc 2 Waveform", TRIANGLE),
            ("Osc 2 Level", 0.15),
            ("Osc 2 Coarse", -12.0),
            ("Osc 2 Pan", 0.3),
            ("Osc 3 Waveform", SAW),
            ("Osc 3 Level", 0.25),
            ("Osc 3 Unison Voices", 5.0),
            ("Osc 3 Unison Detune", 22.0),
            ("Osc 3 Unison Width", 80.0),
            ("Attack", 600.0),
            ("Decay", 1500.0),
            ("Sustain", 0.8),
            ("Release", 1400.0),
            ("Filter Type", LP),
            ("Filter Cutoff", 1600.0),
            ("Filter Resonance", 15.0),
            ("Filter Keytrack", 30.0),
            ("Filter Fade In Time", 1200.0),
            ("Filter Fade In Semitones", -18.0),
            ("Filter Fade Out Time", 1400.0),
            ("Filter Fade Out Semitones", -12.0),
            ("LFO Rate", 0.3),
            ("LFO Filter Depth", 8.0),
        ],
    },
    Preset {
        name: "Saw Lead",
        category: "Lead",
        comment: "Two saws a few cents apart and a block an octave down, one voice at a \
                  time, a resonant low-pass and a light vibrato.",
        set: &[
            ("Osc 1 Waveform", SAW),
            ("Osc 1 Level", 0.45),
            ("Osc 1 Fine", -5.0),
            ("Osc 2 Waveform", SAW),
            ("Osc 2 Level", 0.45),
            ("Osc 2 Fine", 5.0),
            ("Osc 3 Waveform", BLOCK),
            ("Osc 3 Level", 0.22),
            ("Osc 3 Coarse", -12.0),
            ("Attack", 4.0),
            ("Decay", 400.0),
            ("Sustain", 0.8),
            ("Release", 150.0),
            ("Filter Type", LP),
            ("Filter Cutoff", 3200.0),
            ("Filter Resonance", 25.0),
            ("Filter Keytrack", 50.0),
            ("Filter Fade In Time", 120.0),
            ("Filter Fade In Semitones", 12.0),
            ("LFO Rate", 5.5),
            ("LFO Pitch Depth", 12.0),
            ("Voices", 1.0),
        ],
    },
    Preset {
        name: "Sub Bass",
        category: "Bass",
        comment: "A sine an octave down with a little triangle for definition on small \
                  speakers. Legato: one voice, notes played over a held one slide there in \
                  70 ms; a detached note starts on its pitch.",
        set: &[
            ("Osc 1 Waveform", SINE),
            ("Osc 1 Level", 0.62),
            ("Osc 1 Coarse", -12.0),
            ("Osc 2 Waveform", TRIANGLE),
            ("Osc 2 Level", 0.1),
            ("Osc 2 Coarse", -12.0),
            ("Attack", 3.0),
            ("Decay", 200.0),
            ("Sustain", 0.9),
            ("Release", 80.0),
            ("Filter Type", LP),
            ("Filter Cutoff", 700.0),
            ("Voice Mode", LEGATO),
            ("Glide", 70.0),
        ],
    },
    Preset {
        name: "Bright Pluck",
        category: "Pluck",
        comment: "A saw and a three-voice stack; the low-pass starts three octaves up and \
                  closes over 350 ms while the note dies away.",
        set: &[
            ("Osc 1 Waveform", SAW),
            ("Osc 1 Level", 0.42),
            ("Osc 3 Waveform", SAW),
            ("Osc 3 Level", 0.42),
            ("Osc 3 Unison Voices", 3.0),
            ("Osc 3 Unison Detune", 12.0),
            ("Osc 3 Unison Width", 60.0),
            ("Attack", 1.0),
            ("Decay", 700.0),
            ("Decay Tension", -0.4),
            ("Sustain", 0.0),
            ("Release", 300.0),
            ("Filter Type", LP),
            ("Filter Cutoff", 450.0),
            ("Filter Resonance", 20.0),
            ("Filter Keytrack", 60.0),
            ("Filter Fade In Time", 350.0),
            ("Filter Fade In Semitones", 36.0),
        ],
    },
    Preset {
        name: "FM Bell",
        category: "Keys",
        comment: "Osc 1, silent, frequency-modulates a sine at a 7:2 ratio; the low-pass \
                  starts open and darkens as the bell rings out.",
        set: &[
            ("Osc 1 Waveform", SINE),
            ("Osc 1 Level", 0.0),
            // 3.5 times the note: 21.69 semitones.
            ("Osc 1 Coarse", 22.0),
            ("Osc 1 Fine", -31.0),
            ("Osc 2 Waveform", SINE),
            ("Osc 2 Level", 0.4),
            ("Osc 3 Waveform", SINE),
            ("Osc 3 Level", 0.1),
            ("Osc 3 Coarse", 12.0),
            ("Osc 3 Fine", 3.0),
            ("Mod Osc 1 -> Osc 2 Type", FM),
            ("Mod Osc 1 -> Osc 2 Amount", 0.18),
            ("Attack", 1.0),
            ("Decay", 2500.0),
            ("Decay Tension", -0.5),
            ("Sustain", 0.0),
            ("Release", 1800.0),
            ("Filter Type", LP),
            ("Filter Cutoff", 2500.0),
            ("Filter Keytrack", 100.0),
            ("Filter Fade In Time", 1500.0),
            ("Filter Fade In Semitones", 30.0),
        ],
    },
    Preset {
        name: "Skewed Triangle Bass",
        category: "Bass",
        comment: "A triangle skewed most of the way to a saw (Skew 70 %), an octave down, \
                  with a short filter blip on each note. One voice.",
        set: &[
            ("Osc 1 Waveform", TRIANGLE),
            ("Osc 1 Level", 0.76),
            ("Osc 1 Coarse", -12.0),
            ("Osc 1 Freedom", 0.7),
            ("Osc 2 Waveform", SINE),
            ("Osc 2 Level", 0.25),
            ("Osc 2 Coarse", -12.0),
            ("Attack", 2.0),
            ("Decay", 400.0),
            ("Sustain", 0.6),
            ("Release", 100.0),
            ("Filter Type", LP),
            ("Filter Cutoff", 1100.0),
            ("Filter Resonance", 30.0),
            ("Filter Keytrack", 40.0),
            ("Filter Fade In Time", 180.0),
            ("Filter Fade In Semitones", 24.0),
            ("Voices", 1.0),
        ],
    },
    Preset {
        name: "Pulse Keys",
        category: "Keys",
        comment: "Blocks skewed into narrow pulses: Osc 1 at Skew 55 %, Osc 3 a detuned \
                  three-voice stack at 75 %, whose beating moves like pulse-width modulation.",
        set: &[
            ("Osc 1 Waveform", BLOCK),
            ("Osc 1 Level", 0.22),
            ("Osc 1 Freedom", 0.55),
            ("Osc 3 Waveform", BLOCK),
            ("Osc 3 Level", 0.22),
            ("Osc 3 Freedom", 0.75),
            ("Osc 3 Unison Voices", 3.0),
            ("Osc 3 Unison Detune", 10.0),
            ("Osc 3 Unison Width", 70.0),
            ("Attack", 4.0),
            ("Decay", 900.0),
            ("Sustain", 0.5),
            ("Release", 300.0),
            ("Filter Type", LP),
            ("Filter Cutoff", 2600.0),
            ("Filter Resonance", 10.0),
            ("Filter Keytrack", 50.0),
        ],
    },
    Preset {
        name: "Rössler Pad",
        category: "Pad",
        comment: "The Rössler generator at Freedom 20 %: tuned, with a slowly shifting \
                  edge, X left and Y right; a soft saw stack beneath.",
        set: &[
            ("Osc 1 Waveform", ROSSLER),
            ("Osc 1 Level", 0.35),
            ("Osc 1 Freedom", 0.2),
            ("Osc 3 Waveform", SAW),
            ("Osc 3 Level", 0.1),
            ("Osc 3 Coarse", -12.0),
            ("Osc 3 Unison Voices", 3.0),
            ("Osc 3 Unison Detune", 15.0),
            ("Attack", 700.0),
            ("Decay", 1500.0),
            ("Sustain", 0.85),
            ("Release", 1500.0),
            ("Filter Type", LP),
            ("Filter Cutoff", 2800.0),
            ("Filter Keytrack", 30.0),
            ("LFO Rate", 0.2),
            ("LFO Filter Depth", 10.0),
        ],
    },
    Preset {
        name: "Duffing Bass",
        category: "Bass",
        comment: "The Duffing oscillator driven at the note (Freedom 35 %): a gritty, \
                  slightly unstable bass, with a sine under it to hold the root. \
                  One voice.",
        set: &[
            ("Osc 1 Waveform", DUFFING),
            ("Osc 1 Level", 0.57),
            ("Osc 1 Coarse", -12.0),
            ("Osc 1 Freedom", 0.35),
            ("Osc 3 Waveform", SINE),
            ("Osc 3 Level", 0.3),
            ("Osc 3 Coarse", -12.0),
            ("Attack", 2.0),
            ("Decay", 350.0),
            ("Sustain", 0.75),
            ("Release", 90.0),
            ("Filter Type", LP),
            ("Filter Cutoff", 900.0),
            ("Filter Resonance", 20.0),
            ("Filter Keytrack", 30.0),
            ("Filter Fade In Time", 120.0),
            ("Filter Fade In Semitones", 24.0),
            ("Voices", 1.0),
        ],
    },
    Preset {
        name: "Tamed Hénon",
        category: "Texture",
        comment: "The Hénon map well freed (Freedom 60 %) with a second one an octave \
                  up, through C2 twice: the hollow, odd-harmonic comb keeps a pitch in the \
                  chatter. Filter Mix 85 % lets some of the raw maps through.",
        set: &[
            ("Osc 1 Waveform", HENON),
            ("Osc 1 Level", 1.0),
            ("Osc 1 Freedom", 0.6),
            ("Osc 2 Waveform", HENON),
            ("Osc 2 Level", 0.34),
            ("Osc 2 Coarse", 12.0),
            ("Osc 2 Freedom", 0.4),
            ("Attack", 250.0),
            ("Decay", 1000.0),
            ("Sustain", 0.8),
            ("Release", 1500.0),
            ("Filter Type", C2_TWICE),
            ("Filter Resonance", 60.0),
            ("Filter Mix", 85.0),
            ("Filter Cutoff", 5000.0),
            ("Filter Keytrack", 30.0),
            ("LFO Rate", 0.25),
            ("LFO Amp Depth", 15.0),
        ],
    },
    Preset {
        name: "Cleaned Chaos",
        category: "Texture",
        comment: "Two Hénon maps well freed (Freedom 80 %), mostly noise on \
                  their own, run through C1 twice at Resonance 55: a pitched, breathing tone \
                  out of chaos.",
        set: &[
            ("Osc 1 Waveform", HENON),
            ("Osc 1 Level", 1.0),
            ("Osc 1 Freedom", 0.8),
            ("Osc 2 Waveform", HENON),
            ("Osc 2 Level", 0.6),
            ("Osc 2 Freedom", 0.8),
            ("Attack", 80.0),
            ("Decay", 800.0),
            ("Sustain", 0.85),
            ("Release", 600.0),
            ("Filter Type", C1_TWICE),
            ("Filter Resonance", 55.0),
            ("Filter Mix", 100.0),
            ("Filter Cutoff", 4500.0),
            ("Filter Keytrack", 40.0),
        ],
    },
    Preset {
        name: "Chaos FM Lead",
        category: "Lead",
        comment: "A silent sine frequency-modulates the Rössler generator (Freedom 10 %): \
                  FM into a chaos generator keeps the note's pitch and roughens its tone. \
                  A saw an octave down for body; one voice, vibrato.",
        set: &[
            ("Osc 1 Waveform", SINE),
            ("Osc 1 Level", 0.0),
            ("Osc 2 Waveform", ROSSLER),
            ("Osc 2 Level", 0.68),
            ("Osc 2 Freedom", 0.1),
            ("Osc 3 Waveform", SAW),
            ("Osc 3 Level", 0.2),
            ("Osc 3 Coarse", -12.0),
            ("Mod Osc 1 -> Osc 2 Type", FM),
            ("Mod Osc 1 -> Osc 2 Amount", 0.3),
            ("Attack", 6.0),
            ("Decay", 400.0),
            ("Sustain", 0.85),
            ("Release", 180.0),
            ("Filter Type", LP),
            ("Filter Cutoff", 4000.0),
            ("Filter Resonance", 20.0),
            ("Filter Keytrack", 40.0),
            ("LFO Rate", 5.0),
            ("LFO Pitch Depth", 15.0),
            ("Voices", 1.0),
        ],
    },
    Preset {
        name: "Wind",
        category: "SFX",
        comment: "Pink and brown noise through a resonant band-pass that follows the key: \
                  it rises as the gust builds and falls away on release, with a slow sway.",
        set: &[
            ("Osc 1 Waveform", NOISE),
            ("Osc 1 Level", 0.155),
            ("Osc 1 Freedom", 0.5),
            ("Osc 1 Pan", -0.4),
            ("Osc 2 Waveform", NOISE),
            ("Osc 2 Level", 0.155),
            ("Osc 2 Freedom", 1.0),
            ("Osc 2 Pan", 0.4),
            ("Attack", 1200.0),
            ("Decay", 2000.0),
            ("Sustain", 0.8),
            ("Release", 2500.0),
            ("Filter Type", BP),
            ("Filter Cutoff", 700.0),
            ("Filter Resonance", 60.0),
            ("Filter Keytrack", 100.0),
            ("Filter Fade In Time", 1500.0),
            ("Filter Fade In Semitones", -24.0),
            ("Filter Fade Out Time", 2500.0),
            ("Filter Fade Out Semitones", -12.0),
            ("LFO Rate", 0.15),
            ("LFO Filter Depth", 35.0),
        ],
    },
    Preset {
        name: "Comb String",
        category: "Pluck",
        comment: "A saw rung through the C1 comb at Resonance 75; Fade In -48 starts each \
                  note dry, so it has a crisp attack while the comb builds into a string.",
        set: &[
            ("Osc 1 Waveform", SAW),
            ("Osc 1 Level", 0.69),
            ("Attack", 1.0),
            ("Decay", 1400.0),
            ("Decay Tension", -0.3),
            ("Sustain", 0.0),
            ("Release", 500.0),
            ("Filter Type", C1),
            ("Filter Resonance", 75.0),
            ("Filter Mix", 100.0),
            ("Filter Cutoff", 5000.0),
            ("Filter Keytrack", 50.0),
            ("Filter Fade In Time", 150.0),
            ("Filter Fade In Semitones", -48.0),
        ],
    },
    Preset {
        name: "Hollow Reed",
        category: "Wind",
        comment: "A saw through the C2 comb (odd harmonics only), clarinet-like, a soft \
                  low-pass after it and a gentle vibrato.",
        set: &[
            ("Osc 1 Waveform", SAW),
            ("Osc 1 Level", 0.51),
            ("Attack", 40.0),
            ("Decay", 300.0),
            ("Sustain", 0.9),
            ("Release", 120.0),
            ("Filter Type", C2),
            ("Filter Resonance", 55.0),
            ("Filter Mix", 90.0),
            ("Filter Cutoff", 2500.0),
            ("Filter Keytrack", 60.0),
            ("LFO Rate", 5.0),
            ("LFO Pitch Depth", 10.0),
        ],
    },
    Preset {
        name: "Organic Piano",
        category: "Keys",
        comment: "A lightly skewed triangle with a two-voice saw stack for the strings' \
                  beating, roughened by the Rössler generator at Freedom 8 % through a little \
                  FM; the hammer is a low-pass that starts two and a half octaves up and \
                  settles in 300 ms, and the note dies away without sustain.",
        set: &[
            ("Osc 1 Waveform", ROSSLER),
            ("Osc 1 Level", 0.04),
            ("Osc 1 Freedom", 0.08),
            ("Osc 2 Waveform", TRIANGLE),
            ("Osc 2 Level", 0.42),
            ("Osc 2 Freedom", 0.25),
            ("Osc 3 Waveform", SAW),
            ("Osc 3 Level", 0.13),
            ("Osc 3 Unison Voices", 2.0),
            ("Osc 3 Unison Detune", 6.0),
            ("Osc 3 Unison Width", 40.0),
            ("Mod Osc 1 -> Osc 2 Type", FM),
            ("Mod Osc 1 -> Osc 2 Amount", 0.04),
            ("Attack", 1.0),
            ("Decay", 2600.0),
            ("Decay Tension", -0.55),
            ("Sustain", 0.0),
            ("Release", 380.0),
            ("Filter Type", LP),
            ("Filter Cutoff", 1500.0),
            ("Filter Resonance", 8.0),
            ("Filter Keytrack", 70.0),
            ("Filter Fade In Time", 300.0),
            ("Filter Fade In Semitones", 30.0),
        ],
    },
    Preset {
        name: "Wooden Cello",
        category: "Strings",
        comment: "A saw skewed toward a pulse and a block an octave down, bowed: the attack \
                  takes 140 ms, the C1 comb at a low Resonance gives the wooden body, a dark \
                  low-pass and a Duffing generator at Freedom 5 % for the bow's grit, and a \
                  slow, narrow vibrato.",
        set: &[
            ("Osc 1 Waveform", SAW),
            ("Osc 1 Level", 0.4),
            ("Osc 1 Freedom", 0.2),
            ("Osc 2 Waveform", DUFFING),
            ("Osc 2 Level", 0.06),
            ("Osc 2 Freedom", 0.05),
            ("Osc 3 Waveform", BLOCK),
            ("Osc 3 Level", 0.15),
            ("Osc 3 Coarse", -12.0),
            ("Attack", 140.0),
            ("Attack Tension", -0.3),
            ("Decay", 600.0),
            ("Sustain", 0.85),
            ("Release", 320.0),
            ("Filter Type", C1),
            ("Filter Resonance", 30.0),
            ("Filter Mix", 60.0),
            ("Filter Cutoff", 1300.0),
            ("Filter Keytrack", 45.0),
            ("Filter Fade In Time", 180.0),
            ("Filter Fade In Semitones", -24.0),
            ("LFO Rate", 4.8),
            ("LFO Pitch Depth", 9.0),
        ],
    },
    Preset {
        name: "Clear Clarinet",
        category: "Wind",
        comment: "A block wave (odd harmonics) through the C2 comb, which keeps the odd \
                  harmonics clean, with pink noise for breath that the comb tunes to the \
                  note; a gentle vibrato. Legato: one voice, slurred notes slide in 25 ms.",
        set: &[
            ("Osc 1 Waveform", BLOCK),
            ("Osc 1 Level", 0.37),
            ("Osc 2 Waveform", NOISE),
            ("Osc 2 Level", 0.053),
            ("Osc 2 Freedom", 0.5),
            ("Osc 3 Waveform", SINE),
            ("Osc 3 Level", 0.18),
            ("Attack", 35.0),
            ("Decay", 300.0),
            ("Sustain", 0.9),
            ("Release", 90.0),
            ("Filter Type", C2),
            ("Filter Resonance", 40.0),
            ("Filter Mix", 70.0),
            ("Filter Cutoff", 3200.0),
            ("Filter Keytrack", 50.0),
            ("LFO Rate", 4.6),
            ("LFO Pitch Depth", 6.0),
            ("Voice Mode", LEGATO),
            ("Glide", 25.0),
        ],
    },
    Preset {
        name: "Theremin",
        category: "Lead",
        comment: "Nearly a sine, a soft octave above it, one voice that always glides \
                  (Mono, 180 ms) with a wide, quick vibrato: play it slowly, and slide.",
        set: &[
            ("Osc 1 Waveform", SINE),
            ("Osc 1 Level", 0.6),
            ("Osc 3 Waveform", TRIANGLE),
            ("Osc 3 Level", 0.06),
            ("Osc 3 Coarse", 12.0),
            ("Attack", 90.0),
            ("Decay", 300.0),
            ("Sustain", 1.0),
            ("Release", 450.0),
            ("LFO Rate", 5.6),
            ("LFO Pitch Depth", 28.0),
            ("Voice Mode", MONO),
            ("Glide", 180.0),
        ],
    },
    Preset {
        name: "Spooky Strings",
        category: "Pad",
        comment: "A seven-voice saw stack wide apart and a skewed triangle a fifth up, the \
                  Rössler generator at Freedom 12 % whispering underneath; the low-pass \
                  opens from two octaves down over two seconds, and a slow LFO sways the \
                  filter and the level.",
        set: &[
            ("Osc 1 Waveform", ROSSLER),
            ("Osc 1 Level", 0.1),
            ("Osc 1 Freedom", 0.12),
            ("Osc 2 Waveform", TRIANGLE),
            ("Osc 2 Level", 0.12),
            ("Osc 2 Coarse", 7.0),
            ("Osc 2 Fine", -14.0),
            ("Osc 2 Freedom", 0.4),
            ("Osc 3 Waveform", SAW),
            ("Osc 3 Level", 0.3),
            ("Osc 3 Unison Voices", 7.0),
            ("Osc 3 Unison Detune", 38.0),
            ("Osc 3 Unison Width", 100.0),
            ("Attack", 1600.0),
            ("Decay", 2000.0),
            ("Sustain", 0.85),
            ("Release", 2600.0),
            ("Filter Type", LP),
            ("Filter Cutoff", 1500.0),
            ("Filter Resonance", 30.0),
            ("Filter Keytrack", 30.0),
            ("Filter Fade In Time", 2000.0),
            ("Filter Fade In Semitones", -24.0),
            ("Filter Fade Out Time", 2600.0),
            ("Filter Fade Out Semitones", -18.0),
            ("LFO Rate", 0.13),
            ("LFO Filter Depth", 22.0),
            ("LFO Amp Depth", 12.0),
        ],
    },
    Preset {
        name: "808 Glide",
        category: "Bass",
        comment: "A sine an octave down with a skewed triangle under it for a \
                  saturated body, a thump at the start from a low-pass that closes from \
                  two octaves up in 70 ms, and a long decay. Legato, 90 ms: play a note \
                  over a held one and it slides there; the synth has no pitch envelope, \
                  so a drop is played as a slide.",
        set: &[
            ("Osc 1 Waveform", SINE),
            ("Osc 1 Level", 0.78),
            ("Osc 1 Coarse", -12.0),
            ("Osc 2 Waveform", TRIANGLE),
            ("Osc 2 Level", 0.135),
            ("Osc 2 Coarse", -12.0),
            ("Osc 2 Freedom", 0.45),
            ("Mod Osc 1 -> Osc 2 Type", FM),
            ("Mod Osc 1 -> Osc 2 Amount", 0.08),
            ("Attack", 1.0),
            ("Decay", 1800.0),
            ("Decay Tension", -0.4),
            ("Sustain", 0.35),
            ("Release", 250.0),
            ("Filter Type", LP),
            ("Filter Cutoff", 380.0),
            ("Filter Keytrack", 50.0),
            ("Filter Fade In Time", 70.0),
            ("Filter Fade In Semitones", 24.0),
            ("Voice Mode", LEGATO),
            ("Glide", 90.0),
        ],
    },
    Preset {
        name: "Poly Strings",
        category: "Pad",
        comment: "The eighties polysynth string pad: a seven-voice saw stack with two \
                  saws around it, a soft low-pass, a little Chaos on every saw and in the \
                  filter, and a slow LFO breathing in the stack's Detune, each voice on \
                  its own (Jitter). Play wide chords.",
        set: &[
            ("Osc 1 Waveform", SAW),
            ("Osc 1 Level", 0.15),
            ("Osc 1 Fine", -4.0),
            ("Osc 1 Pan", -0.4),
            ("Osc 1 Freedom", 0.3),
            ("Osc 2 Waveform", SAW),
            ("Osc 2 Level", 0.12),
            ("Osc 2 Coarse", -12.0),
            ("Osc 2 Fine", 4.0),
            ("Osc 2 Pan", 0.4),
            ("Osc 2 Freedom", 0.3),
            ("Osc 3 Waveform", SAW),
            ("Osc 3 Level", 0.3),
            ("Osc 3 Freedom", 0.3),
            ("Osc 3 Unison Voices", 7.0),
            ("Osc 3 Unison Detune", 18.0),
            ("Osc 3 Unison Width", 90.0),
            ("Attack", 450.0),
            ("Decay", 2000.0),
            ("Sustain", 0.85),
            ("Release", 1600.0),
            ("Filter Type", LP),
            ("Filter Cutoff", 2400.0),
            ("Filter Resonance", 10.0),
            ("Filter Keytrack", 40.0),
            ("Filter Chaos", 0.2),
            ("Filter Fade In Time", 700.0),
            ("Filter Fade In Semitones", -10.0),
            ("Osc LFO Shape", LFO_TRIANGLE),
            ("Osc LFO Rate", 0.25),
            ("Osc LFO Retrig", 0.0),
            ("Osc LFO Jitter", 0.5),
            ("Osc 3 LFO Target", TO_DETUNE),
            ("Osc 3 LFO Depth", 25.0),
        ],
    },
    Preset {
        name: "Brass Swell",
        category: "Pad",
        comment: "The big analog brass pad: two saws far apart, a Saw-Block between them \
                  and a saw stack an octave down, all with plenty of Chaos, a resonant \
                  low-pass that swells open with the note and a slow vibrato.",
        set: &[
            ("Osc 1 Waveform", SAW),
            ("Osc 1 Level", 0.28),
            ("Osc 1 Fine", -7.0),
            ("Osc 1 Pan", -0.3),
            ("Osc 1 Freedom", 0.45),
            ("Osc 2 Waveform", SAW_BLOCK),
            ("Osc 2 Level", 0.22),
            ("Osc 2 Fine", 7.0),
            ("Osc 2 Pan", 0.3),
            ("Osc 2 Freedom", 0.45),
            ("Osc 3 Waveform", SAW),
            ("Osc 3 Level", 0.2),
            ("Osc 3 Coarse", -12.0),
            ("Osc 3 Freedom", 0.3),
            ("Osc 3 Unison Voices", 3.0),
            ("Osc 3 Unison Detune", 12.0),
            ("Osc 3 Unison Width", 60.0),
            ("Attack", 350.0),
            ("Decay", 1800.0),
            ("Sustain", 0.9),
            ("Release", 900.0),
            ("Filter Type", LP),
            ("Filter Cutoff", 1800.0),
            ("Filter Resonance", 22.0),
            ("Filter Keytrack", 45.0),
            ("Filter Chaos", 0.4),
            ("Filter Fade In Time", 900.0),
            ("Filter Fade In Semitones", -24.0),
            ("Filter Fade Out Time", 1000.0),
            ("Filter Fade Out Semitones", -10.0),
            ("LFO Rate", 4.5),
            ("LFO Pitch Depth", 3.0),
        ],
    },
    Preset {
        name: "Pulse Pad",
        category: "Pad",
        comment: "Two blocks a few cents apart, left and right, over a triangle an \
                  octave down; the LFO pushes their Chaos (width and tilt) in opposite \
                  directions, so the pair never sits still, the old pulse-width pad's \
                  motion. A gentle low-pass.",
        set: &[
            ("Osc 1 Waveform", BLOCK),
            ("Osc 1 Level", 0.3),
            ("Osc 1 Pan", -0.45),
            ("Osc 1 Freedom", 0.5),
            ("Osc 2 Waveform", BLOCK),
            ("Osc 2 Level", 0.3),
            ("Osc 2 Fine", 5.0),
            ("Osc 2 Pan", 0.45),
            ("Osc 2 Freedom", 0.5),
            ("Osc 3 Waveform", TRIANGLE),
            ("Osc 3 Level", 0.18),
            ("Osc 3 Coarse", -12.0),
            ("Attack", 300.0),
            ("Decay", 1500.0),
            ("Sustain", 0.85),
            ("Release", 1200.0),
            ("Filter Type", LP),
            ("Filter Cutoff", 2000.0),
            ("Filter Resonance", 12.0),
            ("Filter Keytrack", 40.0),
            ("Filter Chaos", 0.2),
            ("Osc LFO Shape", LFO_SINE),
            ("Osc LFO Rate", 0.6),
            ("Osc LFO Retrig", 0.0),
            ("Osc LFO Jitter", 0.35),
            ("Osc 1 LFO Target", TO_CHAOS),
            ("Osc 1 LFO Depth", 50.0),
            ("Osc 2 LFO Target", TO_CHAOS),
            ("Osc 2 LFO Depth", -50.0),
        ],
    },
    Preset {
        name: "String Ensemble",
        category: "Pad",
        comment: "The string machine: a bright five-voice saw stack with a saw an octave \
                  above, little filter, a quick swell, and the LFO opening and closing the \
                  stack's stereo Width, every voice at its own pace (Jitter), for the \
                  ensemble chorus.",
        set: &[
            ("Osc 1 Waveform", SAW),
            ("Osc 1 Level", 0.1),
            ("Osc 1 Coarse", 12.0),
            ("Osc 1 Freedom", 0.15),
            ("Osc 2 Level", 0.0),
            ("Osc 3 Waveform", SAW),
            ("Osc 3 Level", 0.35),
            ("Osc 3 Freedom", 0.15),
            ("Osc 3 Unison Voices", 5.0),
            ("Osc 3 Unison Detune", 10.0),
            ("Osc 3 Unison Width", 50.0),
            ("Attack", 250.0),
            ("Decay", 1200.0),
            ("Sustain", 0.9),
            ("Release", 900.0),
            ("Filter Type", LP),
            ("Filter Cutoff", 4200.0),
            ("Filter Resonance", 0.0),
            ("Filter Keytrack", 30.0),
            ("Osc LFO Shape", LFO_SINE),
            ("Osc LFO Rate", 0.7),
            ("Osc LFO Retrig", 0.0),
            ("Osc LFO Jitter", 0.8),
            ("Osc 3 LFO Target", TO_WIDTH),
            ("Osc 3 LFO Depth", 50.0),
        ],
    },
    Preset {
        name: "Resonant Sweep",
        category: "Pad",
        comment: "The slow filter-sweep pad: two saws and a Saw-Block an octave down \
                  through a resonant low-pass with a lot of Filter Chaos, its cutoff \
                  swept by the slow LFO; the oscillators drift gently in the stereo field.",
        set: &[
            ("Osc 1 Waveform", SAW),
            ("Osc 1 Level", 0.28),
            ("Osc 1 Freedom", 0.35),
            ("Osc 2 Waveform", SAW),
            ("Osc 2 Level", 0.28),
            ("Osc 2 Fine", 9.0),
            ("Osc 2 Freedom", 0.35),
            ("Osc 3 Waveform", SAW_BLOCK),
            ("Osc 3 Level", 0.2),
            ("Osc 3 Coarse", -12.0),
            ("Osc 3 Freedom", 0.35),
            ("Attack", 800.0),
            ("Decay", 2500.0),
            ("Sustain", 0.85),
            ("Release", 2000.0),
            ("Filter Type", LP),
            ("Filter Cutoff", 900.0),
            ("Filter Resonance", 70.0),
            ("Filter Keytrack", 50.0),
            ("Filter Chaos", 0.7),
            ("LFO Rate", 0.12),
            ("LFO Filter Depth", 45.0),
            ("Osc LFO Shape", LFO_SMOOTH_NOISE),
            ("Osc LFO Rate", 0.4),
            ("Osc LFO Retrig", 0.0),
            ("Osc LFO Jitter", 0.5),
            ("Osc 1 LFO Target", TO_PAN),
            ("Osc 1 LFO Depth", 35.0),
            ("Osc 2 LFO Target", TO_PAN),
            ("Osc 2 LFO Depth", -35.0),
        ],
    },
];
/// The bundled Triadic Synth, loaded and activated, with its controls.
fn synth() -> (Box<dyn Instrument>, Vec<EffectControl>) {
    let path = Path::new(crate::BUNDLED_TRIADIC_SYNTH_PATH);
    let info = crate::clap_host::plugins_in_file(path)
        .expect("the bundled synth scans")
        .into_iter()
        .next()
        .expect("one plugin");
    crate::clap_host::instantiate_instrument(&info, RATE, FRAMES).expect("the synth loads")
}

fn factory_dir() -> PathBuf {
    presets::factory_preset_dir(ID).expect("assets/presets/triadic_synth")
}

/// `p` as a preset file: every control at the plugin's default, then the
/// preset's settings. A name the plugin doesn't have is a bug here.
fn preset_file(p: &Preset, controls: &[EffectControl]) -> PresetFile {
    let mut params: std::collections::HashMap<String, f32> = controls
        .iter()
        .map(|c| (c.name().to_string(), c.default()))
        .collect();
    for &(name, value) in p.set {
        let control = crate::effects::find_control(controls, name)
            .unwrap_or_else(|| panic!("{}: no param {name:?}", p.name));
        assert!(
            (control.min()..=control.max()).contains(&value),
            "{}: {name} = {value} outside {}..{}",
            p.name,
            control.min(),
            control.max()
        );
        params.insert(name.to_string(), value);
    }
    PresetFile::new(
        ID,
        "Slimphonic".to_string(),
        p.category.to_string(),
        p.comment.to_string(),
        params,
    )
}

/// Seconds: four notes one after another, then the four as a chord.
const NOTE_SECS: f64 = 0.5;
const NOTE_HOLD_SECS: f64 = 0.4;
const CHORD_AT_SECS: f64 = 2.0;
const CHORD_HOLD_SECS: f64 = 1.5;
const PHRASE_SECS: f64 = 5.5;
const KEYS: [u8; 4] = [48, 52, 55, 60];
const VELOCITY: u8 = 100;

/// The phrase on a synth set to `controls`' values: C3, E3, G3, C4 one at
/// a time, then together, interleaved stereo. One silent block first, so
/// every param (Voices among them) has reached the plugin before a note.
fn render_phrase(synth: &mut dyn Instrument) -> Vec<f32> {
    let transport = TransportInfo {
        tempo_bpm: 120.0,
        time_sig_num: 4,
        time_sig_den: 4,
        playing: true,
        ..Default::default()
    };
    let mut scratch = vec![0.0f32; FRAMES * 2];
    synth.render(&mut scratch, 2, RATE, 1.0, 1.0, &transport);
    let frame = |secs: f64| (secs * RATE as f64).round() as usize;
    let mut events: Vec<(usize, u8, bool)> = Vec::new();
    for (i, &key) in KEYS.iter().enumerate() {
        let start = i as f64 * NOTE_SECS;
        events.push((frame(start), key, true));
        events.push((frame(start + NOTE_HOLD_SECS), key, false));
        events.push((frame(CHORD_AT_SECS), key, true));
        events.push((frame(CHORD_AT_SECS + CHORD_HOLD_SECS), key, false));
    }
    events.sort_by_key(|&(at, _, on)| (at, on));
    let total = frame(PHRASE_SECS).div_ceil(FRAMES) * FRAMES;
    let mut out = vec![0.0f32; total * 2];
    for (b, chunk) in out.chunks_mut(FRAMES * 2).enumerate() {
        let first = b * FRAMES;
        for &(at, key, on) in events
            .iter()
            .filter(|e| (first..first + FRAMES).contains(&e.0))
        {
            let offset = (at - first) as u32;
            if on {
                synth.note_on_at(key, VELOCITY, 0, offset, false);
            } else {
                synth.note_off_at(key, 0, 0, offset, false);
            }
        }
        synth.render(chunk, 2, RATE, 1.0, 1.0, &transport);
    }
    out
}

/// A phrase's level: its sample peak, and its loudest 400 ms window's RMS
/// (both channels), in dBFS.
#[derive(Debug, Clone, Copy)]
struct Level {
    peak_db: f64,
    rms_db: f64,
}

fn db(x: f64) -> f64 {
    20.0 * x.max(1e-12).log10()
}

fn level(out: &[f32]) -> Level {
    let peak = out.iter().fold(0.0f32, |m, s| m.max(s.abs())) as f64;
    let window = (0.4 * RATE as f64) as usize * 2;
    let hop = FRAMES * 2;
    let mut loudest = 0.0f64;
    let mut start = 0;
    while start + window <= out.len() {
        let sum: f64 = out[start..start + window]
            .iter()
            .map(|&s| (s as f64) * (s as f64))
            .sum();
        loudest = loudest.max(sum / window as f64);
        start += hop;
    }
    Level {
        peak_db: db(peak),
        rms_db: db(loudest.sqrt()),
    }
}

/// A committed preset file, applied the way the app's Load applies one, on
/// a fresh synth; its phrase.
fn render_file(path: &Path) -> Vec<f32> {
    let file = presets::read_preset(path, ID).unwrap_or_else(|e| panic!("{path:?}: {e}"));
    let (mut synth, controls) = synth();
    presets::apply_preset(&file, &controls);
    render_phrase(synth.as_mut())
}

/// Every factory preset file, Init included.
fn factory_files() -> Vec<PathBuf> {
    preset_files_in(&factory_dir())
}

/// Every preset file in `dir`, sorted.
fn preset_files_in(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .expect("the factory folder reads")
        .flatten()
        .map(|e| e.path())
        .filter(|p| presets::is_preset_file(ID, p))
        .collect();
    files.sort();
    files
}

/// Writes each preset in `PRESETS` whose file is not in `dir` yet; an
/// existing file is the user's and is left alone. Returns the names written.
fn write_missing_presets(dir: &Path, wav_dir: Option<&Path>) -> Vec<String> {
    let ext = presets::preset_extension(ID);
    let mut written = Vec::new();
    for p in PRESETS {
        let path = dir.join(format!("{}.{ext}", p.name));
        if path.exists() {
            println!("[preset] kept {}", p.name);
            continue;
        }
        let (mut synth, controls) = synth();
        let file = preset_file(p, &controls);
        presets::apply_preset(&file, &controls);
        let out = render_phrase(synth.as_mut());
        let l = level(&out);
        println!(
            "[preset] {:<22} peak {:6.1} dBFS, loudest 400 ms {:6.1} dBFS",
            p.name, l.peak_db, l.rms_db
        );
        // The app's own Save writes the same way.
        presets::save_preset(&path, &file).unwrap();
        if let Some(wav_dir) = wav_dir {
            std::fs::create_dir_all(wav_dir).unwrap();
            let wav = wav_dir.join(format!("{}.wav", p.name));
            wav_writer::write_wav_f32(&wav, 2, RATE, &out).unwrap();
        }
        written.push(p.name.to_string());
    }
    written
}

/// Adds every synth param a preset file in `dir` lacks, at the synth's
/// default; present values are kept. A file with nothing missing is not
/// rewritten. Returns each changed file's name with the params added.
fn add_missing_params(dir: &Path) -> Vec<(String, Vec<String>)> {
    let (_synth, controls) = synth();
    let mut changed = Vec::new();
    for path in preset_files_in(dir) {
        let mut file = presets::read_preset(&path, ID).unwrap_or_else(|e| panic!("{path:?}: {e}"));
        let mut added = Vec::new();
        for c in &controls {
            let name = c.name().to_string();
            if !file.params.contains_key(&name) {
                file.params.insert(name.clone(), c.default());
                added.push(name);
            }
        }
        if added.is_empty() {
            continue;
        }
        presets::save_preset(&path, &file).unwrap();
        added.sort();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        changed.push((name, added));
    }
    changed
}

/// Writes the presets in `PRESETS` that have no file yet to
/// `SLIMPHONIC_PRESETS_OUT` (and their phrases to `SLIMPHONIC_PRESETS_WAV`),
/// printing each one's level. Existing files are kept as they are.
#[test]
#[ignore = "writes the factory presets; run by hand"]
fn write_triadic_factory_presets() {
    let json_dir = std::env::var_os("SLIMPHONIC_PRESETS_OUT")
        .map(PathBuf::from)
        .expect("SLIMPHONIC_PRESETS_OUT names the folder to write to");
    let wav_dir = std::env::var_os("SLIMPHONIC_PRESETS_WAV").map(PathBuf::from);
    write_missing_presets(&json_dir, wav_dir.as_deref());
}

/// The migration for a new synth param: see the top of this file.
#[test]
#[ignore = "edits the factory presets; run by hand"]
fn add_missing_params_to_triadic_presets() {
    let dir = std::env::var_os("SLIMPHONIC_PRESETS_OUT")
        .map(PathBuf::from)
        .expect("SLIMPHONIC_PRESETS_OUT names the folder to migrate");
    for (file, added) in add_missing_params(&dir) {
        println!("[preset] {file}: added {}", added.join(", "));
    }
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slimphonic_triadic_{tag}_{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A generator run over a folder holding an edited preset leaves that file
/// byte for byte, and a preset the generator doesn't know is not touched.
#[test]
fn the_generator_never_overwrites_an_existing_preset() {
    let dir = scratch_dir("keep");
    let ext = presets::preset_extension(ID);
    let edited = dir.join(format!("{}.{ext}", PRESETS[0].name));
    let own = dir.join(format!("Lorenz Organ Test.{ext}"));
    std::fs::write(&edited, "edited by ear, not even JSON").unwrap();
    std::fs::write(&own, "Bram's own preset").unwrap();
    // Every preset but the second already present: the run renders one
    // instead of the whole bank, and still shows what it keeps and adds.
    let file_of = |p: &Preset| dir.join(format!("{}.{ext}", p.name));
    for p in &PRESETS[2..] {
        std::fs::write(file_of(p), "present").unwrap();
    }
    let written = write_missing_presets(&dir, None);
    assert_eq!(written, vec![PRESETS[1].name.to_string()]);
    assert_eq!(
        std::fs::read_to_string(file_of(&PRESETS[2])).unwrap(),
        "present"
    );
    assert_eq!(
        std::fs::read_to_string(&edited).unwrap(),
        "edited by ear, not even JSON"
    );
    assert_eq!(std::fs::read_to_string(&own).unwrap(), "Bram's own preset");
    // A second run finds nothing to add.
    assert!(write_missing_presets(&dir, None).is_empty());
    std::fs::remove_dir_all(&dir).ok();
}

/// The migration adds a missing param at the synth's default, changes no
/// other line, and leaves a file that lacks nothing, or isn't the
/// generator's, as it is.
#[test]
fn adding_missing_params_changes_only_the_added_line() {
    let dir = scratch_dir("migrate");
    let ext = presets::preset_extension(ID);
    let (_synth, controls) = synth();
    let victim = controls.last().expect("a control");
    let name = victim.name().to_string();

    // Bram's own preset, not in PRESETS, with one value moved off default
    // and one param missing; plus a complete one.
    let mut params: std::collections::HashMap<String, f32> = controls
        .iter()
        .map(|c| (c.name().to_string(), c.default()))
        .collect();
    let moved = controls.iter().find(|c| *c.name() != *name).unwrap();
    params.insert(moved.name().to_string(), moved.max());
    params.remove(&name);
    let own = dir.join(format!("Bram Own.{ext}"));
    presets::save_preset(
        &own,
        &PresetFile::new(ID, "Bram".into(), "Lead".into(), "mine".into(), params),
    )
    .unwrap();
    let complete = dir.join(format!("Complete.{ext}"));
    let all: std::collections::HashMap<String, f32> = controls
        .iter()
        .map(|c| (c.name().to_string(), c.default()))
        .collect();
    presets::save_preset(
        &complete,
        &PresetFile::new(ID, "Bram".into(), String::new(), String::new(), all),
    )
    .unwrap();
    let complete_before = std::fs::read_to_string(&complete).unwrap();
    let before = std::fs::read_to_string(&own).unwrap();

    let changed = add_missing_params(&dir);
    assert_eq!(
        changed,
        vec![(format!("Bram Own.{ext}"), vec![name.clone()])]
    );

    let after = std::fs::read_to_string(&own).unwrap();
    let before_lines: Vec<&str> = before.lines().collect();
    let new_lines: Vec<&str> = after
        .lines()
        .filter(|l| !before_lines.contains(l))
        .collect();
    assert_eq!(new_lines.len(), 1, "{new_lines:?}");
    assert!(
        new_lines[0].contains(&format!("\"{name}\"")),
        "{new_lines:?}"
    );
    let kept = after.lines().filter(|l| before_lines.contains(l)).count();
    assert_eq!(kept, before_lines.len(), "no line was lost");
    let reread = presets::read_preset(&own, ID).unwrap();
    assert_eq!(reread.params[&name], victim.default());
    assert_eq!(reread.params[&*moved.name()], moved.max());
    assert_eq!(std::fs::read_to_string(&complete).unwrap(), complete_before);
    assert!(add_missing_params(&dir).is_empty(), "idempotent");
    std::fs::remove_dir_all(&dir).ok();
}

/// The committed Init is the plugin's defaults, which the Init button
/// resets to without reading it.
#[test]
fn the_factory_init_is_the_plugin_s_defaults() {
    let (_synth, controls) = synth();
    let path = factory_dir().join(format!("Init.{}", presets::preset_extension(ID)));
    let file = presets::read_preset(&path, ID).expect("Init.triadic");
    for c in &controls {
        assert_eq!(
            file.params.get(&*c.name()),
            Some(&c.default()),
            "{}",
            c.name()
        );
    }
}

/// Every committed preset's Osc Waveform values are whole numbers that
/// name a waveform the oscillator reaches (Osc 3 only the basic five).
#[test]
fn every_factory_preset_names_an_existing_waveform() {
    for path in factory_files() {
        let file = presets::read_preset(&path, ID).unwrap();
        for o in 0..3 {
            let name = format!("Osc {} Waveform", o + 1);
            let value = file.params[&name];
            let reach = chaos_osc::waveform::waveforms(o != 2).len();
            assert!(
                value.fract() == 0.0 && (value as usize) < reach,
                "{path:?}: {name} {value} of {reach}"
            );
        }
    }
}

/// Every committed preset names every parameter, renders the phrase with
/// no NaN, peaks at most -1 dBFS and has its loudest 400 ms between 12 dB
/// under Init's and 3 dB over it (Init is a plain saw at full level): not
/// silent, not blasting. Prints every preset's level (`--nocapture`).
#[test]
fn triadic_factory_presets_render_at_sane_levels() {
    let files = factory_files();
    assert!(files.len() >= 23, "{files:?}");
    let (_synth, controls) = synth();
    let init = factory_dir().join(format!("Init.{}", presets::preset_extension(ID)));
    let init_level = level(&render_file(&init));
    let mut report = String::new();
    let mut failed = false;
    for path in &files {
        let file = presets::read_preset(path, ID).unwrap();
        for c in &controls {
            assert!(
                file.params.contains_key(&*c.name()),
                "{path:?} leaves out {}",
                c.name()
            );
        }
        let out = render_file(path);
        assert!(out.iter().all(|s| s.is_finite()), "{path:?}: not finite");
        let l = level(&out);
        // Presets are tuned by ear (Bram) and may sit a little above Init; the
        // peak check is what guards against clipping.
        let relative = l.rms_db - init_level.rms_db;
        let ok = l.peak_db <= -1.0 && (-12.0..=3.0).contains(&relative);
        report += &format!(
            "{:<26} peak {:6.1} dBFS, loudest 400 ms {:6.1} dBFS ({relative:+.1} from Init){}\n",
            path.file_stem().unwrap().to_string_lossy(),
            l.peak_db,
            l.rms_db,
            if ok { "" } else { "  <- out of range" }
        );
        failed |= !ok;
    }
    println!("{report}");
    assert!(!failed, "{report}");
}
