//! Band levels from a short and a long FFT over the newest samples, cross-faded. Samples in,
//! numbers out; the caller owns the columns, the tilt and the drawing.
/// The short FFT: fine above the crossover and quick.
pub(crate) const SPECTRUM_FFT_SIZE: usize = 8192;
/// The long FFT, for the bass, where the short one's bins are too coarse.
pub(crate) const SPECTRUM_LOW_FFT_SIZE: usize = 32_768;
const _: () = assert!(SPECTRUM_LOW_FFT_SIZE <= crate::effects::SPECTRUM_RING_CAPACITY);
/// The two FFTs are cross-faded in power over these frequencies rather than switched at one: the
/// long window moves four times slower and averages four times as many values per band, so a hard
/// switch drew a visible seam in movement and height. The fade starts where the short FFT can
/// resolve a column on its own (`MIN_BAND_BINS` bins).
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
        let window = fft::hann_window(n);
        Self {
            enbw_bins: fft::equivalent_noise_bandwidth_bins(&window),
            twiddles: fft::precompute_twiddles(n),
            window,
        }
    }

    fn band_powers(&self, samples: &[f32], sample_rate: f32) -> BandPowers {
        let power = fft::power_spectrum_with_twiddles(samples, &self.window, &self.twiddles);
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

fn fft_plan() -> &'static FftPlan {
    static PLAN: std::sync::OnceLock<FftPlan> = std::sync::OnceLock::new();
    PLAN.get_or_init(|| FftPlan::new(SPECTRUM_FFT_SIZE))
}

fn low_fft_plan() -> &'static FftPlan {
    static PLAN: std::sync::OnceLock<FftPlan> = std::sync::OnceLock::new();
    PLAN.get_or_init(|| FftPlan::new(SPECTRUM_LOW_FFT_SIZE))
}

/// Both FFTs' band powers for one block, readable at any frequency.
pub(crate) struct BandAnalysis {
    short: BandPowers,
    /// Present once the buffer holds a long FFT's worth; the short one covers the bass until then.
    long: Option<BandPowers>,
}

impl BandAnalysis {
    /// From the first `n` of `samples` (a `SPECTRUM_LOW_FFT_SIZE` buffer `SpectrumTap::copy_latest`
    /// fills oldest-first from the start). `None` until a short FFT's worth has arrived.
    pub(crate) fn new(samples: &[f32], n: usize, sample_rate: f32) -> Option<Self> {
        if n < SPECTRUM_FFT_SIZE {
            return None;
        }
        // The newest `SPECTRUM_FFT_SIZE` samples end at `n`, not at the buffer's end, until the
        // tap has filled it.
        let short = fft_plan().band_powers(&samples[n - SPECTRUM_FFT_SIZE..n], sample_rate);
        let long =
            (n >= SPECTRUM_LOW_FFT_SIZE).then(|| low_fft_plan().band_powers(samples, sample_rate));
        Some(Self { short, long })
    }

    /// The linear power in the `DISPLAY_SMOOTHING_OCTAVES` band around `freq_hz`, the two FFTs
    /// cross-faded.
    pub(crate) fn power_at(&self, freq_hz: f32) -> f32 {
        let half = 2f32.powf(DISPLAY_SMOOTHING_OCTAVES / 2.0);
        self.blend(freq_hz, freq_hz / half, freq_hz * half)
    }

    /// The linear power between `lo_hz` and `hi_hz`, the two FFTs cross-faded at the band's
    /// geometric centre: what a third-octave or a twelfth-octave band holds.
    pub(crate) fn power_between(&self, lo_hz: f32, hi_hz: f32) -> f32 {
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
    pub(crate) fn level_db_at(&self, freq_hz: f32) -> f32 {
        10.0 * self.power_at(freq_hz).max(1e-12).log10()
    }
}

#[cfg(test)]
mod tests;
