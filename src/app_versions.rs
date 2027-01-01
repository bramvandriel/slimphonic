//! Versions on disk: the project folder keeps the state it had when opened, after each manual
//! Save and every 15 minutes of editing, ten in all, and File > Versions… brings one back.
//! A version is a copy of the song's piece files and note files under `<home>/versions/`;
//! the write-once state and sample files stay where they are, and a version names them through
//! its pieces: a state file goes only when neither the song nor any version names it. The hooks run inside `save_project`; the scheduler is
//! `app_autosave.rs`.

use crate::app_state::{AfterSave, BusyJob, SaveTier};
use crate::load_safety::LoadWarnings;
use crate::platform::fs::{write_atomic, Durability};
use crate::project::pieces::{self, is_project_dir, PieceName, SONG_FILE};
use crate::ui::versions_ui::{
    date_text, draw_versions_dialog, VersionRow, VersionsAction, VersionsDialog,
};
use crate::SlimphonicApp;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Autosave versions kept.
const KEEP_TIMED: usize = 3;
/// Versions made at open or by a manual Save kept, together.
const KEEP_OPENED_AND_MANUAL: usize = 7;
/// Versions set aside before a save wrote over a changed file.
const KEEP_SET_ASIDE: usize = 20;
const VERSIONS_DIR: &str = "versions";

/// Why a version was taken; the folder name ends with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VersionWhy {
    Opened,
    Manual,
    Timed,
    /// Named by the user (Save Version); never pruned.
    Kept,
    /// The state a Revert replaced.
    BeforeRevert,
    /// The folder as a save found it after a file changed outside, before it wrote over it.
    SetAside,
}

impl VersionWhy {
    fn suffix(self) -> &'static str {
        match self {
            VersionWhy::SetAside => "setaside",
            VersionWhy::Opened => "opened",
            VersionWhy::Manual => "manual",
            VersionWhy::Timed => "timed",
            VersionWhy::Kept => "kept",
            VersionWhy::BeforeRevert => "beforerevert",
        }
    }

    fn from_suffix(suffix: &str) -> Option<VersionWhy> {
        [
            VersionWhy::Opened,
            VersionWhy::Manual,
            VersionWhy::Timed,
            VersionWhy::Kept,
            VersionWhy::BeforeRevert,
            VersionWhy::SetAside,
        ]
        .into_iter()
        .find(|why| why.suffix() == suffix)
    }

    fn word(self) -> &'static str {
        match self {
            VersionWhy::SetAside => "Set aside",
            VersionWhy::Opened => "Opened",
            VersionWhy::Manual => "Saved",
            VersionWhy::Timed => "Autosave",
            VersionWhy::Kept => "Saved",
            VersionWhy::BeforeRevert => "Saved before revert",
        }
    }
}

/// The file in a kept version's folder that holds its name.
const NAME_FILE: &str = "name.txt";
pub(crate) const NAME_MAX_CHARS: usize = 60;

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

    /// "Opened 14:02", "Saved 14:30", "Autosave 14:45"; a kept version shows its name.
    pub(crate) fn label(&self) -> String {
        if let Some(name) = version_name(&self.path) {
            return name;
        }
        let time = &self.when[9..];
        format!("{} {}:{}", self.why.word(), &time[0..2], &time[2..4])
    }
}

/// The name in the version folder `version`'s `name.txt`. The file is untrusted: a bounded
/// read, its first line, no control characters, at most `NAME_MAX_CHARS`; `None` when empty.
pub(crate) fn version_name(version: &Path) -> Option<String> {
    use std::io::Read;
    let mut bytes = Vec::new();
    let file = std::fs::File::open(version.join(NAME_FILE)).ok()?;
    file.take(256).read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let line: String = text
        .lines()
        .next()?
        .chars()
        .filter(|c| !c.is_control())
        .take(NAME_MAX_CHARS)
        .collect();
    let name = line.trim();
    (!name.is_empty()).then(|| name.to_string())
}

