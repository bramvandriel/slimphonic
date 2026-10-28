//! The one "libraries" dialog the Samples tab and every preset Load dialog
//! share: an "Add library" tab (a folder browser) and a "Manage libraries"
//! tab (rename, remove). It owns no library list: the caller hands the
//! current `(name, path)` rows in each frame and applies the edits it
//! gets back, so sample libraries and a plugin's preset libraries use it
//! unchanged.

use std::path::{Path, PathBuf};

use eframe::egui;

use super::file_browser::{draw_folder_browser, FolderPick};
use super::widgets::{tab_strip, InlineRename, RenameEvent, TAB_STRIP_HEIGHT};

pub(crate) const TAB_LABELS: [&str; 2] = ["Add library", "Manage libraries"];

/// What the Remove button says on hover: removing never touches disk.
pub(crate) const REMOVE_HOVER: &str = "Forget this library. Its files are not deleted.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LibraryTab {
    Add,
    Manage,
}

/// One edit the user made this frame; the caller applies and persists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LibraryEdit {
    Add { name: String, path: PathBuf },
    Rename { index: usize, name: String },
    Remove(usize),
}

#[derive(Clone, Debug)]
pub(crate) struct LibraryDialog {
    tab: LibraryTab,
    /// The folder the Add tab is browsing.
    browsing: PathBuf,
    /// `draw_folder_browser`'s own in-progress "New folder" field.
    new_folder_name: String,
    rename: InlineRename<usize>,
}

impl LibraryDialog {
    /// Opens on the Add tab, browsing `start`.
    pub(crate) fn new_adding(start: PathBuf) -> Self {
        Self {
            tab: LibraryTab::Add,
            browsing: start,
            new_folder_name: String::new(),
            rename: InlineRename::default(),
        }
    }

    /// Opens on the Manage tab; the Add tab browses `start` once chosen.
    pub(crate) fn new_managing(start: PathBuf) -> Self {
        Self {
            tab: LibraryTab::Manage,
            ..Self::new_adding(start)
        }
    }

    #[cfg(test)]
    pub(crate) fn tab(&self) -> LibraryTab {
        self.tab
    }

    /// Draws the tab strip and the open tab. `noun` names what is managed
    /// ("sample", "preset") for the empty-list and folder-prompt texts.
    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        noun: &str,
        libraries: &[(String, PathBuf)],
    ) -> Vec<LibraryEdit> {
        let mut edits = Vec::new();
        let selected = match self.tab {
            LibraryTab::Add => 0,
            LibraryTab::Manage => 1,
        };
        let strip = ui
            .horizontal(|ui| tab_strip(ui, &TAB_LABELS, selected, TAB_STRIP_HEIGHT, None))
            .inner;
        match strip.clicked {
            Some(0) => self.tab = LibraryTab::Add,
            Some(1) => self.tab = LibraryTab::Manage,
            _ => {}
        }
        ui.add_space(6.0);
        match self.tab {
            LibraryTab::Add => self.show_add(ui, noun, &mut edits),
            LibraryTab::Manage => self.show_manage(ui, noun, libraries, &mut edits),
        }
        edits
    }

    fn show_add(&mut self, ui: &mut egui::Ui, noun: &str, edits: &mut Vec<LibraryEdit>) {
        ui.label(format!("Choose a folder to add as a {noun} library:"));
        ui.separator();
        match draw_folder_browser(
            ui,
            &self.browsing,
            ("library_dialog_folder_browser", noun),
            &mut self.new_folder_name,
            |_| None,
            |_| false,
            None,
            "Use This Folder",
            true,
        ) {
            FolderPick::None | FolderPick::Select(_) => {}
            FolderPick::BrowseInto(d) => self.browsing = d,
            FolderPick::Confirmed(d) => {
                let name = folder_name(&d);
                edits.push(LibraryEdit::Add {
                    name,
                    path: d.clone(),
                });
                self.browsing = d;
                self.tab = LibraryTab::Manage;
            }
            FolderPick::Cancel => self.tab = LibraryTab::Manage,
        }
    }

    fn show_manage(
        &mut self,
        ui: &mut egui::Ui,
        noun: &str,
        libraries: &[(String, PathBuf)],
        edits: &mut Vec<LibraryEdit>,
    ) {
        if libraries.is_empty() {
            ui.weak(format!("No {noun} libraries configured yet."));
        }
        egui::ScrollArea::vertical()
            .max_height(260.0)
            .show(ui, |ui| {
                for (i, (name, path)) in libraries.iter().enumerate() {
                    ui.horizontal(|ui| {
                        if self.rename.is(&i) {
                            let event = self
                                .rename
                                .show(ui, |ui, edit| ui.add_sized([140.0, 20.0], edit));
                            if let RenameEvent::Confirmed(desired) = event {
                                let desired = desired.trim();
                                if crate::is_reasonable_name(desired) {
                                    edits.push(LibraryEdit::Rename {
                                        index: i,
                                        name: desired.to_string(),
                                    });
                                }
                                self.rename.finish();
                            }
                        } else {
                            ui.add_sized([140.0, 20.0], egui::Label::new(name).truncate());
                            if super::widgets::pill_button(ui, "Rename").clicked() {
                                self.rename.start_selecting_all(i, name.clone());
                            }
                        }
                        // Before the path so a long path can't push it out of view.
                        if super::widgets::pill_button(ui, "Remove")
                            .on_hover_text(REMOVE_HOVER)
                            .clicked()
                        {
                            self.rename.finish_if(&i);
                            edits.push(LibraryEdit::Remove(i));
                        }
                        ui.add(egui::Label::new(path.display().to_string()).truncate())
                            .on_hover_text(path.display().to_string());
                    });
                }
            });
    }
}

