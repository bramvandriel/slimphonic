//! The on-disk project format: a plain folder containing `project.json`
//! (everything except the raw media), a `samples/` folder of the WAVs the
//! project actually uses, and a `midi/` folder of one real `.mid` file per
//! channel with piano-roll notes. Nothing here is a custom binary format —
//! zip the folder and you have a complete, portable project; the samples
//! and MIDI are independently openable in anything else, too.

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const DAW_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Serialize, Deserialize)]
pub struct ProjectFile {
    pub daw_version: String,
    pub project_name: String,
    pub tempo_bpm: f32,
    pub time_sig_num: u32,
    pub time_sig_den: u32,
    pub grid_division: u32,
    pub snap_enabled: bool,
    pub master_volume: f32,
    pub master_pan: f32,
    /// Every named MIDI clip in the project's shared library, independent
    /// of which channel(s) place an instance of it — see `MidiLibraryData`.
    pub midi_library: Vec<MidiLibraryData>,
    /// Every named sample in the project's shared library, independent
    /// of which channel(s) place an instance of it — see
    /// `SampleLibraryData`. Defaulted for a project saved before sample
    /// tracks existed.
    #[serde(default)]
    pub sample_library: Vec<SampleLibraryData>,
    /// Every track-bound automation clip in the project's shared
    /// library, independent of which Automation channel(s) place an
    /// instance of it — see `AutomationLibraryData`. Defaulted for a
    /// project saved before automation existed.
    #[serde(default)]
    pub automation_library: Vec<AutomationLibraryData>,
    /// The Master bus's own Filters & Effects chain — see
    /// `ChannelData::effects` for the per-track equivalent. Defaulted
    /// for a project saved before effect-chain persistence existed.
    #[serde(default)]
    pub master_effects: Vec<EffectSlotData>,
    pub channels: Vec<ChannelData>,
}

#[derive(Serialize, Deserialize)]
pub struct ChannelData {
    pub name: String,
    pub input_volume: f32,
    pub output_volume: f32,
    pub pan: f32,
    pub muted: bool,
    /// User-set Solo toggle. Defaulted for a project saved before Solo
    /// existed. Whichever *other* channels end up silenced because of it
    /// (`Track::daw_muted`) isn't itself saved — it's fully determined by
    /// every channel's own `solo` flag, recomputed right after load.
    #[serde(default)]
    pub solo: bool,
    /// `"instrument"`, `"bus"`, or `"sample"` — a plain string tag rather
    /// than an enum with `#[serde(tag = ...)]` so a project saved before
    /// this field existed still parses (falls back to `"instrument"`,
    /// its only possible kind at the time).
    #[serde(default = "default_kind")]
    pub kind: String,
    /// Placements of library MIDI clips on this channel's lane — see
    /// `MidiInstanceData`.
    pub midi_instances: Vec<MidiInstanceData>,
    /// Samples placed on this channel's lane — only ever non-empty for a
    /// `"sample"`-kind channel. See `SampleInstanceData`. Defaulted for
    /// the same backward-compatibility reason as `kind`.
    #[serde(default)]
    pub sample_instances: Vec<SampleInstanceData>,
    /// This channel's own automation "connect" target — only ever
    /// meaningful for an `"automation"`-kind channel. Defaulted for a
    /// project saved before automation existed.
    #[serde(default)]
    pub automation_target: Option<AutomationTargetData>,
    /// Automation clips placed on this channel's lane — only ever
    /// non-empty for an `"automation"`-kind channel. See
    /// `AutomationInstanceData`. Defaulted for the same reason as
    /// `automation_target`.
    #[serde(default)]
    pub automation_instances: Vec<AutomationInstanceData>,
    pub instrument: InstrumentData,
    /// This channel's own Filters & Effects chain, in processing order
    /// — see `EffectSlotData`. Defaulted for a project saved before
    /// effect-chain persistence existed.
    #[serde(default)]
    pub effects: Vec<EffectSlotData>,
    /// Every destination this channel's output goes to — see
    /// `RouteEdgeData`. Defaulted (to the single-edge "Master, full
    /// gain" a freshly created channel always starts with) for a
    /// project saved before routing persistence existed, so an old
    /// project still loads with the same routing it always used to.
    #[serde(default = "default_route_targets")]
    pub route_targets: Vec<RouteEdgeData>,
}

