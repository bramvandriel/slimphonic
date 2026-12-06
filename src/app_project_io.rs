//! Project file I/O (new/open/save) plus the sample-folder housekeeping
//! that runs as part of saving.

use crate::app_state::{new_id, AutosaveState, SaveTier, Severity, StateOwner};
use crate::app_undo::RemovedEffect;
use crate::effects::SlotInput;
use crate::lane_owner::LaneOwner;
use crate::load_safety::LoadWarnings;
use crate::lock::LockIgnorePoison;
use crate::midi_performance::Performance;
use crate::missing_plugin::MissingPlugin;
use crate::platform::fs::Durability;
use crate::plugin_files::ProjectFiles;
use crate::plugin_source::{PluginSource, SavedPluginState};
use crate::project::pieces::{
    order_key, Clip, ClipBody, Lane, Machine, Master, Pieces, Song, Sound, TempoRowView,
    TrackMachine, TrackPieces,
};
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
mod package;
mod package_open;
#[cfg(test)]
mod path_tests;
mod pieces_io;
#[cfg(test)]
pub(crate) use pieces_io::write_song_for_tests;
#[cfg(test)]
mod pieces_io_tests;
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

/// The session's file knowledge a Save As rewrites on its way (`gather_media`, the plugin file
/// copies, `save_frozen_files`), put back as one when the save fails.
struct SaveAsRollback {
    library: Vec<(u64, PathBuf)>,
    instruments: Vec<(u64, Option<PathBuf>)>,
    file_copies: crate::plugin_files::FileCopies,
    freeze_dir: PathBuf,
    /// `version_before_write` ran against the attempt's folder, not the song's.
    versioned_open: bool,
}

