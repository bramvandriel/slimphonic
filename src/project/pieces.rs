//! A song as pieces: the project file cut along who may edit what (the Collaboration plan,
//! section 4). `split` turns a `ProjectFile` into a Song, a Master, a Sound and a Lane per
//! track and a Clip per library clip, plus the per-machine rest; `join` puts them back.
//! Every field of `ProjectFile` and `TrackData` has exactly one home: both functions destructure
//! the structs without `..`, so a new field does not compile until it is placed.
//!
//! A piece file is an `Envelope`: the piece and its manifest, the checksum of each companion
//! file (a plugin state) it names, by name relative to the piece's own folder. A piece's hash is
//! the SHA-256 of its file's bytes, so it changes when the piece or any file it names does.
//! Parsing is untrusted input: one warning per refused piece, never a panic.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::de::{DeserializeOwned, IgnoredAny};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{
    AudioInputData, AutomationInstanceData, AutomationLibraryData, BusHardwareData,
    ControllerLinkData, CountInData, EffectSlotData, FrozenData, GrooveboxData, HeightStateData,
    InstrumentData, KeyData, LoopRangeData, MidiClaimData, MidiInstanceData, MidiLibraryData,
    PortPickData, ProjectFile, RouteEdgeData, SampleInstanceData, SampleLibraryData, SamplesChoice,
    SavedTarget, TempoRowData, TrackData, TrackHeightData, DAW_VERSION,
};
use crate::app_state::{session_marker, Stage};
use crate::load_safety::{plain_project_path, LoadWarnings};

/// The song format's version, in `song.json`. A song of another version is refused.
pub const FORMAT_VERSION: u32 = 1;

/// The piece names inside a song folder.
pub const SONG_FILE: &str = "song.json";
pub const MASTER_FILE: &str = "master/master.json";
/// What an older Slimphonic wrote: its presence without a `song.json` is a refused folder.
pub const OLD_PROJECT_FILE: &str = "project.json";

/// Whether `dir` holds a saved song: the one "is this a project" check.
pub fn is_project_dir(dir: &Path) -> bool {
    dir.join(SONG_FILE).is_file()
}

/// The extension of a project folder (`song.slimphonic/`). A naming rule of Save As and of how
/// names are shown, never a load check: `is_project_dir` accepts a folder with any name.
pub const PROJECT_SUFFIX: &str = ".slimphonic";

/// `name` without the project extension, as many times as the user typed it; a name that is
/// nothing but the extension stays as it is.
fn without_extension(name: &str) -> &str {
    let mut rest = name.trim();
    while let Some(at) = rest.len().checked_sub(PROJECT_SUFFIX.len()) {
        if at == 0 || !rest.is_char_boundary(at) || !rest[at..].eq_ignore_ascii_case(PROJECT_SUFFIX)
        {
            break;
        }
        rest = rest[..at].trim_end();
    }
    rest
}

/// The folder name Save As gives a song called `name`: a safe file name plus the project
/// extension, never doubled when the user typed it.
pub fn project_folder_name(name: &str) -> String {
    // Trailing dots go first: "a.slimphonic." is "a.slimphonic" typed with a stray dot.
    let name = name.trim().trim_end_matches(['.', ' ']);
    format!(
        "{}{PROJECT_SUFFIX}",
        crate::names::file_stem(without_extension(name))
    )
}

/// The name a project folder's own name stands for: without the extension.
pub fn shown_project_name(folder_name: &str) -> &str {
    without_extension(folder_name)
}

/// `shown_project_name` of a folder's path (the whole path when it has no name).
pub fn shown_folder_name(dir: &Path) -> String {
    dir.file_name().map_or_else(
        || dir.display().to_string(),
        |n| shown_project_name(&n.to_string_lossy()).to_string(),
    )
}

/// Why a Save As may not land at `target`: a folder above it is a song (a song nested in a
/// song would be read as part of the outer one) or the app's hidden folder of never-saved songs.
fn inside_another_song(target: &Path) -> Option<String> {
    if crate::settings::unsaved_root().is_some_and(|root| target.starts_with(root)) {
        return Some(
            "This place is the app's hidden folder of unsaved songs — choose another place."
                .to_string(),
        );
    }
    target
        .ancestors()
        .skip(1)
        .find(|d| looks_like_a_song(d))
        .map(|song| {
            format!(
                "This place is inside the project \"{}\" — choose a place outside it.",
                shown_folder_name(song)
            )
        })
}

/// Why Save As may not write the project into `dir`, decided before anything is written: it
/// is inside another song, a file of that name is there, or a folder that is not empty (unless
/// it is this project's own).
pub fn save_as_refusal(dir: &Path, is_current: bool) -> Option<String> {
    if !is_current {
        if let Some(inside) = inside_another_song(dir) {
            return Some(inside);
        }
    }
    let name = dir.file_name().map_or_else(
        || dir.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    if dir.exists() && !dir.is_dir() {
        return Some(format!(
            "A file named \"{name}\" is already there — choose another name."
        ));
    }
    let filled = std::fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_some());
    (!is_current && filled).then(|| {
        format!(
            "A folder named \"{name}\" is already there and is not empty — choose another name."
        )
    })
}

/// The suffix of a package's working folder (`song.slimphonic_20261204.slimphonic-open/`), which
/// sits beside the package file.
pub const WORKING_SUFFIX: &str = ".slimphonic-open";

/// The digits of a working folder's date, `YYYYMMDD`.
const WORKING_DATE_LEN: usize = 8;

/// The working folder of `package` for the day `date` (local clock): beside the package, named
/// by the package's whole file name, so `package_of_working` reads the package back in whatever
/// case its suffix was spelled.
pub fn working_folder_of(package: &Path, date: (i32, u32, u32)) -> PathBuf {
    let name = format!(
        "{}_{:04}{:02}{:02}{WORKING_SUFFIX}",
        package.file_name().unwrap_or_default().to_string_lossy(),
        date.0,
        date.1,
        date.2
    );
    package.with_file_name(name)
}

/// Today's date on the local clock.
pub fn today() -> (i32, u32, u32) {
    crate::platform::stdout::local_time(std::time::SystemTime::now())
        .map_or((1970, 1, 1), |t| (t.year, t.month, t.day))
}

/// The package a working folder (`<package file name>_<8 digits>.slimphonic-open`) belongs to,
/// by its name.
pub fn package_of_working(dir: &Path) -> Option<PathBuf> {
    let name = dir.file_name()?.to_str()?;
    let stem = name.strip_suffix(WORKING_SUFFIX)?;
    let at = stem.len().checked_sub(WORKING_DATE_LEN + 1)?;
    let (name, date) = stem.split_at_checked(at)?;
    let date = date.strip_prefix('_')?;
    (is_package_name(name) && date.bytes().all(|b| b.is_ascii_digit()))
        .then(|| dir.with_file_name(name))
}

/// Whether `name` is a package's file name: some spelling of `*.slimphonic`.
fn is_package_name(name: &str) -> bool {
    name.to_lowercase().ends_with(PROJECT_SUFFIX)
}