fn default_kind() -> String {
    "instrument".to_string()
}

fn default_route_targets() -> Vec<RouteEdgeData> {
    vec![RouteEdgeData { target: RouteTargetData::Master, gain: 100.0 }]
}

/// One loaded effect plugin sitting in a channel's (or Master's)
/// Filters & Effects chain — see `effects::EffectSlot`/`EffectSource`
/// on the Rust-side model this mirrors. `plugin_path` is stored as an
/// absolute path, same reasoning as `InstrumentData::Clap`'s own
/// `plugin_path`: a plugin isn't project media copied into the project
/// folder, it's part of the app/system installation the project just
/// references.
#[derive(Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum EffectSlotData {
    Ladspa {
        plugin_path: String,
        /// Which plugin inside `plugin_path` — one `.so` can export
        /// several (see `ladspa::LadspaPluginInfo::index`).
        index: u64,
        display_name: String,
        params: Vec<(String, f32)>,
        bypassed: bool,
        /// This slot's own `EffectSlot::sidechain_source`
        /// (`plans/P.Sidechain.md`), saved by the source track's
        /// *position* in this file's own `channels` array — same
        /// convention as `RouteTargetData::Track`'s own `channel_
        /// index`, for the identical reason (a runtime `Track::id`
        /// isn't stable across a reload). `#[serde(default)]` for a
        /// project saved before sidechain routing existed. LADSPA
        /// itself has no sidechain concept, but the field lives on
        /// every variant uniformly rather than only `Clap`/`Vst3`, same
        /// as `bypassed` above.
        #[serde(default)]
        sidechain_source_channel_index: Option<usize>,
    },
    Clap {
        plugin_path: String,
        plugin_id: String,
        display_name: String,
        params: Vec<(String, f32)>,
        bypassed: bool,
        #[serde(default)]
        sidechain_source_channel_index: Option<usize>,
    },
    /// `vst3_host`'s own first pass — see that module's own doc
    /// comment for scope. `class_id` is the plugin's own raw 16-byte
    /// VST3 `TUID`.
    Vst3 {
        so_path: String,
        class_id: [u8; 16],
        display_name: String,
        params: Vec<(String, f32)>,
        bypassed: bool,
        #[serde(default)]
        sidechain_source_channel_index: Option<usize>,
    },
}

impl EffectSlotData {
    pub fn sidechain_source_channel_index(&self) -> Option<usize> {
        match self {
            EffectSlotData::Ladspa { sidechain_source_channel_index, .. }
            | EffectSlotData::Clap { sidechain_source_channel_index, .. }
            | EffectSlotData::Vst3 { sidechain_source_channel_index, .. } => *sidechain_source_channel_index,
        }
    }
}

/// Same idea as `AutomationTargetData`: a route's destination track is
/// saved by its *position* in this file's own `channels` array
/// (`channel_index`), not the runtime `Track::id` — see that type's
/// own doc comment for why.
#[derive(Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum RouteTargetData {
    Master,
    Track { channel_index: usize },
}

/// One of a channel's outgoing routing connections — see
/// `RouteEdge`/`RouteTarget` on the Rust-side model this mirrors.
#[derive(Serialize, Deserialize)]
pub struct RouteEdgeData {
    pub target: RouteTargetData,
    pub gain: f32,
}

/// A named sample in the project's shared library — see
/// `SampleLibraryClip` on the Rust-side model this mirrors.
#[derive(Serialize, Deserialize)]
pub struct SampleLibraryData {
    pub id: u64,
    pub name: String,
    /// Relative path (e.g. "samples/kick.wav") into the project folder,
    /// same convention as a Sampler instrument's own `sample_path`.
    pub path: String,
    pub natural_length_beats: f32,
}

/// One placement of a library sample (`sample_id`) on a channel's lane —
/// see `SampleClipInstance` on the Rust-side model this mirrors.
#[derive(Serialize, Deserialize)]
pub struct SampleInstanceData {
    pub sample_id: u64,
    pub start_beat: f32,
    pub trim_start: f32,
    pub length_beats: f32,
}

