//! Files dragged in from the OS file manager, read the one way for every window that takes
//! them (the main window, the Drum Kit, the instrument and effect editors), and the note that a
//! window which takes none got a drop. X11's XDND carries no pointer position: the main
//! window asks for it itself (`pos`).

use eframe::egui;
use std::path::{Path, PathBuf};

/// This frame's OS file drag, for the viewport `ctx` is drawing.
#[derive(Default)]
pub(crate) struct OsFileDrop {
    /// Files are being dragged over the window (not yet released).
    pub hovering: bool,
    /// The files that hover, in order.
    pub hovered: Vec<PathBuf>,
    /// The files released onto the window this frame (a one-frame edge), in order.
    pub dropped: Vec<PathBuf>,
    /// Where the pointer is in the main window while files hover and on the release frame:
    /// X11's XDND gives winit no pointer moves. Set by the main window only
    /// (`read_os_file_drop`); `None` where the system cannot say.
    pub pos: Option<egui::Pos2>,
}

impl OsFileDrop {
    pub(crate) fn capture(ctx: &egui::Context) -> Self {
        ctx.input(|i| Self {
            hovering: !i.raw.hovered_files.is_empty(),
            hovered: i
                .raw
                .hovered_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect(),
            dropped: i
                .raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect(),
            pos: None,
        })
    }

    /// Takes the released files `wanted` out of the window's input, so nothing drawn later
    /// sees them.
    pub(crate) fn take(ctx: &egui::Context, wanted: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
        let mut taken = Self::capture(ctx).dropped;
        taken.retain(|path| wanted(path));
        if !taken.is_empty() {
            ctx.input_mut(|i| {
                let gone =
                    |f: &egui::DroppedFile| f.path.as_ref().is_some_and(|p| taken.contains(p));
                i.raw.dropped_files.retain(|f| !gone(f));
            });
        }
        taken
    }
}

/// What the Status bar says when files were dropped on a window that takes none.
pub(crate) const NO_FILES_HERE: &str =
    "Files can be dropped on the main window, a track's plugin window or a pad";

fn misdrop_id() -> egui::Id {
    egui::Id::new("files_dropped_on_a_window_that_takes_none")
}

/// Called each frame by a window of its own (a viewport) that takes no files: winit lets every
/// X11 window accept a file drag, so a drop there would otherwise vanish without a word. Notes
/// the drop for the main window's frame (`take_misdrop`), which owns the Status bar.
pub(crate) fn note_misdrop(ctx: &egui::Context) {
    if !ctx.input(|i| !i.raw.dropped_files.is_empty()) {
        return;
    }
    ctx.data_mut(|d| d.insert_temp(misdrop_id(), true));
    ctx.request_repaint_of(egui::ViewportId::ROOT);
}

/// Whether a window that takes no files was dropped on since the last call.
pub(crate) fn take_misdrop(ctx: &egui::Context) -> bool {
    ctx.data_mut(|d| d.remove_temp::<bool>(misdrop_id()))
        .is_some()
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
