//! A small, reusable "free-draw" curve: a sorted list of points, each
//! carrying its own `tension` that bows the interpolation to the
//! *next* point — continuous and monotonic in time for the whole
//! `-1.0..=1.0` tension range, so the curve never doubles back on
//! itself. Extracted from `automation::AutomationPoint`/`interpolate`
//! (`src/automation.rs`), which had exactly this shape already, tied
//! to beats-on-a-timeline — this crate keeps the same math but leaves
//! the unit of `time` up to the caller (beats for an automation clip,
//! `0.0..=1.0` phase-of-cycle for `plugins/slimphony_wummsgeber`'s own
//! looping envelope, `plans/Q.EnvelopeShaper.md`, or normalized input
//! level for `plugins/slimphony_saturation`'s own custom waveshaping
//! curve, `plans/R.Saturation.md`) rather than assuming any one of
//! them. `automation.rs` now builds its own beats-relative
//! `AutomationPoint` on top of [`CurvePoint`]/[`interpolate`]/
//! [`evaluate_curve`] instead of keeping a second, parallel copy of
//! this math — one implementation, per this project's own "reuse
//! before you build a second copy" convention (`plans/
//! J.StyleGuideAndTips.md` §7).

/// Whether a point's own curve stays smooth through it or is allowed a
/// visible kink — the same distinction a vector-graphics pen tool's
/// "smooth vs corner anchor point" toggle makes, applied here to a
/// free-draw curve rather than Bezier handles. Every existing caller
/// (`automation.rs`, `wummsgeber_core`) always used `Smooth` (the only
/// behavior that existed before this was added) — passing it
/// explicitly rather than defaulting it silently keeps that choice
/// visible at each call site, per this project's own "no implicit
/// backwards-compatibility shims" convention.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointKind {
    /// This point's neighboring segments still bow according to
    /// `tension`, same as before this enum existed.
    Smooth,
    /// Both segments touching this point are forced straight
    /// (`tension` effectively `0.0` on whichever side(s) touch it),
    /// regardless of what `tension` is actually set to — the simplest,
    /// most predictable way to guarantee a point *reads* as a genuine
    /// corner rather than depending on the surrounding tension values
    /// happening to differ enough to look like one.
    Corner,
}

/// One point on a curve. `time` is caller-defined units (never
/// re-derived or clamped by this crate itself) — the caller is
/// responsible for keeping a curve's own points sorted by `time`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CurvePoint {
    /// Stable identity within its own curve, independent of position
    /// in whatever `Vec` holds it — same reason `piano_roll::MidiNote`
    /// (and the `AutomationPoint` this was extracted from) has one.
    pub id: u64,
    pub time: f32,
    /// This curve's own value at `time` — caller-defined range/units
    /// (automation uses `0.0..=100.0`; a looping envelope might use
    /// `0.0..=1.0`).
    pub value: f32,
    /// This segment's own curve, from this point to the *next* one:
    /// `0.0` a straight line, `-1.0..0.0` bows toward holding low
    /// longer then rising late, `0.0..1.0` bows toward rising early
    /// then holding high — see [`interpolate`]. Meaningless on a
    /// curve's very last point (nothing after it to curve toward), and
    /// overridden to behave as `0.0` on either side of a [`PointKind::
    /// Corner`] point regardless of its actual value — see `kind`.
    pub tension: f32,
    /// See [`PointKind`].
    pub kind: PointKind,
}

/// Interpolates the curve between `a` and `b` (`a.time < b.time`) at
/// `time`, using `a.tension` to bow the curve — unless either endpoint
/// is a [`PointKind::Corner`], in which case this whole segment is
/// forced straight instead: a corner point's own kink comes from its
/// *two* segments meeting at possibly very different angles, and since
/// `tension` only ever shapes the segment leaving its own start point,
/// pinning both of a corner's segments straight is what actually
/// guarantees the kink shows up right at that point rather than
/// depending on whatever the neighboring tensions happen to be.
/// `tension == 0.0` (or a corner) is a plain straight line; away from
/// `0.0` on a `Smooth`-`Smooth` segment, the time fraction itself is
/// warped (a standard quadratic-Bezier-style trick: `t' = t - tension
/// * t * (1 - t)`) before being applied to the value — continuous and
/// monotonic for the whole `-1.0..=1.0` range, so the curve never
/// doubles back on itself in time.
pub fn interpolate(a: &CurvePoint, b: &CurvePoint, time: f32) -> f32 {
    let span = (b.time - a.time).max(f32::EPSILON);
    let t = ((time - a.time) / span).clamp(0.0, 1.0);
    let effective_tension = if a.kind == PointKind::Corner || b.kind == PointKind::Corner {
        0.0
    } else {
        a.tension
    };
    let warped = (t - effective_tension * t * (1.0 - t)).clamp(0.0, 1.0);
    a.value + (b.value - a.value) * warped
}