#[derive(Serialize, Deserialize)]
pub struct MidiLibraryData {
    pub id: u64,
    pub name: String,
    /// Relative path (e.g. "midi/Bass Loop.mid") to this clip's notes, a
    /// real standalone Standard MIDI File.
    pub midi_file: String,
    /// Clip-bound automation lanes (plans/D.Automation.md section 4.2)
    /// — see `MidiAutomationLaneData`. Defaulted for a project saved
    /// before clip-bound automation existed.
    #[serde(default)]
    pub automation_lanes: Vec<MidiAutomationLaneData>,
}

/// Same idea as `AutomationTargetData`, for a clip-bound automation
/// lane — see `piano_roll::MidiAutomationTarget`. No `channel_index`
/// (or any track/plugin reference at all): a clip-bound lane must never
/// point at a specific track/plugin, only a MIDI-protocol concept every
/// instrument understands the same way, per that section's own spec.
#[derive(Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum MidiAutomationTargetData {
    Cc { number: u8 },
    PitchBend,
    ModWheel,
}

/// One clip-bound automation lane — see `piano_roll::MidiAutomationLane`.
#[derive(Serialize, Deserialize)]
pub struct MidiAutomationLaneData {
    pub target: MidiAutomationTargetData,
    pub instances: Vec<AutomationInstanceData>,
}

/// One placement of a library clip (`midi_id`) on a channel's lane: where
/// it starts in the song, and which trimmed window of the clip's own
/// notes it plays — `trim_start`/`length` let the same clip be dropped
/// several times with a different portion of it audible each time,
/// without ever copying or otherwise touching the clip's own notes.
#[derive(Serialize, Deserialize)]
pub struct MidiInstanceData {
    pub midi_id: u64,
    pub start_beat: f32,
    pub trim_start: f32,
    /// `None` means the instance's length was never explicitly pinned by
    /// the user — it should keep tracking the clip's own current length
    /// rather than a fixed saved value. See
    /// `MidiClipInstance::effective_length`.
    pub length: Option<f32>,
}

/// A track-bound automation clip in the project's shared library — see
/// `automation::AutomationLibraryClip` on the Rust-side model this
/// mirrors. Defaulted for a project saved before automation existed.
#[derive(Serialize, Deserialize)]
pub struct AutomationLibraryData {
    pub id: u64,
    pub name: String,
    pub points: Vec<AutomationPointData>,
    pub length_beats: f32,
}

/// See `automation::AutomationPoint`.
#[derive(Serialize, Deserialize)]
pub struct AutomationPointData {
    pub id: u64,
    pub time_beats: f32,
    pub value: f32,
    pub tension: f32,
}

/// One placement of a library automation clip (`clip_id`) on an
/// Automation channel's lane — see `AutomationClipInstance` on the
/// Rust-side model this mirrors.
#[derive(Serialize, Deserialize)]
pub struct AutomationInstanceData {
    pub clip_id: u64,
    pub start_beat: f32,
}

/// What an Automation channel's own "connect" target actually is. Saved
/// by *position* in this file's own `channels` array (`channel_index`),
/// not the runtime `Track::id` — this format has no persisted stable
/// per-track id at all yet (channel identity here has always been
/// positional; see e.g. how `channels` itself round-trips), and position
/// is stable across a save/load round-trip since `channels` always
/// reconstructs its tracks in the exact order it was written in.
/// `PluginParam` follows the identical positional reasoning, one level
/// deeper — see `PluginParamOwnerData`'s own doc comment for why an
/// effect-chain slot is also named by position, not by `EffectSlot::id`.
///
/// `TrackVolume`/`TrackPan` are runtime-wise just two of `PluginParam`'s
/// own `ParameterOwner::TrackStrip` (indices `0`/`1` — see that variant's
/// own doc comment in `parameters.rs`), not a separate mechanism, since
/// `plans/Y.DawNativeControlsAsClapPlugins.md` folded the DAW's own
/// built-in Volume/Pan onto the same `effects::EffectControl` addressing
/// every hosted plugin parameter already uses. They're still saved under
/// these two dedicated, plainer variants rather than a `TrackStrip`-
/// named `PluginParamOwnerData` case — deliberately: it keeps the on-
/// disk shape exactly as it was before that refactor (an old project
/// file still loads unchanged, and a freshly-saved one reads the same
/// way), since nothing about *what* gets saved for these two needed to
/// change, only how they're addressed once loaded back into memory.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum AutomationTargetData {
    TrackVolume { channel_index: usize },
    TrackPan { channel_index: usize },
    PluginParam { owner: PluginParamOwnerData, param_index: usize },
}

