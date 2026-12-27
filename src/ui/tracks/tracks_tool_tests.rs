//! The Tracks header's Edit / Paint / Cut / Listen pills and their number keys.

use super::central_panel_smoke_tests::{click_with, layout_at};
use crate::ui::widgets::EditTool;
use crate::SlimphonicApp;
use eframe::egui;

fn app_and_ctx() -> (SlimphonicApp, egui::Context) {
    (
        SlimphonicApp::new(crate::fonts::context(), None, None),
        crate::fonts::context(),
    )
}

/// One frame of the fixed keys with `key` pressed under `modifiers`, and a text field
/// that has the keyboard when `typing`.
fn press(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    key: egui::Key,
    mods: egui::Modifiers,
    typing: bool,
) {
    let mut text = String::new();
    for first in [true, false] {
        let events = if first {
            Vec::new()
        } else {
            vec![egui::Event::Key {
                key,
                physical_key: Some(key),
                pressed: true,
                repeat: false,
                modifiers: mods,
            }]
        };
        let input = egui::RawInput {
            modifiers: mods,
            events,
            ..Default::default()
        };
        let _ = crate::headless_frame::run_frame(ctx, input, |ui| {
            let ctx = &ui.ctx().clone();
            if typing {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    let field = ui.text_edit_singleline(&mut text);
                    if first {
                        field.request_focus();
                    }
                });
            }
            app.handle_fixed_keys(ctx);
        });
    }
}

#[test]
fn keys_1234_switch_tracks_tool_not_while_typing() {
    let (mut app, ctx) = app_and_ctx();
    let none = egui::Modifiers::NONE;
    assert_eq!(app.tracks_view.tool, EditTool::Edit);
    press(&mut app, &ctx, egui::Key::Num2, none, false);
    assert_eq!(app.tracks_view.tool, EditTool::Paint);
    press(&mut app, &ctx, egui::Key::Num3, none, false);
    assert_eq!(app.tracks_view.tool, EditTool::Cut);
    press(&mut app, &ctx, egui::Key::Num4, none, false);
    assert_eq!(app.tracks_view.tool, EditTool::Listen);
    press(&mut app, &ctx, egui::Key::Num3, none, false);
    press(&mut app, &ctx, egui::Key::Num1, none, true);
    assert_eq!(app.tracks_view.tool, EditTool::Cut, "typing keeps the tool");
    press(&mut app, &ctx, egui::Key::Num1, none, false);
    assert_eq!(app.tracks_view.tool, EditTool::Edit);

    let grid = app.grid_division;
    press(
        &mut app,
        &ctx,
        egui::Key::Num3,
        egui::Modifiers::COMMAND,
        false,
    );
    assert_eq!(
        app.tracks_view.tool,
        EditTool::Edit,
        "Ctrl+3 is the grid's key"
    );
    assert_ne!(app.grid_division, grid, "Ctrl+3 still sets the grid");
    // The piano roll's own mode is a separate state: the main window's key leaves it alone.
    press(&mut app, &ctx, egui::Key::Num2, none, false);
    assert!(app.piano_roll_windows.modes.is_empty());
}

/// Every filled rect of one frame's shapes.
fn filled_rects(shapes: &[egui::epaint::ClippedShape]) -> Vec<(egui::Rect, egui::Color32)> {
    fn walk(shape: &egui::Shape, out: &mut Vec<(egui::Rect, egui::Color32)>) {
        match shape {
            egui::Shape::Rect(r) => out.push((r.rect, r.fill)),
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    shapes.iter().for_each(|c| walk(&c.shape, &mut out));
    out
}

/// "Clips" starts at the lanes' left edge and the pills end at their right edge; a narrow clip
/// area leaves the label out, a narrower one cuts the pills off at its left edge.
#[test]
fn clips_label_and_tool_pills_share_the_clip_area() {
    let (mut app, ctx) = app_and_ctx();
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let beside_lanes = 1200.0 - probe.ruler.width();
    let mut lit = egui::Rect::NOTHING;
    for (lanes, labelled) in [(110.0, false), (170.0, false), (probe.ruler.width(), true)] {
        let width = beside_lanes + lanes;
        let probe = layout_at(&mut app, &ctx, width);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 700.0));
        let input = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        let shapes =
            crate::headless_frame::run_frame(&ctx, input, |ui| app.draw_central_panel(ui)).shapes;
        let accent = crate::theme::palette().daw_accent;
        let clip;
        (lit, clip) = shapes
            .iter()
            .flat_map(|s| {
                filled_rects(std::slice::from_ref(s))
                    .into_iter()
                    .zip([s.clip_rect])
            })
            .find(|((rect, fill), _)| *fill == accent && rect.top() < probe.ruler.top())
            .map(|((rect, _), clip)| (rect, clip))
            .expect("the Edit pill is lit above the ruler");
        let pills_right = lit.left() + 4.0 * lit.width() + 3.0 * 2.0;
        assert!(
            (pills_right - probe.ruler.right()).abs() <= 0.5,
            "lanes {lanes}: pills end at {pills_right}, lanes at {}",
            probe.ruler.right()
        );
        assert!(clip.left() >= probe.split_x, "lanes {lanes}: {clip}");
        let label = crate::ui::panel_probe::find_text(&shapes, "Clips");
        assert_eq!(label.is_some(), labelled, "lanes {lanes}");
        if let Some(label) = label {
            assert!((label.left() - probe.split_x).abs() <= 0.5, "{label}");
            assert!(label.right() + 8.0 <= lit.left(), "{label}, {lit}");
        }
    }
    // The Paint pill is the next one, a gap of 2 px to the right.
    let paint = egui::pos2(lit.right() + 2.0 + lit.width() / 2.0, lit.center().y);
    click_with(
        &mut app,
        &ctx,
        paint,
        egui::PointerButton::Primary,
        egui::Modifiers::NONE,
    );
    assert_eq!(app.tracks_view.tool, EditTool::Paint);
}
