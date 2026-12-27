//! Test-only: the bare sample display: one frame of it, and which picture source a zoom reads.

use super::*;
use crate::ui::panel_probe::{painted_shapes, probe_frame};

/// A 600 px display over ten seconds, loud in the one frame at 5 s: its plot, the frames read.
fn frame_of(display: &mut SampleDisplay, ui: &mut egui::Ui) -> (egui::Rect, usize) {
    let reads = std::cell::Cell::new(0);
    let read = |_: usize, frame: i64| {
        reads.set(reads.get() + 1);
        [0.1, 0.9][usize::from(frame == 240_000)]
    };
    let sound = DisplaySound {
        frames: 480_000,
        rate: 48_000.0,
        channels: 2,
        read: [&read, &read],
    };
    let grid = (&crate::tempo_map::TempoMap::flat(120.0), Default::default());
    let view = display.draw(ui, [600.0, 100.0].into(), Some(&sound), grid, "", "bar");
    (view.rect, reads.get())
}

#[test]
fn a_bare_display_draws_its_traces_in_the_view_it_gives_back() {
    let mut plot = egui::Rect::NOTHING;
    let shapes = painted_shapes(|ui| plot = frame_of(&mut SampleDisplay::zoomed_out(10.0), ui).0);
    assert_eq!(plot.size(), egui::vec2(600.0, 100.0));
    let bar = |s: &&egui::Shape| matches!(s, egui::Shape::Rect(r) if r.rect.width() < 1.5);
    let bars = shapes.iter().filter(bar).count();
    assert!(bars >= 3 * 600, "two traces and the RMS core: {bars}");
}

#[test]
fn a_scroll_reads_no_frames_zoomed_out_and_the_visible_ones_zoomed_in() {
    let mut display = SampleDisplay::zoomed_out(10.0);
    probe_frame(|ui| frame_of(&mut display, ui));
    for (visible, scroll, expected) in [(4.0, 3.0, 0), (0.1, 4.95, 4 * 4_800)] {
        (display.visible_secs, display.scroll_secs) = (visible, scroll);
        assert_eq!(probe_frame(|ui| frame_of(&mut display, ui)).1, expected);
        let loud = display.edited_peaks.iter().position(|p| p.1 > 0.5).unwrap() as f32;
        assert!((loud - (5.0 - scroll) / visible * 600.0).abs() <= 1.0);
    }
}
