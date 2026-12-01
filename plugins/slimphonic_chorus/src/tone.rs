//! The wet chain of the Chorus, after the crate's `render_wet` and before its mix: Low cut and
//! High cut (12 dB/oct each, one section per side and cut, always running), Colour
//! (`warmth::Warmth`, an exact bypass at 0) and Width (`mid + w * side`). The dry never comes
//! here.

use biquad::{Biquad, BiquadCoeffs, FilterKind, FilterParams, BUTTERWORTH_Q};
use smoothing::OnePoleSmoother;
use warmth::Warmth;

/// The High cut sits at least this far above the Low cut, so the two never cross.
const MIN_CUT_GAP_HZ: f32 = 10.0;
/// A cut stays under this share of the sample rate (the cookbook's maths fails at Nyquist).
const MAX_CUT_OF_RATE: f32 = 0.45;
const WIDTH_SMOOTH_MS: f32 = 10.0;

pub struct Tone {
    sample_rate: f32,
    low: [Biquad; 2],
    high: [Biquad; 2],
    warmth: Warmth,
    width: OnePoleSmoother,
}

impl Tone {
    /// A chain with the cuts at the extremes of their ranges and Width at `width` (0..1).
    pub fn new(sample_rate: f32, width: f32) -> Self {
        let mut tone = Self {
            sample_rate,
            low: [Biquad::default(); 2],
            high: [Biquad::default(); 2],
            warmth: Warmth::new(sample_rate),
            width: OnePoleSmoother::new(width, WIDTH_SMOOTH_MS, sample_rate),
        };
        tone.set_cuts(20.0, 20_000.0);
        tone
    }

    /// New corners, from the next sample on; the filters keep their state. The High cut is
    /// held at least [`MIN_CUT_GAP_HZ`] over the Low cut.
    pub fn set_cuts(&mut self, low_hz: f32, high_hz: f32) {
        let ceiling = self.sample_rate * MAX_CUT_OF_RATE;
        let low_hz = low_hz.min(ceiling - MIN_CUT_GAP_HZ);
        let high_hz = high_hz.max(low_hz + MIN_CUT_GAP_HZ).min(ceiling);
        let coeffs = |kind, freq_hz| {
            let params = FilterParams {
                kind,
                freq_hz,
                gain_db: 0.0,
                q: BUTTERWORTH_Q,
            };
            BiquadCoeffs::from_params(&params, self.sample_rate)
        };
        let (low, high) = (
            coeffs(FilterKind::HighPass, low_hz),
            coeffs(FilterKind::LowPass, high_hz),
        );
        for side in 0..2 {
            self.low[side].set_coeffs(low);
            self.high[side].set_coeffs(high);
        }
    }

    /// Runs the wet in place: the cuts, then Colour (0..1) and Width (0..1, 1 leaves the
    /// stereo image as it is, 0 is mono).
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32], colour: f32, width: f32) {
        for (side, samples) in [&mut *l, &mut *r].into_iter().enumerate() {
            for s in samples {
                *s = self.high[side].process(self.low[side].process(*s));
            }
        }
        self.warmth.process_stereo(l, r, colour);
        self.width.follow(width);
        for (l, r) in l.iter_mut().zip(r.iter_mut()) {
            let w = self.width.tick();
            let (mid, side) = (0.5 * (*l + *r), 0.5 * w * (*l - *r));
            *l = mid + side;
            *r = mid - side;
        }
    }

    /// Clears the filters and Warmth (Colour ramps up again from 0); Width stands on its target
    /// from the next block on.
    pub fn reset(&mut self) {
        self.low
            .iter_mut()
            .chain(&mut self.high)
            .for_each(Biquad::reset);
        self.warmth.reset();
        self.width.rearm();
    }
}
