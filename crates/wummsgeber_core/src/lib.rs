//! Shared DSP core for the Wummsgeber ducker/shaper, used by both the
//! plugin's `process()` and the GUI's live curve/meter rendering. v1: a
//! single band, one repeating 4-point envelope (`curve::CurvePoint`)
//! built from Attack/Hold/Release/Curve knobs (Kickstart-style), host
//! tempo synced or audio triggered; free-node editing and multiband are
//! later phases.

/// The cycle length for one of the 6 sync divisions (`1/1` to `1/32`), a
/// bare index so it round-trips through a stepped `clap.params` value.
pub fn cycle_beats_for_rate_index(rate_index: u32) -> f32 {
    // Index 0 = 1/1 (a 4-beat bar, time-signature-agnostic), halving per
    // step down to 1/32.
    4.0 / (1u32 << rate_index.min(5)) as f32
}

/// The envelope shape as 4 `curve::CurvePoint`s from fractions of a
/// cycle plus one bow. Values are `0.0..=100.0` reduction percentages
/// (`100` = full `depth_db`). Instantly at full reduction at the cycle
/// start (a sidechain duck wants to be already ducked when the trigger
/// lands), held through `attack_frac` and `hold_frac`, then a
/// `tension`-bowed recovery to unity over `release_frac`, held until the
/// cycle wraps.
pub fn build_shape_points(
    attack_frac: f32,
    hold_frac: f32,
    release_frac: f32,
    tension: f32,
) -> [curve::CurvePoint; 4] {
    let attack_frac = attack_frac.clamp(0.0, 0.9);
    let hold_end = (attack_frac + hold_frac.max(0.0)).min(0.95);
    let release_end = (hold_end + release_frac.max(0.001)).clamp(hold_end + 0.001, 0.99);
    // Every point stays `Smooth`; no corner points here yet.
    [
        curve::CurvePoint {
            id: 0,
            time: 0.0,
            value: 100.0,
            tension: 0.0,
            kind: curve::PointKind::Smooth,
        },
        curve::CurvePoint {
            id: 1,
            time: attack_frac,
            value: 100.0,
            tension: 0.0,
            kind: curve::PointKind::Smooth,
        },
        curve::CurvePoint {
            id: 2,
            time: hold_end,
            value: 100.0,
            tension: tension.clamp(-1.0, 1.0),
            kind: curve::PointKind::Smooth,
        },
        curve::CurvePoint {
            id: 3,
            time: release_end,
            value: 0.0,
            tension: 0.0,
            kind: curve::PointKind::Smooth,
        },
    ]
}

/// Default `Smooth` for the Audio-trigger detector, in ms.
pub const DEFAULT_SMOOTH_MS: f32 = 5.0;
/// Default `Retrigger Guard`, in ms.
pub const DEFAULT_RETRIGGER_GUARD_MS: f32 = 50.0;

/// How far below the threshold (as a linear ratio, -6 dB) the level must
/// fall before the detector re-arms. Without it, a decaying kick's
/// low-end ripple re-crossed the threshold on its way down and fired a
/// second trigger per hit, whatever Smooth/Retrigger Guard were set to.
const REARM_RATIO: f32 = 0.5;

/// A rising-edge transient detector on a smoothed level follower, for
/// "Audio" trigger mode: fires when the smoothed level crosses
/// `threshold_linear`, then stays disarmed until the level falls below
/// `threshold_linear * REARM_RATIO` (hysteresis), with
/// `retrigger_guard_samples` as a minimum gap on top. `smoothing_coeff`
/// is a user knob (`Smooth`), since a fixed detector feels slow on fast
/// material.
#[derive(Clone)]
pub struct TransientTrigger {
    envelope: f32,
    smoothing_coeff: f32,
    threshold_linear: f32,
    armed: bool,
    retrigger_guard_samples: u32,
    samples_since_trigger: u32,
}

impl Default for TransientTrigger {
    fn default() -> Self {
        Self::new()
    }
}

impl TransientTrigger {
    pub fn new() -> Self {
        Self {
            envelope: 0.0,
            smoothing_coeff: 1.0,
            threshold_linear: 10f32.powf(-20.0 / 20.0),
            armed: true,
            retrigger_guard_samples: 0,
            samples_since_trigger: u32::MAX,
        }
    }

