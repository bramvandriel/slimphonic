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
    /// This segment's bow to the next point: `0.0` straight, positive
    /// holds low then rises late, negative rises early then holds
    /// (verified against `interpolate`'s own formula, not just asserted
    /// here — see `automation.rs`'s `positive_tension_holds_low_before_
    /// rising`/`negative_tension_rises_above_linear_early`, the actual
    /// source of truth this doc comment must keep matching). Ignored on
    /// the last point and on either side of a `Corner`.
    pub tension: f32,
    /// See [`PointKind`].
    pub kind: PointKind,
}

/// The ADSR envelope's own ease-in/ease-out formula
/// (`crates/resampling::envelope_curve`) -- ported here rather than
/// shared as a real dependency, same reasoning `vst3_host.rs`'s own
/// `adopt_plugin_param_value` doc comment gives for its two independent
/// copies: a general two-point curve primitive depending on a synth-
/// voice resampling crate would be a stranger coupling than duplicating
/// one small, stable formula. `k` never drops below 1, so there's no infinite derivative
/// at `t == 0` for any tension (the bug the ADSR side of this formula
/// was itself fixed for earlier) -- unlike the plain quadratic warp
/// this replaces, which could only ever bow gently. Both branches are
/// monotonic on `t` in `0.0..=1.0` for every tension in `-1.0..=1.0`,
/// preserving this module's own invariant (see its doc comment). Public so a
/// caller shaping a ramp (a generator's fade) uses the same law as a segment.
pub fn eased(t: f32, tension: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let tension = tension.clamp(-1.0, 1.0);
    let k = 2f32.powf(tension.abs() * 3.0);
    if tension >= 0.0 {
        t.powf(k)
    } else {
        1.0 - (1.0 - t).powf(k)
    }
}

/// The shape of a fade ramp from 0 to 1 (see [`fade_gain`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FadeShape {
    /// One `eased` curve over the whole ramp.
    SCurve,
    /// The same curve, a single bow.
    Single,
}

/// A fade's gain `t` (0 = start, 1 = end of the ramp) of the way through, 0 to 1.
///
/// `Single` is `eased(t, -tension)`: a positive tension arrives early, a negative one
/// holds back. `SCurve` is two mirrored halves of `s(x) = eased(x, tension)` with
/// `tension` in `0..=1`, so it passes through (0.5, 0.5) and is point-symmetric there:
/// `t < 0.5: s(2t) / 2`, otherwise `1 - s(2(1 - t)) / 2`. 0 is the straight line and 1 the
/// strongest S; the opposite sign would bow each half outwards into a double S with a
/// plateau, so a negative tension is taken as 0.
pub fn fade_gain(t: f32, shape: FadeShape, tension: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let half = |x: f32| eased(x, tension.clamp(0.0, 1.0));
    match shape {
        FadeShape::Single => eased(t, -tension),
        FadeShape::SCurve if t < 0.5 => half(2.0 * t) * 0.5,
        FadeShape::SCurve => 1.0 - half(2.0 * (1.0 - t)) * 0.5,
    }
}

/// The phase window `[a, b]` (radians) of one sine wave that a sine fade of
/// `tension` reads (see [`sine_fade`]).
fn sine_window(tension: f32) -> (f32, f32) {
    use std::f32::consts::{FRAC_PI_2, PI};
    let k = tension.clamp(-1.0, 1.0);
    if k.abs() <= 0.5 {
        let w = PI * k.abs();
        (-w, w)
    } else if k > 0.0 {
        (-PI * (1.0 - k), FRAC_PI_2)
    } else {
        (-FRAC_PI_2, PI * (1.0 + k))
    }
}

/// Below this window width (radians) a sine fade is the straight line: it
/// differs from it by about the width squared, and the division would not.
const SINE_FADE_LINEAR_WIDTH: f32 = 1e-2;