/// This curve's own value at `time`, clamped to its first/last point
/// outside their own span. `points` must have at least one entry (it
/// degrades gracefully — holds that one point's own value — if it
/// somehow has exactly one, but every real caller keeps at least two).
pub fn evaluate_curve(points: &[CurvePoint], time: f32) -> Option<f32> {
    let (first, last) = (points.first()?, points.last()?);
    if time <= first.time {
        return Some(first.value);
    }
    if time >= last.time {
        return Some(last.value);
    }
    points
        .windows(2)
        .find(|w| time >= w[0].time && time < w[1].time)
        .map(|w| interpolate(&w[0], &w[1], time))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(id: u64, time: f32, value: f32, tension: f32) -> CurvePoint {
        CurvePoint {
            id,
            time,
            value,
            tension,
            kind: PointKind::Smooth,
        }
    }

    fn corner_point(id: u64, time: f32, value: f32, tension: f32) -> CurvePoint {
        CurvePoint {
            id,
            time,
            value,
            tension,
            kind: PointKind::Corner,
        }
    }

    #[test]
    fn zero_tension_interpolates_linearly() {
        let points = [point(1, 0.0, 0.0, 0.0), point(2, 4.0, 100.0, 0.0)];
        assert_eq!(evaluate_curve(&points, 0.0), Some(0.0));
        assert_eq!(evaluate_curve(&points, 2.0), Some(50.0));
    }

    #[test]
    fn curve_endpoints_are_exact_regardless_of_tension() {
        for tension in [-1.0, -0.5, 0.0, 0.5, 1.0] {
            let points = [point(1, 0.0, 10.0, tension), point(2, 4.0, 90.0, 0.0)];
            assert_eq!(evaluate_curve(&points, 0.0), Some(10.0));
            assert!(
                (evaluate_curve(&points, 3.999).unwrap() - 89.98).abs() < 0.05,
                "tension {tension}"
            );
        }
    }

    #[test]
    fn out_of_range_holds_the_nearest_endpoint() {
        let points = [point(1, 1.0, 20.0, 0.0), point(2, 3.0, 80.0, 0.0)];
        assert_eq!(evaluate_curve(&points, 0.0), Some(20.0));
        assert_eq!(evaluate_curve(&points, 5.0), Some(80.0));
    }

    #[test]
    fn a_corner_point_ignores_its_own_tension_and_stays_straight() {
        // Heavy tension that would normally bow the curve strongly...
        let points = [point(1, 0.0, 0.0, 0.9), corner_point(2, 4.0, 100.0, 0.9)];
        // ...produces a plain straight line instead, because the
        // segment's *end* point is a Corner.
        assert!((evaluate_curve(&points, 2.0).unwrap() - 50.0).abs() < 0.01);
    }

    #[test]
    fn a_corner_points_own_outgoing_segment_is_also_straight() {
        let points = [corner_point(1, 0.0, 0.0, 0.9), point(2, 4.0, 100.0, 0.0)];
        assert!((evaluate_curve(&points, 2.0).unwrap() - 50.0).abs() < 0.01);
    }

    #[test]
    fn a_corner_can_still_sit_between_two_smoothly_bowed_segments() {
        // Smooth -> Corner bows on the way in (segment 1's own end is
        // *not* the corner check that matters — segment 1's tension
        // still applies since neither of *its* endpoints is a Corner)
        // ...
        let smooth_a = point(1, 0.0, 0.0, 0.8);
        let corner = corner_point(2, 2.0, 50.0, 0.0);
        let smooth_b = point(3, 4.0, 100.0, 0.0);
        let bowed = [smooth_a, smooth_b];
        let with_corner = [smooth_a, corner, smooth_b];
        // Segment 1 (a->corner) is forced straight (corner is Corner),
        // so it must differ from the fully-smooth two-point curve's own
        // reading at the same time, which *does* bow.
        let t = 1.0;
        assert!(
            (evaluate_curve(&with_corner, t).unwrap() - evaluate_curve(&bowed, t).unwrap()).abs()
                > 1.0
        );
    }
}
