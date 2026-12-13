//! Test-only: the F1 window's one table (a shared key column) and its width cap.

use super::shortcuts_window;
use crate::ui::panel_probe::find_text;
use eframe::egui;

/// Draws the window on an app `width` wide until it has sized itself; returns the last frame's
/// shapes and the window's rect.
fn show(width: f32, rows: &[(&str, Vec<(&str, String)>)]) -> (egui::FullOutput, egui::Rect) {
    let ctx = crate::fonts::context();
    let mut out = None;
    for _ in 0..3 {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(width, 700.0),
            )),
            ..Default::default()
        };
        out = Some(crate::headless_frame::run_frame(&ctx, input, |ui| {
            shortcuts_window(ui.ctx(), "t", "Help", &mut true, rows);
        }));
    }
    let window = ctx
        .memory(|m| m.area_rect(egui::Id::new(("t", "shortcuts_window"))))
        .expect("the window");
    (out.unwrap(), window)
}

#[test]
fn every_group_shares_one_key_column() {
    let rows = [
        ("One", vec![("A", "short".to_string())]),
        ("Two", vec![("Ctrl + Shift + R / F9", "long".to_string())]),
    ];
    let (out, window) = show(1000.0, &rows);
    assert!(
        window.width() < 350.0,
        "short rows keep the window narrow: {window:?}"
    );
    let short = find_text(&out.shapes, "short").expect("short");
    let long = find_text(&out.shapes, "long").expect("long");
    assert_eq!(short.min.x, long.min.x, "{short:?} {long:?}");
}

#[test]
fn a_long_text_widens_the_window_but_never_past_1400_px_or_seventy_percent_of_the_app() {
    // (app width, the least and the most the window may be): 70 % of 1000, then the 1400 cap.
    for (app, least, most) in [(1000.0, 330.0, 700.0), (2400.0, 600.0, 1400.0)] {
        let (_, window) = show(app, &[("G", vec![("A", "word ".repeat(60))])]);
        assert!(
            (least..=most).contains(&window.width()),
            "{app}: {window:?}"
        );
    }
}
