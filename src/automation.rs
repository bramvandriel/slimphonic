//! Automation data model + real-time evaluation — phase 3 of
//! `plans/D.Automation.md`. `AutomationTrack`/`AutomationClip`/
//! `AutomationPoint` are the track-bound automation model from that
//! plan's section 3-4.1; `evaluate_track` is the pure function
//! `mix_callback` (`audio.rs`) calls once per block, per automation
//! track, to find out whether it has anything to say at the current
//! playhead position.
//!
//! No UI exists yet for any of this (that's phase 4) — for now an
//! `AutomationTrack` can only be built and bound in code. Clip-bound
//! automation (section 4.2 — mod wheel/CC lanes stored on a `MidiClip`)
//! is a separate mechanism entirely and isn't part of this module.
//!
//! Deliberate deviation from the plan's own pseudocode: `time`/`start`/
//! `length` are plain `f32` beats, not a wrapped `Beats` type — this app
//! has no such type; every existing beat position (`MidiNote::start_beat`
//! and friends) is already a bare `f32`, so this matches that convention
//! instead of introducing a new one.

use crate::parameters::ParameterId;

/// How an `AutomationPoint` interpolates *to the next point* in its
/// clip. `Hold`/`Smooth` are exercised by this module's own tests
/// (`interpolate` handles all three identically) but have no production
/// call site yet — nothing can pick a curve kind until phase 4's point
/// editor exists; the temporary hardcoded demo (`ui/top_bar.rs`) only
/// ever uses `Linear`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum CurveKind {
    Linear,
    /// Step function: stays flat at this point's own value until the
    /// next point, then jumps.
    #[allow(dead_code)]
    Hold,
    /// Cosine-eased curve — smooth acceleration/deceleration in and out
    /// of each point, rather than a constant-rate ramp.
    #[allow(dead_code)]
    Smooth,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct AutomationPoint {
    pub time_beats: f32,
    /// In the target parameter's own native range (`parameters::
    /// Parameter`'s own doc comment on why this isn't normalized
    /// `0.0..=1.0` the way the plan's pseudocode has it).
    pub value: f32,
    pub curve: CurveKind,
}

/// One drawn automation curve, positioned in absolute session time
/// (`start_beats`/`length_beats`, same coordinate space `points` live
/// in — unlike clip-bound automation, which is clip-relative).
pub(crate) struct AutomationClip {
    /// Stable identity for editing (moving/deleting this specific clip)
    /// once phase 4's clip editor exists — not read anywhere yet.
    #[allow(dead_code)]
    pub id: u64,
    pub start_beats: f32,
    pub length_beats: f32,
    /// Sorted by `time_beats`; the first point should sit at or before
    /// `start_beats`.
    pub points: Vec<AutomationPoint>,
}

impl AutomationClip {
    fn end_beats(&self) -> f32 {
        self.start_beats + self.length_beats
    }

    /// This clip's own value at `time_beats`, or `None` if `time_beats`
    /// falls outside `[start_beats, end_beats)` entirely (the caller —
    /// `evaluate_track` — decides what "no clip covers this" means).
    fn evaluate(&self, time_beats: f32) -> Option<f32> {
        if time_beats < self.start_beats || time_beats >= self.end_beats() {
            return None;
        }
        let (first, last) = (self.points.first()?, self.points.last()?);
        if time_beats <= first.time_beats {
            return Some(first.value);
        }
        if time_beats >= last.time_beats {
            return Some(last.value);
        }
        // Find the two points straddling `time_beats` and interpolate
        // per the *earlier* point's own `curve` — a single point (only
        // `first`/`last`, same point) is already handled by the two
        // early-returns above, so `windows(2)` never runs on a
        // one-point clip.
        self.points.windows(2).find(|w| time_beats >= w[0].time_beats && time_beats < w[1].time_beats).map(|w| interpolate(&w[0], &w[1], time_beats))
    }
}

