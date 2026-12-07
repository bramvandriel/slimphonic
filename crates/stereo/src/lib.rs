//! Shared stereo building blocks: Mid/Side, the constant-power pan law and the balance law, the image positions
//! of a stereo pair, the head model (`head`) and the Stereoize decorrelator. Plain functions and small
//! `Copy` state; nothing allocates and nothing panics.

use biquad::{BiquadCascade, BiquadCoeffs, FilterKind, FilterParams, BUTTERWORTH_Q};
use delay_line::SchroederAllpass;

/// Mid/Side with one convention everywhere: mid = (L + R) / 2, side = (L - R) / 2,
/// L = M + S, R = M - S.
pub mod mid_side {
    #[inline]
    pub fn encode(l: f32, r: f32) -> (f32, f32) {
        ((l + r) * 0.5, (l - r) * 0.5)
    }

    #[inline]
    pub fn decode(m: f32, s: f32) -> (f32, f32) {
        (m + s, m - s)
    }

    /// One frame with its side scaled by `gain`. A gain of exactly 1 returns the input
    /// untouched (encoding and decoding is only close, not bit-exact).
    #[inline]
    pub fn side_step(l: f32, r: f32, gain: f32) -> (f32, f32) {
        if gain == 1.0 {
            return (l, r);
        }
        let (mid, side) = encode(l, r);
        decode(mid, gain * side)
    }
}

/// The constant-power law: `t` 0 (left) ..= 1 (right) as the (left, right) gains, -3 dB
/// each at the centre.
#[inline]
pub fn constant_power(t: f32) -> (f32, f32) {
    let t = t.clamp(0.0, 1.0);
    ((1.0 - t).sqrt(), t.sqrt())
}

/// [`constant_power`] times sqrt 2: unity at the centre, so a centred source is untouched.
#[inline]
pub fn constant_power_unity(t: f32) -> (f32, f32) {
    let (l, r) = constant_power(t);
    (std::f32::consts::SQRT_2 * l, std::f32::consts::SQRT_2 * r)
}

/// The balance law: `pan` -1 (left) ..= 1 (right) as the (left, right) gains, a linear
/// split that only turns the far side down: `(1, 1)` at the centre, full level on the
/// nearer side, silence on the far one at the edge.
#[inline]
pub fn balance(pan: f32) -> (f32, f32) {
    let pan = pan.clamp(-1.0, 1.0);
    ((1.0 - pan.max(0.0)).min(1.0), (1.0 + pan.min(0.0)).min(1.0))
}

/// The four gains `(l_to_l, l_to_r, r_to_l, r_to_r)` of a stereo pair whose left and right
/// sources sit at `pos_l` and `pos_r` (-1 left ..= 1 right) and are panned by `pan`
/// (-1..=1): each position moves towards the edge the pan turns to, then the source is
/// placed with [`constant_power`]. At `pan` 0 and positions (-1, 1) the gains are exactly
/// (1, 0, 0, 1).
#[inline]
pub fn image_gains(pan: f32, pos_l: f32, pos_r: f32) -> (f32, f32, f32, f32) {
    let pan = pan.clamp(-1.0, 1.0);
    let place = |pos| constant_power((moved_position(pan, pos) + 1.0) * 0.5);
    let (l_to_l, l_to_r) = place(pos_l);
    let (r_to_l, r_to_r) = place(pos_r);
    (l_to_l, l_to_r, r_to_l, r_to_r)
}

/// Where a source at `pos` sits after `pan` (both -1..=1) moved it towards the edge the pan
/// turns to (-1..=1): what the head model needs and [`image_gains`] places with
/// [`constant_power`]. The one place that move lives.
#[inline]
pub fn moved_position(pan: f32, pos: f32) -> f32 {
    let pos = pos.clamp(-1.0, 1.0);
    let pan = pan.clamp(-1.0, 1.0);
    if pan > 0.0 {
        pos + pan * (1.0 - pos)
    } else {
        pos + pan * (1.0 + pos)
    }
}

/// Where the two sources of a pair stand, as positions (-1..=1) for [`image_gains`] and the
/// head: the pair's centre is turned by `pan` (-1..=1) and its half-width is `spread_degrees`
/// (0..=90) narrowed as the pan nears the edge, so the outer source never passes 90 degrees.
pub fn pair_positions(pan: f32, spread_degrees: f32) -> [f32; 2] {
    let pan = pan.clamp(-1.0, 1.0);
    let d = spread_degrees.clamp(0.0, 90.0);
    let centre = pan * (90.0 - d * 0.25);
    let half = d * (1.0 - 0.75 * pan.abs());
    [(centre - half) / 90.0, (centre + half) / 90.0]
}

/// The high-pass under the decorrelator: keeps the bass out of the side.
const STEREOIZE_HIGHPASS_HZ: f32 = 220.0;
/// The four Schroeder all-passes' delays, in ms (mutually unrelated so they do not reinforce).
const STEREOIZE_DELAYS_MS: [f32; 4] = [0.31, 0.71, 1.53, 2.9];
const STEREOIZE_G: f32 = 0.5;

/// Widens a mono-ish source: the mid, high-passed at 220 Hz and smeared by four Schroeder
/// all-passes, is added to the side. L + R stays 2 mid, and the bass stays centred (nothing
/// of it reaches the side). The all-passes decorrelate noise-like material; a steady tone is
/// only shifted in phase, which widens it less. Allocates only in `new`.
pub struct Stereoize {
    highpass: BiquadCascade,
    stages: [SchroederAllpass; 4],
}

impl Stereoize {
    pub fn new(sample_rate: f32) -> Self {
        let highpass = BiquadCoeffs::from_params(
            &FilterParams {
                kind: FilterKind::HighPass,
                freq_hz: STEREOIZE_HIGHPASS_HZ,
                gain_db: 0.0,
                q: BUTTERWORTH_Q,
            },
            sample_rate,
        );
        Self {
            highpass: BiquadCascade::new(highpass, 2),
            stages: STEREOIZE_DELAYS_MS
                .map(|ms| SchroederAllpass::new((ms * sample_rate / 1000.0).round() as usize)),
        }
    }

    pub fn reset(&mut self) {
        self.highpass.reset();
        for stage in &mut self.stages {
            stage.reset();
        }
    }

    /// One mid sample in, the amount to add to the side out. `amount` 0..=1 maps to a gain of
    /// `0.8 * sqrt(amount)`, so the first half of the knob already does most of the widening.
    #[inline]
    pub fn tick(&mut self, mid: f32, amount: f32) -> f32 {
        let k = 0.8 * amount.clamp(0.0, 1.0).sqrt();
        let smeared = self
            .stages
            .iter_mut()
            .fold(self.highpass.process(mid), |x, stage| {
                stage.process(x, STEREOIZE_G)
            });
        k * smeared
    }
}

pub mod head;

#[cfg(test)]
mod tests;
