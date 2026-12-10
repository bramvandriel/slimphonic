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

/// A frame's input with Ctrl held and `key` pressed and released. C, X and V become the
/// Copy, Cut and Paste events egui-winit sends in their place (`ui::clipboard_events`).
#[cfg(test)]
pub(crate) fn ctrl_key_input(key: egui::Key) -> egui::RawInput {
    let events = match key {
        egui::Key::C => vec![egui::Event::Copy],
        egui::Key::X => vec![egui::Event::Cut],
        egui::Key::V => vec![egui::Event::Paste(String::new())],
        _ => [true, false]
            .map(|pressed| egui::Event::Key {
                key,
                physical_key: Some(key),
                pressed,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            })
            .to_vec(),
    };
    egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 700.0),
        )),
        modifiers: egui::Modifiers::COMMAND,
        events,
        ..Default::default()
    }
}

/// The texts a frame asked the OS clipboard to hold.
#[cfg(test)]
pub(crate) fn copied_texts(out: &egui::FullOutput) -> Vec<&str> {
    out.platform_output
        .commands
        .iter()
        .filter_map(|c| match c {
            egui::OutputCommand::CopyText(t) => Some(t.as_str()),
            _ => None,
        })
        .collect()
}