fn interpolate(a: &AutomationPoint, b: &AutomationPoint, time_beats: f32) -> f32 {
    let span = (b.time_beats - a.time_beats).max(f32::EPSILON);
    let frac = ((time_beats - a.time_beats) / span).clamp(0.0, 1.0);
    match a.curve {
        CurveKind::Hold => a.value,
        CurveKind::Linear => a.value + (b.value - a.value) * frac,
        CurveKind::Smooth => {
            let eased = (1.0 - (frac * std::f32::consts::PI).cos()) * 0.5;
            a.value + (b.value - a.value) * eased
        }
    }
}

/// One track-bound automation lane: a single `target` parameter (see
/// `ParameterId`'s own "not for now, but keep the door open" note about
/// 1-to-N targets) and a non-overlapping sequence of `clips`, same as an
/// audio/MIDI track's own lane.
pub(crate) struct AutomationTrack {
    /// Stable identity, matching every other track kind's own `id` —
    /// not read anywhere yet (nothing lists automation tracks by id
    /// until phase 4's UI exists), but every other track-like thing in
    /// this app has one, so this does too rather than needing one
    /// retrofitted later.
    #[allow(dead_code)]
    pub id: u64,
    /// Shown as this row's label once phase 4's automation-track rows
    /// exist (`plans/D.Automation.md` section 5) — not read yet.
    #[allow(dead_code)]
    pub name: String,
    pub target: Option<ParameterId>,
    pub clips: Vec<AutomationClip>,
}

impl AutomationTrack {
    pub fn new(id: u64, name: impl Into<String>) -> Self {
        Self { id, name: name.into(), target: None, clips: Vec::new() }
    }
}

