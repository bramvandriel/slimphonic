//! The one `fft::BandPlan` the Parametric EQ's display and the Meter Bridge read their
//! `fft::BandAnalysis` with, and its two lengths.
use fft::BandPlan;

/// The short FFT: fine above the crossover and quick.
pub(crate) const SPECTRUM_FFT_SIZE: usize = 8192;
/// The long FFT, for the bass, where the short one's bins are too coarse.
pub(crate) const SPECTRUM_LOW_FFT_SIZE: usize = 32_768;
const _: () = assert!(SPECTRUM_LOW_FFT_SIZE <= crate::effects::SPECTRUM_RING_CAPACITY);

pub(crate) fn band_plan() -> &'static BandPlan {
    static PLAN: std::sync::OnceLock<BandPlan> = std::sync::OnceLock::new();
    PLAN.get_or_init(|| BandPlan::new(SPECTRUM_FFT_SIZE, SPECTRUM_LOW_FFT_SIZE))
}
