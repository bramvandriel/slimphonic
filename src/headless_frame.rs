//! The one place a headless egui frame is run (tests, and the panels that measure themselves).
//! egui renames and reshapes `Context::run` between releases; an upgrade edits this function.

/// Runs one frame of `ctx` with `input`, calling `draw` with the frame's context.
pub(crate) fn run_frame(
    ctx: &egui::Context,
    input: egui::RawInput,
    draw: impl FnMut(&egui::Context),
) -> egui::FullOutput {
    ctx.run(input, draw)
}
