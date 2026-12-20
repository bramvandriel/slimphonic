//! The sparse halfband used for 2x oversampling, Blackman-windowed, `N` taps: the app's master
//! hard clip (15) and the Parametric EQ's 2x path (63, flat to 18 kHz): one sample at a time on
//! a circular delay line, nothing allocated while processing. Not [`crate::HalfbandFilter`]:
//! that is a different design (DC-normalised taps, other lengths) and its output differs bit
//! for bit.

/// Taps of the default halfband: roughly -50 dB stopband.
const DEFAULT_TAPS: usize = 15;

/// Halfband coefficients of `N` taps; `gain` is 2.0 for an upsample filter (zero-stuffing
/// halves the average) or 1.0 for a downsample filter.
fn halfband_coefficients<const N: usize>(gain: f32) -> [f32; N] {
    let mut taps = [0.0_f32; N];
    let center = (N / 2) as i32;
    let window = |i: i32| -> f32 {
        let n = i + center;
        let m = (N - 1) as f32;
        0.42 - 0.5 * (2.0 * std::f32::consts::PI * n as f32 / m).cos()
            + 0.08 * (4.0 * std::f32::consts::PI * n as f32 / m).cos()
    };
    for i in 0..N as i32 {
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
pub struct SparseHalfband<const N: usize = DEFAULT_TAPS> {
    active_taps: Vec<(usize, f32)>,
    delay: [f32; N],
    pos: usize,
}

impl<const N: usize> SparseHalfband<N> {
    pub fn new(gain: f32) -> Self {
        let active_taps = halfband_coefficients::<N>(gain)
            .into_iter()
            .enumerate()
            .filter(|&(_, coeff)| coeff != 0.0)
            .collect();
        Self {
            active_taps,
            delay: [0.0; N],
            pos: 0,
        }
    }

    /// Clears the delay line. The write position stays where it is: the taps read relative to
    /// it, so a zeroed line is silent from any position.
    pub fn reset(&mut self) {
        self.delay = [0.0; N];
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        self.delay[self.pos] = x;
        let mut acc = 0.0_f32;
        for &(offset, coeff) in &self.active_taps {
            // `offset` steps back from `pos`, wrapping.
            let idx = (self.pos + N - offset) % N;
            acc += coeff * self.delay[idx];
        }
        self.pos = (self.pos + 1) % N;
        acc
    }

    /// Takes a sample in without computing the output: for the sample a decimator throws away.
    #[inline]
    fn push(&mut self, x: f32) {
        self.delay[self.pos] = x;
        self.pos = (self.pos + 1) % N;
    }
}

#[cfg(test)]
#[path = "sparse_halfband_tests.rs"]
mod tests;

/// One doubling stage: an upsample filter and a downsample filter of `N` taps.
pub struct HalfbandStage<const N: usize = DEFAULT_TAPS> {
    up: SparseHalfband<N>,
    down: SparseHalfband<N>,
}

impl<const N: usize> Default for HalfbandStage<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> HalfbandStage<N> {
    /// Group delay of the stage in base-rate frames: each halfband delays `(N - 1) / 2`
    /// samples at the 2x rate, and the up and down pair sum to `(N - 1) / 2` at the base rate.
    pub const LATENCY_FRAMES: u32 = (N as u32 - 1) / 2;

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
            *out_j = self.down.process(in_2x[2 * j]);
            self.down.push(in_2x[2 * j + 1]);
        }
    }
}
