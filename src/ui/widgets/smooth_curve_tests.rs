use eframe::egui::pos2;

use super::smooth_through;

#[test]
fn the_curve_passes_through_every_point_stays_in_each_pair_s_range_and_keeps_equal_ys_flat() {
    let points = [
        pos2(0.0, 10.0),
        pos2(30.0, 80.0),
        pos2(35.0, 82.0),
        pos2(90.0, 20.0),
        pos2(140.0, 20.0),
        pos2(200.0, 20.0),
        pos2(210.0, 60.0),
    ];
    let curve = smooth_through(&points, 2.0);
    assert!(curve.len() > 3 * points.len());
    for p in &points {
        assert!(curve.contains(p), "{p:?}");
    }
    for w in points.windows(2) {
        let (lo, hi) = (w[0].y.min(w[1].y), w[0].y.max(w[1].y));
        for p in curve.iter().filter(|p| p.x >= w[0].x && p.x <= w[1].x) {
            assert!(
                p.y >= lo - 1e-3 && p.y <= hi + 1e-3,
                "{p:?} outside {lo}..{hi}"
            );
        }
    }
    assert!(curve
        .iter()
        .filter(|p| p.x >= 90.0 && p.x <= 200.0)
        .all(|p| (p.y - 20.0).abs() < 1e-3));
}