/// Which loaded plugin a `AutomationTargetData::PluginParam` names,
/// mirroring `parameters::ParameterOwner` — but by *position*, the same
/// reasoning `AutomationTargetData`'s own doc comment gives for
/// `channel_index`: an `EffectSlot::id` is freshly assigned from a
/// process-wide counter every time a plugin loads (`effects::EffectSlot::
/// new`), never persisted, so it can't be saved directly either. Position
/// in a channel's (or Master's) own effect list is stable across a save/
/// load round-trip for the same reason `channel_index` is — the list is
/// always reconstructed in the exact order it was written in.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "owner_kind")]
pub enum PluginParamOwnerData {
    Instrument { channel_index: usize },
    TrackEffect { channel_index: usize, slot_index: usize },
    MasterEffect { slot_index: usize },
}

/// A channel's loaded instrument — every instrument, bundled (Sampler,
/// TriadicSynth) or third-party, is a CLAP plugin, so one variant
/// covers all of them: enough to reload the exact same plugin and put its
/// params back where they were. `plugin_path` is stored as an absolute
/// path rather than relative-to-project, since a plugin (unlike a sample)
/// isn't project media that gets copied into the project folder — it's
/// part of the app/system installation the project just references.
#[derive(Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum InstrumentData {
    Empty,
    Clap {
        plugin_path: String,
        plugin_id: String,
        display_name: String,
        params: Vec<(String, f32)>,
        /// Relative path (e.g. "samples/kick.wav") into the project
        /// folder — only meaningful for a plugin with a `clap.state`-
        /// backed sample, like the bundled Sampler; `None` otherwise.
        sample_path: Option<String>,
    },
    /// A discovered VST3 instrument — `vst3_host`'s own hosting; see
    /// `EffectSlotData::Vst3`'s own doc comment for `class_id`. No
    /// `sample_path` counterpart, since this pass's VST3 hosting has no
    /// `clap.state`-equivalent mechanism.
    Vst3 {
        so_path: String,
        class_id: [u8; 16],
        display_name: String,
        params: Vec<(String, f32)>,
    },
}

pub fn read(dir: &Path) -> Result<ProjectFile, String> {
    let text = std::fs::read_to_string(dir.join("project.json")).map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

pub fn write(dir: &Path, project: &ProjectFile) -> Result<(), String> {
    std::fs::create_dir_all(dir.join("samples")).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(dir.join("midi")).map_err(|e| e.to_string())?;
    let text = serde_json::to_string_pretty(project).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("project.json"), text).map_err(|e| e.to_string())
}

/// True if `path` is already located inside `<project_dir>/samples/`.
pub fn is_in_samples_dir(project_dir: &Path, path: &Path) -> bool {
    path.starts_with(project_dir.join("samples"))
}

/// Copies `source` into `<project_dir>/samples/`, picking a non-colliding
/// filename if one with the same name (but different content) is already
/// there, and returns the copy's absolute path. If `source` is already the
/// project's own copy, returns it unchanged without copying.
pub fn copy_into_samples(project_dir: &Path, source: &Path) -> io::Result<PathBuf> {
    let samples_dir = project_dir.join("samples");
    std::fs::create_dir_all(&samples_dir)?;

    if is_in_samples_dir(project_dir, source) {
        return Ok(source.to_path_buf());
    }

    let file_name = source.file_name().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no file name"))?;
    let mut dest = samples_dir.join(file_name);
    if dest.exists() && !same_file_content(source, &dest).unwrap_or(false) {
        let stem = source.file_stem().and_then(|s| s.to_str()).unwrap_or("sample");
        let ext = source.extension().and_then(|s| s.to_str()).unwrap_or("wav");
        let mut n = 1;
        loop {
            let candidate = samples_dir.join(format!("{stem}_{n}.{ext}"));
            if !candidate.exists() {
                dest = candidate;
                break;
            }
            n += 1;
        }
    }
    if !dest.exists() {
        std::fs::copy(source, &dest)?;
    }
    Ok(dest)
}

