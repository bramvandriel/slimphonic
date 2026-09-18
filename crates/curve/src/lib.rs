//! A reusable free-draw curve: a sorted list of points, each with a
//! `tension` bowing the segment to the next point, continuous and
//! monotonic in time for the whole `-1.0..=1.0` range. The unit of
//! `time` is the caller's (beats for automation, phase of cycle for
//! Wummsgeber, input level for the Saturation's custom curve).

/// Whether the curve stays smooth through a point or is allowed a kink,
/// like a pen tool's smooth/corner anchor. Passed explicitly at every
/// call site rather than defaulted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointKind {
    /// This point's neighboring segments still bow according to
    /// `tension`, same as before this enum existed.
    Smooth,
    /// Both segments touching this point are forced straight regardless of
    /// `tension`, the simplest way to guarantee a visible corner.
    Corner,
}

/// One point on a curve; `time` is in caller-defined units, and the
/// caller keeps points sorted by it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CurvePoint {
    /// Stable identity within its curve, independent of `Vec` position.
    pub id: u64,
    pub time: f32,
    /// The value at `time`, in caller-defined units.
    pub value: f32,
    /// This segment's bow to the next point: `0.0` straight, negative
    /// holds low then rises late, positive rises early then holds. Ignored
    /// on the last point and on either side of a `Corner`.
    pub tension: f32,
    /// See [`PointKind`].
    pub kind: PointKind,
}

/// Interpolates between `a` and `b` at `time` using `a.tension`, unless
/// either endpoint is a `Corner`, in which case the segment is straight
/// (pinning both of a corner's segments is what guarantees the kink).
/// The time fraction is warped (`t' = t - tension * t * (1 - t)`), which
/// stays monotonic over the whole tension range.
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

/// The value at `time`, clamped to the first/last point outside their
/// span; `None` for no points, and holds the one value for a single
/// point.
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
        // Segment 1's tension still applies: neither of its endpoints is a
        // Corner.
        let smooth_a = point(1, 0.0, 0.0, 0.8);
        let corner = corner_point(2, 2.0, 50.0, 0.0);
        let smooth_b = point(3, 4.0, 100.0, 0.0);
        let bowed = [smooth_a, smooth_b];
        let with_corner = [smooth_a, corner, smooth_b];
        // Segment 1 (a -> corner) is forced straight, so it must differ from
        // the fully smooth curve.
        let t = 1.0;
        assert!(
            (evaluate_curve(&with_corner, t).unwrap() - evaluate_curve(&bowed, t).unwrap()).abs()
                > 1.0
        );
    }
}
