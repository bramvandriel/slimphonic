//! Shared DSP core for the Wumsgeber ducker/shaper (`plans/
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
/// CurvePoint` list `WumsgeberEngine::set_shape` stores, from plain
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
pub fn build_shape_points(attack_frac: f32, hold_frac: f32, release_frac: f32, tension: f32) -> [curve::CurvePoint; 4] {
    let attack_frac = attack_frac.clamp(0.0, 0.9);
    let hold_end = (attack_frac + hold_frac.max(0.0)).min(0.95);
    let release_end = (hold_end + release_frac.max(0.001)).clamp(hold_end + 0.001, 0.99);
    [
        curve::CurvePoint { id: 0, time: 0.0, value: 100.0, tension: 0.0 },
        curve::CurvePoint { id: 1, time: attack_frac, value: 100.0, tension: 0.0 },
        curve::CurvePoint { id: 2, time: hold_end, value: 100.0, tension: tension.clamp(-1.0, 1.0) },
        curve::CurvePoint { id: 3, time: release_end, value: 0.0, tension: 0.0 },
    ]
}

/// One instance's own live state: the current shape/rate/depth, plus
/// the free-running phase clock (see `advance_free_running`'s own doc
/// comment) — everything the plugin's own `process()` needs each
/// block, and everything the GUI needs to draw the identical curve.
#[derive(Clone)]
pub struct WumsgeberEngine {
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
}

impl Default for WumsgeberEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl WumsgeberEngine {
    pub fn new() -> Self {
        Self { cycle_beats: cycle_beats_for_rate_index(2), points: build_shape_points(0.02, 0.0, 0.7, 0.3), depth_db: -12.0, output_gain_db: 0.0, free_song_pos_beats: 0.0 }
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
        let reduction_frac = (curve::evaluate_curve(&self.points, phase).unwrap_or(0.0) / 100.0).clamp(0.0, 1.0);
        let gain_db = reduction_frac * self.depth_db + self.output_gain_db;
        10f32.powf(gain_db / 20.0)
    }

    /// This engine's own current reduction, in dB (always `<= 0.0`,
    /// and excluding `output_gain_db`) — what a `com.slimphony.
    /// dynamics.meter`-style readout should actually display, same
    /// "the meter reports the real computed value, never a display-
    /// side approximation" contract `plans/O.Dynamics.md` established.
    pub fn reduction_db_at_phase(&self, phase: f32) -> f32 {
        let reduction_frac = (curve::evaluate_curve(&self.points, phase).unwrap_or(0.0) / 100.0).clamp(0.0, 1.0);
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
        let mut engine = WumsgeberEngine::new();
        engine.depth_db = -18.0;
        let gain_at_zero = engine.gain_linear_at_phase(0.0);
        let expected = 10f32.powf(-18.0 / 20.0);
        assert!((gain_at_zero - expected).abs() < 0.01, "expected the cycle's own start to sit at full depth, got {gain_at_zero}, expected {expected}");
    }

    #[test]
    fn the_envelope_recovers_to_unity_before_the_cycle_wraps() {
        let mut engine = WumsgeberEngine::new();
        engine.set_shape(0.02, 0.0, 0.3, 0.0);
        let recovered = engine.gain_linear_at_phase(0.9);
        assert!((recovered - 1.0).abs() < 0.01, "expected full recovery well before the cycle wraps, got {recovered}");
    }

    #[test]
    fn phase_wraps_across_multiple_cycles() {
        let mut engine = WumsgeberEngine::new();
        engine.cycle_beats = 1.0;
        assert!((engine.phase_at(0.0) - 0.0).abs() < 1e-6);
        assert!((engine.phase_at(1.0) - 0.0).abs() < 1e-6);
        assert!((engine.phase_at(2.5) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn output_gain_shifts_every_phase_equally() {
        let mut engine = WumsgeberEngine::new();
        engine.output_gain_db = 6.0;
        let at_unity = engine.gain_linear_at_phase(0.99); // recovered, no reduction
        let expected = 10f32.powf(6.0 / 20.0);
        assert!((at_unity - expected).abs() < 0.01, "expected makeup gain to apply even with no reduction active, got {at_unity}");
    }

    #[test]
    fn free_running_clock_advances_and_resyncs() {
        let mut engine = WumsgeberEngine::new();
        engine.advance_free_running(1000, 0.001);
        assert!((engine.free_song_pos_beats() - 1.0).abs() < 1e-6);
        engine.sync_free_running_to(4.0);
        assert_eq!(engine.free_song_pos_beats(), 4.0);
    }
}