/// Why Save As may not make the package `package` with working folder `working`, decided before
/// anything is written: a place inside another song, a folder of the package's name, another package file, or a working
/// folder for that song (of any day) is there. The open song's own package is no refusal.
pub fn save_as_package_refusal(package: &Path, working: &Path, is_current: bool) -> Option<String> {
    if is_current {
        return None;
    }
    if let Some(inside) = inside_another_song(package) {
        return Some(inside);
    }
    let name = package
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    if package.is_dir() {
        return Some(format!(
            "A folder named \"{name}\" is already there — choose another name."
        ));
    }
    if package.exists() {
        return Some(format!(
            "A package named \"{name}\" is already there — choose another name."
        ));
    }
    let taken = working.exists()
        || std::fs::read_dir(package.parent().unwrap_or(Path::new(".")))
            .into_iter()
            .flatten()
            .flatten()
            .any(|entry| package_of_working(&entry.path()).is_some_and(|p| p == package));
    taken.then(|| {
        format!(
            "A working folder for \"{}\" is already there — choose another name.",
            shown_project_name(&name)
        )
    })
}

/// A song, or a folder an older Slimphonic made (which opening answers with its one message):
/// what the Open picker and the Recent list accept.
pub fn looks_like_a_song(dir: &Path) -> bool {
    is_project_dir(dir) || dir.join(OLD_PROJECT_FILE).is_file()
}

/// A regular file named `*.slimphonic`: only how the Open picker, the Recent list and a drop
/// recognise a package. Whether it is one is `project_package::list`'s answer (`open_target`).
pub fn is_package_file(path: &Path) -> bool {
    path.is_file()
        && path
            .file_name()
            .is_some_and(|n| is_package_name(&n.to_string_lossy()))
}

/// What the Open picker, the Recent list and a drop accept: a song folder or a package file.
pub fn is_openable(path: &Path) -> bool {
    looks_like_a_song(path) || is_package_file(path)
}

pub fn sound_file(track_id: u64) -> String {
    format!("tracks/{track_id}/sound.json")
}

pub fn lane_file(track_id: u64) -> String {
    format!("tracks/{track_id}/lane.json")
}

pub fn clip_file(clip_id: u64) -> String {
    format!("clips/{clip_id}.json")
}

/// A MIDI library clip's notes, a Standard MIDI File beside its piece and part of it: rewritten
/// in place when the clip changes.
pub fn clip_notes_file(clip_id: u64) -> String {
    format!("clips/{clip_id}.mid")
}

/// The folder (relative to the song) a track's state files sit in, beside its Sound.
pub fn sound_folder(track_id: u64) -> String {
    format!("tracks/{track_id}")
}

/// The Master's state files sit beside `master.json`.
pub const MASTER_FOLDER: &str = "master";

/// The song-wide settings, the tempo row's placements and the tempo clips.
#[derive(Serialize, Deserialize)]
pub struct Song {
    pub format_version: u32,
    pub project_id: u64,
    pub project_name: String,
    pub tempo_bpm: f32,
    pub time_sig_num: u32,
    pub time_sig_den: u32,
    pub swing: f32,
    pub key: Option<KeyData>,
    pub declick_clip_edges: bool,
    pub samples_choice: SamplesChoice,
    /// The tempo row's placements (its height and whether it is shown are per machine).
    pub tempo_instances: Vec<AutomationInstanceData>,
    /// The automation clips of the tempo domain: they belong to the song, not to a lane.
    pub tempo_clips: Vec<Clip>,
}

/// The Master bus's chain and strip.
#[derive(Serialize, Deserialize)]
pub struct Master {
    pub master_effects: Vec<EffectSlotData>,
    pub master_effects_off: bool,
    pub master_volume: f32,
    pub master_pan: f32,
}

/// What makes a track sound: its kind (fixed at creation), instrument, chains, strip and cables.
#[derive(Serialize, Deserialize)]
pub struct Sound {
    pub id: u64,
    /// A tombstone: the track was deleted. The file stays, an absent one cannot be told
    /// from one that has not arrived (plan section 4).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deleted: bool,
    pub kind: String,
    pub instrument: InstrumentData,
    pub effects: Vec<EffectSlotData>,
    pub effects_off: bool,
    pub midi_effects: Vec<EffectSlotData>,
    pub midi_effects_off: bool,
    pub input_volume: f32,
    pub input_pan: f32,
    pub output_volume: f32,
    pub pan: f32,
    pub muted: bool,
    pub route_targets: Vec<RouteEdgeData>,
    /// Never `Bound`: a device binding is per machine (`TrackMachine::audio_input_bound`).
    pub audio_input: AudioInputData,
    /// Without its port, which is per machine.
    pub hardware: Option<BusHardwareData>,
    pub returns_from: Option<u64>,
    pub groovebox: Option<GrooveboxData>,
}

/// Where a track sits and what it holds on its lane.
#[derive(Serialize, Deserialize)]
pub struct Lane {
    pub id: u64,
    /// A tombstone, as `Sound::deleted`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deleted: bool,
    pub name: String,
    pub color: Option<String>,
    pub parent_id: Option<u64>,
    pub linked_to: Option<u64>,
    /// Tracks sort by this key as a string, ties broken by id; `split` writes
    /// zero-padded numbers, and a key between two neighbours is the caller's to make.
    pub order: String,
    pub midi_instances: Vec<MidiInstanceData>,
    pub sample_instances: Vec<SampleInstanceData>,
    pub automation_targets: Vec<SavedTarget>,
    pub automation_instances: Vec<AutomationInstanceData>,
}

/// One library clip's content.
#[derive(Serialize, Deserialize)]
#[serde(tag = "clip_kind")]
pub enum ClipBody {
    Midi(MidiLibraryData),
    Sample(SampleLibraryData),
    Automation(AutomationLibraryData),
}

/// One library clip: its content and its place in its library (the Clips tab shows the
/// libraries in stored order and ids are random, so the order is saved like a Lane's).
#[derive(Serialize, Deserialize)]
pub struct Clip {
    /// A tombstone, as `Sound::deleted`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deleted: bool,
    /// The same string key as `Lane::order`, from the clip's position in its library.
    pub order: String,
    pub body: ClipBody,
}

impl Clip {
    pub fn id(&self) -> u64 {
        match &self.body {
            ClipBody::Midi(c) => c.id,
            ClipBody::Sample(c) => c.id,
            ClipBody::Automation(c) => c.id,
        }
    }
}

/// What stays on this machine and never travels in the song folder (the side file, B4).
#[derive(Serialize, Deserialize)]
pub struct Machine {
    pub grid_division: u32,
    pub snap_enabled: bool,
    pub count_in: CountInData,
    pub follow: String,
    pub loop_range: Option<LoopRangeData>,
    pub links: Vec<ControllerLinkData>,
    /// The tempo row's own view; `None` while the row is hidden and empty.
    pub tempo_row: Option<TempoRowView>,
    pub tracks: Vec<TrackMachine>,
}

#[derive(Serialize, Deserialize)]
pub struct TempoRowView {
    pub shown: bool,
    pub height: TrackHeightData,
}

/// One track's per-machine fields.
#[derive(Serialize, Deserialize)]
pub struct TrackMachine {
    pub id: u64,
    pub midi_claims: Vec<MidiClaimData>,
    pub height: TrackHeightData,
    pub folded: bool,
    pub height_before_fold: Option<TrackHeightData>,
    pub solo: bool,
    pub latency_base_frames: u32,
    pub latency_trim: f32,
    pub latency_measured_for: Option<u64>,
    pub frozen: Option<FrozenData>,
    pub hardware_port: Option<PortPickData>,
    pub audio_input_bound: Option<AudioInputData>,
}

