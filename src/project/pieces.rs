//! A song as pieces: the project file cut along who may edit what (the Collaboration plan,
//! section 4). Save builds a Song, a Master, a Sound and a Lane per
//! track and a Clip per library clip, plus the per-machine rest. The load applies them as they are:
//! `tracks`, `libraries` and `tempo_row` do what reading adds to copying (pairing, order, merges).
//!
//! A piece file is an `Envelope`: the piece and its manifest, the checksum of each companion
//! file (a plugin state) it names, by name relative to the piece's own folder. A piece's hash is
//! the SHA-256 of its file's bytes, so it changes when the piece or any file it names does.
//! Parsing is untrusted input: one warning per refused piece, never a panic.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use serde::de::{DeserializeOwned, IgnoredAny};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{
    AudioInputData, AutomationInstanceData, AutomationLibraryData, BusHardwareData,
    ControllerLinkData, CountInData, EffectSlotData, FrozenData, GrooveboxData, HeightStateData,
    InstrumentData, KeyData, LoopRangeData, MidiClaimData, MidiInstanceData, MidiLibraryData,
    PortPickData, RouteEdgeData, SampleInstanceData, SampleLibraryData, SamplesChoice, SavedTarget,
    SectionData, TempoRowData, TrackHeightData,
};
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
    let t = crate::platform::stdout::local_time(std::time::SystemTime::now());
    (t.year, t.month, t.day)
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
    /// The SoundFonts (by fingerprint) a Collect copies although they are over the limit.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub collect_anyway: BTreeSet<String>,
    /// The tempo row's placements (its height and whether it is shown are per machine).
    pub tempo_instances: Vec<AutomationInstanceData>,
    /// The automation clips of the tempo domain: they belong to the song, not to a lane.
    pub tempo_clips: Vec<Clip>,
    /// The named sections of the song.
    #[serde(default)]
    pub sections: Vec<SectionData>,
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
    /// The track's id, unique in the project: every cross-reference (routes, automation
    /// targets, sidechain sources, the hierarchy) names a track by it, never by position.
    pub id: u64,
    /// A tombstone: the track was deleted. The file stays, an absent one cannot be told
    /// from one that has not arrived (plan section 4).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deleted: bool,
    /// The kind's project string (`TrackKind::from_project_str`): `"instrument"`, `"bus"` ...
    pub kind: String,
    pub instrument: InstrumentData,
    /// This track's own audio effects chain, in processing order.
    pub effects: Vec<EffectSlotData>,
    /// The whole chain switched off.
    pub effects_off: bool,
    /// Its MIDI effects chain, in processing order.
    pub midi_effects: Vec<EffectSlotData>,
    /// The MIDI effects chain switched off.
    pub midi_effects_off: bool,
    /// Input gain (0..`VOLUME_MAX`) and Input pan (0..100, 50 = center).
    pub input_volume: f32,
    pub input_pan: f32,
    pub output_volume: f32,
    pub pan: f32,
    pub muted: bool,
    /// Every destination this track's output goes to.
    pub route_targets: Vec<RouteEdgeData>,
    /// Never `Bound`: a device binding is per machine (`TrackMachine::audio_input_bound`).
    pub audio_input: AudioInputData,
    /// A Bus standing for hardware (`Track::hardware`); only ever on a `"bus"`. Saved without
    /// its port, which is per machine.
    pub hardware: Option<BusHardwareData>,
    /// An Input Bus: the id of the Output Bus roped into it (`Track::returns_from`).
    pub returns_from: Option<u64>,
    /// The Groovebox's pattern, on a track playing the Groovebox only.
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
    /// The user's "Change color" pick as `#rrggbb`; `null` means the colour comes from the name.
    pub color: Option<String>,
    /// The track holding this one (`Track::parent_id`); `null` at the top level.
    pub parent_id: Option<u64>,
    /// `Some(parent)` for a Linked Automation Track (`Track::linked_to`).
    pub linked_to: Option<u64>,
    /// Tracks sort by this key as a string, ties broken by id; `order_key` writes
    /// zero-padded numbers, and a key between two neighbours is the caller's to make.
    pub order: String,
    /// Placements of library MIDI clips on this lane.
    pub midi_instances: Vec<MidiInstanceData>,
    /// Samples placed on this lane: only ever non-empty for a track that plays sample clips.
    pub sample_instances: Vec<SampleInstanceData>,
    /// The parameters this lane drives, resolving or waiting: only ever non-empty for an
    /// `"automation"` track.
    pub automation_targets: Vec<SavedTarget>,
    /// Only non-empty for an `"automation"` track.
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
    /// The MIDI device halves this track claims (`Track::midi_claims`).
    pub midi_claims: Vec<MidiClaimData>,
    /// How tall the track is drawn (`Track::height`).
    pub height: TrackHeightData,
    /// Groups only: folded (`Track::folded`).
    pub folded: bool,
    /// A folded Group's member: the height it returns to on unfold.
    pub height_before_fold: Option<TrackHeightData>,
    /// User-set Solo; the resulting `daw_muted` is recomputed after load.
    pub solo: bool,
    /// The pair's latency in frames, its trim (-1..=1) and the Output Bus it was measured for.
    pub latency_base_frames: u32,
    pub latency_trim: f32,
    pub latency_measured_for: Option<u64>,
    /// Present while the track plays a rendered file (`Track::frozen`).
    pub frozen: Option<FrozenData>,
    /// The Bus's port (`Sound::hardware` is saved without it).
    pub hardware_port: Option<PortPickData>,
    /// The device a Recording track is bound to (`Sound::audio_input` is never `Bound`).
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
        if let Ok(real) = crate::platform::fs::canonicalize(ancestor) {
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
/// folder gone, its parent still there: all of them; the song unreadable or unknown: none). A
/// song in `open` (the folders live sessions have open) is skipped. Returns how many folder
/// pairs. A symlink, an unreadable entry or any error keeps the pair. An emptied project id
/// folder goes too; anything not shaped like the layout stays.
pub(crate) fn prune_old_machine_folders(
    root: &Path,
    now: std::time::SystemTime,
    open: &[PathBuf],
) -> usize {
    let limit = std::time::Duration::from_secs(crate::settings::UNSAVED_KEEP_DAYS * 86_400);
    let old = |time: std::time::SystemTime| now.duration_since(time).is_ok_and(|age| age > limit);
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
        let removed_before = removed;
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
        // Only after emptying it ourselves: another instance may have just created this folder
        // and not filled it yet. Fails while another machine folder is in it, which is the point.
        if removed > removed_before {
            let _ = std::fs::remove_dir(&id_path);
        }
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
    // A song on a drive that is not mounted looks gone: only a folder whose parent is there is.
    if aged.is_empty() || (!song.exists() && !song.parent().is_some_and(Path::exists)) {
        return;
    }
    // A version younger than the limit can be reverted to: the takes it names stay, whatever
    // their own age (an older version's are the 30-day rule's like any other).
    let young = |v: &crate::app_versions::Version| {
        v.path
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|t| !old(t))
    };
    let unnamed = if song.exists() {
        crate::app_versions::without_files_named_in(song, song, aged)
            .ok()
            .and_then(|rest| {
                crate::app_versions::without_files_versions_name(song, rest, young).ok()
            })
            .unwrap_or_default()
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
    /// The `Hash` of each piece file and `.mid` a read found, by path relative to the
    /// song: what a first save may skip. Tombstones are in it, a deleted clip's `.mid` is not.
    pub read: HashMap<PathBuf, Hash>,
}

/// The first 16 bytes of the SHA-256 of a file: what a save compares a file's bytes by
/// (`WrittenFiles`) and what the lock files name as a piece's content, as 32 hex digits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hash(u128);

impl Hash {
    /// The hash of a file that could not be read: no file has it.
    pub const UNREADABLE: Hash = Hash(0);

    pub fn of(bytes: &[u8]) -> Self {
        let mut first = [0; 16];
        first.copy_from_slice(&Sha256::digest(bytes)[..16]);
        Self(u128::from_be_bytes(first))
    }
}

impl Serialize for Hash {
    fn serialize<S: serde::Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.serialize_str(&format!("{:032x}", self.0))
    }
}

