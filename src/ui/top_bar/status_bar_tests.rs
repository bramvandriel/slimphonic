use super::cpu_popup_tests::text_rect;
use crate::SlimphonicApp;
use eframe::egui;

static FRAMES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);

fn frame(
    ctx: &egui::Context,
    app: &mut SlimphonicApp,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 800.0),
        )),
        // Each frame later than the last, so egui sees the press and the release apart.
        time: Some(FRAMES.fetch_add(1, std::sync::atomic::Ordering::Relaxed) as f64 * 0.05),
        events,
        ..Default::default()
    };
    crate::headless_frame::run_frame(ctx, input, |ui| app.draw_top_bar(ui))
}

/// The colour the frame painted `wanted` in.
fn text_color(output: &egui::FullOutput, wanted: &str) -> egui::Color32 {
    fn find(shape: &egui::Shape, wanted: &str) -> Option<egui::Color32> {
        match shape {
            egui::Shape::Text(t) if t.galley.text() == wanted => {
                Some(t.galley.job.sections[0].format.color)
            }
            egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| find(s, wanted)),
            _ => None,
        }
    }
    output
        .shapes
        .iter()
        .find_map(|c| find(&c.shape, wanted))
        .unwrap_or_else(|| panic!("{wanted:?} was not painted"))
}

#[test]
fn the_bar_draws_each_severity_in_its_colour() {
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx.clone(), None, None);
    let palette = crate::theme::palette();
    app.status.info("an info");
    let output = frame(&ctx, &mut app, Vec::new());
    assert_eq!(
        text_color(&output, "an info"),
        ctx.global_style().visuals.text_color()
    );
    app.status.warn("a warning");
    let output = frame(&ctx, &mut app, Vec::new());
    assert_eq!(text_color(&output, "a warning"), palette.status_warn);
    app.status.error("an error");
    let output = frame(&ctx, &mut app, Vec::new());
    assert_eq!(text_color(&output, "an error"), palette.status_error);
}

#[test]
fn a_click_on_the_status_bar_clears_a_warning() {
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx.clone(), None, None);
    app.status.warn("a warning");
    let output = (0..4)
        .map(|_| frame(&ctx, &mut app, Vec::new()))
        .last()
        .unwrap();
    let at = text_rect(&output, "a warning").expect("painted").center();
    let button = |pressed| egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(&ctx, &mut app, vec![egui::Event::PointerMoved(at)]);
    frame(&ctx, &mut app, vec![button(true)]);
    assert!(app.status.text().is_some(), "a press alone keeps it");
    frame(&ctx, &mut app, vec![button(false)]);
    assert_eq!(app.status.text(), None);
}