impl Default for Machine {
    /// A machine that has never opened the song.
    fn default() -> Self {
        Machine {
            grid_division: crate::DEFAULT_GRID_DIVISION,
            snap_enabled: true,
            count_in: CountInData::default(),
            follow: super::default_follow(),
            loop_range: None,
            links: Vec::new(),
            tempo_row: None,
            tracks: Vec::new(),
        }
    }
}

/// The folder this machine keeps for the song in `dir`, outside the song folder: its frozen
/// audio (`frozen/`) and the take that is still recording (`takes/`). Keyed by the project id
/// and by the folder's own path, so a folder copied by hand does not share another copy's. A
/// package's working folder is keyed by its package's path (`package_of_working`): a hand copy of
/// a working folder beside the same package shares that package's machine folder.
/// The one place that builds the key; `None` without a state folder.
pub fn machine_folder(dir: &Path, project_id: u64) -> Option<PathBuf> {
    crate::settings::state_dir().map(|root| machine_folder_in(&root, dir, project_id))
}

/// `machine_folder`, or one under the OS temp folder when there is no state folder: freezing
/// and recording work, and nothing is recovered after a crash.
pub fn machine_folder_or_temp(dir: &Path, project_id: u64) -> PathBuf {
    machine_folder(dir, project_id).unwrap_or_else(|| {
        machine_folder_in(
            &std::env::temp_dir().join("slimphonic-state"),
            dir,
            project_id,
        )
    })
}

/// `dir` with symlinks resolved as far as it exists: the nearest existing ancestor canonicalized,
/// the rest appended, so the path is the same before and after the folder is made.
fn canonical_or_planned(dir: &Path) -> PathBuf {
    let mut rest = Vec::new();
    let mut ancestor = dir;
    loop {
        if let Ok(real) = std::fs::canonicalize(ancestor) {
            return rest.iter().rev().fold(real, |path, part| path.join(part));
        }
        match (ancestor.file_name(), ancestor.parent()) {
            (Some(name), Some(parent)) => {
                rest.push(name);
                ancestor = parent;
            }
            _ => return dir.to_path_buf(),
        }
    }
}

fn machine_folder_in(root: &Path, dir: &Path, project_id: u64) -> PathBuf {
    // A package's working folder is keyed by its package: its own name carries the day.
    let folder =
        canonical_or_planned(&package_of_working(dir).unwrap_or_else(|| dir.to_path_buf()));
    let key = sha256_hex(folder.as_os_str().as_encoded_bytes());
    root.join("projects")
        .join(project_id.to_string())
        .join(&key[..16])
}

/// The file in a machine folder that names the song folder it belongs to, for the 30-day
/// cleanup of its takes (the folder's name is only a hash of that path).
pub(crate) const SONG_RECORD: &str = "song";

/// Where the machine folder of the song in `dir` records which song it is.
pub fn song_record(dir: &Path, project_id: u64) -> Option<PathBuf> {
    machine_folder(dir, project_id).map(|folder| folder.join(SONG_RECORD))
}

/// Whether `path` sits directly in the `takes/` of the machine folder of the song in `dir`.
pub fn is_takes_file_of(path: &Path, dir: &Path, project_id: u64) -> bool {
    path.parent()
        == Some(
            machine_folder_or_temp(dir, project_id)
                .join("takes")
                .as_path(),
        )
}

/// Deletes this machine's folder and side file of the song in `dir` (a project that is gone).
pub fn forget_machine(dir: &Path, project_id: u64) {
    remove_machine_folder(&machine_folder_or_temp(dir, project_id));
}

/// A machine folder and its side file.
fn remove_machine_folder(folder: &Path) {
    let _ = std::fs::remove_file(folder.with_extension("json"));
    let _ = std::fs::remove_dir_all(folder);
}

/// Removes every machine folder (and side file) under `root/projects` that nothing touched for
/// `UNSAVED_KEEP_DAYS` before `now` and that holds no take, and every take in a `takes/` folder
/// not modified for that long unless the song on disk still names it in a clip piece (the song
/// folder gone: all of them; the song unreadable or unknown: none). A song a live session has
/// open is skipped; a waiting session marker (`Stage::Waiting`) as old goes too. Returns how
/// many folder pairs. A symlink, an unreadable entry or any error keeps the pair. An emptied
/// project id folder goes too; anything not shaped like the layout stays.
pub(crate) fn prune_old_machine_folders(root: &Path, now: std::time::SystemTime) -> usize {
    let limit = std::time::Duration::from_secs(crate::settings::UNSAVED_KEEP_DAYS * 86_400);
    let old = |time: std::time::SystemTime| now.duration_since(time).is_ok_and(|age| age > limit);
    let mut open = Vec::new();
    for (path, written, marker) in crate::settings::sessions_dir()
        .map(|sessions| session_marker::read_all(&sessions))
        .unwrap_or_default()
    {
        if marker.is_live() {
            open.push(marker.project_dir);
        } else if marker.stage == Stage::Waiting && old(written) {
            let _ = std::fs::remove_file(path);
        }
    }
    let mut removed = 0;
    for id in std::fs::read_dir(root.join("projects"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let id_path = id.path();
        let is_id = id
            .file_name()
            .to_str()
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        if !is_id || !id.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let mut keys = std::collections::BTreeSet::new();
        for entry in std::fs::read_dir(&id_path).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let name = name.to_str().unwrap_or("");
            let key = name.strip_suffix(".json").unwrap_or(name);
            if key.len() == 16 && key.bytes().all(|b| b.is_ascii_hexdigit()) {
                keys.insert(key.to_string());
            }
        }
        for key in keys {
            let folder = id_path.join(&key);
            let song = std::fs::read_to_string(folder.join(SONG_RECORD)).map(PathBuf::from);
            if song.as_ref().is_ok_and(|song| open.contains(song)) {
                continue;
            }
            let stale = last_used(&folder, &id_path.join(format!("{key}.json"))).is_some_and(old);
            let takes = folder.join("takes");
            if let Ok(song) = &song {
                prune_old_takes(&takes, song, old);
            }
            if stale && !has_entries(&takes) {
                remove_machine_folder(&folder);
                removed += 1;
            }
        }
        // Fails while another machine folder is in it, which is the point.
        let _ = std::fs::remove_dir(&id_path);
    }
    removed
}

/// Deletes the files of `takes` that `old` calls old and the song in `song` does not name.
fn prune_old_takes(takes: &Path, song: &Path, old: impl Fn(std::time::SystemTime) -> bool) {
    let aged: Vec<PathBuf> = std::fs::read_dir(takes)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter(|e| e.metadata().and_then(|m| m.modified()).is_ok_and(&old))
        .map(|e| e.path())
        .collect();
    let unnamed = if song.exists() {
        crate::app_versions::without_files_named_in(song, song, aged).unwrap_or_default()
    } else {
        aged
    };
    for file in unnamed {
        let _ = std::fs::remove_file(file);
    }
}

/// Whether `dir` has any entry, or cannot be told (kept either way).
fn has_entries(dir: &Path) -> bool {
    match std::fs::read_dir(dir) {
        Ok(mut entries) => entries.next().is_some(),
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    }
}