fn folder_name(dir: &Path) -> String {
    dir.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| dir.display().to_string())
}

/// Shows `dialog` in its own window; returns the edits and whether the
/// window asked to close.
pub(crate) fn show_window(
    ctx: &egui::Context,
    id_salt: impl std::hash::Hash,
    title: &str,
    noun: &str,
    dialog: &mut LibraryDialog,
    libraries: &[(String, PathBuf)],
) -> (Vec<LibraryEdit>, bool) {
    let builder = egui::ViewportBuilder::default()
        .with_title(title)
        .with_inner_size([440.0, 400.0]);
    let viewport_id = egui::ViewportId::from_hash_of(id_salt);
    let mut edits = Vec::new();
    let mut close = false;
    ctx.show_viewport_immediate(viewport_id, builder, |ctx, _class| {
        egui::CentralPanel::default().show(ctx, |ui| {
            edits = dialog.show(ui, noun, libraries);
            ui.separator();
            if super::widgets::pill_button(ui, "Close").clicked() {
                close = true;
            }
        });
        if ctx.input(|i| i.viewport().close_requested()) {
            close = true;
        }
    });
    (edits, close)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows() -> Vec<(String, PathBuf)> {
        vec![("Mine".to_string(), PathBuf::from("/tmp/mine"))]
    }

    fn pointer(pos: egui::Pos2, pressed: Option<bool>) -> egui::RawInput {
        let mut raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(500.0, 400.0),
            )),
            ..Default::default()
        };
        raw.events.push(egui::Event::PointerMoved(pos));
        if let Some(pressed) = pressed {
            raw.events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
        }
        raw
    }

    fn frame(
        ctx: &egui::Context,
        dialog: &mut LibraryDialog,
        raw: egui::RawInput,
    ) -> Vec<LibraryEdit> {
        let mut edits = Vec::new();
        let _ = ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                edits = dialog.show(ui, "sample", &rows());
            });
        });
        edits
    }

    #[test]
    fn a_real_click_on_the_manage_tab_switches_to_it() {
        let ctx = crate::fonts::context();
        let mut dialog = LibraryDialog::new_adding(PathBuf::from("/tmp"));
        assert_eq!(dialog.tab(), LibraryTab::Add);
        frame(&ctx, &mut dialog, pointer(egui::pos2(1.0, 1.0), None));
        // The second tab sits right of the first: aim at the strip's right part.
        let target = egui::pos2(150.0, 20.0);
        frame(&ctx, &mut dialog, pointer(target, None));
        frame(&ctx, &mut dialog, pointer(target, Some(true)));
        frame(&ctx, &mut dialog, pointer(target, Some(false)));
        assert_eq!(dialog.tab(), LibraryTab::Manage);
    }

    #[test]
    fn opening_on_each_tab_shows_that_tab() {
        let start = PathBuf::from("/tmp");
        assert_eq!(
            LibraryDialog::new_adding(start.clone()).tab(),
            LibraryTab::Add
        );
        assert_eq!(LibraryDialog::new_managing(start).tab(), LibraryTab::Manage);
    }

    #[test]
    fn the_remove_hover_says_files_are_kept() {
        assert!(REMOVE_HOVER.contains("not deleted"));
    }

    #[test]
    fn the_manage_tab_lists_rows_without_edits() {
        let ctx = crate::fonts::context();
        let mut dialog = LibraryDialog::new_managing(PathBuf::from("/tmp"));
        let edits = frame(&ctx, &mut dialog, pointer(egui::pos2(1.0, 1.0), None));
        assert!(edits.is_empty());
    }
}
