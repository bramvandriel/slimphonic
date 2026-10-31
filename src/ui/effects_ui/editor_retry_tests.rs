use super::*;
use crate::web_catalog::editor_marks::{self, EditorMarks};
use crate::web_catalog::probe::Quarantine;

fn frame(ctx: &egui::Context, plugin: &std::path::Path, events: Vec<egui::Event>) -> egui::Rect {
    let mut rect = egui::Rect::NOTHING;
    let input = egui::RawInput {
        events,
        ..Default::default()
    };
    let _ = ctx.run(input, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.horizontal(|ui| {
                editor_retry_pill(ui, Some(plugin));
                rect = ui.min_rect();
            });
        });
    });
    rect
}

#[test]
fn retry_on_the_wrapper_bar_clears_the_marker() {
    crate::settings::with_temp_config_home(|| {
        let file = std::path::Path::new("/home/someone/.clap/Bad.clap");
        // An editor open that never returned.
        std::mem::forget(Quarantine::in_settings().unwrap().arm_editor(file).unwrap());
        editor_marks::install(EditorMarks::new(
            Quarantine::in_settings(),
            vec![file.to_path_buf()],
        ));
        let ctx = crate::fonts::context();
        let rect = frame(&ctx, file, vec![]);
        assert!(rect.width() > 10.0, "the Retry pill is drawn while held");

        let pos = egui::pos2(rect.right() - 4.0, rect.center().y);
        for pressed in [true, false] {
            frame(
                &ctx,
                file,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
            );
        }
        assert!(!editor_marks::is_held(file));
        assert!(Quarantine::in_settings()
            .unwrap()
            .pending_editors()
            .is_empty());
        assert!(
            frame(&ctx, file, vec![]).width() < 1.0,
            "no pill once cleared"
        );
    });
}