/// The id of the song in `dir`, read from its Song piece alone (`None` when it has none).
pub(crate) fn project_id_of(dir: &Path) -> Option<u64> {
    let mut warnings = LoadWarnings::default();
    let bytes = read_piece(&dir.join(SONG_FILE), &mut warnings)?;
    Some(decode_song(&bytes, &mut warnings)?.piece.project_id)
}

/// The newest modification time of the side file, the folder and everything under it; `None`
/// at a symlink or anything unreadable.
fn last_used(folder: &Path, side_file: &Path) -> Option<std::time::SystemTime> {
    fn newest(path: &Path) -> Option<std::time::SystemTime> {
        let meta = std::fs::symlink_metadata(path).ok()?;
        if meta.file_type().is_symlink() {
            return None;
        }
        let mut latest = meta.modified().ok()?;
        if meta.is_dir() {
            for entry in std::fs::read_dir(path).ok()? {
                latest = latest.max(newest(&entry.ok()?.path())?);
            }
        }
        Some(latest)
    }
    let side = match std::fs::symlink_metadata(side_file) {
        Ok(_) => Some(newest(side_file)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => return None,
    };
    let dir = match std::fs::symlink_metadata(folder) {
        Ok(_) => Some(newest(folder)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => return None,
    };
    side.max(dir)
}

/// This machine's half of the song's pieces: a side file beside its machine folder.
pub fn machine_file(dir: &Path, project_id: u64) -> Option<PathBuf> {
    machine_folder(dir, project_id).map(|folder| folder.with_extension("json"))
}

/// The side file's bytes.
pub fn encode_machine(machine: &Machine) -> Result<Vec<u8>, String> {
    encode(machine, Default::default())
}

/// This machine's half of the song in `dir`: the defaults when there is no side file, and one
/// warning with the defaults when it is damaged.
fn read_machine(dir: &Path, project_id: u64, warnings: &mut LoadWarnings) -> Machine {
    let Some(path) = machine_file(dir, project_id).filter(|path| path.is_file()) else {
        return Machine::default();
    };
    // Opening a song is using it: the prune counts the side file's time.
    if let Ok(file) = std::fs::File::options().write(true).open(&path) {
        let _ = file.set_modified(std::time::SystemTime::now());
    }
    let name = path
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    read_piece(&path, warnings)
        .and_then(|bytes| decode::<Machine>(&name, &bytes, warnings))
        .map_or_else(Machine::default, |envelope| envelope.piece)
}

/// A whole song cut into pieces. A track exists when its Sound and its Lane both do.
pub struct Pieces {
    pub song: Song,
    pub master: Master,
    pub sounds: Vec<Sound>,
    pub lanes: Vec<Lane>,
    pub clips: Vec<Clip>,
    pub machine: Machine,
}

fn order_key(index: usize) -> String {
    format!("{:010}", (index as u64 + 1) * 1024)
}

fn standard_height() -> TrackHeightData {
    TrackHeightData {
        state: HeightStateData::Standard,
        expanded_multiple: None,
    }
}

/// Cuts `file` into pieces; `project_id` goes into the Song. Fails when two tracks or two
/// library clips share an id, because the id names the piece's file.
pub fn split(file: ProjectFile, project_id: u64) -> Result<Pieces, String> {
    let ProjectFile {
        daw_version: _,
        project_name,
        tempo_bpm,
        time_sig_num,
        time_sig_den,
        grid_division,
        snap_enabled,
        declick_clip_edges,
        swing,
        key,
        count_in,
        follow,
        loop_range,
        master_volume,
        master_pan,
        midi_library,
        sample_library,
        automation_library,
        tempo_row,
        master_effects,
        master_effects_off,
        tracks,
        links,
        samples_choice,
    } = file;

    let placed = |index: usize, body: ClipBody| Clip {
        deleted: false,
        order: order_key(index),
        body,
    };
    let mut clips: Vec<Clip> = midi_library
        .into_iter()
        .enumerate()
        .map(|(i, c)| placed(i, ClipBody::Midi(c)))
        .collect();
    clips.extend(
        sample_library
            .into_iter()
            .enumerate()
            .map(|(i, c)| placed(i, ClipBody::Sample(c))),
    );
    let (tempo_clips, knob_clips): (Vec<_>, Vec<_>) = automation_library
        .into_iter()
        .enumerate()
        .map(|(i, c)| placed(i, ClipBody::Automation(c)))
        .partition(
            |c| matches!(&c.body, ClipBody::Automation(a) if a.domain.as_deref() == Some("tempo")),
        );
    clips.extend(knob_clips);
    let mut seen: Vec<u64> = clips.iter().chain(&tempo_clips).map(Clip::id).collect();
    seen.sort_unstable();
    if let Some(pair) = seen.windows(2).find(|p| p[0] == p[1]) {
        return Err(format!("two library clips share the id {}", pair[0]));
    }

    let (tempo_instances, tempo_view) = match tempo_row {
        Some(TempoRowData {
            shown,
            height,
            instances,
        }) => (instances, Some(TempoRowView { shown, height })),
        None => (Vec::new(), None),
    };

    let mut sounds = Vec::new();
    let mut lanes = Vec::new();
    let mut machines = Vec::new();
    for (index, track) in tracks.into_iter().enumerate() {
        let TrackData {
            id,
            parent_id,
            linked_to,
            midi_claims,
            height,
            folded,
            height_before_fold,
            name,
            color,
            input_volume,
            input_pan,
            output_volume,
            pan,
            muted,
            solo,
            kind,
            midi_instances,
            sample_instances,
            automation_targets,
            automation_instances,
            instrument,
            effects,
            effects_off,
            midi_effects,
            midi_effects_off,
            route_targets,
            audio_input,
            mut hardware,
            returns_from,
            latency_base_frames,
            latency_trim,
            latency_measured_for,
            groovebox,
            frozen,
        } = track;
        if machines.iter().any(|m: &TrackMachine| m.id == id) {
            return Err(format!("two tracks share the id {id}"));
        }
        let hardware_port = hardware.as_mut().and_then(|h| h.port.take());
        let (audio_input, audio_input_bound) = match audio_input {
            bound @ AudioInputData::Bound { .. } => (AudioInputData::None, Some(bound)),
            other => (other, None),
        };
        sounds.push(Sound {
            id,
            deleted: false,
            kind,
            instrument,
            effects,
            effects_off,
            midi_effects,
            midi_effects_off,
            input_volume,
            input_pan,
            output_volume,
            pan,
            muted,
            route_targets,
            audio_input,
            hardware,
            returns_from,
            groovebox,
        });
        lanes.push(Lane {
            id,
            deleted: false,
            name,
            color,
            parent_id,
            linked_to,
            order: order_key(index),
            midi_instances,
            sample_instances,
            automation_targets,
            automation_instances,
        });
        machines.push(TrackMachine {
            id,
            midi_claims,
            height,
            folded,
            height_before_fold,
            solo,
            latency_base_frames,
            latency_trim,
            latency_measured_for,
            frozen,
            hardware_port,
            audio_input_bound,
        });
    }

    Ok(Pieces {
        song: Song {
            format_version: FORMAT_VERSION,
            project_id,
            project_name,
            tempo_bpm,
            time_sig_num,
            time_sig_den,
            swing,
            key,
            declick_clip_edges,
            samples_choice,
            tempo_instances,
            tempo_clips,
        },
        master: Master {
            master_effects,
            master_effects_off,
            master_volume,
            master_pan,
        },
        sounds,
        lanes,
        clips,
        machine: Machine {
            grid_division,
            snap_enabled,
            count_in,
            follow,
            loop_range,
            links,
            tempo_row: tempo_view,
            tracks: machines,
        },
    })
}

/// Puts the pieces back together. A tombstoned piece is skipped. Tracks come out in Lane order (key, then id); a Sound or a
/// Lane without its other half makes no track (the half may still be arriving). Each library
/// comes out in its clips' order keys (ties by id). A second Sound, Lane or Clip piece with an
/// id already seen is dropped with one warning (tempo clips in the Song count as Clip pieces).
pub fn join(pieces: Pieces, warnings: &mut LoadWarnings) -> ProjectFile {
    let Pieces {
        song,
        master,
        sounds,
        mut lanes,
        clips,
        machine,
    } = pieces;
    let Song {
        format_version: _,
        project_id: _,
        project_name,
        tempo_bpm,
        time_sig_num,
        time_sig_den,
        swing,
        key,
        declick_clip_edges,
        samples_choice,
        tempo_instances,
        tempo_clips,
    } = song;
    let Master {
        master_effects,
        master_effects_off,
        master_volume,
        master_pan,
    } = master;
    let Machine {
        grid_division,
        snap_enabled,
        count_in,
        follow,
        loop_range,
        links,
        tempo_row: tempo_view,
        tracks: machines,
    } = machine;

    let mut sounds: BTreeMap<u64, Sound> = unique(sounds, |s| s.id, "Sound", warnings)
        .into_iter()
        .map(|s| (s.id, s))
        .collect();
    let mut machines: BTreeMap<u64, TrackMachine> =
        machines.into_iter().map(|m| (m.id, m)).collect();
    let mut lanes = unique(std::mem::take(&mut lanes), |l| l.id, "Lane", warnings);
    lanes.sort_by(|a, b| (&a.order, a.id).cmp(&(&b.order, b.id)));

    let mut tracks = Vec::new();
    for lane in lanes {
        let Some(sound) = sounds.remove(&lane.id) else {
            continue;
        };
        if lane.deleted || sound.deleted {
            continue;
        }
        let Lane {
            id,
            deleted: _,
            name,
            color,
            parent_id,
            linked_to,
            order: _,
            midi_instances,
            sample_instances,
            automation_targets,
            automation_instances,
        } = lane;
        let Sound {
            id: _,
            deleted: _,
            kind,
            instrument,
            effects,
            effects_off,
            midi_effects,
            midi_effects_off,
            input_volume,
            input_pan,
            output_volume,
            pan,
            muted,
            route_targets,
            audio_input,
            mut hardware,
            returns_from,
            groovebox,
        } = sound;
        let TrackMachine {
            id: _,
            midi_claims,
            height,
            folded,
            height_before_fold,
            solo,
            latency_base_frames,
            latency_trim,
            latency_measured_for,
            frozen,
            hardware_port,
            audio_input_bound,
        } = machines.remove(&id).unwrap_or(TrackMachine {
            id,
            midi_claims: Vec::new(),
            height: standard_height(),
            folded: false,
            height_before_fold: None,
            solo: false,
            latency_base_frames: 0,
            latency_trim: 0.0,
            latency_measured_for: None,
            frozen: None,
            hardware_port: None,
            audio_input_bound: None,
        });
        if let Some(h) = hardware.as_mut() {
            h.port = hardware_port;
        }
        tracks.push(TrackData {
            id,
            parent_id,
            linked_to,
            midi_claims,
            height,
            folded,
            height_before_fold,
            name,
            color,
            input_volume,
            input_pan,
            output_volume,
            pan,
            muted,
            solo,
            kind,
            midi_instances,
            sample_instances,
            automation_targets,
            automation_instances,
            instrument,
            effects,
            effects_off,
            midi_effects,
            midi_effects_off,
            route_targets,
            // A rope or Parent in the shared Sound beats this machine's device binding.
            audio_input: match audio_input {
                AudioInputData::None => audio_input_bound.unwrap_or(AudioInputData::None),
                shared => shared,
            },
            hardware,
            returns_from,
            latency_base_frames,
            latency_trim,
            latency_measured_for,
            groovebox,
            frozen,
        });
    }

    let mut midi_library = Vec::new();
    let mut sample_library = Vec::new();
    let mut automation_library = Vec::new();
    let mut clips = unique(
        tempo_clips.into_iter().chain(clips).collect(),
        Clip::id,
        "Clip",
        warnings,
    );
    clips.retain(|c| !c.deleted);
    clips.sort_by(|a, b| (&a.order, a.id()).cmp(&(&b.order, b.id())));
    for Clip { body, .. } in clips {
        match body {
            ClipBody::Midi(c) => midi_library.push(c),
            ClipBody::Sample(c) => sample_library.push(c),
            ClipBody::Automation(c) => automation_library.push(c),
        }
    }

    let tempo_row = match (tempo_view, tempo_instances.is_empty()) {
        (None, true) => None,
        (view, _) => {
            let (shown, height) = view.map_or((false, standard_height()), |v| (v.shown, v.height));
            Some(TempoRowData {
                shown,
                height,
                instances: tempo_instances,
            })
        }
    };

    ProjectFile {
        daw_version: DAW_VERSION.to_string(),
        project_name,
        tempo_bpm,
        time_sig_num,
        time_sig_den,
        grid_division,
        snap_enabled,
        declick_clip_edges,
        swing,
        key,
        count_in,
        follow,
        loop_range,
        master_volume,
        master_pan,
        midi_library,
        sample_library,
        automation_library,
        tempo_row,
        master_effects,
        master_effects_off,
        tracks,
        links,
        samples_choice,
    }
}

/// A piece as a file holds it: the piece and the checksums of the companion files it names.
/// A piece's hash covers exactly these two fields. Provenance (writer, lock generation, save
/// serial; plan section 4) must stay outside the hashed bytes when a later unit adds it, or
/// every write would change the hash.
#[derive(Serialize, Deserialize)]
pub struct Envelope<T> {
    /// File name (relative to the piece's own folder) to lower-case hex SHA-256.
    pub manifest: BTreeMap<String, String>,
    pub piece: T,
}

/// The bytes of a piece file: the same piece and manifest give the same bytes on every run.
pub fn encode<T: Serialize>(
    piece: &T,
    manifest: BTreeMap<String, String>,
) -> Result<Vec<u8>, String> {
    serde_json::to_vec_pretty(&Envelope { manifest, piece }).map_err(|e| e.to_string())
}

/// SHA-256 of `bytes`, lower-case hex: a piece's hash, a state file's name, a sample's suffix.
pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Whether `name` is `<64 hex digits>.<clapstate|vst3state>`: what `write_content_named` makes
/// of a plugin's state, and all a sweep may delete.
pub fn is_state_file_name(name: &str) -> bool {
    let Some((hash, extension)) = name.rsplit_once('.') else {
        return false;
    };
    matches!(extension, "clapstate" | "vst3state")
        && hash.len() == 64
        && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The name `write_content_named` gives `bytes`.
pub fn content_name(bytes: &[u8], extension: &str) -> String {
    format!("{}.{extension}", sha256_hex(bytes))
}

/// Writes `bytes` into `folder` as `<sha256 hex>.<extension>` and returns that name. A file of
/// the name is the same bytes, so it is left alone: a content-named file is written once, and
/// a half-arrived one can never be mistaken for another.
pub fn write_content_named(
    folder: &Path,
    bytes: &[u8],
    extension: &str,
    durability: crate::platform::fs::Durability,
) -> std::io::Result<String> {
    let name = content_name(bytes, extension);
    let path = folder.join(&name);
    if !path.is_file() {
        std::fs::create_dir_all(folder)?;
        crate::platform::fs::write_atomic(&path, bytes, durability)?;
    }
    Ok(name)
}

/// The state files a track's Sound names inside its own folder, name to hash (the name is the
/// hash).
pub fn sound_manifest(sound: &Sound) -> BTreeMap<String, String> {
    let slots = sound.effects.iter().chain(&sound.midi_effects);
    state_manifest(
        &sound_folder(sound.id),
        sound
            .instrument
            .state_path()
            .into_iter()
            .chain(slots.filter_map(|s| s.plugin.state_path.as_deref())),
    )
}

/// The state files the Master's chain names inside `master/`.
pub fn master_manifest(master: &Master) -> BTreeMap<String, String> {
    state_manifest(
        MASTER_FOLDER,
        master
            .master_effects
            .iter()
            .filter_map(|s| s.plugin.state_path.as_deref()),
    )
}

/// The files among `paths` (relative to the song) that sit directly in `folder` and are
/// content-named state files, each with its hash: the name without its extension.
fn state_manifest<'a>(
    folder: &str,
    paths: impl Iterator<Item = &'a str>,
) -> BTreeMap<String, String> {
    paths
        .filter_map(|path| Path::new(path).strip_prefix(folder).ok()?.to_str())
        .filter(|name| is_state_file_name(name))
        .map(|name| {
            let hash = name.split('.').next().unwrap_or_default();
            (name.to_string(), hash.to_string())
        })
        .collect()
}

/// The state files in the Master's and the tracks' folders of `dir`, relative to it and sorted.
/// Only real folders (the Master's, `tracks/<id>`) and regular files count: a link is skipped
/// with a warning, so a sweep never reaches outside the song through one.
pub fn swept_state_files(dir: &Path, warnings: &mut LoadWarnings) -> Vec<PathBuf> {
    let mut folders = vec![PathBuf::from(MASTER_FOLDER)];
    folders.extend(
        entries(&dir.join("tracks"), warnings)
            .into_iter()
            .filter(|name| is_id(name))
            .map(|name| Path::new("tracks").join(name)),
    );
    let mut files = Vec::new();
    for folder in folders {
        for name in entries(&dir.join(&folder), warnings) {
            if is_state_file_name(&name) && is_real(&dir.join(&folder).join(&name), false, warnings)
            {
                files.push(folder.join(name));
            }
        }
    }
    files.sort();
    files
}

/// `swept_state_files` for the tests that look at what a save left.
#[cfg(test)]
pub fn state_files_in(dir: &Path) -> Vec<PathBuf> {
    swept_state_files(dir, &mut LoadWarnings::default())
}

/// The state files (relative to the song) the live Sound and Master pieces name, and the
/// folders of every Sound the session knows, a deleted one included: the folders a sweep may
/// clear. A track the session did not load keeps its folder.
pub fn state_in_use(
    pieces: &Pieces,
) -> (
    std::collections::HashSet<PathBuf>,
    std::collections::HashSet<String>,
) {
    let live = pieces.sounds.iter().filter(|s| !s.deleted);
    let named = std::iter::once((MASTER_FOLDER.to_string(), master_manifest(&pieces.master)))
        .chain(live.map(|s| (sound_folder(s.id), sound_manifest(s))));
    let in_use = named
        .flat_map(|(folder, names)| {
            names
                .into_keys()
                .map(move |name| Path::new(&folder).join(name))
        })
        .collect();
    let folders = std::iter::once(MASTER_FOLDER.to_string())
        .chain(pieces.sounds.iter().map(|s| sound_folder(s.id)))
        .collect();
    (in_use, folders)
}

/// A piece from the bytes of the file `name` (relative to the song folder). Refused with one
/// warning, and `None`, when the name or a manifest entry leaves its folder (`..`, a separator
/// where a plain name belongs), or the bytes are truncated or of the wrong shape.
pub fn decode<T: DeserializeOwned>(
    name: &str,
    bytes: &[u8],
    warnings: &mut LoadWarnings,
) -> Option<Envelope<T>> {
    if plain_project_path(Path::new("."), name).is_none() {
        warnings.push(format!(
            "{name:?}: the name leaves the song folder, not read"
        ));
        return None;
    }
    let envelope: Envelope<T> = match serde_json::from_slice(bytes) {
        Ok(envelope) => envelope,
        Err(e) => {
            warnings.push(format!("{name}: not read, it is damaged ({e})"));
            return None;
        }
    };
    let bad = envelope.manifest.keys().find(|file| {
        let plain = Path::new(file.as_str()).components().count() == 1;
        !plain || plain_project_path(Path::new("."), file).is_none()
    });
    if let Some(file) = bad {
        warnings.push(format!(
            "{name}: not read, it names {file:?}, outside its folder"
        ));
        return None;
    }
    Some(envelope)
}

/// `decode` for a piece that names its own id: refused, with one warning, when the id inside
/// differs from the one in the file's name.
fn decode_with_id<T: DeserializeOwned>(
    name: &str,
    id: u64,
    id_of: impl Fn(&T) -> u64,
    bytes: &[u8],
    warnings: &mut LoadWarnings,
) -> Option<Envelope<T>> {
    let envelope = decode::<T>(name, bytes, warnings)?;
    if id_of(&envelope.piece) != id {
        warnings.push(format!(
            "{name}: not read, it holds the id {}",
            id_of(&envelope.piece)
        ));
        return None;
    }
    Some(envelope)
}

pub fn decode_sound(id: u64, bytes: &[u8], warnings: &mut LoadWarnings) -> Option<Envelope<Sound>> {
    decode_with_id(&sound_file(id), id, |s: &Sound| s.id, bytes, warnings)
}

pub fn decode_lane(id: u64, bytes: &[u8], warnings: &mut LoadWarnings) -> Option<Envelope<Lane>> {
    decode_with_id(&lane_file(id), id, |l: &Lane| l.id, bytes, warnings)
}

pub fn decode_clip(id: u64, bytes: &[u8], warnings: &mut LoadWarnings) -> Option<Envelope<Clip>> {
    decode_with_id(&clip_file(id), id, Clip::id, bytes, warnings)
}

/// The Song from `song.json`'s bytes; a song of another format version is refused.
pub fn decode_song(bytes: &[u8], warnings: &mut LoadWarnings) -> Option<Envelope<Song>> {
    let envelope = decode::<Song>(SONG_FILE, bytes, warnings)?;
    if envelope.piece.format_version != FORMAT_VERSION {
        warnings.push(format!(
            "{SONG_FILE}: format version {} is not the one this Slimphonic reads ({FORMAT_VERSION})",
            envelope.piece.format_version
        ));
        return None;
    }
    Some(envelope)
}

/// `items` without a later one whose id repeats an earlier one's, one warning per drop.
fn unique<T>(
    items: Vec<T>,
    id: impl Fn(&T) -> u64,
    what: &str,
    warnings: &mut LoadWarnings,
) -> Vec<T> {
    let mut seen = std::collections::BTreeSet::new();
    items
        .into_iter()
        .filter(|item| {
            let first = seen.insert(id(item));
            if !first {
                warnings.push(format!(
                    "{what} {}: two pieces, the later one was dropped",
                    id(item)
                ));
            }
            first
        })
        .collect()
}

/// Whether `path` is a regular file (or, with `dir`, a real directory), judged without
/// following a symlink. Missing is a quiet no; anything else that is not one (a symlink, a
/// socket) is skipped with one warning, so a link cannot pull in a file from outside the song.
fn is_real(path: &Path, dir: bool, warnings: &mut LoadWarnings) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    let ok = if dir { meta.is_dir() } else { meta.is_file() };
    if !ok {
        let want = if dir { "a folder" } else { "a file" };
        warnings.push(format!(
            "{}: not {want} of its own, skipped",
            path.display()
        ));
    }
    ok
}

/// The names of `dir`'s entries, sorted; a missing or linked folder has none.
fn entries(dir: &Path, warnings: &mut LoadWarnings) -> Vec<String> {
    if !is_real(dir, true, warnings) {
        return Vec::new();
    }
    let read = match std::fs::read_dir(dir) {
        Ok(read) => read,
        Err(e) => {
            warnings.push(format!("{}: cannot be listed ({e})", dir.display()));
            return Vec::new();
        }
    };
    let mut names: Vec<String> = read
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .collect();
    names.sort();
    names
}

/// The most bytes `song_files` reads of one piece file. A piece is small JSON (a few hundred
/// KB at most); the cap only stops a huge or endless file from filling memory.
pub const MAX_PIECE_BYTES: u64 = 64 * 1024 * 1024;

/// A piece file's bytes, or `None` with one warning when it is over [`MAX_PIECE_BYTES`].
pub fn read_piece(path: &Path, warnings: &mut LoadWarnings) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    let read =
        std::fs::File::open(path).and_then(|f| f.take(MAX_PIECE_BYTES + 1).read_to_end(&mut bytes));
    match read {
        Ok(_) if bytes.len() as u64 > MAX_PIECE_BYTES => {
            warnings.push(format!(
                "{}: over {MAX_PIECE_BYTES} bytes, not read",
                path.display()
            ));
            None
        }
        Ok(_) => Some(bytes),
        Err(e) => {
            warnings.push(format!("{}: cannot be read ({e})", path.display()));
            None
        }
    }
}