/// The folder names among `names` (version folder names) that the keep rules drop: oldest of a
/// kind first, `KEEP_TIMED` timed, `KEEP_SET_ASIDE` set aside and `KEEP_OPENED_AND_MANUAL`
/// opened plus manual stay, a kept version never goes.
pub(crate) fn names_to_prune(names: &[String]) -> Vec<String> {
    // Names carry the local time: in the hour a clock change repeats, the order within that
    // hour can be off (an accepted edge case).
    let mut sorted: Vec<&String> = names.iter().collect();
    sorted.sort();
    let mut dropped = Vec::new();
    // Timed, set aside, and the rest (opened, manual, before revert) are one pool each.
    let ends = ["-timed", "-setaside"];
    for (pool, keep) in [KEEP_TIMED, KEEP_SET_ASIDE, KEEP_OPENED_AND_MANUAL]
        .into_iter()
        .enumerate()
    {
        let of_kind: Vec<&String> = (sorted.iter().copied())
            .filter(|name| !name.ends_with("-kept"))
            .filter(|name| ends.iter().position(|end| name.ends_with(end)).unwrap_or(2) == pool)
            .collect();
        let surplus = of_kind.len().saturating_sub(keep);
        dropped.extend(of_kind.into_iter().take(surplus).cloned());
    }
    dropped
}

/// Removes the version folder `path`. The state files it named join `known`, so those nothing
/// else names go with the next Full or Manual save (`remove_unused_state`).
fn drop_version(path: &Path, known: &mut HashSet<PathBuf>) -> std::io::Result<()> {
    let named = state_files_named_in(path).unwrap_or_default();
    std::fs::remove_dir_all(path)?;
    known.extend(named);
    Ok(())
}