impl<'de> Deserialize<'de> for Hash {
    fn deserialize<D: serde::Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        let text = String::deserialize(from)?;
        let hex = text.len() == 32 && text.bytes().all(|b| b.is_ascii_hexdigit());
        (hex.then(|| u128::from_str_radix(&text, 16).ok()).flatten())
            .map(Self)
            .ok_or_else(|| serde::de::Error::custom("not 32 hex digits"))
    }
}

/// The `order` keys a song's files hold, by track and clip id.
pub(crate) fn order_of(pieces: &Pieces) -> HashMap<u64, String> {
    let lanes = pieces.lanes.iter().map(|l| (l.id, l.order.clone()));
    let clips = pieces.clips.iter().chain(&pieces.song.tempo_clips);
    lanes
        .chain(clips.map(|c| (c.id(), c.order.clone())))
        .collect()
}

/// The key of each of `ids`, which are in today's order, for the file that holds them. `old` is
/// what the files hold (a key that is not ten digits counts as absent). The longest run of ids
/// whose old keys already ascend keeps them; every other id gets a key between its kept
/// neighbours. When no room is left, every id is renumbered.
pub(crate) fn order_keys(ids: &[u64], old: &HashMap<u64, String>) -> HashMap<u64, String> {
    let held: Vec<Option<u64>> = ids
        .iter()
        .map(|id| {
            let key = old.get(id).filter(|k| k.len() == 10);
            key.filter(|k| k.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|k| k.parse().ok())
        })
        .collect();
    // `best[i]`: the longest ascending run of held keys that ends at `i`; the first one wins.
    let (mut best, mut prev) = (vec![0usize; ids.len()], vec![None; ids.len()]);
    for i in (0..ids.len()).filter(|&i| held[i].is_some()) {
        best[i] = 1;
        for j in (0..i).filter(|&j| held[j] < held[i] && held[j].is_some()) {
            if best[j] + 1 > best[i] {
                (best[i], prev[i]) = (best[j] + 1, Some(j));
            }
        }
    }
    let mut kept = vec![None; ids.len()];
    let mut at = best
        .iter()
        .max()
        .and_then(|m| best.iter().position(|b| b == m));
    while let Some(i) = at.filter(|&i| best[i] > 0) {
        kept[i] = held[i];
        at = prev[i];
    }
    let mut out = vec![0u64; ids.len()];
    let (mut lo, mut i) = (0, 0);
    while i < ids.len() {
        if let Some(key) = kept[i] {
            (out[i], lo) = (key, key);
            i += 1;
            continue;
        }
        let end = (i..ids.len())
            .find(|&j| kept[j].is_some())
            .unwrap_or(ids.len());
        let run = (end - i) as u64;
        for j in 1..=run {
            out[i + j as usize - 1] = match kept.get(end).copied().flatten() {
                Some(hi) => lo + (hi - lo) * j / (run + 1),
                None => lo + 1024 * j,
            };
        }
        i = end;
    }
    let ascends =
        out.windows(2).all(|w| w[0] < w[1]) && out.last().is_none_or(|&last| last <= 9_999_999_999);
    if !ascends {
        out = (1..=ids.len() as u64).map(|n| n * 1024).collect();
    }
    ids.iter()
        .zip(out)
        .map(|(&id, key)| (id, format!("{key:010}")))
        .collect()
}