/// A decimal id as `split` names folders and files (no sign, no leading zeros).
fn is_id(name: &str) -> bool {
    name.parse::<u64>().is_ok_and(|id| id.to_string() == name)
}

/// One piece file of a song, by what it holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PieceName {
    Song,
    Master,
    Sound(u64),
    Lane(u64),
    Clip(u64),
}

impl PieceName {
    /// The file's name relative to the song folder.
    pub fn file(self) -> String {
        match self {
            PieceName::Song => SONG_FILE.to_string(),
            PieceName::Master => MASTER_FILE.to_string(),
            PieceName::Sound(id) => sound_file(id),
            PieceName::Lane(id) => lane_file(id),
            PieceName::Clip(id) => clip_file(id),
        }
    }
}

/// The piece files present in `dir`, sorted by name, found by listing its folders (an id comes
/// from a folder or file name, a name that is no id is not a piece). A file or folder that is
/// a link, or not what it should be, is skipped with one warning; the one walk of a song's
/// folders, for load, Save's tombstones and `song_files`.
pub fn piece_names(dir: &Path, warnings: &mut LoadWarnings) -> Vec<PieceName> {
    let mut names = vec![PieceName::Song, PieceName::Master];
    for track in entries(&dir.join("tracks"), warnings) {
        if let Some(id) = track.parse().ok().filter(|_| is_id(&track)) {
            names.push(PieceName::Sound(id));
            names.push(PieceName::Lane(id));
        }
    }
    for name in entries(&dir.join("clips"), warnings) {
        if let Some(id) = name.strip_suffix(".json").filter(|n| is_id(n)) {
            names.push(PieceName::Clip(id.parse().unwrap_or_default()));
        }
    }
    names.retain(|name| {
        let path = dir.join(name.file());
        let folder = path.parent().unwrap_or(dir);
        let linked = folder != dir && std::fs::symlink_metadata(folder).is_ok_and(|m| !m.is_dir());
        if linked {
            warnings.push(format!(
                "{}: not a folder of its own, skipped",
                folder.display()
            ));
            return false;
        }
        is_real(&path, false, warnings)
    });
    names
}

