//! Loudness measurement to ITU-R BS.1770-4: K-weighting, integrated
//! loudness with both gates, true peak and sample peak, plus EBU Tech 3341
//! short-term loudness and Tech 3342 loudness range. [`LoudnessMeter`]
//! takes interleaved blocks as they come and reads out at any time;
//! [`KWeighting`] is the filter alone, for a caller that wants its own
//! window (the app's momentary meter); [`TruePeak`] is the interpolator
//! alone; [`lufs`], [`short_term`], [`max_short_term`] and
//! [`loudness_range`] are pure functions over mean squares.

mod iir;
mod meter;
mod range;
mod true_peak;

pub use biquad::KWeighting;
pub use iir::IirFilter;
pub use meter::{lufs, LoudnessMeter};
pub use range::{loudness_range, max_short_term, short_term};
pub use true_peak::TruePeak;

#[cfg(test)]
mod meter_tests;
#[cfg(test)]
mod range_tests;
#[cfg(test)]
mod true_peak_tests;
