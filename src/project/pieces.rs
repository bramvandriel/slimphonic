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
use crate::load_safety::{plain_project_path, LoadWarnings};

/// The song format's version, in `song.json`. A song of another version is refused.
pub const FORMAT_VERSION: u32 = 1;

/// The piece names inside a song folder.
pub const SONG_FILE: &str = "song.json";
pub const MASTER_FILE: &str = "master/master.json";

pub fn sound_file(track_id: u64) -> String {
    format!("tracks/{track_id}/sound.json")
}

pub fn lane_file(track_id: u64) -> String {
    format!("tracks/{track_id}/lane.json")
}

pub fn clip_file(clip_id: u64) -> String {
    format!("clips/{clip_id}.json")
}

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
    pub tempo_clips: Vec<AutomationLibraryData>,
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

/// One library clip.
#[derive(Serialize, Deserialize)]
#[serde(tag = "clip_kind")]
pub enum Clip {
    Midi(MidiLibraryData),
    Sample(SampleLibraryData),
    Automation(AutomationLibraryData),
}

impl Clip {
    pub fn id(&self) -> u64 {
        match self {
            Clip::Midi(c) => c.id,
            Clip::Sample(c) => c.id,
            Clip::Automation(c) => c.id,
        }
    }
}

/// What stays on this machine and never travels in the song folder (the side file, B4).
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

pub struct TempoRowView {
    pub shown: bool,
    pub height: TrackHeightData,
}

/// One track's per-machine fields.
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
        revision: _,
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

    let (tempo_clips, knob_clips): (Vec<_>, Vec<_>) = automation_library
        .into_iter()
        .partition(|c| c.domain.as_deref() == Some("tempo"));
    let mut clips: Vec<Clip> = midi_library.into_iter().map(Clip::Midi).collect();
    clips.extend(sample_library.into_iter().map(Clip::Sample));
    clips.extend(knob_clips.into_iter().map(Clip::Automation));
    let mut seen: Vec<u64> = clips
        .iter()
        .map(Clip::id)
        .chain(tempo_clips.iter().map(|c| c.id))
        .collect();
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

/// Puts the pieces back together. Tracks come out in Lane order (key, then id); a Sound or a
/// Lane without its other half makes no track (the half may still be arriving). The libraries
/// come out sorted by id. A second piece with a track's id is dropped with one warning.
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

    let mut sounds: BTreeMap<u64, Sound> =
        sounds.into_iter().fold(BTreeMap::new(), |mut map, sound| {
            let id = sound.id;
            if map.insert(id, sound).is_some() {
                warnings.push(format!("track {id}: two Sound pieces, one was dropped"));
            }
            map
        });
    let mut machines: BTreeMap<u64, TrackMachine> =
        machines.into_iter().map(|m| (m.id, m)).collect();
    lanes.sort_by(|a, b| (&a.order, a.id).cmp(&(&b.order, b.id)));

    let mut tracks = Vec::new();
    for lane in lanes {
        let Some(sound) = sounds.remove(&lane.id) else {
            continue;
        };
        let Lane {
            id,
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
            audio_input: audio_input_bound.unwrap_or(audio_input),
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
    let mut automation_library = tempo_clips;
    for clip in clips {
        match clip {
            Clip::Midi(c) => midi_library.push(c),
            Clip::Sample(c) => sample_library.push(c),
            Clip::Automation(c) => automation_library.push(c),
        }
    }
    midi_library.sort_by_key(|c| c.id);
    sample_library.sort_by_key(|c| c.id);
    automation_library.sort_by_key(|c| c.id);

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
        revision: 0,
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

/// The piece's hash: SHA-256 of its file's bytes, lower-case hex.
pub fn piece_hash(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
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

/// The names of `dir`'s entries, sorted; a missing folder has none.
fn entries(dir: &Path, warnings: &mut LoadWarnings) -> Vec<String> {
    let read = match std::fs::read_dir(dir) {
        Ok(read) => read,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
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

/// A decimal id as `split` names folders and files (no sign, no leading zeros).
fn is_id(name: &str) -> bool {
    name.parse::<u64>().is_ok_and(|id| id.to_string() == name)
}

/// Every file of the song in `dir`, relative to it and sorted: the pieces, the companion files
/// their manifests name that exist, and the write-once files in `samples/`. Locks, people,
/// versions and anything else are not the song's. The package, versions, Clean Up and
/// Save As all ask this one list.
pub fn song_files(dir: &Path, warnings: &mut LoadWarnings) -> Vec<PathBuf> {
    let mut pieces = vec![SONG_FILE.to_string(), MASTER_FILE.to_string()];
    for track in entries(&dir.join("tracks"), warnings) {
        if is_id(&track) {
            pieces.push(format!("tracks/{track}/sound.json"));
            pieces.push(format!("tracks/{track}/lane.json"));
        }
    }
    for name in entries(&dir.join("clips"), warnings) {
        if name.strip_suffix(".json").is_some_and(is_id) {
            pieces.push(format!("clips/{name}"));
        }
    }
    let mut files = Vec::new();
    for piece in pieces {
        let Ok(bytes) = std::fs::read(dir.join(&piece)) else {
            continue;
        };
        if let Some(envelope) = decode::<IgnoredAny>(&piece, &bytes, warnings) {
            for file in envelope.manifest.keys() {
                let companion = Path::new(&piece).with_file_name(file);
                if dir.join(&companion).is_file() {
                    files.push(companion);
                }
            }
        }
        files.push(PathBuf::from(piece));
    }
    for name in entries(&dir.join("samples"), warnings) {
        if dir.join("samples").join(&name).is_file() {
            files.push(Path::new("samples").join(name));
        }
    }
    files.sort();
    files.dedup();
    files
}