/// When the song in `dir` was last written: the newest modified time of its piece files, or
/// the package file's own time when `dir` is a package.
pub fn last_saved(dir: &Path) -> Option<std::time::SystemTime> {
    if dir.is_file() {
        return std::fs::metadata(dir).ok()?.modified().ok();
    }
    piece_names(dir, &mut LoadWarnings::default())
        .into_iter()
        .filter_map(|name| {
            std::fs::metadata(dir.join(name.file()))
                .ok()?
                .modified()
                .ok()
        })
        .max()
}

/// Every file of the song in `dir`, relative to it and sorted: the pieces, the companion files
/// their manifests name that exist, and the write-once files in `samples/`. Locks, people,
/// versions and anything else are not the song's. The package, versions, Clean Up and
/// Save As all ask this one list.
pub fn song_files(dir: &Path, warnings: &mut LoadWarnings) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for name in piece_names(dir, warnings) {
        let piece = name.file();
        if let Some(bytes) = read_piece(&dir.join(&piece), warnings) {
            if let Some(envelope) = decode::<IgnoredAny>(&piece, &bytes, warnings) {
                for file in envelope.manifest.keys() {
                    let companion = Path::new(&piece).with_file_name(file);
                    if is_real(&dir.join(&companion), false, warnings) {
                        files.push(companion);
                    }
                }
            }
        }
        files.push(PathBuf::from(piece));
    }
    for name in entries(&dir.join("samples"), warnings) {
        let sample = Path::new("samples").join(name);
        if is_real(&dir.join(&sample), false, warnings) {
            files.push(sample);
        }
    }
    files.sort();
    files.dedup();
    files
}

