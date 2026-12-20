//! The timbre morph between velocity layers: which layers a note plays, at what weights, with
//! what tilt.
//!
//! A note's velocity falls on a continuous layer coordinate `x` (layer `i`'s centre is `x = i`,
//! linear in velocity between centres, extrapolated by the first and last gap beyond them),
//! shifted by Tone. Inside the middle half of a gap (`f = x - i` from 0.25 to 0.75) two voices
//! play, the lower layer at `cos` and the higher at `sin` of an angle that runs over that half
//! (smoothly, with no slope at either end),
//! so their powers always sum to 1 (equal power: right for takes whose partial phases are
//! unrelated; `Engine` collapses a pair whose two layers share one file). Outside it one voice
//! plays, the nearer layer.
//!
//! The brightness of the note is carried by a per-voice first-order tilt, not by the weights:
//! the tilt that takes each layer to the next one's brightness is measured when the set is built
//! (`balance.rs`), and a voice at `offset` layers from its own centre is tilted by that
//! value for the gap the note sits in times `offset`, so a voice of either layer reaches the
//! same brightness, the linear interpolation between the two. The weights then only choose
//! whose detail is heard. The tilt never exceeds `TILT_DB` either way,
//! so a gap whose layers differ by more than that leaves a step at the nearer-layer change
//! where no pair plays. Below the softest and above the hardest centre the outermost gap's
//! slope goes on, so the brightness keeps rising where only one voice plays.

use std::f64::consts::FRAC_PI_2;

/// The most a voice is tilted, in dB at high frequencies, either way.
pub const TILT_DB: f64 = 6.0;
/// The corner of the tilt's first-order shelf.
pub const TILT_CORNER_HZ: f32 = note_expression::TILT_CORNER_HZ;
/// How far Tone at 1 moves the position, as a fraction of the layer range (`n - 1` layers).
pub const TONE_SHIFT: f64 = 0.25;
/// Two voices play where the position is this far (in layers) from both centres.
const BLEND_FROM: f64 = 0.25;
const BLEND_TO: f64 = 0.75;
/// The farther voice's fade-out once `blend_secs` has passed.
pub const BLEND_FADE_SECS: f64 = 0.15;
/// The most blend pairs sounding at once.
pub const MAX_BLEND_PAIRS: usize = 32;

/// One voice of a note: a layer, its blend weight and its tilt.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Part {
    pub layer: usize,
    /// Linear amplitude weight; the weights of a note's parts sum to 1 in power.
    pub weight: f64,
    pub tilt_db: f64,
}

/// The voices of a note: one, or the two of a blend (`near` is the layer with the larger
/// weight, the lower on a tie).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plan {
    pub near: Part,
    pub far: Option<Part>,
}

impl Plan {
    /// The nearer voice alone, as it plays when no pair does.
    pub(crate) fn alone(self) -> Part {
        Part {
            weight: 1.0,
            ..self.near
        }
    }
}

/// The layer coordinate of `velocity` (MIDI scale, clamped to 1..=127) among `centres`
/// (ascending), shifted by `tone` (-1..=1) by `TONE_SHIFT` of the layer range.
pub fn position(centres: &[u8], velocity: f64, tone: f64) -> f64 {
    let n = centres.len();
    if n < 2 {
        return 0.0;
    }
    let v = velocity.clamp(1.0, 127.0);
    let c = |i: usize| f64::from(centres[i]);
    // The gap that holds `v`; the first or last one stands in beyond the centres.
    let i = (0..=n - 2).rfind(|&i| v >= c(i)).unwrap_or(0);
    let x = i as f64 + (v - c(i)) / (c(i + 1) - c(i));
    x + tone.clamp(-1.0, 1.0) * TONE_SHIFT * (n - 1) as f64
}

/// The tilt in dB of a voice of `layer` at coordinate `x`: the slope of the gap the note sits in
/// (the outermost one beyond the centres) times the distance from the layer's centre.
pub fn tilt_db(x: f64, layer: usize, gaps: &[f32]) -> f64 {
    let slope = gaps
        .get((x.floor().max(0.0) as usize).min(gaps.len().saturating_sub(1)))
        .map_or(0.0, |&g| f64::from(g));
    (slope * (x - layer as f64)).clamp(-TILT_DB, TILT_DB)
}

/// The note's voices for layer coordinate `x`; `gaps` is the root's tilt in dB that takes each
/// layer to the next (`layers - 1` of them).
pub(crate) fn plan(x: f64, gaps: &[f32]) -> Plan {
    let layers = gaps.len() + 1;
    let top = gaps.len() as f64;
    let part = |layer: usize, weight: f64| Part {
        layer,
        weight,
        tilt_db: tilt_db(x, layer, gaps),
    };
    if x <= 0.0 || x >= top {
        return Plan {
            near: part(if x <= 0.0 { 0 } else { layers - 1 }, 1.0),
            far: None,
        };
    }
    let lo = x.floor() as usize;
    let f = x - lo as f64;
    if f <= BLEND_FROM || f >= BLEND_TO {
        return Plan {
            near: part(if f < 0.5 { lo } else { lo + 1 }, 1.0),
            far: None,
        };
    }
    // A smoothstep over the middle half: the weights start and end with no slope, so a small
    // misjudgement of how far the layers add in power shows nowhere as a step in level.
    let u = (f - BLEND_FROM) / (BLEND_TO - BLEND_FROM);
    let angle = u * u * (3.0 - 2.0 * u) * FRAC_PI_2;
    let (low, high) = (part(lo, angle.cos()), part(lo + 1, angle.sin()));
    if f <= 0.5 {
        Plan {
            near: low,
            far: Some(high),
        }
    } else {
        Plan {
            near: high,
            far: Some(low),
        }
    }
}