/// A fade's gain `t` (0 = start, 1 = end of the ramp) of the way through,
/// 0 to 1, shaped by one `tension` in `-1.0..=1.0`: the rising part of one
/// sine wave between two phases, scaled to 0..1 (Bram, 2026-10-31). 0 is
/// the straight line; towards +-0.5 the window widens evenly to
/// `[-90, 90]` degrees, an ever steeper S that both signs share; from +0.5
/// to +1 its lower edge moves up to 0, ending at `sin(pi t / 2)` (up fast,
/// then levelling); from -0.5 to -1 its upper edge moves down to 0, ending
/// at `1 - cos(pi t / 2)` (slow first, then quick). The window always lies
/// where the sine rises, so every tension gives a ramp from exactly 0 to
/// exactly 1 that never falls back, and the shape changes smoothly with it.
pub fn sine_fade(t: f32, tension: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let (a, b) = sine_window(tension);
    if b - a < SINE_FADE_LINEAR_WIDTH {
        return t;
    }
    let (sa, sb) = (a.sin(), b.sin());
    ((a + (b - a) * t).sin() - sa) / (sb - sa)
}

/// The gain the clips below keep where a sine fade of `tension` stands at
/// `g`: the same fade mirrored in time (`sine_fade(1 - t)` at the `t` where
/// it reads `g`). At +1 that is `sqrt(1 - g^2)`, an equal-power crossfade;
/// at 0 it is `1 - g`, equal gain.
pub fn sine_fade_mirror(g: f32, tension: f32) -> f32 {
    let g = g.clamp(0.0, 1.0);
    let (a, b) = sine_window(tension);
    if b - a < SINE_FADE_LINEAR_WIDTH {
        return 1.0 - g;
    }
    let (sa, sb) = (a.sin(), b.sin());
    let t = (((sa + g * (sb - sa)).clamp(-1.0, 1.0).asin() - a) / (b - a)).clamp(0.0, 1.0);
    sine_fade(1.0 - t, tension)
}

/// Interpolates between `a` and `b` at `time` using `a.tension`, unless
/// either endpoint is a `Corner`, in which case the segment is straight
/// (pinning both of a corner's segments is what guarantees the kink).
pub fn interpolate(a: &CurvePoint, b: &CurvePoint, time: f32) -> f32 {
    let span = (b.time - a.time).max(f32::EPSILON);
    let t = ((time - a.time) / span).clamp(0.0, 1.0);
    let effective_tension = if a.kind == PointKind::Corner || b.kind == PointKind::Corner {
        0.0
    } else {
        a.tension
    };
    let warped = eased(t, effective_tension);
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
    let i = segment_index(|i| points[i].time, points.len(), time);
    Some(interpolate(&points[i], &points[i + 1], time))
}