fn same_file_content(a: &Path, b: &Path) -> io::Result<bool> {
    Ok(std::fs::read(a)? == std::fs::read(b)?)
}

/// A path relative to `project_dir`, using forward slashes for portability
/// regardless of platform. Falls back to the absolute path (unusual — only
/// happens if something outside the project folder was never copied in).
pub fn relative_to(project_dir: &Path, path: &Path) -> String {
    match path.strip_prefix(project_dir) {
        Ok(rel) => rel.to_string_lossy().replace('\\', "/"),
        Err(_) => path.to_string_lossy().to_string(),
    }
}

/// Deletes every file in `<project_dir>/samples/` that isn't in `keep`
/// (absolute, canonicalized paths). Returns how many files were removed.
pub fn cleanup_unused_samples(project_dir: &Path, keep: &std::collections::HashSet<PathBuf>) -> usize {
    let samples_dir = project_dir.join("samples");
    let Ok(entries) = std::fs::read_dir(&samples_dir) else { return 0 };
    let mut removed = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let canonical = path.canonicalize().unwrap_or_else(|_| path.clone());
        if !keep.contains(&canonical) && std::fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// Deletes every file in `<project_dir>/midi/` that isn't in `keep`
/// (absolute, canonicalized paths) — same shape as `cleanup_unused_
/// samples`, but run automatically at the end of every save rather than
/// from a manual button: unlike a WAV, a `.mid` file is fully
/// regenerated from a clip's own notes on every save (see
/// `save_project`), so there's no irreplaceable content at risk in
/// deleting one a rename or delete has just made stale. Returns how
/// many files were removed.
pub fn cleanup_unused_midi(project_dir: &Path, keep: &std::collections::HashSet<PathBuf>) -> usize {
    let midi_dir = project_dir.join("midi");
    let Ok(entries) = std::fs::read_dir(&midi_dir) else { return 0 };
    let mut removed = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let canonical = path.canonicalize().unwrap_or_else(|_| path.clone());
        if !keep.contains(&canonical) && std::fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("project_test_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn project_json_round_trips() {
        let dir = temp_dir("json");
        let file = ProjectFile {
            daw_version: "0.1.0".to_string(),
            project_name: "Test Song".to_string(),
            tempo_bpm: 128.0,
            time_sig_num: 3,
            time_sig_den: 4,
            grid_division: 16,
            snap_enabled: false,
            master_volume: 90.0,
            master_pan: 55.0,
            midi_library: vec![MidiLibraryData {
                id: 1,
                name: "Bass Loop".to_string(),
                midi_file: "midi/Bass Loop.mid".to_string(),
                automation_lanes: vec![MidiAutomationLaneData { target: MidiAutomationTargetData::Cc { number: 74 }, instances: vec![AutomationInstanceData { clip_id: 1, start_beat: 1.0 }] }],
            }],
            sample_library: vec![SampleLibraryData { id: 1, name: "Kick".to_string(), path: "samples/kick.wav".to_string(), natural_length_beats: 2.0 }],
            automation_library: vec![AutomationLibraryData {
                id: 1,
                name: "Fade".to_string(),
                points: vec![
                    AutomationPointData { id: 1, time_beats: 0.0, value: 0.0, tension: 0.0 },
                    AutomationPointData { id: 2, time_beats: 4.0, value: 100.0, tension: 0.5 },
                ],
                length_beats: 4.0,
            }],
            master_effects: Vec::new(),
            channels: vec![
                ChannelData {
                    name: "0. Sampler".to_string(),
                    input_volume: 80.0,
                    output_volume: 75.0,
                    pan: 40.0,
                    muted: true,
                    solo: false,
                    kind: "instrument".to_string(),
                    midi_instances: vec![MidiInstanceData { midi_id: 1, start_beat: 0.0, trim_start: 0.0, length: Some(4.0) }],
                    sample_instances: vec![SampleInstanceData { sample_id: 1, start_beat: 8.0, trim_start: 0.0, length_beats: 2.0 }],
                    automation_target: None,
                    automation_instances: Vec::new(),
                    instrument: InstrumentData::Clap {
                        plugin_path: "/opt/plugins/sampler.clap".to_string(),
                        plugin_id: "com.slimphony.sampler".to_string(),
                        display_name: "Sampler".to_string(),
                        params: vec![("Decay Tension".to_string(), 0.2)],
                        sample_path: Some("samples/kick.wav".to_string()),
                    },
                    effects: Vec::new(),
                    route_targets: default_route_targets(),
                },
                ChannelData {
                    name: "Automation".to_string(),
                    input_volume: 0.0,
                    output_volume: 0.0,
                    pan: 50.0,
                    muted: false,
                    solo: false,
                    kind: "automation".to_string(),
                    midi_instances: Vec::new(),
                    sample_instances: Vec::new(),
                    // Targets channel 0 (the Sampler above) by position —
                    // see `AutomationTargetData`'s own doc comment.
                    automation_target: Some(AutomationTargetData::TrackVolume { channel_index: 0 }),
                    automation_instances: vec![AutomationInstanceData { clip_id: 1, start_beat: 0.0 }],
                    instrument: InstrumentData::Empty,
                    effects: Vec::new(),
                    route_targets: default_route_targets(),
                },
            ],
        };

        write(&dir, &file).unwrap();
        assert!(dir.join("project.json").exists());
        assert!(dir.join("samples").is_dir());
        assert!(dir.join("midi").is_dir());

        let read_back = read(&dir).unwrap();
        assert_eq!(read_back.project_name, "Test Song");
        assert_eq!(read_back.time_sig_num, 3);
        assert_eq!(read_back.midi_library.len(), 1);
        assert_eq!(read_back.midi_library[0].name, "Bass Loop");
        assert_eq!(read_back.midi_library[0].automation_lanes.len(), 1);
        match &read_back.midi_library[0].automation_lanes[0].target {
            MidiAutomationTargetData::Cc { number } => assert_eq!(*number, 74),
            _ => panic!("expected Cc{{number: 74}}"),
        }
        assert_eq!(read_back.midi_library[0].automation_lanes[0].instances[0].clip_id, 1);
        assert_eq!(read_back.sample_library.len(), 1);
        assert_eq!(read_back.sample_library[0].name, "Kick");
        assert_eq!(read_back.sample_library[0].path, "samples/kick.wav");
        assert_eq!(read_back.channels.len(), 2);
        assert_eq!(read_back.channels[0].name, "0. Sampler");
        assert_eq!(read_back.channels[0].kind, "instrument");
        assert_eq!(read_back.channels[0].sample_instances.len(), 1);
        assert_eq!(read_back.channels[0].sample_instances[0].sample_id, 1);
        assert_eq!(read_back.channels[0].sample_instances[0].start_beat, 8.0);
        assert!(read_back.channels[0].muted);
        assert_eq!(read_back.channels[0].midi_instances.len(), 1);
        assert_eq!(read_back.channels[0].midi_instances[0].midi_id, 1);
        assert!((read_back.channels[0].midi_instances[0].length.unwrap() - 4.0).abs() < 0.001);

        assert_eq!(read_back.automation_library.len(), 1);
        assert_eq!(read_back.automation_library[0].name, "Fade");
        assert_eq!(read_back.automation_library[0].points.len(), 2);
        assert!((read_back.automation_library[0].points[1].tension - 0.5).abs() < 0.001);

        assert_eq!(read_back.channels[1].kind, "automation");
        assert_eq!(read_back.channels[1].automation_instances.len(), 1);
        assert_eq!(read_back.channels[1].automation_instances[0].clip_id, 1);
        match &read_back.channels[1].automation_target {
            Some(AutomationTargetData::TrackVolume { channel_index }) => assert_eq!(*channel_index, 0),
            other => panic!("expected TrackVolume{{channel_index: 0}}, got {other:?}"),
        }
        match &read_back.channels[0].instrument {
            InstrumentData::Clap { sample_path, params, plugin_id, .. } => {
                assert_eq!(sample_path.as_deref(), Some("samples/kick.wav"));
                assert_eq!(plugin_id, "com.slimphony.sampler");
                assert!((params[0].1 - 0.2).abs() < 0.001);
            }
            _ => panic!("expected Clap instrument data"),
        }

        std::fs::remove_dir_all(&dir).ok();
    }

    /// A project saved before `ChannelData::kind`/`sample_instances`
    /// existed has neither field in its JSON at all — must still parse,
    /// defaulting `kind` to `"instrument"` (the only kind that existed
    /// back then) and `sample_instances` to empty, not fail the whole
    /// project load.
    #[test]
    fn channel_data_without_kind_or_sample_instances_defaults_cleanly() {
        let json = r#"{
            "name": "Old Track",
            "input_volume": 100.0,
            "output_volume": 100.0,
            "pan": 50.0,
            "muted": false,
            "midi_instances": [],
            "instrument": {"kind": "Empty"}
        }"#;
        let channel: ChannelData = serde_json::from_str(json).expect("old-format channel data must still parse");
        assert_eq!(channel.kind, "instrument");
        assert!(channel.sample_instances.is_empty());
    }

    #[test]
    fn copy_into_samples_handles_name_collisions() {
        let dir = temp_dir("copy");
        let outside = temp_dir("copy_src");
        let source_a = outside.join("kick.wav");
        let source_b_dir = outside.join("other");
        std::fs::create_dir_all(&source_b_dir).unwrap();
        let source_b = source_b_dir.join("kick.wav");

        std::fs::write(&source_a, b"AAAA").unwrap();
        std::fs::write(&source_b, b"BBBB").unwrap(); // same name, different content

        let copied_a = copy_into_samples(&dir, &source_a).unwrap();
        assert_eq!(copied_a, dir.join("samples/kick.wav"));

        let copied_b = copy_into_samples(&dir, &source_b).unwrap();
        assert_ne!(copied_b, copied_a, "different content with the same filename must not collide");
        assert!(copied_b.exists());

        // Re-copying the same source again should be a no-op, not create a
        // third file.
        let copied_a_again = copy_into_samples(&dir, &source_a).unwrap();
        assert_eq!(copied_a_again, copied_a);

        let entries: Vec<_> = std::fs::read_dir(dir.join("samples")).unwrap().collect();
        assert_eq!(entries.len(), 2, "expected exactly two distinct files in samples/");

        std::fs::remove_dir_all(&dir).ok();
        std::fs::remove_dir_all(&outside).ok();
    }

    #[test]
    fn relative_to_uses_forward_slashes() {
        let dir = PathBuf::from("/tmp/proj");
        let path = dir.join("samples").join("kick.wav");
        assert_eq!(relative_to(&dir, &path), "samples/kick.wav");
    }

    /// The VST3 effect slot's `class_id` is a raw 16-byte `TUid` — make
    /// sure it round-trips through JSON exactly (including non-ASCII
    /// byte values), not just the string fields around it.
    #[test]
    fn effect_slot_data_vst3_round_trips() {
        let slot = EffectSlotData::Vst3 {
            so_path: "/usr/lib/vst3/Surge XT Effects.vst3/Contents/x86_64-linux/Surge XT Effects.so".to_string(),
            class_id: [171, 205, 239, 1, 18, 52, 171, 205, 86, 109, 98, 65, 83, 103, 88, 84],
            display_name: "Surge XT Effects".to_string(),
            params: vec![("Mix".to_string(), 0.75)],
            bypassed: true,
            sidechain_source_channel_index: Some(2),
        };
        let json = serde_json::to_string(&slot).unwrap();
        let read_back: EffectSlotData = serde_json::from_str(&json).unwrap();
        match read_back {
            EffectSlotData::Vst3 { so_path, class_id, display_name, params, bypassed, sidechain_source_channel_index } => {
                assert_eq!(so_path, "/usr/lib/vst3/Surge XT Effects.vst3/Contents/x86_64-linux/Surge XT Effects.so");
                assert_eq!(class_id, [171, 205, 239, 1, 18, 52, 171, 205, 86, 109, 98, 65, 83, 103, 88, 84]);
                assert_eq!(display_name, "Surge XT Effects");
                assert_eq!(params, vec![("Mix".to_string(), 0.75)]);
                assert!(bypassed);
                assert_eq!(sidechain_source_channel_index, Some(2));
            }
            other => panic!("expected Vst3 slot data, got a differently-tagged variant: {}", serde_json::to_string(&other).unwrap()),
        }
    }
}
