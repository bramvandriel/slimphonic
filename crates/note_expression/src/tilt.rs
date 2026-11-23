use biquad::{Biquad, BiquadCoeffs};

/// The corner of the tilt: a first-order high-pass at 2 kHz, the Slim Piano's voice shelf's
/// too (`piano_core::morph::TILT_CORNER_HZ` takes it from here).
pub const TILT_CORNER_HZ: f32 = 2000.0;

/// A voice's brightness tilt: `x + (g - 1) * highpass(x)`, so frequencies well above 2 kHz
/// are scaled by `g` and those well below by 1. Stereo (one filter per channel).
#[derive(Clone, Copy)]
pub struct Tilt {
    high_pass: [Biquad; 2],
}

impl Tilt {
    pub fn new(sample_rate: f32) -> Self {
        let corner = BiquadCoeffs::first_order(true, TILT_CORNER_HZ, sample_rate);
        Self {
            high_pass: [Biquad::new(corner); 2],
        }
    }

    /// Clears the filters' memory, so a tilt that starts again after neutral starts clear.
    pub fn reset(&mut self) {
        self.high_pass.iter_mut().for_each(Biquad::reset);
    }

    /// One stereo frame through the tilt at gain `gain` (the offset's
    /// [`crate::NoteExpressions::tilt_gain`]).
    #[inline]
    pub fn process(&mut self, left: f32, right: f32, gain: f32) -> (f32, f32) {
        let k = gain - 1.0;
        (
            left + k * self.high_pass[0].process(left),
            right + k * self.high_pass[1].process(right),
        )
    }
}