/// Takes away what a failed Save As wrote into a folder it found empty (`existed`) or missing,
/// so the same folder can be chosen again.
fn remove_partial_folder(dir: &Path, existed: bool) {
    if !existed {
        let _ = std::fs::remove_dir_all(dir);
        return;
    }
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        let _ = if path.is_dir() {
            std::fs::remove_dir_all(path)
        } else {
            std::fs::remove_file(path)
        };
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

/// Gives a loaded slot the sources it was saved with. A pick whose track is not in the song
/// is kept (it may arrive); nothing listens to it until it resolves (`load_effect_onto_chain`
/// has already switched the plugin's follow-the-pick parameter off). A Bridge saved as
/// following has no pick of its own: a saved one is cleared. Returns whether a follow flag
/// sat on a slot that is no Bridge (dropped; the caller counts it).
fn adopt_picks(
    slot: &effects::EffectSlot,
    data: &project::EffectSlotData,
    warnings: &mut LoadWarnings,
) -> bool {
    let follows = data.follows_reference == Some(true);
    if follows && slot.bridge.is_some() && data.sidechain_source_track_id.is_some() {
        warnings.push(format!(
            "{}: follows the reference and also names a sidechain track; the pick is cleared",
            data.plugin.display_name
        ));
    } else if let Some(source) = data.sidechain_source_track_id {
        slot.set_source(SlotInput::Sidechain, Some(source));
    }
    if let Some(source) = data.midi_source_track_id {
        slot.set_source(SlotInput::Midi, Some(source));
    }
    match (&slot.bridge, data.follows_reference) {
        (Some(bridge), Some(follows)) => bridge.set_follows(follows),
        (None, Some(_)) => return true,
        _ => {}
    }
    false
}

/// One warning for the effects that carried a follow flag without being a Bridge.
fn warn_stray_follows(count: usize, warnings: &mut LoadWarnings) {
    if count > 0 {
        warnings.push(format!(
            "{count} effect(s) carry a Meter Bridge follow flag without being one; the flag is dropped"
        ));
    }
}

/// Refuses a song holding an id above `MAX_SAVED_ID` (in any key named `id` or ending in `_id`,
/// in any piece): Slimphonic never writes one, and remapping ids through every reference would
/// be a second loader. Nothing of the open project is touched.
fn refuse_oversized_ids(song: &project::SongRead) -> Result<(), String> {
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
    let pieces = (
        &song.song,
        &song.master,
        &song.machine,
        &song.tracks,
        &song.midi_library,
        &song.sample_library,
        &song.automation_library,
        &song.tempo_row,
    );
    let value = serde_json::to_value(pieces).map_err(|e| e.to_string())?;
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
    let path = crate::load_safety::project_file_path(dir, state_path?, false, owner, warnings)?;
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

/// The read phase of an open: `dir`'s pieces, parsed and checked, nothing applied.
/// Revert runs it on a version first, so a version this build cannot open is refused untouched.
pub(crate) fn read_project_dir(
    files: &std::rc::Rc<ProjectFiles>,
    dir: &std::path::Path,
) -> Result<project::SongRead, String> {
    crate::load_safety::load_guarded(|| {
        files.run(|| {
            let song = project::read_song(dir)?;
            refuse_oversized_ids(&song)?;
            Ok(song)
        })
    })
}

/// One loaded plugin's record, its saved state (if any) written to
/// `<project>/<folder>/<hash>.<extension>`. A failed write leaves
/// `state_path` empty, like a plugin that keeps none: the plugin then
/// reloads from its parameter values. The Model tier asks no plugin for its state: the
/// record names the file the last Full or Manual write made.
fn plugin_to_data(
    w: &SaveWriter,
    folder: &str,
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
        state().and_then(|state| write_state_file(w, folder, &state))
    };
    w.remember_state_path(owner, source, state_path.as_ref());
    plugin_data(source, display_name, params, state_path)
}

/// `plugin_to_data` for a plugin that is not running: its record is the
/// `MissingPlugin`'s, state file included, byte for byte (written on every tier: it costs a
/// hash, and no plugin is asked).
fn missing_to_data(
    w: &SaveWriter,
    folder: &str,
    plugin: &MissingPlugin,
    owner: StateOwner,
) -> project::PluginData {
    let state_path = plugin
        .saved
        .state
        .as_ref()
        .and_then(|state| write_state_file(w, folder, state));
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

/// Writes a plugin's saved state into `<project>/<folder>/` under its content name and returns
/// its path relative to `dir`, for `PluginData::state_path`. `None` on a write failure.
fn write_state_file(w: &SaveWriter, folder: &str, state: &SavedPluginState) -> Option<String> {
    let bytes = state.encode();
    let name = project::pieces::write_content_named(
        &w.dir.join(folder),
        &bytes,
        state.file_extension(),
        w.durability,
    )
    .ok()?;
    Some(format!("{folder}/{name}"))
}

/// The files of one save: writes through `write_atomic`, skipping a file whose bytes are what
/// the last save wrote. Shared by the closures that build the plugin records, hence the
/// `RefCell`s.
struct SaveWriter<'a> {
    /// The song folder this save writes into.
    dir: PathBuf,
    autosave: std::cell::RefCell<&'a mut AutosaveState>,
    durability: Durability,
    tier: SaveTier,
    /// What this write copies into the project (`Gather`).
    gather: crate::plugin_files::Gather,
    /// The state files this write names, becoming `state_paths` when a Full or Manual write
    /// succeeds.
    fresh_paths: std::cell::RefCell<crate::app_state::StatePaths>,
}

impl SaveWriter<'_> {
    fn write_if_changed(&self, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        if self.autosave.borrow().written.unchanged(path, bytes) {
            return Ok(());
        }
        self.write_recorded(path, bytes)
    }

    /// `write_if_changed` for a file of this machine outside the song folder.
    fn write_outside_song(&self, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        if self.autosave.borrow().written.unchanged(path, bytes) {
            return Ok(());
        }
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        self.write_recorded(path, bytes)
    }

    fn write_recorded(&self, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        crate::platform::fs::write_atomic(path, bytes, self.durability)?;
        self.autosave.borrow_mut().written.record(path, bytes);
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

/// The one rule for a copy "Collect samples" makes: a copy that worked gives its path. One that
/// failed is a hard error when its source is in a folder this save removes on success (nothing
/// else would hold the file); otherwise a warning, and the item keeps the source's path.
fn collected<E: std::fmt::Display>(
    gather: &crate::plugin_files::Gather,
    source: &Path,
    owner: &str,
    copy: Result<PathBuf, E>,
) -> Result<PathBuf, String> {
    match copy {
        Ok(copied) => {
            crate::plugin_files::note_copy(source, &copied);
            Ok(copied)
        }
        Err(e) if gather.owns(source) => Err(e.to_string()),
        Err(e) => {
            crate::plugin_files::warn(format!(
                "{owner}: {} could not be copied into the project ({e}); it stays where it is",
                source.display()
            ));
            Ok(source.to_path_buf())
        }
    }
}

/// Copies the clips of the song folder `old` that the session does not hold (the load left them
/// alone), with the files their manifests name, into `new`: a Save As that deletes `old` would
/// lose them.
fn carry_left_alone_clips(
    old: &Path,
    new: &Path,
    in_session: &std::collections::HashSet<u64>,
) -> Result<(), String> {
    let mut warnings = LoadWarnings::default();
    for file in project::pieces::song_files(old, &mut warnings) {
        let id = file
            .file_stem()
            .and_then(|s| s.to_str()?.parse::<u64>().ok());
        if !file.starts_with("clips") || id.is_none_or(|id| in_session.contains(&id)) {
            continue;
        }
        let to = new.join(&file);
        let copied = to.parent().map_or(Ok(()), std::fs::create_dir_all);
        copied
            .and_then(|()| std::fs::copy(old.join(&file), &to).map(drop))
            .map_err(|e| format!("{}: {e}", file.display()))?;
    }
    Ok(())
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
    /// Refuses a folder that has anything in it (unless it is this project's own) and a file
    /// of that name (`pieces::save_as_refusal`), so a Save As can never overwrite or mix with
    /// another project. The song is called after the folder; `Ok` as for `save_project`.
    #[cfg(test)]
    pub(crate) fn save_project_as(&mut self, dir: PathBuf) -> Result<Option<String>, String> {
        self.save_project_as_into(dir, None, None)
    }

    /// `save_project_as`; with `package` the song is written into the working folder `dir` and
    /// packed into that file (`package.rs`), and the home becomes the package's. A failure at
    /// either step leaves the home, the id, the name and the baseline as they were. The song
    /// is called `name` as typed (trimmed, without the extension), else after the folder; only
    /// the folder's own name is made safe, so reopening shows the folder's name.
    pub(crate) fn save_project_as_into(
        &mut self,
        dir: PathBuf,
        package: Option<PathBuf>,
        name: Option<&str>,
    ) -> Result<Option<String>, String> {
        if let Some(reason) = self.recording_blocks_reason() {
            return Err(reason.to_string());
        }
        let is_current = self.save.home.saved() == Some(dir.as_path());
        if let Some(refusal) = self.read_only_refusal().filter(|_| is_current) {
            return Err(refusal);
        }
        // What a failed attempt may take away again: only a folder this attempt found empty or
        // missing (`Some(true)`: it was there).
        let fresh_folder = (!is_current)
            .then(|| match std::fs::read_dir(&dir) {
                Ok(mut entries) => entries.next().is_none().then_some(true),
                Err(_) => Some(false),
            })
            .flatten();
        let attempt_dir = dir.clone();
        let leaving = (!is_current).then(|| self.save.home.dir().to_path_buf());
        let refusal = match &package {
            Some(package) => project::pieces::save_as_package_refusal(package, &dir, is_current),
            None => project::pieces::save_as_refusal(&dir, is_current),
        };
        if let Some(reason) = refusal {
            return Err(reason);
        }
        let previous_name = std::mem::replace(
            &mut self.project_name,
            name.map_or_else(
                || project::pieces::shown_folder_name(package.as_deref().unwrap_or(&dir)),
                |typed| project::pieces::shown_project_name(typed).to_string(),
            ),
        );
        let previous_written = self.save.autosave.written_pairs();
        let previous_takes = self.save.marker.takes.clone();
        // A package left for another home keeps its working folder unless it is up to date.
        let old_working = if is_current {
            None
        } else {
            self.working_to_leave()
        };
        // A copy in another folder is another song, with its own id.
        let previous_id = self.save.project_id;
        let rollback = self.save_as_rollback();
        // What the old folder's files taught the autosave waits here: a failed save puts it
        // back, so the next save still tombstones what was deleted meanwhile.
        let old_files = (!is_current).then(|| self.save.autosave.take_files());
        if !is_current {
            self.save.project_id = crate::app_state::new_project_id();
        }
        let hidden = match &self.save.home {
            crate::app_state::ProjectHome::Unsaved(old) => Some(old.clone()),
            crate::app_state::ProjectHome::Saved(_)
            | crate::app_state::ProjectHome::Package { .. } => None,
        };
        // A failed save leaves the home it had: the hidden folder still holds the files.
        let home = match package {
            Some(package) => crate::app_state::ProjectHome::Package {
                package,
                working: dir,
            },
            None => crate::app_state::ProjectHome::Saved(dir),
        };
        let previous = std::mem::replace(&mut self.save.home, home);
        // A failed copy fails the Save As before anything is deleted.
        let kept = match &leaving {
            Some(old) => carry_left_alone_clips(old, self.save.home.dir(), &self.loaded_clip_ids()),
            None => Ok(()),
        };
        let result = kept.and_then(|()| {
            self.save_project_from(
                SaveTier::Manual,
                leaving.as_deref().map(|dir| (dir, previous_id)),
            )
        });
        if result.is_ok() {
            self.leave_safe_mode();
            self.undo.clear_history();
        }
        match (&result, hidden) {
            // Everything was copied or moved in by the save.
            (Ok(_), Some(old)) => {
                let _ = std::fs::remove_dir_all(old);
            }
            (Ok(_), None) => self.remove_working_folder(old_working),
            (Err(_), _) => {
                if let Some(existed) = fresh_folder {
                    remove_partial_folder(&attempt_dir, existed);
                }
                if !is_current {
                    project::pieces::forget_machine(&attempt_dir, self.save.project_id);
                }
                self.restore_after_failed_save_as(rollback);
                self.save.autosave.restore_written_pairs(previous_written);
                if let Some(files) = old_files {
                    self.save.autosave.restore_files(files);
                }
                self.save.home = previous;
                self.save.project_id = previous_id;
                self.project_name = previous_name;
                // The marker on disk names the folder this attempt removed.
                self.save.marker.takes = previous_takes;
                self.sync_session_marker();
            }
        }
        result
    }

    /// The ids of the clips in the three libraries.
    fn loaded_clip_ids(&self) -> std::collections::HashSet<u64> {
        (self.midi_library.iter().map(|c| c.id))
            .chain(self.sample_library.iter().map(|c| c.id))
            .chain(self.automation_library.iter().map(|c| c.id))
            .collect()
    }

    /// `live` without the Clip pieces the libraries do not hold: a save neither rewrites nor
    /// tombstones such a clip, whose file the load left alone.
    pub(crate) fn only_loaded_clips(
        &self,
        mut live: std::collections::HashSet<project::pieces::PieceName>,
    ) -> std::collections::HashSet<project::pieces::PieceName> {
        let loaded = self.loaded_clip_ids();
        live.retain(
            |name| !matches!(name, project::pieces::PieceName::Clip(id) if !loaded.contains(id)),
        );
        live
    }

    /// What a Save As changes in the session before it can fail.
    fn save_as_rollback(&self) -> SaveAsRollback {
        let instruments = self.tracks.iter().map(|track| {
            let path = match &track.slot {
                InstrumentSlot::Plugin(handle) => handle.sample_path.lock_ignore_poison().clone(),
                InstrumentSlot::Missing { sample_path, .. } => sample_path.clone(),
                InstrumentSlot::Empty => None,
            };
            (track.id, path)
        });
        SaveAsRollback {
            library: self
                .sample_library
                .iter()
                .map(|clip| (clip.id, clip.path.clone()))
                .collect(),
            instruments: instruments.collect(),
            file_copies: self.plugin_file_copies.clone(),
            freeze_dir: self.freeze.dir.clone(),
            versioned_open: self.save.autosave.versioned_open,
        }
    }

    /// Puts back everything `save_as_rollback` noted, so a failed Save As leaves the session
    /// naming the files it named before.
    fn restore_after_failed_save_as(&mut self, rollback: SaveAsRollback) {
        for (id, path) in rollback.library {
            if let Some(clip) = self.sample_library.iter_mut().find(|c| c.id == id) {
                clip.path = path;
            }
        }
        for (id, path) in rollback.instruments {
            let Some(track) = self.tracks.iter_mut().find(|t| t.id == id) else {
                continue;
            };
            match &mut track.slot {
                InstrumentSlot::Plugin(handle) => *handle.sample_path.lock_ignore_poison() = path,
                InstrumentSlot::Missing { sample_path, .. } => *sample_path = path,
                InstrumentSlot::Empty => {}
            }
        }
        self.plugin_file_copies = rollback.file_copies;
        self.freeze.dir = rollback.freeze_dir;
        self.save.autosave.versioned_open = rollback.versioned_open;
    }

    /// Deletes an unsaved project's hidden folder: the user chose not to keep it.
    pub(crate) fn discard_unsaved_home(&self) {
        if let crate::app_state::ProjectHome::Unsaved(dir) = &self.save.home {
            project::pieces::forget_machine(dir, self.save.project_id);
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
        // Editors first: a plugin editor is hidden before its plugin drops. Pinned ones go
        // too: the project they belong to is gone.
        self.close_all_editors();
        self.reset_ab();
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
        self.routing
            .borrow_mut()
            .set_removed(Vec::new(), Vec::new());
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
        self.save.project_id = crate::app_state::new_project_id();
        self.freeze.set_scratch(crate::app_freeze::frozen_dir_of(
            self.save.home.dir(),
            self.save.project_id,
        ));
        self.save.clear_baseline();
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
        self.save.samples = crate::settings::load_samples_choice();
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

    /// Loads a project from `dir` (must hold a `song.json`), replacing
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
        self.open_project_in(dir, None)
    }

    /// The folder open: `package` makes the home the package's, with the unpack's warnings
    /// joining the load's own.
    fn open_project_in(
        &mut self,
        dir: PathBuf,
        package: Option<package_open::PackageOpen>,
    ) -> Result<(), String> {
        // A plugin's state names the files a save copied in relative to the folder.
        let files = ProjectFiles::opening(&dir);
        // Reading changes nothing, so its failure leaves the open project as it was; a failed
        // apply has already cleared it and leaves a blank one, never a half-loaded session
        // tied to the old folder.
        let read = read_project_dir(&files, &dir);
        let opened = read.and_then(|song| {
            crate::load_safety::load_guarded(|| {
                files.run(|| self.apply_project(dir, song, package))
            })
            .inspect_err(|_| self.reset_to_blank_project())
        });
        if opened.is_ok() {
            // The one decision point: before takes are recovered into the song, read-only or not.
            self.sync_presence();
            self.save.marker.takes.clear();
            // The automatic reopen (its marker is already in `stale`) words the takes itself.
            if self.save.marker.stale.is_empty() {
                if let Some(note) = self.recover_waiting_takes() {
                    let label = crate::app_session_marker::project_label(self.save.home.dir());
                    self.status.warn(format!("{label}: {note}"));
                }
            }
            self.sync_session_marker();
        }
        opened
    }

    /// The apply phase of an open: clears the session and builds the song's pieces into it.
    fn apply_project(
        &mut self,
        dir: PathBuf,
        song: project::SongRead,
        package: Option<package_open::PackageOpen>,
    ) -> Result<(), String> {
        let project::SongRead {
            song,
            master,
            machine,
            tracks,
            midi_library,
            sample_library,
            automation_library,
            tempo_row,
            live,
            removed,
            removed_clips,
            warnings: read_warnings,
        } = song;
        let Song {
            format_version: _,
            project_id,
            project_name,
            tempo_bpm,
            time_sig_num,
            time_sig_den,
            swing,
            key,
            declick_clip_edges,
            samples_choice,
            tempo_instances: _,
            tempo_clips: _,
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
            tempo_row: _,
            tracks: _,
        } = machine;
        // One instance for the whole load, flushed once at the end into
        // `self.status` -- every sub-step below records into
        // this instead of writing `status` directly, so several
        // problems in one project don't overwrite each other down to
        // just the last one (see load_safety.rs's own doc comment).
        let mut warnings = read_warnings;
        let mut stray_follows = 0;
        let package = package.map(|open| {
            let shown = project::pieces::shown_folder_name(&open.package);
            warnings.extend_from(open.warnings, &shown);
            open.package
        });
        let mut audit = PlacementAudit::default();
        let mut taken_ids = std::collections::HashSet::new();

        self.clear_previous_project();
        self.routing
            .borrow_mut()
            .set_removed(removed, removed_clips);
        let tracked = self.save.parked_samples.len();
        let old_dir = self.save.home.saved().map(std::path::Path::to_path_buf);
        let purged = self.purge_parked_samples();
        // A crash left these behind: nothing can undo them any more.
        let leftover_cleaned = if old_dir.as_deref() == Some(dir.as_path()) {
            purged.saturating_sub(tracked)
        } else if project::presence::others(
            &dir,
            self.save.marker.nonce,
            &mut Default::default(),
            &mut Default::default(),
        )
        .is_empty()
        {
            project::purge_cleaned_samples(&dir)
        } else {
            0
        };
        self.undo.undo_stack.clear();
        self.undo.redo_stack.clear();
        #[cfg(test)]
        failed_load_tests::panic_if_armed();

        self.project_name = match &package {
            Some(package) => project::pieces::shown_folder_name(package),
            None => project_name,
        };
        self.save.project_id = project_id;
        // Before the tracks load: a frozen track reads its file from this machine's folder.
        self.point_frozen_dir_at(&dir);
        self.save.autosave.live = live;
        self.tempo_bpm = song_tempo_from_data(tempo_bpm, &mut warnings);
        self.offer_project_tempo_to_link();
        let meter = TimeSignature::new(time_sig_num, time_sig_den);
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
        self.grid_division = grid_division;
        self.snap_enabled = snap_enabled;
        self.declick_clip_edges = declick_clip_edges;
        self.save.samples = samples_choice;
        self.swing = crate::swing::Swing::STRAIGHT
            .with_amount(swing)
            .unwrap_or_else(|| {
                warnings.push(format!("swing {} is not a number; straight", swing));
                crate::swing::Swing::STRAIGHT
            });
        if swing.is_finite() && self.swing.amount != swing {
            warnings.push(format!(
                "swing {} % is out of range; {} %",
                swing, self.swing.amount
            ));
        }
        self.key = song_key_from_data(key.as_ref(), &mut warnings);
        self.count_in = crate::app_follow::CountIn {
            on_record: count_in.on_record,
            on_play: count_in.on_play,
            bars: count_in.bars.clamp(1, 2),
        };
        self.tracks_view.follow = crate::app_follow::FollowMode::from_key(&follow);
        self.tracks_view.follow_animation = None;
        self.song_loop = crate::loop_range::SongLoop {
            range: loop_range_from_data(loop_range, &mut warnings),
            ..Default::default()
        };
        self.reset_transport_for_project();
        self.master_volume = master_volume;
        self.master_pan = master_pan;

        for mld in midi_library {
            let abs = crate::load_safety::project_file_path(
                &dir,
                &mld.midi_file,
                false,
                &format!("MIDI clip {:?}", mld.name),
                &mut warnings,
            );
            let automation_lanes_data = mld.automation_lanes;
            let note_expressions_data = mld.note_expressions;
            let performance_data = mld.performance;
            let meter = self.time_sig();
            // A refused path was already reported: nothing is read.
            let smf = abs.as_deref().map(midi_file::read_smf);
            let shown = abs.map(|p| p.display().to_string()).unwrap_or_default();
            let mut clip = match (mld.generator, smf) {
                // Built from its parameters first: the `.mid` is only an
                // export of the notes and never gates the clip.
                (Some(data), smf) => {
                    match smf {
                        Some(Ok((_, smf_warnings))) => warnings.extend_from(smf_warnings, &shown),
                        Some(Err(e)) => warnings.push(format!("{shown}: failed to load ({e})")),
                        None => {}
                    }
                    let mut clip = midi_clip::MidiClip::new(mld.id, mld.name);
                    clip.show_piano_roll = false;
                    clip.generator = Some(project::generator_from_data(data, &mut warnings));
                    clip.rerender_generator(meter);
                    clip
                }
                (None, Some(Ok((contents, smf_warnings)))) => {
                    warnings.extend_from(smf_warnings, &shown);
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
                (None, Some(Err(e))) => {
                    warnings.push(format!("{shown}: failed to load ({e})"));
                    continue;
                }
                (None, None) => continue,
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

        for sld in sample_library {
            // A refused entry is dropped; its placements stay and wait (`collab::resolve`).
            let Some(abs_path) = crate::load_safety::project_file_path(
                &dir,
                &sld.path,
                true,
                &format!("sample {:?}", sld.name),
                &mut warnings,
            ) else {
                continue;
            };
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

        for ald in automation_library {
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
                    "automation clip {:?}: no clip mode (saved by an older version), \
                     the clip was dropped; its placements wait",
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
                    "{} {} clip {:?} carried an LFO-macher; the clip was dropped; its placements wait",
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
        // A clip the load refused (a missing `.mid`, a refused path, an unknown domain) is not
        // the session's: its file stays as it is, and a save neither rewrites nor tombstones it.
        let live = std::mem::take(&mut self.save.autosave.live);
        self.save.autosave.live = self.only_loaded_clips(live);

        // Every cross-reference names a track by its saved id, which the track keeps. Another
        // track in the file that claimed it first leaves this one a new id; `track_ids` maps
        // the saved id to the first.
        let mut track_ids: std::collections::HashMap<u64, u64> = std::collections::HashMap::new();
        // The hierarchy names tracks that may not exist yet while loading;
        // recorded here (saved ids) and resolved once every track exists.
        let mut pending_hierarchy: Vec<(usize, Option<u64>, Option<u64>)> = Vec::new();
        // An Input Bus's hardware rope and the Bus its latency was measured for, as saved ids.
        let mut pending_ropes: Vec<(usize, Option<u64>, Option<u64>)> = Vec::new();
        // Every loaded plugin's controls beside its saved parameter values: a state blob
        // wins over them, and may hold a heard sample for a control an adjustment lane
        // covers, which is known only once the targets resolve (`restore_adjusted_bases`).
        let mut saved_bases: Vec<SavedBases> = Vec::new();
        // A bound track's `Simple::new` reconnect must never happen on
        // this (GUI) thread -- queued here, kicked off in one pass once
        // every track exists (`app_inputs::reconnect_track_input`).
        let mut pending_input_reconnects: Vec<usize> = Vec::new();
        // Sample and Recording tracks saved with a hidden Sampler.
        let mut ignored_samplers: Vec<usize> = Vec::new();

        for TrackPieces {
            sound,
            lane,
            machine,
        } in tracks
        {
            let Sound {
                id: saved_id,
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
                audio_input: audio_input_data,
                hardware,
                returns_from,
                groovebox,
            } = sound;
            let Lane {
                id: _,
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
                // Merged into the Sound's hardware and input by `pieces::tracks`.
                hardware_port: _,
                audio_input_bound: _,
            } = machine;
            let id = if track_ids.contains_key(&saved_id) {
                warnings.push(format!(
                    "track {}: its id {} was already taken by another track; references to it go to the first",
                    pending_hierarchy.len() + 1,
                    saved_id
                ));
                new_id()
            } else {
                saved_id
            };
            let idx = self.add_track_with_id(name, id);
            track_ids.entry(saved_id).or_insert(id);
            pending_hierarchy.push((idx, parent_id, linked_to));
            pending_ropes.push((idx, returns_from, latency_measured_for));
            self.tracks[idx].latency_base_frames =
                latency_base_frames.min(crate::audio::MAX_COMPENSATION_SAMPLES as u32);
            self.tracks[idx].latency_trim = if latency_trim.is_finite() {
                latency_trim.clamp(-1.0, 1.0)
            } else {
                0.0
            };
            // A claim on a device that isn't plugged in loads as is, inactive. Only an
            // track that plays notes claims a device.
            let claims_allowed =
                TrackKind::from_project_str(&kind).is_some_and(TrackKind::plays_notes);
            if !claims_allowed && !midi_claims.is_empty() {
                warnings.push(format!(
                    "Track \"{}\": its MIDI device claim was dropped (only a track that plays \
                     notes claims a device).",
                    self.tracks[idx].name
                ));
            }
            for claim in midi_claims.into_iter().filter(|_| claims_allowed) {
                let device = crate::midi::DeviceId::new(claim.device);
                let claims = &mut self.tracks[idx].midi_claims;
                if !claims.iter().any(|c| c.device == device) {
                    claims.push(crate::midi::routing::MidiClaim { device });
                }
            }
            let plays_clips =
                TrackKind::from_project_str(&kind).is_some_and(TrackKind::supports_sample_clips);
            if plays_clips && matches!(instrument, project::InstrumentData::Plugin { .. }) {
                // The clip player is their only sound source.
                ignored_samplers.push(idx + 1);
            } else if let project::InstrumentData::Plugin {
                plugin,
                sample_path,
            } = instrument
            {
                let source = source_from_data(&plugin.source);
                let sample_path_abs = sample_path.and_then(|rel| {
                    crate::load_safety::project_file_path(
                        &dir,
                        &rel,
                        true,
                        &format!("track {}", idx + 1),
                        &mut warnings,
                    )
                });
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
                if had_state {
                    self.remember_loaded_state_path(owner, &source, &plugin);
                }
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
            if let Some(data) = groovebox {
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
            track.color_override = color_from_data(color, &track.name, &mut warnings);
            let at = idx + 1;
            track.track.set_input_gain(level_from_data(
                input_volume,
                DEFAULT_VOLUME,
                VOLUME_MAX,
                (at, "input gain"),
                &mut warnings,
            ));
            track.track.set_input_pan(level_from_data(
                input_pan,
                DEFAULT_PAN,
                100.0,
                (at, "input pan"),
                &mut warnings,
            ));
            track.track.set_output_gain(level_from_data(
                output_volume,
                DEFAULT_VOLUME,
                VOLUME_MAX,
                (at, "volume"),
                &mut warnings,
            ));
            track.track.set_pan(level_from_data(
                pan,
                DEFAULT_PAN,
                100.0,
                (at, "pan"),
                &mut warnings,
            ));
            track.muted = muted;
            track.solo = solo;
            track.kind = TrackKind::from_project_str(&kind).unwrap_or_else(|| {
                warnings.push(format!(
                    "track {at}: unknown kind \"{}\", treated as an instrument",
                    kind
                ));
                TrackKind::Instrument
            });
            // Checked once the hierarchy is settled (`repair_heights`).
            track.height = height_from_data(height);
            track.folded = folded;
            track.height_before_fold = height_before_fold.map(height_from_data);
            let audio_input_data =
                project::audio_input_checked(audio_input_data, &track.name, &mut warnings);
            track.audio_input = audio_input_from_data(audio_input_data);
            track.hardware = match hardware {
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

            // Each library finished loading above, before this track loop starts. A placement
            // of a clip that is not there stays: it is drawn as a stub (`collab::resolve`).
            // References to tracks wait below until every track exists.
            let events_before = audit.events;
            for mid in midi_instances {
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
            for sd in sample_instances {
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
            for ad in automation_instances {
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
            self.tracks[idx].automation_targets = automation_targets
                .into_iter()
                .map(|saved| crate::AutomationTarget { saved, id: None })
                .collect();
            // An id that names no track in the file stays as stored: the resolver shows the
            // cable as not in effect and a save writes it back (`collab::resolve`).
            self.tracks[idx].route_targets = route_targets
                .into_iter()
                .map(|edge| RouteEdge {
                    target: match edge.target {
                        project::RouteTargetData::Master => RouteTarget::Master,
                        project::RouteTargetData::Track { track_id } => {
                            RouteTarget::Track(track_id)
                        }
                    },
                    gain: level_from_data(
                        edge.gain,
                        DEFAULT_VOLUME,
                        VOLUME_MAX,
                        (idx + 1, "route gain"),
                        &mut warnings,
                    ),
                })
                .collect();
            // A Reference's one cable is computed (`Track::reference_edge`) and it has no Mute
            // or Solo button: stored ones are not read, one warning per track.
            let track = &mut self.tracks[idx];
            if track.kind.is_outside_mix() {
                let dropped: Vec<&str> = [
                    ("cables", !track.route_targets.is_empty()),
                    ("Mute", track.muted),
                    ("Solo", track.solo),
                ]
                .into_iter()
                .filter_map(|(what, stored)| stored.then_some(what))
                .collect();
                if !dropped.is_empty() {
                    warnings.push(format!(
                        "track \"{}\": a reference track has no stored {}, dropped",
                        track.name,
                        dropped.join(" or ")
                    ));
                    track.route_targets.clear();
                    (track.muted, track.solo) = (false, false);
                }
            }

            if let Some(handle) = self.tracks.get(idx).map(|t| t.track.clone()) {
                for chain in handle.effect_chains() {
                    let (slots, off) = match chain.role() {
                        effects::EffectRole::Audio => (&effects, effects_off),
                        effects::EffectRole::Midi => (&midi_effects, midi_effects_off),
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
                        stray_follows +=
                            usize::from(adopt_picks(&slot, effect_data, &mut warnings));
                    }
                }
            }
            if let Some(data) = &frozen {
                self.load_frozen(idx, saved_id, data, &mut warnings);
            }
        }

        if let Some(audio) = &self.audio {
            let master_chain = audio.master_effects.clone();
            master_chain.set_enabled(!master_effects_off);
            for effect_data in &master_effects {
                let id = adopt_id(effect_data.id, &mut taken_ids);
                if let Some(slot) =
                    self.load_effect_onto_chain(&master_chain, effect_data, id, &dir, &mut warnings)
                {
                    saved_bases.push((slot.controls.clone(), effect_data.plugin.params.clone()));
                    stray_follows += usize::from(adopt_picks(&slot, effect_data, &mut warnings));
                }
            }
        }

        warn_stray_follows(stray_follows, &mut warnings);

        for data in links {
            let Some(mode) = crate::midi_links::LinkMode::from_id(&data.mode) else {
                warnings.push(format!(
                    "a controller link on '{}' CC {} names the unknown mode '{}'; link dropped",
                    data.device, data.cc, data.mode
                ));
                continue;
            };
            // A device that isn't plugged in loads as is: `live_routes`
            // leaves it out until the device appears. Inactive until `resolve_targets`.
            self.links.push(crate::midi_links::ControllerLink {
                device: crate::midi::DeviceId::new(data.device),
                channel: data.channel.min(15),
                cc: data.cc.min(127),
                target: parameters::ParameterId::PluginParam(data.target.target.owner(), 0),
                saved: data.target,
                mode,
                mode_overridden: data.mode_overridden,
                redetect_after_ns: None,
                active: false,
            });
        }
        self.resolve_targets();
        let lanes = self.resolve_automation_tracks();
        self.mark_lane_coverage(&lanes);
        for (controls, params) in &saved_bases {
            crate::app_tracks::restore_adjusted_bases(controls, params);
        }

        self.warn_about_missing_ports(&mut warnings);

        // A Recording track's input from a rope names this session's id for its source; one
        // whose source is missing or no longer routes here stays stored and waits.
        for &idx in &pending_input_reconnects {
            let binding = self.tracks[idx].audio_input.as_mut();
            if let Some(InputOrigin::Track { source_track_id }) = binding.map(|b| &mut b.origin) {
                *source_track_id = track_ids
                    .get(source_track_id)
                    .copied()
                    .unwrap_or(*source_track_id);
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

        // The hierarchy, now that every track exists. A parent that is not in the song stays
        // stored (the track shows at the top level until it arrives; `track_hierarchy`).
        for (idx, parent, linked) in pending_hierarchy {
            let resolve = |saved: Option<u64>| saved.map(|id| track_ids.get(&id).copied());
            let linked = resolve(linked);
            let parent = parent.map(|id| (id, track_ids.get(&id).copied()));
            if matches!(parent, Some((_, None))) {
                warnings.push(format!(
                    "track {}: its parent track isn't in the song; it shows at the top level until it arrives",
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
            track.parent_id = parent.map(|(saved, mapped)| mapped.unwrap_or(saved));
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
        use crate::collab::resolve::{Reference, Why};
        // Unresolved cables and picks stay stored; one line says so (the Mixer says why).
        let waiting = self
            .routing_view()
            .resolved()
            .unresolved
            .iter()
            // A MIDI pick behind a cut cable is that cable again: counted once. Placements
            // are counted below, once the tempo row is in.
            .filter(|u| {
                !matches!(
                    (u.what, u.why),
                    (
                        Reference::Parent
                            | Reference::ClipPlacement(_)
                            | Reference::AutomationTarget { .. },
                        _,
                    ) | (Reference::MidiSource { .. }, Why::NotAllowed(_))
                )
            })
            .count();
        if waiting > 0 {
            warnings.push(format!(
                "{waiting} cable(s) or source pick(s) are not in effect; the Mixer shows why."
            ));
        }
        if let Some(audio) = &self.audio {
            let handles: Vec<_> = self.tracks.iter().map(|t| t.track.clone()).collect();
            audio.set_track_order(&handles);
        }

        for id in reconnect_ids {
            if let Some(idx) = self.tracks.iter().position(|t| t.id == id) {
                self.reconnect_track_input(idx);
            }
        }

        self.load_tempo_row(tempo_row, &mut taken_ids, &mut warnings, &mut audit);
        self.drop_misplaced_automation(&mut warnings);
        self.drop_overlong_placements(&mut warnings, &mut audit);
        let stubs = (self.routing_view().resolved().unresolved.iter())
            .filter(|u| matches!(u.what, Reference::ClipPlacement(_)))
            .count();
        if stubs > 0 {
            warnings.push(format!("{stubs} clip placement(s) wait for their clip."));
        }
        self.pin_generated_instance_trims();
        self.refresh_frozen_audio();
        self.recompute_daw_mutes();
        let home = match package {
            Some(package) => crate::app_state::ProjectHome::Package {
                package,
                working: dir,
            },
            None => crate::app_state::ProjectHome::for_opened(dir),
        };
        if !home.is_unsaved() {
            let _ = crate::settings::remember_recent_project(home.known_path());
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

    /// The tempo row's placements and height. A placement of a knob clip is dropped with a
    /// line: the row holds tempo and adjustment clips only.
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
            // A placement of a clip that is not there stays and waits for it.
            let clip = self.automation_library.iter().find(|c| c.id == ad.clip_id);
            if let Some(clip) = clip.filter(|c| !c.fits(&LaneOwner::TempoRow)) {
                warnings.push(format!(
                    "tempo row: a knob clip ({:?}) cannot sit on the tempo row; its placement \
                     was dropped",
                    clip.name
                ));
                continue;
            }
            let what = format!("tempo row, clip {:?}", clip.map_or("", |c| c.name.as_str()));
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
            return Some(project::AutomationTargetData::TrackStrip { track_id, control });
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
    /// parameter: the owner is found by id, the plugin there must be the one the target names
    /// and running, and the parameter is found by its stable id. Anything else is `None`,
    /// never another parameter. Runs on events (`resolve_targets`), not per frame.
    pub(crate) fn resolve_target(
        &self,
        target: &project::AutomationTargetData,
    ) -> Option<parameters::ParameterId> {
        use project::AutomationTargetData as T;
        let owner = target.owner();
        let index = match target {
            T::TrackStrip { track_id, control } => {
                use parameters::StripControl as C;
                // A track without Input gain / Input pan (Samples) has no such knob.
                let has = |t: &crate::Track| {
                    t.has_input_knobs() || !matches!(control, C::InputGain | C::InputPan)
                };
                self.tracks
                    .iter()
                    .any(|t| t.id == *track_id && has(t))
                    .then_some(control.index())?
            }
            T::Instrument {
                plugin, parameter, ..
            }
            | T::TrackEffect {
                plugin, parameter, ..
            }
            | T::MasterEffect {
                plugin, parameter, ..
            } => self
                .with_plugin_at(owner, |source, controls, running| {
                    let same = running && source.identity() == *plugin;
                    same.then(|| effects::index_of_stable_id(controls, *parameter))?
                })
                .flatten()?,
        };
        Some(parameters::ParameterId::PluginParam(owner, index))
    }

    /// Writes the song's pieces and the files they name, `tier` deciding how much (`SaveTier`).
    /// Manual copies referenced samples into `samples/` first, moves frozen files and notes
    /// the recent entry, and needs a project folder the user chose; Full and Model write into
    /// whatever folder the project lives in. Every tier regenerates the `.mid` files, and a
    /// plugin's state files are fetched by Manual and Full (Model asks no plugin), and only Manual copies the files they name in (`plugin_files`). `Ok(Some)`:
    /// saved, with what could not be copied (a missing file keeps its path).
    pub(crate) fn save_project(&mut self, tier: SaveTier) -> Result<Option<String>, String> {
        if let Some(refusal) = self.read_only_refusal() {
            return Err(refusal);
        }
        self.save_project_from(tier, None)
    }

    /// `save_project`; `previous` is the folder a Save As leaves and its project id, whose own
    /// files (takes, bakes, the copies it made) come along whatever the sample choice.
    fn save_project_from(
        &mut self,
        tier: SaveTier,
        previous: Option<(&Path, u64)>,
    ) -> Result<Option<String>, String> {
        let dir = match (tier, self.save.home.saved()) {
            (SaveTier::Manual, None) => return Err("No project folder selected yet.".to_string()),
            _ => self.save.home.dir().to_path_buf(),
        };
        self.version_before_write();
        let started = std::time::Instant::now();
        let durability = durability_of(tier);
        // Decided once. Under "Keep references" a user's own file elsewhere stays put; a file
        // the app owns or cleans up (the folder this save leaves, the download staging) never.
        let gather = if tier == SaveTier::Manual {
            crate::plugin_files::Gather {
                all: self.save.samples == project::SamplesChoice::Collect,
                // This song's machine `takes/` (copied in, the originals deleted after the
                // save), and what a Save As leaves: its home, and its machine `takes/` (a
                // never-saved song's whole machine folder, frozen renders too).
                owned: [
                    project::pieces::machine_folder_or_temp(&dir, self.save.project_id)
                        .join("takes"),
                ]
                .into_iter()
                .chain(previous.map(|(old, _)| old.to_path_buf()))
                .chain(previous.map(|(old, id)| {
                    let machine = project::pieces::machine_folder_or_temp(old, id);
                    if crate::settings::is_unsaved_dir(old) {
                        machine
                    } else {
                        machine.join("takes")
                    }
                }))
                .chain([self.online().project_staging.clone()])
                .collect(),
            }
        } else {
            Default::default()
        };
        let files = ProjectFiles::saving(
            &dir,
            std::mem::take(&mut self.plugin_file_copies),
            gather.clone(),
        );
        let written = files.run(|| self.write_project(&dir, durability, tier, gather));
        self.plugin_file_copies = files.copies();
        written?;
        if let Some(failure) = files.take_failure() {
            return Err(failure);
        }
        if tier == SaveTier::Manual {
            self.save.left_outside = self.samples_outside(&dir, files.named_files());
        }
        // This write holds every clip a finished take placed: the marker need not list them.
        let running = &self.takes.active_takes;
        let still_recording = |take: &crate::app_state::TakeEntry| {
            running.values().any(|a| a.writer.path() == take.path)
        };
        self.save.marker.takes.retain(still_recording);
        self.sync_session_marker();
        self.version_after_write(tier);
        if tier == SaveTier::Manual {
            self.forget_recovered_suffix();
        }
        let mut warnings = files.take_warnings();
        if tier == SaveTier::Manual {
            self.pack_working_folder(&mut warnings)?;
            self.retire_copied_takes(&dir);
        }
        let took = started.elapsed();
        if took > crate::app_state::SLOW_SAVE {
            crate::app_state::frame_trace_log(&crate::app_state::slow_save_line(
                &format!("{tier:?}"),
                took,
                files.copied(),
            ));
        }
        Ok(warnings.into_status_message("Project saved, with issues"))
    }

    /// `save_project` into `dir`, inside its `ProjectFiles` scope. Every file goes through
    /// `write_atomic`; the Song comes after the `.mid` and state files it names, and the
    /// sweeps after that, so a save that stops half-way leaves a project that still loads.
    fn write_project(
        &mut self,
        dir: &Path,
        durability: Durability,
        tier: SaveTier,
        gather: crate::plugin_files::Gather,
    ) -> Result<(), String> {
        // Taken out so the writer does not borrow `self` while the record is built from it.
        let mut autosave = std::mem::take(&mut self.save.autosave);
        let writer = SaveWriter {
            dir: dir.to_path_buf(),
            autosave: std::cell::RefCell::new(&mut autosave),
            durability,
            tier,
            gather,
            fresh_paths: Default::default(),
        };
        let result = self.write_project_with(dir, &writer);
        let SaveWriter { fresh_paths, .. } = writer;
        let fresh = fresh_paths.into_inner();
        self.save.autosave = autosave;
        if result.is_ok() {
            let autosave = &mut self.save.autosave;
            autosave.failed = None;
            let pair = self.change_pair();
            if tier == SaveTier::Model {
                self.save.autosave.mark_model(self.ui_time, pair);
            } else {
                self.save.autosave.state_paths = fresh;
                self.mark_written();
            }
        }
        result
    }

    /// How many sample files the project names outside its `samples/` folder: its own
    /// references plus `named`, the files plugin states named in the last save.
    fn samples_outside(&self, dir: &Path, mut named: std::collections::BTreeSet<PathBuf>) -> usize {
        named.extend(self.own_sample_paths());
        named
            .iter()
            .filter(|path| !project::is_in_samples_dir(dir, path))
            .count()
    }

    /// Every sample file the model itself names: each instrument's, then the library's clips.
    fn own_sample_paths(&self) -> impl Iterator<Item = PathBuf> + '_ {
        let instruments = self.tracks.iter().filter_map(|track| match &track.slot {
            InstrumentSlot::Plugin(handle) => handle.sample_path.lock_ignore_poison().clone(),
            InstrumentSlot::Missing { sample_path, .. } => sample_path.clone(),
            InstrumentSlot::Empty => None,
        });
        instruments.chain(self.sample_library.iter().map(|clip| clip.path.clone()))
    }

    /// File > Collect samples: copies every outside sample into the project and saves, so the
    /// project is "Collect into project" from now on. The caller runs it behind the busy cursor.
    pub(crate) fn collect_samples(&mut self) {
        let before = std::mem::replace(&mut self.save.samples, project::SamplesChoice::Collect);
        match self.save_project(SaveTier::Manual) {
            Ok(issues) => self.post_save_result(issues),
            Err(e) => {
                self.save.samples = before;
                self.status.error(format!("Collect samples failed: {e}"));
            }
        }
    }

    /// Copies the project's sample files that `gather` takes into `dir/samples/`: the
    /// instrument sample, a missing slot's, each library clip. Run by the user's Save, which
    /// is also what "Collect samples" does.
    fn gather_media(
        &mut self,
        dir: &Path,
        gather: &crate::plugin_files::Gather,
    ) -> Result<(), String> {
        for track in &mut self.tracks {
            match &mut track.slot {
                InstrumentSlot::Plugin(handle) => {
                    let current = handle.sample_path.lock_ignore_poison().clone();
                    if let Some(path) = current {
                        if gather.takes(&path)
                            && !project::is_in_samples_dir(dir, &path)
                            && !source_is_missing(&path, &track.name)
                        {
                            let copied = project::copy_into_samples(dir, &path, Durability::Synced);
                            let new_path = collected(gather, &path, &track.name, copied)?;
                            *handle.sample_path.lock_ignore_poison() = Some(new_path);
                        }
                    }
                }
                // A file that is gone keeps its path: nothing running needs it.
                InstrumentSlot::Missing { sample_path, .. } => {
                    if let Some(path) = sample_path.as_mut() {
                        if gather.takes(path)
                            && !project::is_in_samples_dir(dir, path)
                            && path.is_file()
                        {
                            let copied = project::copy_into_samples(dir, path, Durability::Synced);
                            *path = collected(gather, path, &track.name, copied)?;
                        }
                    }
                }
                InstrumentSlot::Empty => {}
            }
        }
        // Library entries live once project-wide, so copy each once.
        let staging = self.online().project_staging.clone();
        for clip in self.sample_library.iter_mut() {
            // A sound downloaded for the project is filed under the name the user gave it
            // in the Project list, not the site's (Bram, 2026-10-30). Copied, not moved:
            // an undo step from before the save still names the staged file.
            if !project::is_in_samples_dir(dir, &clip.path)
                && source_is_missing(&clip.path, &clip.name)
            {
                continue;
            }
            if !gather.takes(&clip.path) {
                continue;
            }
            if clip.path.starts_with(&staging) {
                let samples = project::samples_dir(dir);
                let stored = project::store_sample(
                    &samples,
                    &clip.name,
                    &clip.path,
                    project::Place::Copy,
                    Durability::Synced,
                )
                .map(|stored| stored.path);
                clip.path = collected(gather, &clip.path, &clip.name, stored)?;
            } else if !project::is_in_samples_dir(dir, &clip.path) {
                let copied = project::copy_into_samples(dir, &clip.path, Durability::Synced);
                clip.path = collected(gather, &clip.path, &clip.name, copied)?;
            }
        }
        Ok(())
    }

    /// After a Manual save that succeeded (written, and packed for a package): deletes the
    /// originals of this song's machine takes the save copied into `samples/`. Undo and Redo
    /// are emptied when one went (their steps name it); the Status line says so. A Save As
    /// leaves the originals to the song it left. The one place a save deletes a take file.
    fn retire_copied_takes(&mut self, dir: &Path) {
        let mut removed = false;
        for (from, to) in &self.plugin_file_copies {
            if to.starts_with(dir)
                && project::pieces::is_takes_file_of(from, dir, self.save.project_id)
            {
                removed |= std::fs::remove_file(from).is_ok();
            }
        }
        self.save.history_cleared = removed;
        if removed {
            self.undo.clear_history();
        }
    }

    fn write_project_with(&mut self, dir: &Path, w: &SaveWriter) -> Result<(), String> {
        let dir = dir.to_path_buf();
        // Only the user's own Save touches media; an autosave leaves every file where it is.
        let is_users_save = w.tier == SaveTier::Manual;
        if is_users_save {
            self.gather_media(&dir, &w.gather)?;
            self.save_frozen_files(&dir, &w.gather)?;
        }

        std::fs::create_dir_all(dir.join("clips")).map_err(|e| e.to_string())?;

        let placed = |index: usize, body: ClipBody| Clip {
            deleted: false,
            order: order_key(index),
            body,
        };
        let mut clips = Vec::new();
        // The hash of each `.mid` written, for its clip's manifest.
        let mut notes_hashes = std::collections::HashMap::new();
        for (index, clip) in self.midi_library.iter().enumerate() {
            let path = dir.join(project::pieces::clip_notes_file(clip.id));
            let smf_notes: Vec<midi_file::SmfNote> =
                clip.notes.iter().map(midi_file::SmfNote::of).collect();
            // The id each note has after a reload (see `NoteExpressionData`).
            let mut load_order: Vec<usize> = (0..smf_notes.len()).collect();
            load_order.sort_by_key(|&i| midi_file::order_key(&smf_notes[i]));
            let mut loaded_id = std::collections::HashMap::new();
            for (rank, &i) in load_order.iter().enumerate() {
                loaded_id.insert(clip.notes[i].id, rank as u64 + 1);
            }
            // A generator's notes and loop are rendered in the song's meter: its settings are
            // the content, so its file is the empty clip, whatever the meter.
            let (written, loop_beats): (&[midi_file::SmfNote], _) = if clip.generator.is_some() {
                (&[], None)
            } else {
                (&smf_notes, clip.loop_region().map(|r| (r.start, r.end)))
            };
            let (smf, lost) = midi_file::smf_bytes(written, loop_beats);
            w.write_if_changed(&path, &smf).map_err(|e| e.to_string())?;
            if let Some(lost) = lost {
                crate::plugin_files::warn(format!("{}: {lost}", clip.name));
            }
            notes_hashes.insert(clip.id, project::pieces::sha256_hex(&smf));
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
            clips.push(placed(
                index,
                ClipBody::Midi(project::MidiLibraryData {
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
                }),
            ));
        }
        clips.extend(self.sample_library.iter().enumerate().map(|(index, clip)| {
            placed(
                index,
                ClipBody::Sample(project::SampleLibraryData {
                    id: clip.id,
                    name: clip.name.clone(),
                    color: clip.color_override.map(name_color::color_to_hex),
                    path: project::relative_to(&dir, &clip.path),
                    natural_length_secs: clip.natural_length_secs,
                    tempo_bpm: clip.tempo_bpm,
                }),
            )
        }));

        // The tempo domain's clips belong to the Song, the rest to the clip files.
        let automation_data = |clip: &automation::AutomationLibraryClip| {
            project::AutomationLibraryData {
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
            }
        };
        let (tempo_clips, knob_clips): (Vec<_>, Vec<_>) = self
            .automation_library
            .iter()
            .enumerate()
            .map(|(index, clip)| placed(index, ClipBody::Automation(automation_data(clip))))
            .partition(|c| {
                matches!(&c.body, ClipBody::Automation(a) if a.domain.as_deref() == Some("tempo"))
            });
        clips.extend(knob_clips);
        // A route to a track that is not here is written as it is: it may arrive.
        let route_targets_data = |route_targets: &[RouteEdge]| -> Vec<project::RouteEdgeData> {
            route_targets
                .iter()
                .map(|edge| project::RouteEdgeData {
                    target: match edge.target {
                        RouteTarget::Master => project::RouteTargetData::Master,
                        RouteTarget::Track(id) => project::RouteTargetData::Track { track_id: id },
                    },
                    gain: edge.gain,
                })
                .collect()
        };

        // Plugin states wait for the callback to deliver pending param
        // changes while it runs (`TrackHandle::save_instrument_state`).
        let heartbeat = self.audio.as_ref().map(|a| a.heartbeat_counter());
        let effect_chain_data =
            |chain: &effects::EffectChain, folder: &str| -> Vec<project::EffectSlotData> {
                chain
                    .snapshot()
                    .iter()
                    .map(|slot| project::EffectSlotData {
                        id: Some(slot.id),
                        plugin: match &slot.missing {
                            Some(missing) => {
                                missing_to_data(w, folder, missing, StateOwner::Effect(slot.id))
                            }
                            None => plugin_to_data(
                                w,
                                folder,
                                &slot.source,
                                &slot.display_name,
                                &slot.controls,
                                StateOwner::Effect(slot.id),
                                || slot.save_state(heartbeat),
                            ),
                        },
                        bypassed: slot.is_bypassed(),
                        sidechain_source_track_id: slot.chosen(SlotInput::Sidechain),
                        midi_source_track_id: slot.chosen(SlotInput::Midi),
                        follows_reference: slot.bridge.as_ref().map(|b| b.follows()),
                    })
                    .collect()
            };
        let master_effects_data = self
            .audio
            .as_ref()
            .map(|a| effect_chain_data(&a.master_effects, project::pieces::MASTER_FOLDER))
            .unwrap_or_default();

        let mut sounds = Vec::with_capacity(self.tracks.len());
        let mut lanes = Vec::with_capacity(self.tracks.len());
        let mut machine_tracks = Vec::with_capacity(self.tracks.len());
        for (index, track) in self.tracks.iter().enumerate() {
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

            let folder = project::pieces::sound_folder(track.id);
            let instrument = match &track.slot {
                InstrumentSlot::Empty => project::InstrumentData::Empty,
                InstrumentSlot::Missing {
                    plugin,
                    sample_path,
                } => project::InstrumentData::Plugin {
                    plugin: missing_to_data(w, &folder, plugin, StateOwner::Instrument(track.id)),
                    sample_path: sample_path.as_ref().map(|p| project::relative_to(&dir, p)),
                },
                InstrumentSlot::Plugin(handle) => project::InstrumentData::Plugin {
                    plugin: plugin_to_data(
                        w,
                        &folder,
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

            // A device binding and a hardware port are per machine, so they leave the Sound.
            let (audio_input, audio_input_bound) =
                match audio_input_to_data(track.audio_input.as_ref()) {
                    bound @ project::AudioInputData::Bound { .. } => {
                        (project::AudioInputData::None, Some(bound))
                    }
                    other => (other, None),
                };
            let mut hardware = track
                .hardware()
                .map(crate::app_bus_hardware::hardware_to_data);
            let hardware_port = hardware.as_mut().and_then(|h| h.port.take());
            sounds.push(Sound {
                id: track.id,
                deleted: false,
                kind: track.kind.as_project_str().to_string(),
                instrument,
                effects: effect_chain_data(&track.track.effects, &folder),
                effects_off: !track.track.effects.is_enabled(),
                midi_effects: effect_chain_data(&track.track.midi_effects, &folder),
                midi_effects_off: !track.track.midi_effects.is_enabled(),
                input_volume: track.track.input_gain(),
                input_pan: track.track.input_pan(),
                output_volume: track.track.output_gain(),
                pan: track.track.pan(),
                muted: track.muted,
                route_targets: route_targets_data(&track.route_targets),
                audio_input,
                hardware,
                returns_from: track.returns_from,
                groovebox: track.groovebox.as_ref().map(project::groovebox_to_data),
            });
            lanes.push(Lane {
                id: track.id,
                deleted: false,
                name: track.name.clone(),
                color: track.color_override.map(name_color::color_to_hex),
                parent_id: track.parent_id,
                linked_to: track.linked_to,
                order: order_key(index),
                midi_instances,
                sample_instances,
                automation_targets: track
                    .automation_targets
                    .iter()
                    .map(|t| t.saved.clone())
                    .collect(),
                automation_instances,
            });
            machine_tracks.push(TrackMachine {
                id: track.id,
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
                solo: track.solo,
                latency_base_frames: track.latency_base_frames,
                latency_trim: track.latency_trim,
                latency_measured_for: track.latency_measured_for,
                frozen: track.frozen.as_ref().map(crate::app_freeze::frozen_to_data),
                hardware_port,
                audio_input_bound,
            });
        }

        let (tempo_instances, tempo_row) =
            if self.tempo_row.shown || !self.tempo_row.instances.is_empty() {
                let instances = self
                    .tempo_row
                    .instances
                    .iter()
                    .map(|inst| project::AutomationInstanceData {
                        id: Some(inst.id),
                        clip_id: inst.clip_id,
                        placement: placement_to_data(&inst.placement),
                    })
                    .collect();
                let view = TempoRowView {
                    shown: self.tempo_row.shown,
                    height: height_to_data(self.tempo_row.height),
                };
                (instances, Some(view))
            } else {
                (Vec::new(), None)
            };
        let pieces = Pieces {
            song: Song {
                format_version: project::pieces::FORMAT_VERSION,
                project_id: self.save.project_id,
                project_name: self.project_name.clone(),
                tempo_bpm: self.tempo_bpm,
                time_sig_num: self.time_sig_num,
                time_sig_den: self.time_sig_den,
                swing: self.swing.amount,
                key: Some(project::KeyData {
                    root: self.key.0.into(),
                    scale: crate::settings::StoredId::id(self.key.1).to_string(),
                }),
                declick_clip_edges: self.declick_clip_edges,
                samples_choice: self.save.samples,
                tempo_instances,
                tempo_clips,
            },
            master: Master {
                master_effects: master_effects_data,
                master_effects_off: self
                    .audio
                    .as_ref()
                    .is_some_and(|a| !a.master_effects.is_enabled()),
                master_volume: self.master_volume,
                master_pan: self.master_pan,
            },
            sounds,
            lanes,
            clips,
            machine: Machine {
                grid_division: self.grid_division,
                snap_enabled: self.snap_enabled,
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
                // A link whose target does not resolve now is saved by its identity all the same.
                links: self
                    .links
                    .iter()
                    .map(|link| project::ControllerLinkData {
                        device: link.device.as_str().to_string(),
                        channel: link.channel,
                        cc: link.cc,
                        target: link.saved.clone(),
                        mode: link.mode.id().to_string(),
                        mode_overridden: link.mode_overridden,
                    })
                    .collect(),
                tempo_row,
                tracks: machine_tracks,
            },
        };
        project::pieces::check_unique_ids(&pieces)?;
        w.write_pieces(&dir, &pieces, &notes_hashes)?;
        // Only after the Song names the new files; the Model tier names files it did not
        // write, so it cannot tell which are unused.
        if w.tier != SaveTier::Model {
            let (in_use, folders) = project::pieces::state_in_use(&pieces);
            crate::app_versions::remove_unused_state(&dir, &in_use, Some(&folders));
        }
        // A package is remembered once it is packed (`pack_working_folder`).
        if is_users_save && self.save.home.package().is_none() {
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

    /// The files the session holds in memory, canonicalized: each instrument's sample and the
    /// sample library's clips (sample tracks reference `sample_library` directly).
    fn in_memory_sample_files(&self) -> std::collections::HashSet<PathBuf> {
        self.own_sample_paths()
            .filter_map(|p| p.canonicalize().ok())
            .collect()
    }

    /// Every file the project in `dir` uses, canonicalized: what its plugin states name, each
    /// instrument's sample and the sample library's clips.
    pub(crate) fn files_in_use(&self, dir: &Path) -> std::collections::HashSet<PathBuf> {
        let mut keep = self.in_memory_sample_files();
        keep.extend(
            self.files_plugin_states_name(dir)
                .into_iter()
                .filter_map(|file| file.canonicalize().ok()),
        );
        keep
    }

    /// The files of `dir/samples/` nothing names: no track, library clip or plugin state, and no
    /// kept version. `Err` (with the Status line) when a version cannot be read, since what it
    /// names is unknown. Clean Up's filter.
    fn unused_sample_files(&self, dir: &Path) -> Result<Vec<PathBuf>, String> {
        let unused = project::unused_samples(dir, &self.files_in_use(dir));
        self.without_kept_versions(dir, unused)
    }

    fn without_kept_versions(
        &self,
        dir: &Path,
        unused: Vec<PathBuf>,
    ) -> Result<Vec<PathBuf>, String> {
        crate::app_versions::without_files_versions_name(dir, unused)
            .map_err(|version| format!("Clean Up skipped: version {version} could not be read"))
    }

    /// Whether `path`, a file of `dir/samples/`, may go now: Clean Up's filter for this one
    /// file, the cheap checks first (the session's own users, then the plugin states, then the
    /// kept versions). A file that cannot be told is kept.
    pub(crate) fn sample_file_may_go(&self, dir: &Path, path: &Path) -> bool {
        let Ok(canonical) = path.canonicalize() else {
            return false;
        };
        let in_samples = path.parent().and_then(|p| p.canonicalize().ok())
            == project::samples_dir(dir).canonicalize().ok();
        if !in_samples || self.in_memory_sample_files().contains(&canonical) {
            return false;
        }
        let named_by_a_state = self
            .files_plugin_states_name(dir)
            .into_iter()
            .any(|file| file.canonicalize().ok().as_ref() == Some(&canonical));
        !named_by_a_state
            && self
                .without_kept_versions(dir, vec![path.to_path_buf()])
                .is_ok_and(|left| !left.is_empty())
    }

    /// Moves every file under `samples/` no track, library clip or plugin state
    /// references, and no kept version names, into `samples/.cleaned/`, as one undo step.
    /// Returns the count; a version that cannot be read skips the whole run (`Err`, the
    /// Status bar says so), since what it names is unknown.
    pub(crate) fn cleanup_unused_samples(&mut self) -> Result<usize, String> {
        let dir = self.writable_song_dir()?;
        if self.save.home.saved().is_none() {
            return Ok(0);
        }
        let unused = self.unused_sample_files(&dir)?;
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
        // The song's writer owns `.cleaned/`: its undo history may still need the files.
        if self.save.read_only.is_some() {
            return 0;
        }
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
        self.refuse_inside_a_read_only_song(old_path)?;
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
        self.refuse_inside_a_read_only_song(old_dir)?;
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
    /// whose file is gone loads empty with nothing in the song to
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

/// Regression tests for the "loads what it can, reports the rest"
/// contract `open_project` is supposed to hold when the song
/// contains a stale by-position or by-id reference (a hand-edit, or a
/// sibling file that failed to load) -- see
/// plans/20260924.UntrustedInputHardening.md. Each hand-edits a
/// freshly-saved, otherwise-valid song via `project::edit_piece`
/// rather than raw string patching, so the mutation
/// is precise and the rest of the file stays exactly what a real save
/// would have produced.
#[cfg(test)]
mod stale_reference_tests;

#[cfg(test)]
mod package_tests;
#[cfg(test)]
mod save_as_tests;

#[cfg(test)]
mod samples_choice_tests;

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

#[cfg(test)]
mod clip_file_independence_tests;
