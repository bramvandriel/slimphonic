//! Band levels from a short and a long FFT over the newest samples, cross-faded. Samples in,
//! numbers out; the caller owns the columns, the tilt and the drawing.
/// The two FFTs are cross-faded in power over these frequencies rather than switched at one: the
/// long window moves four times slower and averages four times as many values per band, so a hard
/// switch drew a visible seam in movement and height. Chosen for 8192 and 32,768 samples, where
/// the fade starts once the short FFT can resolve a column on its own (`MIN_BAND_BINS` bins); it
/// does not move with a plan's lengths.
const CROSSOVER_LOW_HZ: f32 = 300.0;
const CROSSOVER_HIGH_HZ: f32 = 800.0;
/// A band is this wide around its frequency (a Pro-Q-style 1/24-octave smoothing).
const DISPLAY_SMOOTHING_OCTAVES: f32 = 1.0 / 24.0;
/// The narrowest band, in bins, where 1/24 octave is narrower than the FFT can resolve: wide
/// enough to take in a tone's whole Hann main lobe wherever it falls between bins, so a tone reads
/// its true level there too, not one bin's scalloped share of it.
const MIN_BAND_BINS: f32 = 3.0;

/// A window and twiddles for one FFT length, computed once.
struct FftPlan {
    window: Vec<f32>,
    twiddles: Vec<(f32, f32)>,
    enbw_bins: f32,
}

impl FftPlan {
    fn new(n: usize) -> Self {
        let window = crate::hann_window(n);
        Self {
            enbw_bins: crate::equivalent_noise_bandwidth_bins(&window),
            twiddles: crate::precompute_twiddles(n),
            window,
        }
    }

    fn band_powers(&self, samples: &[f32], sample_rate: f32) -> BandPowers {
        let power = crate::power_spectrum_with_twiddles(samples, &self.window, &self.twiddles);
        let mut cumulative = Vec::with_capacity(power.len() + 1);
        let mut sum = 0.0f64;
        cumulative.push(0.0);
        for &p in &power {
            sum += p as f64;
            cumulative.push(sum);
        }
        BandPowers {
            cumulative,
            bin_hz: sample_rate / samples.len() as f32,
            enbw_bins: self.enbw_bins,
        }
    }
}

/// The short and the long FFT a [`BandAnalysis`] runs. Build one per pair of lengths and keep it.
pub struct BandPlan {
    /// Fine above the crossover and quick.
    short: FftPlan,
    /// For the bass, where the short one's bins are too coarse.
    long: FftPlan,
}

impl BandPlan {
    /// Panics unless both lengths are powers of two and `short_len <= long_len`; equal lengths
    /// mean one FFT.
    pub fn new(short_len: usize, long_len: usize) -> Self {
        assert!(short_len.is_power_of_two() && long_len.is_power_of_two());
        assert!(short_len <= long_len);
        Self {
            short: FftPlan::new(short_len),
            long: FftPlan::new(long_len),
        }
    }
}

/// One FFT's power spectrum, ready to read the power in any band in
/// O(1). A band's power is its bins' summed power over the window's
/// ENBW: the same number for a tone (whose power spreads over ENBW bins)
/// and for noise (whose per-bin power grows with bin width), so both FFT
/// sizes agree on any material and pink noise reads flat.
struct BandPowers {
    /// Running sum of bin powers, `f64` so a quiet treble band isn't lost
    /// subtracting two large sums that include a loud bass.
    cumulative: Vec<f64>,
    bin_hz: f32,
    enbw_bins: f32,
}

impl BandPowers {
    /// The summed power up to `bin` (fractional; bin `k` spans
    /// `k - 0.5..k + 0.5`), linear within a bin so a band edge sliding
    /// across one changes the total smoothly.
    fn cumulative_at(&self, bin: f32) -> f64 {
        let bins = self.cumulative.len() - 1;
        let u = (bin + 0.5).clamp(0.0, bins as f32);
        let k = (u.floor() as usize).min(bins - 1);
        let below = self.cumulative[k];
        below + (self.cumulative[k + 1] - below) * (u - k as f32) as f64
    }

    /// The power between `lo_hz` and `hi_hz`, widened evenly to `MIN_BAND_BINS` where it is
    /// narrower.
    fn between(&self, lo_hz: f32, hi_hz: f32) -> f32 {
        let mut lo = lo_hz / self.bin_hz;
        let mut hi = hi_hz / self.bin_hz;
        let pad = (MIN_BAND_BINS - (hi - lo)) / 2.0;
        if pad > 0.0 {
            lo -= pad;
            hi += pad;
        }
        ((self.cumulative_at(hi) - self.cumulative_at(lo)) / self.enbw_bins as f64) as f32
    }
}

/// How much of a band at `freq_hz` comes from the short FFT: none
/// below the crossover, all above, a smoothstep in log frequency between.
fn short_fft_weight(freq_hz: f32) -> f32 {
    let t = ((freq_hz / CROSSOVER_LOW_HZ).log2() / (CROSSOVER_HIGH_HZ / CROSSOVER_LOW_HZ).log2())
        .clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Both FFTs' band powers for one block, readable at any frequency.
pub struct BandAnalysis {
    short: BandPowers,
    /// Present once the buffer holds a long FFT's worth; the short one covers the bass until then.
    long: Option<BandPowers>,
}

impl BandAnalysis {
    /// From the newest samples of `samples[..n]` (oldest first), however long the buffer is. `None`
    /// while `n` is below the plan's short length; from there up to the long length only the
    /// short FFT is read, in the bass too.
    pub fn new(plan: &BandPlan, samples: &[f32], n: usize, sample_rate: f32) -> Option<Self> {
        let (short_len, long_len) = (plan.short.window.len(), plan.long.window.len());
        if n < short_len {
            return None;
        }
        let newest = |fft: &FftPlan, len: usize| fft.band_powers(&samples[n - len..n], sample_rate);
        Some(Self {
            short: newest(&plan.short, short_len),
            long: (n >= long_len && long_len > short_len).then(|| newest(&plan.long, long_len)),
        })
    }

    /// The linear power in the `DISPLAY_SMOOTHING_OCTAVES` band around `freq_hz`, the two FFTs
    /// cross-faded.
    pub fn power_at(&self, freq_hz: f32) -> f32 {
        let half = 2f32.powf(DISPLAY_SMOOTHING_OCTAVES / 2.0);
        self.blend(freq_hz, freq_hz / half, freq_hz * half)
    }

    /// The linear power between `lo_hz` and `hi_hz`, the two FFTs cross-faded at the band's
    /// geometric centre: what a third-octave or a twelfth-octave band holds.
    pub fn power_between(&self, lo_hz: f32, hi_hz: f32) -> f32 {
        self.blend((lo_hz * hi_hz).sqrt(), lo_hz, hi_hz)
    }

    fn blend(&self, centre_hz: f32, lo_hz: f32, hi_hz: f32) -> f32 {
        let w = if self.long.is_some() {
            short_fft_weight(centre_hz)
        } else {
            1.0
        };
        let mut power = 0.0;
        if w > 0.0 {
            power += w * self.short.between(lo_hz, hi_hz);
        }
        if let Some(long) = self.long.as_ref().filter(|_| w < 1.0) {
            power += (1.0 - w) * long.between(lo_hz, hi_hz);
        }
        power
    }

    /// `power_at` in dB, floored at -120 dB so silence is a number, never `-inf`.
    pub fn level_db_at(&self, freq_hz: f32) -> f32 {
        10.0 * self.power_at(freq_hz).max(1e-12).log10()
    }
}

#[cfg(test)]
mod tests;