fn standard_height() -> TrackHeightData {
    TrackHeightData {
        state: HeightStateData::Standard,
        expanded_multiple: None,
    }
}

/// The first value that repeats in `ids`, if any.
fn first_repeat(mut ids: Vec<u64>) -> Option<u64> {
    ids.sort_unstable();
    ids.windows(2).find(|p| p[0] == p[1]).map(|p| p[0])
}

/// Fails when two tracks or two library clips (the Song's tempo clips included) share an id,
/// because the id names the piece's file.
pub(crate) fn check_unique_ids(pieces: &Pieces) -> Result<(), String> {
    let clips = pieces.clips.iter().chain(&pieces.song.tempo_clips);
    if let Some(id) = first_repeat(clips.map(Clip::id).collect()) {
        return Err(format!("two library clips share the id {id}"));
    }
    match first_repeat(pieces.sounds.iter().map(|s| s.id).collect()) {
        Some(id) => Err(format!("two tracks share the id {id}")),
        None => Ok(()),
    }
}

/// One track as the load applies it: its three pieces, where a field of two pieces describes one
/// thing already merged by `tracks`. The machine's `hardware_port` is back in
/// `sound.hardware`, and a shared `sound.audio_input` beats the machine's bound device, which
/// otherwise fills it in; both machine fields are `None` here.
#[derive(Serialize)]
pub struct TrackPieces {
    pub sound: Sound,
    pub lane: Lane,
    pub machine: TrackMachine,
}

