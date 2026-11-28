//! The vertical display law of every waveform the app draws.
//!
//! A waveform drawn linearly hides a quiet recording: a take at -40 dB is a 1 % sliver.
//! Every drawing site turns a normalised peak (|sample| in 0..1, after any clip gain) into a
//! share of the half height through [`height`], so the law lives here and nowhere else.
//! **Changing [`DEFAULT`] changes every waveform in the app**: set it to `Scale::Linear`
//! (or `Scale::Decibel`) to revert them all in one line.

/// How a peak becomes a height.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scale {
    /// The peak itself.
    Linear,
    /// The square root of the peak: -40 dB draws 10 %, -20 dB 32 %.
    SquareRoot,
    /// Linear in dB from [`DECIBEL_FLOOR_DB`] (nothing) up to 0 dB (the full height).
    Decibel,
}

/// The law every waveform in the app is drawn with (Bram, 2026-11-28: the square root).
pub const DEFAULT: Scale = Scale::SquareRoot;

/// Where [`Scale::Decibel`] draws nothing.
pub const DECIBEL_FLOOR_DB: f32 = -48.0;

impl Scale {
    /// The height share of a peak: 0 at 0, 1 at 1, monotonic, above 1 for a peak above 1
    /// (callers clip to their rect), 0 for NaN. The sign of `peak` is ignored; see [`signed`].
    pub fn height(self, peak: f32) -> f32 {
        let peak = peak.abs();
        if peak.is_nan() {
            return 0.0;
        }
        match self {
            Scale::Linear => peak,
            Scale::SquareRoot => peak.sqrt(),
            Scale::Decibel => {
                let db = 20.0 * peak.log10();
                if db <= DECIBEL_FLOOR_DB {
                    0.0
                } else {
                    1.0 + db / -DECIBEL_FLOOR_DB
                }
            }
        }
    }

    /// [`Scale::height`] of a signed sample, keeping its sign (odd-symmetric).
    pub fn signed(self, sample: f32) -> f32 {
        self.height(sample).copysign(sample)
    }

    /// The inverse of [`Scale::height`]: the peak a drawn height share stands for, so a drag
    /// handle sitting on a gain curve over a waveform turns a pointer position back into the
    /// gain. A height at or below 0 (or NaN) is 0; for [`Scale::Decibel`], where every peak
    /// under the floor draws 0, that is the one answer.
    pub fn gain_at(self, height: f32) -> f32 {
        if height.is_nan() || height <= 0.0 {
            return 0.0;
        }
        match self {
            Scale::Linear => height,
            Scale::SquareRoot => height * height,
            Scale::Decibel => 10.0_f32.powf((height - 1.0) * -DECIBEL_FLOOR_DB / 20.0),
        }
    }
}

/// The height share of `peak` under [`DEFAULT`].
pub fn height(peak: f32) -> f32 {
    DEFAULT.height(peak)
}

/// The height share of a signed sample under [`DEFAULT`].
pub fn signed(sample: f32) -> f32 {
    DEFAULT.signed(sample)
}

