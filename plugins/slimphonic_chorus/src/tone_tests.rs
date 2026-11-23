//! The wet chain on its own.

use crate::tone::Tone;
use biquad::{Biquad, BiquadCoeffs, FilterKind, FilterParams, BUTTERWORTH_Q};

const SR: f32 = 48_000.0;

fn noise(frames: usize, seed: u32) -> Vec<f32> {
    let mut s = seed;
    (0..frames)
        .map(|_| {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            s as f32 / u32::MAX as f32 - 0.5
        })
        .collect()
}

/// Colour at 0 is Warmth's exact bypass: the chain equals the same cuts and width written
/// out without any Colour code.
#[test]
fn colour_zero_is_bit_identical_to_no_colour_code() {
    let (x, y) = (noise(4000, 1), noise(4000, 2));
    let (mut l, mut r) = (x.clone(), y.clone());
    let mut tone = Tone::new(SR, 0.6);
    tone.set_cuts(120.0, 8000.0);
    tone.process(&mut l, &mut r, 0.0, 0.6);

    let section = |kind, freq_hz| {
        let params = FilterParams {
            kind,
            freq_hz,
            gain_db: 0.0,
            q: BUTTERWORTH_Q,
        };
        Biquad::new(BiquadCoeffs::from_params(&params, SR))
    };
    let mut chain = [
        (
            section(FilterKind::HighPass, 120.0),
            section(FilterKind::LowPass, 8000.0),
        ),
        (
            section(FilterKind::HighPass, 120.0),
            section(FilterKind::LowPass, 8000.0),
        ),
    ];
    let mut by_hand = [x, y];
    for (side, samples) in by_hand.iter_mut().enumerate() {
        for s in samples {
            *s = chain[side].1.process(chain[side].0.process(*s));
        }
    }
    for i in 0..4000 {
        let (a, b) = (by_hand[0][i], by_hand[1][i]);
        let (mid, side) = (0.5 * (a + b), 0.5 * 0.6 * (a - b));
        assert_eq!((l[i], r[i]), (mid + side, mid - side), "frame {i}");
    }
}
