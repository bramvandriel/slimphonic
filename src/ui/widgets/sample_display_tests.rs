//! Test-only: the bare sample display: one frame of it, and which picture source a zoom reads.

use super::*;
use crate::ui::panel_probe::{painted_shapes, probe_frame};

/// A 600 px display over ten seconds, loud in the one frame at 5 s: its plot, and the reads of
/// the original and of the edited trace.
fn frame_of(display: &mut SampleDisplay, ui: &mut egui::Ui) -> (egui::Rect, [usize; 2]) {
    let reads = [0, 0].map(std::cell::Cell::new);
    let read = |trace: usize, frame: i64| {
        reads[trace].set(reads[trace].get() + 1);
        [0.1, 0.9][usize::from(frame == 240_000)]
    };
    let sound = DisplaySound {
        frames: 480_000,
        rate: 48_000.0,
        channels: 2,
        read: [&|_, frame| read(0, frame), &|_, frame| read(1, frame)],
        picture: None,
    };
    let grid = (&crate::tempo_map::TempoMap::flat(120.0), Default::default());
    let view = display.draw(ui, [600.0, 100.0].into(), Some(&sound), grid, "", "bar");
    (view.rect, reads.map(|r| r.get()))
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
    // At 2 s a column has less than one overview bucket.
    for (visible, scroll, expected) in [(4.0, 3.0, 0), (2.0, 4.0, 192_000), (0.1, 4.95, 9_600)] {
        (display.visible_secs, display.scroll_secs) = (visible, scroll);
        let (_, reads) = probe_frame(|ui| frame_of(&mut display, ui));
        assert_eq!(reads, [expected; 2], "{visible} s in view");
        let loud = display.edited_peaks.iter().position(|p| p.1 > 0.5).unwrap() as f32;
        assert!((loud - (5.0 - scroll) / visible * 600.0).abs() <= 1.0);
    }
    (display.visible_secs, display.scroll_secs) = (10.0, 0.0);
    display.sound_changed();
    let (_, reads) = probe_frame(|ui| frame_of(&mut display, ui));
    assert_eq!(reads, [0, 960_000], "an edit reads the edited trace alone");
}
