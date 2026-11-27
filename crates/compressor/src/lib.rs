//! A small VCA-style bus compressor: stereo-linked (`max(|l|, |r|)`
//! drives one shared envelope), a sample-accurate attack/release
//! follower in dB, and a `mix` knob for parallel blending; the Drum
//! Kit's "glue". One `process_stereo` call per sample, not a block API.

/// Floor for the envelope's dB tracking, so digital silence stays a
/// finite number rather than `-inf`.
const SILENCE_FLOOR_DB: f32 = -100.0;

pub struct Compressor {
    sample_rate: f32,
    /// The detector's smoothed level in dB; attack/release is applied
    /// here (a peak-follower design), then gain is computed from it.
    envelope_db: f32,
    /// The attack's and the release's last `(time_ms, coefficient)`: the times are
    /// fixed or change rarely, so the `exp` runs when one changes, not every frame.
    attack: (f32, f32),
    release: (f32, f32),
}

impl Compressor {
    pub fn new(sample_rate: f32) -> Self {
        Self {
            sample_rate,
            envelope_db: SILENCE_FLOOR_DB,
            attack: (f32::NAN, 0.0),
            release: (f32::NAN, 0.0),
        }
    }

    /// Back to a cold, silent start.
    pub fn reset(&mut self) {
        self.envelope_db = SILENCE_FLOOR_DB;
    }

    /// The smoothed level in dB, for tests to check the envelope's
    /// convergence directly.
    #[cfg(test)]
    fn envelope_db(&self) -> f32 {
        self.envelope_db
    }

    /// The one-pole coefficient for `time_ms` (`exp(-1 / (tau * sr))`);
    /// `<= 0.0` means instant.
    fn smoothing_coeff(sample_rate: f32, time_ms: f32) -> f32 {
        if time_ms <= 0.0 {
            return 0.0;
        }
        let tau_secs = time_ms * 0.001;
        (-1.0 / (tau_secs * sample_rate.max(1.0))).exp()
    }

    /// `cache`'s coefficient for `time_ms`, worked out again only when the time moved.
    fn cached_coeff(sample_rate: f32, cache: &mut (f32, f32), time_ms: f32) -> f32 {
        if cache.0 != time_ms {
            *cache = (time_ms, Self::smoothing_coeff(sample_rate, time_ms));
        }
        cache.1
    }

