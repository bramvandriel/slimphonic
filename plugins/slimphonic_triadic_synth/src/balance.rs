//! The loudness balance (2026-10-17, Bram: the waveforms and the filters
//! differed too much in loudness): a gain per basic waveform, a makeup
//! gain per filter type, and the Output Gain param's default. Every number
//! here is from `loudness_diag.rs`'s K-weighted measurements (BS.1770,
//! both channels); `loudness_tests.rs` holds the relations they settle.
//!
//! - **Waveforms.** A chaos generator leaves at a full-scale sine's RMS
//!   per channel (`render::CHAOS_GAIN`); the five generators then measure
//!   -10.7 LUFS at C3 (Osc 1 alone, Level 1, the -6 dB the output had
//!   then), within 1.2 dB of each other. The basic waveforms are scaled to
//!   that: each one's gain is its measured distance from the generators'
//!   mean (held at C3 and C4 and played as the presets' phrase, at Freedom
//!   0). Only what is heard is scaled; a waveform modulating the next
//!   oscillator keeps its full-scale value, so cross-mod is unchanged.
//! - **SVF.** LP and HP keep a unity passband; only their resonance peak
//!   (Q at the cutoff) is made up, by (Q·√2)^(-1/8): +0.4 dB at Resonance
//!   0 (Q 0.5), -1.9 at 50, -2.4 at 90. Fitted on a saw, a block and the
//!   chaos generators at 1 kHz: it centres the resonant peak on a
//!   harmonic-rich source against one with nothing at the cutoff. BP's
//!   output peaks at Q (-6 dB at Resonance 0, +17 at 90) while its band
//!   narrows by 1/Q, so on a broadband source its power goes as Q; 2/√Q
//!   holds it level across Resonance (+9.0 dB at 0, -0.3 at 50, -2.6 at
//!   90; a peak gain of 2√Q, +3 dB at Resonance 0).
//! - **Combs.** A comb passes a harmonic source whole and removes what lies
//!   between the harmonics: on broadband input its loss is
//!   10·log10((1 + g)/(1 − g)) for the loop gain g per pass (10.4 dB for
//!   C1 at Resonance 50, 16.7 at 75; C2 13.4 and 19.7). The makeup is
//!   `COMB_MAKEUP_SHARE` of that (0.13; 1.2 times that for twice): about
//!   the largest share under which a saw through C1 stays within 2 dB of
//!   Off at C3 and C4 (+1.6 at Resonance 75, the mean of the two). A noisy
//!   source (a chaos map at Freedom 0.5 or more, noise) still loses what
//!   the comb cleans away, which is the cleaning; a fixed gain that made
//!   it up would put a harmonic source 10 dB or more over Off.

use chaos_osc::basic::BasicWave;

use crate::comb::{decay_periods, CombKind};
use crate::dsp::FILTER_BP;

/// A level in dB as a gain.
pub(crate) fn db_to_gain(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

/// Each basic waveform's gain in dB, from its measured loudness against
/// the chaos generators' (Freedom 0; the 2026-10-17 table: sine +0.2 dB
/// over the generators, triangle -1.5, block +3.6, saw -1.1, saw-block
/// +1.2, noise +2.7; the saw-block remeasured as the average of saw and
/// block on 2026-11-03: within 0.1 dB of the rest at the same gain).
pub(crate) const fn basic_gain_db(wave: BasicWave) -> f64 {
    match wave {
        BasicWave::Sine => -0.2,
        BasicWave::Triangle => 1.5,
        BasicWave::Block => -3.6,
        BasicWave::Saw => 1.1,
        BasicWave::SawBlock => -1.2,
        BasicWave::Noise => -2.7,
    }
}

/// [`basic_gain_db`] as a gain.
pub(crate) fn basic_gain(wave: BasicWave) -> f64 {
    db_to_gain(basic_gain_db(wave))
}

/// The SVF's makeup for `filter_type` (LP, HP, BP) at quality `q`.
pub(crate) fn svf_makeup(filter_type: i32, q: f64) -> f64 {
    if filter_type == FILTER_BP {
        2.0 / q.sqrt()
    } else {
        (q * std::f64::consts::SQRT_2).powf(-0.125)
    }
}

/// The comb's makeup as a share of its broadband loss (see the top).
pub(crate) const COMB_MAKEUP_SHARE: f64 = 0.13;
/// Twice is two stages: its makeup is this many times once's.
const COMB_TWICE_FACTOR: f64 = 1.2;

/// A comb's loss on broadband input at `resonance`, in dB: its loop gain
/// per pass from the decay (60 dB in `decay_periods` periods; C2's loop is
/// half a period, two passes a period), the comb's (1 − g) input gain and
/// its 1/(1 − g²) power gain on noise. The pitch's T60 cap and the loop
/// gain's ceiling are left out: a simple law, not the comb's exact one.
pub(crate) fn comb_broadband_loss_db(kind: CombKind, resonance: f64) -> f64 {
    let passes_per_period = match kind {
        CombKind::All => 1.0,
        CombKind::Odd => 2.0,
    };
    let g = 10f64.powf(-3.0 / (decay_periods(resonance) * passes_per_period));
    10.0 * ((1.0 + g) / (1.0 - g)).log10()
}

/// The comb's makeup for `kind`, once or `twice`, at `resonance`.
pub(crate) fn comb_makeup(kind: CombKind, twice: bool, resonance: f64) -> f64 {
    let share = if twice {
        COMB_MAKEUP_SHARE * COMB_TWICE_FACTOR
    } else {
        COMB_MAKEUP_SHARE
    };
    db_to_gain(share * comb_broadband_loss_db(kind, resonance))
}

/// The Output Gain param's range and default, in dB.
pub(crate) const MIN_OUTPUT_GAIN_DB: f64 = -24.0;
pub(crate) const MAX_OUTPUT_GAIN_DB: f64 = 12.0;
pub(crate) const DEFAULT_OUTPUT_GAIN_DB: f64 = -9.0;