    /// `sensitivity_db`: the level the smoothed envelope must cross.
    /// `smooth_ms`: the follower's time constant. `retrigger_guard_ms`:
    /// the minimum gap between triggers.
    pub fn set_params(
        &mut self,
        sensitivity_db: f32,
        smooth_ms: f32,
        retrigger_guard_ms: f32,
        sample_rate: f32,
    ) {
        self.threshold_linear = 10f32.powf(sensitivity_db / 20.0);
        let smooth_secs = (smooth_ms / 1000.0).max(0.0001);
        // Standard one-pole time-constant coefficient: reaches ~63% of
        // a step change after `smooth_secs`.
        self.smoothing_coeff = 1.0 - (-1.0 / (smooth_secs * sample_rate.max(1.0))).exp();
        self.retrigger_guard_samples =
            ((retrigger_guard_ms / 1000.0) * sample_rate.max(1.0)).max(0.0) as u32;
    }

    /// Feeds one sample; returns `true` on exactly the sample a new
    /// trigger fires.
    pub fn process(&mut self, sample: f32) -> bool {
        let level = sample.abs();
        self.envelope += (level - self.envelope) * self.smoothing_coeff;
        self.samples_since_trigger = self.samples_since_trigger.saturating_add(1);
        if !self.armed && self.envelope < self.threshold_linear * REARM_RATIO {
            self.armed = true;
        }
        if !self.armed || self.envelope <= self.threshold_linear {
            return false;
        }
        // A crossing inside the guard is consumed, not deferred: it must
        // not fire late once the guard runs out.
        self.armed = false;
        let triggered = self.samples_since_trigger >= self.retrigger_guard_samples;
        if triggered {
            self.samples_since_trigger = 0;
        }
        triggered
    }

    pub fn reset(&mut self) {
        self.envelope = 0.0;
        self.armed = true;
        self.samples_since_trigger = u32::MAX;
    }
}

/// One instance's live state: shape/rate/depth plus the free-running
/// phase clock; everything `process()` and the GUI need.
#[derive(Clone)]
pub struct WummsgeberEngine {
    pub cycle_beats: f32,
    pub points: [curve::CurvePoint; 4],
    /// Maximum reduction in dB, always `<= 0.0`; point values scale into
    /// `0..depth_db`.
    pub depth_db: f32,
    /// Final output trim in dB, an automatable param so stacking never
    /// silently loses level.
    pub output_gain_db: f32,
    /// A virtual song position (beats) kept advancing while stopped; see
    /// `advance_free_running`.
    free_song_pos_beats: f64,
    /// "Audio" trigger mode's detector; unused while `Sync` is active.
    pub trigger: TransientTrigger,
    /// Beats since `trigger` last fired, not wrapped: Audio mode plays one
    /// cycle per transient and holds at full recovery until the next.
    audio_triggered_elapsed_beats: f64,
}

impl Default for WummsgeberEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl WummsgeberEngine {
    pub fn new() -> Self {
        Self {
            cycle_beats: cycle_beats_for_rate_index(2),
            points: build_shape_points(0.02, 0.0, 0.7, 0.3),
            depth_db: -12.0,
            output_gain_db: 0.0,
            free_song_pos_beats: 0.0,
            trigger: TransientTrigger::new(),
            audio_triggered_elapsed_beats: f64::MAX / 2.0, // starts "long since recovered"
        }
    }

    /// Feeds one sample of what this instance detects off (the sidechain
    /// input when connected, else the main signal, so an unrouted Audio
    /// mode still does something useful). Resets the audio-triggered
    /// clock on the sample a transient fires.
    pub fn feed_trigger_sample(&mut self, sample: f32) {
        if self.trigger.process(sample) {
            self.audio_triggered_elapsed_beats = 0.0;
        }
    }

    /// The phase since the last transient, clamped to `1.0`.
    pub fn audio_triggered_phase(&self) -> f32 {
        let cycle = self.cycle_beats.max(0.001) as f64;
        (self.audio_triggered_elapsed_beats / cycle).min(1.0) as f32
    }

    /// Advances the audio-triggered clock by one sample's beats; call
    /// after `gain_linear_at_phase` has read this sample's phase.
    pub fn advance_audio_triggered(&mut self, beats: f64) {
        self.audio_triggered_elapsed_beats += beats;
    }

    pub fn set_shape(&mut self, attack_frac: f32, hold_frac: f32, release_frac: f32, tension: f32) {
        self.points = build_shape_points(attack_frac, hold_frac, release_frac, tension);
    }

