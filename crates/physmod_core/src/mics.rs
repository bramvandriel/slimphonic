//! Microphones (plan 9), phase-1 form: one fixed Cardioid 15 cm outside
//! the Rounded outline, facing the hole, Level 0 dB: the body at 0 dB and
//! the string directs (their bridge forces, plus the Mechanics send) at
//! -10 dB, 8 dB above plan 9's outside value (see [`DIRECT_GAIN_DB`];
//! the Upright's at plan 9's -18 dB, `body::UPRIGHT_DIRECT_DB`), each
//! delayed by how much farther it is than the nearest source (distance /
//! 343 m/s): only the differences between paths are heard, so the
//! nearest arrives at once. Delaying every path by its whole distance
//! (91 samples at 48 kHz for the 0.65 m stand-off) changed nothing but
//! added 1.9 ms to every note, latency a played instrument shouldn't
//! have and a host would only compensate by delaying every other track.
//! Proximity shelf off, dual-mono stereo, a 15 Hz DC blocker on the
//! output. Positions, patterns and a second mic arrive in phase 5.

use delay_line::DelayLine;

/// Speed of sound (m/s).
pub const SPEED_OF_SOUND: f64 = 343.0;
/// Mic to the body's centre: half the 1 m Size plus the 15 cm stand-off.
const BODY_DISTANCE_M: f64 = 0.65;
/// Mic to where the directs radiate from: the body's centre too, since
/// they stand in for the body's own dense radiating modes (see
/// [`DIRECT_GAIN_DB`]). From the bridge (0.45 m) they arrived 28 samples
/// before the body and combed each note's fundamental by up to 8 dB,
/// key by key. Phase 5 gives each source its own distance again.
const DIRECT_DISTANCE_M: f64 = BODY_DISTANCE_M;
/// The string directs outside the cabinet, re the body's level. Plan 9
/// says -18 dB, but the directs also stand in for the dense radiating
/// modes the 32-mode body lacks above ~1 kHz: at -18 dB the body's two
/// lowest modes sat 32 dB over the string's own spectrum, where the
/// exciters differ, and the four exciter pills sounded alike (Bram #3).
/// The Upright, whose dense residual radiates the top itself, takes its
/// directs down to -18 dB on top of this (`body::UPRIGHT_DIRECT_DB`).
/// Phase 5's zone law starts from this outside level.
pub const DIRECT_GAIN_DB: f64 = -10.0;
/// DC blocker corner (plan 3).
const DC_BLOCK_HZ: f64 = 15.0;

/// The fixed close mic.
pub struct CloseMic {
    body_delay: DelayLine,
    direct_delay: DelayLine,
    body_samples: usize,
    direct_samples: usize,
    dc_x1: f64,
    dc_y1: f64,
    dc_r: f64,
}

impl CloseMic {
    pub fn new(sample_rate: f64) -> Self {
        let nearest = BODY_DISTANCE_M.min(DIRECT_DISTANCE_M);
        let samples = |d: f64| ((d - nearest) / SPEED_OF_SOUND * sample_rate).round() as usize;
        let (body_samples, direct_samples) = (samples(BODY_DISTANCE_M), samples(DIRECT_DISTANCE_M));
        Self {
            body_delay: DelayLine::new(body_samples + 2),
            direct_delay: DelayLine::new(direct_samples + 2),
            body_samples,
            direct_samples,
            dc_x1: 0.0,
            dc_y1: 0.0,
            dc_r: (-2.0 * std::f64::consts::PI * DC_BLOCK_HZ / sample_rate).exp(),
        }
    }

    pub fn reset(&mut self) {
        self.body_delay.reset();
        self.direct_delay.reset();
        self.dc_x1 = 0.0;
        self.dc_y1 = 0.0;
    }

    /// One sample: the body's radiated signal and the direct sends (both
    /// already in the instrument's output scale), DC-blocked.
    #[inline]
    pub fn tick(&mut self, body: f64, direct: f64) -> f64 {
        let x = delayed(&mut self.body_delay, self.body_samples, body)
            + delayed(&mut self.direct_delay, self.direct_samples, direct);
        let y = x - self.dc_x1 + self.dc_r * self.dc_y1;
        self.dc_x1 = x;
        self.dc_y1 = if y.abs() < 1e-30 { 0.0 } else { y };
        y
    }
}

/// `x` from `samples` ago (`x` itself at 0).
#[inline]
fn delayed(line: &mut DelayLine, samples: usize, x: f64) -> f64 {
    if samples == 0 {
        return x;
    }
    // Read before writing: read_int(n) is then the sample written n
    // ticks ago.
    let y = line.read_int(samples) as f64;
    line.write(x as f32);
    y
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_common_delay_and_dc_is_blocked() {
        let fs = 48_000.0;
        let mut mic = CloseMic::new(fs);
        let mut body = Vec::new();
        for i in 0..200 {
            body.push(mic.tick(if i == 0 { 1.0 } else { 0.0 }, 0.0));
        }
        // Body and directs are equally far: neither is delayed (no
        // latency to report).
        let arrival = body.iter().position(|v| v.abs() > 0.5).unwrap();
        assert_eq!(arrival, 0);
        let mut last = 0.0;
        for _ in 0..48_000 {
            last = mic.tick(1.0, 1.0);
        }
        assert!(last.abs() < 1e-3, "DC must decay: {last}");
    }
}
