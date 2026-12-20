//! The Touch level law: how loud a note is for its velocity, and how that changes with Touch.
//!
//! The grand's source files are level-equalised per layer and its own law, the SFZ's
//! (`amp_veltrack=98.5`, no `amp_velcurve`, so the default squared velocity curve:
//! `crates/sfz`'s `SfzRegion::velocity_gain`, `1 - t + t (v/127)^2` with `t = 0.985`),
//! carries all the loudness: `(1 - 0.985) + 0.985 v^2` in amplitude. This law keeps that shape, a floor plus a power of
//! the velocity `v` (0..1): `gain = f + (1 - f) v^p`, 1 at velocity 127, `f` at 0. It is one
//! smooth curve over the whole velocity range, so the layer that plays a note never shows in
//! the level, provided a root's layers are equally loud (`balance.rs` trims them to be).
//! `SetSample::gain` restores the equalised file; `Layer::level_db`, the true recorded level,
//! is reference only and takes no part.
//!
//! Touch moves the floor `f` (the dynamic range) and the exponent `p` (how the level rises)
//! together through three anchors, each a straight line between: Light (0), the source's own
//! law (0.5) and Heavy (1). The ends are bounded by the adjacent-velocity step: the 0.5 dB a
//! note may rise per velocity is shared with the morph (`morph.rs`), which adds a little where
//! two layers blend, so the law itself keeps under 0.43 dB at every Touch (the floors are
//! -32 dB at the source's own curve, so the softest notes are louder than the source's, which
//! is -36.5 dB there; the squared curve itself matches it from velocity 48 up).

use decibel::db_to_gain_f64;

pub const TOUCH_DEFAULT: f64 = 0.5;

/// The floor `f` in dB at Touch 0, 0.5, 1: the dynamic range the law gives.
const FLOOR_DB: [f64; 3] = [-24.0, -32.0, -36.0];
/// The exponent `p` at Touch 0, 0.5, 1; 2 at 0.5 is the source's squared curve.
const EXPONENT: [f64; 3] = [1.4, 2.0, 3.3];

/// The straight line through the three anchors, Touch 0..1.
fn anchored(anchors: &[f64; 3], touch: f64) -> f64 {
    let t = touch.clamp(0.0, 1.0) * 2.0;
    if t <= 1.0 {
        anchors[0] + (anchors[1] - anchors[0]) * t
    } else {
        anchors[1] + (anchors[2] - anchors[1]) * (t - 1.0)
    }
}

/// The linear gain of a note struck at `velocity` (MIDI scale, 1..=127, fractions allowed;
/// outside it is clamped) at `touch` (0..1): 1 at 127.
pub(crate) fn level(velocity: f64, touch: f64) -> f32 {
    let v = velocity.clamp(1.0, 127.0) / 127.0;
    let floor = db_to_gain_f64(anchored(&FLOOR_DB, touch));
    (floor + (1.0 - floor) * v.powf(anchored(&EXPONENT, touch))) as f32
}

/// A plucked set's light response to velocity, in dB against velocity 100: 8 dB over the 126
/// steps at Touch 1, none at 0. A 1788 harpsichord's soft and loud touch differed by about 2 to
/// 4 dB on the 8 ft stops, and listeners heard it; the engine tilts the note by half of it, as
/// harder playing strengthens the overtones.
pub(crate) fn plucked_db(velocity: f64, touch: f64) -> f64 {
    8.0 * touch.clamp(0.0, 1.0) * (velocity.clamp(1.0, 127.0) - 100.0) / 126.0
}

/// The linear gain of a plucked note: the grand's at velocity 100 and Touch 0.5 (where the set's
/// levels are voiced) moved by `plucked_db`.
pub(crate) fn plucked_level(velocity: f64, touch: f64) -> f32 {
    level(100.0, TOUCH_DEFAULT) * db_to_gain_f64(plucked_db(velocity, touch)) as f32
}
