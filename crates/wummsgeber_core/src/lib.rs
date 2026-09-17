//! Shared DSP core for the Wummsgeber ducker/shaper (`plans/
//! Q.EnvelopeShaper.md`) — the same "one implementation, shared
//! byte-for-byte between the plugin's own `process()` and the GUI's
//! own live curve/meter rendering" role `crates/dynamics_core` plays
//! for the Gate/Compressor/Limiter. v1 scope: a single band, one
//! repeating envelope shape, host-tempo-synced ("Sync" trigger mode
//! only — see the plan doc's own build order for why Audio/MIDI
//! trigger and multiband are later, separately-scoped phases).
//!
//! The envelope shape itself is a 4-point curve (`curve::CurvePoint`,
//! `crates/curve`) built programmatically from Attack/Hold/Release/
//! Curve knobs, not manually drawn — the exact model Kickstart 2's own
//! "slope" control uses (fast attack down to full duck, a hold, then a
//! shaped recovery back to unity) rather than VolumeShaper's free-node
//! editing, which is deliberately deferred to a later "Advanced view"
//! phase per the plan (the underlying representation is already the
//! same shared `curve::CurvePoint` list either way, so that phase adds
//! a UI, not a new DSP model).

/// Which of the 6 sync divisions this engine's own cycle currently
/// locks to — `1/1` down to `1/32`, addressing Kickstart 2's own named
/// "missing 16th/32nd sync resolutions" complaint (`plans/
/// Q.EnvelopeShaper.md`'s research section). A bare index (not an
/// `enum`) so it round-trips through a plain `clap.params` stepped
/// value the same way every other bundled plugin's own stepped
/// parameters do.
pub fn cycle_beats_for_rate_index(rate_index: u32) -> f32 {
    // Index 0 = 1/1 (a 4-beat "bar", the same time-signature-agnostic
    // convention every reference plugin's own note-length grid uses —
    // not tied to the host's actual time signature), halving per step
    // down to index 5 = 1/32.
    4.0 / (1u32 << rate_index.min(5)) as f32
}

/// This engine's own envelope shape: builds the 4-point `curve::
/// CurvePoint` list `WummsgeberEngine::set_shape` stores, from plain
/// `0.0..=1.0` fractions-of-cycle plus one bow. Point values are
/// `0.0..=100.0` "how much reduction" percentages (`0` = unity gain,
/// `100` = this engine's own full `depth_db`) — same convention
/// `automation::AutomationPoint` already uses for its own points, not
/// a coincidence: both are built on the same shared `crates/curve`.
///
/// Shape: instantly at full reduction at the cycle's own start (`time
/// 0.0`, `value 100.0` — the trigger moment, e.g. the kick hitting),
/// held there through `attack_frac` (attack is deliberately *not* a
/// ramp *up* to reduction the way a compressor's attack is — a
/// sidechain duck wants to be already-ducked the instant the trigger
/// lands, matching every reference plugin researched), then
/// `hold_frac` more at full reduction, then a `tension`-bowed recovery
/// back to `0.0` (unity gain) over `release_frac`, which then holds at
/// unity for whatever fraction of the cycle remains until it wraps
/// back to `0.0` and the next trigger snaps it down again.
pub fn build_shape_points(
    attack_frac: f32,
    hold_frac: f32,
    release_frac: f32,
    tension: f32,
) -> [curve::CurvePoint; 4] {
    let attack_frac = attack_frac.clamp(0.0, 0.9);
    let hold_end = (attack_frac + hold_frac.max(0.0)).min(0.95);
    let release_end = (hold_end + release_frac.max(0.001)).clamp(hold_end + 0.001, 0.99);
    // No corner-point concept here (yet) — every point stays `Smooth`,
    // preserving the exact envelope shape this always produced before
    // `curve::PointKind` existed.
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

/// A simple rising-edge transient detector on a smoothed level
/// follower — what drives "Audio" trigger mode (`plans/
/// Q.EnvelopeShaper.md`'s own step 6): a real sidechain input (or,
/// absent one, the main signal itself — see `WummsgeberEngine::
/// feed_trigger_sample`'s own doc comment) retriggers the envelope
/// each time its smoothed level crosses above `threshold_linear`
/// having been below it, with a minimum gap (`retrigger_guard_samples`)
/// so one transient's own decay ripple can't double-fire.
///
/// `smoothing_coeff` is deliberately a *user*-facing knob (`Smooth`,
/// `plugins/slimphony_wummsgeber`'s own param), not a fixed internal
/// constant — Cableguys VolumeShaper's own named complaint (`plans/
/// Q.EnvelopeShaper.md`'s research section) was that its detector felt
/// slow on fast material with no way to tune it; here a short `Smooth`
/// reacts almost immediately, a longer one deliberately ignores brief
/// spikes/noise.
#[derive(Clone)]
pub struct TransientTrigger {
    envelope: f32,
    smoothing_coeff: f32,
    threshold_linear: f32,
    was_above: bool,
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
            was_above: false,
            retrigger_guard_samples: 0,
            samples_since_trigger: u32::MAX,
        }
    }

    /// `sensitivity_db`: the level (dBFS) the smoothed envelope must
    /// cross to trigger. `smooth_ms`: the level follower's own one-pole
    /// time constant — see this struct's own doc comment on why this is
    /// exposed as a knob rather than fixed. `retrigger_guard_ms`: the
    /// minimum gap between two triggers.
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
        let above = self.envelope > self.threshold_linear;
        let can_retrigger = self.samples_since_trigger >= self.retrigger_guard_samples;
        let triggered = above && !self.was_above && can_retrigger;
        self.was_above = above;
        if triggered {
            self.samples_since_trigger = 0;
        }
        triggered
    }

    pub fn reset(&mut self) {
        self.envelope = 0.0;
        self.was_above = false;
        self.samples_since_trigger = u32::MAX;
    }
}

