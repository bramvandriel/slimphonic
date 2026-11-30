//! Project file I/O (new/open/save) plus the sample-folder housekeeping
//! that runs as part of saving.

use crate::app_state::{new_id, AutosaveState, SaveTier, Severity, StateOwner};
use crate::app_undo::RemovedEffect;
use crate::lane_owner::LaneOwner;
use crate::load_safety::LoadWarnings;
use crate::lock::LockIgnorePoison;
use crate::midi_performance::Performance;
use crate::missing_plugin::MissingPlugin;
use crate::platform::fs::Durability;
use crate::plugin_files::ProjectFiles;
use crate::plugin_source::{PluginSource, SavedPluginState};
use crate::time_signature::TimeSignature;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::{
    audio_input, automation, effects, midi_clip, midi_file, name_color, parameters, project,
    ArmState, AudioInputBinding, AutomationClipInstance, InputOrigin, InstrumentSlot,
    MidiClipInstance, RouteEdge, RouteTarget, SampleClipInstance, SampleLibraryClip, SlimphonicApp,
    TrackKind, DEFAULT_PAN, DEFAULT_VOLUME, VOLUME_MAX,
};

#[cfg(test)]
mod adjusted_base_tests;
#[cfg(test)]
mod atomic_write_tests;
#[cfg(test)]
mod autosave_tests;
#[cfg(test)]
mod bus_hardware_tests;
#[cfg(test)]
mod bypass_tests;
#[cfg(test)]
mod failed_load_tests;
#[cfg(test)]
pub(crate) mod missing_plugin_tests;
#[cfg(test)]
mod placement_tests;
#[cfg(test)]
mod save_cost_bench;
#[cfg(test)]
mod untrusted_id_tests;

/// `clip_placement::Placement` to and from its on-disk record; one pair
/// for every instance kind.
/// Whether a save of `tier` waits for the disk: only the user's own Save does, since an
/// autosave runs on the GUI thread between frames.
fn durability_of(tier: SaveTier) -> Durability {
    match tier {
        SaveTier::Manual => Durability::Synced,
        SaveTier::Full | SaveTier::Model => Durability::Unsynced,
    }
}

fn placement_to_data(p: &crate::clip_placement::Placement) -> project::PlacementData {
    project::PlacementData {
        start_beat: p.start_beat,
        trim_start: p.trim_start,
        length: match p.length {
            crate::clip_placement::PlacementLength::Pinned(v) => Some(v),
            crate::clip_placement::PlacementLength::FollowsClip => None,
        },
    }
}

fn clip_fade_to_data(f: &crate::clip_mix::ClipFade) -> project::ClipFadeData {
    project::ClipFadeData {
        manual_secs: f.manual_secs,
        curve: f.tension,
    }
}

/// A fade read from a file; `None` when its numbers are not usable (not finite, a
/// negative length, a curve outside -1..1).
fn clip_fade_from_data(d: project::ClipFadeData) -> Option<crate::clip_mix::ClipFade> {
    let length_ok = d
        .manual_secs
        .is_none_or(|secs| secs.is_finite() && secs >= 0.0);
    let curve_ok = d
        .curve
        .is_none_or(|k| k.is_finite() && (-1.0..=1.0).contains(&k));
    (length_ok && curve_ok).then_some(crate::clip_mix::ClipFade {
        manual_secs: d.manual_secs,
        tension: d.curve,
    })
}

/// A clip gain read from a file, clamped into range; `None` when it is not finite.
fn clip_gain_from_data(db: f32) -> Option<f32> {
    db.is_finite()
        .then_some(db.clamp(crate::clip_mix::MIN_GAIN_DB, crate::clip_mix::MAX_GAIN_DB))
}

/// The fades and gain of a sample clip from its file record, defaults for each part that
/// is invalid; the flag says whether any part was.
fn sample_clip_fields_from_data(
    sd: &project::SampleInstanceData,
) -> (
    crate::clip_mix::ClipFade,
    crate::clip_mix::ClipFade,
    f32,
    bool,
) {
    let fade_in = clip_fade_from_data(sd.fade_in);
    let fade_out = clip_fade_from_data(sd.fade_out);
    // An S-curve with a negative tension (a double S) loads clamped, and counts as invalid.
    let clamped = |f: Option<crate::clip_mix::ClipFade>| f.map(|f| f.with_valid_tension());
    let (fade_in_valid, fade_out_valid) =
        (clamped(fade_in) == fade_in, clamped(fade_out) == fade_out);
    let (fade_in, fade_out) = (clamped(fade_in), clamped(fade_out));
    let gain = clip_gain_from_data(sd.gain_db);
    let all_valid = fade_in.is_some()
        && fade_out.is_some()
        && fade_in_valid
        && fade_out_valid
        && gain.is_some()
        && (crate::clip_mix::MIN_GAIN_DB..=crate::clip_mix::MAX_GAIN_DB).contains(&sd.gain_db);
    (
        fade_in.unwrap_or_default(),
        fade_out.unwrap_or_default(),
        gain.unwrap_or(0.0),
        !all_valid,
    )
}

/// A stored stretch as the model; the flag is set when it had to be repaired.
fn stretch_from_data(d: project::StretchData) -> (crate::clip_mix::ClipStretch, bool) {
    use crate::clip_mix::{ClipStretch, STRETCH_RATIO_RANGE};
    match d {
        project::StretchData::Off => (ClipStretch::Off, false),
        project::StretchData::ToTempo => (ClipStretch::ToTempo, false),
        project::StretchData::Ratio(r) if !r.is_finite() => (ClipStretch::Off, true),
        project::StretchData::Ratio(r) => {
            let clamped =
                f64::from(r).clamp(*STRETCH_RATIO_RANGE.start(), *STRETCH_RATIO_RANGE.end());
            (ClipStretch::Ratio(clamped as f32), f64::from(r) != clamped)
        }
    }
}

fn stretch_to_data(s: crate::clip_mix::ClipStretch) -> project::StretchData {
    use crate::clip_mix::ClipStretch;
    match s {
        ClipStretch::Off => project::StretchData::Off,
        ClipStretch::ToTempo => project::StretchData::ToTempo,
        ClipStretch::Ratio(r) => project::StretchData::Ratio(r),
    }
}

/// The longest start, trim or length a file may name, in beats. Frames stay far below 2^62
/// at any rate, and an f32 still resolves 1/16 beat there.
pub(crate) const MAX_PLACEMENT_BEATS: f32 = 1.0e6;
/// Per-clip lines a load reports before "and N more".
const PLACEMENT_LINES: usize = 20;

/// What a load did to impossible placements: one capped report, and which freezes it
/// touches (a freeze renders from the clips, so a dropped clip makes it out of date).
#[derive(Default)]
pub(crate) struct PlacementAudit {
    /// Clips dropped, over the whole load.
    dropped: usize,
    /// Drops and clamps, so a caller can tell whether a call changed anything.
    events: usize,
    lines: usize,
    /// Library entries whose placements or content changed, to find the tracks using them.
    midi_ids: Vec<u64>,
    sample_ids: Vec<u64>,
    automation_ids: Vec<u64>,
    /// Indices of tracks whose own instances changed.
    tracks: Vec<usize>,
}

impl PlacementAudit {
    fn line(&mut self, warnings: &mut LoadWarnings, text: String) {
        self.events += 1;
        self.lines += 1;
        if self.lines <= PLACEMENT_LINES {
            warnings.push(text);
        }
    }

    fn drop_line(&mut self, warnings: &mut LoadWarnings, what: &str, why: &str) {
        self.dropped += 1;
        self.line(warnings, format!("{what}: clip dropped, {why}"));
    }

    /// The tail of the report: the lines past the cap, and the one summary.
    fn finish(&self, warnings: &mut LoadWarnings) {
        if self.lines > PLACEMENT_LINES {
            warnings.push(format!("and {} more", self.lines - PLACEMENT_LINES));
        }
        if self.dropped > 0 {
            warnings.push(format!(
                "{} clips dropped; saving will remove them",
                self.dropped
            ));
        }
    }
}

/// One beat value of a placement: finite and within `lo..=MAX_PLACEMENT_BEATS`.
/// The largest id Slimphonic ever writes: ids stay exact in an `f64` and `+ 1` never wraps.
const MAX_SAVED_ID: u64 = 1 << 53;

/// The id a loaded placement or effect slot keeps: as saved, unless an earlier one of the
/// file took it (a hand-edited file) or the file has none.
fn adopt_id(saved: Option<u64>, taken: &mut std::collections::HashSet<u64>) -> u64 {
    saved.filter(|id| taken.insert(*id)).unwrap_or_else(new_id)
}

/// Refuses a project file holding an id above `MAX_SAVED_ID` (in any key named `id` or
/// ending in `_id`): Slimphonic never writes one, and remapping ids through every reference
/// would be a second loader. Nothing of the open project is touched.
fn refuse_oversized_ids(file: &project::ProjectFile) -> Result<(), String> {
    fn largest(v: &serde_json::Value, key_is_id: bool) -> u64 {
        match v {
            serde_json::Value::Number(n) if key_is_id => n.as_u64().unwrap_or(0),
            serde_json::Value::Array(items) => items
                .iter()
                .map(|i| largest(i, key_is_id))
                .max()
                .unwrap_or(0),
            serde_json::Value::Object(map) => map
                .iter()
                .map(|(k, v)| largest(v, k == "id" || k.ends_with("_id") || k.ends_with("_ids")))
                .max()
                .unwrap_or(0),
            _ => 0,
        }
    }
    let value = serde_json::to_value(file).map_err(|e| e.to_string())?;
    let biggest = largest(&value, false);
    if biggest > MAX_SAVED_ID {
        return Err(format!(
            "This project holds an id of {biggest}, larger than Slimphonic ever writes \
             (2^53): the file was edited or damaged. It was not opened."
        ));
    }
    Ok(())
}

fn placement_beats_ok(v: f32, lo: f32) -> Result<(), String> {
    if !v.is_finite() {
        Err("is not a number".to_string())
    } else if v < lo {
        Err(format!("is {v}"))
    } else if v > MAX_PLACEMENT_BEATS {
        Err(format!("is {v}, over {MAX_PLACEMENT_BEATS}"))
    } else {
        Ok(())
    }
}

/// `clip_placement::Placement` from its on-disk record, or `None` (one report line) for a
/// placement no editor could have made: a start or pinned length that is not a number, a
/// negative start, a pinned length of zero or less, or any value over `MAX_PLACEMENT_BEATS`.
/// A negative trim is clamped to 0, as editing can never make one. `what` names the clip.
fn placement_from_data(
    d: project::PlacementData,
    warnings: &mut LoadWarnings,
    audit: &mut PlacementAudit,
    what: &str,
) -> Option<crate::clip_placement::Placement> {
    let bad = placement_beats_ok(d.start_beat, 0.0)
        .map_err(|e| format!("start {e}"))
        .and_then(|()| {
            if d.trim_start.is_finite() {
                placement_beats_ok(d.trim_start, f32::MIN).map_err(|e| format!("trim {e}"))
            } else {
                Err("trim is not a number".to_string())
            }
        })
        .and_then(|()| match d.length {
            Some(v) if v.is_finite() && v <= 0.0 => Err(format!("length is {v}")),
            Some(v) => placement_beats_ok(v, 0.0).map_err(|e| format!("length {e}")),
            None => Ok(()),
        });
    if let Err(why) = bad {
        audit.drop_line(warnings, what, &why);
        return None;
    }
    let trim_start = if d.trim_start < 0.0 {
        audit.line(
            warnings,
            format!("{what}: trim {} clamped to 0", d.trim_start),
        );
        0.0
    } else {
        d.trim_start
    };
    Some(crate::clip_placement::Placement {
        start_beat: d.start_beat,
        trim_start,
        length: match d.length {
            Some(v) => crate::clip_placement::PlacementLength::Pinned(v),
            None => crate::clip_placement::PlacementLength::FollowsClip,
        },
    })
}

/// `AudioInputBinding`/`InputChannels` to and from their on-disk record.
pub(crate) fn audio_input_to_data(binding: Option<&AudioInputBinding>) -> project::AudioInputData {
    let Some(binding) = binding else {
        return project::AudioInputData::None;
    };
    let channels = match binding.channels {
        audio_input::InputChannels::Mono(ch) => {
            project::AudioInputChannelsData::Mono { channel: ch }
        }
        audio_input::InputChannels::Stereo(l, r) => {
            project::AudioInputChannelsData::Stereo { left: l, right: r }
        }
    };
    let display_name = binding.display_name.clone();
    match &binding.origin {
        InputOrigin::Device {
            source_id,
            source_channels,
            source_name,
        } => project::AudioInputData::Bound {
            source_id: source_id.clone(),
            source_channels: *source_channels,
            source_name: source_name.clone(),
            channels,
            display_name,
        },
        InputOrigin::Track { source_track_id } => project::AudioInputData::Track {
            source_track_id: *source_track_id,
            channels,
            display_name,
        },
        InputOrigin::Parent => project::AudioInputData::Parent {
            channels,
            display_name,
        },
    }
}

/// Which plugin a saved slot names, as the session model names it: the
/// one place the project file's plugin formats are mapped.
pub(crate) fn source_from_data(data: &project::PluginSourceData) -> PluginSource {
    match data {
        project::PluginSourceData::Ladspa { plugin_path, index } => PluginSource::Ladspa {
            path: PathBuf::from(plugin_path),
            index: *index,
        },
        project::PluginSourceData::Clap {
            plugin_path,
            plugin_id,
        } => PluginSource::Clap {
            path: PathBuf::from(plugin_path),
            plugin_id: plugin_id.clone(),
        },
        project::PluginSourceData::Vst3 { so_path, class_id } => PluginSource::Vst3 {
            so_path: PathBuf::from(so_path),
            class_id: *class_id,
        },
    }
}

/// `source_from_data`'s inverse, for a save.
fn source_to_data(source: &PluginSource) -> project::PluginSourceData {
    match source {
        PluginSource::Ladspa { path, index } => project::PluginSourceData::Ladspa {
            plugin_path: path.display().to_string(),
            index: *index,
        },
        PluginSource::Clap { path, plugin_id } => project::PluginSourceData::Clap {
            plugin_path: path.display().to_string(),
            plugin_id: plugin_id.clone(),
        },
        PluginSource::Vst3 { so_path, class_id } => project::PluginSourceData::Vst3 {
            so_path: so_path.display().to_string(),
            class_id: *class_id,
        },
    }
}

