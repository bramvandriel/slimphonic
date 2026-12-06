use crate::SlimphonicApp;
use eframe::egui;

#[test]
fn escape_closes_the_folder_picker() {
    let ctx = crate::fonts::context();
    crate::headless_frame::draw_viewports_in_the_frame(&ctx);
    let mut app = SlimphonicApp::for_test();
    app.file_open();
    let frame = |app: &mut SlimphonicApp, events| {
        let input = egui::RawInput {
            events,
            ..Default::default()
        };
        crate::headless_frame::run_frame(&ctx, input, |ui| {
            app.draw_folder_picker_window(ui.ctx());
        });
    };
    frame(&mut app, Vec::new());
    assert!(app.folder_picker.is_some());
    frame(
        &mut app,
        vec![crate::ui::widgets::modal_tests::key(egui::Key::Escape)],
    );
    assert!(app.folder_picker.is_none());
}