/// This track's own value at `time_beats`, or `None` if nothing has
/// happened yet (no clip has ever covered a position at or before
/// `time_beats`) — in which case the caller should leave the target
/// parameter exactly as it already is (its default, or whatever a
/// manual edit last set it to), not force it to anything.
///
/// While `time_beats` falls inside one of `clips`, that clip's own
/// curve wins. Between clips (or after the last one), the parameter
/// holds the most recently automated value rather than snapping back to
/// a default — the plan's own explicit requirement (section 3: "Outside
/// all clips on a lane, the parameter should hold its last automated
/// value... rather than snapping").
pub(crate) fn evaluate_track(track: &AutomationTrack, time_beats: f32) -> Option<f32> {
    if let Some(clip) = track.clips.iter().find(|c| time_beats >= c.start_beats && time_beats < c.end_beats()) {
        return clip.evaluate(time_beats);
    }
    // No clip covers this exact position -- hold whichever earlier
    // clip's own last point is the most recent one at or before
    // `time_beats` (clips are meant to be non-overlapping, but this
    // doesn't assume they're stored in time order).
    track.clips.iter().filter(|c| c.end_beats() <= time_beats).max_by(|a, b| a.end_beats().total_cmp(&b.end_beats())).and_then(|c| c.points.last()).map(|p| p.value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(time_beats: f32, value: f32, curve: CurveKind) -> AutomationPoint {
        AutomationPoint { time_beats, value, curve }
    }

    #[test]
    fn before_any_clip_is_unevaluated() {
        let track = AutomationTrack { id: 1, name: "A".into(), target: None, clips: vec![AutomationClip { id: 1, start_beats: 4.0, length_beats: 4.0, points: vec![point(4.0, 0.5, CurveKind::Linear)] }] };
        assert_eq!(evaluate_track(&track, 0.0), None);
    }

    #[test]
    fn linear_curve_interpolates_between_two_points() {
        let clip = AutomationClip { id: 1, start_beats: 0.0, length_beats: 4.0, points: vec![point(0.0, 0.0, CurveKind::Linear), point(4.0, 1.0, CurveKind::Linear)] };
        let track = AutomationTrack { id: 1, name: "A".into(), target: None, clips: vec![clip] };
        assert_eq!(evaluate_track(&track, 0.0), Some(0.0));
        assert_eq!(evaluate_track(&track, 2.0), Some(0.5));
        // Just short of the clip's own end -- `AutomationClip::evaluate`'s
        // `>= end_beats` exclusive bound means `4.0` itself is *outside*
        // this clip (see `hold_after_a_clip_ends_uses_its_last_point`),
        // so check a point close to, but short of, the end instead.
        assert!((evaluate_track(&track, 3.999).unwrap() - 1.0).abs() < 0.01);
    }

    #[test]
    fn hold_curve_stays_flat_until_the_next_point_then_jumps() {
        let clip = AutomationClip { id: 1, start_beats: 0.0, length_beats: 4.0, points: vec![point(0.0, 0.2, CurveKind::Hold), point(4.0, 0.8, CurveKind::Hold)] };
        let track = AutomationTrack { id: 1, name: "A".into(), target: None, clips: vec![clip] };
        assert_eq!(evaluate_track(&track, 0.0), Some(0.2));
        assert_eq!(evaluate_track(&track, 1.5), Some(0.2));
        assert_eq!(evaluate_track(&track, 3.999), Some(0.2));
    }

    #[test]
    fn smooth_curve_eases_rather_than_moving_at_a_constant_rate() {
        let clip = AutomationClip { id: 1, start_beats: 0.0, length_beats: 4.0, points: vec![point(0.0, 0.0, CurveKind::Smooth), point(4.0, 1.0, CurveKind::Smooth)] };
        let track = AutomationTrack { id: 1, name: "A".into(), target: None, clips: vec![clip] };
        // At the very start of the ease-in, a smooth curve should have
        // moved *less* than a linear curve would have by the same
        // fraction of the way through.
        let smooth_quarter = evaluate_track(&track, 1.0).unwrap();
        assert!(smooth_quarter < 0.25, "expected the smooth curve to ease in slower than linear at the 1/4 mark, got {smooth_quarter}");
        // Symmetric: reaches the midpoint value exactly at the midpoint.
        let smooth_half = evaluate_track(&track, 2.0).unwrap();
        assert!((smooth_half - 0.5).abs() < 0.01);
    }

    #[test]
    fn single_point_clip_holds_that_one_value_for_its_whole_duration() {
        let clip = AutomationClip { id: 1, start_beats: 0.0, length_beats: 4.0, points: vec![point(0.0, 0.7, CurveKind::Linear)] };
        let track = AutomationTrack { id: 1, name: "A".into(), target: None, clips: vec![clip] };
        assert_eq!(evaluate_track(&track, 0.0), Some(0.7));
        assert_eq!(evaluate_track(&track, 2.0), Some(0.7));
        assert_eq!(evaluate_track(&track, 3.9), Some(0.7));
    }

    #[test]
    fn hold_after_a_clip_ends_uses_its_last_point_rather_than_snapping() {
        let clip = AutomationClip { id: 1, start_beats: 0.0, length_beats: 4.0, points: vec![point(0.0, 0.0, CurveKind::Linear), point(4.0, 0.9, CurveKind::Linear)] };
        let track = AutomationTrack { id: 1, name: "A".into(), target: None, clips: vec![clip] };
        // Right at and after the clip's own end, still holding 0.9 --
        // not `None` (which the caller would read as "leave it alone",
        // not "force it back to some default").
        assert_eq!(evaluate_track(&track, 4.0), Some(0.9));
        assert_eq!(evaluate_track(&track, 100.0), Some(0.9));
    }

    #[test]
    fn a_later_clip_takes_over_from_the_earlier_ones_hold() {
        let early = AutomationClip { id: 1, start_beats: 0.0, length_beats: 2.0, points: vec![point(0.0, 0.1, CurveKind::Hold)] };
        let later = AutomationClip { id: 2, start_beats: 8.0, length_beats: 2.0, points: vec![point(8.0, 0.9, CurveKind::Hold)] };
        let track = AutomationTrack { id: 1, name: "A".into(), target: None, clips: vec![early, later] };
        // Gap between the two clips -- holds the earlier clip's own
        // last value.
        assert_eq!(evaluate_track(&track, 5.0), Some(0.1));
        // Inside the later clip -- that one's own curve wins outright.
        assert_eq!(evaluate_track(&track, 8.5), Some(0.9));
    }
}
