//! A single 2x-oversampling stage (upsample, process at double rate,
//! downsample) so the biquad cascade can run at twice the session rate
//! when a band nears Nyquist. The same halfband-FIR design as
//! `src/oversampling.rs`, trimmed to one fixed 2x stage; this crate
//! depends on nothing from the binary.

const HALFBAND_TAPS: usize = 15;
/// Nonzero taps for an ideal 15-tap halfband: the center plus every odd
/// offset; `HalfbandFilter::new` asserts the count.
const ACTIVE_HALFBAND_TAPS: usize = 9;

/// Each halfband stage's group delay is `(HALFBAND_TAPS - 1) / 2 = 7`
/// samples at the 2x rate, so the two stages sum to exactly 7
/// original-rate samples. Reported via `clap.latency` when active.
pub const OVERSAMPLE_LATENCY_SAMPLES: u32 = 7;

fn halfband_coefficients(gain: f32) -> [f32; HALFBAND_TAPS] {
    let mut taps = [0.0_f32; HALFBAND_TAPS];
    let center = (HALFBAND_TAPS / 2) as i32;
    // Blackman window: strong stopband attenuation, well worth the
    // (fixed, one-time) cost of computing it for a filter this short.
    let window = |i: i32| -> f32 {
        let n = i + center;
        let m = (HALFBAND_TAPS - 1) as f32;
        0.42 - 0.5 * (2.0 * std::f32::consts::PI * n as f32 / m).cos()
            + 0.08 * (4.0 * std::f32::consts::PI * n as f32 / m).cos()
    };
    for i in 0..HALFBAND_TAPS as i32 {
        let k = i - center;
        let tap = if k == 0 {
            0.5
        } else if k % 2 == 0 {
            0.0
        } else {
            let sign = if (k / 2 + if k > 0 { 0 } else { 1 }) % 2 == 0 {
                1.0
            } else {
                -1.0
            };
            sign / (std::f32::consts::PI * k as f32 / 2.0) * 0.5
        };
        taps[i as usize] = tap * window(k) * gain;
    }
    taps
}

/// One halfband filter's state: a circular delay line plus only the
/// nonzero taps as `(offset, coefficient)`.
struct HalfbandFilter {
    active_taps: [(usize, f32); ACTIVE_HALFBAND_TAPS],
    delay: [f32; HALFBAND_TAPS],
    pos: usize,
}

impl HalfbandFilter {
    fn new(gain: f32) -> Self {
        let taps = halfband_coefficients(gain);
        let mut active_taps = [(0usize, 0.0f32); ACTIVE_HALFBAND_TAPS];
        let mut count = 0;
        for (offset, &coeff) in taps.iter().enumerate() {
            if coeff != 0.0 {
                assert!(
                    count < ACTIVE_HALFBAND_TAPS,
                    "more nonzero halfband taps than ACTIVE_HALFBAND_TAPS expects"
                );
                active_taps[count] = (offset, coeff);
                count += 1;
            }
        }
        assert_eq!(
            count, ACTIVE_HALFBAND_TAPS,
            "fewer nonzero halfband taps than ACTIVE_HALFBAND_TAPS expects"
        );
        Self {
            active_taps,
            delay: [0.0; HALFBAND_TAPS],
            pos: 0,
        }
    }

    fn reset(&mut self) {
        self.delay = [0.0; HALFBAND_TAPS];
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        self.delay[self.pos] = x;
        let mut acc = 0.0_f32;
        for &(offset, coeff) in &self.active_taps {
            let idx = (self.pos + HALFBAND_TAPS - offset) % HALFBAND_TAPS;
            acc += coeff * self.delay[idx];
        }
        self.pos = (self.pos + 1) % HALFBAND_TAPS;
        acc
    }
}

/// One channel's 2x upsample/downsample pair; the band cascade runs on
/// the upsampled signal between the two calls.
pub struct Oversample2x {
    up: HalfbandFilter,
    down: HalfbandFilter,
}

