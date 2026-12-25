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

/// Clicks at `at`; the output of the frame with the release.
fn click(ctx: &egui::Context, app: &mut SlimphonicApp, at: egui::Pos2) -> egui::FullOutput {
    let button = |pressed| egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(ctx, app, vec![egui::Event::PointerMoved(at)]);
    frame(ctx, app, vec![button(true)]);
    frame(ctx, app, vec![button(false)])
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

/// A warning's text as the bar paints it.
fn signed(text: &str) -> String {
    format!("{} {text}", crate::ui::icons::WARNING)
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
    // Each is looked up by its whole painted text: only the warning wears the sign.
    assert_eq!(
        text_color(&output, &signed("a warning")),
        palette.status_warn
    );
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
    let at = text_rect(&output, &signed("a warning"))
        .expect("painted")
        .center();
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

#[test]
fn a_click_on_a_warnings_or_errors_text_copies_it_whole() {
    use crate::app_state::{Severity, StatusAction};
    // Too long for the row, so the painted line is cut short.
    let long = "a problem ".repeat(60);
    for (severity, on_pill, copied) in [
        (Severity::Info, false, None),
        (Severity::Warn, false, Some(long.as_str())),
        (Severity::Error, false, Some(long.as_str())),
        (Severity::Warn, true, None),
    ] {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        let action = Some(StatusAction::OpenAnyway);
        app.status.pin("test", severity, long.clone(), action);
        let output = (0..4).map(|_| frame(&ctx, &mut app, Vec::new())).last();
        let pill = text_rect(&output.unwrap(), "Open anyway").expect("pill");
        let beside = egui::vec2(if on_pill { 0.0 } else { pill.width() + 40.0 }, 0.0);
        let output = click(&ctx, &mut app, pill.center() + beside);
        assert_eq!(app.status.pinned().count(), 0, "{severity:?}: clicked");
        let texts = crate::headless_frame::copied_texts(&output);
        assert_eq!(texts, Vec::from_iter(copied), "{severity:?} {on_pill}");
    }
}

#[test]
fn a_pinned_notice_draws_beside_the_passing_one_and_its_clicks_remove_only_it() {
    use crate::app_state::{Severity, StatusAction};
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx.clone(), None, None);
    app.status.pin(
        "test",
        Severity::Info,
        "open elsewhere".into(),
        Some(StatusAction::OpenAnyway),
    );
    app.status.warn("a warning");
    let output = (0..4)
        .map(|_| frame(&ctx, &mut app, Vec::new()))
        .last()
        .unwrap();
    let text_at = text_rect(&output, "open elsewhere")
        .expect("pinned text")
        .center();
    assert!(text_rect(&output, &signed("a warning")).is_some());
    click(&ctx, &mut app, text_at);
    assert_eq!(app.status.pinned().count(), 0);
    assert_eq!(app.status.text(), Some("a warning"));

    app.status.pin(
        "test",
        Severity::Info,
        "other text".into(),
        Some(StatusAction::OpenAnyway),
    );
    for _ in 0..3 {
        frame(&ctx, &mut app, Vec::new());
    }
    let output = frame(&ctx, &mut app, Vec::new());
    let pill_at = text_rect(&output, "Open anyway").expect("pill").center();
    click(&ctx, &mut app, pill_at);
    assert_eq!(app.status.pinned().count(), 0, "the pill's click unpins it");
}
