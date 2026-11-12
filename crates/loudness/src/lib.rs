//! Loudness measurement to ITU-R BS.1770-4: K-weighting, integrated
//! loudness with both gates, true peak and sample peak. [`LoudnessMeter`]
//! takes interleaved blocks as they come and reads out at any time;
//! [`KWeighting`] is the filter alone, for a caller that wants its own
//! window (the app's momentary meter).

mod iir;
mod meter;

pub use biquad::KWeighting;
pub use iir::IirFilter;
pub use meter::LoudnessMeter;

#[cfg(test)]
mod meter_tests;