/// One instance's own live state: the current shape/rate/depth, plus
/// the free-running phase clock (see `advance_free_running`'s own doc
/// comment) — everything the plugin's own `process()` needs each
/// block, and everything the GUI needs to draw the identical curve.
#[derive(Clone)]
pub struct WummsgeberEngine {
    pub cycle_beats: f32,
    pub points: [curve::CurvePoint; 4],
    /// This engine's own maximum reduction, in dB — always `<= 0.0`.
    /// The curve's own `0..100` point values scale linearly into
    /// `0..depth_db`.
    pub depth_db: f32,
    /// Final output trim, in dB — a real, automatable param so
    /// stacking never silently loses level the way Cableguys
    /// VolumeShaper's own named complaint describes (`plans/
    /// Q.EnvelopeShaper.md`'s research section).
    pub output_gain_db: f32,
    /// A continuously-advancing virtual song position (beats), kept
    /// warm while the transport isn't playing — see
    /// `advance_free_running`'s own doc comment for why a stopped
    /// preview still pumps instead of freezing.
    free_song_pos_beats: f64,
    /// "Audio" trigger mode's own detector (`plans/Q.EnvelopeShaper.md`
    /// step 6) — unused (but harmless to keep configured/updated) while
    /// `Sync` mode is active.
    pub trigger: TransientTrigger,
    /// Beats elapsed since `trigger` last fired — **not** wrapped via
    /// `rem_euclid` the way `free_song_pos_beats` is: Audio mode plays
    /// one envelope cycle per detected transient and then *holds* at
    /// full recovery (`gain_linear_at_phase` already holds the curve's
    /// last point past its own end) until the next one, rather than
    /// auto-looping regardless of new hits the way Sync mode does.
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

    /// Feeds one sample of whatever this instance is currently
    /// detecting off — the real sidechain input when one's connected,
    /// or the plugin's own main signal otherwise (a real, connected-
    /// but-not-yet-routed "Audio" mode should still do *something*
    /// useful rather than never triggering at all, the same "an
    /// unconnected sidechain reflects 'no sidechain connected,' not
    /// silent misbehavior" contract `plugins/slimphony_gate` already
    /// established). Resets the audio-triggered phase clock to `0.0`
    /// on exactly the sample a new transient fires.
    pub fn feed_trigger_sample(&mut self, sample: f32) {
        if self.trigger.process(sample) {
            self.audio_triggered_elapsed_beats = 0.0;
        }
    }

