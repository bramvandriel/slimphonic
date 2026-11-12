//! Shared DSP core for the Wummsgeber ducker/shaper, used by both the
//! plugin's `process()` and the GUI's live curve/meter rendering: a
//! single band, one repeating free-drawn level curve of 2 to 16
//! `curve::CurvePoint`s over one cycle, host tempo synced or audio
//! triggered. Multiband is a later phase.

/// The cycle length for one of the 6 sync divisions (`1/1` to `1/32`), a
/// bare index so it round-trips through a stepped `clap.params` value.
pub fn cycle_beats_for_rate_index(rate_index: u32) -> f32 {
    // Index 0 = 1/1 (a 4-beat bar, time-signature-agnostic), halving per
    // step down to 1/32.
    4.0 / (1u32 << rate_index.min(5)) as f32
}

/// Most points a shape can hold: the plugin exposes this many
/// Time/Level/Tension param slots.
pub const MAX_SHAPE_POINTS: usize = 16;
/// Fewest points a shape can hold: one at each end of the cycle.
pub const MIN_SHAPE_POINTS: usize = 2;

/// One curated shape for the panel's preset strip: `points` as
/// `(time, level, tension)`, `time` a fraction of the cycle, `level` a
/// percentage (`100` = unity, `0` = the full Mix), `tension` the bow to
/// the next point (see `curve::CurvePoint`; positive eases in, negative
/// eases out). Every preset starts at time `0`, ends at `1` and starts
/// and ends on the same level, so the cycle wraps without a click.
#[derive(Clone, Copy, Debug)]
pub struct ShapePreset {
    pub name: &'static str,
    /// When to reach for it, one line, for the panel's hover text.
    pub description: &'static str,
    pub points: &'static [(f32, f32, f32)],
}

/// The ten shapes the panel offers, in strip order; the first is the
/// default. A duck that starts on the beat is drawn as a fall over the
/// last 1-3 % of the cycle, since both ends share one level: at a 1/4
/// rate and 128 BPM that's a 5-14 ms fade landing on the beat.
pub const PRESETS: [ShapePreset; 10] = [
    ShapePreset {
        name: "Classic",
        description: "All-rounder: ducks almost fully right after the beat, then an \
                      S-shaped rise back to unity by 40 %",
        points: &[
            (0.00, 20.0, -0.3),
            (0.06, 2.0, 0.5),
            (0.21, 72.0, -0.5),
            (0.40, 100.0, 0.0),
            (0.96, 100.0, 0.4),
            (1.00, 20.0, 0.0),
        ],
    },
    ShapePreset {
        name: "Pump",
        description: "The obvious EDM pump: full duck on the kick, a slow-then-fast \
                      rise, back at unity a sixteenth before the next kick",
        points: &[
            (0.00, 0.0, 0.0),
            (0.04, 0.0, 0.5),
            (0.70, 100.0, 0.0),
            (0.99, 100.0, 0.0),
            (1.00, 0.0, 0.0),
        ],
    },
    ShapePreset {
        name: "Comp",
        description: "Like a compressor's release: fast out of the duck, easing into \
                      unity. Natural, less obvious pumping",
        points: &[
            (0.00, 0.0, -0.6),
            (0.60, 100.0, 0.0),
            (0.99, 100.0, 0.0),
            (1.00, 0.0, 0.0),
        ],
    },
    ShapePreset {
        name: "Glue",
        description: "Subtle breathing for pads, synth buses and reverb returns: never \
                      below 60 %, a few dB you feel rather than hear",
        points: &[
            (0.00, 60.0, -0.4),
            (0.35, 100.0, 0.0),
            (0.99, 100.0, 0.0),
            (1.00, 60.0, 0.0),
        ],
    },
    ShapePreset {
        name: "Tight",
        description: "Clears only the kick's transient, back by 18 %: bass and busy \
                      parts in a dense mix, with no audible pumping",
        points: &[
            (0.00, 0.0, 0.0),
            (0.02, 0.0, -0.5),
            (0.18, 100.0, 0.0),
            (0.99, 100.0, 0.0),
            (1.00, 0.0, 0.0),
        ],
    },
    ShapePreset {
        name: "Sub",
        description: "For sub bass: stays down through the kick's body, then a slow \
                      S-shaped fade up, so the low end never clashes",
        points: &[
            (0.00, 0.0, 0.0),
            (0.12, 0.0, 0.5),
            (0.45, 50.0, -0.5),
            (0.80, 100.0, 0.0),
            (0.99, 100.0, 0.0),
            (1.00, 0.0, 0.0),
        ],
    },
    ShapePreset {
        name: "Roll",
        description: "Trance rolling bass: a steady rise across the whole beat, \
                      swelling toward the next kick",
        points: &[
            (0.00, 0.0, 0.0),
            (0.02, 0.0, 0.0),
            (0.90, 100.0, 0.0),
            (0.99, 100.0, 0.0),
            (1.00, 0.0, 0.0),
        ],
    },
    ShapePreset {
        name: "Gate",
        description: "On/off chop, shut on the beat and open on the offbeat: trance \
                      gates, offbeat pads and hats (turn Mix up for a full cut)",
        points: &[
            (0.00, 0.0, 0.0),
            (0.48, 0.0, 0.0),
            (0.50, 100.0, 0.0),
            (0.98, 100.0, 0.0),
            (1.00, 0.0, 0.0),
        ],
    },
    ShapePreset {
        name: "Swell",
        description: "Reverse sidechain 'suction': quiet after the beat, then swelling \
                      hard into the next one. Synths, noise, risers",
        points: &[
            (0.00, 0.0, 0.0),
            (0.25, 0.0, 0.7),
            (0.97, 100.0, 0.0),
            (1.00, 0.0, 0.0),
        ],
    },
    ShapePreset {
        name: "Decay",
        description: "Keeps the hit, then fades it away: trims kick and percussion \
                      tails, or gives an appear-and-decay reverse pump",
        points: &[
            (0.00, 100.0, 0.0),
            (0.10, 100.0, -0.5),
            (0.50, 0.0, 0.0),
            (0.97, 0.0, 0.0),
            (1.00, 100.0, 0.0),
        ],
    },
];

