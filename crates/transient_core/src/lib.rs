//! The Slim Transient Shaper's DSP: a two-band, threshold-free transient
//! shaper. The input is split by an LR4 crossover; each band's mono level
//! (a one-pole RMS, read once per `HOP` samples in dB) feeds pairs of
//! asymmetric followers whose gap is the "attack" (fast follower above a slow
//! one) or the "sustain" (a held peak above the tracking level). Both are
//! differences of dB levels, so the result does not depend on how loud the
//! input is. The gains they ask for are bent by two tension curves, scaled
//! for the low band, ramped across the next hop and applied to the bands
//! *delayed* by `LOOKAHEAD_MS`, so a boost lands on the peak and a cut catches
//! the leading edge. `blocks` holds the small pieces, `shaper` the chain.

mod blocks;
pub mod drum_punch;
mod shaper;

pub use blocks::{
    bend, bend_exponent, bend_with, detail_curve, AsymOnePole, BandGain, LevelHop, Signals,
    TransientDetector, TRANSIENT_MS_RANGE,
};
pub use drum_punch::{drum_punch_params, DrumPunch};
pub use shaper::{ShaperParams, TransientShaper};

/// Samples per detector hop (fixed in samples: 167 us at 48 kHz).
pub const HOP: usize = 8;
/// The fixed lookahead both bands are delayed by.
pub const LOOKAHEAD_MS: f32 = 1.5;
/// Rise that must be exceeded before a follower gap counts (absorbs the RMS ripple of bass).
pub const DEADBAND_DB: f32 = 1.0;
/// Below this level the shaping fades to nothing (fully off at `FLOOR_DB`, full 15 dB above).
pub const FLOOR_DB: f32 = -85.0;
/// The attack rise Detail leaves unchanged.
pub const REF_DB: f32 = 12.0;
/// Detail's softening constant: bounds its slope at zero.
pub const DETAIL_EPS_DB: f32 = 1.5;
/// Hard caps of the two stages, in dB.
pub const ATTACK_CAP_DB: f32 = 15.0;
pub const SUSTAIN_CAP_DB: f32 = 24.0;

#[cfg(test)]
mod detector_tests;
#[cfg(test)]
mod tests;
