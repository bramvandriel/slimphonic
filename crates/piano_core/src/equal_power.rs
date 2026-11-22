//! The equal-power law for two signals that may be correlated: a loop's cross-fade (`set.rs`)
//! and a blend pair's weights (`voice.rs`) are the same law.

/// The weights `(cos, sin)` of the outgoing and incoming signal at `angle` (0..=pi/2), each
/// divided by the square root of the power the two add to when their waveforms correlate by
/// `rho` (0: unrelated, the powers add and this is plain equal power; 1: identical), so the
/// blend neither dips nor swells where they overlap.
pub(crate) fn correlated_gains(angle: f32, rho: f32) -> (f32, f32) {
    let (sin, cos) = angle.sin_cos();
    let norm = (1.0 + 2.0 * sin * cos * rho).max(0.05).sqrt();
    (cos / norm, sin / norm)
}
