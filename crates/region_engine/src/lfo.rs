//! A voice's LFOs, sfizz's: delay, fade and rate, the waves of `lfoN_wave`.
//! What one moves is a route from [`Source::Lfo`](crate::Source::Lfo); the
//! route's amount is the depth.

use xorshift::XorShift64Star;

/// A region's LFOs; `Bank::new` drops the rest.
pub const MAX_LFOS: usize = 3;
const MAX_RATE: f32 = 1000.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Wave {
    #[default]
    Sine,
    Triangle,
    /// 1 for the first half, then 0, as ARIA's.
    Square,
    /// Falling.
    Saw,
    /// Rising.
    Ramp,
    /// A new value twice a period, 0 until the first.
    SampleHold,
}

/// Times in seconds, the rate in Hz. The defaults stand still.
#[derive(Clone, Copy, Debug, Default)]
pub struct Lfo {
    pub wave: Wave,
    pub delay: f32,
    pub fade: f32,
    pub freq: f32,
}

/// One voice's place in an [`Lfo`].
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct LfoState {
    /// Frames since the voice began, the delay among them.
    frames: u64,
    phase: f64,
}

impl LfoState {
    /// `frames` on, at `more` Hz above the LFO's own rate.
    pub fn advance(&mut self, lfo: &Lfo, more: f32, frames: usize, sample_rate: f32) {
        let delay = (lfo.delay * sample_rate) as u64;
        let before = self.frames.saturating_sub(delay);
        self.frames += frames as u64;
        let run = self.frames.saturating_sub(delay) - before;
        // In this order: no number becomes 0.
        #[allow(clippy::manual_clamp)]
        let freq = (lfo.freq + more).max(0.0).min(MAX_RATE);
        self.phase += f64::from(freq) * run as f64 / f64::from(sample_rate);
    }

    /// -1 to 1, faded in; 0 during the delay.
    pub fn value(&self, lfo: &Lfo, sample_rate: f32, seed: u64) -> f32 {
        let delay = (lfo.delay * sample_rate) as u64;
        let Some(since) = self.frames.checked_sub(delay) else {
            return 0.0;
        };
        let p = self.phase.fract() as f32;
        let y = match lfo.wave {
            Wave::Sine => {
                // sfizz's parabolas.
                let x = 2.0 * p - 1.0;
                -4.0 * x * (1.0 - x.abs())
            }
            Wave::Triangle if p < 0.25 => 4.0 * p,
            Wave::Triangle if p > 0.75 => 4.0 * p - 4.0,
            Wave::Triangle => 2.0 - 4.0 * p,
            Wave::Square => f32::from(u8::from(p < 0.5)),
            Wave::Saw => 1.0 - 2.0 * p,
            Wave::Ramp => 2.0 * p - 1.0,
            Wave::SampleHold => match (2.0 * self.phase) as u64 {
                0 => 0.0,
                n => {
                    let seed = seed ^ n.wrapping_mul(xorshift::GOLDEN_GAMMA);
                    XorShift64Star::new(seed).next_bipolar() as f32
                }
            },
        };
        let fade = lfo.fade * sample_rate;
        if fade > 0.0 {
            y * (since as f32 / fade).min(1.0)
        } else {
            y
        }
    }
}
