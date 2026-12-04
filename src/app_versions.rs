//! Versions on disk: the project folder keeps the state it had when opened, after each manual
//! Save and every 15 minutes of editing, ten in all, and File > Revert to... brings one back.
//! A version is a copy of the song's piece files and note files under `<home>/versions/`;
//! the write-once state and sample files stay where they are, and a version names them through
//! its pieces: a state file goes only when neither the song nor any version names it. The hooks run inside `save_project`; the scheduler is
//! `app_autosave.rs`.

use crate::app_state::SaveTier;
use crate::load_safety::LoadWarnings;
use crate::platform::fs::{copy_atomic, write_atomic, Durability};
use crate::project::pieces::{self, is_project_dir, PieceName, SONG_FILE};
use crate::SlimphonicApp;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Autosave versions kept.
const KEEP_TIMED: usize = 3;
/// Versions made at open or by a manual Save kept, together.
const KEEP_OPENED_AND_MANUAL: usize = 7;
const VERSIONS_DIR: &str = "versions";

/// Why a version was taken; the folder name ends with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VersionWhy {
    Opened,
    Manual,
    Timed,
}

impl VersionWhy {
    fn suffix(self) -> &'static str {
        match self {
            VersionWhy::Opened => "opened",
            VersionWhy::Manual => "manual",
            VersionWhy::Timed => "timed",
        }
    }

    fn from_suffix(suffix: &str) -> Option<VersionWhy> {
        [VersionWhy::Opened, VersionWhy::Manual, VersionWhy::Timed]
            .into_iter()
            .find(|why| why.suffix() == suffix)
    }

    fn word(self) -> &'static str {
        match self {
            VersionWhy::Opened => "Opened",
            VersionWhy::Manual => "Saved",
            VersionWhy::Timed => "Autosave",
        }
    }
}

/// One version folder.
#[derive(Clone, Debug)]
pub(crate) struct Version {
    pub(crate) path: PathBuf,
    /// `yyyymmdd-hhmmss` on the local clock, so names sort by time.
    pub(crate) when: String,
    pub(crate) why: VersionWhy,
}

impl Version {
    fn parse(path: PathBuf) -> Option<Version> {
        let name = path.file_name()?.to_str()?;
        let (when, suffix) = name.rsplit_once('-')?;
        let digits = |s: &str, n: usize| s.len() == n && s.bytes().all(|b| b.is_ascii_digit());
        let (date, time) = when.split_once('-')?;
        if !digits(date, 8) || !digits(time, 6) {
            return None;
        }
        let why = VersionWhy::from_suffix(suffix)?;
        let when = when.to_string();
        Some(Version { path, when, why })
    }

    /// "Opened 14:02", "Saved 14:30", "Autosave 14:45".
    pub(crate) fn label(&self) -> String {
        let time = &self.when[9..];
        format!("{} {}:{}", self.why.word(), &time[0..2], &time[2..4])
    }
}

/// The folder names among `names` (version folder names) that the keep rules drop: oldest of a
/// kind first, `KEEP_TIMED` timed and `KEEP_OPENED_AND_MANUAL` opened plus manual stay.
pub(crate) fn names_to_prune(names: &[String]) -> Vec<String> {
    let mut sorted: Vec<&String> = names.iter().collect();
    sorted.sort();
    let mut dropped = Vec::new();
    for (timed, keep) in [(true, KEEP_TIMED), (false, KEEP_OPENED_AND_MANUAL)] {
        let of_kind: Vec<&String> = sorted
            .iter()
            .copied()
            .filter(|name| name.ends_with("-timed") == timed)
            .collect();
        let surplus = of_kind.len().saturating_sub(keep);
        dropped.extend(of_kind.into_iter().take(surplus).cloned());
    }
    dropped
}

/// Deletes the versions in `dir/versions` the keep rules drop.
fn prune(dir: &Path) {
    let root = dir.join(VERSIONS_DIR);
    let names: Vec<String> = list_dir(&root)
        .into_iter()
        .filter_map(|v| v.path.file_name().map(|n| n.to_string_lossy().into_owned()))
        .collect();
    // The state files only a dropped version named go with the next Full or Manual save.
    for name in names_to_prune(&names) {
        let _ = std::fs::remove_dir_all(root.join(name));
    }
}

/// The versions under `root`, newest first. A folder without a `song.json` (a copy that
/// stopped half-way) is not one.
fn list_dir(root: &Path) -> Vec<Version> {
    let mut found: Vec<Version> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| Version::parse(entry.path()))
        .filter(|v| is_project_dir(&v.path))
        .collect();
    found.sort_by(|a, b| b.path.cmp(&a.path));
    found
}