/// The shape a fresh instance starts with: the first preset. The one
/// source of the plugin's defaults.
pub const DEFAULT_SHAPE: &[(f32, f32, f32)] = PRESETS[0].points;

/// Point slot `slot`'s default `(time, level, tension)`: `DEFAULT_SHAPE`,
/// then unity at the cycle end for the slots it doesn't fill.
pub fn default_shape_slot(slot: usize) -> (f32, f32, f32) {
    DEFAULT_SHAPE
        .get(slot)
        .copied()
        .unwrap_or((1.0, 100.0, 0.0))
}

/// Writes `raw` `(time, level, tension)` points into `out` as a valid
/// shape and returns how many it holds. Never allocates, since the plugin
/// runs it on the audio thread every block. The count is clamped to
/// `MIN_SHAPE_POINTS..=MAX_SHAPE_POINTS` (a missing point pads as unity
/// at the cycle end); the first point is pinned to time `0.0` and the
/// last to `1.0`, every other time is kept between the previous one and
/// `1.0`, levels are clamped to `0..=100` and tensions to `-1..=1`. The
/// last point takes the first point's level: two different levels would
/// click at every cycle wrap. A non-finite value reads as the lower
/// bound.
pub fn sanitize_shape(
    raw: &[(f32, f32, f32)],
    out: &mut [curve::CurvePoint; MAX_SHAPE_POINTS],
) -> usize {
    let count = raw.len().clamp(MIN_SHAPE_POINTS, MAX_SHAPE_POINTS);
    let finite_or = |v: f32, fallback: f32| if v.is_finite() { v } else { fallback };
    let mut previous_time = 0.0;
    let mut first_level = 0.0;
    for (i, point) in out.iter_mut().enumerate().take(count) {
        let (time, level, tension) = raw.get(i).copied().unwrap_or((1.0, 100.0, 0.0));
        let time = if i == 0 {
            0.0
        } else if i == count - 1 {
            1.0
        } else {
            finite_or(time, previous_time).clamp(previous_time, 1.0)
        };
        previous_time = time;
        let level = if i == count - 1 {
            first_level
        } else {
            finite_or(level, 0.0).clamp(0.0, 100.0)
        };
        if i == 0 {
            first_level = level;
        }
        *point = curve::CurvePoint {
            id: i as u64,
            time,
            value: level,
            tension: finite_or(tension, 0.0).clamp(-1.0, 1.0),
            kind: curve::PointKind::Smooth,
        };
    }
    count
}