/// The files the manifests of the live pieces in `dir` name that are not there (relative to
/// `dir`): a state or note file that went missing, which a version or a copy would lack.
pub fn missing_companions(dir: &Path) -> Vec<PathBuf> {
    let mut warnings = LoadWarnings::default();
    let mut missing = Vec::new();
    for name in piece_names(dir, &mut warnings) {
        let piece = name.file();
        let Some(bytes) = read_piece(&dir.join(&piece), &mut warnings) else {
            continue;
        };
        if is_tombstone(&bytes) {
            continue;
        }
        if let Some(envelope) = decode::<IgnoredAny>(&piece, &bytes, &mut warnings) {
            for file in envelope.manifest.keys() {
                let companion = Path::new(&piece).with_file_name(file);
                if std::fs::symlink_metadata(dir.join(&companion)).is_err() {
                    missing.push(companion);
                }
            }
        }
    }
    missing.sort();
    missing
}

/// The ids of the tracks whose Sound or Lane piece is a tombstone: a cable naming one is
/// "removed", not "waiting".
pub fn removed_tracks(pieces: &Pieces) -> Vec<u64> {
    let mut ids: Vec<u64> = (pieces.sounds.iter().filter(|s| s.deleted).map(|s| s.id))
        .chain(pieces.lanes.iter().filter(|l| l.deleted).map(|l| l.id))
        .collect();
    ids.sort_unstable();
    ids.dedup();
    ids
}