    /// Phase (`0.0..1.0`) within the cycle at `song_pos_beats`;
    /// `rem_euclid` so a negative position still wraps correctly.
    pub fn phase_at(&self, song_pos_beats: f64) -> f32 {
        let cycle = self.cycle_beats.max(0.001) as f64;
        (song_pos_beats.rem_euclid(cycle) / cycle) as f32
    }

    /// The linear output gain at `phase`: the curve's reduction scaled into
    /// `depth_db`, plus the output trim.
    pub fn gain_linear_at_phase(&self, phase: f32) -> f32 {
        let reduction_frac =
            (curve::evaluate_curve(&self.points, phase).unwrap_or(0.0) / 100.0).clamp(0.0, 1.0);
        let gain_db = reduction_frac * self.depth_db + self.output_gain_db;
        10f32.powf(gain_db / 20.0)
    }

    /// The current reduction in dB (`<= 0.0`, excluding the trim): the
    /// real computed value a meter should show.
    pub fn reduction_db_at_phase(&self, phase: f32) -> f32 {
        let reduction_frac =
            (curve::evaluate_curve(&self.points, phase).unwrap_or(0.0) / 100.0).clamp(0.0, 1.0);
        reduction_frac * self.depth_db
    }

    /// Convenience: `gain_linear_at_phase(phase_at(song_pos_beats))`.
    pub fn gain_linear_at_song_pos(&self, song_pos_beats: f64) -> f32 {
        self.gain_linear_at_phase(self.phase_at(song_pos_beats))
    }

    /// Advances the free-running clock by `frames` while the transport is
    /// stopped, so auditioning still pumps instead of freezing;
    /// `sync_free_running_to` re-syncs on play with no jump.
    pub fn advance_free_running(&mut self, frames: usize, beats_per_sample: f64) {
        self.free_song_pos_beats += frames as f64 * beats_per_sample;
    }

    pub fn sync_free_running_to(&mut self, song_pos_beats: f64) {
        self.free_song_pos_beats = song_pos_beats;
    }

