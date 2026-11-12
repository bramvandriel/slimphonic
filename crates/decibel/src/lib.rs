//! The one decibel/gain conversion: amplitude dB (`20·log10`, -6.02 dB is half
//! the amplitude), for every crate, plugin and the app.
//!
//! Special values, the same in both float widths:
//! - dB to gain: `-inf` gives exactly `0.0`, `NaN` stays `NaN`, a very large dB
//!   overflows to `+inf` (above about 770 dB for `f32`). No silence floor: a
//!   caller whose range has a silent bottom maps it to 0 itself.
//! - gain to dB: `0.0` and any negative gain give `-inf` (a gain has no level
//!   below silence; pass a magnitude), `NaN` stays `NaN`. A caller that must not
//!   see `-inf` (a knee computation, an `inf - inf`) uses [`gain_to_db_floored`].

use std::f64::consts::LN_10;

/// `10^(db/20)` as `exp(db · ln10/20)`. The exponent is formed in `f64` even for
/// `f32` callers: `exp` multiplies the exponent's rounding error by its size, so
/// an `f32` exponent would be off by about 1e-6 at -96 dB.
pub fn db_to_gain_f64(db: f64) -> f64 {
    (db * (LN_10 / 20.0)).exp()
}

/// [`db_to_gain_f64`] for an `f32` level, rounded once at the end.
pub fn db_to_gain(db: f32) -> f32 {
    db_to_gain_f64(f64::from(db)) as f32
}

/// `20·log10(gain)`; `0` and below give `-inf`.
pub fn gain_to_db_f64(gain: f64) -> f64 {
    if gain <= 0.0 {
        f64::NEG_INFINITY
    } else {
        20.0 * gain.log10()
    }
}

/// [`gain_to_db_f64`] in `f32`. `log10` does not amplify its argument's error,
/// so `f32` loses nothing here, and the detectors call this per sample.
pub fn gain_to_db(gain: f32) -> f32 {
    if gain <= 0.0 {
        f32::NEG_INFINITY
    } else {
        20.0 * gain.log10()
    }
}

/// [`gain_to_db`] with silence at `floor_db` instead of `-inf` (a gain quieter than
/// the floor reads as the floor).
pub fn gain_to_db_floored(gain: f32, floor_db: f32) -> f32 {
    gain_to_db(gain).max(floor_db)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64, rel: f64) -> bool {
        (a - b).abs() <= rel * b.abs()
    }

    #[test]
    fn known_values_convert_both_ways() {
        assert_eq!(db_to_gain(0.0), 1.0);
        assert_eq!(db_to_gain(20.0), 10.0);
        assert_eq!(db_to_gain(-20.0), 0.1);
        assert!(close(f64::from(db_to_gain(-6.0206)), 0.5, 1e-6));
        assert_eq!(gain_to_db(1.0), 0.0);
        assert_eq!(gain_to_db(10.0), 20.0);
        assert!(close(f64::from(gain_to_db(0.5)), -6.0206, 1e-5));
        assert_eq!(db_to_gain_f64(0.0), 1.0);
        assert!(close(db_to_gain_f64(20.0), 10.0, 1e-15));
        assert_eq!(gain_to_db_f64(0.1), -20.0);
    }

    #[test]
    fn a_gain_survives_the_round_trip_within_a_millionth_from_minus_120_to_plus_40_db() {
        let mut db = -120.0f32;
        while db <= 40.0 {
            let gain = db_to_gain(db);
            let back = db_to_gain(gain_to_db(gain));
            assert!(close(f64::from(back), f64::from(gain), 1e-6), "{db} dB");
            let wide = db_to_gain_f64(gain_to_db_f64(db_to_gain_f64(f64::from(db))));
            assert!(close(wide, db_to_gain_f64(f64::from(db)), 1e-12), "{db} dB");
            db += 0.37;
        }
    }

    #[test]
    fn the_f32_gain_is_the_correctly_rounded_one_even_far_below_zero() {
        // 10^(-96/20) = 1.5848931924611136e-5; an f32 exponent misses by ~6e-7.
        let exact = 1.584_893_192_461_113_6e-5_f64;
        assert_eq!(db_to_gain(-96.0), exact as f32);
    }

    #[test]
    fn silence_and_non_numbers_follow_the_documented_rules() {
        assert_eq!(db_to_gain(f32::NEG_INFINITY), 0.0);
        assert_eq!(db_to_gain_f64(f64::NEG_INFINITY), 0.0);
        assert!(db_to_gain(f32::NAN).is_nan());
        assert_eq!(db_to_gain(1000.0), f32::INFINITY);
        assert_eq!(gain_to_db(0.0), f32::NEG_INFINITY);
        assert_eq!(gain_to_db(-0.5), f32::NEG_INFINITY);
        assert_eq!(gain_to_db_f64(0.0), f64::NEG_INFINITY);
        assert!(gain_to_db(f32::NAN).is_nan());
        assert_eq!(gain_to_db_floored(0.0, -144.0), -144.0);
        assert_eq!(gain_to_db_floored(1e-9, -144.0), -144.0);
        assert_eq!(gain_to_db_floored(0.5, -144.0), gain_to_db(0.5));
    }
}