/// A plugin's saved state, if `state_path` names one. A file that is missing,
/// unreadable or undecodable is one of the load's `warnings` (named by `owner`)
/// and the plugin then loads from its saved `params`; no `state_path`, or a
/// format that keeps no state (LADSPA), is silent.
pub(crate) fn read_saved_state(
    dir: &Path,
    source: &PluginSource,
    state_path: Option<&str>,
    owner: &str,
    warnings: &mut LoadWarnings,
) -> Option<SavedPluginState> {
    let path = dir.join(state_path?);
    let state = std::fs::read(&path)
        .map_err(|e| e.to_string())
        .and_then(|bytes| {
            source
                .decode_state(bytes)
                .ok_or_else(|| "undecodable".to_string())
        });
    match state {
        Ok(state) => Some(state),
        Err(_) if matches!(source, PluginSource::Ladspa { .. }) && path.is_file() => None,
        Err(why) => {
            warnings.push(format!(
                "{owner}'s saved state file {} is missing or unreadable ({why}); loaded its saved parameter values (File > Revert to… has earlier copies)",
                path.display()
            ));
            None
        }
    }
}

/// One loaded plugin's record, its saved state (if any) written to
/// `<project>/plugins/<file_stem>.<extension>`. A failed write leaves
/// `state_path` empty, like a plugin that keeps none: the plugin then
/// reloads from its parameter values. The Model tier asks no plugin for its state: the
/// record names the file the last Full or Manual write made.
fn plugin_to_data(
    w: &SaveWriter,
    dir: &Path,
    source: &PluginSource,
    display_name: &str,
    controls: &[effects::EffectControl],
    owner: StateOwner,
    state: impl FnOnce() -> Option<SavedPluginState>,
) -> project::PluginData {
    let params = controls
        .iter()
        .map(|ctl| (ctl.name().to_string(), ctl.value.get()))
        .collect();
    let state_path = if w.tier == SaveTier::Model {
        // Only for the plugin the file was made for: a swapped instrument keeps the owner id.
        w.autosave
            .borrow()
            .state_paths
            .get(&owner)
            .filter(|(kept, _)| kept == source)
            .map(|(_, path)| path.clone())
    } else {
        state().and_then(|state| write_state_file(w, dir, &state, owner))
    };
    w.remember_state_path(owner, source, state_path.as_ref());
    plugin_data(source, display_name, params, state_path)
}

/// `plugin_to_data` for a plugin that is not running: its record is the
/// `MissingPlugin`'s, state file included, byte for byte (written on every tier: it costs a
/// hash, and no plugin is asked).
fn missing_to_data(
    w: &SaveWriter,
    dir: &Path,
    plugin: &MissingPlugin,
    owner: StateOwner,
) -> project::PluginData {
    let state_path = plugin
        .saved
        .state
        .as_ref()
        .and_then(|state| write_state_file(w, dir, state, owner));
    w.remember_state_path(owner, &plugin.source, state_path.as_ref());
    plugin_data(
        &plugin.source,
        &plugin.display_name,
        plugin.saved.params.clone(),
        state_path,
    )
}

fn plugin_data(
    source: &PluginSource,
    display_name: &str,
    params: Vec<(String, f32)>,
    state_path: Option<String>,
) -> project::PluginData {
    project::PluginData {
        source: source_to_data(source),
        display_name: display_name.to_string(),
        params,
        state_path,
    }
}

fn write_state_file(
    w: &SaveWriter,
    dir: &Path,
    state: &SavedPluginState,
    owner: StateOwner,
) -> Option<String> {
    let file_name = format!("{}.{}", owner.file_stem(), state.file_extension());
    write_plugin_state_file(w, dir, &file_name, &state.encode())
}

/// Writes a plugin's saved state to `<project>/plugins/<file_name>`,
/// returning the path relative to `dir` for `PluginData::state_path`.
/// `None` on a write failure.
fn write_plugin_state_file(
    w: &SaveWriter,
    dir: &Path,
    file_name: &str,
    bytes: &[u8],
) -> Option<String> {
    let plugins_dir = dir.join("plugins");
    std::fs::create_dir_all(&plugins_dir).ok()?;
    let path = plugins_dir.join(file_name);
    w.write_if_changed(&path, bytes).ok()?;
    Some(project::relative_to(dir, &path))
}

/// The files of one save: writes through `write_atomic`, skipping a file whose bytes are what
/// the last save wrote. Shared by the closures that build the plugin records, hence the
/// `RefCell`s.
struct SaveWriter<'a> {
    autosave: std::cell::RefCell<&'a mut AutosaveState>,
    durability: Durability,
    tier: SaveTier,
    /// The state files this write names, becoming `state_paths` when a Full or Manual write
    /// succeeds.
    fresh_paths: std::cell::RefCell<crate::app_state::StatePaths>,
}

impl SaveWriter<'_> {
    fn write_if_changed(&self, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        let mut autosave = self.autosave.borrow_mut();
        if autosave.written.unchanged(path, bytes) {
            return Ok(());
        }
        crate::platform::fs::write_atomic(path, bytes, self.durability)?;
        autosave.written.record(path, bytes);
        Ok(())
    }

    fn remember_state_path(&self, owner: StateOwner, source: &PluginSource, path: Option<&String>) {
        if let Some(path) = path {
            self.fresh_paths
                .borrow_mut()
                .insert(owner, (source.clone(), path.clone()));
        }
    }
}

/// A saved "Change color" pick back to a colour; a malformed one falls
/// back to the name colour and is reported.
fn color_from_data(
    hex: Option<String>,
    owner: &str,
    warnings: &mut LoadWarnings,
) -> Option<eframe::egui::Color32> {
    let hex = hex?;
    let color = name_color::color_from_hex(&hex);
    if color.is_none() {
        warnings.push(format!(
            "{owner}: unreadable colour {hex:?}, using its name colour"
        ));
    }
    color
}

/// The song tempo from a file, pulled into `TEMPO_RANGE` (a NaN becomes the default 120);
/// every other reader may rely on it, and the change is reported.
fn song_tempo_from_data(bpm: f32, warnings: &mut LoadWarnings) -> f32 {
    let range = crate::time::TEMPO_RANGE;
    if range.contains(&bpm) {
        return bpm;
    }
    let fixed = if bpm.is_nan() {
        120.0
    } else {
        bpm.clamp(*range.start(), *range.end())
    };
    warnings.push(format!(
        "The song tempo {bpm} BPM is outside {} to {} BPM; using {fixed} BPM.",
        range.start(),
        range.end()
    ));
    fixed
}

/// The project's key from a file: none is D minor. A root outside 0 to 11 becomes D and an
/// unknown scale Natural minor, each reported once, the other half kept.
fn song_key_from_data(
    data: Option<&project::KeyData>,
    warnings: &mut LoadWarnings,
) -> crate::midi_clip::NoteKey {
    use crate::settings::StoredId;
    let (default_root, default_scale) = crate::computer_keyboard::DEFAULT_KEY;
    let Some(data) = data else {
        return crate::computer_keyboard::DEFAULT_KEY;
    };
    let root = u8::try_from(data.root)
        .ok()
        .filter(|root| *root < 12)
        .unwrap_or_else(|| {
            warnings.push(format!(
                "The key's root {} is not a pitch class (0 to 11); using {}.",
                data.root,
                crate::midi_clip::NOTE_NAMES[default_root as usize]
            ));
            default_root
        });
    let scale =
        crate::computer_keyboard::KeyboardScale::from_id(&data.scale).unwrap_or_else(|| {
            warnings.push(format!(
                "The key's scale \"{}\" is unknown; using {}.",
                data.scale,
                default_scale.name()
            ));
            default_scale
        });
    (root, scale)
}

/// A saved Track input names its source by the id it was saved under; `load` maps it onto the
/// session's id once every track exists.
pub(crate) fn audio_input_from_data(data: project::AudioInputData) -> Option<AudioInputBinding> {
    let channels = |data: project::AudioInputChannelsData| match data {
        project::AudioInputChannelsData::Mono { channel } => {
            audio_input::InputChannels::Mono(channel)
        }
        project::AudioInputChannelsData::Stereo { left, right } => {
            audio_input::InputChannels::Stereo(left, right)
        }
    };
    let (origin, input_channels, display_name) = match data {
        project::AudioInputData::None => return None,
        project::AudioInputData::Bound {
            source_id,
            source_channels,
            source_name,
            channels: picked,
            display_name,
        } => (
            InputOrigin::Device {
                source_id,
                source_channels,
                source_name,
            },
            channels(picked),
            display_name,
        ),
        project::AudioInputData::Track {
            source_track_id,
            channels: picked,
            display_name,
        } => (
            InputOrigin::Track { source_track_id },
            channels(picked),
            display_name,
        ),
        project::AudioInputData::Parent {
            channels: picked,
            display_name,
        } => (InputOrigin::Parent, channels(picked), display_name),
    };
    Some(AudioInputBinding {
        origin,
        channels: input_channels,
        display_name,
        // Never saved -- a project never opens armed.
        arm: ArmState::Off,
    })
}

/// Whether `dir` holds a saved project.
pub(crate) fn is_project_dir(dir: &std::path::Path) -> bool {
    dir.join("project.json").is_file()
}

/// Whether a sample a save would copy into the project is gone from disk (a stale path, such
/// as an undo step naming a file Save As removed). It keeps its path and costs one warning
/// line, not the whole save.
fn source_is_missing(path: &Path, owner: &str) -> bool {
    if path.is_file() {
        return false;
    }
    crate::plugin_files::warn(format!(
        "{owner}: sample {} is missing and was not copied",
        path.display()
    ));
    true
}

/// A loaded plugin's controls beside its saved parameter values.
type SavedBases = (Vec<effects::EffectControl>, Vec<(String, f32)>);

