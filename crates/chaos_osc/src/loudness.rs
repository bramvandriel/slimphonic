//! ITU-R BS.1770's K-weighting, the weighting behind LUFS: what Noise's
//! slope is levelled by, so white, pink and brown sound equally loud
//! (`basic::NoiseSlope`).
//!
//! Why K and not A or ITU-R 468: A-weighting is the 40-phon contour, made
//! for quiet sounds; at a playing level it discounts the bass far more
//! than the ear does (−30 dB at 50 Hz), and would push brown noise, all
//! bass, much louder than white. ITU-R 468 is made for rating hiss (its
//! +12 dB peak at 6.3 kHz), not for how loud broadband sound is. K is a
//! gentle high-pass (−3 dB near 40 Hz, second order) and a +4 dB shelf
//! above about 2 kHz, the loudness model BS.1770 validated on broadband
//! programme at listening levels, and what loudness meters (and this
//! app's LUFS meter) use.
//!
//! The filter is `biquad`'s, the one K-weighting every loudness number in
//! the app is measured through: designed for any rate, the standard's
//! published coefficients at 48 kHz.

pub use biquad::KWeighting;
