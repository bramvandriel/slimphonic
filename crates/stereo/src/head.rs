//! A head model for placing a source between the ears: the Woodworth delay between them, the
//! Brown-Duda head-shadow shelf per ear and the worst mono dip the pair of them causes.
//! `position` is -1 ..= 1; only its magnitude matters (hard pan is 90 degrees: a headphone model).

use std::f32::consts::FRAC_PI_2;

/// Head radius in metres.
const HEAD_RADIUS_M: f32 = 0.0875;
const SPEED_OF_SOUND: f32 = 343.0;
/// The shadow's pole, 2c / a, in rad/s.
const BETA: f32 = 2.0 * SPEED_OF_SOUND / HEAD_RADIUS_M;
/// The far ear's angle stops growing here (alpha_f stays at its value).
const MAX_EAR_ANGLE: f32 = 150.0 * std::f32::consts::PI / 180.0;
const DIP_POINTS: usize = 96;
const DIP_LOW_HZ: f32 = 100.0;
const DIP_HIGH_HZ: f32 = 10_000.0;
/// A dip shallower than this is reported as none.
const DIP_FLOOR_DB: f32 = 1.0;
/// A comb's notches are equally deep; a later one must beat the first (lowest) by this much.
const TIE_DB: f32 = 0.5;

/// The source's angle off the median plane, radians.
#[inline]
pub fn angle(position: f32) -> f32 {
    FRAC_PI_2 * position.abs().min(1.0)
}

/// Woodworth's delay of the far ear, seconds: 0.656 ms at hard pan.
#[inline]
pub fn time_difference(position: f32) -> f32 {
    let phi = angle(position);
    HEAD_RADIUS_M / SPEED_OF_SOUND * (phi + phi.sin())
}

#[inline]
fn alpha(theta: f32) -> f32 {
    1.05 + 0.95 * (theta / MAX_EAR_ANGLE * std::f32::consts::PI).cos()
}

/// The shadow's alpha for the (near, far) ear.
#[inline]
pub fn alphas(position: f32) -> (f32, f32) {
    let phi = angle(position);
    (
        alpha(FRAC_PI_2 - phi),
        alpha((FRAC_PI_2 + phi).min(MAX_EAR_ANGLE)),
    )
}

/// `[b0, b1, a1]` of the near-ear shelf N(s) = (1 + an s/B) / (2 + (an + af) s/B), bilinear at
/// `sample_rate`: y = b0 x + b1 x1 - a1 y1. At the centre the zero cancels the pole
/// (`b0` exactly 0.5, `b1` exactly `a1 / 2`): a flat 0.5, continuous with the positions around it.
pub fn shelf(position: f32, sample_rate: f32) -> [f32; 3] {
    let (an, af) = alphas(position);
    let k = 2.0 * sample_rate / BETA;
    let d = 2.0 + (an + af) * k;
    if position == 0.0 {
        // The formulas give 0.5 only to rounding.
        let a1 = (2.0 - (an + af) * k) / d;
        return [0.5, 0.5 * a1, a1];
    }
    [
        (1.0 + an * k) / d,
        (1.0 - an * k) / d,
        (2.0 - (an + af) * k) / d,
    ]
}

type Complex = (f32, f32);

fn mul((a, b): Complex, (c, d): Complex) -> Complex {
    (a * c - b * d, a * d + b * c)
}

/// How far the mono sum of one input channel at `position` falls under today's (gains
/// summing to S): the deepest dip, as (dB, Hz), over log-spaced points.
fn channel_dip(position: f32, shadow: f32, time: f32) -> Option<(f32, f32)> {
    let (an, af) = alphas(position);
    let (gf, gn) = crate::constant_power((position.abs().min(1.0) + 1.0) * 0.5);
    let sum = gn + gf;
    let tau = time * time_difference(position);
    let mut worst: Option<(f32, f32)> = None;
    for i in 0..DIP_POINTS {
        let hz = DIP_LOW_HZ * (DIP_HIGH_HZ / DIP_LOW_HZ).powf(i as f32 / (DIP_POINTS - 1) as f32);
        let x = 2.0 * std::f32::consts::PI * hz / BETA;
        // N = (1 + j an x) / (2 + j (an + af) x)
        let (nr, ni) = {
            let (dr, di) = (2.0, (an + af) * x);
            let (ar, ai) = mul((1.0, an * x), (dr, -di));
            let m = dr * dr + di * di;
            (ar / m, ai / m)
        };
        let near = ((1.0 - shadow) * gn + shadow * sum * nr, shadow * sum * ni);
        let far = (
            (1.0 - shadow) * gf + shadow * sum * (1.0 - nr),
            -shadow * sum * ni,
        );
        let w = 2.0 * std::f32::consts::PI * hz * tau;
        let (fr, fi) = mul(far, (w.cos(), -w.sin()));
        let (re, im) = (near.0 + fr, near.1 + fi);
        let db = 20.0 * ((re * re + im * im).sqrt() / sum).log10();
        if db < -DIP_FLOOR_DB && worst.is_none_or(|(w, _)| db < w - TIE_DB) {
            worst = Some((db, hz));
        }
    }
    worst
}

/// The deepest dip in dB and where (Hz) that the head model puts in the mono sum of a pair
/// whose channels sit at `position_l` and `position_r` after Pan, relative to the plain mono
/// sum; `None` when it stays under 1 dB. Shadow alone is exactly mono-safe: `time` 0 gives `None`.
pub fn mono_dip(position_l: f32, position_r: f32, shadow: f32, time: f32) -> Option<(f32, f32)> {
    let a = channel_dip(position_l, shadow, time);
    let b = channel_dip(position_r, shadow, time);
    match (a, b) {
        (Some(x), Some(y)) => Some(if y.0 < x.0 { y } else { x }),
        (x, y) => x.or(y),
    }
}

#[cfg(test)]
mod tests;
