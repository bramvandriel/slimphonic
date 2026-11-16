//! Files dragged in from the OS file manager, read the one way for every window that takes
//! them (the main window, the Drum Kit, the instrument and effect editors). X11's XDND carries no
//! pointer position, so a drop lands on a selected target, never under the pointer.

use eframe::egui;
use std::path::PathBuf;

/// This frame's OS file drag, for the viewport `ctx` is drawing.
#[derive(Default)]
pub(crate) struct OsFileDrop {
    /// Files are being dragged over the window (not yet released).
    pub hovering: bool,
    /// How many files hover.
    pub hovered: usize,
    /// The files released onto the window this frame (a one-frame edge), in order.
    pub dropped: Vec<PathBuf>,
}

impl OsFileDrop {
    pub(crate) fn capture(ctx: &egui::Context) -> Self {
        ctx.input(|i| Self {
            hovering: !i.raw.hovered_files.is_empty(),
            hovered: i.raw.hovered_files.len(),
            dropped: i
                .raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_capture_lists_every_dropped_file_in_order() {
        let ctx = egui::Context::default();
        let file = |p: &str| egui::DroppedFile {
            path: Some(PathBuf::from(p)),
            ..Default::default()
        };
        let raw = egui::RawInput {
            dropped_files: vec![file("a.wav"), file("b.mid")],
            ..Default::default()
        };
        let mut seen = None;
        let _ = crate::headless_frame::run_frame(&ctx, raw, |ui| {
            let ctx = &ui.ctx().clone();
            seen = Some(OsFileDrop::capture(ctx))
        });
        let drop = seen.unwrap();
        assert!(!drop.hovering);
        assert_eq!(
            drop.dropped,
            vec![PathBuf::from("a.wav"), PathBuf::from("b.mid")]
        );
    }
}
