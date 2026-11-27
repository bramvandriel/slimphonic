//! The fixed 15-tap Blackman-windowed halfband used for 2x oversampling by the app's
//! master hard clip and the Parametric EQ's 2x path: one sample at a time on a circular delay
//! line, nothing allocated. Not [`crate::HalfbandFilter`]: that is a different design (DC-
//! normalised taps, other lengths) and its output differs bit for bit.

/// Taps per halfband (odd). 15 gives roughly -50 dB stopband with a Blackman window.
const HALFBAND_TAPS: usize = 15;

/// Nonzero taps for `HALFBAND_TAPS = 15`: the center plus 8 odd offsets.
/// `SparseHalfband::new` asserts the count.
const ACTIVE_HALFBAND_TAPS: usize = 9;

/// Group delay of one 2x stage in base-rate frames: each halfband delays
/// `(HALFBAND_TAPS - 1) / 2 = 7` samples at the 2x rate, and the up and down pair sum to 7
/// at the base rate.
pub const STAGE_LATENCY_FRAMES: u32 = 7;

/// Halfband coefficients; `gain` is 2.0 for an upsample filter (zero-stuffing
/// halves the average) or 1.0 for a downsample filter.
fn halfband_coefficients(gain: f32) -> [f32; HALFBAND_TAPS] {
    let mut taps = [0.0_f32; HALFBAND_TAPS];
    let center = (HALFBAND_TAPS / 2) as i32;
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
            // Even offsets of an ideal halfband sinc are zero.
            0.0
        } else {
            // sin(pi*k/2) for odd k alternates +1, -1, -1, +1, +1, -1, ...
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

/// One halfband filter's state: a circular delay line plus only the nonzero taps as
/// `(offset, coefficient)`.
pub struct SparseHalfband {
    active_taps: [(usize, f32); ACTIVE_HALFBAND_TAPS],
    delay: [f32; HALFBAND_TAPS],
    pos: usize,
}

impl SparseHalfband {
    pub fn new(gain: f32) -> Self {
        let taps = halfband_coefficients(gain);
        let mut active_taps = [(0usize, 0.0f32); ACTIVE_HALFBAND_TAPS];
        let mut count = 0;
        for (offset, &coeff) in taps.iter().enumerate() {
            if coeff != 0.0 {
                assert!(
                    count < ACTIVE_HALFBAND_TAPS,
                    "more nonzero halfband taps than ACTIVE_HALFBAND_TAPS expects: update the constant"
                );
                active_taps[count] = (offset, coeff);
                count += 1;
            }
        }
        assert_eq!(
            count, ACTIVE_HALFBAND_TAPS,
            "fewer nonzero halfband taps than ACTIVE_HALFBAND_TAPS expects: update the constant"
        );
        Self {
            active_taps,
            delay: [0.0; HALFBAND_TAPS],
            pos: 0,
        }
    }

    /// Clears the delay line. The write position stays where it is: the taps read relative to
    /// it, so a zeroed line is silent from any position.
    pub fn reset(&mut self) {
        self.delay = [0.0; HALFBAND_TAPS];
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        self.delay[self.pos] = x;
        let mut acc = 0.0_f32;
        for &(offset, coeff) in &self.active_taps {
            // `offset` steps back from `pos`, wrapping.
            let idx = (self.pos + HALFBAND_TAPS - offset) % HALFBAND_TAPS;
            acc += coeff * self.delay[idx];
        }
        self.pos = (self.pos + 1) % HALFBAND_TAPS;
        acc
    }
}

/// One doubling stage: an upsample filter and a downsample filter.
pub struct HalfbandStage {
    up: SparseHalfband,
    down: SparseHalfband,
}

impl Default for HalfbandStage {
    fn default() -> Self {
        Self::new()
    }
}

impl HalfbandStage {
    pub fn new() -> Self {
        Self {
            up: SparseHalfband::new(2.0),
            down: SparseHalfband::new(1.0),
        }
    }

    /// Clears both delay lines.
    pub fn reset(&mut self) {
        self.up.reset();
        self.down.reset();
    }

    /// Upsamples `input` (length `n`) into `out_2x` (length `2n`): zero-stuffed and lowpassed.
    #[inline]
    pub fn upsample(&mut self, input: &[f32], out_2x: &mut [f32]) {
        debug_assert_eq!(out_2x.len(), input.len() * 2);
        for (j, &x) in input.iter().enumerate() {
            out_2x[2 * j] = self.up.process(x);
            out_2x[2 * j + 1] = self.up.process(0.0);
        }
    }

    /// Downsamples `in_2x` (length `2n`) into `out` (length `n`): lowpass, then decimate.
    #[inline]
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
    fn the_shared_halfband_resets_to_silence() {
        let mut stage = HalfbandStage::new();
        let mut scratch = vec![0.0_f32; 200];
        stage.upsample(&[0.9; 100], &mut scratch);
        stage.reset();
        let mut out = vec![1.0_f32; 64];
        stage.upsample(&[0.0; 32], &mut out);
        assert!(out.iter().all(|&s| s == 0.0));
        let mut down = vec![1.0_f32; 32];
        stage.downsample(&[0.0; 64], &mut down);
        assert!(down.iter().all(|&s| s == 0.0));
    }

    #[test]
    fn a_reset_stage_matches_a_new_one() {
        let mut used = HalfbandStage::new();
        let mut scratch = vec![0.0_f32; 128];
        used.upsample(&[0.7; 64], &mut scratch);
        used.reset();
        let mut fresh = HalfbandStage::new();
        let (mut a, mut b) = (vec![0.0_f32; 16], vec![0.0_f32; 16]);
        used.upsample(&[0.4; 8], &mut a);
        fresh.upsample(&[0.4; 8], &mut b);
        // Same arithmetic from a different write position: the filter only reads relative to it.
        assert_eq!(a, b);
    }

    #[test]
    fn a_tone_well_below_nyquist_round_trips_at_unity_gain_with_the_stage_latency() {
        let mut stage = HalfbandStage::new();
        let n = 512;
        let input: Vec<f32> = (0..n).map(|i| (i as f32 * 0.05).sin()).collect();
        let mut up = vec![0.0_f32; n * 2];
        stage.upsample(&input, &mut up);
        let mut down = vec![0.0_f32; n];
        stage.downsample(&up, &mut down);
        let delay = STAGE_LATENCY_FRAMES as usize;
        // `i` feeds the expected-value formula.
        #[allow(clippy::needless_range_loop)]
        for i in 200..n - 10 {
            let expected = ((i - delay) as f32 * 0.05).sin();
            assert!((down[i] - expected).abs() < 0.05, "sample {i}");
        }
    }
}