/// The tracks of a song's pieces. A tombstoned piece is skipped. Tracks come out in Lane order
/// (key, then id); a Sound or a Lane without its other half makes no track (the half may still
/// be arriving). A second Sound or Lane piece with an id already seen is dropped with one
/// warning. A track the machine has no record of gets the defaults.
pub fn tracks(
    sounds: Vec<Sound>,
    lanes: Vec<Lane>,
    machines: Vec<TrackMachine>,
    warnings: &mut LoadWarnings,
) -> Vec<TrackPieces> {
    let mut sounds: BTreeMap<u64, Sound> = unique(sounds, |s| s.id, "Sound", warnings)
        .into_iter()
        .map(|s| (s.id, s))
        .collect();
    let mut machines: BTreeMap<u64, TrackMachine> =
        machines.into_iter().map(|m| (m.id, m)).collect();
    let mut lanes = unique(lanes, |l| l.id, "Lane", warnings);
    lanes.sort_by(|a, b| (&a.order, a.id).cmp(&(&b.order, b.id)));
    let mut tracks = Vec::new();
    for lane in lanes {
        let Some(mut sound) = sounds.remove(&lane.id) else {
            continue;
        };
        if lane.deleted || sound.deleted {
            continue;
        }
        let id = lane.id;
        let mut machine = machines.remove(&id).unwrap_or(TrackMachine {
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
        let port = machine.hardware_port.take();
        if let Some(hardware) = sound.hardware.as_mut() {
            hardware.port = port;
        }
        let bound = machine.audio_input_bound.take();
        if matches!(sound.audio_input, AudioInputData::None) {
            sound.audio_input = bound.unwrap_or(AudioInputData::None);
        }
        tracks.push(TrackPieces {
            sound,
            lane,
            machine,
        });
    }
    tracks
}

/// The three libraries, each in its clips' order keys (ties by id). A tombstoned clip is skipped;
/// a second Clip piece with an id already seen is dropped with one warning (the Song's tempo
/// clips count as Clip pieces and join the automation library in their order).
pub fn libraries(
    tempo_clips: Vec<Clip>,
    clips: Vec<Clip>,
    warnings: &mut LoadWarnings,
) -> (
    Vec<MidiLibraryData>,
    Vec<SampleLibraryData>,
    Vec<AutomationLibraryData>,
) {
    let (mut midi, mut sample, mut automation) = (Vec::new(), Vec::new(), Vec::new());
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
            ClipBody::Midi(c) => midi.push(c),
            ClipBody::Sample(c) => sample.push(c),
            ClipBody::Automation(c) => automation.push(c),
        }
    }
    (midi, sample, automation)
}

/// The tempo row from this machine's view of it and the Song's placements; `None` while it is
/// hidden and empty. A row without a view is hidden at the standard height.
pub fn tempo_row(
    view: Option<TempoRowView>,
    instances: Vec<AutomationInstanceData>,
) -> Option<TempoRowData> {
    if view.is_none() && instances.is_empty() {
        return None;
    }
    let (shown, height) = view.map_or((false, standard_height()), |v| (v.shown, v.height));
    Some(TempoRowData {
        shown,
        height,
        instances,
    })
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

/// The state files (relative to the song) the live Sound and Master pieces name.
pub fn state_in_use(pieces: &Pieces) -> std::collections::HashSet<PathBuf> {
    let live = pieces.sounds.iter().filter(|s| !s.deleted);
    let named = std::iter::once((MASTER_FOLDER.to_string(), master_manifest(&pieces.master)))
        .chain(live.map(|s| (sound_folder(s.id), sound_manifest(s))));
    named
        .flat_map(|(folder, names)| {
            names
                .into_keys()
                .map(move |name| Path::new(&folder).join(name))
        })
        .collect()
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
    let mut names = Vec::new();
    for entry in read.flatten() {
        match entry.file_name().into_string() {
            Ok(name) => names.push(name),
            Err(name) => warnings.push(format!("{}: not a readable name, skipped", name.display())),
        }
    }
    names.sort();
    names
}

/// The most bytes `song_files` reads of one piece file. A piece is small JSON (a few hundred
/// KB at most); the cap only stops a huge or endless file from filling memory.
pub const MAX_PIECE_BYTES: u64 = 64 * 1024 * 1024;

/// A piece file's bytes, or `None` with one warning when it is over [`MAX_PIECE_BYTES`].
pub fn read_piece(path: &Path, warnings: &mut LoadWarnings) -> Option<Vec<u8>> {
    read_limited(path, MAX_PIECE_BYTES, warnings)
}

/// `read_piece` with its own limit: a piece's companion may be a plugin state, far bigger.
fn read_limited(path: &Path, limit: u64, warnings: &mut LoadWarnings) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    let read = std::fs::File::open(path).and_then(|f| f.take(limit + 1).read_to_end(&mut bytes));
    match read {
        Ok(_) if bytes.len() as u64 > limit => {
            warnings.push(format!("{}: over {limit} bytes, not read", path.display()));
            None
        }
        Ok(_) => Some(bytes),
        Err(e) => {
            warnings.push(format!("{}: cannot be read ({e})", path.display()));
            None
        }
    }
}