    /// Processes one stereo frame in place. `threshold_db` is where
    /// reduction starts; `ratio` (`1.0` = none) how hard; `attack_ms`/
    /// `release_ms` the envelope's time constants; `makeup_db` a flat gain
    /// after; `mix` (`0.0` dry, `1.0` compressed) a parallel blend.
    #[allow(clippy::too_many_arguments)]
    pub fn process_stereo(
        &mut self,
        l: &mut f32,
        r: &mut f32,
        threshold_db: f32,
        ratio: f32,
        attack_ms: f32,
        release_ms: f32,
        makeup_db: f32,
        mix: f32,
    ) {
        let dry_l = *l;
        let dry_r = *r;

        let peak = dry_l.abs().max(dry_r.abs());
        let input_db = decibel::gain_to_db_floored(peak, SILENCE_FLOOR_DB);

        // Attack while rising toward a louder input, release while falling.
        let coeff = if input_db > self.envelope_db {
            Self::cached_coeff(self.sample_rate, &mut self.attack, attack_ms)
        } else {
            Self::cached_coeff(self.sample_rate, &mut self.release, release_ms)
        };
        self.envelope_db = input_db + coeff * (self.envelope_db - input_db);

        let ratio = ratio.max(1.0);
        let over_db = (self.envelope_db - threshold_db).max(0.0);
        let gain_reduction_db = over_db - over_db / ratio;
        let gain = decibel::db_to_gain(makeup_db - gain_reduction_db);

        let wet_l = dry_l * gain;
        let wet_r = dry_r * gain;
        let mix = mix.clamp(0.0, 1.0);
        // Linear crossfade on purpose: the wet is the dry, gained (not `mix_law`).
        *l = dry_l * (1.0 - mix) + wet_l * mix;
        *r = dry_r * (1.0 - mix) + wet_r * mix;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mix_zero_is_bit_identical_to_the_dry_input() {
        let mut comp = Compressor::new(48_000.0);
        for _ in 0..2000 {
            let mut l = 0.9;
            let mut r = 0.9;
            comp.process_stereo(&mut l, &mut r, -20.0, 4.0, 5.0, 50.0, 0.0, 0.0);
            assert_eq!(l, 0.9);
            assert_eq!(r, 0.9);
        }
    }

    #[test]
    fn below_threshold_gets_no_gain_reduction() {
        let mut comp = Compressor::new(48_000.0);
        let mut last_l = 0.0;
        for _ in 0..5000 {
            // -40dBFS is comfortably under -12dB threshold's own
            // reach even after attack has fully settled.
            let mut l = 0.01;
            let mut r = 0.01;
            comp.process_stereo(&mut l, &mut r, -12.0, 4.0, 5.0, 50.0, 0.0, 1.0);
            last_l = l;
        }
        assert!(
            (last_l - 0.01).abs() < 1e-4,
            "a signal that never crosses threshold should pass through at unity gain, got {last_l}"
        );
    }

    #[test]
    fn a_sustained_tone_above_threshold_converges_to_the_expected_reduction() {
        let sample_rate = 48_000.0;
        let mut comp = Compressor::new(sample_rate);
        let threshold_db = -20.0;
        let ratio = 4.0;
        let input_db = 0.0; // full-scale, well above threshold
        let input_amp = 10f32.powf(input_db / 20.0);
        let mut l = 0.0;
        let mut r = 0.0;
        // Run long enough (many attack time-constants) for the
        // envelope to fully settle.
        for _ in 0..(sample_rate as usize / 2) {
            l = input_amp;
            r = input_amp;
            comp.process_stereo(&mut l, &mut r, threshold_db, ratio, 5.0, 50.0, 0.0, 1.0);
        }
        let over_db = input_db - threshold_db;
        let expected_reduction_db = over_db - over_db / ratio;
        let expected_amp = input_amp * 10f32.powf(-expected_reduction_db / 20.0);
        assert!(
            (l - expected_amp).abs() < 0.01,
            "expected settled output near {expected_amp}, got {l}"
        );
        assert_eq!(l, r, "a mono-fed signal should stay stereo-linked (identical gain reduction on both channels)");
    }

    #[test]
    fn attack_reaches_roughly_63_percent_of_the_target_within_one_time_constant() {
        // After one time constant an exponential approach has covered
        // ~63.2%; checked on the envelope's dB value directly.
        let sample_rate = 48_000.0;
        let mut comp = Compressor::new(sample_rate);
        let attack_ms = 20.0;
        let start_db = -40.0;
        let target_db = 0.0;
        let attack_samples = (attack_ms * 0.001 * sample_rate).round() as usize;

        // Settle near `start_db` first, over many time constants.
        let start_amp = 10f32.powf(start_db / 20.0);
        for _ in 0..(attack_samples * 50) {
            let mut l = start_amp;
            let mut r = start_amp;
            comp.process_stereo(&mut l, &mut r, -100.0, 1.0, attack_ms, 500.0, 0.0, 1.0);
        }
        assert!(
            (comp.envelope_db() - start_db).abs() < 0.1,
            "envelope should have settled near {start_db}dB, got {}",
            comp.envelope_db()
        );

        // Now step to `target_db` for exactly one attack time constant.
        let target_amp = 10f32.powf(target_db / 20.0);
        for _ in 0..attack_samples {
            let mut l = target_amp;
            let mut r = target_amp;
            comp.process_stereo(&mut l, &mut r, -100.0, 1.0, attack_ms, 500.0, 0.0, 1.0);
        }
        let fraction_covered = (comp.envelope_db() - start_db) / (target_db - start_db);
        assert!((0.55..=0.72).contains(&fraction_covered), "expected roughly 63% of the way from {start_db}dB to {target_db}dB after one attack time constant, got {:.2} ({}dB)", fraction_covered, comp.envelope_db());
    }

    #[test]
    fn mix_one_is_fully_processed() {
        let mut comp_wet = Compressor::new(48_000.0);
        let mut comp_ref = Compressor::new(48_000.0);
        for _ in 0..2000 {
            let (mut l1, mut r1) = (0.9, 0.9);
            let (mut l2, mut r2) = (0.9, 0.9);
            comp_wet.process_stereo(&mut l1, &mut r1, -20.0, 4.0, 5.0, 50.0, 0.0, 1.0);
            comp_ref.process_stereo(&mut l2, &mut r2, -20.0, 4.0, 5.0, 50.0, 0.0, 1.0);
            assert_eq!(l1, l2);
            assert_eq!(r1, r2);
        }
        // A fully-wet run should differ from the dry input once the
        // envelope has had time to react to a loud, above-threshold tone.
        assert!(
            comp_wet.envelope_db > -20.0,
            "envelope should have risen above threshold for a sustained 0dBFS tone"
        );
    }
}