    /// This engine's own phase (`0.0..=1.0+`, clamped to `1.0` — see
    /// `audio_triggered_elapsed_beats`'s own doc comment on why this
    /// doesn't wrap) since the last detected transient.
    pub fn audio_triggered_phase(&self) -> f32 {
        let cycle = self.cycle_beats.max(0.001) as f64;
        (self.audio_triggered_elapsed_beats / cycle).min(1.0) as f32
    }

    /// Advances the audio-triggered phase clock by one sample's worth
    /// of beats — call once per sample, *after* `gain_linear_at_phase`
    /// has already read this sample's own phase (see `feed_trigger_
    /// sample`/`audio_triggered_phase`'s own doc comments for the
    /// exact per-sample ordering this is built around).
    pub fn advance_audio_triggered(&mut self, beats: f64) {
        self.audio_triggered_elapsed_beats += beats;
    }

    pub fn set_shape(&mut self, attack_frac: f32, hold_frac: f32, release_frac: f32, tension: f32) {
        self.points = build_shape_points(attack_frac, hold_frac, release_frac, tension);
    }

    /// Phase (`0.0..1.0`) within this engine's own cycle at an
    /// absolute song position (beats) — `rem_euclid` so a negative
    /// `song_pos_beats` (a host seeking before the timeline's own
    /// zero, which real hosts do allow) still wraps correctly instead
    /// of producing a negative phase.
    pub fn phase_at(&self, song_pos_beats: f64) -> f32 {
        let cycle = self.cycle_beats.max(0.001) as f64;
        (song_pos_beats.rem_euclid(cycle) / cycle) as f32
    }

    /// This engine's own linear output gain at `phase` — the curve's
    /// reduction (`0..100`) scaled into `0..depth_db`, plus the final
    /// output trim, converted to linear.
    pub fn gain_linear_at_phase(&self, phase: f32) -> f32 {
        let reduction_frac =
            (curve::evaluate_curve(&self.points, phase).unwrap_or(0.0) / 100.0).clamp(0.0, 1.0);
        let gain_db = reduction_frac * self.depth_db + self.output_gain_db;
        10f32.powf(gain_db / 20.0)
    }

    /// This engine's own current reduction, in dB (always `<= 0.0`,
    /// and excluding `output_gain_db`) — what a `com.slimphony.
    /// dynamics.meter`-style readout should actually display, same
    /// "the meter reports the real computed value, never a display-
    /// side approximation" contract `plans/O.Dynamics.md` established.
    pub fn reduction_db_at_phase(&self, phase: f32) -> f32 {
        let reduction_frac =
            (curve::evaluate_curve(&self.points, phase).unwrap_or(0.0) / 100.0).clamp(0.0, 1.0);
        reduction_frac * self.depth_db
    }

    /// Convenience: `gain_linear_at_phase(phase_at(song_pos_beats))`.
    pub fn gain_linear_at_song_pos(&self, song_pos_beats: f64) -> f32 {
        self.gain_linear_at_phase(self.phase_at(song_pos_beats))
    }

    /// Advances the free-running phase clock by `frames` worth of
    /// beats at `beats_per_sample` — call once per block while the
    /// transport isn't playing, so auditioning the plugin on a stopped
    /// (or loop-preview) project still pumps smoothly instead of
    /// holding at phase `0.0` the whole time, which would make the
    /// Simple view's own live curve/waveform display look frozen/dead
    /// the moment playback stops. `sync_free_running_to` re-syncs this
    /// back to the real transport the instant it starts, so there's no
    /// audible jump on play.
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

    /// Feeds `sample` repeatedly until `process` fires (or panics after
    /// a generous cap) — the smoothed envelope takes a handful of
    /// samples to cross threshold even at a fast `Smooth` setting, so
    /// tests drive it this way rather than assuming a single call
    /// always fires.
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
}