/// A decimal id as Save names folders and files (no sign, no leading zeros).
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

    /// What the piece is called in the middle of a sentence when no track or clip carries it
    /// (the song, the Master, a deleted one).
    pub fn nameless(self) -> &'static str {
        match self {
            PieceName::Song => "the song",
            PieceName::Master => "the Master",
            PieceName::Lane(_) | PieceName::Sound(_) => "a deleted track",
            PieceName::Clip(_) => "a deleted clip",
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

/// What `samples/` of the song in `dir` holds, each entry relative to `dir` with its files: a
/// file by itself, or a folder with everything in it, be it a SoundFont's (`<name>-<hash>`) or
/// one the user made in the Samples tab. Links are not followed; hidden folders (`.cleaned`) are not the song's.
pub fn sample_entries(dir: &Path, warnings: &mut LoadWarnings) -> Vec<(PathBuf, Vec<PathBuf>)> {
    let is_folder = |p: &Path| std::fs::symlink_metadata(dir.join(p)).is_ok_and(|m| m.is_dir());
    let mut found = Vec::new();
    for name in entries(&dir.join("samples"), warnings) {
        let entry = Path::new("samples").join(&name);
        let folder = is_folder(&entry);
        if folder && name.starts_with('.') {
            continue;
        }
        let mut files = Vec::new();
        if folder {
            let mut folders = vec![entry.clone()];
            while let Some(folder) = folders.pop() {
                for name in entries(&dir.join(&folder), warnings) {
                    let path = folder.join(name);
                    if is_folder(&path) {
                        folders.push(path);
                    } else if is_real(&dir.join(&path), false, warnings) {
                        files.push(path);
                    }
                }
            }
        } else if is_real(&dir.join(&entry), false, warnings) {
            files.push(entry.clone());
        } else {
            continue;
        }
        found.push((entry, files));
    }
    found
}

/// Every file of the song in `dir`, relative to it and sorted: the pieces, the companion files
/// their manifests name that exist, and the files in `samples/` and its folders
/// (write-once, but for the note names' `notes.json`). Locks, people, versions and the rest are not the song's (a package adds
/// its kept versions itself:
/// `app_versions::kept_version_files`). The package, versions, Clean Up and Save As all ask
/// this one list.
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
    files.extend(sample_entries(dir, warnings).into_iter().flat_map(|e| e.1));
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
    let mut read = HashMap::new();
    for name in piece_names(dir, warnings) {
        let PieceOnDisk::Read { piece, files, .. } = read_one(dir, name, warnings) else {
            continue;
        };
        read.extend(files);
        match *piece {
            Decoded::Song(p) => song = Some(p),
            Decoded::Master(p) => master = Some(p),
            Decoded::Sound(p) => sounds.push(p),
            Decoded::Lane(p) => lanes.push(p),
            Decoded::Clip(p) => clips.push(p),
        }
    }
    let mut refused = |file: &str| {
        std::mem::take(warnings)
            .into_status_message(&format!("{file} cannot be read"))
            .unwrap_or_else(|| format!("{file} is missing"))
    };
    let song = song.ok_or_else(|| refused(SONG_FILE))?;
    let master = master.ok_or_else(|| refused(MASTER_FILE))?;
    let machine = read_machine(dir, song.project_id, warnings);
    Ok(Pieces {
        song,
        master,
        sounds,
        lanes,
        clips,
        machine,
        read,
    })
}