/// `unused` (files in `samples/`) without the ones any version under `<project_dir>/versions`
/// names, so Clean Up followed by Revert loses no sound. `Err` holds the name of the first
/// version that could not be read (the caller then parks nothing).
pub(crate) fn without_files_versions_name(
    project_dir: &Path,
    unused: Vec<PathBuf>,
) -> Result<Vec<PathBuf>, String> {
    let mut remaining = unused;
    for version in list_dir(&project_dir.join(VERSIONS_DIR)) {
        remaining =
            without_files_named_in(&version.path, project_dir, remaining).map_err(|()| {
                version
                    .path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            })?;
    }
    Ok(remaining)
}

/// `remaining` without the files whose name the project-shaped `folder` (a version, an unsaved
/// project's hidden folder) holds in its piece files and the state files they name, which sit
/// in `song_dir` (`folder` itself, or the song a version belongs to). Only a plugin can
/// read its state, so the files are searched for each name instead: a false hit keeps a file,
/// never loses one. `Err` when any of them cannot be read or `song.json` is not JSON.
pub(crate) fn without_files_named_in(
    folder: &Path,
    song_dir: &Path,
    remaining: Vec<PathBuf>,
) -> Result<Vec<PathBuf>, ()> {
    let mut remaining = remaining;
    let song = folder.join(SONG_FILE);
    let mut files = vec![song.clone()];
    files.extend(
        piece_files(folder)
            .into_iter()
            .map(|f| folder.join(f))
            .filter(|f| f != &song),
    );
    // A state file that is not there names nothing it could lose.
    files.extend(
        state_files_named_in(folder)?
            .into_iter()
            .map(|f| song_dir.join(f))
            .filter(|f| f.is_file()),
    );
    // The files a deleted track's or clip's piece still lists are as deleted as the piece.
    let mut deleted = std::collections::HashSet::new();
    for file in &files {
        let Ok(bytes) = std::fs::read(file) else {
            continue;
        };
        if !pieces::is_tombstone(&bytes) {
            continue;
        }
        let manifest = serde_json::from_slice::<serde_json::Value>(&bytes)
            .ok()
            .and_then(|v| v.get("manifest").and_then(|m| m.as_object().cloned()));
        for name in manifest.iter().flat_map(|m| m.keys()) {
            deleted.insert(file.with_file_name(name));
        }
    }
    for (i, file) in files.iter().enumerate() {
        if deleted.contains(file) {
            continue;
        }
        let bytes = std::fs::read(file).map_err(|_| ())?;
        // A half-written Song must not pass as "names nothing".
        if i == 0 && serde_json::from_slice::<serde_json::Value>(&bytes).is_err() {
            return Err(());
        }
        // A deleted track's or clip's piece keeps its names, but names nothing in use.
        if pieces::is_tombstone(&bytes) {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        remaining.retain(|path| {
            let Some(name) = path.file_name().map(|n| n.to_string_lossy()) else {
                return true;
            };
            let escaped = serde_json::to_string(&*name).unwrap_or_default();
            !(text.contains(&*name) || text.contains(escaped.trim_matches('"')))
        });
    }
    Ok(remaining)
}

/// The files a version copies from the song in `dir`: the pieces and the note files their
/// manifests name, rewritten in place and so not safe to share. Not its samples, which versions
/// leave where they are, and not its state files, which are write-once and which a version only
/// names (`state_files_named_in`).
fn piece_files(dir: &Path) -> Vec<PathBuf> {
    let mut files = pieces::song_files(dir, &mut LoadWarnings::default());
    files.retain(|f| !f.starts_with("samples") && !is_state_file(f));
    files
}

fn is_state_file(file: &Path) -> bool {
    file.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(pieces::is_state_file_name)
}

/// The state files the live Sound and Master pieces of the project-shaped `folder` (the song, a
/// version, an unsaved project) name, relative to the song folder; a deleted track's piece names
/// none. `Err` when a piece cannot be read or a link was met, so the caller keeps everything.
fn state_files_named_in(folder: &Path) -> Result<HashSet<PathBuf>, ()> {
    #[cfg(test)]
    PIECE_READS.with(|reads| reads.set(reads.get() + 1));
    let mut warnings = LoadWarnings::default();
    let mut named = HashSet::new();
    for name in pieces::piece_names(folder, &mut warnings) {
        if !matches!(name, PieceName::Sound(_) | PieceName::Master) {
            continue;
        }
        let file = PathBuf::from(name.file());
        let bytes = pieces::read_piece(&folder.join(&file), &mut warnings).ok_or(())?;
        let json = serde_json::from_slice::<serde_json::Value>(&bytes).map_err(|_| ())?;
        if json.pointer("/piece/deleted").and_then(|d| d.as_bool()) == Some(true) {
            continue;
        }
        let keys = json.get("manifest").and_then(|m| m.as_object());
        named.extend(
            keys.into_iter()
                .flat_map(|m| m.keys())
                .filter(|name| pieces::is_state_file_name(name))
                .map(|name| file.with_file_name(name)),
        );
    }
    if warnings.into_list().is_empty() {
        Ok(named)
    } else {
        Err(())
    }
}

#[cfg(test)]
thread_local! {
    /// How many times this thread read a folder's pieces for the state files they name.
    pub(crate) static PIECE_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Whether the Sound piece in the track folder `folder` is a tombstone.
fn is_tombstoned(folder: &Path) -> bool {
    pieces::read_piece(&folder.join("sound.json"), &mut LoadWarnings::default())
        .is_some_and(|bytes| pieces::is_tombstone(&bytes))
}

/// Deletes the state files in the Master's and the tracks' folders (`folders`, and any whose
/// Sound piece is a tombstone; `None` is every real one) that are not in `in_use` and that no
/// version names: a replaced plugin's or a
/// changed state's old file, a deleted track's. Only a Full or Manual save, where every live
/// slot's file was just written, and a Revert may call it: the Model tier names files it did
/// not write. An unreadable piece or version, or a link met, keeps them all; nothing is read
/// when no state file is left unnamed, and the versions are read one at a time until each
/// candidate is named. A state file is content-named and written again when a save needs it,
/// so only a version's plugin state is at risk, and a version names its files. Returns the count.
pub(crate) fn remove_unused_state(
    dir: &Path,
    in_use: &HashSet<PathBuf>,
    folders: Option<&HashSet<String>>,
) -> usize {
    let mut warnings = LoadWarnings::default();
    let mut candidates: Vec<PathBuf> = pieces::swept_state_files(dir, &mut warnings)
        .into_iter()
        .filter(|file| !in_use.contains(file))
        .filter(|file| {
            folders.is_none_or(|folders| {
                let folder = file.parent().and_then(|p| p.to_str()).unwrap_or_default();
                folders.contains(folder) || is_tombstoned(&dir.join(folder))
            })
        })
        .collect();
    if candidates.is_empty() {
        return 0;
    }
    // A link in the song's folders: what the pieces beyond it name is unknown.
    pieces::piece_names(dir, &mut warnings);
    if !warnings.into_list().is_empty() {
        return 0;
    }
    for version in list_dir(&dir.join(VERSIONS_DIR)) {
        let Ok(named) = state_files_named_in(&version.path) else {
            return 0;
        };
        candidates.retain(|file| !named.contains(file));
        if candidates.is_empty() {
            return 0;
        }
    }
    candidates
        .into_iter()
        .filter(|file| std::fs::remove_file(dir.join(file)).is_ok())
        .count()
}

/// Copies the files a version holds (`piece_files`) from `from` into `to`, the
/// Song last. An interrupted copy can leave a mix of the two songs' pieces: the caller forgets
/// what it knew of `to` first. With `sweep`, the pieces and files `from` lacks are removed
/// from `to`, a track added since included (its pieces would load).
fn copy_parts(from: &Path, to: &Path, durability: Durability, sweep: bool) -> Result<(), String> {
    let io = |e: std::io::Error| e.to_string();
    // What `to` holds before its pieces are overwritten: their manifests name its state files.
    let before = if sweep { piece_files(to) } else { Vec::new() };
    let copied = piece_files(from);
    for file in copied
        .iter()
        .filter(|f| f.as_path() != Path::new(SONG_FILE))
    {
        let target = to.join(file);
        std::fs::create_dir_all(target.parent().unwrap_or(to)).map_err(io)?;
        copy_atomic(&from.join(file), &target, durability).map_err(io)?;
    }
    for file in before.iter().filter(|f| !copied.contains(f)) {
        let _ = std::fs::remove_file(to.join(file));
    }
    let bytes = std::fs::read(from.join(SONG_FILE)).map_err(io)?;
    write_atomic(&to.join(SONG_FILE), &bytes, durability).map_err(io)
}

/// `yyyymmdd-hhmmss` on the local clock, moved on by whole seconds past any `why` version
/// already under `root` so a second Save in the same second does not overwrite the first.
fn free_stamp(root: &Path, why: VersionWhy) -> Result<String, String> {
    let now = SystemTime::now();
    for extra in 0..120 {
        let stamp = stamp(now + std::time::Duration::from_secs(extra))?;
        if !root.join(format!("{stamp}-{}", why.suffix())).exists() {
            return Ok(stamp);
        }
    }
    Err("no free version name".to_string())
}

fn stamp(now: SystemTime) -> Result<String, String> {
    let t = crate::platform::stdout::local_time(now).ok_or("the local time is unknown")?;
    let secs = now
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() % 60);
    Ok(format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        t.year, t.month, t.day, t.hour, t.minute, secs
    ))
}

