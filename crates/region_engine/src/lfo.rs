//! A voice's LFOs, sfizz's: delay, fade and rate, the waves of `lfoN_wave`.
//! What one moves is a route from [`Source::Lfo`](crate::Source::Lfo); the
//! route's amount is the depth.

use xorshift::XorShift64Star;

/// A region's LFOs; `Bank::new` drops the rest.
pub const MAX_LFOS: usize = 8;
const MAX_RATE: f32 = 1000.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Wave {
    #[default]
    Sine,
    Triangle,
    /// 1 for the first half, then 0, as ARIA's.
    Square,
    /// As the square, 1 for three quarters, a quarter, an eighth.
    Pulse75,
    Pulse25,
    Pulse12,
    /// Falling.
    Saw,
    /// Rising.
    Ramp,
    /// A new value twice a period, 0 until the first.
    SampleHold,
}

/// Times in seconds, the rate in Hz, the phase in periods. The defaults stand
/// still.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lfo {
    pub wave: Wave,
    pub delay: f32,
    pub fade: f32,
    pub freq: f32,
    pub phase: f32,
    /// `lfoN_ratio` on the rate, `lfoN_scale` on the wave, then `lfoN_offset`.
    pub ratio: f32,
    pub scale: f32,
    pub offset: f32,
}

impl Default for Lfo {
    fn default() -> Self {
        Lfo {
            wave: Wave::Sine,
            delay: 0.0,
            fade: 0.0,
            freq: 0.0,
            phase: 0.0,
            ratio: 1.0,
            scale: 1.0,
            offset: 0.0,
        }
    }
}

/// One voice's place in an [`Lfo`].
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct LfoState {
    /// Frames since the voice began, the delay among them.
    frames: u64,
    delay: u64,
    fade: f32,
    phase: f64,
}

impl LfoState {
    /// At a voice's birth, with what its routes add to delay, fade and phase.
    pub fn new(lfo: &Lfo, [delay, fade, phase]: [f32; 3], sample_rate: f32) -> Self {
        let phase = f64::from(lfo.phase + phase).rem_euclid(1.0);
        LfoState {
            frames: 0,
            delay: ((lfo.delay + delay) * sample_rate) as u64,
            fade: (lfo.fade + fade) * sample_rate,
            phase: if phase.is_finite() { phase } else { 0.0 },
        }
    }

    /// `frames` on, at `more` Hz above the LFO's own rate.
    pub fn advance(&mut self, lfo: &Lfo, more: f32, frames: usize, sample_rate: f32) {
        let before = self.frames.saturating_sub(self.delay);
        self.frames += frames as u64;
        let run = self.frames.saturating_sub(self.delay) - before;
        // In this order: no number becomes 0.
        #[allow(clippy::manual_clamp)]
        let freq = ((lfo.freq + more) * lfo.ratio).max(0.0).min(MAX_RATE);
        self.phase += f64::from(freq) * run as f64 / f64::from(sample_rate);
    }

    /// The wave, -1 to 1 unless scaled or offset, faded in; 0 during the
    /// delay.
    pub fn value(&self, lfo: &Lfo, seed: u64) -> f32 {
        let Some(since) = self.frames.checked_sub(self.delay) else {
            return 0.0;
        };
        let p = self.phase.fract() as f32;
        let pulse = |width: f32| f32::from(u8::from(p < width));
        let y = match lfo.wave {
            Wave::Sine => {
                // sfizz's parabolas.
                let x = 2.0 * p - 1.0;
                -4.0 * x * (1.0 - x.abs())
            }
            Wave::Triangle if p < 0.25 => 4.0 * p,
            Wave::Triangle if p > 0.75 => 4.0 * p - 4.0,
            Wave::Triangle => 2.0 - 4.0 * p,
            Wave::Square => pulse(0.5),
            Wave::Pulse75 => pulse(0.75),
            Wave::Pulse25 => pulse(0.25),
            Wave::Pulse12 => pulse(0.125),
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
        let y = lfo.offset + lfo.scale * y;
        if self.fade > 0.0 {
            y * (since as f32 / self.fade).min(1.0)
        } else {
            y
        }
    }
}
