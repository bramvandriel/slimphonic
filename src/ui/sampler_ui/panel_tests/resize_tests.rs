//! Test-only: the Sampler's waveform follows the window: extra width reveals more of the sample
//! at the same seconds per point, extra height makes the plot taller, the panes keep their
//! sizes, the peak buckets follow the drawn width and a steady size recomputes nothing.

use super::*;
use crate::ui::panel_probe::walk;

/// A loaded one-second sample zoomed to `visible` seconds, drawn twice at the measured size.
fn zoomed(visible: f32) -> (Harness, egui::Rect) {
    let mut h = Harness::loaded();
    h.cache.display.visible_secs = visible;
    h.run(Vec::new());
    let plot = waveform_frame(&h.shapes());
    (h, plot)
}

/// The widest rect `height` tall, the plot's frame when it is not the measured height.
fn frame_of_height(shapes: &[egui::epaint::ClippedShape], height: f32) -> egui::Rect {
    let mut frame: Option<egui::Rect> = None;
    for s in shapes {
        walk(&s.shape, &mut |shape| {
            if let egui::Shape::Rect(r) = shape {
                if r.rect.height() == height && frame.is_none_or(|f| r.rect.width() > f.width()) {
                    frame = Some(r.rect);
                }
            }
        });
    }
    frame.expect("the waveform frame")
}

fn secs_per_point(h: &Harness, plot: egui::Rect) -> f32 {
    h.cache.display.visible_secs / plot.width()
}

#[test]
fn extra_width_widens_the_plot_not_the_panes_and_keeps_the_seconds_per_point() {
    let (mut h, before) = zoomed(0.5);
    let plates_before = plates(&h.shapes());
    let (visible_before, rate_before) = (h.cache.display.visible_secs, secs_per_point(&h, before));

    h.cache.extra = egui::vec2(300.0, 0.0);
    let shapes = h.shapes();
    let after = waveform_frame(&shapes);
    assert_eq!(after.width(), before.width() + 300.0);
    assert_eq!(after.height(), before.height());
    assert_eq!(plates(&shapes), plates_before, "the panes keep their sizes");
    assert!(h.cache.display.visible_secs > visible_before);
    assert!((secs_per_point(&h, after) - rate_before).abs() < 1e-6);
}

#[test]
fn a_whole_sample_in_view_stays_whole_when_the_plot_widens() {
    let (mut h, _) = zoomed(1.0);
    h.cache.extra = egui::vec2(300.0, 0.0);
    h.run(Vec::new());
    assert_eq!(h.cache.display.visible_secs, 1.0);
    assert_eq!(h.cache.display.scroll_secs, 0.0);
}

#[test]
fn narrowing_back_restores_the_view() {
    let (mut h, _) = zoomed(0.4);
    h.cache.extra = egui::vec2(300.0, 0.0);
    h.run(Vec::new());
    h.cache.extra = egui::Vec2::ZERO;
    h.run(Vec::new());
    assert!((h.cache.display.visible_secs - 0.4).abs() < 1e-4);
}

#[test]
fn extra_height_makes_the_plot_taller_and_the_lower_panes_keep_their_distance_from_the_foot() {
    let (mut h, before) = zoomed(1.0);
    let plates_before = plates(&h.shapes());
    h.cache.extra = egui::vec2(0.0, 100.0);
    let shapes = h.shapes();
    let after = frame_of_height(&shapes, before.height() + 100.0);
    assert_eq!(after.width(), before.width());
    let plates = plates(&shapes);
    assert_eq!(plates[..5], plates_before[..5], "the top row has not moved");
    for (now, was) in plates[5..].iter().zip(&plates_before[5..]) {
        assert_eq!(now.size(), was.size());
        assert_eq!(
            now.top(),
            was.top() + 100.0,
            "the lower row went down with the plot"
        );
    }
}

#[test]
fn the_peak_buckets_follow_the_drawn_width_and_a_steady_size_recomputes_nothing() {
    let (mut h, plot) = zoomed(1.0);
    assert_eq!(h.cache.display.raw_peaks.len(), bucket_count(plot.width()));
    let edited = h.cache.display.edited_peaks.len();
    assert_eq!(edited, h.cache.display.raw_peaks.len());
    for _ in 0..5 {
        h.run(Vec::new());
    }
    assert_eq!(h.cache.display.peak_passes, 1);

    h.cache.extra = egui::vec2(300.0, 0.0);
    let wide = waveform_frame(&h.shapes());
    assert_eq!(h.cache.display.raw_peaks.len(), bucket_count(wide.width()));
    assert!(h.cache.display.raw_peaks.len() > bucket_count(plot.width()));
    for _ in 0..5 {
        h.run(Vec::new());
    }
    assert_eq!(
        h.cache.display.peak_passes, 2,
        "one recompute for the resize"
    );
}

#[test]
fn the_bucket_count_is_one_per_point_within_its_bounds() {
    assert_eq!(bucket_count(100.0), 256);
    assert_eq!(bucket_count(700.4), 700);
    assert_eq!(bucket_count(9000.0), 4096);
}

#[test]
fn a_marker_drag_at_the_wider_size_moves_by_the_seconds_per_point() {
    let (mut h, _) = zoomed(0.5);
    h.cache.extra = egui::vec2(300.0, 0.0);
    let shapes = h.shapes();
    let plot = waveform_frame(&shapes);
    let rate = secs_per_point(&h, plot);
    h.drag(marker_at(&shapes, 0.0), egui::vec2(100.0, 0.0));
    let moved_secs = h.get("Play Start") * 1.0;
    assert!(
        (moved_secs - 100.0 * rate).abs() < 0.02 * 100.0 * rate,
        "{moved_secs} against {}",
        100.0 * rate
    );
}