impl SlimphonicApp {
    /// Copies the folder's current files into a new version and prunes.
    pub(crate) fn write_version(&mut self, why: VersionWhy) -> Result<PathBuf, String> {
        let root = self.save.home.dir().join(VERSIONS_DIR);
        let path = self.write_version_unpruned(why, &free_stamp(&root, why)?)?;
        prune(self.save.home.dir());
        Ok(path)
    }

    /// `write_version` with a given stamp and no pruning.
    pub(crate) fn write_version_unpruned(
        &mut self,
        why: VersionWhy,
        stamp: &str,
    ) -> Result<PathBuf, String> {
        let dir = self.save.home.dir().to_path_buf();
        if !is_project_dir(&dir) {
            return Err("nothing is written yet".to_string());
        }
        let target = dir
            .join(VERSIONS_DIR)
            .join(format!("{stamp}-{}", why.suffix()));
        let _ = std::fs::remove_dir_all(&target);
        std::fs::create_dir_all(&target).map_err(|e| e.to_string())?;
        if let Err(e) = copy_parts(&dir, &target, Durability::Unsynced, false) {
            let _ = std::fs::remove_dir_all(&target);
            return Err(e);
        }
        self.save.autosave.version_written();
        let missing = pieces::missing_companions(&dir);
        if let Some(first) = missing.first() {
            self.status.warn(format!(
                "The version was kept, but {} file(s) the song names are missing, {} first",
                missing.len(),
                first.display()
            ));
        }
        Ok(target)
    }