/// The peak a height share stands for under [`DEFAULT`] (the inverse of [`height`]).
pub fn gain_at(height: f32) -> f32 {
    DEFAULT.gain_at(height)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Scale; 3] = [Scale::Linear, Scale::SquareRoot, Scale::Decibel];

    fn amp(db: f32) -> f32 {
        10.0_f32.powf(db / 20.0)
    }

    #[test]
    fn the_default_is_the_square_root_by_bram_on_2026_11_28() {
        // Changing this reverts every waveform in the app: do it on purpose.
        assert_eq!(DEFAULT, Scale::SquareRoot);
    }

    #[test]
    fn the_free_functions_follow_the_default() {
        assert_eq!(height(0.25), DEFAULT.height(0.25));
        assert_eq!(signed(-0.25), DEFAULT.signed(-0.25));
    }

    #[test]
    fn linear_is_the_identity() {
        for db in [-40.0, -20.0, -6.0, 0.0, 6.0] {
            assert!((Scale::Linear.height(amp(db)) - amp(db)).abs() < 1e-6);
        }
    }

    #[test]
    fn square_root_draws_quiet_peaks_taller() {
        let at = |db: f32| Scale::SquareRoot.height(amp(db));
        assert!((at(-40.0) - 0.1).abs() < 1e-4);
        assert!((at(-20.0) - 0.3162).abs() < 1e-3);
        assert!((at(-6.0) - 0.7079).abs() < 1e-3);
        assert!((at(0.0) - 1.0).abs() < 1e-6);
        assert!((at(6.0) - 1.4125).abs() < 1e-3);
    }

    #[test]
    fn decibel_is_linear_in_db_from_the_floor() {
        let at = |db: f32| Scale::Decibel.height(amp(db));
        assert_eq!(at(DECIBEL_FLOOR_DB), 0.0);
        assert_eq!(at(-60.0), 0.0);
        assert!((at(-40.0) - (1.0 - 40.0 / 48.0)).abs() < 1e-4);
        assert!((at(-20.0) - (1.0 - 20.0 / 48.0)).abs() < 1e-4);
        assert!((at(-6.0) - (1.0 - 6.0 / 48.0)).abs() < 1e-4);
        assert!((at(0.0) - 1.0).abs() < 1e-5);
        assert!((at(6.0) - (1.0 + 6.0 / 48.0)).abs() < 1e-4);
    }

    #[test]
    fn every_law_is_zero_at_zero_and_one_at_one() {
        for scale in ALL {
            assert_eq!(scale.height(0.0), 0.0, "{scale:?}");
            assert!((scale.height(1.0) - 1.0).abs() < 1e-6, "{scale:?}");
        }
    }

    #[test]
    fn every_law_is_monotonic() {
        for scale in ALL {
            let mut last = 0.0;
            for i in 0..=2000 {
                let h = scale.height(i as f32 / 1000.0);
                assert!(h >= last, "{scale:?} fell at {i}");
                last = h;
            }
        }
    }

    #[test]
    fn a_signed_sample_keeps_its_sign_and_mirrors() {
        for scale in ALL {
            for v in [0.003, 0.1, 0.5, 1.0, 1.5] {
                assert_eq!(scale.signed(-v), -scale.signed(v), "{scale:?}");
                assert_eq!(scale.signed(v), scale.height(v));
            }
        }
    }

    #[test]
    fn gain_at_inverts_every_law() {
        for scale in ALL {
            for db in [-40.0, -30.0, -20.0, -6.0, -1.0, 0.0, 3.0] {
                let gain = amp(db);
                let back = scale.gain_at(scale.height(gain));
                assert!(
                    (back - gain).abs() <= gain * 1e-3,
                    "{scale:?} {db} dB: {back}"
                );
            }
        }
    }

    #[test]
    fn height_of_gain_at_round_trips_every_height() {
        for scale in ALL {
            for i in 1..=120 {
                let h = i as f32 / 100.0;
                let back = scale.height(scale.gain_at(h));
                assert!((back - h).abs() < 1e-3, "{scale:?} at {h}: {back}");
            }
        }
    }

    #[test]
    fn gain_at_nothing_is_nothing() {
        for scale in ALL {
            assert_eq!(scale.gain_at(0.0), 0.0);
            assert_eq!(scale.gain_at(-0.5), 0.0);
            assert_eq!(scale.gain_at(f32::NAN), 0.0);
        }
        assert_eq!(gain_at(0.5), DEFAULT.gain_at(0.5));
    }

    #[test]
    fn nan_draws_nothing() {
        for scale in ALL {
            assert_eq!(scale.height(f32::NAN), 0.0);
        }
    }

    #[test]
    fn a_peak_above_full_scale_stays_above_it() {
        for scale in ALL {
            assert!(scale.height(2.0) > 1.0, "{scale:?}");
        }
    }
}