/// One piece, decoded.
pub enum Decoded {
    Song(Song),
    Master(Master),
    Sound(Sound),
    Lane(Lane),
    Clip(Clip),
}

/// One piece file as it stands on disk, with the one rule of completeness: whole when every
/// file its manifest names is there with the hash the manifest says (a sample is no manifest's
/// business, so it never counts). `files`: the piece file and the companions found, by path
/// relative to the song, each with its `Hash`.
pub enum PieceOnDisk {
    /// Whole when `have == of`; otherwise a companion is missing or has other bytes.
    Read {
        piece: Box<Decoded>,
        files: Vec<(PathBuf, Hash)>,
        have: usize,
        of: usize,
    },
    /// Does not parse, names a file outside its folder, or is over `MAX_PIECE_BYTES`. The reason
    /// is read by the install of an arrival (D3a): remove the expect then.
    Failed(#[cfg_attr(not(test), expect(dead_code))] String),
}

impl Decoded {
    /// A tombstone: the files its manifest still names are swept, so none is expected.
    fn deleted(&self) -> bool {
        match self {
            Decoded::Sound(s) => s.deleted,
            Decoded::Lane(l) => l.deleted,
            Decoded::Clip(c) => c.deleted,
            Decoded::Song(_) | Decoded::Master(_) => false,
        }
    }
}

/// Reads the piece file `name` of the song in `dir` and checks its companions. A companion with
/// other bytes than the manifest records is one warning (the save that wrote it was interrupted);
/// a refused piece is `Failed`, its reason a warning too.
pub fn read_one(dir: &Path, name: PieceName, warnings: &mut LoadWarnings) -> PieceOnDisk {
    let file = name.file();
    let mut own = LoadWarnings::default();
    let read =
        read_piece(&dir.join(&file), &mut own).and_then(|bytes| {
            let hash = Hash::of(&bytes);
            let (piece, manifest) =
                match name {
                    PieceName::Song => {
                        decode_song(&bytes, &mut own).map(|e| (Decoded::Song(e.piece), e.manifest))
                    }
                    PieceName::Master => decode::<Master>(&file, &bytes, &mut own)
                        .map(|e| (Decoded::Master(e.piece), e.manifest)),
                    PieceName::Sound(id) => decode_sound(id, &bytes, &mut own)
                        .map(|e| (Decoded::Sound(e.piece), e.manifest)),
                    PieceName::Lane(id) => decode_lane(id, &bytes, &mut own)
                        .map(|e| (Decoded::Lane(e.piece), e.manifest)),
                    PieceName::Clip(id) => decode_clip(id, &bytes, &mut own)
                        .map(|e| (Decoded::Clip(e.piece), e.manifest)),
                }?;
            Some((hash, piece, manifest))
        });
    let Some((hash, piece, manifest)) = read else {
        let reason = own.into_list().join("; ");
        warnings.push(reason.clone());
        return PieceOnDisk::Failed(reason);
    };
    let manifest = if piece.deleted() {
        BTreeMap::new()
    } else {
        manifest
    };
    let mut files = vec![(PathBuf::from(&file), hash)];
    for (companion, wanted) in &manifest {
        let path = Path::new(&file).with_file_name(companion);
        // A link or a device is no companion, and a huge file is not read.
        let full = dir.join(&path);
        let limit = crate::plugin_source::MAX_PLUGIN_STATE_BYTES as u64;
        let found = is_real(&full, false, &mut own).then(|| read_limited(&full, limit, &mut own));
        let Some(bytes) = found.flatten() else {
            continue;
        };
        if sha256_hex(&bytes) == *wanted {
            files.push((path, Hash::of(&bytes)));
        } else {
            warnings.push(format!(
                "{}: differs from what {file} recorded, the save that wrote it was interrupted",
                path.display()
            ));
        }
    }
    for reason in own.into_list() {
        warnings.push(reason);
    }
    PieceOnDisk::Read {
        have: files.len() - 1,
        of: manifest.len(),
        piece: Box::new(piece),
        files,
    }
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
