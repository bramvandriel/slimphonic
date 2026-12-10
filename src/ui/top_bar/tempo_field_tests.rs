use crate::SlimphonicApp;
use eframe::egui;

/// One frame of the field alone: its rect and every string painted.
fn frame(
    ctx: &egui::Context,
    app: &mut SlimphonicApp,
    events: Vec<egui::Event>,
) -> (egui::Rect, String) {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 800.0),
        )),
        events,
        ..Default::default()
    };
    let mut rect = egui::Rect::NOTHING;
    let output = crate::headless_frame::run_frame(ctx, input, |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            rect = ui.horizontal(|ui| app.draw_tempo_field(ui)).response.rect;
        });
    });
    let mut text = String::new();
    for clipped in &output.shapes {
        if let egui::epaint::Shape::Text(t) = &clipped.shape {
            text.push_str(t.galley.text());
        }
    }
    (rect, text)
}

#[test]
fn the_tempo_field_keeps_one_width_at_any_tempo() {
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx.clone(), None, None);
    let mut widths = Vec::new();
    for bpm in [40.0, 120.25, 300.0] {
        app.tempo_bpm = bpm;
        frame(&ctx, &mut app, Vec::new());
        widths.push(frame(&ctx, &mut app, Vec::new()).0.width());
    }
    assert!(widths[0] > 20.0, "{widths:?}");
    assert!(
        widths.iter().all(|w| (w - widths[0]).abs() < 0.5),
        "{widths:?}"
    );
}

#[test]
fn the_tempo_field_shows_one_decimal_and_focus_alone_keeps_the_tempo() {
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx.clone(), None, None);
    app.tempo_bpm = 120.25;
    frame(&ctx, &mut app, Vec::new());
    let (rect, text) = frame(&ctx, &mut app, Vec::new());
    assert!(text.contains("120.3 BPM"), "{text:?}");
    let click = |ctx: &egui::Context, app: &mut SlimphonicApp, pos: egui::Pos2| {
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(ctx, app, vec![egui::Event::PointerMoved(pos)]);
        frame(ctx, app, vec![button(true)]);
        frame(ctx, app, vec![button(false)]);
    };
    click(&ctx, &mut app, rect.center());
    frame(&ctx, &mut app, Vec::new());
    assert!(ctx.memory(|m| m.focused()).is_some(), "the field has focus");
    frame(&ctx, &mut app, Vec::new());
    click(&ctx, &mut app, egui::pos2(900.0, 700.0));
    frame(&ctx, &mut app, Vec::new());
    assert!(ctx.memory(|m| m.focused()).is_none(), "focus left");
    assert_eq!(app.tempo_bpm, 120.25);
}

#[test]
fn a_dragged_tempo_field_keeps_one_decimal_and_its_text_length() {
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx.clone(), None, None);
    app.tempo_bpm = 120.0;
    frame(&ctx, &mut app, Vec::new());
    let (rect, _) = frame(&ctx, &mut app, Vec::new());
    let start = rect.center();
    let button = |pressed| egui::Event::PointerButton {
        pos: start,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(&ctx, &mut app, vec![egui::Event::PointerMoved(start)]);
    frame(&ctx, &mut app, vec![button(true)]);
    let mut lengths = Vec::new();
    for step in 1..=8 {
        let to = start + egui::vec2(step as f32 * 3.0, 0.0);
        let (_, text) = frame(&ctx, &mut app, vec![egui::Event::PointerMoved(to)]);
        lengths.push(text.len());
        assert!(text.contains(".") && text.ends_with(" BPM"), "{text:?}");
    }
    assert!(app.tempo_bpm > 120.0, "the drag moved the tempo");
    assert!(lengths.iter().all(|l| *l == lengths[0]), "{lengths:?}");
}
