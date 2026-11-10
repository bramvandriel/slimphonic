//! The one place a headless egui frame is run (tests, and the panels that measure themselves).
//! egui renames and reshapes `Context::run` between releases; an upgrade edits this function.

/// Runs one frame of `ctx` with `input`, calling `draw` with the frame's root `Ui` (`ui.ctx()` is the context).
pub(crate) fn run_frame(
    ctx: &egui::Context,
    input: egui::RawInput,
    mut draw: impl FnMut(&mut egui::Ui),
) -> egui::FullOutput {
    ctx.run_ui(input, |ui| draw(ui))
}

/// Makes `ctx`'s viewports draw into the running frame, each into a root-like `Ui` over the
/// whole screen, as a real window's contents fill that window. Without it a headless viewport
/// is an embedded `Window`: invisible on its first frame and as small as its content. Per
/// thread, so call it in the test that shows viewports.
#[cfg(test)]
pub(crate) fn draw_viewports_in_the_frame(ctx: &egui::Context) {
    ctx.set_embed_viewports(false);
    egui::Context::set_immediate_viewport_renderer(|ctx, mut viewport| {
        let mut ui = egui::Ui::new(
            ctx.clone(),
            egui::Id::new((viewport.ids.this, "__top_ui")),
            egui::UiBuilder::new()
                .layer_id(egui::LayerId::background())
                .max_rect(ctx.content_rect()),
        );
        (viewport.viewport_ui_cb)(&mut ui);
    });
}