    pub fn free_song_pos_beats(&self) -> f64 {
        self.free_song_pos_beats
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_index_halves_the_cycle_each_step() {
        assert_eq!(cycle_beats_for_rate_index(0), 4.0); // 1/1
        assert_eq!(cycle_beats_for_rate_index(2), 1.0); // 1/4
        assert_eq!(cycle_beats_for_rate_index(5), 0.125); // 1/32
    }

    #[test]
    fn the_cycle_start_is_always_at_full_reduction() {
        let mut engine = WummsgeberEngine::new();
        engine.depth_db = -18.0;
        let gain_at_zero = engine.gain_linear_at_phase(0.0);
        let expected = 10f32.powf(-18.0 / 20.0);
        assert!((gain_at_zero - expected).abs() < 0.01, "expected the cycle's own start to sit at full depth, got {gain_at_zero}, expected {expected}");
    }

    #[test]
    fn the_envelope_recovers_to_unity_before_the_cycle_wraps() {
        let mut engine = WummsgeberEngine::new();
        engine.set_shape(0.02, 0.0, 0.3, 0.0);
        let recovered = engine.gain_linear_at_phase(0.9);
        assert!(
            (recovered - 1.0).abs() < 0.01,
            "expected full recovery well before the cycle wraps, got {recovered}"
        );
    }

    #[test]
    fn phase_wraps_across_multiple_cycles() {
        let mut engine = WummsgeberEngine::new();
        engine.cycle_beats = 1.0;
        assert!((engine.phase_at(0.0) - 0.0).abs() < 1e-6);
        assert!((engine.phase_at(1.0) - 0.0).abs() < 1e-6);
        assert!((engine.phase_at(2.5) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn output_gain_shifts_every_phase_equally() {
        let mut engine = WummsgeberEngine::new();
        engine.output_gain_db = 6.0;
        let at_unity = engine.gain_linear_at_phase(0.99); // recovered, no reduction
        let expected = 10f32.powf(6.0 / 20.0);
        assert!(
            (at_unity - expected).abs() < 0.01,
            "expected makeup gain to apply even with no reduction active, got {at_unity}"
        );
    }

    #[test]
    fn free_running_clock_advances_and_resyncs() {
        let mut engine = WummsgeberEngine::new();
        engine.advance_free_running(1000, 0.001);
        assert!((engine.free_song_pos_beats() - 1.0).abs() < 1e-6);
        engine.sync_free_running_to(4.0);
        assert_eq!(engine.free_song_pos_beats(), 4.0);
    }

    #[test]
    fn transient_trigger_fires_once_per_burst_above_threshold() {
        let mut trigger = TransientTrigger::new();
        trigger.set_params(-6.0, 1.0, 10.0, 48_000.0);
        let mut fired = 0;
        // A loud burst, well above -6dB, held for long enough for the
        // 1ms-smoothed envelope to actually cross the threshold.
        for _ in 0..200 {
            if trigger.process(0.9) {
                fired += 1;
            }
        }
        assert_eq!(fired, 1, "expected exactly one trigger for one sustained loud burst, not a chattering re-trigger");
    }

    #[test]
    fn transient_trigger_stays_silent_below_threshold() {
        let mut trigger = TransientTrigger::new();
        trigger.set_params(-6.0, 1.0, 10.0, 48_000.0);
        let mut fired = 0;
        for _ in 0..200 {
            if trigger.process(0.05) {
                fired += 1;
            }
        }
        assert_eq!(
            fired, 0,
            "expected no trigger for a signal that never crosses the threshold"
        );
    }

    /// Feeds `sample` until `process` fires (or panics past a cap): the
    /// smoothed envelope takes a few samples to cross the threshold.
    fn feed_until_triggered(trigger: &mut TransientTrigger, sample: f32) {
        for _ in 0..2000 {
            if trigger.process(sample) {
                return;
            }
        }
        panic!("expected a trigger within 2000 samples of a sustained loud input");
    }

    #[test]
    fn retrigger_guard_blocks_a_second_hit_too_soon_after_the_first() {
        let mut trigger = TransientTrigger::new();
        trigger.set_params(-6.0, 0.5, 20.0, 48_000.0);
        feed_until_triggered(&mut trigger, 0.9);
        let mut refired = false;
        for _ in 0..50 {
            trigger.process(0.05); // drop back below threshold
            if trigger.process(0.9) {
                refired = true;
            }
        }
        assert!(
            !refired,
            "expected the retrigger guard to block a second hit within its own window"
        );
    }

    #[test]
    fn audio_triggered_phase_resets_on_a_new_transient_and_holds_after_recovery() {
        let mut engine = WummsgeberEngine::new();
        engine.cycle_beats = 1.0;
        engine.trigger.set_params(-6.0, 0.5, 1.0, 48_000.0);
        for _ in 0..2000 {
            engine.feed_trigger_sample(0.9);
            if engine.audio_triggered_phase() == 0.0 {
                break;
            }
        }
        assert_eq!(
            engine.audio_triggered_phase(),
            0.0,
            "expected phase 0.0 on the sample a trigger fires"
        );
        engine.advance_audio_triggered(2.0); // well past a 1.0-beat cycle
        assert!(
            (engine.audio_triggered_phase() - 1.0).abs() < 1e-6,
            "expected phase to clamp at 1.0 (held at full recovery), not keep climbing or wrap"
        );
    }

    /// Triggers counted for four kicks (a 50 Hz sine decaying over
    /// ~120 ms, one every 500 ms at 48 kHz) with the given detector
    /// settings at the default -20 dB sensitivity.
    fn triggers_for_four_kicks(smooth_ms: f32, guard_ms: f32) -> usize {
        let sample_rate = 48_000.0;
        let mut trigger = TransientTrigger::new();
        trigger.set_params(-20.0, smooth_ms, guard_ms, sample_rate);
        let per_kick = (0.5 * sample_rate) as usize;
        (0..4 * per_kick)
            .filter(|&n| {
                let t = (n % per_kick) as f32 / sample_rate;
                let kick = (2.0 * std::f32::consts::PI * 50.0 * t).sin() * (-t / 0.12).exp();
                trigger.process(kick)
            })
            .count()
    }

    /// The Trigger pane shows only Sensitivity, so Smooth and Retrigger
    /// Guard must default to values a plain kick triggers cleanly with:
    /// exactly one trigger per hit, not a second one as the decaying
    /// low end ripples back across the threshold.
    #[test]
    fn default_detector_settings_trigger_once_per_kick() {
        assert_eq!(
            triggers_for_four_kicks(DEFAULT_SMOOTH_MS, DEFAULT_RETRIGGER_GUARD_MS),
            4
        );
    }

    /// The hysteresis itself: even with no retrigger guard at all, a
    /// decaying kick's ripple around the threshold must not re-fire. The
    /// old re-arm-at-the-threshold detector fired 16 times here.
    #[test]
    fn a_kick_tail_rippling_around_the_threshold_does_not_retrigger() {
        assert_eq!(triggers_for_four_kicks(3.0, 0.0), 4);
    }
}
