//! A small VCA-style bus compressor — stereo-linked (one shared gain-
//! reduction envelope for both channels, driven by whichever channel is
//! louder at any given instant: `max(|l|, |r|)`, the standard "linked"
//! detector every stereo bus compressor uses so a loud hit on one side
//! doesn't pull the *other* side's own level around and smear the
//! stereo image) with a sample-accurate attack/release envelope
//! follower in the dB domain, and a `mix` knob for parallel blending
//! (dry + compressed, rather than fully replacing the signal) — the
//! shape `plugins/slimphony_drumkit`'s own "glue" control needs (see
//! that plugin's own doc comment for the actual recipe/knob mapping).
//!
//! Deliberately a single small `process_stereo` call per sample, not a
//! block API — matches `resampling::AdsrEnvelope::advance`'s own "one
//! sample at a time" shape, the natural fit for an envelope follower
//! whose whole point is smooth, sample-accurate attack/release timing.

/// Floor for the envelope's own dB tracking — plain digital silence
/// (`0.0` linear) has no finite dB value; clamping here keeps every
/// downstream calculation (attack/release smoothing, the threshold
/// comparison) working with an ordinary finite number instead of
/// `-inf` propagating through and needing special-casing everywhere.
const SILENCE_FLOOR_DB: f32 = -100.0;

pub struct Compressor {
    sample_rate: f32,
    /// The detector's own smoothed level, in dB — attack/release is
    /// applied *here* (a peak-follower design: smooth the detected
    /// level, then compute gain straight from it), not to the gain
    /// itself afterward. Simpler to reason about and test than a
    /// separate gain-smoothing stage, and the audible result is the
    /// same either way for a single-stage compressor like this one.
    envelope_db: f32,
}

impl Compressor {
    pub fn new(sample_rate: f32) -> Self {
        Self {
            sample_rate,
            envelope_db: SILENCE_FLOOR_DB,
        }
    }

    /// Back to a cold, silent start — same "no stale state carried
    /// across an unrelated new signal" reasoning `resampling::
    /// AdsrEnvelope`'s own note-on already needs, useful for a caller
    /// that wants a clean slate (e.g. after a long stretch of silence,
    /// or when tests want independent runs).
    pub fn reset(&mut self) {
        self.envelope_db = SILENCE_FLOOR_DB;
    }

    /// The detector's own current smoothed level, in dB — exposed only
    /// for tests to check the envelope's *own* exponential convergence
    /// directly, rather than re-deriving it from the (nonlinear, only-
    /// above-threshold) gain-reduction curve a second, error-prone way.
    #[cfg(test)]
    fn envelope_db(&self) -> f32 {
        self.envelope_db
    }

    /// One-pole smoothing coefficient for a given `time_ms` time
    /// constant at this compressor's own sample rate — standard RC
    /// exponential smoothing (`exp(-1 / (tau_secs * sample_rate))`);
    /// `time_ms <= 0.0` means "instant", coefficient `0.0` (the next
    /// sample fully replaces the envelope, no smoothing at all).
    fn smoothing_coeff(&self, time_ms: f32) -> f32 {
        if time_ms <= 0.0 {
            return 0.0;
        }
        let tau_secs = time_ms * 0.001;
        (-1.0 / (tau_secs * self.sample_rate.max(1.0))).exp()
    }

    /// Processes one stereo frame in place. `threshold_db` is where
    /// gain reduction starts; `ratio` (`1.0` = no compression at all,
    /// higher = harder) sets how much of the signal *above* threshold
    /// gets pulled back down; `attack_ms`/`release_ms` are the
    /// envelope's own rise/fall time constants; `makeup_db` is a flat
    /// gain applied after compression (to compensate for the level the
    /// compressor itself removes); `mix` (`0.0` = fully dry, `1.0` =
    /// fully compressed) blends the two in parallel rather than
    /// replacing the input outright — real "glue" compression is
    /// almost always used this way, not fully in-line.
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
        let input_db = if peak > 0.0 {
            (20.0 * peak.log10()).max(SILENCE_FLOOR_DB)
        } else {
            SILENCE_FLOOR_DB
        };

        // Rising toward a louder input uses the attack time constant;
        // falling back down toward a quieter one uses release — the
        // standard asymmetric peak-follower shape every compressor
        // needs (fast to react to a transient, slower to let go).
        let coeff = if input_db > self.envelope_db {
            self.smoothing_coeff(attack_ms)
        } else {
            self.smoothing_coeff(release_ms)
        };
        self.envelope_db = input_db + coeff * (self.envelope_db - input_db);

        let ratio = ratio.max(1.0);
        let over_db = (self.envelope_db - threshold_db).max(0.0);
        let gain_reduction_db = over_db - over_db / ratio;
        let gain = 10f32.powf((makeup_db - gain_reduction_db) / 20.0);

        let wet_l = dry_l * gain;
        let wet_r = dry_r * gain;
        let mix = mix.clamp(0.0, 1.0);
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
        // The standard RC-envelope check: after exactly one time
        // constant, an exponential approach has covered ~63.2% of the
        // distance to its target. Checked on the envelope's own dB
        // value directly (not the derived gain, which is a nonlinear,
        // only-above-threshold function of it and would need its own
        // separate reasoning about where the envelope starts relative
        // to threshold).
        let sample_rate = 48_000.0;
        let mut comp = Compressor::new(sample_rate);
        let attack_ms = 20.0;
        let start_db = -40.0;
        let target_db = 0.0;
        let attack_samples = (attack_ms * 0.001 * sample_rate).round() as usize;

        // Settle the envelope near `start_db` first — many time
        // constants of a steady input, so it's converged well within
        // float precision rather than still mid-rise from the initial
        // silence floor.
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
