//! Loudness measurement to ITU-R BS.1770-4: K-weighting, integrated
//! loudness with both gates, true peak and sample peak, plus EBU Tech 3341
//! short-term loudness and Tech 3342 loudness range. [`LoudnessMeter`]
//! takes interleaved blocks as they come and reads out at any time;
//! [`KWeighting`] is the filter alone, for a caller that wants its own
//! window (the app's momentary meter); [`SubBlocks`] is the 100 ms
//! K-weighted accumulator both meters share; [`TruePeak`] is the interpolator
//! alone; [`lufs`] and [`short_term`] are pure functions over mean squares. The meter keeps
//! fixed-size histograms of its blocks and windows: its memory and the cost of a reading are
//! constant.

mod histogram;
mod iir;
mod meter;
mod range;
mod sub_blocks;
mod true_peak;

pub use biquad::KWeighting;
pub use iir::IirFilter;
pub use meter::{lufs, LoudnessMeter};
pub use range::short_term;
pub use sub_blocks::SubBlocks;
pub use true_peak::TruePeak;

#[cfg(test)]
mod meter_tests;
#[cfg(test)]
mod range_tests;
#[cfg(test)]
mod sub_blocks_tests;
#[cfg(test)]
mod true_peak_tests;