    /// The folder's versions, newest first.
    pub(crate) fn list_versions(&self) -> Vec<Version> {
        list_dir(&self.save.home.dir().join(VERSIONS_DIR))
    }

    /// The first write of a session keeps the project as it was opened.
    pub(crate) fn version_before_write(&mut self) {
        if std::mem::replace(&mut self.save.autosave.versioned_open, true) {
            return;
        }
        Self::report_version(self.write_version(VersionWhy::Opened));
    }

    /// A manual Save keeps its result; an autosave does after 15 minutes of editing.
    pub(crate) fn version_after_write(&mut self, tier: SaveTier) {
        let why = match tier {
            SaveTier::Manual => VersionWhy::Manual,
            _ if self.save.autosave.timed_version_due() => VersionWhy::Timed,
            _ => return,
        };
        Self::report_version(self.write_version(why));
    }

    /// A version that could not be written never fails the save that triggered it.
    fn report_version(result: Result<PathBuf, String>) {
        if let Err(message) = result {
            eprintln!("[versions] not written: {message}");
        }
    }

    /// Moves the versions of a hidden folder into the folder Save As made its home, with the
    /// state files only they name (the save copied the song's own). `Err` names what could not
    /// come along; nothing is moved then, and the caller keeps `from`.
    pub(crate) fn move_versions(&self, from: &Path) -> Result<(), String> {
        let source = from.join(VERSIONS_DIR);
        let home = self.save.home.dir();
        let target = home.join(VERSIONS_DIR);
        std::fs::create_dir_all(&target).map_err(|e| e.to_string())?;
        for version in list_dir(&source) {
            let named = state_files_named_in(&version.path)
                .map_err(|()| format!("version {} could not be read", version.label()))?;
            for file in named.iter().filter(|f| from.join(f).is_file()) {
                let to = home.join(file);
                std::fs::create_dir_all(to.parent().unwrap_or(home))
                    .and_then(|()| copy_atomic(&from.join(file), &to, Durability::Unsynced))
                    .map_err(|e| format!("{}: {e}", file.display()))?;
            }
        }
        // A rename fails across filesystems: the version is copied then, and `from` (which the
        // caller removes only on `Ok`) keeps the original.
        for version in list_dir(&source) {
            let to = target.join(version.path.file_name().unwrap_or_default());
            if std::fs::rename(&version.path, &to).is_err() {
                // Not merged into a folder already there: the version arrives whole or not.
                let _ = std::fs::remove_dir_all(&to);
                copy_parts(&version.path, &to, Durability::Unsynced, false).map_err(|e| {
                    // A folder without its song file is one `list_dir` never shows.
                    let _ = std::fs::remove_dir_all(&to);
                    format!("version {}: {e}", version.label())
                })?;
            }
        }
        prune(self.save.home.dir());
        Ok(())
    }

