//! A smooth curve through points, for a polyline that would otherwise show corners.

use eframe::egui::{pos2, Pos2};

/// `points` (x strictly ascending) joined by a monotone cubic Hermite spline in y over x
/// (Fritsch-Carlson), sampled about every `step` px. The curve passes through every point and
/// never leaves the y range of the two points around it, so it cannot overshoot; equal
/// neighbouring ys stay flat.
pub(crate) fn smooth_through(points: &[Pos2], step: f32) -> Vec<Pos2> {
    if points.len() < 3 {
        return points.to_vec();
    }
    let slope = |a: Pos2, b: Pos2| (b.y - a.y) / (b.x - a.x);
    let secants: Vec<f32> = points.windows(2).map(|w| slope(w[0], w[1])).collect();
    // A tangent is the mean of the two secants around it, zero where they change sign, then
    // limited to 3x the smaller secant so no segment bulges past its ends.
    let mut tangents = vec![0.0f32; points.len()];
    tangents[0] = secants[0];
    tangents[points.len() - 1] = secants[secants.len() - 1];
    for i in 1..points.len() - 1 {
        let (a, b) = (secants[i - 1], secants[i]);
        tangents[i] = if a * b <= 0.0 { 0.0 } else { (a + b) / 2.0 };
    }
    for (i, &s) in secants.iter().enumerate() {
        if s == 0.0 {
            tangents[i] = 0.0;
            tangents[i + 1] = 0.0;
            continue;
        }
        let (a, b) = (tangents[i] / s, tangents[i + 1] / s);
        let norm = a.hypot(b);
        if norm > 3.0 {
            tangents[i] = 3.0 * a / norm * s;
            tangents[i + 1] = 3.0 * b / norm * s;
        }
    }
    let mut out = vec![points[0]];
    for (i, w) in points.windows(2).enumerate() {
        let h = w[1].x - w[0].x;
        let n = (h / step).ceil().max(1.0) as usize;
        for k in 1..n {
            let t = k as f32 / n as f32;
            let (t2, t3) = (t * t, t * t * t);
            let y = (2.0 * t3 - 3.0 * t2 + 1.0) * w[0].y
                + (t3 - 2.0 * t2 + t) * h * tangents[i]
                + (-2.0 * t3 + 3.0 * t2) * w[1].y
                + (t3 - t2) * h * tangents[i + 1];
            out.push(pos2(w[0].x + t * h, y));
        }
        out.push(w[1]);
    }
    out
}
