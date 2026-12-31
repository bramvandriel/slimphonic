//! Organising the Samples tab's folders: moving a file or folder (rename's path too), a new
//! folder, and a folder into the wastebasket.

use crate::lock::LockIgnorePoison;
use crate::platform::trash::bin_name;
use crate::SlimphonicApp;
use std::path::{Path, PathBuf};

const LIBRARY_TOP: &str = "A library's own top folder cannot be moved or deleted here.";
const HOLDS_PROJECT: &str = "That folder holds the open project.";

fn name_of(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

/// Every file under `path`, or `path` itself when it is a file. A link is a file.
fn files_under(path: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(path) else {
        return vec![path.to_path_buf()];
    };
    (entries.flatten())
        .flat_map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => files_under(&e.path()),
            _ => vec![e.path()],
        })
        .collect()
}

fn real_files_under(path: &Path) -> Vec<PathBuf> {
    let real = |p: PathBuf| crate::platform::fs::canonicalize(&p).unwrap_or(p);
    files_under(path).into_iter().map(real).collect()
}

impl SlimphonicApp {
    fn holds_the_project(&self, dir: &Path) -> bool {
        self.save.home.saved().is_some_and(|p| p.starts_with(dir))
    }

    fn is_library_top(&self, dir: &Path) -> bool {
        self.sample_libraries.iter().any(|l| l.root == dir)
    }

    /// Moves the file or folder `old` to the free path `new` as one undo step, the clips, the
    /// Sampler and the Browser following. The one path of a rename and a move; `done` says
    /// which in the refusal of what a plugin's state names, which nothing can follow.
    pub(crate) fn relocate_sample(
        &mut self,
        old: &Path,
        new: &Path,
        done: &str,
    ) -> Result<(), String> {
        if self.holds_the_project(old) {
            return Err(HOLDS_PROJECT.to_string());
        }
        self.refuse_inside_a_read_only_song(old)?;
        self.refuse_inside_a_read_only_song(new)?;
        if self.named_by_a_plugin(&real_files_under(old)) {
            return Err(format!("{} is used in this song: not {done}", name_of(old)));
        }
        let remap = |p: &Path| crate::ui::remap_path(p, old, new);
        self.refuse_held_sample_move(|p| remap(p).is_some())?;
        self.rename_on_disk_with_undo(old, new)?;
        for track in &mut self.tracks {
            if let crate::InstrumentSlot::Plugin(handle) = &track.slot {
                let mut sample_path = handle.sample_path.lock_ignore_poison();
                if let Some(moved) = sample_path.as_deref().and_then(remap) {
                    *sample_path = Some(moved);
                }
            }
        }
        for clip in &mut self.sample_library {
            if let Some(moved) = remap(&clip.path) {
                clip.path = moved;
            }
        }
        self.follow_sample_move(old, new);
        Ok(())
    }

    /// Moves a file or folder of the Samples tab into `folder`; where it is now. Its own
    /// folder changes nothing.
    pub(crate) fn move_sample(&mut self, source: &Path, folder: &Path) -> Result<PathBuf, String> {
        if source.parent() == Some(folder) {
            return Ok(source.to_path_buf());
        }
        let name = name_of(source);
        if self.is_library_top(source) {
            return Err(LIBRARY_TOP.to_string());
        }
        // Its sounds are named from where it lies.
        if source
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("sfz"))
        {
            let parent = source.parent().map(name_of).unwrap_or_default();
            return Err(format!("Move the folder {parent}: its sounds lie there"));
        }
        if folder.starts_with(source) {
            return Err(format!("Can't move {name} into itself."));
        }
        let new = folder.join(&name);
        if new.symlink_metadata().is_ok() {
            return Err(format!("{name} already exists."));
        }
        self.relocate_sample(source, &new, "moved")?;
        Ok(new)
    }

    /// Makes "New folder" in `parent` as one undo step and opens its name for typing.
    pub(crate) fn new_sample_folder(&mut self, parent: &Path) -> Result<PathBuf, String> {
        self.refuse_inside_a_read_only_song(parent)?;
        let name = crate::names::unique_name("New folder", |n| parent.join(n).exists());
        let dir = parent.join(&name);
        self.make_folder_with_undo(&dir)?;
        self.renames
            .sample_rename
            .start_selecting_all(dir.clone(), name);
        self.browser_selection.sample = Some(dir.clone());
        self.browser_selection.scroll_to_selection = true;
        Ok(dir)
    }

    /// How many files go with the folder `dir` into the wastebasket, or why it may not.
    pub(crate) fn refuse_folder_delete(&mut self, dir: &Path) -> Result<usize, String> {
        let name = name_of(dir);
        if self.is_library_top(dir) {
            return Err(LIBRARY_TOP.to_string());
        }
        if self.holds_the_project(dir) {
            return Err(HOLDS_PROJECT.to_string());
        }
        self.refuse_inside_a_read_only_song(dir)?;
        if self.save.home.saved().is_some_and(|s| dir.starts_with(s)) {
            return Err(format!("{name} is part of this song's folder: not deleted"));
        }
        let files = real_files_under(dir);
        let count = files.len();
        if !self.files_in_use(self.save.home.dir(), &files).is_empty() {
            return Err(format!("{name} is used in this song: not deleted"));
        }
        Ok(count)
    }

    /// The folder `dir` into the wastebasket, which alone brings it back.
    pub(crate) fn delete_sample_folder(&mut self, dir: &Path) -> Result<(), String> {
        // Asked again: the song may use a file of it by now.
        self.refuse_folder_delete(dir)?;
        let name = name_of(dir);
        let home = crate::settings::trash_home()
            .ok_or_else(|| format!("No {} folder found", bin_name()))?;
        crate::platform::trash::put(dir, &home).map_err(|e| format!("{name}: {e}"))?;
        self.sample_dir_cache.clear();
        self.preview_decoder.clear();
        let gone = |p: &PathBuf| p.starts_with(dir);
        if self.browser_selection.sample.as_ref().is_some_and(gone) {
            self.stop_sample_preview();
            self.browser_selection.sample = None;
        }
        self.status
            .info(format!("Moved {name} to the {}", bin_name()));
        Ok(())
    }

    /// The question before a folder goes (`Dialogs::delete_folder`).
    pub(crate) fn draw_delete_folder_question(&mut self, ctx: &eframe::egui::Context) {
        let Some((dir, count)) = self.dialogs.delete_folder.clone() else {
            return;
        };
        let message = format!(
            "Move \"{}\" and the {count} files in it to the {}?",
            name_of(&dir),
            bin_name()
        );
        let buttons = ["Delete", "Cancel"];
        let Some(answer) = crate::ui::confirm_modal(ctx, "Delete folder?", &message, &buttons, 1)
        else {
            return;
        };
        self.dialogs.delete_folder = None;
        if answer == 0 {
            if let Err(e) = self.delete_sample_folder(&dir) {
                self.status.error(e);
            }
        }
    }
}

#[cfg(test)]
mod tests;