impl Oversample2x {
    pub fn new() -> Self {
        Self {
            up: HalfbandFilter::new(2.0),
            down: HalfbandFilter::new(1.0),
        }
    }

    /// Clears both delay lines when oversampling re-engages after a
    /// bypassed stretch, so the cascade doesn't convolve against stale
    /// history; the first samples are a short settling ramp.
    pub fn reset(&mut self) {
        self.up.reset();
        self.down.reset();
    }

    /// Upsamples `input` (length `n`) into `out_2x` (length `2n`,
    /// zero-stuffed and lowpass-filtered).
    pub fn upsample(&mut self, input: &[f32], out_2x: &mut [f32]) {
        debug_assert_eq!(out_2x.len(), input.len() * 2);
        for (j, &x) in input.iter().enumerate() {
            out_2x[2 * j] = self.up.process(x);
            out_2x[2 * j + 1] = self.up.process(0.0);
        }
    }

    /// Downsamples `in_2x` (length `2n`) into `out` (length `n`): lowpass
    /// then decimate.
    pub fn downsample(&mut self, in_2x: &[f32], out: &mut [f32]) {
        debug_assert_eq!(in_2x.len(), out.len() * 2);
        for (j, out_j) in out.iter_mut().enumerate() {
            let filtered = self.down.process(in_2x[2 * j]);
            let _ = self.down.process(in_2x[2 * j + 1]);
            *out_j = filtered;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quiet_dc_signal_survives_the_round_trip_at_roughly_unity_gain() {
        let mut os = Oversample2x::new();
        let input = vec![0.3_f32; 200];
        let mut up = vec![0.0_f32; 400];
        os.upsample(&input, &mut up);
        let mut down = vec![0.0_f32; 200];
        os.downsample(&up, &mut down);
        // The first samples are still ramping up from the zero delay line.
        let settled = &down[100..];
        let mean: f32 = settled.iter().sum::<f32>() / settled.len() as f32;
        assert!(
            (mean - 0.3).abs() < 0.02,
            "expected ~0.3 (unity gain) once settled, got {mean}"
        );
    }

    #[test]
    fn a_tone_well_below_nyquist_round_trips_with_low_distortion() {
        let mut os = Oversample2x::new();
        let n = 512;
        let input: Vec<f32> = (0..n).map(|i| (i as f32 * 0.05).sin()).collect();
        let mut up = vec![0.0_f32; n * 2];
        os.upsample(&input, &mut up);
        let mut down = vec![0.0_f32; n];
        os.downsample(&up, &mut down);
        // Compare the settled tail against the tone delayed by the known
        // group delay.
        let delay = OVERSAMPLE_LATENCY_SAMPLES as usize;
        // `i` feeds the expected-value formula, so `enumerate()` wouldn't
        // simplify this.
        #[allow(clippy::needless_range_loop)]
        for i in 200..n - 10 {
            let expected = (((i - delay) as f32) * 0.05).sin();
            assert!(
                (down[i] - expected).abs() < 0.05,
                "sample {i}: got {}, expected ~{expected}",
                down[i]
            );
        }
    }

    #[test]
    fn reset_clears_state_so_a_fresh_start_matches_a_new_instance() {
        let mut os = Oversample2x::new();
        let warm_up = vec![0.7_f32; 64];
        let mut scratch = vec![0.0_f32; 128];
        os.upsample(&warm_up, &mut scratch);
        os.reset();

        let mut fresh = Oversample2x::new();
        let probe = vec![0.4_f32; 8];
        let mut out_reset = vec![0.0_f32; 16];
        let mut out_fresh = vec![0.0_f32; 16];
        os.upsample(&probe, &mut out_reset);
        fresh.upsample(&probe, &mut out_fresh);
        assert_eq!(
            out_reset, out_fresh,
            "a reset filter should behave identically to a brand new one"
        );
    }
}