/// Deletes the versions in `dir/versions` the keep rules drop.
fn prune(dir: &Path, known: &mut HashSet<PathBuf>) {
    let root = dir.join(VERSIONS_DIR);
    let names: Vec<String> = list_dir(&root)
        .into_iter()
        .filter_map(|v| v.path.file_name().map(|n| n.to_string_lossy().into_owned()))
        .collect();
    for name in names_to_prune(&names) {
        let _ = drop_version(&root.join(name), known);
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
/// that `counts` names, so Clean Up followed by Revert loses no sound. `Err` holds the name of the first
/// version that could not be read (the caller then moves nothing).
pub(crate) fn without_files_versions_name(
    project_dir: &Path,
    unused: Vec<PathBuf>,
    counts: impl Fn(&Version) -> bool,
) -> Result<Vec<PathBuf>, String> {
    let mut remaining = unused;
    for version in list_dir(&project_dir.join(VERSIONS_DIR))
        .iter()
        .filter(|v| counts(v))
    {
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

/// The first version the user saved by name that names one of `files`, as its label and that
/// file. One that cannot be read counts as naming the first.
pub(crate) fn kept_version_naming(
    project_dir: &Path,
    files: &[PathBuf],
) -> Option<(String, PathBuf)> {
    let versions = list_dir(&project_dir.join(VERSIONS_DIR)).into_iter();
    for version in versions.filter(|v| v.why == VersionWhy::Kept) {
        let used = match without_files_named_in(&version.path, project_dir, files.to_vec()) {
            Ok(left) => files.iter().find(|f| !left.contains(f)),
            Err(()) => files.first(),
        };
        if let Some(file) = used {
            return Some((version.label(), file.clone()));
        }
    }
    None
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
    let mut texts = Vec::new();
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
        texts.push(String::from_utf8_lossy(&bytes).into_owned());
    }
    Ok(without_named(&texts, song_dir, remaining))
}

/// `remaining` without what `texts` name: a file by its name, and with a SoundFont every file
/// it needs. A SoundFont counts when it is among `remaining` or lies loose in the samples of
/// `song_dir`, as a slice kit's `.sfz` does, whose WAVs only it names.
pub(crate) fn without_named(
    texts: &[impl AsRef<str>],
    song_dir: &Path,
    mut remaining: Vec<PathBuf>,
) -> Vec<PathBuf> {
    if remaining.is_empty() {
        return remaining;
    }
    let named = |path: &Path| texts.iter().any(|text| names_file(text.as_ref(), path));
    let canonical = |path: &Path| {
        crate::platform::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
    };
    let loose = std::fs::read_dir(crate::project::samples_dir(song_dir));
    let loose = loose.into_iter().flatten().flatten().map(|e| e.path());
    let needed: HashSet<PathBuf> = (remaining.iter().cloned().chain(loose))
        .filter(|path| crate::file_kind::is_sound_font(path) && named(path))
        .flat_map(|path| crate::soundfont_item::files_of(&path))
        .map(|path| canonical(&path))
        .collect();
    remaining.retain(|path| !named(path) && !needed.contains(&canonical(path)));
    remaining
}

/// Whether `text`, of a piece or state file, holds `path`'s file name, plain or JSON-escaped.
pub(crate) fn names_file(text: &str, path: &Path) -> bool {
    let Some(name) = path.file_name().map(|n| n.to_string_lossy()) else {
        return false;
    };
    let escaped = serde_json::to_string(&*name).unwrap_or_default();
    text.contains(&*name) || text.contains(escaped.trim_matches('"'))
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

/// What a package carries of the kept versions under `working`, relative to it: each kept
/// version's own files and the song's state files its pieces name. Automatic versions stay out.
pub(crate) fn kept_version_files(working: &Path, warnings: &mut LoadWarnings) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for version in list_dir(&working.join(VERSIONS_DIR)) {
        let (VersionWhy::Kept, Ok(inside)) = (version.why, version.path.strip_prefix(working))
        else {
            continue;
        };
        let mut own = piece_files(&version.path);
        own.extend(
            version
                .path
                .join(NAME_FILE)
                .is_file()
                .then(|| PathBuf::from(NAME_FILE)),
        );
        files.extend(own.iter().map(|file| inside.join(file)));
        match state_files_named_in(&version.path) {
            Ok(state) => files.extend(state.into_iter().filter(|f| working.join(f).is_file())),
            Err(()) => warnings.push(format!("version {} could not be read", inside.display())),
        }
    }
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

/// Deletes the state files in the Master's and the tracks' folders that are not in `in_use`,
/// that the session `known` (`None` is every one) and that no piece on disk and no version
/// names: a replaced plugin's or a changed state's old file, a deleted track's. A file the
/// session never saw, one another computer wrote, stays. Only a Full or Manual save, where every
/// live slot's file was just written, and a Revert may call it: the Model tier names files it
/// did not write. An unreadable piece or version, or a link met, keeps them all; nothing is read
/// when no state file is left unnamed, and the versions are read one at a time until each
/// candidate is named. A state file is content-named and written again when a save needs it,
/// so only a version's plugin state is at risk, and a version names its files. Returns the count.
pub(crate) fn remove_unused_state(
    dir: &Path,
    in_use: &HashSet<PathBuf>,
    known: Option<&HashSet<PathBuf>>,
) -> usize {
    let mut warnings = LoadWarnings::default();
    let mut candidates: Vec<PathBuf> = pieces::swept_state_files(dir, &mut warnings)
        .into_iter()
        .filter(|file| !in_use.contains(file))
        .filter(|file| known.is_none_or(|known| known.contains(file)))
        .collect();
    if candidates.is_empty() {
        return 0;
    }
    // A link in the song's folders: what the pieces beyond it name is unknown.
    pieces::piece_names(dir, &mut warnings);
    if !warnings.into_list().is_empty() {
        return 0;
    }
    // The pieces on disk may name a file this session's memory does not (another computer's).
    let Ok(on_disk) = state_files_named_in(dir) else {
        return 0;
    };
    candidates.retain(|file| !on_disk.contains(file));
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
/// from `to`, a track added since included (its pieces would load). `lenient` leaves out a file
/// that cannot be read.
fn copy_parts(
    from: &Path,
    to: &Path,
    durability: Durability,
    sweep: bool,
    lenient: bool,
) -> Result<(), String> {
    let io = |e: std::io::Error| e.to_string();
    // What `to` holds before its pieces are overwritten: their manifests name its state files.
    let before = if sweep { piece_files(to) } else { Vec::new() };
    let copied = piece_files(from);
    for file in copied
        .iter()
        .filter(|f| f.as_path() != Path::new(SONG_FILE))
    {
        let bytes = match std::fs::read(from.join(file)) {
            Ok(bytes) => bytes,
            Err(_) if lenient => continue,
            Err(e) => return Err(io(e)),
        };
        let target = to.join(file);
        std::fs::create_dir_all(target.parent().unwrap_or(to)).map_err(io)?;
        write_atomic(&target, &bytes, durability).map_err(io)?;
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
        let stamp = stamp(now + std::time::Duration::from_secs(extra));
        if !root.join(format!("{stamp}-{}", why.suffix())).exists() {
            return Ok(stamp);
        }
    }
    Err("no free version name".to_string())
}

fn stamp(now: SystemTime) -> String {
    let t = crate::platform::stdout::local_time(now);
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        t.year, t.month, t.day, t.hour, t.minute, t.second
    )
}

/// The name a save keeps its Manual version under: its `then` is a Save Version.
pub(crate) fn keep_name(then: Option<&AfterSave>) -> Option<String> {
    match then {
        Some(AfterSave::KeepVersion(name)) => Some(name.clone()),
        _ => None,
    }
}

impl SlimphonicApp {
    /// Copies the folder's current files into a new version and prunes.
    pub(crate) fn write_version(&mut self, why: VersionWhy) -> Result<PathBuf, String> {
        let root = self.writable_song_dir()?.join(VERSIONS_DIR);
        let path = self.write_version_unpruned(why, &free_stamp(&root, why)?)?;
        let save = &mut self.save;
        prune(save.home.dir(), &mut save.autosave.known_state);
        Ok(path)
    }

    /// `write_version` with a given stamp and no pruning.
    pub(crate) fn write_version_unpruned(
        &mut self,
        why: VersionWhy,
        stamp: &str,
    ) -> Result<PathBuf, String> {
        let dir = self.writable_song_dir()?;
        if !is_project_dir(&dir) {
            return Err("nothing is written yet".to_string());
        }
        let target = dir
            .join(VERSIONS_DIR)
            .join(format!("{stamp}-{}", why.suffix()));
        let _ = std::fs::remove_dir_all(&target);
        std::fs::create_dir_all(&target).map_err(|e| e.to_string())?;
        let lenient = why == VersionWhy::SetAside;
        if let Err(e) = copy_parts(&dir, &target, Durability::Unsynced, false, lenient) {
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
    /// A Save Version (`save.keep_next_version`) keeps the Manual version this save wrote.
    pub(crate) fn version_after_write(&mut self, tier: SaveTier) {
        self.save.keep_error = None;
        let (why, keep) = match tier {
            SaveTier::Manual => (VersionWhy::Manual, self.save.keep_next_version.take()),
            _ if self.save.autosave.timed_version_due() => (VersionWhy::Timed, None),
            _ => return,
        };
        let Some(name) = keep else {
            return Self::report_version(self.write_version(why));
        };
        // Pruned after the rename, so the kept one no longer counts as manual.
        let dir = self.save.home.dir().to_path_buf();
        let kept = free_stamp(&dir.join(VERSIONS_DIR), why)
            .and_then(|stamp| self.write_version_unpruned(why, &stamp))
            .and_then(|path| self.keep_version(&path, &name, true));
        prune(&dir, &mut self.save.autosave.known_state);
        self.save.keep_error = kept.err();
    }

    /// The Status line of a save that worked: a failed keep's error alone, else the save's
    /// own sentence with its notes.
    pub(crate) fn post_saved(&mut self, issues: Option<String>, then: Option<&AfterSave>) {
        if let Some(error) = self.save.keep_error.take() {
            return self.status.error(error);
        }
        let lead = keep_name(then).map(|name| format!("Saved version \"{name}\""));
        self.post_save_result(issues, lead.as_deref());
    }

    /// The one keep path: makes the version folder `version` a kept one named `name` (its
    /// `name.txt`, then the folder renamed to `-kept`). Refused, nothing changed, when it names
    /// a recording that still sits in the machine folder's `takes/`, which the 30-day cleanup
    /// removes once the song no longer names it. `copied_now`: the call is the save's own, whose
    /// copies of takes (`plugin_file_copies`) do not count as loose; an old version's do. A kept
    /// folder is renamed onto itself, so this also renames one.
    pub(crate) fn keep_version(
        &self,
        version: &Path,
        name: &str,
        copied_now: bool,
    ) -> Result<PathBuf, String> {
        let song_dir = self.writable_song_dir()?;
        let takes = pieces::machine_folder_or_temp(&song_dir, self.save.project_id).join("takes");
        let loose: Vec<PathBuf> = std::fs::read_dir(takes)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            // Copied into the song by this save: the version names the copy, not the original.
            .filter(|take| !(copied_now && self.plugin_file_copies.contains_key(take)))
            .collect();
        if !without_files_named_in(version, &song_dir, loose.clone())
            .is_ok_and(|rest| rest.len() == loose.len())
        {
            return Err(
                "This version uses a recording that is not in the song's folder. Revert to it, then save a version."
                    .to_string(),
            );
        }
        let when = Version::parse(version.to_path_buf()).map(|v| v.when);
        let kept = version.with_file_name(format!("{}-kept", when.ok_or("not a version")?));
        write_atomic(
            &version.join(NAME_FILE),
            name.as_bytes(),
            Durability::Unsynced,
        )
        .map_err(|e| e.to_string())?;
        std::fs::rename(version, &kept).map_err(|e| e.to_string())?;
        Ok(kept)
    }

    /// File > Save Version…, Ctrl+Alt+S: asks for the name, refused while a take records.
    pub(crate) fn open_save_version_dialog(&mut self) {
        match self.recording_blocks_reason() {
            Some(reason) => self.status.error(reason),
            None => self.dialogs.save_version = Some(String::new()),
        }
    }

    /// The Save Version dialog while `dialogs.save_version` holds its draft: one name field,
    /// Enter saves (an empty name does nothing), Escape closes.
    pub(crate) fn draw_save_version_dialog(&mut self, ctx: &eframe::egui::Context) {
        use eframe::egui;
        let Some(mut name) = self.dialogs.save_version.take() else {
            return;
        };
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            return;
        }
        let mut entered = false;
        crate::ui::widgets::modal_window(ctx, egui::Id::new("save_version"), "Save Version").show(
            ctx,
            |ui| {
                let field = crate::ui::widgets::flat_field(ui, |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut name)
                            .hint_text("Name")
                            .char_limit(NAME_MAX_CHARS),
                    )
                });
                // Read before the focus is asked for again: that would undo the lost focus.
                entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                field.request_focus();
            },
        );
        let trimmed = name.trim().to_string();
        if !entered || trimmed.is_empty() {
            self.dialogs.save_version = Some(name);
        } else if self.save.home.is_unsaved() {
            // The first Save asks where; the SaveAs job keeps the version.
            self.file_save_as();
            self.save.after_save_as = Some(AfterSave::KeepVersion(trimmed));
        } else {
            self.queue_busy_job(BusyJob::Save(AfterSave::KeepVersion(trimmed)));
        }
    }

    /// A version that could not be written never fails the save that triggered it.
    fn report_version(result: Result<PathBuf, String>) {
        if let Err(message) = result {
            eprintln!("[versions] not written: {message}");
        }
    }

    /// The Versions dialog's Revert: refuses a version that cannot be read, else keeps the current
    /// state as a `-beforerevert` version, puts `version`'s pieces and note files over the folder (the state files
    /// they name are already there) and reopens it.
    pub(crate) fn revert_to(&mut self, version: &Version) -> Result<(), String> {
        if let Some(reason) = self.recording_blocks_reason() {
            return Err(reason.to_string());
        }
        // The copy would overwrite what another holds, or what this session could not save.
        if let Some(text) = self.save.locks.any_refusal() {
            return Err(format!("{text}: revert later"));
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
        let stamp = free_stamp(&dir.join(VERSIONS_DIR), VersionWhy::BeforeRevert)?;
        self.write_version_unpruned(VersionWhy::BeforeRevert, &stamp)?;
        // The folder is no longer what the last write left: after a failed copy the next save
        // writes every piece. `live` stays, so a save after a failed copy still tombstones
        // what was deleted; the reopen below learns what the folder holds.
        self.save.autosave.written.clear();
        if let Err(e) = copy_parts(&version.path, &dir, Durability::Synced, true, false) {
            // The tracks of the version that were already copied in are on disk now; the ones
            // this session has loaded are tombstoned by the next save if it lacks them. Clips
            // the load left alone stay out.
            if let Ok(song) = crate::project::read_song(&dir) {
                let live = self.only_loaded_clips(song.live);
                self.save.autosave.live.extend(live);
            }
            return Err(e);
        }
        prune(&dir, &mut self.save.autosave.known_state);
        // The pieces now name the version's state files, which the saves since kept.
        if let Ok(in_use) = state_files_named_in(&dir) {
            remove_unused_state(&dir, &in_use, None);
        }
        self.reopen_keeping_home(dir.clone())?;
        // The reopen learned every hash; the copy wrote every piece.
        let wrote = self.song_pieces().iter().map(|p| p.file()).collect();
        self.record_content(&dir, wrote);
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

    /// File > Versions…: the list is read here and again after a rename or delete, never per
    /// frame.
    pub(crate) fn open_versions_dialog(&mut self) {
        self.dialogs.versions = Some(VersionsDialog::new(self.version_rows()));
    }

    /// The dialog's rows: kept versions first, then the automatic ones, each newest first.
    pub(crate) fn version_rows(&self) -> Vec<VersionRow> {
        let (today, yesterday) = day_stamps(SystemTime::now());
        let (kept, automatic): (Vec<_>, Vec<_>) = self
            .list_versions()
            .into_iter()
            .partition(|v| v.why == VersionWhy::Kept);
        kept.into_iter()
            .chain(automatic)
            .map(|version| VersionRow {
                label: version_name(&version.path).unwrap_or_else(|| version.why.word().into()),
                date: date_text(&version.when, &today, &yesterday),
                kept: version.why == VersionWhy::Kept,
                version,
            })
            .collect()
    }

    /// The Versions dialog while `dialogs.versions` holds it: draws it and applies its action.
    pub(crate) fn run_versions_dialog(&mut self, ctx: &eframe::egui::Context) {
        let Some(mut dialog) = self.dialogs.versions.take() else {
            return;
        };
        match draw_versions_dialog(ctx, &mut dialog) {
            None => {}
            Some(VersionsAction::Close) => return,
            Some(VersionsAction::Revert(i)) => {
                return self.queue_busy_job(BusyJob::Revert(dialog.rows[i].version.clone()));
            }
            Some(VersionsAction::Rename(i, name)) => {
                match self.keep_version(&dialog.rows[i].version.path, &name, false) {
                    Ok(path) => {
                        self.save.mark_package_behind();
                        dialog.reload(self.version_rows(), Some(&path));
                    }
                    Err(error) => self.status.error(error),
                }
            }
            Some(VersionsAction::Delete(i)) => {
                let row = &dialog.rows[i];
                let shown = if row.kept {
                    row.label.clone()
                } else {
                    format!("{} {}", row.label, row.date)
                };
                let kept = row.kept;
                match self.delete_version(&row.version) {
                    Ok(()) => {
                        self.status.info(format!("Deleted version \"{shown}\""));
                        if kept {
                            self.save.mark_package_behind();
                        }
                        dialog.reload(self.version_rows(), None);
                    }
                    Err(error) => self.status.error(error),
                }
            }
        }
        self.dialogs.versions = Some(dialog);
    }

    /// Removes the one version folder, whatever its kind; the song's own files stay.
    fn delete_version(&mut self, version: &Version) -> Result<(), String> {
        self.writable_song_dir()?;
        drop_version(&version.path, &mut self.save.autosave.known_state).map_err(|e| e.to_string())
    }
}

/// `yyyymmdd` of `now` and of the day before, on the local clock.
fn day_stamps(now: SystemTime) -> (String, String) {
    let day = |t| stamp(t)[..8].to_string();
    (
        day(now),
        day(now - std::time::Duration::from_secs(24 * 3600)),
    )
}