/// The segment `i` with `times(i) <= t < times(i + 1)` among `len`
/// points sorted by time, by binary search (a dense recording is
/// looked up once per audio block). Callers have already handled `t`
/// outside the first and last point, so `1 <= len` and the result is
/// at most `len - 2`.
pub fn segment_index(times: impl Fn(usize) -> f32, len: usize, t: f32) -> usize {
    // The first point after `t`, as `slice::partition_point` would find it.
    let (mut lo, mut hi) = (0, len);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if times(mid) <= t {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo.saturating_sub(1).min(len.saturating_sub(2))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The five shapes of Bram's sketch: sin at +1, the steepest S at +-0.5
    /// (one curve), the line at 0, the end of a cosine at -1.
    #[test]
    fn a_sine_fade_reads_sin_s_line_s_and_the_end_of_cos() {
        use std::f32::consts::PI;
        for i in 0..=20 {
            let t = i as f32 / 20.0;
            let near = |a: f32, b: f32| (a - b).abs() < 1e-5;
            assert!(near(sine_fade(t, 1.0), (PI * t / 2.0).sin()), "sin at {t}");
            let s = (1.0 - (PI * t).cos()) / 2.0;
            assert!(
                near(sine_fade(t, 0.5), s) && near(sine_fade(t, -0.5), s),
                "S at {t}"
            );
            assert!(near(sine_fade(t, 0.0), t), "line at {t}");
            assert!(
                near(sine_fade(t, -1.0), 1.0 - (PI * t / 2.0).cos()),
                "cos at {t}"
            );
        }
    }

    /// Every tension ramps from exactly 0 to exactly 1 and never falls back,
    /// and the shape moves smoothly with the tension (no jump anywhere).
    #[test]
    fn every_sine_fade_rises_from_0_to_1_and_moves_smoothly() {
        for j in -100..=100 {
            let k = j as f32 / 100.0;
            assert!(sine_fade(0.0, k).abs() < 1e-6 && (sine_fade(1.0, k) - 1.0).abs() < 1e-6);
            let mut last = 0.0;
            for i in 0..=100 {
                let g = sine_fade(i as f32 / 100.0, k);
                assert!(g >= last - 1e-6, "falls at tension {k}");
                last = g;
                let next = sine_fade(i as f32 / 100.0, k + 0.01);
                assert!((next - g).abs() < 0.02, "jumps at tension {k}");
            }
        }
    }

    /// Per-sample cost of a crossfade's two gains, old law against new, interleaved:
    /// `cargo test --release bench_sine_fade -- --ignored --nocapture`.
    #[test]
    #[ignore = "benchmark: run by hand with --release -- --ignored --nocapture"]
    fn bench_sine_fade_against_the_eased_curve() {
        const N: usize = 1 << 20;
        let ts: Vec<f32> = (0..N).map(|i| i as f32 / N as f32).collect();
        let mut sums = [0.0f64; 2];
        let mut times = [Vec::new(), Vec::new()];
        for _ in 0..7 {
            let start = std::time::Instant::now();
            let mut acc = 0.0f32;
            for &t in &ts {
                let g = fade_gain(t, FadeShape::Single, 0.3);
                acc += g + (1.0 - g * g).max(0.0).sqrt();
            }
            times[0].push(start.elapsed().as_secs_f64() * 1e9 / N as f64);
            sums[0] += f64::from(acc);
            let start = std::time::Instant::now();
            let mut acc = 0.0f32;
            for &t in &ts {
                let g = sine_fade(t, 0.3);
                acc += g + sine_fade_mirror(g, 0.3);
            }
            times[1].push(start.elapsed().as_secs_f64() * 1e9 / N as f64);
            sums[1] += f64::from(acc);
        }
        for (name, mut t) in ["eased + sqrt", "sine_fade + mirror"]
            .into_iter()
            .zip(times)
        {
            t.sort_by(|a, b| a.total_cmp(b));
            println!("[bench] {name}: {:.2} ns per sample (median of 7)", t[3]);
        }
        assert!(sums.iter().all(|s| s.is_finite()));
    }

    /// The mirror is the fade turned round in time: at +1 equal power, at 0
    /// equal gain, and in between `sine_fade(1 - t)`.
    #[test]
    fn the_mirror_is_the_fade_turned_round() {
        for i in 0..=20 {
            let t = i as f32 / 20.0;
            for k in [-1.0, -0.7, -0.3, 0.0, 0.2, 0.5, 0.8, 1.0] {
                let mirrored = sine_fade_mirror(sine_fade(t, k), k);
                assert!(
                    (mirrored - sine_fade(1.0 - t, k)).abs() < 2e-3,
                    "{k} at {t}"
                );
            }
            let g = sine_fade(t, 1.0);
            assert!((sine_fade_mirror(g, 1.0) - (1.0 - g * g).sqrt()).abs() < 1e-3);
            assert!((sine_fade_mirror(t, 0.0) - (1.0 - t)).abs() < 1e-6);
        }
    }

    #[test]
    fn eased_runs_from_zero_to_one_for_every_tension() {
        for tension in [-1.0, -0.4, 0.0, 0.7, 1.0] {
            assert_eq!(eased(0.0, tension), 0.0);
            assert_eq!(eased(1.0, tension), 1.0);
            assert!(eased(0.5, tension) > 0.0 && eased(0.5, tension) < 1.0);
        }
        assert_eq!(eased(0.5, 0.0), 0.5);
        assert!(eased(0.5, 1.0) < 0.5 && eased(0.5, -1.0) > 0.5);
    }

    #[test]
    fn fade_gain_runs_from_zero_to_one_and_never_falls() {
        for shape in [FadeShape::SCurve, FadeShape::Single] {
            for tension in [-1.0, -0.5, 0.0, 0.5, 1.0] {
                assert_eq!(fade_gain(0.0, shape, tension), 0.0);
                assert_eq!(fade_gain(1.0, shape, tension), 1.0);
                let mut last = 0.0;
                for i in 0..=1000 {
                    let g = fade_gain(i as f32 / 1000.0, shape, tension);
                    assert!(g >= last, "{shape:?} {tension} fell at {i}");
                    last = g;
                }
            }
        }
    }

    #[test]
    fn single_fade_is_eased_with_the_tension_flipped() {
        for tension in [-0.7, 0.0, 0.4] {
            assert_eq!(
                fade_gain(0.3, FadeShape::Single, tension),
                eased(0.3, -tension)
            );
        }
        assert!(fade_gain(0.5, FadeShape::Single, 1.0) > 0.5);
    }

    #[test]
    fn s_curve_fade_is_symmetric_about_its_middle() {
        for tension in [0.0, 0.3, 0.6, 1.0] {
            assert!((fade_gain(0.5, FadeShape::SCurve, tension) - 0.5).abs() < 1e-6);
            for t in [0.05, 0.2, 0.4] {
                let sum = fade_gain(t, FadeShape::SCurve, tension)
                    + fade_gain(1.0 - t, FadeShape::SCurve, tension);
                assert!((sum - 1.0).abs() < 1e-5);
            }
        }
    }

    #[test]
    fn s_curve_fade_takes_a_negative_tension_as_the_straight_line() {
        for t in [0.0, 0.1, 0.5, 0.9, 1.0] {
            let straight = fade_gain(t, FadeShape::SCurve, 0.0);
            assert_eq!(fade_gain(t, FadeShape::SCurve, -0.7), straight);
            assert_eq!(
                fade_gain(t, FadeShape::SCurve, 3.0),
                fade_gain(t, FadeShape::SCurve, 1.0)
            );
        }
        // The strongest S is slow at both ends: below the line early, above it late.
        assert!(fade_gain(0.25, FadeShape::SCurve, 1.0) < 0.25);
        assert!(fade_gain(0.75, FadeShape::SCurve, 1.0) > 0.75);
        for t in [0.0, 0.1, 0.5, 0.9, 1.0] {
            let straight = fade_gain(t, FadeShape::SCurve, 0.0);
            assert!(
                (straight - t).abs() < 1e-5,
                "tension 0 is the straight line"
            );
        }
    }

    #[test]
    fn segment_index_matches_linear_scan() {
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 40) as f32 / (1u64 << 24) as f32
        };
        for _ in 0..200 {
            let len = 2 + (next() * 30.0) as usize;
            let mut times: Vec<f32> = (0..len).map(|_| (next() * 16.0).floor() / 2.0).collect();
            times.sort_by(|a, b| a.total_cmp(b));
            for _ in 0..50 {
                let t = next() * 8.0;
                if t <= times[0] || t >= times[len - 1] {
                    continue;
                }
                let linear = times
                    .windows(2)
                    .position(|w| t >= w[0] && t < w[1])
                    .unwrap();
                assert_eq!(segment_index(|i| times[i], len, t), linear);
            }
        }
    }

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
            // `evaluate_curve` snaps to the exact endpoint value at or past
            // `last.time`, regardless of tension.
            assert_eq!(evaluate_curve(&points, 4.0), Some(90.0));
            assert_eq!(evaluate_curve(&points, 5.0), Some(90.0));
            // Just shy of the endpoint, `eased`'s own steepness at the
            // tension extremes means how close the value gets varies by
            // design (unlike the old, gentler quadratic warp) -- the
            // invariant this loop actually needs is boundedness, not a
            // fixed near-90 number.
            let near_end = evaluate_curve(&points, 3.999).unwrap();
            assert!(
                (10.0..=90.0).contains(&near_end),
                "tension {tension}: {near_end} outside [10, 90]"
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