impl SlimphonicApp {
    /// Why Save As, New, Open and Revert can't run now, if they can't: a take's file lives in
    /// the hidden folder an unsaved project's Save As deletes, a take still being written keeps
    /// writing there, and a take is placed on its track by id once it is finished, so it must
    /// finish in the project it was made in.
    pub(crate) fn recording_blocks_reason(&self) -> Option<&'static str> {
        (self.recording || !self.takes.active_takes.is_empty() || !self.takes.midi_takes.is_empty())
            .then_some("Stop recording first.")
    }

    /// Saves everything currently open into `dir` and makes it this
    /// project's folder -- nothing is cleared (unlike `reset_to_blank_project`).
    /// Refuses a folder that has anything in it (unless it is this project's own), so a
    /// Save As can never overwrite or mix with another project. `Ok` as for `save_project`.
    pub(crate) fn save_project_as(&mut self, dir: PathBuf) -> Result<Option<String>, String> {
        if let Some(reason) = self.recording_blocks_reason() {
            return Err(reason.to_string());
        }
        let is_current = self.save.home.saved() == Some(dir.as_path());
        if !is_current && std::fs::read_dir(&dir).is_ok_and(|mut entries| entries.next().is_some())
        {
            return Err(format!(
                "{} is not empty — choose an empty folder.",
                dir.display()
            ));
        }
        let previous_name = std::mem::replace(
            &mut self.project_name,
            dir.file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "Untitled Project".to_string()),
        );
        if !is_current {
            self.save.autosave.forget_files();
        }
        let hidden = match &self.save.home {
            crate::app_state::ProjectHome::Unsaved(old) => Some(old.clone()),
            crate::app_state::ProjectHome::Saved(_) => None,
        };
        // A failed save leaves the home it had: the hidden folder still holds the files.
        let previous = std::mem::replace(
            &mut self.save.home,
            crate::app_state::ProjectHome::Saved(dir),
        );
        let result = self.save_project(SaveTier::Manual);
        if result.is_ok() {
            self.leave_safe_mode();
        }
        match (&result, hidden) {
            // Everything was copied or moved in by the save.
            (Ok(_), Some(old)) => {
                // Undo steps name files in the folder that goes now.
                self.undo.undo_stack.clear();
                self.undo.redo_stack.clear();
                self.move_versions(&old);
                let _ = std::fs::remove_dir_all(old);
            }
            (Err(_), _) => {
                self.save.home = previous;
                self.project_name = previous_name;
            }
            _ => {}
        }
        result
    }

    /// Deletes an unsaved project's hidden folder: the user chose not to keep it.
    pub(crate) fn discard_unsaved_home(&self) {
        if let crate::app_state::ProjectHome::Unsaved(dir) = &self.save.home {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// Drops the open project's tracks, Master chain, MIDI, sample and automation libraries and
    /// per-project UI state (selection, clipboard, links, touched
    /// parameters), shared by File > New and Open so neither leaves the
    /// other's leftovers.
    fn clear_previous_project(&mut self) {
        self.save.autosave.forget_files();
        self.save.autosave.versioned_open = false;
        // Editors first: a plugin editor is hidden before its plugin drops.
        self.close_editor();
        // A measurement's ping sits on a Bus about to go.
        self.end_latency_measurement("Latency measurement stopped");
        self.forget_port_lists();
        self.stop_clip_preview();
        self.stop_clip_play();
        for track in self.tracks.drain(..) {
            if let Some(audio) = &self.audio {
                audio.remove_track(&track.track);
            }
        }
        self.clear_master_chain();
        // The Buses of the song left are gone from the engine: publishing now leaves the
        // published record as an empty song's, so a re-opened or reverted song (same ids, same
        // hardware) publishes to its new tracks too.
        self.publish_hardware();
        // By id: a removal still pending from the old project must not
        // reach a loaded track.
        self.pending_track_removal.clear();
        self.midi_library.clear();
        self.sample_library.clear();
        self.automation_library.clear();
        self.tempo_row = crate::app_state::TempoRowState::new();
        self.links.clear();
        self.lost_links.clear();
        self.links_dirty = true;
        self.selection = crate::Selection::None;
        self.clip_selection.clear();
        self.clip_clipboard.clear();
        self.loaded_clip = None;
        // Ids are kept across an open, so whatever is keyed by one would meet the new song's.
        self.piano_roll_windows = Default::default();
        self.effects_pane_track_id = None;
        self.selected_effect_slot = None;
        self.takes.takes_held_off.clear();
        self.takes.input_losses_seen.clear();
        self.takes.midi_held_before.clear();
        self.renames.track_rename = Default::default();
        self.renames.track_rename_group.clear();
        self.renames.midi_rename = Default::default();
        self.renames.automation_rename = Default::default();
        self.renames.clip_rename = Default::default();
        self.last_touched_parameter = None;
        self.recent_touches = Default::default();
        self.plugin_file_copies.clear();
        self.clear_frozen_state();
        self.clip_audio.clear();
    }

    /// Empties the Master effect chain: editors closed, the slots dropped
    /// only after `edit` released the chain's lock, as `remove_effect` does.
    fn clear_master_chain(&mut self) {
        if let Some(audio) = &self.audio {
            let removed = audio.master_effects.edit(std::mem::take);
            for slot in &removed {
                slot.close_editor();
            }
            drop(removed);
        }
    }

    /// Everything a fresh `SlimphonicApp::new` starts with, for File > New:
    /// no tracks, libraries or links, no project folder (the first Save asks
    /// where), settings at their defaults, the transport stopped.
    pub(crate) fn reset_to_blank_project(&mut self) {
        self.leave_safe_mode();
        self.clear_previous_project();
        self.purge_parked_samples();
        self.undo.undo_stack.clear();
        self.undo.redo_stack.clear();
        self.project_name = "Untitled Project".to_string();
        self.save.home = crate::app_state::ProjectHome::new_unsaved();
        self.freeze.set_scratch(self.save.home.dir().join("frozen"));
        self.save.autosave.last_full = None;
        self.save.dirty = false;
        self.save.marker.takes.clear();
        self.sync_session_marker();
        self.tempo_bpm = 120.0;
        self.offer_project_tempo_to_link();
        self.time_sig_num = 4;
        self.time_sig_den = 4;
        self.grid_division = crate::DEFAULT_GRID_DIVISION;
        self.snap_enabled = true;
        self.declick_clip_edges = true;
        self.swing = crate::swing::Swing::STRAIGHT;
        self.key = crate::computer_keyboard::DEFAULT_KEY;
        self.count_in = Default::default();
        self.tracks_view.follow = Default::default();
        self.tracks_view.follow_animation = None;
        self.song_loop = crate::loop_range::SongLoop::default();
        self.reset_transport_for_project();
        self.master_volume = DEFAULT_VOLUME;
        self.master_pan = 50.0;
    }

    /// Loads a project from `dir` (must contain `project.json`), replacing
    /// whatever's currently open. `load_guarded`-wrapped: a genuinely
    /// unexpected panic during load becomes a clean error instead of
    /// taking the process down (the validation and warning-collection
    /// below is still the primary defense against a malformed project).
    pub(crate) fn open_project(&mut self, dir: PathBuf) -> Result<(), String> {
        if let Some(reason) = self.recording_blocks_reason() {
            return Err(reason.to_string());
        }
        self.leave_safe_mode();
        self.open_project_keeping_safe_mode(dir)
    }

    /// `open_project` without ending safe mode: the command line's own open.
    pub(crate) fn open_project_keeping_safe_mode(&mut self, dir: PathBuf) -> Result<(), String> {
        if self.open_in_another_window(&dir) {
            return Err("it is open in another Slimphonic window".to_string());
        }
        // A plugin's state names the files a save copied in relative to the folder.
        let files = ProjectFiles::opening(&dir);
        // Its plugins are fresh instances naming the project's own files.
        self.plugin_file_copies.clear();
        // Reading changes nothing, so its failure leaves the open project as it was; a failed
        // apply has already cleared it and leaves a blank one, never a half-loaded session
        // tied to the old folder.
        let read = crate::load_safety::load_guarded(|| {
            files.run(|| {
                let file = project::read(&dir)?;
                refuse_oversized_ids(&file)?;
                Ok(file)
            })
        });
        let opened = read.and_then(|file| {
            crate::load_safety::load_guarded(|| files.run(|| self.apply_project(dir, file)))
                .inspect_err(|_| self.reset_to_blank_project())
        });
        if opened.is_ok() {
            self.save.marker.takes.clear();
            self.sync_session_marker();
        }
        opened
    }

    /// The apply phase of an open: clears the session and builds `project_file` into it.
    fn apply_project(
        &mut self,
        dir: PathBuf,
        project_file: project::ProjectFile,
    ) -> Result<(), String> {
        // One instance for the whole load, flushed once at the end into
        // `self.status` -- every sub-step below records into
        // this instead of writing `status` directly, so several
        // problems in one project don't overwrite each other down to
        // just the last one (see load_safety.rs's own doc comment).
        let mut warnings = LoadWarnings::default();
        let mut audit = PlacementAudit::default();
        let mut taken_ids = std::collections::HashSet::new();

        self.clear_previous_project();
        let tracked = self.save.parked_samples.len();
        let old_dir = self.save.home.saved().map(std::path::Path::to_path_buf);
        let purged = self.purge_parked_samples();
        // A crash left these behind: nothing can undo them any more.
        let leftover_cleaned = if old_dir.as_deref() == Some(dir.as_path()) {
            purged.saturating_sub(tracked)
        } else {
            project::purge_cleaned_samples(&dir)
        };
        self.undo.undo_stack.clear();
        self.undo.redo_stack.clear();
        #[cfg(test)]
        failed_load_tests::panic_if_armed();

        self.project_name = project_file.project_name;
        self.save.autosave.revision = project_file.revision;
        self.tempo_bpm = song_tempo_from_data(project_file.tempo_bpm, &mut warnings);
        self.offer_project_tempo_to_link();
        let meter = TimeSignature::new(project_file.time_sig_num, project_file.time_sig_den);
        let meter = if meter.is_supported() {
            meter
        } else {
            warnings.push(format!(
                "Time signature {}/{} is not supported; using 4/4.",
                meter.num, meter.den
            ));
            TimeSignature::COMMON
        };
        self.time_sig_num = meter.num;
        self.time_sig_den = meter.den;
        self.grid_division = project_file.grid_division;
        self.snap_enabled = project_file.snap_enabled;
        self.declick_clip_edges = project_file.declick_clip_edges;
        self.swing = crate::swing::Swing::STRAIGHT
            .with_amount(project_file.swing)
            .unwrap_or_else(|| {
                warnings.push(format!(
                    "swing {} is not a number; straight",
                    project_file.swing
                ));
                crate::swing::Swing::STRAIGHT
            });
        if project_file.swing.is_finite() && self.swing.amount != project_file.swing {
            warnings.push(format!(
                "swing {} % is out of range; {} %",
                project_file.swing, self.swing.amount
            ));
        }
        self.key = song_key_from_data(project_file.key.as_ref(), &mut warnings);
        self.count_in = crate::app_follow::CountIn {
            on_record: project_file.count_in.on_record,
            on_play: project_file.count_in.on_play,
            bars: project_file.count_in.bars.clamp(1, 2),
        };
        self.tracks_view.follow = crate::app_follow::FollowMode::from_key(&project_file.follow);
        self.tracks_view.follow_animation = None;
        self.song_loop = crate::loop_range::SongLoop {
            range: loop_range_from_data(project_file.loop_range, &mut warnings),
            ..Default::default()
        };
        self.reset_transport_for_project();
        self.master_volume = project_file.master_volume;
        self.master_pan = project_file.master_pan;

        for mld in project_file.midi_library {
            let abs = dir.join(&mld.midi_file);
            let automation_lanes_data = mld.automation_lanes;
            let note_expressions_data = mld.note_expressions;
            let performance_data = mld.performance;
            let meter = self.time_sig();
            let smf = midi_file::read_smf(&abs);
            let mut clip = match (mld.generator, smf) {
                // Built from its parameters first: the `.mid` is only an
                // export of the notes and never gates the clip.
                (Some(data), smf) => {
                    match smf {
                        Ok((_, smf_warnings)) => {
                            warnings.extend_from(smf_warnings, &abs.display().to_string())
                        }
                        Err(e) => warnings.push(format!("{}: failed to load ({e})", abs.display())),
                    }
                    let mut clip = midi_clip::MidiClip::new(mld.id, mld.name);
                    clip.show_piano_roll = false;
                    clip.generator = Some(project::generator_from_data(data, &mut warnings));
                    clip.rerender_generator(meter);
                    clip
                }
                (None, Ok((contents, smf_warnings))) => {
                    warnings.extend_from(smf_warnings, &abs.display().to_string());
                    let mut clip = midi_clip::MidiClip::new(mld.id, mld.name);
                    clip.show_piano_roll = false;
                    clip.set_loop_markers(
                        contents.loop_start_beat.unwrap_or(0.0),
                        contents.loop_end_beat.unwrap_or(0.0),
                    );
                    let mut smf_notes = contents.notes;
                    smf_notes.sort_by_key(midi_file::order_key);
                    *clip.notes_mut() = smf_notes
                        .into_iter()
                        .enumerate()
                        .map(|(i, n)| n.into_note(i as u64 + 1))
                        .collect();
                    clip.next_note_id = clip.notes.len() as u64 + 1;
                    let clip_name = clip.name.clone();
                    project::apply_note_expressions(
                        clip.notes_mut(),
                        note_expressions_data,
                        &clip_name,
                        &mut warnings,
                    );
                    clip
                }
                (None, Err(e)) => {
                    warnings.push(format!("{}: failed to load ({e})", abs.display()));
                    continue;
                }
            };
            let (lane_owner, lane_owner_id) = (clip.name.clone(), clip.id);
            clip.automation_lanes = automation_lanes_data
                .into_iter()
                .map(|lane_data| {
                    let target = match lane_data.target {
                        project::MidiAutomationTargetData::Cc { number } => {
                            midi_clip::MidiAutomationTarget::Cc(number)
                        }
                        project::MidiAutomationTargetData::PitchBend => {
                            midi_clip::MidiAutomationTarget::PitchBend
                        }
                        project::MidiAutomationTargetData::ModWheel => {
                            midi_clip::MidiAutomationTarget::ModWheel
                        }
                    };
                    let before = audit.events;
                    let instances = lane_data
                        .instances
                        .into_iter()
                        .filter_map(|ad| {
                            let what = format!("MIDI clip {lane_owner:?}, automation lane");
                            let placement = placement_from_data(
                                ad.placement,
                                &mut warnings,
                                &mut audit,
                                &what,
                            )?;
                            let id = adopt_id(ad.id, &mut taken_ids);
                            Some(AutomationClipInstance {
                                id,
                                clip_id: ad.clip_id,
                                placement,
                            })
                        })
                        .collect();
                    if audit.events > before {
                        audit.midi_ids.push(lane_owner_id);
                    }
                    midi_clip::MidiAutomationLane { target, instances }
                })
                .collect();
            clip.skips_midi_effects = mld.skips_midi_effects;
            clip.pitch_view = match mld.pitch_view.as_deref() {
                None | Some("piano") => midi_clip::PitchView::Piano,
                Some("scale") => midi_clip::PitchView::Scale,
                Some(other) => {
                    warnings.push(format!(
                        "MIDI clip {:?}: unknown pitch view {other:?}; it opens on Piano",
                        clip.name
                    ));
                    midi_clip::PitchView::Piano
                }
            };
            match performance_data {
                Some(_) if clip.generator.is_some() => warnings.push(format!(
                    "MIDI clip {:?}: a generator clip has no performance settings; dropped",
                    clip.name
                )),
                Some(data) => {
                    clip.performance =
                        project::performance_from_data(data, &clip.name, &mut warnings)
                }
                None => {}
            }
            self.midi_library.push(clip);
        }

        for sld in project_file.sample_library {
            let abs_path = dir.join(sld.path);
            let color_override = color_from_data(sld.color, &sld.name, &mut warnings);
            let tempo_bpm = match sld.tempo_bpm {
                Some(t) if t.is_finite() && crate::time::TEMPO_RANGE.contains(&t) => Some(t),
                Some(_) => {
                    warnings.push(format!(
                        "sample {:?}: an invalid tempo was dropped (the tempo is now unknown)",
                        sld.name
                    ));
                    None
                }
                None => None,
            };
            let natural_length_secs = if sld.natural_length_secs.is_finite()
                && (0.0..=MAX_PLACEMENT_BEATS).contains(&sld.natural_length_secs)
            {
                sld.natural_length_secs
            } else {
                let fixed = if sld.natural_length_secs > MAX_PLACEMENT_BEATS {
                    MAX_PLACEMENT_BEATS
                } else {
                    0.0
                };
                audit.line(
                    &mut warnings,
                    format!(
                        "sample {:?}: length {} s clamped to {fixed}",
                        sld.name, sld.natural_length_secs
                    ),
                );
                audit.sample_ids.push(sld.id);
                fixed
            };
            self.sample_library.push(SampleLibraryClip {
                id: sld.id,
                name: sld.name,
                color_override,
                path: abs_path.clone(),
                natural_length_secs,
                tempo_bpm,
                // A derived cache, not persisted; recomputed off-thread
                // (plans/20260919.WaveformLodAndInlineAutomation.md Part
                // A) rather than decoded synchronously here, so opening a
                // project with large samples doesn't block the first
                // frame on decoding and sinc-resampling every one of
                // them.
                overview: None,
                original_frames: None,
            });
            self.waveform_overview_worker.request(sld.id, abs_path);
        }

        for ald in project_file.automation_library {
            let domain = ald
                .domain
                .as_deref()
                .and_then(automation::ClipDomain::from_project_str);
            let mode = ald
                .mode
                .as_deref()
                .and_then(automation::ClipMode::from_project_str);
            let (Some(domain), Some(mode)) = (domain, mode) else {
                warnings.push(format!(
                    "automation clip {:?}: no clip mode (saved by an older version), dropped \
                     with its placements",
                    ald.name
                ));
                continue;
            };
            // On the tempo row an LFO-macher scales the tempo (Multiply) and nothing else.
            let generator_fits = domain == automation::ClipDomain::Knob
                || (domain == automation::ClipDomain::Tempo
                    && mode == automation::ClipMode::Multiply);
            if !generator_fits && ald.generator.is_some() {
                warnings.push(format!(
                    "{} {} clip {:?} carried an LFO-macher; the clip and its placements were dropped",
                    mode.project_str(),
                    domain.project_str(),
                    ald.name
                ));
                continue;
            }
            let mut points_fixed = 0;
            let points: Vec<automation::AutomationPoint> = ald
                .points
                .into_iter()
                .filter_map(|p| {
                    if !(p.time_beats.is_finite() && p.value.is_finite() && p.tension.is_finite()) {
                        points_fixed += 1;
                        return None;
                    }
                    // A tempo axis ends at its 0 and 100; a knob's value is the plugin's to clamp.
                    let value = if domain == automation::ClipDomain::Knob {
                        p.value
                    } else {
                        p.value.clamp(0.0, 100.0)
                    };
                    points_fixed += usize::from(value != p.value);
                    let time_beats = p.time_beats.clamp(0.0, MAX_PLACEMENT_BEATS);
                    points_fixed += usize::from(time_beats != p.time_beats);
                    Some(automation::AutomationPoint {
                        id: p.id,
                        time_beats,
                        value,
                        tension: p.tension,
                    })
                })
                .collect();
            let length_beats = if ald.length_beats.is_finite() {
                ald.length_beats.clamp(0.0, MAX_PLACEMENT_BEATS)
            } else {
                4.0
            };
            if points_fixed > 0 || length_beats != ald.length_beats {
                audit.line(
                    &mut warnings,
                    format!(
                        "automation clip {:?}: {points_fixed} point(s) dropped or clamped, \
                         length {} beats clamped to {length_beats}",
                        ald.name, ald.length_beats
                    ),
                );
                audit.automation_ids.push(ald.id);
            }
            let next_point_id = points.iter().map(|p| p.id + 1).max().unwrap_or(1);
            let generator = ald
                .generator
                .map(|data| project::lfo_from_data(data, &ald.name, &mut warnings));
            let mut clip = match generator {
                Some(lfo) => {
                    let bar_beats = self.bar_beats();
                    let minimum = lfo.minimal_length_beats(bar_beats);
                    let mut clip = automation::AutomationLibraryClip::new_generated(
                        ald.id, ald.name, lfo, bar_beats,
                    );
                    // The saved length is the clip's own (a meter change keeps
                    // it); one too short for its fades is lifted.
                    let length = if length_beats.is_finite() && length_beats > 0.0 {
                        if length_beats < minimum {
                            warnings.push(format!(
                                "LFO-macher \"{}\": length {} beats is shorter than its fades, \
                                 using {minimum}",
                                clip.name, length_beats
                            ));
                        }
                        length_beats.max(minimum)
                    } else {
                        clip.length_beats
                    };
                    clip.set_generated_length(length);
                    clip.set_render_tempo(self.tempo_bpm, bar_beats);
                    clip
                }
                None => {
                    let mut clip =
                        automation::AutomationLibraryClip::new(ald.id, ald.name, length_beats);
                    clip.points = points;
                    clip.next_point_id = next_point_id;
                    clip
                }
            };
            clip.domain = domain;
            clip.mode = mode;
            self.automation_library.push(clip);
        }

        // Every cross-reference names a track by its saved id, which the track keeps. Another
        // track in the file that claimed it first leaves this one a new id; `track_ids` maps
        // the saved id to the first.
        let mut track_ids: std::collections::HashMap<u64, u64> = std::collections::HashMap::new();
        // The hierarchy names tracks that may not exist yet while loading;
        // recorded here (saved ids) and resolved once every track exists.
        let mut pending_hierarchy: Vec<(usize, Option<u64>, Option<u64>)> = Vec::new();
        // An Input Bus's hardware rope and the Bus its latency was measured for, as saved ids.
        let mut pending_ropes: Vec<(usize, Option<u64>, Option<u64>)> = Vec::new();
        // Same for an automation target's owning track.
        let mut pending_automation_targets: Vec<(usize, project::AutomationTargetData)> =
            Vec::new();
        // Every loaded plugin's controls beside its saved parameter values: a state blob
        // wins over them, and may hold a heard sample for a control an adjustment lane
        // covers, which is known only once the targets resolve (`restore_adjusted_bases`).
        let mut saved_bases: Vec<SavedBases> = Vec::new();
        // Same for a route's destination track.
        let mut pending_route_targets: Vec<(usize, Vec<project::RouteEdgeData>)> = Vec::new();
        // Same for an effect slot's sidechain source, resolved onto the
        // slot itself.
        let mut pending_sidechain_sources: Vec<(Arc<effects::EffectSlot>, u64)> = Vec::new();
        let mut pending_midi_sources: Vec<(Arc<effects::EffectSlot>, u64)> = Vec::new();
        // A bound track's `Simple::new` reconnect must never happen on
        // this (GUI) thread -- queued here, kicked off in one pass once
        // every track exists (`app_inputs::reconnect_track_input`).
        let mut pending_input_reconnects: Vec<usize> = Vec::new();
        // Sample and Recording tracks saved with a hidden Sampler.
        let mut ignored_samplers: Vec<usize> = Vec::new();

        for td in project_file.tracks {
            let audio_input_data = td.audio_input;
            let id = if track_ids.contains_key(&td.id) {
                warnings.push(format!(
                    "track {}: its id {} was already taken by another track; references to it go to the first",
                    pending_hierarchy.len() + 1,
                    td.id
                ));
                new_id()
            } else {
                td.id
            };
            let idx = self.add_track_with_id(td.name, id);
            track_ids.entry(td.id).or_insert(id);
            pending_hierarchy.push((idx, td.parent_id, td.linked_to));
            pending_ropes.push((idx, td.returns_from, td.latency_measured_for));
            self.tracks[idx].latency_base_frames = td
                .latency_base_frames
                .min(crate::audio::MAX_COMPENSATION_SAMPLES as u32);
            self.tracks[idx].latency_trim = if td.latency_trim.is_finite() {
                td.latency_trim.clamp(-1.0, 1.0)
            } else {
                0.0
            };
            // A claim on a device that isn't plugged in loads as is, inactive. Only an
            // track that plays notes claims a device.
            let claims_allowed =
                TrackKind::from_project_str(&td.kind).is_some_and(TrackKind::plays_notes);
            if !claims_allowed && !td.midi_claims.is_empty() {
                warnings.push(format!(
                    "Track \"{}\": its MIDI device claim was dropped (only a track that plays \
                     notes claims a device).",
                    self.tracks[idx].name
                ));
            }
            for claim in td.midi_claims.into_iter().filter(|_| claims_allowed) {
                let device = crate::midi::DeviceId::new(claim.device);
                let claims = &mut self.tracks[idx].midi_claims;
                if !claims.iter().any(|c| c.device == device) {
                    claims.push(crate::midi::routing::MidiClaim { device });
                }
            }
            let plays_clips =
                TrackKind::from_project_str(&td.kind).is_some_and(TrackKind::supports_sample_clips);
            if plays_clips && matches!(td.instrument, project::InstrumentData::Plugin { .. }) {
                // The clip player is their only sound source.
                ignored_samplers.push(idx + 1);
            } else if let project::InstrumentData::Plugin {
                plugin,
                sample_path,
            } = td.instrument
            {
                let source = source_from_data(&plugin.source);
                let sample_path_abs = sample_path.map(|rel| dir.join(rel));
                let saved_state = read_saved_state(
                    &dir,
                    &source,
                    plugin.state_path.as_deref(),
                    &format!("track {}: {}", idx + 1, plugin.display_name),
                    &mut warnings,
                );
                let mut sample_warnings = LoadWarnings::default();
                let had_state = saved_state.is_some();
                let owner = StateOwner::Instrument(self.tracks[idx].id);
                self.remember_loaded_state_path(owner, &source, &plugin);
                let loaded = self.try_load_instrument_onto_track(
                    idx,
                    &source,
                    &plugin.display_name,
                    &plugin.params,
                    sample_path_abs
                        .as_deref()
                        .map(|p| (p, &mut sample_warnings)),
                    saved_state.as_ref(),
                );
                if let (Ok(_), Some(handle)) = (&loaded, self.tracks[idx].slot.handle()) {
                    saved_bases.push((handle.controls.clone(), plugin.params.clone()));
                }
                if let Some(path) = &sample_path_abs {
                    let prefix = format!("track {}: {}", idx + 1, path.display());
                    warnings.extend_from(sample_warnings, &prefix);
                }
                match loaded {
                    Ok(true) => warnings.push(format!(
                        "track {}: {} refused its saved state; loaded its saved parameter values",
                        idx + 1,
                        plugin.display_name
                    )),
                    Ok(false) if had_state => {
                        self.report_unloaded_drum_pads(idx, &mut warnings);
                    }
                    Ok(false) => {}
                    Err(error) => {
                        // Kept in the slot, silent, so the project saves it back.
                        let missing = MissingPlugin::failed(
                            &source,
                            &plugin.display_name,
                            RemovedEffect {
                                params: plugin.params.clone(),
                                state: saved_state,
                            },
                            error,
                        );
                        warnings.push(format!(
                            "track {}: {} is missing ({}); kept in its slot",
                            idx + 1,
                            plugin.display_name,
                            missing.reason.describe()
                        ));
                        self.tracks[idx].slot = InstrumentSlot::Missing {
                            plugin: Arc::new(missing),
                            sample_path: sample_path_abs,
                        };
                    }
                }
            }
            let meter = self.time_sig();
            let Some(track) = self.tracks.get_mut(idx) else {
                continue;
            };
            if let Some(data) = td.groovebox {
                if track.groovebox.is_some() {
                    track.groovebox =
                        Some(project::groovebox_from_data(data, meter, &mut warnings));
                } else {
                    warnings.push(format!(
                        "track \"{}\": a Groovebox pattern on a track without the Groovebox; dropped",
                        track.name
                    ));
                }
            }
            track.color_override = color_from_data(td.color, &track.name, &mut warnings);
            let at = idx + 1;
            track.track.set_input_gain(level_from_data(
                td.input_volume,
                DEFAULT_VOLUME,
                VOLUME_MAX,
                (at, "input gain"),
                &mut warnings,
            ));
            track.track.set_input_pan(level_from_data(
                td.input_pan,
                DEFAULT_PAN,
                100.0,
                (at, "input pan"),
                &mut warnings,
            ));
            track.track.set_output_gain(level_from_data(
                td.output_volume,
                DEFAULT_VOLUME,
                VOLUME_MAX,
                (at, "volume"),
                &mut warnings,
            ));
            track.track.set_pan(level_from_data(
                td.pan,
                DEFAULT_PAN,
                100.0,
                (at, "pan"),
                &mut warnings,
            ));
            track.muted = td.muted;
            track.solo = td.solo;
            track.kind = TrackKind::from_project_str(&td.kind).unwrap_or_else(|| {
                warnings.push(format!(
                    "track {at}: unknown kind \"{}\", treated as an instrument",
                    td.kind
                ));
                TrackKind::Instrument
            });
            // Checked once the hierarchy is settled (`repair_heights`).
            track.height = height_from_data(td.height);
            track.folded = td.folded;
            track.height_before_fold = td.height_before_fold.map(height_from_data);
            let audio_input_data =
                project::audio_input_checked(audio_input_data, &track.name, &mut warnings);
            track.audio_input = audio_input_from_data(audio_input_data);
            track.hardware = match td.hardware {
                Some(data) if track.kind == TrackKind::Bus => {
                    crate::app_bus_hardware::hardware_from_data(data, &track.name, &mut warnings)
                }
                Some(_) => {
                    warnings.push(format!(
                        "track \"{}\": hardware on something that is not a Bus, dropped",
                        track.name
                    ));
                    None
                }
                None => None,
            };
            // A Samples track has no input knobs, so its stored ones must not act: neutral,
            // whatever the file says.
            if track.kind == TrackKind::Sample {
                // The input stage also colours the track's own clips, so a stored
                // non-neutral value changes how it sounds: say so.
                let (gain, pan) = (track.track.input_gain(), track.track.input_pan());
                let mut reset = Vec::new();
                if gain != DEFAULT_VOLUME {
                    reset.push(format!("Input gain {gain:.0} %"));
                }
                if pan != DEFAULT_PAN {
                    reset.push(format!("Input pan {pan:.0} %"));
                }
                if !reset.is_empty() {
                    warnings.push(format!(
                        "track \"{}\": {} is hidden on this kind of track and was reset to neutral, so it sounds different from when it was saved",
                        track.name,
                        reset.join(" and ")
                    ));
                }
                track.track.set_input_gain(DEFAULT_VOLUME);
                track.track.set_input_pan(DEFAULT_PAN);
            }
            if track.audio_input.is_some() {
                pending_input_reconnects.push(idx);
            }

            // Each library (midi_library/sample_library/automation_library)
            // finished loading above, before this track loop starts, so a
            // by-id reference to one can be checked inline here; references
            // to tracks wait below until every track exists.
            let events_before = audit.events;
            for mid in td.midi_instances {
                if !self.midi_library.iter().any(|c| c.id == mid.midi_id) {
                    warnings.push(format!(
                        "track {}: a MIDI clip placement pointing at a clip that no longer exists was dropped",
                        idx + 1
                    ));
                    continue;
                }
                let what = format!(
                    "track {}, MIDI clip {:?}",
                    idx + 1,
                    self.midi_library
                        .iter()
                        .find(|c| c.id == mid.midi_id)
                        .map_or("", |c| c.name.as_str())
                );
                let Some(placement) =
                    placement_from_data(mid.placement, &mut warnings, &mut audit, &what)
                else {
                    continue;
                };
                let id = adopt_id(mid.id, &mut taken_ids);
                track.midi_instances.push(MidiClipInstance {
                    id,
                    midi_id: mid.midi_id,
                    placement,
                });
            }
            let mut invalid_clip_fields = 0;
            let mut invalid_stretches = 0;
            for sd in td.sample_instances {
                if !self.sample_library.iter().any(|c| c.id == sd.sample_id) {
                    warnings.push(format!(
                        "track {}: a sample clip placement pointing at a sample that no longer exists was dropped",
                        idx + 1
                    ));
                    continue;
                }
                let what = format!(
                    "track {}, sample {:?}",
                    idx + 1,
                    self.sample_library
                        .iter()
                        .find(|c| c.id == sd.sample_id)
                        .map_or("", |c| c.name.as_str())
                );
                let Some(placement) =
                    placement_from_data(sd.placement, &mut warnings, &mut audit, &what)
                else {
                    continue;
                };
                let id = adopt_id(sd.id, &mut taken_ids);
                let (fade_in, fade_out, gain_db, invalid) = sample_clip_fields_from_data(&sd);
                invalid_clip_fields += usize::from(invalid);
                let (stretch, repaired) = stretch_from_data(sd.stretch);
                invalid_stretches += usize::from(repaired);
                track.sample_instances.push(SampleClipInstance {
                    id,
                    sample_id: sd.sample_id,
                    placement,
                    fade_in,
                    fade_out,
                    gain_db,
                    stretch,
                });
            }
            if invalid_stretches > 0 {
                warnings.push(format!(
                    "track {}: {invalid_stretches} sample clip(s) had a stretch ratio outside \
                     {}..={}, which was clamped or reset",
                    idx + 1,
                    crate::clip_mix::STRETCH_RATIO_RANGE.start(),
                    crate::clip_mix::STRETCH_RATIO_RANGE.end(),
                ));
            }
            if invalid_clip_fields > 0 {
                warnings.push(format!(
                    "track {}: {invalid_clip_fields} sample clip(s) had an invalid fade or gain, \
                     which was replaced by the default",
                    idx + 1
                ));
            }
            for ad in td.automation_instances {
                if !self.automation_library.iter().any(|c| c.id == ad.clip_id) {
                    warnings.push(format!(
                        "track {}: an automation clip placement pointing at a clip that no longer exists was dropped",
                        idx + 1
                    ));
                    continue;
                }
                let what = format!(
                    "track {}, automation clip {:?}",
                    idx + 1,
                    self.automation_library
                        .iter()
                        .find(|c| c.id == ad.clip_id)
                        .map_or("", |c| c.name.as_str())
                );
                let Some(placement) =
                    placement_from_data(ad.placement, &mut warnings, &mut audit, &what)
                else {
                    continue;
                };
                let id = adopt_id(ad.id, &mut taken_ids);
                track.automation_instances.push(AutomationClipInstance {
                    id,
                    clip_id: ad.clip_id,
                    placement,
                });
            }
            if audit.events > events_before {
                audit.tracks.push(idx);
            }
            if let Some(track) = self.tracks.get_mut(idx) {
                track.lost_targets = td
                    .lost_targets
                    .into_iter()
                    .flatten()
                    .map(|l| parameters::LostTarget {
                        name: l.name,
                        saved: Some(l.target),
                    })
                    .collect();
            }
            for target in td.automation_targets {
                match target {
                    Some(target) => pending_automation_targets.push((idx, target)),
                    None => warnings.push(format!(
                        "track {}: an automation target in a shape this version does not read was dropped",
                        idx + 1
                    )),
                }
            }
            pending_route_targets.push((idx, td.route_targets));

            if let Some(handle) = self.tracks.get(idx).map(|t| t.track.clone()) {
                for chain in handle.effect_chains() {
                    let (slots, off) = match chain.role() {
                        effects::EffectRole::Audio => (&td.effects, td.effects_off),
                        effects::EffectRole::Midi => (&td.midi_effects, td.midi_effects_off),
                    };
                    chain.set_enabled(!off);
                    for effect_data in slots {
                        let id = adopt_id(effect_data.id, &mut taken_ids);
                        let Some(slot) = self.load_effect_onto_chain(
                            chain,
                            effect_data,
                            id,
                            &dir,
                            &mut warnings,
                        ) else {
                            continue;
                        };
                        saved_bases
                            .push((slot.controls.clone(), effect_data.plugin.params.clone()));
                        if chain.role() == effects::EffectRole::Midi {
                            if effect_data.midi_source_track_id.is_some()
                                || effect_data.sidechain_source_track_id.is_some()
                            {
                                warnings.push(format!(
                                    "MIDI effect {}: takes no sidechain or MIDI source, cleared",
                                    effect_data.plugin.display_name
                                ));
                            }
                            continue;
                        }
                        if let Some(source) = effect_data.midi_source_track_id {
                            pending_midi_sources.push((slot.clone(), source));
                        }
                        if let Some(source) = effect_data.sidechain_source_track_id {
                            pending_sidechain_sources.push((slot, source));
                        }
                    }
                }
            }
            if let Some(data) = &td.frozen {
                self.load_frozen(idx, td.id, data, &dir, &mut warnings);
            }
        }

        for (owner_idx, route_data) in pending_route_targets {
            let original_count = route_data.len();
            let resolved: Vec<RouteEdge> = route_data
                .into_iter()
                .filter_map(|edge| {
                    let target = match edge.target {
                        project::RouteTargetData::Master => RouteTarget::Master,
                        project::RouteTargetData::Track { track_id } => {
                            RouteTarget::Track(*track_ids.get(&track_id)?)
                        }
                    };
                    Some(RouteEdge {
                        target,
                        gain: level_from_data(
                            edge.gain,
                            DEFAULT_VOLUME,
                            VOLUME_MAX,
                            (owner_idx + 1, "route gain"),
                            &mut warnings,
                        ),
                    })
                })
                .collect();
            if resolved.len() < original_count {
                warnings.push(format!(
                    "track {}: {} route(s) to a track that no longer exists were dropped",
                    owner_idx + 1,
                    original_count - resolved.len()
                ));
            }
            if let Some(track) = self.tracks.get_mut(owner_idx) {
                track.route_targets = resolved;
            }
        }
        // A routing loop (a hand-edited file) is broken where it closes.
        let mut kept_edges: Vec<(u64, u64)> = Vec::new();
        for (idx, track) in self.tracks.iter_mut().enumerate() {
            let before = track.route_targets.len();
            track.route_targets.retain(|edge| match edge.target {
                RouteTarget::Master => true,
                RouteTarget::Track(to) => {
                    let loops = crate::routing_graph::would_create_cycle(&kept_edges, track.id, to);
                    if !loops {
                        kept_edges.push((track.id, to));
                    }
                    !loops
                }
            });
            if track.route_targets.len() < before {
                warnings.push(format!(
                    "track {}: {} route(s) closing a routing loop were dropped",
                    idx + 1,
                    before - track.route_targets.len()
                ));
            }
        }

        if let Some(audio) = &self.audio {
            let master_effects = audio.master_effects.clone();
            master_effects.set_enabled(!project_file.master_effects_off);
            for effect_data in &project_file.master_effects {
                let id = adopt_id(effect_data.id, &mut taken_ids);
                if let Some(slot) = self.load_effect_onto_chain(
                    &master_effects,
                    effect_data,
                    id,
                    &dir,
                    &mut warnings,
                ) {
                    saved_bases.push((slot.controls.clone(), effect_data.plugin.params.clone()));
                    if let Some(source) = effect_data.midi_source_track_id {
                        pending_midi_sources.push((slot.clone(), source));
                    }
                    if let Some(source) = effect_data.sidechain_source_track_id {
                        pending_sidechain_sources.push((slot, source));
                    }
                }
            }
        }

        // Resolved only now, after every chain and Master's have loaded:
        // an effect-slot target needs its slot's fresh id.
        let saved_track = |saved: u64| track_ids.get(&saved).copied();
        for (owner_idx, target) in pending_automation_targets {
            let fate = self.resolve_target(&target, saved_track);
            let Some(track) = self.tracks.get_mut(owner_idx) else {
                continue;
            };
            match fate {
                parameters::TargetFate::Live(id) => track.automation_targets.push(id),
                // A lost target keeps its identity: it resolves again if its plugin returns.
                parameters::TargetFate::Waiting | parameters::TargetFate::Lost => {
                    if matches!(fate, parameters::TargetFate::Lost) {
                        warnings.push(format!(
                            "track {}: an automation target no longer resolves (its plugin or parameter is gone) and was disconnected",
                            owner_idx + 1
                        ));
                    }
                    track.lost_targets.push(parameters::LostTarget {
                        name: target.label(),
                        saved: Some(target),
                    });
                }
            }
        }

        let lanes = self.resolve_automation_tracks();
        self.mark_lane_coverage(&lanes);
        for (controls, params) in &saved_bases {
            crate::app_tracks::restore_adjusted_bases(controls, params);
        }

        for data in project_file.links {
            let Some(mode) = crate::midi_links::LinkMode::from_id(&data.mode) else {
                warnings.push(format!(
                    "a controller link on '{}' CC {} names the unknown mode '{}'; link dropped",
                    data.device, data.cc, data.mode
                ));
                continue;
            };
            let fate = data
                .target
                .as_ref()
                .map(|t| self.resolve_target(t, saved_track));
            let target = match fate {
                Some(parameters::TargetFate::Live(id)) => id,
                Some(fate) => {
                    if matches!(fate, parameters::TargetFate::Lost) {
                        warnings.push(format!(
                            "a controller link on '{}' CC {} no longer resolves (its plugin or parameter is gone); it is kept inactive",
                            data.device, data.cc
                        ));
                    }
                    self.lost_links.push(data);
                    continue;
                }
                None => {
                    warnings.push(format!(
                        "a controller link on '{}' CC {} has a target in a shape this version does not read; link dropped",
                        data.device, data.cc
                    ));
                    continue;
                }
            };
            // A device that isn't plugged in loads as is: `live_routes`
            // leaves it out until the device appears.
            self.links
                .push(crate::midi_links::ControllerLink::from_saved(
                    &data, mode, target,
                ));
        }
        self.links_dirty = true;

        for (slot, source) in pending_sidechain_sources {
            match track_ids.get(&source) {
                Some(id) => slot.set_sidechain_source(Some(*id)),
                None => {
                    // So a plugin following the choice agrees it has none.
                    slot.set_sidechain_source(None);
                    warnings.push(
                        "an effect's sidechain source track no longer exists; sidechain link dropped"
                            .to_string(),
                    );
                }
            }
        }

        for (slot, source) in pending_midi_sources {
            match track_ids.get(&source) {
                Some(id) => slot.set_midi_source(Some(*id)),
                None => warnings.push(format!(
                    "effect {}: MIDI source track {source} not found, cleared",
                    slot.display_name
                )),
            }
        }

        self.warn_about_missing_ports(&mut warnings);

        // A Recording track's input from a rope: its source must exist and still route here.
        for &idx in &pending_input_reconnects {
            let Some(saved) = self.tracks[idx]
                .audio_input
                .as_ref()
                .and_then(|b| b.source_track_id())
            else {
                continue;
            };
            let this = self.tracks[idx].id;
            let source = track_ids.get(&saved).copied();
            let name = self.tracks[idx].name.clone();
            match source {
                Some(source) if self.routes_between(source, RouteTarget::Track(this)) => {
                    if let Some(binding) = self.tracks[idx].audio_input.as_mut() {
                        binding.origin = InputOrigin::Track {
                            source_track_id: source,
                        };
                    }
                }
                Some(_) => {
                    warnings.push(format!(
                        "track {name}: the rope its input came from is gone; input cleared"
                    ));
                    self.tracks[idx].audio_input = None;
                }
                None => {
                    warnings.push(format!(
                        "track {name}: its input's source track {saved} not found; input cleared"
                    ));
                    self.tracks[idx].audio_input = None;
                }
            }
        }

        if !ignored_samplers.is_empty() {
            let tracks: Vec<String> = ignored_samplers.iter().map(|n| n.to_string()).collect();
            warnings.push(format!(
                "tracks {}: the hidden Sampler saved with a Sample or Recording track is ignored; \
                 the clip player plays its clips",
                tracks.join(", ")
            ));
        }

        // The hierarchy, now that every track exists; a broken one (a
        // hand-edited file) is reported and repaired, never kept.
        for (idx, parent, linked) in pending_hierarchy {
            let resolve = |saved: Option<u64>| saved.map(|id| track_ids.get(&id).copied());
            let (parent, linked) = (resolve(parent), resolve(linked));
            if parent == Some(None) {
                warnings.push(format!(
                    "track {}: its parent track doesn't exist; moved to the top level",
                    idx + 1
                ));
            }
            if linked == Some(None) {
                warnings.push(format!(
                    "track {}: the track it was linked to doesn't exist; now a free automation track",
                    idx + 1
                ));
            }
            let track = &mut self.tracks[idx];
            track.parent_id = parent.flatten();
            track.linked_to = linked.flatten();
        }
        self.resolve_hardware_ropes(&pending_ropes, &track_ids, &mut warnings);
        // Reconnects name tracks by position: by id across the reorder.
        let reconnect_ids: Vec<u64> = pending_input_reconnects
            .iter()
            .map(|&idx| self.tracks[idx].id)
            .collect();
        self.unlink_stale_bus_children(&mut warnings);
        for problem in crate::track_hierarchy::repair(&mut self.tracks, |t| t.name.clone()) {
            warnings.push(problem);
        }
        self.refresh_bus_children();
        self.align_take_inputs_with_buses();
        for problem in crate::track_layout::repair_heights(
            &mut self.tracks,
            &self.tracks_view.track_layout_config,
        ) {
            warnings.push(problem);
        }
        self.debug_check_hierarchy();
        self.stage_routes();
        if let Some(audio) = &self.audio {
            let handles: Vec<_> = self.tracks.iter().map(|t| t.track.clone()).collect();
            audio.set_track_order(&handles);
        }

        for id in reconnect_ids {
            if let Some(idx) = self.tracks.iter().position(|t| t.id == id) {
                self.reconnect_track_input(idx);
            }
        }

        self.load_tempo_row(
            project_file.tempo_row,
            &mut taken_ids,
            &mut warnings,
            &mut audit,
        );
        self.drop_misplaced_automation(&mut warnings);
        self.drop_overlong_placements(&mut warnings, &mut audit);
        self.pin_generated_instance_trims();
        self.point_frozen_dir_at(&dir);
        self.refresh_frozen_audio();
        self.recompute_daw_mutes();
        let home = crate::app_state::ProjectHome::for_opened(dir);
        if !home.is_unsaved() {
            let _ = crate::settings::remember_recent_project(home.dir());
        }
        self.save.home = home;
        self.settle_freezes();
        let changed = self.tracks_touched_by(&audit);
        self.mark_freezes_stale_for(&changed);
        audit.finish(&mut warnings);
        self.mark_saved();
        let issues = warnings.into_status_message("Project loaded with issues");
        let severity = if issues.is_some() {
            Severity::Warn
        } else {
            Severity::Info
        };
        let mut message = issues.unwrap_or_else(|| "Project ready.".to_string());
        if let Some(warning) = self.decoded_memory_line() {
            message.push(' ');
            message.push_str(&warning);
        }
        if leftover_cleaned > 0 {
            message.push_str(&format!(
                " Deleted {leftover_cleaned} cleaned-up sample file(s) a crash left behind."
            ));
        }
        self.status.set(severity, Some(message));
        Ok(())
    }

    /// The tempo row's placements and height. A placement of a missing clip, or of a knob
    /// clip, is dropped with a line: the row holds tempo and adjustment clips only.
    fn load_tempo_row(
        &mut self,
        data: Option<project::TempoRowData>,
        taken_ids: &mut std::collections::HashSet<u64>,
        warnings: &mut LoadWarnings,
        audit: &mut PlacementAudit,
    ) {
        let Some(data) = data else { return };
        self.tempo_row.height = height_from_data(data.height);
        self.tempo_row.shown = data.shown;
        for ad in data.instances {
            let Some(clip) = self.automation_library.iter().find(|c| c.id == ad.clip_id) else {
                warnings.push(
                    "tempo row: a placement pointing at a clip that no longer exists was dropped"
                        .to_string(),
                );
                continue;
            };
            if !clip.fits(&LaneOwner::TempoRow) {
                warnings.push(format!(
                    "tempo row: a knob clip ({:?}) cannot sit on the tempo row; its placement \
                     was dropped",
                    clip.name
                ));
                continue;
            }
            let what = format!("tempo row, clip {:?}", clip.name);
            let Some(placement) = placement_from_data(ad.placement, warnings, audit, &what) else {
                continue;
            };
            let id = adopt_id(ad.id, taken_ids);
            self.tempo_row.instances.push(AutomationClipInstance {
                id,
                clip_id: ad.clip_id,
                placement,
            });
        }
    }

    /// Drops the placements on track and MIDI-clip lanes whose clip is a tempo or adjustment
    /// clip (`automation::clip_fits`): a hand-edited file can name one there.
    fn drop_misplaced_automation(&mut self, warnings: &mut LoadWarnings) {
        let library = &self.automation_library;
        let misplaced = |inst: &AutomationClipInstance, owner: LaneOwner| {
            library
                .iter()
                .find(|c| c.id == inst.clip_id)
                .is_some_and(|c| !c.fits(&owner))
        };
        let mut dropped = 0;
        for (idx, track) in self.tracks.iter_mut().enumerate() {
            let before = track.automation_instances.len();
            track
                .automation_instances
                .retain(|i| !misplaced(i, LaneOwner::Track(idx)));
            dropped += before - track.automation_instances.len();
        }
        for clip in &mut self.midi_library {
            for lane in &mut clip.automation_lanes {
                let owner = LaneOwner::MidiLane {
                    midi_clip_id: clip.id,
                    target: lane.target,
                };
                let before = lane.instances.len();
                lane.instances.retain(|i| !misplaced(i, owner));
                dropped += before - lane.instances.len();
            }
        }
        if dropped > 0 {
            warnings.push(format!(
                "{dropped} tempo or adjustment clip placement(s) sat on a track or MIDI lane; \
                 they belong on the tempo row and were dropped"
            ));
        }
    }

    /// Drops every placement whose effective length, once the libraries are in, is over
    /// `MAX_PLACEMENT_BEATS` (a follow-the-clip placement of a huge library entry).
    fn drop_overlong_placements(
        &mut self,
        warnings: &mut LoadWarnings,
        audit: &mut PlacementAudit,
    ) {
        let ok = |len: f32| len.is_finite() && len <= MAX_PLACEMENT_BEATS;
        let (tempo, bar) = (self.tempo_bpm, self.bar_beats());
        for (idx, track) in self.tracks.iter_mut().enumerate() {
            let mut dropped = Vec::new();
            let midi = &self.midi_library;
            track.midi_instances.retain(|i| {
                let keep = ok(i.effective_length(midi, bar));
                if !keep {
                    dropped.push(format!("track {}, MIDI clip", idx + 1));
                }
                keep
            });
            let samples = &self.sample_library;
            let map = crate::tempo_map::TempoMap::flat(f64::from(tempo.max(1.0)));
            track.sample_instances.retain(|i| {
                let keep = ok(i.length_beats(samples, &map));
                if !keep {
                    dropped.push(format!("track {}, sample", idx + 1));
                }
                keep
            });
            let automation = &self.automation_library;
            track.automation_instances.retain(|i| {
                let keep = ok(i.effective_length(automation));
                if !keep {
                    dropped.push(format!("track {}, automation clip", idx + 1));
                }
                keep
            });
            if !dropped.is_empty() {
                audit.tracks.push(idx);
            }
            for what in dropped {
                audit.drop_line(warnings, &what, "its length is over the limit");
            }
        }
        let automation = &self.automation_library;
        let before = self.tempo_row.instances.len();
        self.tempo_row
            .instances
            .retain(|i| ok(i.effective_length(automation)));
        for _ in self.tempo_row.instances.len()..before {
            audit.drop_line(warnings, "tempo row", "its length is over the limit");
        }
        for clip in &mut self.midi_library {
            let automation = &self.automation_library;
            let before = clip
                .automation_lanes
                .iter()
                .map(|l| l.instances.len())
                .sum::<usize>();
            for lane in &mut clip.automation_lanes {
                lane.instances
                    .retain(|i| ok(i.effective_length(automation)));
            }
            let after = clip
                .automation_lanes
                .iter()
                .map(|l| l.instances.len())
                .sum::<usize>();
            for _ in after..before {
                audit.drop_line(
                    warnings,
                    &format!("MIDI clip {:?}, automation lane", clip.name),
                    "its length is over the limit",
                );
                audit.midi_ids.push(clip.id);
            }
        }
    }

    /// Ids of the tracks a load's drops and clamps touched: those whose own instances
    /// changed and those playing a library entry that changed.
    fn tracks_touched_by(&self, audit: &PlacementAudit) -> Vec<u64> {
        self.tracks
            .iter()
            .enumerate()
            .filter(|(idx, t)| {
                audit.tracks.contains(idx)
                    || t.midi_instances
                        .iter()
                        .any(|i| audit.midi_ids.contains(&i.midi_id))
                    || t.sample_instances
                        .iter()
                        .any(|i| audit.sample_ids.contains(&i.sample_id))
                    || t.automation_instances
                        .iter()
                        .any(|i| audit.automation_ids.contains(&i.clip_id))
            })
            .map(|(_, t)| t.id)
            .collect()
    }

    /// `f` on the plugin at `owner`: its source, its controls (none while it is missing) and
    /// whether it runs. `None` when the track or slot is gone.
    fn with_plugin_at<R>(
        &self,
        owner: parameters::ParameterOwner,
        f: impl FnOnce(&PluginSource, &[effects::EffectControl], bool) -> R,
    ) -> Option<R> {
        let slot = match owner {
            parameters::ParameterOwner::TrackStrip(_) => return None,
            parameters::ParameterOwner::Instrument(track_id) => {
                let track = self.tracks.iter().find(|t| t.id == track_id)?;
                return match &track.slot {
                    InstrumentSlot::Plugin(h) => Some(f(&h.source, &h.controls, true)),
                    InstrumentSlot::Missing { plugin, .. } => Some(f(&plugin.source, &[], false)),
                    InstrumentSlot::Empty => None,
                };
            }
            parameters::ParameterOwner::TrackEffect(track_id, slot_id) => self
                .tracks
                .iter()
                .find(|t| t.id == track_id)?
                .track
                .find_effect_slot(slot_id)?,
            parameters::ParameterOwner::MasterEffect(slot_id) => self
                .audio
                .as_ref()?
                .master_effects
                .snapshot()
                .iter()
                .find(|s| s.id == slot_id)?
                .clone(),
        };
        Some(f(&slot.source, &slot.controls, slot.missing.is_none()))
    }

    /// A parameter as the project file names it: tracks and effect slots by id, a plugin's
    /// parameter by its plugin and its own stable id (never its position); `None` when its
    /// track or slot is gone, or the control has no stable id. Automation targets and
    /// controller links share it.
    pub(crate) fn target_to_data(
        &self,
        target: parameters::ParameterId,
    ) -> Option<project::AutomationTargetData> {
        let parameters::ParameterId::PluginParam(owner, index) = target;
        if let parameters::ParameterOwner::TrackStrip(track_id) = owner {
            self.tracks.iter().any(|t| t.id == track_id).then_some(())?;
            let control = parameters::StripControl::from_index(index)?;
            return Some(project::AutomationTargetData::TrackStrip {
                track_id,
                control: control.name().to_string(),
            });
        }
        let (plugin, parameter) = self.with_plugin_at(owner, |source, controls, _| {
            (source.identity(), effects::stable_id_at(controls, index))
        })?;
        let parameter = parameter?;
        Some(match owner {
            parameters::ParameterOwner::Instrument(track_id) => {
                project::AutomationTargetData::Instrument {
                    track_id,
                    plugin,
                    parameter,
                }
            }
            parameters::ParameterOwner::TrackEffect(track_id, slot_id) => {
                project::AutomationTargetData::TrackEffect {
                    track_id,
                    slot_id,
                    plugin,
                    parameter,
                }
            }
            parameters::ParameterOwner::MasterEffect(slot_id) => {
                project::AutomationTargetData::MasterEffect {
                    slot_id,
                    plugin,
                    parameter,
                }
            }
            parameters::ParameterOwner::TrackStrip(_) => return None,
        })
    }

    /// The inverse of `target_to_data` and the one place a saved target is matched to a live
    /// parameter, at load and whenever a lost one is retried: the owner is found by id, the
    /// plugin there must be the one the target names, and the parameter is found by its stable
    /// id. Anything else is `Lost`, never another parameter. `track_id` maps a saved track id
    /// to this session's. Call it once every chain, Master's included, has loaded.
    pub(crate) fn resolve_target(
        &self,
        target: &project::AutomationTargetData,
        track_id: impl Fn(u64) -> Option<u64>,
    ) -> parameters::TargetFate {
        use project::AutomationTargetData as T;
        let (owner, plugin, parameter) = match target {
            T::TrackStrip {
                track_id: saved,
                control,
            } => {
                let fate = track_id(*saved)
                    .zip(parameters::StripControl::from_name(control))
                    .filter(|(id, control)| {
                        // A track without Input gain / Input pan (Samples) has no such knob.
                        self.tracks.iter().any(|t| {
                            t.id == *id
                                && (t.has_input_knobs()
                                    || !matches!(
                                        control,
                                        parameters::StripControl::InputGain
                                            | parameters::StripControl::InputPan
                                    ))
                        })
                    })
                    .map_or(parameters::TargetFate::Lost, |(id, control)| {
                        parameters::TargetFate::Live(parameters::ParameterId::PluginParam(
                            parameters::ParameterOwner::TrackStrip(id),
                            control.index(),
                        ))
                    });
                return fate;
            }
            T::Instrument {
                track_id: saved,
                plugin,
                parameter,
            } => {
                let Some(id) = track_id(*saved) else {
                    return parameters::TargetFate::Lost;
                };
                (
                    parameters::ParameterOwner::Instrument(id),
                    plugin,
                    parameter,
                )
            }
            T::TrackEffect {
                track_id: saved,
                slot_id,
                plugin,
                parameter,
            } => {
                let Some(id) = track_id(*saved) else {
                    return parameters::TargetFate::Lost;
                };
                (
                    parameters::ParameterOwner::TrackEffect(id, *slot_id),
                    plugin,
                    parameter,
                )
            }
            T::MasterEffect {
                slot_id,
                plugin,
                parameter,
            } => (
                parameters::ParameterOwner::MasterEffect(*slot_id),
                plugin,
                parameter,
            ),
        };
        self.with_plugin_at(owner, |source, controls, running| {
            if source.identity() != *plugin {
                parameters::TargetFate::Lost
            } else if !running {
                parameters::TargetFate::Waiting
            } else {
                effects::index_of_stable_id(controls, *parameter).map_or(
                    parameters::TargetFate::Lost,
                    |i| {
                        parameters::TargetFate::Live(parameters::ParameterId::PluginParam(owner, i))
                    },
                )
            }
        })
        .unwrap_or(parameters::TargetFate::Lost)
    }

    /// Writes `project.json` and the files it names, `tier` deciding how much (`SaveTier`).
    /// Manual copies referenced samples into `samples/` first, moves frozen files and notes
    /// the recent entry, and needs a project folder the user chose; Full and Model write into
    /// whatever folder the project lives in. Every tier regenerates the `.mid` files, and a
    /// plugin's state files are fetched by Manual and Full (Model asks no plugin), and only Manual copies the files they name in (`plugin_files`). `Ok(Some)`:
    /// saved, with what could not be copied (a missing file keeps its path).
    pub(crate) fn save_project(&mut self, tier: SaveTier) -> Result<Option<String>, String> {
        let dir = match (tier, self.save.home.saved()) {
            (SaveTier::Manual, None) => return Err("No project folder selected yet.".to_string()),
            _ => self.save.home.dir().to_path_buf(),
        };
        self.version_before_write();
        let started = std::time::Instant::now();
        let durability = durability_of(tier);
        let files = ProjectFiles::saving(
            &dir,
            std::mem::take(&mut self.plugin_file_copies),
            // The same rule as `write_project_with`'s `copies_media`.
            tier == SaveTier::Manual,
        );
        let written = files.run(|| self.write_project(&dir, durability, tier));
        self.plugin_file_copies = files.copies();
        written?;
        // This write holds every clip a finished take placed: the marker need not list them.
        self.save.marker.drop_placed_takes();
        self.sync_session_marker();
        self.version_after_write(tier);
        if tier == SaveTier::Manual {
            self.forget_recovered_suffix();
        }
        let took = started.elapsed();
        if took > crate::app_state::SLOW_SAVE {
            crate::app_state::frame_trace_log(&crate::app_state::slow_save_line(
                &format!("{tier:?}"),
                took,
                files.copied(),
            ));
        }
        Ok(files
            .take_warnings()
            .into_status_message("Project saved, with issues"))
    }

    /// `save_project` into `dir`, inside its `ProjectFiles` scope. Every file goes through
    /// `write_atomic`; `project.json` comes after the `.mid` and state files it names, and the
    /// sweeps after that, so a save that stops half-way leaves a project that still loads.
    fn write_project(
        &mut self,
        dir: &Path,
        durability: Durability,
        tier: SaveTier,
    ) -> Result<(), String> {
        // Taken out so the writer does not borrow `self` while the record is built from it.
        let mut autosave = std::mem::take(&mut self.save.autosave);
        let writer = SaveWriter {
            autosave: std::cell::RefCell::new(&mut autosave),
            durability,
            tier,
            fresh_paths: Default::default(),
        };
        let result = self.write_project_with(dir, &writer);
        let SaveWriter { fresh_paths, .. } = writer;
        let fresh = fresh_paths.into_inner();
        self.save.autosave = autosave;
        if result.is_ok() {
            let autosave = &mut self.save.autosave;
            autosave.revision += 1;
            autosave.failed = None;
            let pair = self.change_pair();
            if tier == SaveTier::Model {
                self.save.autosave.mark_model(self.ui_time, pair);
            } else {
                self.save.autosave.state_paths = fresh;
                self.mark_saved();
            }
        }
        result
    }

    fn write_project_with(&mut self, dir: &Path, w: &SaveWriter) -> Result<(), String> {
        let dir = dir.to_path_buf();
        // Only the user's own Save gathers the media into the folder; an autosave leaves
        // every file where it is.
        let copies_media = w.tier == SaveTier::Manual;
        for track in &mut self.tracks {
            match &mut track.slot {
                InstrumentSlot::Plugin(handle) if copies_media => {
                    let current = handle.sample_path.lock_ignore_poison().clone();
                    if let Some(path) = current {
                        if !project::is_in_samples_dir(&dir, &path)
                            && !source_is_missing(&path, &track.name)
                        {
                            let new_path =
                                project::copy_into_samples(&dir, &path, Durability::Synced)
                                    .map_err(|e| e.to_string())?;
                            *handle.sample_path.lock_ignore_poison() = Some(new_path);
                        }
                    }
                }
                // A file that is gone keeps its path: nothing running needs it.
                InstrumentSlot::Missing { sample_path, .. } if copies_media => {
                    if let Some(path) = sample_path.as_mut() {
                        if !project::is_in_samples_dir(&dir, path) && path.is_file() {
                            *path = project::copy_into_samples(&dir, path, Durability::Synced)
                                .map_err(|e| e.to_string())?;
                        }
                    }
                }
                InstrumentSlot::Plugin(_)
                | InstrumentSlot::Missing { .. }
                | InstrumentSlot::Empty => {}
            }
        }
        // Library entries live once project-wide, so copy each once.
        let staging = self.online().project_staging.clone();
        for clip in self.sample_library.iter_mut().filter(|_| copies_media) {
            // A sound downloaded for the project is filed under the name the user gave it
            // in the Project list, not the site's (Bram, 2026-10-30). Copied, not moved:
            // an undo step from before the save still names the staged file.
            if !project::is_in_samples_dir(&dir, &clip.path)
                && source_is_missing(&clip.path, &clip.name)
            {
                continue;
            }
            if clip.path.starts_with(&staging) {
                let samples = project::samples_dir(&dir);
                std::fs::create_dir_all(&samples).map_err(|e| e.to_string())?;
                let ext = clip
                    .path
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("wav");
                let target = project::free_sample_path(&samples, &clip.name, ext);
                crate::platform::fs::copy_atomic(&clip.path, &target, Durability::Synced)
                    .map_err(|e| e.to_string())?;
                clip.path = target;
            } else if !project::is_in_samples_dir(&dir, &clip.path) {
                clip.path = project::copy_into_samples(&dir, &clip.path, Durability::Synced)
                    .map_err(|e| e.to_string())?;
            }
        }
        if copies_media {
            self.save_frozen_files(&dir);
        }

        let midi_dir = dir.join("midi");
        std::fs::create_dir_all(&midi_dir).map_err(|e| e.to_string())?;

        let song_map = self.project_map();
        let mut midi_library_data = Vec::with_capacity(self.midi_library.len());
        // Every `.mid` this save writes, swept against disk below so a
        // renamed or deleted clip's file doesn't linger.
        let mut kept_midi_paths = std::collections::HashSet::new();
        for clip in &self.midi_library {
            let file_name = format!("{}_{}.mid", crate::names::file_stem(&clip.name), clip.id);
            let path = midi_dir.join(&file_name);
            let smf_notes: Vec<midi_file::SmfNote> =
                clip.notes.iter().map(midi_file::SmfNote::of).collect();
            // The id each note has after a reload (see `NoteExpressionData`).
            let mut load_order: Vec<usize> = (0..smf_notes.len()).collect();
            load_order.sort_by_key(|&i| midi_file::order_key(&smf_notes[i]));
            let mut loaded_id = std::collections::HashMap::new();
            for (rank, &i) in load_order.iter().enumerate() {
                loaded_id.insert(clip.notes[i].id, rank as u64 + 1);
            }
            let loop_beats = clip.loop_region().map(|r| (r.start, r.end));
            // The file carries the song's tempo from where the clip first sits, else from 0.
            let first_start = self
                .tracks
                .iter()
                .flat_map(|t| &t.midi_instances)
                .filter(|i| i.midi_id == clip.id)
                .map(|i| i.start_beat)
                .fold(f32::MAX, f32::min);
            let first_start = if first_start == f32::MAX {
                0.0
            } else {
                first_start
            };
            let (smf, lost) = midi_file::smf_bytes(
                &smf_notes,
                midi_file::ClipTempo::seen_from(&song_map, first_start),
                self.time_sig(),
                loop_beats,
            );
            w.write_if_changed(&path, &smf).map_err(|e| e.to_string())?;
            if let Some(lost) = lost {
                crate::plugin_files::warn(format!("{}: {lost}", clip.name));
            }
            // Canonicalized after writing, so the file exists.
            kept_midi_paths.insert(path.canonicalize().unwrap_or_else(|_| path.clone()));
            let automation_lanes = clip
                .automation_lanes
                .iter()
                .map(|lane| project::MidiAutomationLaneData {
                    target: match lane.target {
                        midi_clip::MidiAutomationTarget::Cc(number) => {
                            project::MidiAutomationTargetData::Cc { number }
                        }
                        midi_clip::MidiAutomationTarget::PitchBend => {
                            project::MidiAutomationTargetData::PitchBend
                        }
                        midi_clip::MidiAutomationTarget::ModWheel => {
                            project::MidiAutomationTargetData::ModWheel
                        }
                    },
                    instances: lane
                        .instances
                        .iter()
                        .map(|inst| project::AutomationInstanceData {
                            id: Some(inst.id),
                            clip_id: inst.clip_id,
                            placement: placement_to_data(&inst.placement),
                        })
                        .collect(),
                })
                .collect();
            midi_library_data.push(project::MidiLibraryData {
                id: clip.id,
                name: clip.name.clone(),
                midi_file: project::relative_to(&dir, &path),
                automation_lanes,
                generator: clip.generator.as_ref().map(project::generator_to_data),
                note_expressions: if clip.generator.is_some() {
                    Vec::new()
                } else {
                    project::note_expressions_to_data(&clip.notes, |n| loaded_id[&n.id])
                },
                // A generator clip has none (the loader drops one).
                performance: (clip.generator.is_none()
                    && clip.performance != Performance::new(clip.id))
                .then(|| project::performance_to_data(&clip.performance)),
                skips_midi_effects: clip.skips_midi_effects,
                pitch_view: (clip.pitch_view == midi_clip::PitchView::Scale)
                    .then(|| "scale".to_string()),
            });
        }
        let sample_library_data: Vec<project::SampleLibraryData> = self
            .sample_library
            .iter()
            .map(|clip| project::SampleLibraryData {
                id: clip.id,
                name: clip.name.clone(),
                color: clip.color_override.map(name_color::color_to_hex),
                path: project::relative_to(&dir, &clip.path),
                natural_length_secs: clip.natural_length_secs,
                tempo_bpm: clip.tempo_bpm,
            })
            .collect();

        let automation_library_data: Vec<project::AutomationLibraryData> = self
            .automation_library
            .iter()
            .map(|clip| project::AutomationLibraryData {
                id: clip.id,
                name: clip.name.clone(),
                domain: Some(clip.domain.project_str().to_string()),
                mode: Some(clip.mode.project_str().to_string()),
                // A generated clip's points are a stub, re-rendered on load.
                points: clip
                    .editable_points()
                    .iter()
                    .map(|p| project::AutomationPointData {
                        id: p.id,
                        time_beats: p.time_beats,
                        value: p.value,
                        tension: p.tension,
                    })
                    .collect(),
                length_beats: clip.length_beats,
                generator: clip.generator().map(project::lfo_to_data),
            })
            .collect();
        // Tracks by id, effect slots by position. A target whose
        // track/slot is gone is dropped.
        let has_track = |id: u64| self.tracks.iter().any(|t| t.id == id);
        // Same for a route's destination track.
        let route_targets_data = |route_targets: &[RouteEdge]| -> Vec<project::RouteEdgeData> {
            route_targets
                .iter()
                .filter_map(|edge| {
                    let target = match edge.target {
                        RouteTarget::Master => project::RouteTargetData::Master,
                        RouteTarget::Track(id) => has_track(id)
                            .then_some(project::RouteTargetData::Track { track_id: id })?,
                    };
                    Some(project::RouteEdgeData {
                        target,
                        gain: edge.gain,
                    })
                })
                .collect()
        };

        // Plugin states wait for the callback to deliver pending param
        // changes while it runs (`TrackHandle::save_instrument_state`).
        let heartbeat = self.audio.as_ref().map(|a| a.heartbeat_counter());
        let effect_chain_data = |chain: &effects::EffectChain| -> Vec<project::EffectSlotData> {
            chain
                .snapshot()
                .iter()
                .map(|slot| project::EffectSlotData {
                    id: Some(slot.id),
                    plugin: match &slot.missing {
                        Some(missing) => {
                            missing_to_data(w, &dir, missing, StateOwner::Effect(slot.id))
                        }
                        None => plugin_to_data(
                            w,
                            &dir,
                            &slot.source,
                            &slot.display_name,
                            &slot.controls,
                            StateOwner::Effect(slot.id),
                            || slot.save_state(heartbeat),
                        ),
                    },
                    bypassed: slot.is_bypassed(),
                    sidechain_source_track_id: slot.sidechain_source().filter(|&id| has_track(id)),
                    midi_source_track_id: slot.midi_source().filter(|&id| has_track(id)),
                })
                .collect()
        };
        let master_effects_data = self
            .audio
            .as_ref()
            .map(|a| effect_chain_data(&a.master_effects))
            .unwrap_or_default();

        let mut track_data = Vec::with_capacity(self.tracks.len());
        for track in &self.tracks {
            let midi_instances = track
                .midi_instances
                .iter()
                .map(|inst| project::MidiInstanceData {
                    id: Some(inst.id),
                    midi_id: inst.midi_id,
                    placement: placement_to_data(&inst.placement),
                })
                .collect();
            let sample_instances = track
                .sample_instances
                .iter()
                .map(|inst| project::SampleInstanceData {
                    id: Some(inst.id),
                    sample_id: inst.sample_id,
                    placement: placement_to_data(&inst.placement),
                    fade_in: clip_fade_to_data(&inst.fade_in),
                    fade_out: clip_fade_to_data(&inst.fade_out),
                    gain_db: inst.gain_db,
                    stretch: stretch_to_data(inst.stretch),
                })
                .collect();
            let automation_instances = track
                .automation_instances
                .iter()
                .map(|inst| project::AutomationInstanceData {
                    id: Some(inst.id),
                    clip_id: inst.clip_id,
                    placement: placement_to_data(&inst.placement),
                })
                .collect();

            let instrument = match &track.slot {
                InstrumentSlot::Empty => project::InstrumentData::Empty,
                InstrumentSlot::Missing {
                    plugin,
                    sample_path,
                } => project::InstrumentData::Plugin {
                    plugin: missing_to_data(w, &dir, plugin, StateOwner::Instrument(track.id)),
                    sample_path: sample_path.as_ref().map(|p| project::relative_to(&dir, p)),
                },
                InstrumentSlot::Plugin(handle) => project::InstrumentData::Plugin {
                    plugin: plugin_to_data(
                        w,
                        &dir,
                        &handle.source,
                        &handle.display_name,
                        &handle.controls,
                        StateOwner::Instrument(track.id),
                        || track.track.save_instrument_state(heartbeat),
                    ),
                    sample_path: handle
                        .sample_path
                        .lock_ignore_poison()
                        .as_ref()
                        .map(|p| project::relative_to(&dir, p)),
                },
            };

            track_data.push(project::TrackData {
                id: track.id,
                parent_id: track.parent_id,
                linked_to: track.linked_to,
                midi_claims: track
                    .midi_claims
                    .iter()
                    .map(|c| project::MidiClaimData {
                        device: c.device.as_str().to_string(),
                    })
                    .collect(),
                height: height_to_data(track.height),
                folded: track.folded,
                height_before_fold: track.height_before_fold.map(height_to_data),
                name: track.name.clone(),
                color: track.color_override.map(name_color::color_to_hex),
                input_volume: track.track.input_gain(),
                input_pan: track.track.input_pan(),
                output_volume: track.track.output_gain(),
                pan: track.track.pan(),
                muted: track.muted,
                solo: track.solo,
                kind: track.kind.as_project_str().to_string(),
                midi_instances,
                sample_instances,
                lost_targets: track
                    .lost_targets
                    .iter()
                    .filter_map(|l| {
                        Some(Some(project::LostTargetData {
                            target: l.saved.clone()?,
                            name: l.name.clone(),
                        }))
                    })
                    .collect(),
                automation_targets: track
                    .automation_targets
                    .iter()
                    .filter_map(|&t| self.target_to_data(t))
                    .map(Some)
                    .collect(),
                automation_instances,
                instrument,
                effects: effect_chain_data(&track.track.effects),
                effects_off: !track.track.effects.is_enabled(),
                midi_effects: effect_chain_data(&track.track.midi_effects),
                midi_effects_off: !track.track.midi_effects.is_enabled(),
                route_targets: route_targets_data(&track.route_targets),
                audio_input: audio_input_to_data(track.audio_input.as_ref()),
                hardware: track
                    .hardware()
                    .map(crate::app_bus_hardware::hardware_to_data),
                returns_from: track.returns_from,
                latency_base_frames: track.latency_base_frames,
                latency_trim: track.latency_trim,
                latency_measured_for: track.latency_measured_for,
                groovebox: track.groovebox.as_ref().map(project::groovebox_to_data),
                frozen: track.frozen.as_ref().map(crate::app_freeze::frozen_to_data),
            });
        }

        let project_file = project::ProjectFile {
            daw_version: project::DAW_VERSION.to_string(),
            revision: w.autosave.borrow().revision + 1,
            project_name: self.project_name.clone(),
            tempo_bpm: self.tempo_bpm,
            time_sig_num: self.time_sig_num,
            time_sig_den: self.time_sig_den,
            grid_division: self.grid_division,
            snap_enabled: self.snap_enabled,
            declick_clip_edges: self.declick_clip_edges,
            swing: self.swing.amount,
            key: Some(project::KeyData {
                root: self.key.0.into(),
                scale: crate::settings::StoredId::id(self.key.1).to_string(),
            }),
            count_in: project::CountInData {
                on_record: self.count_in.on_record,
                on_play: self.count_in.on_play,
                bars: self.count_in.bars,
            },
            follow: self.tracks_view.follow.to_key().to_string(),
            loop_range: self.song_loop.range.map(|r| project::LoopRangeData {
                start: r.start(),
                end: r.end(),
            }),
            master_volume: self.master_volume,
            master_pan: self.master_pan,
            midi_library: midi_library_data,
            sample_library: sample_library_data,
            automation_library: automation_library_data,
            tempo_row: (self.tempo_row.shown || !self.tempo_row.instances.is_empty()).then(|| {
                project::TempoRowData {
                    shown: self.tempo_row.shown,
                    height: height_to_data(self.tempo_row.height),
                    instances: self
                        .tempo_row
                        .instances
                        .iter()
                        .map(|inst| project::AutomationInstanceData {
                            id: Some(inst.id),
                            clip_id: inst.clip_id,
                            placement: placement_to_data(&inst.placement),
                        })
                        .collect(),
                }
            }),
            master_effects: master_effects_data,
            master_effects_off: self
                .audio
                .as_ref()
                .is_some_and(|a| !a.master_effects.is_enabled()),
            tracks: track_data,
            // An inactive link lost its target and is not saved; a loaded one that never
            // resolved (`lost_links`) goes back as the file had it.
            links: self
                .links
                .iter()
                .filter(|link| link.active)
                .filter_map(|link| {
                    Some(project::ControllerLinkData {
                        device: link.device.as_str().to_string(),
                        channel: link.channel,
                        cc: link.cc,
                        target: Some(self.target_to_data(link.target)?),
                        mode: link.mode.id().to_string(),
                        mode_overridden: link.mode_overridden,
                    })
                })
                .chain(self.lost_links.iter().cloned())
                .collect(),
        };

        // Every state file written this save must be listed here, or the sweep deletes it.
        let kept_plugin_state_paths: std::collections::HashSet<PathBuf> = project_file
            .master_effects
            .iter()
            .filter_map(|s| s.plugin.state_path.as_deref())
            .chain(project_file.tracks.iter().flat_map(|td| {
                td.instrument.state_path().into_iter().chain(
                    td.effects
                        .iter()
                        .chain(&td.midi_effects)
                        .filter_map(|s| s.plugin.state_path.as_deref()),
                )
            }))
            .map(|rel| {
                let p = dir.join(rel);
                p.canonicalize().unwrap_or(p)
            })
            .collect();

        let text = project::to_json(&project_file)?;
        let json_path = dir.join("project.json");
        if !w
            .autosave
            .borrow()
            .written
            .unchanged(&json_path, text.as_bytes())
        {
            project::write_text(&dir, &text, w.durability)?;
            w.autosave
                .borrow_mut()
                .written
                .record(&json_path, text.as_bytes());
        }
        // Only after project.json names the new files: removes what a rename, a deleted clip or
        // a replaced plugin left behind, and only files shaped like the ones the save writes.
        project::cleanup_unused_midi(&dir, &kept_midi_paths);
        // The Model tier named files it did not write, so it cannot tell which are unused.
        if w.tier != SaveTier::Model {
            project::cleanup_unused_plugin_state(&dir, &kept_plugin_state_paths);
        }
        if copies_media {
            let _ = crate::settings::remember_recent_project(&dir);
        }
        Ok(())
    }

    /// Every file a plugin's state names (a Drum Kit pad's sample), by
    /// saving each state once with `plugin_files` only listing.
    fn files_plugin_states_name(&self, dir: &Path) -> std::collections::BTreeSet<PathBuf> {
        let heartbeat = self.audio.as_ref().map(|a| a.heartbeat_counter());
        let files = ProjectFiles::listing(dir, self.plugin_file_copies.clone());
        files.run(|| {
            let chains = self
                .tracks
                .iter()
                .flat_map(|t| t.track.effect_chains())
                .chain(self.audio.as_ref().map(|a| &*a.master_effects));
            for chain in chains {
                for slot in chain.snapshot().iter() {
                    slot.save_state(heartbeat);
                }
            }
            for track in &self.tracks {
                if track.slot.handle().is_some() {
                    track.track.save_instrument_state(heartbeat);
                }
            }
        });
        files.named_files()
    }

    /// Every file the project in `dir` uses, canonicalized: what its plugin states name, each
    /// instrument's sample and the sample library's clips.
    pub(crate) fn files_in_use(&self, dir: &Path) -> std::collections::HashSet<PathBuf> {
        let mut keep = std::collections::HashSet::new();
        for file in self.files_plugin_states_name(dir) {
            if let Ok(c) = file.canonicalize() {
                keep.insert(c);
            }
        }
        for track in &self.tracks {
            let sample_path = match &track.slot {
                InstrumentSlot::Plugin(handle) => handle.sample_path.lock_ignore_poison().clone(),
                InstrumentSlot::Missing { sample_path, .. } => sample_path.clone(),
                InstrumentSlot::Empty => None,
            };
            if let Some(Ok(c)) = sample_path.map(|p| p.canonicalize()) {
                keep.insert(c);
            }
        }
        // Sample tracks reference `sample_library` directly, so those
        // paths must be kept too.
        for clip in &self.sample_library {
            if let Ok(c) = clip.path.canonicalize() {
                keep.insert(c);
            }
        }
        keep
    }

    /// Moves every file under `samples/` no track, library clip or plugin state
    /// references, and no kept version names, into `samples/.cleaned/`, as one undo step.
    /// Returns the count; a version that cannot be read skips the whole run (`Err`, the
    /// Status bar says so), since what it names is unknown.
    pub(crate) fn cleanup_unused_samples(&mut self) -> Result<usize, String> {
        let Some(dir) = self.save.home.saved().map(std::path::Path::to_path_buf) else {
            return Ok(0);
        };
        let keep = self.files_in_use(&dir);
        let unused = project::unused_samples(&dir, &keep);
        let unused = crate::app_versions::without_files_versions_name(&dir, unused)
            .map_err(|version| format!("Clean Up skipped: version {version} could not be read"))?;
        if unused.is_empty() {
            return Ok(0);
        }

        self.push_app_undo();
        let parked = project::park_samples(&dir, &unused);
        let count = parked.len();
        self.save.parked_samples.extend(parked);
        Ok(count)
    }

    /// Makes the files on disk match `target`, the parked list of the snapshot being
    /// restored: parked now but not in `target` go back to their original path, parked in
    /// `target` but not now go back into `.cleaned/`. A move that fails leaves the file
    /// where it is and says so in the Status bar.
    pub(crate) fn reconcile_parked_samples(&mut self, target: Vec<project::ParkedSample>) {
        if self.save.parked_samples == target {
            return;
        }
        let current = std::mem::take(&mut self.save.parked_samples);
        let mut result = Vec::new();
        let mut failed = Vec::new();
        for item in &current {
            if target.contains(item) {
                result.push(item.clone());
            } else if project::move_without_overwriting(&item.parked, &item.original).is_err() {
                failed.push(item.original.clone());
                result.push(item.clone());
            }
        }
        for item in target {
            if current.contains(&item) {
                continue;
            }
            if project::move_without_overwriting(&item.original, &item.parked).is_ok() {
                result.push(item);
            } else {
                failed.push(item.original);
            }
        }
        self.save.parked_samples = result;
        self.sample_dir_cache.clear();
        if !failed.is_empty() {
            let names: Vec<String> = failed
                .iter()
                .map(|p| {
                    p.file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_default()
                })
                .collect();
            self.status.error(format!(
                "Couldn't move {} (a file is in the way or it is gone).",
                names.join(", ")
            ));
        }
    }

    /// The undo history the parked files belong to ends: deletes `.cleaned/`.
    /// Returns how many files went.
    pub(crate) fn purge_parked_samples(&mut self) -> usize {
        // Every project a parked file came from, not only the current one: after a Save As
        // to a new folder the parked files still sit in the old project's `.cleaned/`.
        let mut dirs: Vec<PathBuf> = self
            .save
            .parked_samples
            .drain(..)
            .filter_map(|p| Some(p.parked.parent()?.parent()?.parent()?.to_path_buf()))
            .collect();
        dirs.extend(self.save.home.saved().map(std::path::Path::to_path_buf));
        dirs.sort();
        dirs.dedup();
        dirs.iter()
            .map(|dir| project::purge_cleaned_samples(dir))
            .sum()
    }

    /// Renames a sample file in place to `desired` (extension included),
    /// updating every `sample_path` and library `path` pointing at it.
    /// `Err` (nothing touched) if `desired` is empty, exists, or the
    /// rename fails. One app undo step (`rename_on_disk_with_undo`).
    pub(crate) fn rename_sample_file(
        &mut self,
        old_path: &Path,
        desired: &str,
    ) -> Result<(), String> {
        let desired = desired.trim();
        if desired.is_empty() {
            return Err("Name can't be empty.".to_string());
        }
        if !crate::is_reasonable_name(desired) {
            return Err("That isn't a usable file name.".to_string());
        }
        crate::names::refuse_as_file_name(desired).map_err(|why| format!("Name {why}."))?;
        let Some(parent) = old_path.parent() else {
            return Err("Can't rename this file.".to_string());
        };
        let new_path = parent.join(desired);
        if new_path == old_path {
            return Ok(());
        }
        if new_path.exists() {
            return Err(format!("{desired} already exists."));
        }
        self.rename_on_disk_with_undo(old_path, &new_path)?;
        for track in &mut self.tracks {
            if let InstrumentSlot::Plugin(handle) = &track.slot {
                let mut sample_path = handle.sample_path.lock_ignore_poison();
                if sample_path.as_deref() == Some(old_path) {
                    *sample_path = Some(new_path.clone());
                }
            }
        }
        for clip in &mut self.sample_library {
            if clip.path == old_path {
                clip.path = new_path.clone();
            }
        }
        Ok(())
    }

    /// Renames the sample folder `old_dir` in place to `desired`, updating
    /// every reference to a file under it, as `rename_sample_file` does for
    /// one file: tracks' `sample_path`, library clips' `path`, plus the
    /// Browser's selection, open folders and any library rooted inside
    /// it. Returns the new path. `Err` (nothing touched) for an empty or
    /// unusable name, a name that exists, a library root (whose display
    /// name is renamed instead), a folder holding the open project, or a
    /// failed rename.
    pub(crate) fn rename_sample_folder(
        &mut self,
        old_dir: &Path,
        desired: &str,
    ) -> Result<PathBuf, String> {
        let desired = desired.trim();
        if desired.is_empty() {
            return Err("Name can't be empty.".to_string());
        }
        if !crate::is_reasonable_name(desired) {
            return Err("That isn't a usable folder name.".to_string());
        }
        crate::names::refuse_as_file_name(desired).map_err(|why| format!("Name {why}."))?;
        if self.sample_libraries.iter().any(|l| l.root == old_dir) {
            return Err("Rename a library from its heading instead.".to_string());
        }
        if self
            .save
            .home
            .saved()
            .is_some_and(|p| p.starts_with(old_dir))
        {
            return Err("That folder holds the open project.".to_string());
        }
        let Some(parent) = old_dir.parent() else {
            return Err("Can't rename this folder.".to_string());
        };
        let new_dir = parent.join(desired);
        if new_dir == old_dir {
            return Ok(new_dir);
        }
        if new_dir.exists() {
            return Err(format!("{desired} already exists."));
        }
        self.rename_on_disk_with_undo(old_dir, &new_dir)?;
        let remap = |p: &Path| crate::ui::remap_path(p, old_dir, &new_dir);
        for track in &mut self.tracks {
            if let InstrumentSlot::Plugin(handle) = &track.slot {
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
        self.follow_sample_move(old_dir, &new_dir);
        Ok(new_dir)
    }

    /// Everything the Browser stores about a path that moved on disk (library roots, open
    /// folders, the selection) follows it; the one rule for a rename and for its undo and redo.
    pub(crate) fn follow_sample_move(&mut self, old: &Path, new: &Path) {
        let remap = |p: &Path| crate::ui::remap_path(p, old, new);
        let mut roots_moved = false;
        for library in &mut self.sample_libraries {
            if let Some(moved) = remap(&library.root) {
                library.root = moved;
                roots_moved = true;
            }
            library.remap_expanded(old, new);
        }
        if roots_moved {
            self.persist_sample_libraries();
        }
        if let Some(moved) = self.browser_selection.sample.as_deref().and_then(remap) {
            self.browser_selection.sample = Some(moved);
        }
    }
}

impl SlimphonicApp {
    /// A Drum Kit's pad samples live only in its `clap.state`, so a pad
    /// whose file is gone loads empty with nothing in `project.json` to
    /// check; the plugin reports which state paths it couldn't load.
    fn report_unloaded_drum_pads(&self, idx: usize, warnings: &mut LoadWarnings) {
        let unloaded = self
            .tracks
            .get(idx)
            .and_then(|t| {
                t.track
                    .with_clap_main_thread(|main| main.unloaded_drum_pads())
            })
            .unwrap_or_default();
        for (pad, path) in unloaded {
            let why = if Path::new(&path).exists() {
                "couldn't be loaded"
            } else {
                "not found"
            };
            warnings.push(format!(
                "track {}: Drum Kit pad {} sample {why}, pad left empty: {path}",
                idx + 1,
                pad + 1
            ));
        }
    }
}

/// Regression tests for the "loads what it can, reports the rest"
/// contract `open_project` is supposed to hold when project.json
/// contains a stale by-position or by-id reference (a hand-edit, or a
/// sibling file that failed to load) -- see
/// plans/20260924.UntrustedInputHardening.md. Each hand-edits a
/// freshly-saved, otherwise-valid project.json via `project::read`/
/// `project::write` rather than raw string patching, so the mutation
/// is precise and the rest of the file stays exactly what a real save
/// would have produced.
fn height_to_data(height: crate::track_layout::TrackHeight) -> project::TrackHeightData {
    use crate::track_layout::HeightState;
    use project::HeightStateData;
    project::TrackHeightData {
        state: match height.state {
            HeightState::Hidden => HeightStateData::Hidden,
            HeightState::Collapsed => HeightStateData::Collapsed,
            HeightState::Standard => HeightStateData::Standard,
            HeightState::Expanded => HeightStateData::Expanded,
        },
        expanded_multiple: height.expanded_multiple,
    }
}

/// A saved level (a gain or a pan) made usable: a hand-edited `1e999`
/// parses to infinity and would reach the audio thread as NaN, and a
/// value past the control's range is cut to it. Either is reported.
fn level_from_data(
    value: f32,
    default: f32,
    max: f32,
    (track, what): (usize, &str),
    warnings: &mut LoadWarnings,
) -> f32 {
    let fixed = if value.is_finite() {
        value.clamp(0.0, max)
    } else {
        default
    };
    if fixed != value {
        warnings.push(format!(
            "track {track}: {what} {value} isn't usable, set to {fixed}"
        ));
    }
    fixed
}

fn height_from_data(data: project::TrackHeightData) -> crate::track_layout::TrackHeight {
    use crate::track_layout::HeightState;
    use project::HeightStateData;
    crate::track_layout::TrackHeight {
        state: match data.state {
            HeightStateData::Hidden => HeightState::Hidden,
            HeightStateData::Collapsed => HeightState::Collapsed,
            HeightStateData::Standard => HeightState::Standard,
            HeightStateData::Expanded => HeightState::Expanded,
        },
        expanded_multiple: data.expanded_multiple,
    }
}

/// A saved loop range, validated like one made on the ruler
/// (`LoopRange::new`): one that isn't finite, starts before beat 0, ends
/// at or before its start or is too short is dropped with a warning.
fn loop_range_from_data(
    data: Option<project::LoopRangeData>,
    warnings: &mut LoadWarnings,
) -> Option<crate::loop_range::LoopRange> {
    let data = data?;
    let range = crate::loop_range::LoopRange::new(data.start, data.end);
    if range.is_none() {
        warnings.push(format!(
            "The loop range ({} to {} beats) isn't a usable range; dropped.",
            data.start, data.end
        ));
    }
    range
}

#[cfg(test)]
mod stale_reference_tests;

#[cfg(test)]
mod save_as_tests;

/// A CLAP plugin's full `clap.state` round-trips through a project, with
/// real plugin binaries: Vital (a third-party synth, skipped where it
/// isn't installed) and the bundled Drum Kit.
#[cfg(test)]
mod clap_state_project_tests;

#[cfg(test)]
mod collaboration_id_tests;
#[cfg(test)]
mod track_id_tests;

#[cfg(test)]
mod input_knob_tests;

/// Every format's saved state through one project file: what
/// `plugin_source::SavedPluginState` and `NativeGui::save_state` are for.
#[cfg(test)]
mod plugin_state_round_trip_tests;

#[cfg(test)]
mod saved_state_tests;

#[cfg(test)]
mod sample_clip_fields_tests;

#[cfg(test)]
mod tempo_range_tests;

#[cfg(test)]
mod song_key_tests;

#[cfg(test)]
mod clip_mode_tests;

#[cfg(test)]
mod project_map_tests;