/// The Mix param's range and default, in dB of ducking at a level of
/// `0` (stored positive, so the knob turns right for more ducking).
pub const MAX_MIX_DB: f32 = 40.0;
pub const DEFAULT_MIX_DB: f32 = 12.0;

/// How the Mix param reads: the reduction it gives, "-12.0 dB", with no
/// minus sign at zero.
pub fn mix_text(mix_db: f32) -> String {
    if mix_db.abs() < 0.05 {
        "0.0 dB".to_string()
    } else {
        format!("-{:.1} dB", mix_db.abs())
    }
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
            threshold_linear: decibel::db_to_gain(-20.0),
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
        self.threshold_linear = decibel::db_to_gain(sensitivity_db);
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
    /// The shape's storage; only the first `point_count` are live. Fixed
    /// size so `set_points` never allocates on the audio thread.
    points: [curve::CurvePoint; MAX_SHAPE_POINTS],
    point_count: usize,
    /// The "Mix": how many dB a level of `0` ducks by, a positive amount
    /// (`12.0` ducks to -12 dB); `100` is always unity.
    pub mix_db: f32,
    /// The curve's delay as a fraction of the cycle (`0.0..=0.5`): the
    /// whole curve plays that much later, in both trigger modes.
    pub offset_cycles: f32,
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
        let mut points = [curve::CurvePoint {
            id: 0,
            time: 0.0,
            value: 100.0,
            tension: 0.0,
            kind: curve::PointKind::Smooth,
        }; MAX_SHAPE_POINTS];
        let point_count = sanitize_shape(DEFAULT_SHAPE, &mut points);
        Self {
            cycle_beats: cycle_beats_for_rate_index(2),
            points,
            point_count,
            mix_db: DEFAULT_MIX_DB,
            offset_cycles: 0.0,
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
        self.audio_triggered_elapsed_cycles().min(1.0) as f32
    }

    /// Cycles since the last transient, not clamped.
    fn audio_triggered_elapsed_cycles(&self) -> f64 {
        self.audio_triggered_elapsed_beats / self.cycle_beats.max(0.001) as f64
    }

    /// Advances the audio-triggered clock by one sample's beats; call
    /// after `audio_triggered_gain_linear` has read this sample.
    pub fn advance_audio_triggered(&mut self, beats: f64) {
        self.audio_triggered_elapsed_beats += beats;
    }

    /// Audio mode's reduction in dB: the curve over the cycle since the
    /// last transient, minus its last segment, then that segment's start
    /// level held until the next hit. The last segment only exists to
    /// lead back into the next beat in Sync mode (the ends are linked);
    /// played after a hit it would dip and then jump back up, a tick. So a
    /// duck that recovers to unity passes the signal untouched between
    /// hits, and a curve that ends low (Decay) keeps trimming until the
    /// next one.
    ///
    /// The offset delays the cycle: until it has passed, the level is the
    /// held end level.
    pub fn audio_triggered_reduction_db(&self) -> f32 {
        let points = self.points();
        let body = &points[..points.len() - 1];
        let phase = (self.audio_triggered_elapsed_cycles() - self.offset_cycles as f64).min(1.0);
        let level = curve::evaluate_curve(body, if phase < 0.0 { 1.0 } else { phase as f32 })
            .unwrap_or(100.0)
            .clamp(0.0, 100.0);
        -(1.0 - level / 100.0) * self.mix_db.max(0.0)
    }

    /// Audio mode's linear gain: `audio_triggered_reduction_db` as a
    /// factor.
    pub fn audio_triggered_gain_linear(&self) -> f32 {
        decibel::db_to_gain(self.audio_triggered_reduction_db())
    }

    /// Replaces the shape with `raw` `(time, level, tension)` points,
    /// sanitized by `sanitize_shape`. Allocation-free.
    pub fn set_points(&mut self, raw: &[(f32, f32, f32)]) {
        self.point_count = sanitize_shape(raw, &mut self.points);
    }

    /// The live shape, sorted by time from `0.0` to `1.0`.
    pub fn points(&self) -> &[curve::CurvePoint] {
        &self.points[..self.point_count]
    }

    /// The curve's level (`0..=100`) at `phase`.
    pub fn level_at_phase(&self, phase: f32) -> f32 {
        curve::evaluate_curve(self.points(), phase)
            .unwrap_or(100.0)
            .clamp(0.0, 100.0)
    }

    /// Phase (`0.0..1.0`) within the cycle at `song_pos_beats`;
    /// `rem_euclid` so a negative position still wraps correctly.
    pub fn phase_at(&self, song_pos_beats: f64) -> f32 {
        let cycle = self.cycle_beats.max(0.001) as f64;
        (song_pos_beats.rem_euclid(cycle) / cycle) as f32
    }

    /// Where on the stored curve the cycle's `phase` reads: the curve
    /// sits `offset_cycles` later, wrapping around the cycle's ends.
    fn curve_phase(&self, phase: f32) -> f32 {
        if self.offset_cycles == 0.0 {
            phase
        } else {
            (phase - self.offset_cycles).rem_euclid(1.0)
        }
    }

    /// The linear gain at `phase`: the reduction as a factor.
    pub fn gain_linear_at_phase(&self, phase: f32) -> f32 {
        decibel::db_to_gain(self.reduction_db_at_phase(phase))
    }

    /// The current reduction in dB (`<= 0.0`): the real computed value a
    /// meter should show. A level of `100` is no reduction, `0` the full
    /// `-mix_db`.
    pub fn reduction_db_at_phase(&self, phase: f32) -> f32 {
        -(1.0 - self.level_at_phase(self.curve_phase(phase)) / 100.0) * self.mix_db.max(0.0)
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

    /// A level maps linearly into dB: 100 is unity, 0 the full Mix,
    /// 50 half of it.
    #[test]
    fn level_maps_linearly_into_the_depth_in_db() {
        let mut engine = WummsgeberEngine::new();
        engine.mix_db = 18.0;
        for (level, expected_db) in [(100.0, 0.0), (50.0, -9.0), (0.0, -18.0)] {
            engine.set_points(&[(0.0, level, 0.0), (1.0, level, 0.0)]);
            let reduction = engine.reduction_db_at_phase(0.3);
            assert!(
                (reduction - expected_db).abs() < 1e-4,
                "level {level}: {reduction} dB"
            );
            let gain = engine.gain_linear_at_phase(0.3);
            let expected_gain = 10f32.powf(expected_db / 20.0);
            assert!((gain - expected_gain).abs() < 1e-4, "level {level}: {gain}");
        }
    }

    /// The default shape as drawn: ~20 at the beat, a dip to almost
    /// nothing right after it, a steady rise to unity by 40 % of the
    /// cycle, flat unity to 96 %, then down to 20 again at the wrap.
    #[test]
    fn the_default_shape_matches_its_description() {
        let engine = WummsgeberEngine::new();
        let level = |p: f32| engine.level_at_phase(p);
        assert!((level(0.0) - 20.0).abs() < 1e-4);
        assert!((level(1.0) - 20.0).abs() < 1e-4, "seamless wrap");
        let (min_phase, min_level) = (0..=400)
            .map(|i| i as f32 / 1000.0)
            .map(|p| (p, level(p)))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap();
        assert!((min_level - 2.0).abs() < 1.0, "dip to ~2, got {min_level}");
        assert!(
            (0.03..=0.09).contains(&min_phase),
            "dip near 0.06, at {min_phase}"
        );
        let mut previous = min_level;
        for i in 60..=400 {
            let l = level(i as f32 / 1000.0);
            assert!(
                l + 1e-3 >= previous,
                "rise not monotonic at {i}: {l} < {previous}"
            );
            previous = l;
        }
        assert!((level(0.40) - 100.0).abs() < 1e-4);
        for i in 400..=960 {
            assert!(
                (level(i as f32 / 1000.0) - 100.0).abs() < 1e-3,
                "flat top at {i}"
            );
        }
        assert!(level(0.99) < 90.0, "a sharp drop at the very end");
    }

    #[test]
    fn sanitize_pins_the_ends_and_keeps_times_ordered() {
        let mut out = [curve::CurvePoint {
            id: 0,
            time: 0.0,
            value: 0.0,
            tension: 0.0,
            kind: curve::PointKind::Smooth,
        }; MAX_SHAPE_POINTS];
        let raw = [
            (0.3, 50.0, 0.0),
            (0.6, 150.0, 2.0),
            (0.2, -10.0, -3.0),
            (f32::NAN, 70.0, f32::NAN),
            (0.5, 20.0, 0.0),
        ];
        let n = sanitize_shape(&raw, &mut out);
        assert_eq!(n, 5);
        let times: Vec<f32> = out[..n].iter().map(|p| p.time).collect();
        assert_eq!(times, vec![0.0, 0.6, 0.6, 0.6, 1.0]);
        let values: Vec<f32> = out[..n].iter().map(|p| p.value).collect();
        assert_eq!(values, vec![50.0, 100.0, 0.0, 70.0, 50.0]);
        let tensions: Vec<f32> = out[..n].iter().map(|p| p.tension).collect();
        assert_eq!(tensions, vec![0.0, 1.0, -1.0, 0.0, 0.0]);
    }

    #[test]
    fn sanitize_bounds_the_point_count() {
        let mut out = [curve::CurvePoint {
            id: 0,
            time: 0.0,
            value: 0.0,
            tension: 0.0,
            kind: curve::PointKind::Smooth,
        }; MAX_SHAPE_POINTS];
        // Too few: padded to two, the missing end on the first level.
        assert_eq!(sanitize_shape(&[(0.5, 20.0, 0.0)], &mut out), 2);
        assert_eq!((out[0].time, out[0].value), (0.0, 20.0));
        assert_eq!((out[1].time, out[1].value), (1.0, 20.0));
        assert_eq!(sanitize_shape(&[], &mut out), 2);
        // Too many: only the first MAX_SHAPE_POINTS, the last pinned to 1.
        let many: Vec<(f32, f32, f32)> = (0..40).map(|i| (i as f32 / 40.0, 50.0, 0.0)).collect();
        assert_eq!(sanitize_shape(&many, &mut out), MAX_SHAPE_POINTS);
        assert_eq!(out[MAX_SHAPE_POINTS - 1].time, 1.0);
    }

    /// The engine's own entry point keeps only the live points.
    #[test]
    fn set_points_replaces_the_live_shape() {
        let mut engine = WummsgeberEngine::new();
        assert_eq!(engine.points().len(), DEFAULT_SHAPE.len());
        engine.set_points(&[(0.0, 0.0, 0.0), (0.5, 100.0, 0.0), (1.0, 0.0, 0.0)]);
        assert_eq!(engine.points().len(), 3);
        assert!((engine.level_at_phase(0.25) - 50.0).abs() < 1e-3);
    }

    #[test]
    fn phase_wraps_across_multiple_cycles() {
        let mut engine = WummsgeberEngine::new();
        engine.cycle_beats = 1.0;
        assert!((engine.phase_at(0.0) - 0.0).abs() < 1e-6);
        assert!((engine.phase_at(1.0) - 0.0).abs() < 1e-6);
        assert!((engine.phase_at(2.5) - 0.5).abs() < 1e-6);
    }

    /// Mix is a positive amount: at level 0 the reduction is `-mix`, the
    /// flat top stays at unity whatever Mix is, and 0 ducks nothing.
    #[test]
    fn mix_sets_the_reduction_at_level_zero() {
        let mut engine = WummsgeberEngine::new();
        engine.set_points(&[(0.0, 0.0, 0.0), (1.0, 0.0, 0.0)]);
        for mix in [0.0, 12.0, 40.0] {
            engine.mix_db = mix;
            assert!(
                (engine.reduction_db_at_phase(0.5) + mix).abs() < 1e-4,
                "{mix}"
            );
        }
        let engine = WummsgeberEngine::new();
        assert_eq!(engine.mix_db, DEFAULT_MIX_DB);
        assert!(
            (engine.gain_linear_at_phase(0.6) - 1.0).abs() < 1e-6,
            "unity"
        );
    }

    #[test]
    fn mix_text_reads_as_a_reduction() {
        assert_eq!(mix_text(12.0), "-12.0 dB");
        assert_eq!(mix_text(40.0), "-40.0 dB");
        assert_eq!(mix_text(0.0), "0.0 dB");
    }

    /// Every preset is a valid shape as written: sanitize leaves it
    /// untouched, it spans the cycle and its ends share one level.
    #[test]
    fn every_preset_is_sanitize_clean_with_linked_ends() {
        let mut out = [curve::CurvePoint {
            id: 0,
            time: 0.0,
            value: 0.0,
            tension: 0.0,
            kind: curve::PointKind::Smooth,
        }; MAX_SHAPE_POINTS];
        let mut names = std::collections::HashSet::new();
        for preset in PRESETS {
            assert!(names.insert(preset.name), "duplicate {}", preset.name);
            assert!(!preset.description.is_empty());
            let points = preset.points;
            assert!(
                (MIN_SHAPE_POINTS..=MAX_SHAPE_POINTS).contains(&points.len()),
                "{}",
                preset.name
            );
            assert_eq!(points[0].0, 0.0, "{}", preset.name);
            assert_eq!(points[points.len() - 1].0, 1.0, "{}", preset.name);
            assert_eq!(points[0].1, points[points.len() - 1].1, "{}", preset.name);
            let n = sanitize_shape(points, &mut out);
            let sanitized: Vec<(f32, f32, f32)> = out[..n]
                .iter()
                .map(|p| (p.time, p.value, p.tension))
                .collect();
            assert_eq!(sanitized, points.to_vec(), "{}", preset.name);
        }
        assert_eq!(DEFAULT_SHAPE, PRESETS[0].points);
    }

    /// A last level that differs from the first is replaced by it.
    #[test]
    fn sanitize_links_the_last_level_to_the_first() {
        let mut out = [curve::CurvePoint {
            id: 0,
            time: 0.0,
            value: 0.0,
            tension: 0.0,
            kind: curve::PointKind::Smooth,
        }; MAX_SHAPE_POINTS];
        let n = sanitize_shape(
            &[(0.0, 30.0, 0.0), (0.5, 100.0, 0.0), (1.0, 80.0, 0.0)],
            &mut out,
        );
        assert_eq!(out[n - 1].value, 30.0);
        let engine = {
            let mut e = WummsgeberEngine::new();
            e.set_points(&[(0.0, 10.0, 0.0), (1.0, 90.0, 0.0)]);
            e
        };
        assert!((engine.level_at_phase(0.0) - engine.level_at_phase(1.0)).abs() < 1e-6);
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

    /// Audio mode skips each preset's wrap-back segment: the level late in
    /// the cycle equals the level held after it, so a hit never ends in a
    /// dip-and-jump tick.
    #[test]
    fn audio_mode_holds_every_preset_without_a_jump_at_the_cycle_end() {
        let level = |engine: &WummsgeberEngine| {
            100.0 * (1.0 + engine.audio_triggered_reduction_db() / engine.mix_db)
        };
        for preset in PRESETS.iter() {
            let mut engine = WummsgeberEngine::new();
            engine.cycle_beats = 1.0;
            engine.set_points(preset.points);
            engine.audio_triggered_elapsed_beats = 0.999;
            let late = level(&engine);
            engine.audio_triggered_elapsed_beats = 5.0;
            let held = level(&engine);
            assert!(
                (late - held).abs() < 0.01,
                "{}: {late} late in the cycle, then {held} held",
                preset.name
            );
        }
        let held_by = |name: &str| {
            let preset = PRESETS.iter().find(|p| p.name == name).unwrap();
            let mut engine = WummsgeberEngine::new();
            engine.set_points(preset.points);
            engine.audio_triggered_reduction_db()
        };
        assert_eq!(held_by("Pump"), 0.0, "a recovering duck passes the signal");
        assert!(
            held_by("Decay") < -1.0,
            "Decay keeps trimming until the next hit"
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
        assert!(
            engine.audio_triggered_reduction_db() < -1.0,
            "the default shape ducks on the hit"
        );
        engine.advance_audio_triggered(2.0); // well past a 1.0-beat cycle
        assert!(
            (engine.audio_triggered_phase() - 1.0).abs() < 1e-6,
            "expected phase to clamp at 1.0 (held at full recovery), not keep climbing or wrap"
        );
        // The default curve ends ducked (level 40), but a played-out
        // cycle holds unity until the next hit.
        assert_eq!(engine.audio_triggered_reduction_db(), 0.0);
        assert!((engine.audio_triggered_gain_linear() - 1.0).abs() < 1e-6);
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

    fn classic_engine(offset_cycles: f32) -> WummsgeberEngine {
        let mut engine = WummsgeberEngine::new();
        engine.cycle_beats = 1.0;
        engine.mix_db = 24.0;
        engine.offset_cycles = offset_cycles;
        engine
    }

    /// Sync: an offset of x plays the whole curve x of a cycle later,
    /// wrapping at the ends; an offset of 0 is the curve untouched.
    #[test]
    fn sync_offset_moves_the_curve_later_by_that_fraction_of_a_cycle() {
        let plain = classic_engine(0.0);
        let shifted = classic_engine(0.3);
        for i in 0..200 {
            let phase = i as f32 / 200.0;
            let later = (phase + 0.3).rem_euclid(1.0);
            assert!(
                (shifted.reduction_db_at_phase(later) - plain.reduction_db_at_phase(phase)).abs()
                    < 1e-3,
                "phase {phase}"
            );
        }
        for i in 0..=100 {
            let phase = i as f32 / 100.0;
            let untouched = -(1.0 - plain.level_at_phase(phase) / 100.0) * plain.mix_db;
            assert_eq!(
                plain.reduction_db_at_phase(phase).to_bits(),
                untouched.to_bits()
            );
        }
    }

    /// Audio: a positive offset delays the hit's curve by that much and
    /// holds the end level until then; a negative one reads as zero.
    #[test]
    fn audio_offset_delays_the_triggered_curve_and_a_negative_one_reads_as_zero() {
        let at = |engine: &mut WummsgeberEngine, elapsed: f64| {
            engine.audio_triggered_elapsed_beats = elapsed;
            engine.audio_triggered_reduction_db()
        };
        let mut plain = classic_engine(0.0);
        let mut delayed = classic_engine(0.25);
        let held = at(&mut plain, 5.0);
        for i in 0..100 {
            let elapsed = i as f64 / 100.0;
            assert!((at(&mut delayed, elapsed + 0.25) - at(&mut plain, elapsed)).abs() < 1e-4);
            // Sync: the same fraction of the cycle, the other way round.
            assert!(
                (delayed.reduction_db_at_phase((elapsed as f32 + 0.25).rem_euclid(1.0))
                    - plain.reduction_db_at_phase(elapsed as f32))
                .abs()
                    < 1e-3
            );
        }
        for elapsed in [0.0, 0.1, 0.2499] {
            assert_eq!(at(&mut delayed, elapsed), held, "waiting at {elapsed}");
        }
        assert_eq!(at(&mut delayed, 5.0), held);
    }
}