/// The clips whose Clip piece is a tombstone: a placement naming one is "removed", not "waiting".
pub fn removed_clips(pieces: &Pieces) -> Vec<(crate::ClipKind, u64)> {
    let kind = |clip: &Clip| match clip.body {
        ClipBody::Midi(_) => crate::ClipKind::Midi,
        ClipBody::Sample(_) => crate::ClipKind::Sample,
        ClipBody::Automation(_) => crate::ClipKind::Automation,
    };
    (pieces.clips.iter().chain(&pieces.song.tempo_clips))
        .filter(|c| c.deleted)
        .map(|c| (kind(c), c.id()))
        .collect()
}

/// The Sound, Lane and Clip pieces that make up the song as it stands: a track counts when
/// both its halves are there and neither is a tombstone. A save tombstones the ones that
/// leave this set, so a piece that never joined (damaged, still arriving) is never touched.
pub fn live_pieces(pieces: &Pieces) -> std::collections::HashSet<PieceName> {
    let lanes: std::collections::HashSet<u64> = pieces
        .lanes
        .iter()
        .filter(|l| !l.deleted)
        .map(|l| l.id)
        .collect();
    let mut live = std::collections::HashSet::new();
    for sound in pieces
        .sounds
        .iter()
        .filter(|s| !s.deleted && lanes.contains(&s.id))
    {
        live.insert(PieceName::Sound(sound.id));
        live.insert(PieceName::Lane(sound.id));
    }
    live.extend(
        pieces
            .clips
            .iter()
            .filter(|c| !c.deleted)
            .map(|c| PieceName::Clip(c.id())),
    );
    live
}

/// Whether a piece file's bytes are a tombstone.
pub fn is_tombstone(bytes: &[u8]) -> bool {
    serde_json::from_slice::<Envelope<serde_json::Value>>(bytes)
        .is_ok_and(|e| e.piece.get("deleted").and_then(|d| d.as_bool()) == Some(true))
}

/// The pieces of the song in `dir`. Refused (`Err`) without a readable Song or Master, or in
/// a folder an older Slimphonic made; any other damaged piece is skipped with one warning, and
/// a missing or damaged side file (`machine_file`) gives this machine's defaults.
pub fn read_pieces(dir: &Path, warnings: &mut LoadWarnings) -> Result<Pieces, String> {
    if !is_project_dir(dir) {
        return Err(if dir.join(OLD_PROJECT_FILE).is_file() {
            "made by an older Slimphonic: this version cannot read it".to_string()
        } else {
            format!(
                "{SONG_FILE} can't be read: no such file in {}",
                dir.display()
            )
        });
    }
    let (mut song, mut master) = (None, None);
    let (mut sounds, mut lanes, mut clips) = (Vec::new(), Vec::new(), Vec::new());
    for name in piece_names(dir, warnings) {
        let file = name.file();
        let Some(bytes) = read_piece(&dir.join(&file), warnings) else {
            continue;
        };
        match name {
            PieceName::Song => song = decode_song(&bytes, warnings),
            PieceName::Master => master = decode::<Master>(&file, &bytes, warnings),
            PieceName::Sound(id) => sounds.extend(decode_sound(id, &bytes, warnings)),
            PieceName::Lane(id) => lanes.extend(decode_lane(id, &bytes, warnings)),
            PieceName::Clip(id) => clips.extend(decode_clip(id, &bytes, warnings)),
        }
    }
    for clip in clips.iter().filter(|c| !c.piece.deleted) {
        let file = clip_file(clip.piece.id());
        for (name, hash) in &clip.manifest {
            let companion = Path::new(&file).with_file_name(name);
            let found = std::fs::read(dir.join(&companion)).map(|bytes| sha256_hex(&bytes));
            if found.is_ok_and(|found| found != *hash) {
                warnings.push(format!(
                    "{}: differs from what {file} recorded, the save that wrote it was interrupted",
                    companion.display()
                ));
            }
        }
    }
    let mut refused = |file: &str| {
        std::mem::take(warnings)
            .into_status_message(&format!("{file} cannot be read"))
            .unwrap_or_else(|| format!("{file} is missing"))
    };
    let song = song.ok_or_else(|| refused(SONG_FILE))?;
    let master = master.ok_or_else(|| refused(MASTER_FILE))?;
    let machine = read_machine(dir, song.piece.project_id, warnings);
    Ok(Pieces {
        song: song.piece,
        master: master.piece,
        sounds: sounds.into_iter().map(|e| e.piece).collect(),
        lanes: lanes.into_iter().map(|e| e.piece).collect(),
        clips: clips.into_iter().map(|e| e.piece).collect(),
        machine,
    })
}

/// Every piece file of `pieces` as (name, bytes), the Song last: a save that stops half-way
/// leaves the old Song, which still loads. A Sound's and the Master's manifests name their
/// state files; a MIDI clip's names its notes file, whose hash `notes` has by clip id.
pub fn encode_all(
    pieces: &Pieces,
    notes: &std::collections::HashMap<u64, String>,
) -> Result<Vec<(String, Vec<u8>)>, String> {
    let mut files = Vec::new();
    for clip in &pieces.clips {
        let manifest = notes
            .get(&clip.id())
            .map(|hash| {
                let file = clip_notes_file(clip.id());
                (file.trim_start_matches("clips/").to_string(), hash.clone())
            })
            .into_iter()
            .collect();
        files.push((clip_file(clip.id()), encode(clip, manifest)?));
    }
    for sound in &pieces.sounds {
        files.push((sound_file(sound.id), encode(sound, sound_manifest(sound))?));
    }
    for lane in &pieces.lanes {
        files.push((lane_file(lane.id), encode(lane, BTreeMap::new())?));
    }
    files.push((
        MASTER_FILE.to_string(),
        encode(&pieces.master, master_manifest(&pieces.master))?,
    ));
    files.push((
        SONG_FILE.to_string(),
        encode(&pieces.song, BTreeMap::new())?,
    ));
    Ok(files)
}

/// A piece file's bytes as a tombstone (`"deleted": true`, the rest kept), or `None` when it
/// already is one or is not a piece.
pub fn tombstone(bytes: &[u8]) -> Option<Vec<u8>> {
    let Envelope {
        manifest,
        mut piece,
    } = serde_json::from_slice::<Envelope<serde_json::Value>>(bytes).ok()?;
    let fields = piece.as_object_mut()?;
    if fields.get("deleted").and_then(|d| d.as_bool()) == Some(true) {
        return None;
    }
    fields.insert("deleted".to_string(), true.into());
    encode(&piece, manifest).ok()
}
