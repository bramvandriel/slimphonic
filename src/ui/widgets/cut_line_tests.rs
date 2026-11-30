//! The cut line: the snap only when asked, a press without travel is a click, the right
//! button drops the shorter part.

use eframe::egui;

use super::CutLine;
use crate::span_edit::SnapGrid;
use crate::time_signature::TimeSignature;
use crate::ui::TimelineView;

#[test]
fn the_cut_beat_snaps_only_when_asked() {
    let view = TimelineView::new(4.0, 0.0, 4.0);
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(160.0, 20.0));
    let grid = SnapGrid::new(4, TimeSignature::default());
    // 16 beats across 160 px: 10 px a beat, so x = 13 is beat 1.3.
    let raw = CutLine::cut_beat(view, rect, 13.0, false, grid);
    let snapped = CutLine::cut_beat(view, rect, 13.0, true, grid);
    assert!((raw - 1.3).abs() < 1e-4, "{raw}");
    assert!(
        (snapped - 1.25).abs() < 1e-4 || (snapped - 1.0).abs() < 1e-4,
        "{snapped}"
    );
    assert_ne!(raw, snapped);
}

#[test]
fn a_press_without_travel_is_a_click_and_the_right_button_drops_shorter() {
    let ctx = egui::Context::default();
    let line = CutLine::new(egui::Id::new("cut_line_test"));
    let start = egui::pos2(50.0, 10.0);
    line.press(&ctx, start, false);
    let click = line.release(&ctx, start).expect("a press was made");
    assert!(click.click && !click.drop_shorter);
    assert!(
        line.release(&ctx, start).is_none(),
        "release clears the press"
    );

    line.press(&ctx, start, true);
    let drag = line.release(&ctx, egui::pos2(90.0, 10.0)).unwrap();
    assert!(!drag.click && drag.drop_shorter);
}