    /// File > Revert to...: refuses a version that cannot be read, else keeps the current state as
    /// a manual version, puts `version`'s pieces and note files over the folder (the state files
    /// they name are already there) and reopens it.
    pub(crate) fn revert_to(&mut self, version: &Version) -> Result<(), String> {
        if let Some(reason) = self.recording_blocks_reason() {
            return Err(reason.to_string());
        }
        // An unreadable version is refused before anything on disk changes.
        crate::app_project_io::read_project_dir(
            &crate::plugin_files::ProjectFiles::opening(&version.path),
            &version.path,
        )
        .map_err(|_| {
            "this version cannot be opened by this build of Slimphonic; nothing was changed"
                .to_string()
        })?;
        let missing: Vec<PathBuf> = state_files_named_in(&version.path)
            .unwrap_or_default()
            .into_iter()
            .filter(|file| !self.save.home.dir().join(file).is_file())
            .collect();
        // The folder may lag the session by the autosave's quiet time.
        self.save_project(SaveTier::Full)?;
        // Unpruned until the copy is done: the chosen version must survive the new one.
        let dir = self.save.home.dir().to_path_buf();
        let stamp = free_stamp(&dir.join(VERSIONS_DIR), VersionWhy::Manual)?;
        self.write_version_unpruned(VersionWhy::Manual, &stamp)?;
        // Whatever way the copy ends, the folder is no longer what the last write left: the next
        // save writes every piece. `live` stays, so a save after a failed copy still tombstones
        // what was deleted; the reopen below learns what the folder holds.
        self.save.autosave.written.clear();
        if let Err(e) = copy_parts(&version.path, &dir, Durability::Synced, true) {
            // The tracks of the version that were already copied in are on disk now: the next
            // save tombstones the ones this session does not have.
            if let Ok(song) = crate::project::read_song(&dir) {
                self.save.autosave.live.extend(song.live);
            }
            return Err(e);
        }
        prune(&dir);
        // The pieces now name the version's state files, which the saves since kept.
        if let Ok(in_use) = state_files_named_in(&dir) {
            remove_unused_state(&dir, &in_use, None);
        }
        self.open_project(dir)?;
        match missing.first() {
            Some(first) => self.status.warn(format!(
                "Reverted to {}, but {} state file(s) it names are missing, {} first: \
                 those plugins load from their saved values",
                version.label(),
                missing.len(),
                first.display()
            )),
            None => self.status.info(format!("Reverted to {}", version.label())),
        }
        Ok(())
    }

    /// The Revert dialog while `dialogs.revert_open`: one pill per version, newest first.
    pub(crate) fn draw_revert_dialog(&mut self, ctx: &eframe::egui::Context) {
        if !self.dialogs.revert_open {
            return;
        }
        let versions = self.list_versions();
        let mut chosen = None;
        let mut close = ctx.input(|i| i.key_pressed(eframe::egui::Key::Escape));
        eframe::egui::Window::new("Revert to…")
            .order(crate::ui::widgets::DIALOG_ORDER)
            .collapsible(false)
            .resizable(false)
            .anchor(
                eframe::egui::Align2::CENTER_CENTER,
                eframe::egui::Vec2::ZERO,
            )
            .show(ctx, |ui| {
                for version in &versions {
                    if crate::ui::widgets::pill_button(ui, &version.label()).clicked() {
                        chosen = Some(version.clone());
                    }
                }
                ui.add_space(6.0);
                close |= crate::ui::widgets::pill_button(ui, "Cancel").clicked();
            });
        if let Some(version) = chosen {
            self.dialogs.revert_open = false;
            self.queue_busy_job(crate::app_state::BusyJob::Revert(version));
        } else if close {
            self.dialogs.revert_open = false;
        }
    }
}
