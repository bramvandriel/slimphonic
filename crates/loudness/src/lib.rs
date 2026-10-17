//! Loudness measurement to ITU-R BS.1770-4: K-weighting, integrated
//! loudness with both gates, true peak and sample peak. [`LoudnessMeter`]
//! takes interleaved blocks as they come and reads out at any time;
//! [`KWeighting`] is the filter alone, for a caller that wants its own
//! window (the app's momentary meter).

mod k_weighting;
mod meter;

pub use k_weighting::{k_weighting_coeffs, IirFilter, KWeighting};
pub use meter::LoudnessMeter;

#[cfg(test)]
mod k_weighting_tests;
#[cfg(test)]
mod meter_tests;
