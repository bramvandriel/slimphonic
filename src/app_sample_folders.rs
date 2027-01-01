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

/// `path` with its links resolved, so two spellings of one place compare; one not there yet
/// keeps its name under its resolved folder.
fn real_path(path: &Path) -> PathBuf {
    let real = |p: &Path| crate::platform::fs::canonicalize(p).ok();
    real(path)
        .or_else(|| Some(real(path.parent()?)?.join(path.file_name()?)))
        .unwrap_or_else(|| path.to_path_buf())
}

/// Whether `path` lies in `dir`, by its spelling or with links resolved.
pub(crate) fn lies_in(path: &Path, dir: &Path) -> bool {
    path.starts_with(dir) || real_path(path).starts_with(real_path(dir))
}

pub(crate) fn real_files_under(path: &Path) -> Vec<PathBuf> {
    files_under(path).iter().map(|p| real_path(p)).collect()
}

/// Refuses a move that would part an instrument from its sounds: an `.sfz` alone, a folder
/// with one that needs a file outside it, or a sound or folder of sounds of one outside it (as
/// far as the Browser has read them).
fn refuse_parting_sounds(source: &Path) -> Result<(), String> {
    let is_sfz = |p: &Path| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("sfz"));
    let top_of = |sfz: &Path| crate::ui::read_sound_font(sfz).map(|font| font.top.clone());
    if is_sfz(source) {
        let top = top_of(source).ok();
        let top = top.as_deref().or(source.parent());
        let top = top.map(name_of).unwrap_or_default();
        return Err(format!("Move the folder {top}: its sounds lie there"));
    }
    let outside = (files_under(source).iter())
        .filter(|file| is_sfz(file))
        .filter_map(|sfz| top_of(sfz).ok())
        .find(|top| !top.starts_with(source))
        .or_else(|| crate::ui::top_reaching(source));
    outside.map_or(Ok(()), |top| {
        Err(format!(
            "Move the folder {}: the instrument's sounds lie there",
            name_of(&top)
        ))
    })
}

impl SlimphonicApp {
    fn holds_the_project(&self, dir: &Path) -> bool {
        let dir = real_path(dir);
        (self.save.home.saved()).is_some_and(|p| real_path(p).starts_with(&dir))
    }

    fn is_library_top(&self, dir: &Path) -> bool {
        let dir = real_path(dir);
        (self.sample_libraries.iter()).any(|l| real_path(&l.root) == dir)
    }

    /// Of the open song's folder only what lies in `samples/` is the Browser's to move.
    fn refuse_the_songs_own(&self, path: &Path, done: &str) -> Result<(), String> {
        let Some(song) = self.save.home.saved() else {
            return Ok(());
        };
        let real = real_path(path);
        let samples = real_path(&crate::project::samples_dir(self.save.home.dir()));
        let in_samples = real.starts_with(&samples) && real != samples;
        if real.starts_with(real_path(song)) && !in_samples {
            let name = name_of(path);
            return Err(format!("{name} is part of this song's folder: not {done}"));
        }
        Ok(())
    }

    /// Whether a plugin's state names something at or under `old`, a Drum Kit pad's file or the
    /// SoundFont Player's, which a move cannot follow. True when that cannot be told.
    pub(crate) fn named_by_a_plugin(&self, old: &Path) -> bool {
        let Ok((named, unlisted)) = self.files_plugin_states_name(self.save.home.dir(), false)
        else {
            return true;
        };
        let real = real_path(old);
        // In the song's folder a state names its copy relative to it: by file name there.
        if (self.save.home.saved()).is_some_and(|s| real.starts_with(real_path(s))) {
            return (real_files_under(old).iter())
                .any(|f| named.contains(f) || crate::app_versions::names_file(&unlisted, f));
        }
        if named.iter().any(|n| n.starts_with(&real)) {
            return true;
        }
        let end = if old.is_dir() {
            std::path::MAIN_SEPARATOR_STR
        } else {
            ""
        };
        [old, &real].iter().any(|path| {
            let shown = format!("{}{end}", path.display());
            let escaped = serde_json::to_string(&shown).unwrap_or_default();
            unlisted.contains(&shown) || unlisted.contains(escaped.trim_matches('"'))
        })
    }

    /// Refuses to take `old` from its place in the song's `samples/` while a version saved by
    /// name uses a file of it.
    pub(crate) fn refuse_version_named(&self, old: &Path) -> Result<(), String> {
        let song = self.save.home.dir();
        if !real_path(old).starts_with(real_path(&crate::project::samples_dir(song))) {
            return Ok(());
        }
        let files = real_files_under(old);
        match crate::app_versions::kept_version_naming(song, &files) {
            Some((version, file)) => {
                let file = name_of(&file);
                Err(format!("{file} is used by the version \"{version}\""))
            }
            None => Ok(()),
        }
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
        self.refuse_the_songs_own(old, done)?;
        self.refuse_the_songs_own(new, done)?;
        // Or a clip or the Sampler reaches in through a link, and its path would not follow.
        let real = real_path(old);
        let through_a_link = (self.own_sample_paths())
            .any(|p| !p.starts_with(old) && real_path(&p).starts_with(&real));
        if through_a_link || self.named_by_a_plugin(old) {
            return Err(format!("{} is used in this song: not {done}", name_of(old)));
        }
        self.refuse_version_named(old)?;
        let remap = |p: &Path| crate::ui::remap_path(p, old, new);
        self.refuse_held_sample_move(|p| remap(p).is_some())?;
        self.rename_on_disk_with_undo(old, new)?;
        let follow = |held: &mut Option<PathBuf>| {
            if let Some(moved) = held.as_deref().and_then(remap) {
                *held = Some(moved);
            }
        };
        for track in &mut self.tracks {
            match &mut track.slot {
                crate::InstrumentSlot::Plugin(h) => follow(&mut h.sample_path.lock_ignore_poison()),
                crate::InstrumentSlot::Missing { sample_path, .. } => follow(sample_path),
                crate::InstrumentSlot::Empty => {}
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
        refuse_parting_sounds(source)?;
        if folder.starts_with(source) {
            return Err(format!("Can't move {name} into itself."));
        }
        let new = folder.join(&name);
        if new.symlink_metadata().is_ok() {
            return Err(format!("{name} already exists."));
        }
        self.relocate_sample(source, &new, "moved")?;
        self.status.info(format!(
            "Moved {name} to {} ({}+Z brings it back)",
            name_of(folder),
            crate::platform::os::Os::CURRENT.command_key()
        ));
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
        if self.save.home.saved().is_some_and(|s| lies_in(dir, s)) {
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
        // Accepted: an older undo step may name a file that went with it (a rename or a move
        // under it); crossing that step fails, says so and clears the history.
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

    /// The question before a folder with `count` files in it goes.
    pub(crate) fn ask_delete_folder(&mut self, dir: PathBuf, count: usize) {
        let files = if count == 1 { "file" } else { "files" };
        let message = format!(
            "Move \"{}\" and the {count} {files} in it to the {}?",
            name_of(&dir),
            bin_name()
        );
        let buttons = ["Delete", "Cancel"];
        let asked = crate::app_state::Asked::DeleteFolder(dir);
        self.dialogs
            .ask("Delete folder?", message, &buttons, 1, asked);
    }
}

#[cfg(test)]
mod tests;
