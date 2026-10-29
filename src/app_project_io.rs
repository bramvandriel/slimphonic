//! Project file I/O (new/open/save) plus the sample-folder housekeeping
//! that runs as part of saving.

use crate::app_undo::RemovedEffect;
use crate::load_safety::LoadWarnings;
use crate::lock::LockIgnorePoison;
use crate::missing_plugin::MissingPlugin;
use crate::plugin_files::ProjectFiles;
use crate::plugin_source::{PluginSource, SavedPluginState};
use crate::time_signature::TimeSignature;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::{
    audio_input, automation, effects, midi_clip, midi_file, name_color, parameters, project,
    ArmState, AudioInputBinding, AutomationClipInstance, InstrumentSlot, MidiClipInstance,
    RouteEdge, RouteTarget, SampleClipInstance, SampleLibraryClip, SlimphonicApp, TrackKind,
    DEFAULT_PAN, DEFAULT_VOLUME, VOLUME_MAX,
};

#[cfg(test)]
mod bypass_tests;
#[cfg(test)]
mod missing_plugin_tests;
#[cfg(test)]
mod placement_tests;
#[cfg(test)]
mod untrusted_id_tests;

/// `clip_placement::Placement` to and from its on-disk record; one pair
/// for every instance kind.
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
        shape: match f.shape {
            curve::FadeShape::SCurve => project::FadeShapeData::SCurve,
            curve::FadeShape::Single => project::FadeShapeData::Single,
        },
        tension: f.tension,
    }
}

/// A fade read from a file; `None` when its numbers are not usable (not finite, a
/// negative length, a tension outside -1..1).
fn clip_fade_from_data(d: project::ClipFadeData) -> Option<crate::clip_mix::ClipFade> {
    let length_ok = d
        .manual_secs
        .is_none_or(|secs| secs.is_finite() && secs >= 0.0);
    let tension_ok = d.tension.is_finite() && (-1.0..=1.0).contains(&d.tension);
    (length_ok && tension_ok).then_some(crate::clip_mix::ClipFade {
        manual_secs: d.manual_secs,
        shape: match d.shape {
            project::FadeShapeData::SCurve => curve::FadeShape::SCurve,
            project::FadeShapeData::Single => curve::FadeShape::Single,
        },
        tension: d.tension,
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
fn audio_input_to_data(binding: Option<&AudioInputBinding>) -> project::AudioInputData {
    let Some(binding) = binding else {
        return project::AudioInputData::None;
    };
    project::AudioInputData::Bound {
        source_id: binding.source_id.clone(),
        source_channels: binding.source_channels,
        channels: match binding.channels {
            audio_input::InputChannels::Mono(ch) => {
                project::AudioInputChannelsData::Mono { channel: ch }
            }
            audio_input::InputChannels::Stereo(l, r) => {
                project::AudioInputChannelsData::Stereo { left: l, right: r }
            }
        },
        display_name: binding.display_name.clone(),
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

/// A plugin's saved state, if `state_path` names one. A missing or corrupt
/// file is silently `None` (the plugin then loads from its saved `params`),
/// the same best-effort spirit as a plugin declining to give its state in
/// the first place.
pub(crate) fn read_saved_state(
    dir: &Path,
    source: &PluginSource,
    state_path: Option<&str>,
) -> Option<SavedPluginState> {
    let bytes = std::fs::read(dir.join(state_path?)).ok()?;
    source.decode_state(bytes)
}

/// One loaded plugin's record, its saved state (if any) written to
/// `<project>/plugins/<file_stem>.<extension>`. A failed write leaves
/// `state_path` empty, like a plugin that keeps none: the plugin then
/// reloads from its parameter values.
fn plugin_to_data(
    dir: &Path,
    source: &PluginSource,
    display_name: &str,
    controls: &[effects::EffectControl],
    state: Option<SavedPluginState>,
    file_stem: &str,
) -> project::PluginData {
    let params = controls
        .iter()
        .map(|ctl| (ctl.name().to_string(), ctl.value.get()))
        .collect();
    saved_plugin_to_data(dir, source, display_name, params, state.as_ref(), file_stem)
}

/// `plugin_to_data` for a plugin that is not running: its record is the
/// `MissingPlugin`'s, state file included, byte for byte.
fn missing_to_data(dir: &Path, plugin: &MissingPlugin, file_stem: &str) -> project::PluginData {
    saved_plugin_to_data(
        dir,
        &plugin.source,
        &plugin.display_name,
        plugin.saved.params.clone(),
        plugin.saved.state.as_ref(),
        file_stem,
    )
}

fn saved_plugin_to_data(
    dir: &Path,
    source: &PluginSource,
    display_name: &str,
    params: Vec<(String, f32)>,
    state: Option<&SavedPluginState>,
    file_stem: &str,
) -> project::PluginData {
    let state_path = state.and_then(|state| {
        let file_name = format!("{file_stem}.{}", state.file_extension());
        write_plugin_state_file(dir, &file_name, &state.encode())
    });
    project::PluginData {
        source: source_to_data(source),
        display_name: display_name.to_string(),
        params,
        state_path,
    }
}

/// Writes a plugin's saved state to `<project>/plugins/<file_name>`,
/// returning the path relative to `dir` for `PluginData::state_path`.
/// `None` on a write failure.
fn write_plugin_state_file(dir: &Path, file_name: &str, bytes: &[u8]) -> Option<String> {
    let plugins_dir = dir.join("plugins");
    std::fs::create_dir_all(&plugins_dir).ok()?;
    let path = plugins_dir.join(file_name);
    std::fs::write(&path, bytes).ok()?;
    Some(project::relative_to(dir, &path))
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

fn audio_input_from_data(data: project::AudioInputData) -> Option<AudioInputBinding> {
    match data {
        project::AudioInputData::None => None,
        project::AudioInputData::Bound {
            source_id,
            source_channels,
            channels,
            display_name,
        } => {
            Some(AudioInputBinding {
                source_id,
                source_channels,
                channels: match channels {
                    project::AudioInputChannelsData::Mono { channel } => {
                        audio_input::InputChannels::Mono(channel)
                    }
                    project::AudioInputChannelsData::Stereo { left, right } => {
                        audio_input::InputChannels::Stereo(left, right)
                    }
                },
                display_name,
                // Never saved -- a project never opens armed.
                arm: ArmState::Off,
            })
        }
    }
}

/// A filesystem-safe stand-in for a name, for a `.mid` filename.
fn sanitize_filename(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Whether `dir` holds a saved project.
pub(crate) fn is_project_dir(dir: &std::path::Path) -> bool {
    dir.join("project.json").is_file()
}

impl SlimphonicApp {
    /// Saves everything currently open into `dir` and makes it this
    /// project's folder -- nothing is cleared (unlike `reset_to_blank_project`).
    /// Refuses a folder that already holds a different project, so a
    /// Save As can never overwrite one. `Ok` as for `save_project`.
    pub(crate) fn save_project_as(&mut self, dir: PathBuf) -> Result<Option<String>, String> {
        if is_project_dir(&dir) && self.project_dir.as_deref() != Some(dir.as_path()) {
            return Err(format!(
                "{} already holds another project — choose an empty folder.",
                dir.display()
            ));
        }
        self.project_name = dir
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "Untitled Project".to_string());
        self.project_dir = Some(dir);
        self.save_project()
    }

    /// Drops the open project's tracks, Master chain, MIDI, sample and automation libraries and
    /// per-project UI state (selection, clipboard, links, touched
    /// parameters), shared by File > New and Open so neither leaves the
    /// other's leftovers.
    fn clear_previous_project(&mut self) {
        // Editors first: a plugin editor is hidden before its plugin drops.
        self.close_editor();
        self.stop_clip_preview();
        self.stop_clip_play();
        for track in self.tracks.drain(..) {
            if let Some(audio) = &self.audio {
                audio.remove_track(&track.track);
            }
        }
        self.clear_master_chain();
        // By id: a removal still pending from the old project must not
        // reach a loaded track.
        self.pending_track_removal.clear();
        self.midi_library.clear();
        self.sample_library.clear();
        self.automation_library.clear();
        self.links.clear();
        self.links_dirty = true;
        self.selection = crate::Selection::None;
        self.clip_selection.clear();
        self.clip_clipboard.clear();
        self.loaded_clip = None;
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
        self.clear_previous_project();
        // Open raises these above the loaded ids; a blank project starts over.
        self.next_track_id = 0;
        self.next_midi_clip_id = 0;
        self.next_midi_instance_id = 0;
        self.next_sample_clip_id = 0;
        self.next_sample_instance_id = 0;
        self.next_automation_clip_id = 0;
        self.next_automation_instance_id = 0;
        self.app_undo_stack.clear();
        self.app_redo_stack.clear();
        self.project_name = "Untitled Project".to_string();
        self.project_dir = None;
        self.saved_state = None;
        self.dirty = false;
        self.tempo_bpm = 120.0;
        self.time_sig_num = 4;
        self.time_sig_den = 4;
        self.grid_division = 2;
        self.snap_enabled = true;
        self.declick_clip_edges = true;
        self.count_in = Default::default();
        self.follow = Default::default();
        self.follow_animation = None;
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
        // A plugin's state names the files a save copied in relative to the folder.
        let files = ProjectFiles::opening(&dir);
        // Its plugins are fresh instances naming the project's own files.
        self.plugin_file_copies.clear();
        crate::load_safety::load_guarded(|| files.run(|| self.open_project_impl(dir)))
    }

    fn open_project_impl(&mut self, dir: PathBuf) -> Result<(), String> {
        let project_file = project::read(&dir)?;
        refuse_oversized_ids(&project_file)?;
        // One instance for the whole load, flushed once at the end into
        // `self.status_message` -- every sub-step below records into
        // this instead of writing `status_message` directly, so several
        // problems in one project don't overwrite each other down to
        // just the last one (see load_safety.rs's own doc comment).
        let mut warnings = LoadWarnings::default();
        let mut audit = PlacementAudit::default();

        self.clear_previous_project();
        self.app_undo_stack.clear();
        self.app_redo_stack.clear();

        self.project_name = project_file.project_name;
        self.tempo_bpm = project_file.tempo_bpm;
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
        self.count_in = crate::app_follow::CountIn {
            on_record: project_file.count_in.on_record,
            on_play: project_file.count_in.on_play,
            bars: project_file.count_in.bars.clamp(1, 2),
        };
        self.follow = crate::app_follow::FollowMode::from_key(&project_file.follow);
        self.follow_animation = None;
        self.song_loop = crate::loop_range::SongLoop {
            range: loop_range_from_data(project_file.loop_range, &mut warnings),
            ..Default::default()
        };
        self.reset_transport_for_project();
        self.master_volume = project_file.master_volume;
        self.master_pan = project_file.master_pan;

        let mut max_clip_id = self.next_midi_clip_id;
        for mld in project_file.midi_library {
            max_clip_id = max_clip_id.max(mld.id + 1);
            let abs = dir.join(&mld.midi_file);
            let automation_lanes_data = mld.automation_lanes;
            let note_expressions_data = mld.note_expressions;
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
                            let id = self.next_automation_instance_id;
                            self.next_automation_instance_id += 1;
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
            self.midi_library.push(clip);
        }
        self.next_midi_clip_id = max_clip_id;

        let mut max_sample_clip_id = self.next_sample_clip_id;
        for sld in project_file.sample_library {
            max_sample_clip_id = max_sample_clip_id.max(sld.id + 1);
            let abs_path = dir.join(sld.path);
            let color_override = color_from_data(sld.color, &sld.name, &mut warnings);
            let tempo_bpm = match sld.tempo_bpm {
                Some(t) if t.is_finite() && (40.0..=300.0).contains(&t) => Some(t),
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
        self.next_sample_clip_id = max_sample_clip_id;

        let mut max_automation_clip_id = self.next_automation_clip_id;
        for ald in project_file.automation_library {
            max_automation_clip_id = max_automation_clip_id.max(ald.id + 1);
            let mut points_fixed = 0;
            let points: Vec<automation::AutomationPoint> = ald
                .points
                .into_iter()
                .filter_map(|p| {
                    if !(p.time_beats.is_finite() && p.value.is_finite() && p.tension.is_finite()) {
                        points_fixed += 1;
                        return None;
                    }
                    let time_beats = p.time_beats.clamp(0.0, MAX_PLACEMENT_BEATS);
                    points_fixed += usize::from(time_beats != p.time_beats);
                    Some(automation::AutomationPoint {
                        id: p.id,
                        time_beats,
                        value: p.value,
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
            let color_override = color_from_data(ald.color, &ald.name, &mut warnings);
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
            clip.color_override = color_override;
            self.automation_library.push(clip);
        }
        self.next_automation_clip_id = max_automation_clip_id;

        // Every cross-reference names a track by its saved id. A track
        // keeps that id unless this session already used it (per-id state
        // such as takes, held keys and editor windows must never carry
        // over from the previous project) or another track in the file
        // claimed it first; then it gets a fresh one, and `track_ids` maps
        // the saved id to it.
        let first_unused_id = self.next_track_id;
        if let Some(max_saved) = project_file.tracks.iter().map(|t| t.id).max() {
            self.next_track_id = self.next_track_id.max(max_saved.saturating_add(1));
        }
        let mut track_ids: std::collections::HashMap<u64, u64> = std::collections::HashMap::new();
        // The hierarchy names tracks that may not exist yet while loading;
        // recorded here (saved ids) and resolved once every track exists.
        let mut pending_hierarchy: Vec<(usize, Option<u64>, Option<u64>)> = Vec::new();
        // Same for an automation target's owning track.
        let mut pending_automation_targets: Vec<(usize, project::AutomationTargetData)> =
            Vec::new();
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
            let idx = if td.id >= first_unused_id && !track_ids.contains_key(&td.id) {
                self.add_track_with_id(td.name, td.id)
            } else {
                if track_ids.contains_key(&td.id) {
                    warnings.push(format!(
                        "track {}: its id {} was already taken by another track; references to it go to the first",
                        pending_hierarchy.len() + 1,
                        td.id
                    ));
                }
                self.add_track_with_name(td.name)
            };
            track_ids.entry(td.id).or_insert(self.tracks[idx].id);
            pending_hierarchy.push((idx, td.parent_id, td.linked_to));
            // A claim on a device that isn't plugged in loads as is, inactive. Only an
            // instrument track claims a device.
            let claims_allowed =
                TrackKind::from_project_str(&td.kind) == Some(TrackKind::Instrument);
            if !claims_allowed && !td.midi_claims.is_empty() {
                warnings.push(format!(
                    "Track \"{}\": its MIDI device claim was dropped (only an instrument track \
                     claims a device).",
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
                let saved_state = read_saved_state(&dir, &source, plugin.state_path.as_deref());
                let mut sample_warnings = LoadWarnings::default();
                let had_state = saved_state.is_some();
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
            track.audio_input = audio_input_from_data(audio_input_data);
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
                let id = self.next_midi_instance_id;
                self.next_midi_instance_id += 1;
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
                let id = self.next_sample_instance_id;
                self.next_sample_instance_id += 1;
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
                     0.25..=4, which was clamped or reset",
                    idx + 1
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
                let id = self.next_automation_instance_id;
                self.next_automation_instance_id += 1;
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
                track.lost_targets = td.lost_targets.clone();
            }
            for target in td.automation_targets {
                pending_automation_targets.push((idx, target));
            }
            pending_route_targets.push((idx, td.route_targets));

            if let Some(handle) = self.tracks.get(idx).map(|t| t.track.clone()) {
                handle.effects.set_enabled(!td.effects_off);
                for effect_data in &td.effects {
                    if let Some(slot) = self.load_effect_onto_chain(
                        &handle.effects,
                        effect_data,
                        &dir,
                        &mut warnings,
                    ) {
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
                if let Some(slot) =
                    self.load_effect_onto_chain(&master_effects, effect_data, &dir, &mut warnings)
                {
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
        for (owner_idx, target) in pending_automation_targets {
            let resolved = self.target_from_data(&target, &track_ids);
            match (self.tracks.get_mut(owner_idx), resolved) {
                (Some(track), Some(id)) => track.automation_targets.push(id),
                _ => {
                    warnings.push(format!(
                        "track {}: an automation target that no longer resolves was dropped",
                        owner_idx + 1
                    ));
                }
            }
        }

        for data in project_file.links {
            let Some(mode) = crate::midi_links::LinkMode::from_id(&data.mode) else {
                warnings.push(format!(
                    "a controller link on '{}' CC {} names the unknown mode '{}'; link dropped",
                    data.device, data.cc, data.mode
                ));
                continue;
            };
            let Some(target) = self.target_from_data(&data.target, &track_ids) else {
                warnings.push(format!(
                    "a controller link on '{}' CC {} points at a parameter that no longer resolves; link dropped",
                    data.device, data.cc
                ));
                continue;
            };
            // A device that isn't plugged in loads as is: `live_routes`
            // leaves it out until the device appears.
            self.links.push(crate::midi_links::ControllerLink {
                device: crate::midi::DeviceId::new(data.device),
                channel: data.channel.min(15),
                cc: data.cc.min(127),
                target,
                mode,
                mode_overridden: data.mode_overridden,
                redetect_after_ns: None,
                active: true,
            });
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
        // Reconnects name tracks by position: by id across the reorder.
        let reconnect_ids: Vec<u64> = pending_input_reconnects
            .iter()
            .map(|&idx| self.tracks[idx].id)
            .collect();
        for problem in crate::track_hierarchy::repair(&mut self.tracks, |t| t.name.clone()) {
            warnings.push(problem);
        }
        for problem in
            crate::track_layout::repair_heights(&mut self.tracks, &self.track_layout_config)
        {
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

        self.drop_overlong_placements(&mut warnings, &mut audit);
        self.pin_generated_instance_trims();
        self.point_frozen_dir_at(&dir);
        self.refresh_frozen_audio();
        self.recompute_daw_mutes();
        let _ = crate::settings::remember_recent_project(&dir);
        self.project_dir = Some(dir);
        self.settle_freezes();
        let changed = self.tracks_touched_by(&audit);
        self.mark_freezes_stale_for(&changed);
        audit.finish(&mut warnings);
        self.mark_saved();
        let mut message = warnings
            .into_status_message("Project loaded with issues")
            .unwrap_or_else(|| "Project ready.".to_string());
        if let Some(warning) = self.decoded_memory_line() {
            message.push(' ');
            message.push_str(&warning);
        }
        self.status_message = Some(message);
        Ok(())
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
            track.sample_instances.retain(|i| {
                let keep = ok(i.length_beats(samples, tempo));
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

    /// A parameter as the project file names it (tracks by id, effect slots
    /// by position); `None` when its track or slot is gone. Automation
    /// targets and controller links share it.
    pub(crate) fn target_to_data(
        &self,
        target: parameters::ParameterId,
    ) -> Option<project::AutomationTargetData> {
        let has_track = |id: u64| self.tracks.iter().any(|t| t.id == id);
        let parameters::ParameterId::PluginParam(owner, param_index) = target;
        let owner_data =
            match owner {
                parameters::ParameterOwner::TrackStrip(track_id) => has_track(track_id)
                    .then_some(project::ParameterOwnerData::TrackStrip { track_id }),
                parameters::ParameterOwner::Instrument(track_id) => has_track(track_id)
                    .then_some(project::ParameterOwnerData::Instrument { track_id }),
                parameters::ParameterOwner::TrackEffect(track_id, slot_id) => {
                    let track = self.tracks.iter().find(|t| t.id == track_id)?;
                    let slot_index = track
                        .track
                        .effects
                        .snapshot()
                        .iter()
                        .position(|s| s.id == slot_id)?;
                    Some(project::ParameterOwnerData::TrackEffect {
                        track_id,
                        slot_index,
                    })
                }
                parameters::ParameterOwner::MasterEffect(slot_id) => {
                    let slot_index = self
                        .audio
                        .as_ref()?
                        .master_effects
                        .snapshot()
                        .iter()
                        .position(|s| s.id == slot_id)?;
                    Some(project::ParameterOwnerData::MasterEffect { slot_index })
                }
            };
        owner_data.map(|owner| project::AutomationTargetData { owner, param_index })
    }

    /// The inverse of `target_to_data`; `track_ids` maps a saved track id
    /// to the one it got in this session. Call it once every chain,
    /// Master's included, has loaded: a slot target needs the slot's fresh id.
    pub(crate) fn target_from_data(
        &self,
        target: &project::AutomationTargetData,
        track_ids: &std::collections::HashMap<u64, u64>,
    ) -> Option<parameters::ParameterId> {
        let owner = match target.owner {
            project::ParameterOwnerData::TrackStrip { track_id } => {
                parameters::ParameterOwner::TrackStrip(*track_ids.get(&track_id)?)
            }
            project::ParameterOwnerData::Instrument { track_id } => {
                parameters::ParameterOwner::Instrument(*track_ids.get(&track_id)?)
            }
            project::ParameterOwnerData::TrackEffect {
                track_id,
                slot_index,
            } => {
                let id = *track_ids.get(&track_id)?;
                let track = self.tracks.iter().find(|t| t.id == id)?;
                let slot_id = track.track.effects.snapshot().get(slot_index)?.id;
                parameters::ParameterOwner::TrackEffect(track.id, slot_id)
            }
            project::ParameterOwnerData::MasterEffect { slot_index } => {
                let slot_id = self
                    .audio
                    .as_ref()?
                    .master_effects
                    .snapshot()
                    .get(slot_index)?
                    .id;
                parameters::ParameterOwner::MasterEffect(slot_id)
            }
        };
        Some(parameters::ParameterId::PluginParam(
            owner,
            target.param_index,
        ))
    }

    /// Writes `project.json` to `project_dir`, copying referenced samples
    /// into `samples/` first and regenerating every `.mid`. The files a
    /// plugin's state names are copied in too (`plugin_files`). `Ok(Some)`:
    /// saved, with what could not be copied (a missing file keeps its path).
    pub(crate) fn save_project(&mut self) -> Result<Option<String>, String> {
        let Some(dir) = self.project_dir.clone() else {
            return Err("No project folder selected yet.".to_string());
        };
        let files = ProjectFiles::saving(&dir, std::mem::take(&mut self.plugin_file_copies));
        let written = files.run(|| self.write_project(&dir));
        self.plugin_file_copies = files.copies();
        written?;
        Ok(files
            .take_warnings()
            .into_status_message("Project saved, with issues"))
    }

    /// `save_project` into `dir`, inside its `ProjectFiles` scope.
    fn write_project(&mut self, dir: &Path) -> Result<(), String> {
        let dir = dir.to_path_buf();
        for track in &mut self.tracks {
            match &mut track.slot {
                InstrumentSlot::Plugin(handle) => {
                    let current = handle.sample_path.lock_ignore_poison().clone();
                    if let Some(path) = current {
                        if !project::is_in_samples_dir(&dir, &path) {
                            let new_path = project::copy_into_samples(&dir, &path)
                                .map_err(|e| e.to_string())?;
                            *handle.sample_path.lock_ignore_poison() = Some(new_path);
                        }
                    }
                }
                // A file that is gone keeps its path: nothing running needs it.
                InstrumentSlot::Missing { sample_path, .. } => {
                    if let Some(path) = sample_path.as_mut() {
                        if !project::is_in_samples_dir(&dir, path) && path.is_file() {
                            *path = project::copy_into_samples(&dir, path)
                                .map_err(|e| e.to_string())?;
                        }
                    }
                }
                InstrumentSlot::Empty => {}
            }
        }
        // Library entries live once project-wide, so copy each once.
        for clip in &mut self.sample_library {
            if !project::is_in_samples_dir(&dir, &clip.path) {
                clip.path =
                    project::copy_into_samples(&dir, &clip.path).map_err(|e| e.to_string())?;
            }
        }
        self.save_frozen_files(&dir);

        let midi_dir = dir.join("midi");
        std::fs::create_dir_all(&midi_dir).map_err(|e| e.to_string())?;

        let mut midi_library_data = Vec::with_capacity(self.midi_library.len());
        // Every `.mid` this save writes, swept against disk below so a
        // renamed or deleted clip's file doesn't linger.
        let mut kept_midi_paths = std::collections::HashSet::new();
        for clip in &self.midi_library {
            let file_name = format!("{}_{}.mid", sanitize_filename(&clip.name), clip.id);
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
            midi_file::write_smf(
                &path,
                &smf_notes,
                self.tempo_bpm,
                self.time_sig(),
                loop_beats,
            )
            .map_err(|e| e.to_string())?;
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
            });
        }
        // Removes whatever a rename or `delete_midi_clip` left behind —
        // see `kept_midi_paths`'s own doc comment above.
        project::cleanup_unused_midi(&dir, &kept_midi_paths);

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
                color: clip.color_override.map(name_color::color_to_hex),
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
                    plugin: match &slot.missing {
                        Some(missing) => {
                            missing_to_data(&dir, missing, &format!("effect_{}", slot.id))
                        }
                        None => plugin_to_data(
                            &dir,
                            &slot.source,
                            &slot.display_name,
                            &slot.controls,
                            slot.save_state(heartbeat),
                            &format!("effect_{}", slot.id),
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
                    midi_id: inst.midi_id,
                    placement: placement_to_data(&inst.placement),
                })
                .collect();
            let sample_instances = track
                .sample_instances
                .iter()
                .map(|inst| project::SampleInstanceData {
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
                    plugin: missing_to_data(&dir, plugin, &format!("track_{}", track.id)),
                    sample_path: sample_path.as_ref().map(|p| project::relative_to(&dir, p)),
                },
                InstrumentSlot::Plugin(handle) => project::InstrumentData::Plugin {
                    plugin: plugin_to_data(
                        &dir,
                        &handle.source,
                        &handle.display_name,
                        &handle.controls,
                        track.track.save_instrument_state(heartbeat),
                        &format!("track_{}", track.id),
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
                lost_targets: track.lost_targets.clone(),
                automation_targets: track
                    .automation_targets
                    .iter()
                    .filter_map(|&t| self.target_to_data(t))
                    .collect(),
                automation_instances,
                instrument,
                effects: effect_chain_data(&track.track.effects),
                effects_off: !track.track.effects.is_enabled(),
                route_targets: route_targets_data(&track.route_targets),
                audio_input: audio_input_to_data(track.audio_input.as_ref()),
                groovebox: track.groovebox.as_ref().map(project::groovebox_to_data),
                frozen: track.frozen.as_ref().map(crate::app_freeze::frozen_to_data),
            });
        }

        let project_file = project::ProjectFile {
            daw_version: project::DAW_VERSION.to_string(),
            project_name: self.project_name.clone(),
            tempo_bpm: self.tempo_bpm,
            time_sig_num: self.time_sig_num,
            time_sig_den: self.time_sig_den,
            grid_division: self.grid_division,
            snap_enabled: self.snap_enabled,
            declick_clip_edges: self.declick_clip_edges,
            count_in: project::CountInData {
                on_record: self.count_in.on_record,
                on_play: self.count_in.on_play,
                bars: self.count_in.bars,
            },
            follow: self.follow.to_key().to_string(),
            loop_range: self.song_loop.range.map(|r| project::LoopRangeData {
                start: r.start(),
                end: r.end(),
            }),
            master_volume: self.master_volume,
            master_pan: self.master_pan,
            midi_library: midi_library_data,
            sample_library: sample_library_data,
            automation_library: automation_library_data,
            master_effects: master_effects_data,
            master_effects_off: self
                .audio
                .as_ref()
                .is_some_and(|a| !a.master_effects.is_enabled()),
            tracks: track_data,
            // An inactive link lost its target; saving it would aim it at
            // whatever plugin now has that parameter number.
            links: self
                .links
                .iter()
                .filter(|link| link.active)
                .filter_map(|link| {
                    Some(project::ControllerLinkData {
                        device: link.device.as_str().to_string(),
                        channel: link.channel,
                        cc: link.cc,
                        target: self.target_to_data(link.target)?,
                        mode: link.mode.id().to_string(),
                        mode_overridden: link.mode_overridden,
                    })
                })
                .collect(),
        };

        // Sweeps whatever a removed/replaced plugin instance's earlier save
        // left behind -- see `cleanup_unused_midi`'s own reasoning above.
        // Every state file written this save must be listed here, or the
        // sweep deletes it.
        let kept_plugin_state_paths: std::collections::HashSet<PathBuf> = project_file
            .master_effects
            .iter()
            .filter_map(|s| s.plugin.state_path.as_deref())
            .chain(project_file.tracks.iter().flat_map(|td| {
                td.instrument.state_path().into_iter().chain(
                    td.effects
                        .iter()
                        .filter_map(|s| s.plugin.state_path.as_deref()),
                )
            }))
            .map(|rel| {
                let p = dir.join(rel);
                p.canonicalize().unwrap_or(p)
            })
            .collect();
        project::cleanup_unused_plugin_state(&dir, &kept_plugin_state_paths);

        project::write(&dir, &project_file)?;
        self.mark_saved();
        let _ = crate::settings::remember_recent_project(&dir);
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
                .map(|t| &t.track.effects)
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

    /// Deletes every file under `samples/` no track, library clip or
    /// plugin state references. Returns the count.
    pub(crate) fn cleanup_unused_samples(&self) -> usize {
        let Some(dir) = &self.project_dir else {
            return 0;
        };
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
        project::cleanup_unused_samples(dir, &keep)
    }

    /// Renames a sample file in place to `desired` (extension included),
    /// updating every `sample_path` and library `path` pointing at it.
    /// `Err` (nothing touched) if `desired` is empty, exists, or the
    /// rename fails.
    pub(crate) fn rename_sample_file(
        &mut self,
        old_path: &Path,
        desired: &str,
    ) -> Result<(), String> {
        let desired = desired.trim();
        if desired.is_empty() {
            return Err("Name can't be empty.".to_string());
        }
        if !crate::is_reasonable_name(desired) || desired.contains(['/', '\\']) {
            return Err("That isn't a usable file name.".to_string());
        }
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
        std::fs::rename(old_path, &new_path).map_err(|e| e.to_string())?;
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
        if !crate::is_reasonable_name(desired)
            || desired.contains(['/', '\\'])
            || desired == "."
            || desired == ".."
        {
            return Err("That isn't a usable folder name.".to_string());
        }
        if self.sample_libraries.iter().any(|l| l.root == old_dir) {
            return Err("Rename a library from its heading instead.".to_string());
        }
        if self
            .project_dir
            .as_deref()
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
        std::fs::rename(old_dir, &new_dir).map_err(|e| e.to_string())?;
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
        let mut roots_moved = false;
        for library in &mut self.sample_libraries {
            if let Some(moved) = remap(&library.root) {
                library.root = moved;
                roots_moved = true;
            }
            library.remap_expanded(old_dir, &new_dir);
        }
        if roots_moved {
            self.persist_sample_libraries();
        }
        if let Some(moved) = self.browser_selection.sample.as_deref().and_then(remap) {
            self.browser_selection.sample = Some(moved);
        }
        self.sample_dir_cache.clear();
        self.preview_decoder.clear();
        Ok(new_dir)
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
mod stale_reference_tests {
    use super::*;
    use crate::{InstrumentKind, RouteEdge, RouteTarget};
    use eframe::egui;

    fn temp_project_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "slimphonic_stale_ref_{name}_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A project.json this version can't read (an older format) fails
    /// with a reason naming the version that saved it, keeps the open
    /// project as it was, and shows a dialog until it is dismissed.
    #[test]
    fn an_unreadable_project_fails_with_a_dialog_and_keeps_the_open_one() {
        crate::settings::with_temp_config_home(|| {
            let dir = temp_project_dir("old_format");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("project.json"),
                r#"{"daw_version": "0.0.1", "project_name": "old"}"#,
            )
            .unwrap();
            let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
            app.add_track(InstrumentKind::Sampler);
            let err = app
                .open_project(dir.clone())
                .expect_err("an old format fails");
            assert!(err.contains("saved by Slimphonic 0.0.1"), "{err}");
            assert_eq!(app.tracks.len(), 1, "the open project stays");

            app.report_open_failure("old", err);
            let ctx = egui::Context::default();
            fn has_text(shape: &egui::Shape, text: &str) -> bool {
                match shape {
                    egui::Shape::Vec(v) => v.iter().any(|s| has_text(s, text)),
                    egui::Shape::Text(t) => t.galley.text() == text,
                    _ => false,
                }
            }
            // A new egui window lays itself out on its first frame and
            // paints from the second.
            let _ = ctx.run(Default::default(), |ctx| app.draw_open_failure(ctx));
            let out = ctx.run(Default::default(), |ctx| app.draw_open_failure(ctx));
            assert!(out
                .shapes
                .iter()
                .any(|s| has_text(&s.shape, "Project not opened")));
            assert!(app.open_failure.is_some());
            let mut input = egui::RawInput::default();
            input.events.push(egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Default::default(),
            });
            let _ = ctx.run(input, |ctx| app.draw_open_failure(ctx));
            assert!(app.open_failure.is_none(), "dismissed");
            let _ = std::fs::remove_dir_all(&dir);
        });
    }

    #[test]
    fn a_route_to_a_track_id_that_no_longer_exists_is_dropped_and_reported() {
        crate::settings::with_temp_config_home(|| {
            let ctx = egui::Context::default();
            let mut app = SlimphonicApp::new(ctx, None, None);
            let synth_idx = app.add_track(InstrumentKind::Sampler);
            let bus_idx = app.add_track(InstrumentKind::Bus);
            let bus_id = app.tracks[bus_idx].id;
            app.tracks[synth_idx].route_targets = vec![RouteEdge {
                target: RouteTarget::Track(bus_id),
                gain: 1.0,
            }];

            let dir = temp_project_dir("route");
            app.project_dir = Some(dir.clone());
            app.save_project().expect("save should succeed");

            // Hand-corrupt the saved route to point at a track index
            // that doesn't exist (only 2 tracks were ever saved).
            let mut project_file = project::read(&dir).expect("read back should succeed");
            project_file.tracks[synth_idx].route_targets[0].target =
                project::RouteTargetData::Track { track_id: 999 };
            project::write(&dir, &project_file).expect("write-back should succeed");

            let mut reloaded = SlimphonicApp::new(egui::Context::default(), None, None);
            reloaded
                .open_project(dir.clone())
                .expect("a stale route must not fail the whole load");

            assert_eq!(
                reloaded.tracks[synth_idx].route_targets.len(),
                0,
                "the dangling route should have been dropped, not kept or panicked on"
            );
            let msg = reloaded.status_message.as_deref().unwrap_or_default();
            assert!(
                msg.contains("route"),
                "expected the dropped route to be reported, got: {msg:?}"
            );

            std::fs::remove_dir_all(&dir).ok();
        });
    }

    #[test]
    fn a_midi_instance_pointing_at_a_missing_clip_is_dropped_and_reported() {
        crate::settings::with_temp_config_home(|| {
            let ctx = egui::Context::default();
            let mut app = SlimphonicApp::new(ctx, None, None);
            let idx = app.add_track(InstrumentKind::Sampler);
            let midi_id = app.create_midi_clip(Some(idx));
            app.create_midi_instance(idx, midi_id, 0.0);

            let dir = temp_project_dir("midi_instance");
            app.project_dir = Some(dir.clone());
            app.save_project().expect("save should succeed");

            // Hand-corrupt the placement to reference a clip id that was
            // never saved to the library -- the same shape a clip whose
            // own .mid file failed to load would leave behind.
            let mut project_file = project::read(&dir).expect("read back should succeed");
            project_file.tracks[idx].midi_instances[0].midi_id = 99999;
            project::write(&dir, &project_file).expect("write-back should succeed");

            let mut reloaded = SlimphonicApp::new(egui::Context::default(), None, None);
            reloaded
                .open_project(dir.clone())
                .expect("a stale MIDI instance must not fail the whole load");

            assert_eq!(
                reloaded.tracks[idx].midi_instances.len(),
                0,
                "the dangling instance should have been dropped, not kept or panicked on"
            );
            let msg = reloaded.status_message.as_deref().unwrap_or_default();
            assert!(
                msg.contains("MIDI clip placement"),
                "expected the dropped instance to be reported, got: {msg:?}"
            );

            std::fs::remove_dir_all(&dir).ok();
        });
    }
}

#[cfg(test)]
mod save_as_tests {
    use super::*;
    use crate::InstrumentKind;
    use eframe::egui;

    fn empty_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("slimphonic_save_as_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The reported bug: saving a never-saved project emptied it. Save As
    /// must keep everything open and write it all to the new folder.
    #[test]
    fn save_as_keeps_the_open_project_and_reloads_it_intact() {
        crate::settings::with_temp_config_home(|| {
            let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
            let synth = app.add_track(InstrumentKind::TriadicSynth);
            let clip = app.create_midi_clip(Some(synth));
            app.create_midi_instance(synth, clip, 0.0);
            app.add_track(InstrumentKind::Bus);
            let track_count = app.tracks.len();

            let dir = empty_dir("keeps");
            app.save_project_as(dir.clone()).expect("save as");
            assert_eq!(app.tracks.len(), track_count, "nothing may be cleared");
            assert_eq!(app.midi_library.len(), 1);
            assert_eq!(app.project_dir.as_deref(), Some(dir.as_path()));
            assert!(is_project_dir(&dir));

            let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
            reopened.open_project(dir.clone()).expect("open");
            assert_eq!(reopened.tracks.len(), track_count);
            assert_eq!(reopened.midi_library.len(), 1);
            std::fs::remove_dir_all(&dir).ok();
        });
    }

    /// "Change color" picks on a track, a sample clip and an automation
    /// clip come back after a reload, as do picks on the normally neutral
    /// Bus, Automation and Samples tracks; an unpicked track stays
    /// name-derived.
    #[test]
    fn colour_picks_survive_save_and_reload() {
        crate::settings::with_temp_config_home(|| {
            let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
            let synth = app.add_track(InstrumentKind::TriadicSynth);
            let samples = app.add_track(InstrumentKind::Sample);
            let wav = crate::app_samples::sample_clip_instance_tests::temp_wav(
                "colour_picks",
                44100,
                4410,
            );
            app.create_sample_instance(samples, &wav, 0.0);
            let automation = app.add_automation_track();
            let clip_id = app.create_automation_clip(4.0);
            app.create_automation_instance(automation, clip_id, 0.0);
            let (a, b, c) = (
                name_color::swatch_color(0, 1),
                name_color::swatch_color(3, 4),
                name_color::swatch_color(7, 7),
            );
            app.set_track_color(synth, Some(a));
            let sample_id = app.sample_library[0].id;
            app.set_clip_color(crate::ClipRef::Sample(sample_id), Some(b));
            app.set_clip_color(crate::ClipRef::Automation(clip_id), Some(c));
            let neutral = [
                app.add_track(InstrumentKind::Bus),
                automation,
                app.add_track(InstrumentKind::Sample),
            ];
            let neutral_pick = |n: usize| name_color::swatch_color(n + 1, 2 * n);
            for (n, &idx) in neutral.iter().enumerate() {
                app.set_track_color(idx, Some(neutral_pick(n)));
            }

            let dir = empty_dir("colour_picks");
            app.save_project_as(dir.clone()).expect("save as");
            let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
            reopened.open_project(dir.clone()).expect("open");
            assert_eq!(reopened.tracks[synth].color_override, Some(a));
            assert_eq!(reopened.tracks[samples].color_override, None);
            assert_eq!(reopened.sample_library[0].color_override, Some(b));
            assert_eq!(reopened.automation_library[0].color_override, Some(c));
            for (n, &idx) in neutral.iter().enumerate() {
                assert_eq!(reopened.tracks[idx].kind, app.tracks[idx].kind);
                assert_eq!(
                    crate::ui::tracks::track_color(&reopened.tracks[idx]),
                    neutral_pick(n)
                );
            }
            std::fs::remove_dir_all(&dir).ok();
            let _ = std::fs::remove_file(wav);
        });
    }

    /// A chain switched off, a track's and Master's, is still off after a
    /// reload; a project without the fields loads with both on.
    #[test]
    fn a_chain_switched_off_stays_off_across_save_and_reload() {
        crate::settings::with_temp_config_home(|| {
            let on_fake = || {
                let (backend, _driver) =
                    crate::audio_backend::fake::FakeBackend::new((48_000, 48_000), 0);
                let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
                SlimphonicApp::new(egui::Context::default(), Some(engine), None)
            };
            let mut app = on_fake();
            let off = app.add_track(InstrumentKind::Bus);
            let on = app.add_track(InstrumentKind::Bus);
            app.tracks[off].track.effects.set_enabled(false);
            app.audio
                .as_ref()
                .unwrap()
                .master_effects
                .set_enabled(false);

            let dir = empty_dir("chain_off");
            app.save_project_as(dir.clone()).expect("save as");
            let mut reopened = on_fake();
            reopened.open_project(dir.clone()).expect("open");
            assert!(!reopened.tracks[off].track.effects.is_enabled());
            assert!(reopened.tracks[on].track.effects.is_enabled());
            assert!(!reopened.audio.as_ref().unwrap().master_effects.is_enabled());

            let path = dir.join("project.json");
            let mut json: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            json.as_object_mut().unwrap().remove("master_effects_off");
            for track in json["tracks"].as_array_mut().unwrap() {
                track.as_object_mut().unwrap().remove("effects_off");
            }
            std::fs::write(&path, serde_json::to_string(&json).unwrap()).unwrap();
            let mut old = on_fake();
            old.open_project(dir.clone())
                .expect("open without the fields");
            assert!(old.tracks.iter().all(|t| t.track.effects.is_enabled()));
            assert!(old.audio.as_ref().unwrap().master_effects.is_enabled());
            std::fs::remove_dir_all(&dir).ok();
        });
    }

    /// A Master-chain effect's sidechain source track survives save and
    /// reload (the id is remapped onto the reloaded track).
    #[test]
    fn a_master_effects_sidechain_source_survives_save_and_reload() {
        crate::settings::with_temp_config_home(|| {
            let on_fake = || {
                let (backend, _driver) =
                    crate::audio_backend::fake::FakeBackend::new((48_000, 48_000), 0);
                let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
                SlimphonicApp::new(egui::Context::default(), Some(engine), None)
            };
            let mut app = on_fake();
            app.add_track(InstrumentKind::Bus);
            let source = app.add_track(InstrumentKind::Bus);
            let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("plugins/slimphonic_gate/gate.clap");
            let info = crate::clap_host::plugins_in_file(&path)
                .expect("the bundled gate scans")
                .remove(0);
            let master = app.audio.as_ref().unwrap().master_effects.clone();
            app.add_effect_to_chain(&master, &crate::AnyPluginInfo::from_arc(Arc::new(info)));
            master.snapshot()[0].set_sidechain_source(Some(app.tracks[source].id));

            let dir = empty_dir("master_sidechain");
            app.save_project_as(dir.clone()).expect("save as");
            let mut reopened = on_fake();
            reopened.open_project(dir.clone()).expect("open");
            let back = reopened.audio.as_ref().unwrap().master_effects.snapshot();
            assert_eq!(back[0].sidechain_source(), Some(reopened.tracks[source].id));
            std::fs::remove_dir_all(&dir).ok();
        });
    }

    /// The MIDI source rides beside the sidechain source, the same remap.
    #[test]
    fn a_master_effects_midi_source_survives_save_and_reload() {
        crate::settings::with_temp_config_home(|| {
            let on_fake = || {
                let (backend, _driver) =
                    crate::audio_backend::fake::FakeBackend::new((48_000, 48_000), 0);
                let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
                SlimphonicApp::new(egui::Context::default(), Some(engine), None)
            };
            let mut app = on_fake();
            app.add_track(InstrumentKind::Bus);
            let source = app.add_track(InstrumentKind::Bus);
            let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("plugins/slimphonic_gate/gate.clap");
            let info = crate::clap_host::plugins_in_file(&path)
                .expect("the bundled gate scans")
                .remove(0);
            let master = app.audio.as_ref().unwrap().master_effects.clone();
            app.add_effect_to_chain(&master, &crate::AnyPluginInfo::from_arc(Arc::new(info)));
            master.snapshot()[0].set_midi_source(Some(app.tracks[source].id));

            let dir = empty_dir("master_midi_source");
            app.save_project_as(dir.clone()).expect("save as");
            let mut reopened = on_fake();
            reopened.open_project(dir.clone()).expect("open");
            let back = reopened.audio.as_ref().unwrap().master_effects.snapshot();
            assert_eq!(back[0].midi_source(), Some(reopened.tracks[source].id));
            assert_eq!(back[0].sidechain_source(), None);
            std::fs::remove_dir_all(&dir).ok();
        });
    }

    /// Opening a project replaces the Master chain instead of stacking the
    /// loaded slots under the old ones.
    #[test]
    fn opening_a_project_clears_the_master_effect_chain_first() {
        crate::settings::with_temp_config_home(|| {
            let on_fake = || {
                let (backend, _driver) =
                    crate::audio_backend::fake::FakeBackend::new((48_000, 48_000), 0);
                let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
                SlimphonicApp::new(egui::Context::default(), Some(engine), None)
            };
            let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("plugins/slimphonic_gate/gate.clap");
            let info = Arc::new(
                crate::clap_host::plugins_in_file(&path)
                    .expect("the bundled gate scans")
                    .remove(0),
            );
            let add_master_effect = |app: &mut SlimphonicApp| {
                let master = app.audio.as_ref().unwrap().master_effects.clone();
                app.add_effect_to_chain(&master, &crate::AnyPluginInfo::from_arc(info.clone()));
            };
            let master_len =
                |app: &SlimphonicApp| app.audio.as_ref().unwrap().master_effects.snapshot().len();

            let mut empty = on_fake();
            let empty_dir_path = empty_dir("master_chain_empty");
            empty
                .save_project_as(empty_dir_path.clone())
                .expect("save empty");
            let mut with_one = on_fake();
            add_master_effect(&mut with_one);
            let one_dir = empty_dir("master_chain_one");
            with_one.save_project_as(one_dir.clone()).expect("save one");

            let mut app = on_fake();
            add_master_effect(&mut app);
            assert_eq!(master_len(&app), 1);
            app.open_project(empty_dir_path.clone())
                .expect("open empty");
            assert_eq!(master_len(&app), 0);

            add_master_effect(&mut app);
            app.open_project(one_dir.clone()).expect("open one");
            assert_eq!(master_len(&app), 1);

            std::fs::remove_dir_all(&empty_dir_path).ok();
            std::fs::remove_dir_all(&one_dir).ok();
        });
    }

    /// A Compressor whose saved params say "Sidechain" on (an older build's
    /// visible switch, loaded by name when the state is refused or missing)
    /// but which has no sidechain source opens with its hidden Sidechain
    /// param off: on, it would detect the silent sidechain and never compress.
    #[test]
    fn a_compressor_without_a_source_opens_with_its_sidechain_param_off() {
        crate::settings::with_temp_config_home(|| {
            let on_fake = || {
                let (backend, _driver) =
                    crate::audio_backend::fake::FakeBackend::new((48_000, 48_000), 0);
                let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
                SlimphonicApp::new(egui::Context::default(), Some(engine), None)
            };
            let mut app = on_fake();
            let idx = app.add_track(InstrumentKind::Bus);
            let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("plugins/slimphonic_compressor/compressor.clap");
            let info = crate::clap_host::plugins_in_file(&path)
                .expect("the bundled compressor scans")
                .remove(0);
            let handle = app.tracks[idx].track.clone();
            app.add_effect_to_chain(
                &handle.effects,
                &crate::AnyPluginInfo::from_arc(Arc::new(info)),
            );

            let dir = empty_dir("compressor_sidechain_param");
            app.save_project_as(dir.clone()).expect("save as");
            // As an older Compressor's project reads: its state refused
            // (here: gone), its params saying Sidechain on.
            let file = dir.join("project.json");
            let mut json: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
            fn edit(v: &mut serde_json::Value, edited: &mut usize) {
                if let Some(plugin) = v.get_mut("plugin").filter(|p| p.get("params").is_some()) {
                    plugin["state_path"] = serde_json::Value::Null;
                    let params = plugin["params"].as_array_mut().unwrap();
                    for p in params.iter_mut() {
                        if p[0] == "Sidechain" {
                            p[1] = serde_json::json!(1.0);
                            *edited += 1;
                        }
                    }
                }
                match v {
                    serde_json::Value::Object(map) => {
                        map.values_mut().for_each(|c| edit(c, edited))
                    }
                    serde_json::Value::Array(items) => {
                        items.iter_mut().for_each(|c| edit(c, edited))
                    }
                    _ => {}
                }
            }
            let mut edited = 0;
            edit(&mut json, &mut edited);
            assert_eq!(edited, 1, "the Compressor's saved Sidechain param");
            std::fs::write(&file, serde_json::to_string(&json).unwrap()).unwrap();

            let mut reopened = on_fake();
            reopened.open_project(dir.clone()).expect("open");
            let slot = reopened.tracks[idx].track.effects.snapshot()[0].clone();
            let control = crate::effects::find_control(
                &slot.controls,
                crate::effects::SIDECHAIN_FOLLOWS_SOURCE_PARAM,
            )
            .expect("the Compressor's hidden Sidechain param");
            assert_eq!(slot.sidechain_source(), None);
            assert_eq!(control.value.get(), 0.0, "no source, so no sidechain");
            reopened.graceful_shutdown_plugins();
            app.graceful_shutdown_plugins();
            std::fs::remove_dir_all(&dir).ok();
        });
    }

    /// A MIDI clip's loop travels in the clip's own .mid, as loopStart/
    /// loopEnd markers.
    /// The loop range survives a save and an open, and the opened project
    /// starts from its range start, stopped. A New project has none.
    #[test]
    fn the_loop_range_survives_save_and_reload() {
        crate::settings::with_temp_config_home(|| {
            let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
            app.song_loop.range = crate::loop_range::LoopRange::new(4.0, 10.5);
            let dir = empty_dir("loop_range");
            app.save_project_as(dir.clone()).expect("save as");

            let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
            reopened.click_ruler_at(7.0);
            reopened.open_project(dir.clone()).expect("open");
            let range = reopened.song_loop.range.expect("a range");
            assert_eq!((range.start(), range.end()), (4.0, 10.5));
            assert!(reopened.song_loop.enabled);
            assert_eq!(reopened.transport_start.start_beat, 4.0);
            assert!(reopened.transport_start.at_start_position);
            assert!(!reopened.playing);

            reopened.reset_to_blank_project();
            assert_eq!(reopened.song_loop.range, None);
            assert_eq!(reopened.transport_start.start_beat, 0.0);
            std::fs::remove_dir_all(&dir).ok();
        });
    }

    /// A hand-edited range that can't be one is dropped and reported; the
    /// rest of the project loads.
    #[test]
    fn a_corrupt_loop_range_is_dropped_with_a_warning() {
        crate::settings::with_temp_config_home(|| {
            for (start, end) in [(8.0, 4.0), (-2.0, 4.0), (4.0, 4.0)] {
                let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
                let dir = empty_dir("corrupt_loop_range");
                app.save_project_as(dir.clone()).expect("save as");
                let mut file = project::read(&dir).unwrap();
                file.loop_range = Some(project::LoopRangeData { start, end });
                project::write(&dir, &file).unwrap();

                let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
                reopened.open_project(dir.clone()).expect("open");
                assert_eq!(reopened.song_loop.range, None);
                assert_eq!(reopened.transport_start.start_beat, 0.0);
                let msg = reopened.status_message.clone().unwrap_or_default();
                assert!(msg.contains("loop range"), "{start}..{end}: {msg:?}");
                std::fs::remove_dir_all(&dir).ok();
            }
        });
    }

    #[test]
    fn a_midi_clips_loop_markers_survive_save_and_reload() {
        crate::settings::with_temp_config_home(|| {
            let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
            let synth = app.add_track(InstrumentKind::TriadicSynth);
            let clip = app.create_midi_clip(Some(synth));
            app.midi_library[0].loop_start = 4.0;
            app.midi_library[0].loop_end = 12.0;
            app.create_midi_instance(synth, clip, 0.0);

            let dir = empty_dir("loop_point");
            app.save_project_as(dir.clone()).expect("save as");
            let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
            reopened.open_project(dir.clone()).expect("open");
            assert_eq!(reopened.midi_library[0].loop_markers(), (4.0, 12.0));
            std::fs::remove_dir_all(&dir).ok();
        });
    }

    /// Notes saved out of start order come back numbered in the `.mid`'s
    /// order, so the expressions are matched through the id the note will
    /// have after the reload.
    fn clip_with_expression_notes(app: &mut SlimphonicApp, track: usize) -> u64 {
        use crate::midi_clip::{MidiNote, NoteExpressionKind as K};
        let clip = app.create_midi_clip(Some(track));
        let note = |id, pitch, start| MidiNote {
            id,
            note: pitch,
            start_beat: start,
            length_beats: 1.0,
            velocity: 90,
            release_velocity: 64,
            expressions: Vec::new(),
        };
        let mut late = note(7, 67, 2.0);
        late.set_expression(K::Pan, -0.5);
        late.set_expression(K::Tuning, 2.0);
        late.set_expression(K::Pressure, 0.3);
        late.release_velocity = 100;
        let mut early = note(3, 60, 0.0);
        early.set_expression(K::Tuning, -1.5);
        let plain = note(9, 64, 1.0);
        app.midi_library[0].notes = vec![late, early, plain];
        clip
    }

    #[test]
    fn note_expressions_and_release_velocity_survive_save_and_reload_by_note() {
        use crate::midi_clip::NoteExpressionKind as K;
        crate::settings::with_temp_config_home(|| {
            let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
            let synth = app.add_track(InstrumentKind::TriadicSynth);
            let clip = clip_with_expression_notes(&mut app, synth);
            app.create_midi_instance(synth, clip, 0.0);

            let dir = empty_dir("note_expressions");
            app.save_project_as(dir.clone()).expect("save as");
            let file = project::read(&dir).unwrap();
            let entries = &file.midi_library[0].note_expressions;
            assert_eq!(
                entries.len(),
                1,
                "only the pan: tuning and pressure ride in the .mid as MPE: {entries:?}"
            );
            let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
            reopened.open_project(dir.clone()).expect("open");
            let msg = reopened.status_message.clone().unwrap_or_default();
            assert!(!msg.contains("issues"), "a clean load: {msg:?}");
            let notes = &reopened.midi_library[0].notes;
            let by_pitch = |p: u8| notes.iter().find(|n| n.note == p).unwrap();
            let late = by_pitch(67);
            assert_eq!(late.expression(K::Pan), -0.5);
            assert_eq!(late.expression(K::Tuning), 2.0);
            assert_eq!(
                late.expression(K::Pressure),
                38.0 / 127.0,
                "pressure on the MIDI 1/127 grid"
            );
            assert_eq!(late.release_velocity, 100);
            assert_eq!(by_pitch(60).expression(K::Tuning), -1.5);
            assert!(!by_pitch(60).has_expression(K::Pan));
            let plain = by_pitch(64);
            assert!(
                plain.expressions.is_empty(),
                "a note at the defaults stores nothing"
            );
            assert_eq!(plain.release_velocity, 64);
            std::fs::remove_dir_all(&dir).ok();
        });
    }

    #[test]
    fn a_bad_note_expression_entry_is_reported_once_and_skipped() {
        use crate::midi_clip::NoteExpressionKind as K;
        crate::settings::with_temp_config_home(|| {
            let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
            let synth = app.add_track(InstrumentKind::TriadicSynth);
            let clip = clip_with_expression_notes(&mut app, synth);
            app.create_midi_instance(synth, clip, 0.0);
            let dir = empty_dir("note_expressions_bad");
            app.save_project_as(dir.clone()).expect("save as");
            let mut file = project::read(&dir).unwrap();
            let point = |value| project::ExpressionPointData {
                offset_beats: 0.0,
                value,
            };
            let entry = |note_id, kind: &str, points| project::NoteExpressionData {
                note_id,
                kind: kind.to_string(),
                points,
            };
            // Note 1 is the earliest note (pitch 60), which already has a tuning.
            file.midi_library[0].note_expressions = vec![
                entry(1, "vibrato", vec![point(0.5)]),
                entry(1, "pan", vec![point(4.0)]),
                entry(1, "pan", vec![]),
                // Only the .mid holds a tuning: an entry here is invalid.
                entry(1, "tuning", vec![point(5.0)]),
                entry(99, "pan", vec![point(0.5)]),
                entry(1, "pan", vec![point(0.25)]),
            ];
            project::write(&dir, &file).unwrap();

            let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
            reopened.open_project(dir.clone()).expect("open");
            let msg = reopened.status_message.clone().unwrap_or_default();
            for needle in [
                "\"tuning\" is not",
                "vibrato",
                "out of range",
                "no usable points",
                "doesn't exist",
            ] {
                assert_eq!(msg.matches(needle).count(), 1, "{needle}: {msg:?}");
            }
            let first = reopened.midi_library[0]
                .notes
                .iter()
                .find(|n| n.note == 60)
                .unwrap();
            assert_eq!(first.expression(K::Pan), 0.25, "the one good entry applies");
            assert_eq!(
                first.expression(K::Tuning),
                -1.5,
                "the .mid's own, not the entry's"
            );
            assert!(!first.has_expression(K::Pressure));
            std::fs::remove_dir_all(&dir).ok();
        });
    }

    #[test]
    fn a_midi_clips_editor_range_and_playhead_are_not_saved() {
        crate::settings::with_temp_config_home(|| {
            let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
            let synth = app.add_track(InstrumentKind::TriadicSynth);
            let clip = app.create_midi_clip(Some(synth));
            app.create_midi_instance(synth, clip, 0.0);
            let track_id = app.tracks[synth].id;
            let instance_id = app.tracks[synth].midi_instances[0].id;
            app.open_midi_clip_piano_roll(clip, Some((track_id, instance_id)));
            app.midi_library[0].play_range = Some((1.0, 3.0));
            app.midi_library[0].editor_playhead = 2.0;

            let dir = empty_dir("editor_range");
            app.save_project_as(dir.clone()).expect("save as");
            let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
            reopened.open_project(dir.clone()).expect("open");
            let c = &reopened.midi_library[0];
            assert_eq!(c.editor_instance, None);
            assert_eq!(c.play_range, None);
            assert_eq!(c.editor_playhead, 0.0);
            std::fs::remove_dir_all(&dir).ok();
        });
    }

    #[test]
    fn save_as_refuses_a_folder_holding_another_project_but_resaves_its_own() {
        crate::settings::with_temp_config_home(|| {
            let other = empty_dir("other");
            let mut first = SlimphonicApp::new(egui::Context::default(), None, None);
            first.save_project_as(other.clone()).expect("first save");

            let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
            app.add_track(InstrumentKind::Bus);
            assert!(app.save_project_as(other.clone()).is_err());
            assert_eq!(app.project_dir, None, "a refused Save As changes nothing");

            let own = empty_dir("own");
            app.save_project_as(own.clone()).expect("save as");
            app.save_project_as(own.clone())
                .expect("re-saving its own folder");
            std::fs::remove_dir_all(&other).ok();
            std::fs::remove_dir_all(&own).ok();
        });
    }
}

/// A CLAP plugin's full `clap.state` round-trips through a project, with
/// real plugin binaries: Vital (a third-party synth, skipped where it
/// isn't installed) and the bundled Drum Kit.
#[cfg(test)]
mod clap_state_project_tests {
    use super::*;
    use crate::app_samples::sample_clip_instance_tests::temp_wav;
    use eframe::egui;

    fn empty_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "slimphonic_clap_state_{name}_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn save_and_reopen(app: &mut SlimphonicApp, dir: &Path) -> SlimphonicApp {
        app.save_project_as(dir.to_path_buf()).expect("save");
        let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
        reopened.open_project(dir.to_path_buf()).expect("open");
        reopened
    }

    /// Energy of half a second of a held note on track `idx`.
    fn note_energy(app: &SlimphonicApp, idx: usize) -> f32 {
        app.tracks[idx].track.note_on(60, 127);
        let mut energy = 0.0;
        let mut block = vec![0.0f32; 512 * 2];
        for _ in 0..(48_000 / 2 / 512) {
            block.fill(0.0);
            app.tracks[idx]
                .track
                .render_for_test(&mut block, 2, 48_000, 1.0, 1.0);
            energy += block.iter().map(|s| s * s).sum::<f32>();
        }
        energy
    }

    fn control_value(app: &SlimphonicApp, idx: usize, name: &str) -> f32 {
        let crate::InstrumentSlot::Plugin(handle) = &app.tracks[idx].slot else {
            panic!("expected a CLAP instrument");
        };
        handle
            .controls
            .iter()
            .find(|c| c.has_name(name))
            .unwrap_or_else(|| panic!("no control {name}"))
            .value
            .get()
    }

    /// The reported bug: a reopened Vital lost its patch and was silent.
    /// Only its automatable parameters were saved; a patch is more than
    /// that (wavetables, modulation routings), and re-applying just the
    /// parameters to a fresh init patch produced a silent sound. The full
    /// `clap.state` must round-trip byte for byte.
    #[test]
    fn vital_is_audible_and_keeps_its_settings_after_save_and_reload() {
        let Some(vital) = std::env::var_os("HOME")
            .map(|h| PathBuf::from(h).join(".clap/Vital.clap"))
            .filter(|p| p.exists())
        else {
            eprintln!("skipping: Vital not installed in ~/.clap");
            return;
        };
        crate::settings::with_temp_config_home(|| {
            let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
            let idx = app.add_track_with_clap_plugin(&vital, "audio.vital.synth", "Vital");
            assert!(
                note_energy(&app, idx) > 0.01,
                "a fresh Vital must be audible"
            );
            let crate::InstrumentSlot::Plugin(handle) = &app.tracks[idx].slot else {
                unreachable!()
            };
            let volume = handle
                .controls
                .iter()
                .find(|c| c.has_name("Volume"))
                .unwrap();
            volume.value.set(0.5);
            // Let a block deliver the change to the plugin before saving.
            note_energy(&app, idx);
            let saved = app.tracks[idx]
                .track
                .save_instrument_state(None)
                .and_then(crate::plugin_source::SavedPluginState::into_clap)
                .expect("Vital implements clap.state");

            let dir = empty_dir("vital");
            let reopened = save_and_reopen(&mut app, &dir);
            let ridx = reopened
                .tracks
                .iter()
                .position(|t| t.name.starts_with("Vital"))
                .expect("the Vital track");
            let restored = reopened.tracks[ridx]
                .track
                .save_instrument_state(None)
                .and_then(crate::plugin_source::SavedPluginState::into_clap);
            // Vital regenerates its built-in "White Noise" sample per
            // instance, so its embedded sample data is masked out; every
            // other byte of the patch must match.
            let mask_samples = |bytes: &[u8]| -> String {
                let text = String::from_utf8_lossy(bytes).to_string();
                let mut out = String::new();
                let mut rest = text.as_str();
                while let Some(i) = rest.find("\"samples\":\"") {
                    let start = i + "\"samples\":\"".len();
                    out.push_str(&rest[..start]);
                    let end = rest[start..].find('"').map_or(rest.len(), |e| start + e);
                    rest = &rest[end..];
                }
                out.push_str(rest);
                out
            };
            assert!(
                restored.as_deref().map(mask_samples) == Some(mask_samples(&saved)),
                "the whole patch must come back, not just the automatable parameters"
            );
            assert!(
                (control_value(&reopened, ridx, "Volume") - 0.5).abs() < 1e-3,
                "the saved state must restore Vital's settings"
            );
            assert!(
                note_energy(&reopened, ridx) > 0.01,
                "a reopened Vital must be audible"
            );
            std::fs::remove_dir_all(&dir).ok();
        });
    }

    /// Opening a project never pops up an instrument editor; only a user
    /// picking an instrument does.
    #[test]
    fn opening_a_project_opens_no_instrument_editor() {
        crate::settings::with_temp_config_home(|| {
            let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
            app.add_track(crate::InstrumentKind::TriadicSynth);
            app.add_track(crate::InstrumentKind::TriadicSynth);
            assert!(app.tracks.iter().any(|t| t.show_editor), "a pick opens one");
            let dir = empty_dir("no_editor");
            let reopened = save_and_reopen(&mut app, &dir);
            assert_eq!(reopened.tracks.len(), 2);
            assert!(reopened.tracks.iter().all(|t| !t.show_editor));
            std::fs::remove_dir_all(&dir).ok();
        });
    }

    /// A Sampler's sample with NaN in it plays as silence, and opening the
    /// project says so, as loading it the first time did.
    #[test]
    fn non_finite_samples_in_a_sampler_sample_are_reported_on_open() {
        crate::settings::with_temp_config_home(|| {
            let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
            let idx = app.add_track(crate::InstrumentKind::Sampler);
            let wav = std::env::temp_dir().join(format!(
                "slimphonic_test_nan_sample_{}.wav",
                std::process::id()
            ));
            wav_writer::write_wav_f32(&wav, 2, 48_000, &[0.5, f32::NAN, 0.25, 0.0]).unwrap();
            app.load_wav_as_sampler(idx, &wav);
            assert!(app
                .status_message
                .as_deref()
                .unwrap_or_default()
                .contains("invalid"));

            let dir = empty_dir("nan_sample");
            let reopened = save_and_reopen(&mut app, &dir);
            let msg = reopened.status_message.as_deref().unwrap_or_default();
            assert!(
                msg.contains("track 1") && msg.contains("1 invalid (NaN or infinite) samples"),
                "got: {msg:?}"
            );
            std::fs::remove_dir_all(&dir).ok();
            std::fs::remove_file(&wav).ok();
        });
    }

    /// The file's own `smpl` root is applied once, at the drop; a reopened
    /// project sends raw PCM and keeps the root the user chose.
    #[test]
    fn a_reopened_project_keeps_the_users_root_over_the_files_smpl_root() {
        crate::settings::with_temp_config_home(|| {
            let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
            let idx = app.add_track(crate::InstrumentKind::Sampler);
            let wav = std::env::temp_dir().join(format!(
                "slimphonic_test_reopen_smpl_{}.wav",
                std::process::id()
            ));
            wav_writer::write_wav_f32(&wav, 1, 48_000, &[0.1; 4800]).unwrap();
            let mut smpl = vec![0u8; 36];
            smpl[12..16].copy_from_slice(&36u32.to_le_bytes());
            let mut bytes = std::fs::read(&wav).unwrap();
            bytes.extend_from_slice(b"smpl");
            bytes.extend_from_slice(&36u32.to_le_bytes());
            bytes.append(&mut smpl);
            let riff_len = (bytes.len() - 8) as u32;
            bytes[4..8].copy_from_slice(&riff_len.to_le_bytes());
            std::fs::write(&wav, bytes).unwrap();

            app.load_wav_as_sampler(idx, &wav);
            let root = |app: &SlimphonicApp| match &app.tracks[idx].slot {
                crate::InstrumentSlot::Plugin(h) => {
                    crate::effects::find_control(&h.controls, "Root Key")
                        .unwrap()
                        .value
                        .get()
                }
                _ => panic!("no plugin"),
            };
            assert_eq!(root(&app), 36.0);
            match &app.tracks[idx].slot {
                crate::InstrumentSlot::Plugin(h) => {
                    let c = crate::effects::find_control(&h.controls, "Root Key").unwrap();
                    crate::parameters::apply_user_edit(c, 50.0);
                }
                _ => panic!("no plugin"),
            }
            let dir = empty_dir("smpl_root");
            let reopened = save_and_reopen(&mut app, &dir);
            assert_eq!(root(&reopened), 50.0);
            std::fs::remove_dir_all(&dir).ok();
            std::fs::remove_file(&wav).ok();
        });
    }

    /// A pad sample that's gone before the save can't be copied in: the save
    /// says so and keeps its path, and the reopened project leaves the pad
    /// empty and reports it, naming the track, the pad and the file.
    #[test]
    fn a_missing_drum_kit_pad_sample_is_reported_on_save_and_open() {
        let drumkit = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("plugins/slimphonic_drumkit/drumkit.clap");
        crate::settings::with_temp_config_home(|| {
            let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
            let idx =
                app.add_track_with_clap_plugin(&drumkit, crate::BUNDLED_DRUMKIT_ID, "Drum Kit");
            let kept = temp_wav("drum_pad_kept", 48_000, 4800);
            let gone = temp_wav("drum_pad_gone", 48_000, 4800);
            for (pad, wav) in [(0, &kept), (2, &gone)] {
                let loaded = app.tracks[idx].track.with_clap_main_thread(|main| {
                    main.load_drum_pad(pad, &wav.display().to_string())
                });
                assert_eq!(loaded, Some(true));
            }

            let dir = empty_dir("drumkit_missing");
            std::fs::remove_file(&gone).unwrap();
            let issues = app
                .save_project_as(dir.clone())
                .expect("a missing pad file must not fail the save");
            let issues = issues.unwrap_or_default();
            assert!(
                issues.contains(&format!("{}: not found", gone.display())),
                "{issues:?}"
            );
            let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
            reopened
                .open_project(dir.clone())
                .expect("a missing pad file must not fail the load");

            let names = reopened.tracks[0].track.note_names_cached();
            let kept_stem = kept.file_stem().unwrap().to_string_lossy();
            assert_eq!(
                crate::midi_clip::note_name_override(36, &names),
                Some(&*kept_stem),
                "pad 1 still loads"
            );
            let msg = reopened.status_message.as_deref().unwrap_or_default();
            assert!(
                msg.contains(&format!(
                    "track 1: Drum Kit pad 3 sample not found, pad left empty: {}",
                    gone.display()
                )),
                "expected the missing pad file to be reported, got: {msg:?}"
            );
            assert!(!msg.contains("pad 1 "), "only the missing pad: {msg:?}");

            // Saving before the file is back keeps the reference.
            let again = save_and_reopen(&mut reopened, &dir);
            let msg = again.status_message.as_deref().unwrap_or_default();
            assert!(
                msg.contains(&gone.display().to_string()),
                "the missing path must survive a save: {msg:?}"
            );
            std::fs::remove_dir_all(&dir).ok();
            std::fs::remove_file(&kept).ok();
        });
    }

    fn copy_dir(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap().flatten() {
            let target = to.join(entry.file_name());
            if entry.path().is_dir() {
                copy_dir(&entry.path(), &target);
            } else {
                std::fs::copy(entry.path(), target).unwrap();
            }
        }
    }

    /// Energy of a quarter second of `note` on track `idx` at full velocity.
    fn pad_energy(app: &SlimphonicApp, idx: usize, note: u8) -> f32 {
        app.tracks[idx].track.note_on(note, 127);
        let mut energy = 0.0;
        let mut block = vec![0.0f32; 512 * 2];
        for _ in 0..(48_000 / 4 / 512) {
            block.fill(0.0);
            app.tracks[idx]
                .track
                .render_for_test(&mut block, 2, 48_000, 1.0, 1.0);
            energy += block.iter().map(|s| s * s).sum::<f32>();
        }
        energy
    }

    /// A pad sample from outside the project is copied into `samples/` on
    /// save and the Drum Kit's state names the copy relative to the
    /// project, so a copy of the folder elsewhere, with the original sample
    /// and the first folder gone, still plays it; a samples cleanup keeps it.
    #[test]
    fn a_drum_pad_sample_from_outside_is_copied_in_and_plays_from_a_moved_project() {
        let drumkit = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("plugins/slimphonic_drumkit/drumkit.clap");
        crate::settings::with_temp_config_home(|| {
            let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
            let idx =
                app.add_track_with_clap_plugin(&drumkit, crate::BUNDLED_DRUMKIT_ID, "Drum Kit");
            // A tenth of a second of a 440 Hz tone, outside any project.
            let outside = std::env::temp_dir().join(format!(
                "slimphonic_test_drum_pad_outside_{}.wav",
                std::process::id()
            ));
            let tone: Vec<f32> = (0..4800)
                .map(|i| 0.5 * (i as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin())
                .collect();
            wav_writer::write_wav_f32(&outside, 1, 48_000, &tone).unwrap();
            let loaded = app.tracks[idx].track.with_clap_main_thread(|main| {
                main.load_drum_pad(0, &outside.display().to_string())
            });
            assert_eq!(loaded, Some(true));

            let dir = empty_dir("drumkit_copied_in");
            let issues = app.save_project_as(dir.clone()).expect("save");
            assert_eq!(issues, None);
            let file_name = outside.file_name().unwrap();
            let copy = dir.join("samples").join(file_name);
            assert_eq!(
                std::fs::read(&copy).unwrap(),
                std::fs::read(&outside).unwrap()
            );
            let state_file = std::fs::read_dir(dir.join("plugins"))
                .unwrap()
                .flatten()
                .map(|e| e.path())
                .find(|p| p.extension().is_some_and(|e| e == "clapstate"))
                .expect("the Drum Kit's state file");
            let state = std::fs::read(state_file).unwrap();
            let relative = format!("samples/{}", file_name.to_string_lossy());
            let holds = |needle: &[u8]| state.windows(needle.len()).any(|w| w == needle);
            assert!(
                holds(relative.as_bytes()),
                "names the copy relative to the project"
            );
            assert!(
                !holds(outside.to_string_lossy().as_bytes()),
                "no longer names the original"
            );

            // The pad still names the original, which is now gone: the copy
            // stands in for it, kept by a cleanup and named by a second save.
            std::fs::remove_file(&outside).unwrap();
            assert_eq!(app.cleanup_unused_samples(), 0);
            assert!(copy.is_file());
            assert_eq!(app.save_project().expect("save again"), None);

            let moved = empty_dir("drumkit_moved");
            copy_dir(&dir, &moved);
            std::fs::remove_dir_all(&dir).unwrap();
            let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
            reopened.open_project(moved.clone()).expect("open");
            let msg = reopened.status_message.as_deref().unwrap_or_default();
            assert!(!msg.contains("not found"), "{msg:?}");
            let names = reopened.tracks[0].track.note_names_cached();
            assert_eq!(
                crate::midi_clip::note_name_override(36, &names),
                outside.file_stem().map(|s| s.to_string_lossy()).as_deref()
            );
            assert!(pad_energy(&reopened, 0, 36) > 1.0, "pad 1 plays its sample");
            assert_eq!(pad_energy(&reopened, 0, 38), 0.0, "pad 3 holds nothing");

            assert_eq!(reopened.cleanup_unused_samples(), 0);
            assert!(moved.join("samples").join(file_name).is_file());
            assert_eq!(reopened.save_project().expect("save again"), None);
            std::fs::remove_dir_all(&moved).ok();
        });
    }
}

#[cfg(test)]
mod track_id_tests {
    use super::*;
    use crate::parameters::{ParameterId, ParameterOwner};
    use crate::track_hierarchy::check_invariants;
    use crate::{InstrumentKind, RouteEdge, RouteTarget};
    use eframe::egui;

    fn temp_project_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "slimphonic_track_ids_{name}_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Bus "Drums" with a Linked Automation Track on its volume, Bus "Verb"
    /// routed into Drums, then Verb moved to the top: positions and ids
    /// now differ.
    fn app_with_hierarchy() -> SlimphonicApp {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let drums = app.add_track(InstrumentKind::Bus);
        app.tracks[drums].name = "Drums".to_string();
        let drums_id = app.tracks[drums].id;
        let auto = app.add_automation_track();
        app.tracks[auto].name = "Drums volume".to_string();
        app.tracks[auto].parent_id = Some(drums_id);
        app.tracks[auto].linked_to = Some(drums_id);
        app.tracks[auto].automation_targets = vec![ParameterId::PluginParam(
            ParameterOwner::TrackStrip(drums_id),
            0,
        )];
        let verb = app.add_track(InstrumentKind::Bus);
        app.tracks[verb].name = "Verb".to_string();
        app.tracks[verb].route_targets = vec![RouteEdge {
            target: RouteTarget::Track(drums_id),
            gain: 70.0,
        }];
        let verb_id = app.tracks[verb].id;
        let order = vec![verb_id, drums_id, app.tracks[auto].id];
        app.reorder_tracks(&order);
        assert_eq!(check_invariants(&app.tracks), Ok(()));
        app
    }

    fn by_name<'a>(app: &'a SlimphonicApp, name: &str) -> &'a crate::Track {
        app.tracks.iter().find(|t| t.name == name).expect(name)
    }

    fn assert_same_structure(app: &SlimphonicApp) {
        let names: Vec<&str> = app.tracks.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, vec!["Verb", "Drums", "Drums volume"]);
        let drums = by_name(app, "Drums").id;
        let auto = by_name(app, "Drums volume");
        assert_eq!(auto.parent_id, Some(drums));
        assert_eq!(auto.linked_to, Some(drums));
        assert_eq!(
            auto.automation_targets,
            vec![ParameterId::PluginParam(
                ParameterOwner::TrackStrip(drums),
                0
            )]
        );
        assert_eq!(
            by_name(app, "Verb").route_targets,
            vec![RouteEdge {
                target: RouteTarget::Track(drums),
                gain: 70.0
            }]
        );
        assert_eq!(check_invariants(&app.tracks), Ok(()));
    }

    #[test]
    fn ids_hierarchy_and_routes_round_trip_by_id_after_a_reorder() {
        crate::settings::with_temp_config_home(|| {
            let mut app = app_with_hierarchy();
            let saved_ids: Vec<u64> = app.tracks.iter().map(|t| t.id).collect();
            let dir = temp_project_dir("round_trip");
            app.project_dir = Some(dir.clone());
            app.save_project().expect("save");

            let file = project::read(&dir).expect("read back");
            let file_ids: Vec<u64> = file.tracks.iter().map(|t| t.id).collect();
            assert_eq!(file_ids, saved_ids, "project.json stores each track's id");

            // A fresh session keeps the saved ids.
            let mut fresh = SlimphonicApp::new(egui::Context::default(), None, None);
            fresh.open_project(dir.clone()).expect("open");
            assert_same_structure(&fresh);
            let fresh_ids: Vec<u64> = fresh.tracks.iter().map(|t| t.id).collect();
            assert_eq!(fresh_ids, saved_ids);
            let next = fresh.add_track_with_name("new".to_string());
            assert!(
                saved_ids.iter().all(|id| *id < fresh.tracks[next].id),
                "the allocator stays above every loaded id"
            );

            // Reopened in the session that made it: its ids are taken, so
            // the tracks get fresh ones and every reference follows.
            app.open_project(dir.clone()).expect("reopen");
            assert_same_structure(&app);
            assert!(app.tracks.iter().all(|t| !saved_ids.contains(&t.id)));

            std::fs::remove_dir_all(&dir).ok();
        });
    }

    #[test]
    fn lost_target_names_round_trip() {
        crate::settings::with_temp_config_home(|| {
            let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
            let auto = app.add_automation_track();
            app.tracks[auto].lost_targets = vec!["Bus — Delay — Time".to_string()];
            let dir = temp_project_dir("lost_targets");
            app.project_dir = Some(dir.clone());
            app.save_project().expect("save");
            let mut fresh = SlimphonicApp::new(egui::Context::default(), None, None);
            fresh.open_project(dir.clone()).expect("open");
            let reloaded = fresh
                .tracks
                .iter()
                .find(|t| t.kind == crate::TrackKind::Automation)
                .unwrap();
            assert_eq!(
                reloaded.lost_targets,
                vec!["Bus — Delay — Time".to_string()]
            );
            std::fs::remove_dir_all(&dir).ok();
        });
    }

    /// A Group is saved by its kind name and opens again holding the same
    /// tracks, with their routes into it.
    #[test]
    fn a_group_and_its_members_round_trip() {
        crate::settings::with_temp_config_home(|| {
            let mut app = app_with_hierarchy();
            let verb = by_name(&app, "Verb").id;
            let drums = by_name(&app, "Drums").id;
            let group = app.group_tracks(&[verb, drums]).expect("grouped");
            let dir = temp_project_dir("group");
            app.project_dir = Some(dir.clone());
            app.save_project().expect("save");
            let file = project::read(&dir).expect("read back");
            assert_eq!(file.tracks[0].kind, "group");

            let mut fresh = SlimphonicApp::new(egui::Context::default(), None, None);
            fresh.open_project(dir.clone()).expect("open");
            let names: Vec<&str> = fresh.tracks.iter().map(|t| t.name.as_str()).collect();
            assert_eq!(names, vec!["Group", "Verb", "Drums", "Drums volume"]);
            assert_eq!(fresh.tracks[0].kind, crate::TrackKind::Group);
            assert_eq!(by_name(&fresh, "Verb").parent_id, Some(group));
            assert_eq!(by_name(&fresh, "Drums").parent_id, Some(group));
            assert_eq!(
                by_name(&fresh, "Drums").route_targets,
                vec![RouteEdge {
                    target: RouteTarget::Track(group),
                    gain: 100.0
                }]
            );
            assert_eq!(check_invariants(&fresh.tracks), Ok(()));
            std::fs::remove_dir_all(&dir).ok();
        });
    }

    #[test]
    fn a_broken_hierarchy_in_a_hand_edited_project_is_reported_and_repaired() {
        crate::settings::with_temp_config_home(|| {
            let mut app = app_with_hierarchy();
            let dir = temp_project_dir("broken");
            app.project_dir = Some(dir.clone());
            app.save_project().expect("save");

            // The linked child moved above its parent, and Verb claims a
            // parent that doesn't exist.
            let mut file = project::read(&dir).expect("read back");
            file.tracks.swap(1, 2);
            file.tracks[0].parent_id = Some(424_242);
            project::write(&dir, &file).expect("write back");

            let mut reloaded = SlimphonicApp::new(egui::Context::default(), None, None);
            reloaded.open_project(dir.clone()).expect("opens anyway");
            assert_same_structure(&reloaded);
            let msg = reloaded.status_message.clone().unwrap_or_default();
            assert!(msg.contains("parent"), "{msg}");
            assert!(msg.contains("directly below"), "{msg}");

            // A kind its parent can't hold, linked to it.
            let mut file = project::read(&dir).expect("read back");
            let verb = file.tracks.iter().position(|t| t.name == "Verb").unwrap();
            let drums_id = file.tracks.iter().find(|t| t.name == "Drums").unwrap().id;
            file.tracks[verb].parent_id = Some(drums_id);
            file.tracks[verb].linked_to = Some(drums_id);
            project::write(&dir, &file).expect("write back");
            let mut reloaded = SlimphonicApp::new(egui::Context::default(), None, None);
            reloaded.open_project(dir.clone()).expect("opens anyway");
            assert_same_structure(&reloaded);
            let msg = reloaded.status_message.clone().unwrap_or_default();
            assert!(msg.contains("can't hold"), "{msg}");

            std::fs::remove_dir_all(&dir).ok();
        });
    }

    #[test]
    fn unusable_levels_in_a_hand_edited_project_are_reported_and_clamped() {
        crate::settings::with_temp_config_home(|| {
            let mut app = app_with_hierarchy();
            let dir = temp_project_dir("bad_levels");
            app.project_dir = Some(dir.clone());
            app.save_project().expect("save");
            let mut file = project::read(&dir).expect("read back");
            let drums = file.tracks.iter().position(|t| t.name == "Drums").unwrap();
            file.tracks[drums].output_volume = 99_999.0;
            file.tracks[drums].pan = -5.0;
            project::write(&dir, &file).expect("write back");

            let mut reloaded = SlimphonicApp::new(egui::Context::default(), None, None);
            reloaded.open_project(dir.clone()).expect("opens anyway");
            let track = &by_name(&reloaded, "Drums").track;
            assert_eq!(track.output_gain(), VOLUME_MAX);
            assert_eq!(track.pan(), 0.0);
            let msg = reloaded.status_message.clone().unwrap_or_default();
            assert!(msg.contains("volume") && msg.contains("99999"), "{msg}");
            assert!(msg.contains("pan"), "{msg}");
            std::fs::remove_dir_all(&dir).ok();
        });
    }

    /// `1e999` in a hand-edited file reaches `level_from_data` as
    /// infinity: it falls back to the default instead of the audio thread.
    #[test]
    fn a_non_finite_level_falls_back_to_the_default() {
        let mut warnings = LoadWarnings::default();
        for bad in [f32::INFINITY, f32::NEG_INFINITY, f32::NAN] {
            assert_eq!(
                level_from_data(bad, 100.0, VOLUME_MAX, (1, "volume"), &mut warnings),
                100.0
            );
        }
        assert_eq!(
            level_from_data(50.0, 100.0, VOLUME_MAX, (1, "volume"), &mut warnings),
            50.0
        );
        let message = warnings.into_status_message("x").unwrap();
        assert_eq!(message.matches("isn't usable").count(), 3, "{message}");
    }

    #[test]
    fn an_unknown_track_kind_is_reported_and_loads_as_an_instrument() {
        crate::settings::with_temp_config_home(|| {
            let mut app = app_with_hierarchy();
            let dir = temp_project_dir("unknown_kind");
            app.project_dir = Some(dir.clone());
            app.save_project().expect("save");
            let mut file = project::read(&dir).expect("read back");
            let drums = file.tracks.iter().position(|t| t.name == "Drums").unwrap();
            file.tracks[drums].kind = "Group".to_string();
            project::write(&dir, &file).expect("write back");

            let mut reloaded = SlimphonicApp::new(egui::Context::default(), None, None);
            reloaded.open_project(dir.clone()).expect("opens anyway");
            let msg = reloaded.status_message.clone().unwrap_or_default();
            assert!(msg.contains("unknown kind \"Group\""), "{msg}");
            assert!(msg.contains("treated as an instrument"), "{msg}");
            std::fs::remove_dir_all(&dir).ok();
        });
    }

    #[test]
    fn a_link_to_a_missing_track_is_reported() {
        crate::settings::with_temp_config_home(|| {
            let mut app = app_with_hierarchy();
            let dir = temp_project_dir("missing_link");
            app.project_dir = Some(dir.clone());
            app.save_project().expect("save");
            let mut file = project::read(&dir).expect("read back");
            let auto = file
                .tracks
                .iter()
                .position(|t| t.name == "Drums volume")
                .unwrap();
            file.tracks[auto].linked_to = Some(424_242);
            project::write(&dir, &file).expect("write back");

            let mut reloaded = SlimphonicApp::new(egui::Context::default(), None, None);
            reloaded.open_project(dir.clone()).expect("opens anyway");
            let msg = reloaded.status_message.clone().unwrap_or_default();
            assert!(msg.contains("it was linked to doesn't exist"), "{msg}");
            std::fs::remove_dir_all(&dir).ok();
        });
    }

    #[test]
    fn the_largest_saved_track_id_does_not_overflow_the_allocator() {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        app.add_track_with_id("Huge".to_string(), u64::MAX);
        assert_eq!(app.next_track_id, u64::MAX);
    }

    #[test]
    fn a_duplicate_track_id_gets_a_fresh_one_and_is_reported() {
        crate::settings::with_temp_config_home(|| {
            let mut app = app_with_hierarchy();
            let dir = temp_project_dir("duplicate");
            app.project_dir = Some(dir.clone());
            app.save_project().expect("save");
            // Verb (first in the file) takes the linked track's id.
            let mut file = project::read(&dir).expect("read back");
            let auto_id = file.tracks[2].id;
            file.tracks[0].id = auto_id;
            project::write(&dir, &file).expect("write back");

            let mut reloaded = SlimphonicApp::new(egui::Context::default(), None, None);
            reloaded.open_project(dir.clone()).expect("opens anyway");
            let ids: std::collections::HashSet<u64> =
                reloaded.tracks.iter().map(|t| t.id).collect();
            assert_eq!(ids.len(), 3, "every track has its own id");
            let msg = reloaded.status_message.clone().unwrap_or_default();
            assert!(msg.contains("already taken"), "{msg}");
            assert_eq!(check_invariants(&reloaded.tracks), Ok(()));

            std::fs::remove_dir_all(&dir).ok();
        });
    }

    /// Height, expanded multiple and fold state survive a save and open:
    /// a folded Group, its member's height to return to, an Expanded
    /// track with its own multiple, and a Hidden one.
    #[test]
    fn heights_and_fold_state_round_trip() {
        use crate::track_layout::{HeightState, TrackHeight};
        crate::settings::with_temp_config_home(|| {
            let mut app = app_with_hierarchy();
            let verb = by_name(&app, "Verb").id;
            let drums = by_name(&app, "Drums").id;
            let group = app.group_tracks(&[verb, drums]).expect("grouped");
            let expanded = TrackHeight {
                state: HeightState::Expanded,
                expanded_multiple: Some(3.0),
            };
            for t in app.tracks.iter_mut() {
                match t.name.as_str() {
                    "Group" => t.folded = true,
                    "Verb" => t.height_before_fold = Some(expanded),
                    "Drums" => t.height.state = HeightState::Hidden,
                    _ => {}
                }
            }
            let dir = temp_project_dir("heights");
            app.project_dir = Some(dir.clone());
            app.save_project().expect("save");

            let mut fresh = SlimphonicApp::new(egui::Context::default(), None, None);
            fresh.open_project(dir.clone()).expect("open");
            assert_eq!(fresh.status_message.as_deref(), Some("Project ready."));
            let g = fresh.tracks.iter().find(|t| t.id == group).unwrap();
            assert!(g.folded);
            assert_eq!(by_name(&fresh, "Verb").height_before_fold, Some(expanded));
            assert_eq!(by_name(&fresh, "Drums").height.state, HeightState::Hidden);
            assert_eq!(
                by_name(&fresh, "Drums volume").height,
                TrackHeight::STANDARD
            );

            // An Expanded track with its own multiple, unfolded.
            fresh.tracks.iter_mut().for_each(|t| {
                t.folded = false;
                t.height_before_fold = None;
            });
            fresh.tracks[1].height = expanded;
            fresh.save_project().expect("save");
            let mut again = SlimphonicApp::new(egui::Context::default(), None, None);
            again.open_project(dir.clone()).expect("open");
            assert_eq!(again.tracks[1].height, expanded);
            std::fs::remove_dir_all(&dir).ok();
        });
    }

    /// A hand-edited file's impossible heights are put right and reported
    /// through the load's warnings: a folded track holding nothing, a
    /// height to return to on a track no folded track holds, and a
    /// multiple out of range. An Expanded Automation track is valid.
    #[test]
    fn invalid_heights_in_a_hand_edited_project_are_reported_and_repaired() {
        use crate::track_layout::HeightState;
        crate::settings::with_temp_config_home(|| {
            let mut app = app_with_hierarchy();
            let dir = temp_project_dir("bad_heights");
            app.project_dir = Some(dir.clone());
            app.save_project().expect("save");
            let mut file = project::read(&dir).expect("read back");
            let pos = |file: &project::ProjectFile, name: &str| {
                file.tracks.iter().position(|t| t.name == name).unwrap()
            };
            let (verb, drums, auto) = (
                pos(&file, "Verb"),
                pos(&file, "Drums"),
                pos(&file, "Drums volume"),
            );
            file.tracks[auto].height.state = project::HeightStateData::Expanded;
            // Verb holds nothing; Drums, holding its linked track, may fold.
            file.tracks[verb].folded = true;
            file.tracks[drums].folded = true;
            file.tracks[verb].height_before_fold = Some(file.tracks[verb].height);
            file.tracks[verb].height = project::TrackHeightData {
                state: project::HeightStateData::Expanded,
                expanded_multiple: Some(40.0),
            };
            project::write(&dir, &file).expect("write back");

            let mut reloaded = SlimphonicApp::new(egui::Context::default(), None, None);
            reloaded.open_project(dir.clone()).expect("opens anyway");
            let msg = reloaded.status_message.clone().unwrap_or_default();
            assert!(msg.starts_with("Project loaded with issues"), "{msg}");
            assert!(msg.contains("holds no tracks to fold"), "{msg}");
            assert!(msg.contains("no folded track holds it"), "{msg}");
            assert!(msg.contains("multiple"), "{msg}");
            assert!(!msg.contains("Drums volume"), "{msg}");
            assert_eq!(
                by_name(&reloaded, "Drums volume").height.state,
                HeightState::Expanded
            );
            assert!(!by_name(&reloaded, "Verb").folded);
            assert!(by_name(&reloaded, "Drums").folded);
            let verb = by_name(&reloaded, "Verb");
            assert_eq!(verb.height_before_fold, None);
            assert_eq!(verb.height.state, HeightState::Expanded);
            assert_eq!(verb.height.expanded_multiple, Some(4.0));
            std::fs::remove_dir_all(&dir).ok();
        });
    }

    #[test]
    fn a_routing_loop_in_a_hand_edited_project_is_broken_and_reported() {
        crate::settings::with_temp_config_home(|| {
            let mut app = app_with_hierarchy();
            let dir = temp_project_dir("loop");
            app.project_dir = Some(dir.clone());
            app.save_project().expect("save");
            // Drums back into Verb, which already feeds Drums.
            let mut file = project::read(&dir).expect("read back");
            let verb_id = file.tracks.iter().find(|t| t.name == "Verb").unwrap().id;
            let drums = file.tracks.iter().position(|t| t.name == "Drums").unwrap();
            file.tracks[drums]
                .route_targets
                .push(project::RouteEdgeData {
                    target: project::RouteTargetData::Track { track_id: verb_id },
                    gain: 100.0,
                });
            project::write(&dir, &file).expect("write back");

            let mut reloaded = SlimphonicApp::new(egui::Context::default(), None, None);
            reloaded.open_project(dir.clone()).expect("opens anyway");
            assert_same_structure(&reloaded);
            let edges = reloaded.connection_edges();
            let drums_id = by_name(&reloaded, "Drums").id;
            assert!(!edges.contains(&(drums_id, by_name(&reloaded, "Verb").id)));
            let msg = reloaded.status_message.clone().unwrap_or_default();
            assert!(msg.contains("routing loop"), "{msg}");

            std::fs::remove_dir_all(&dir).ok();
        });
    }
}

#[cfg(test)]
mod input_knob_tests {
    use super::*;
    use crate::parameters::{self, strip, ParameterId, ParameterOwner};
    use crate::InstrumentKind;
    use eframe::egui;

    /// An empty Instrument track with its input knobs off their defaults,
    /// plus a Bus (no input knobs).
    fn app_with_input_knobs() -> (SlimphonicApp, usize) {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let synth = app.add_empty_instrument_track();
        app.add_track(InstrumentKind::Bus);
        app.tracks[synth].track.set_input_gain(63.0);
        app.tracks[synth].track.set_input_pan(20.0);
        (app, synth)
    }

    #[test]
    fn input_gain_and_pan_round_trip_through_the_project_file() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, synth) = app_with_input_knobs();
            let dir =
                std::env::temp_dir().join(format!("slimphonic_input_knobs_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            app.project_dir = Some(dir.clone());
            app.save_project().expect("save");
            let file = project::read(&dir).expect("read back");
            assert_eq!(
                (
                    file.tracks[synth].input_volume,
                    file.tracks[synth].input_pan
                ),
                (63.0, 20.0)
            );

            let mut fresh = SlimphonicApp::new(egui::Context::default(), None, None);
            fresh.open_project(dir.clone()).expect("open");
            assert_eq!(fresh.tracks[synth].track.input_gain(), 63.0);
            assert_eq!(fresh.tracks[synth].track.input_pan(), 20.0);
            std::fs::remove_dir_all(&dir).ok();
        });
    }

    #[test]
    fn undo_restores_input_gain_and_pan() {
        let (mut app, synth) = app_with_input_knobs();
        app.push_app_undo();
        app.tracks[synth].track.set_input_gain(10.0);
        app.tracks[synth].track.set_input_pan(90.0);
        app.undo();
        assert_eq!(app.tracks[synth].track.input_gain(), 63.0);
        assert_eq!(app.tracks[synth].track.input_pan(), 20.0);
    }

    /// The input knobs are automatable track knobs on the tracks that show
    /// them, after Volume and Pan.
    #[test]
    fn the_input_knobs_are_listed_for_the_tracks_that_show_them() {
        let (app, synth) = app_with_input_knobs();
        let params = parameters::list_parameters(&app.tracks, None);
        let strip_indices = |track_id: u64| -> Vec<usize> {
            params
                .iter()
                .filter_map(|p| match p.id {
                    ParameterId::PluginParam(ParameterOwner::TrackStrip(id), index)
                        if id == track_id =>
                    {
                        Some(index)
                    }
                    _ => None,
                })
                .collect()
        };
        assert_eq!(
            strip_indices(app.tracks[synth].id),
            vec![
                strip::VOLUME,
                strip::PAN,
                strip::INPUT_GAIN,
                strip::INPUT_PAN
            ]
        );
        let bus = app
            .tracks
            .iter()
            .find(|t| t.kind == TrackKind::Bus)
            .unwrap();
        assert_eq!(strip_indices(bus.id), vec![strip::VOLUME, strip::PAN]);
        let gain = parameters::track_input_gain(&app.tracks[synth]);
        assert_eq!(gain.name, "Input gain");
        assert_eq!(gain.get(), 63.0);
        assert_eq!(
            parameters::track_input_pan(&app.tracks[synth]).name,
            "Input pan"
        );
    }
}

/// Every format's saved state through one project file: what
/// `plugin_source::SavedPluginState` and `NativeGui::save_state` are for.
#[cfg(test)]
mod plugin_state_round_trip_tests {
    use super::*;
    use crate::plugin_source::SavedPluginState;
    use crate::AnyPluginInfo;
    use eframe::egui;

    fn empty_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "slimphonic_plugin_state_{name}_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn save_and_reopen(app: &mut SlimphonicApp, dir: &Path) -> SlimphonicApp {
        app.save_project_as(dir.to_path_buf()).expect("save");
        let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
        reopened.open_project(dir.to_path_buf()).expect("open");
        reopened
    }

    fn encoded(state: Option<SavedPluginState>) -> Option<Vec<u8>> {
        state.map(|state| state.encode())
    }

    fn instrument_state(app: &SlimphonicApp, idx: usize) -> Option<Vec<u8>> {
        encoded(app.tracks[idx].track.save_instrument_state(None))
    }

    fn effect_state(app: &SlimphonicApp, idx: usize, slot: usize) -> Option<Vec<u8>> {
        encoded(app.tracks[idx].track.effects.snapshot()[slot].save_state(None))
    }

    fn first_value(controls: &[effects::EffectControl]) -> f32 {
        controls[0].value.get()
    }

    /// A CLAP instrument and a CLAP effect come back with their whole
    /// state byte for byte; a LADSPA effect, which keeps none, with its
    /// parameter values.
    #[test]
    fn clap_and_ladspa_state_round_trips_through_a_project() {
        crate::settings::with_temp_config_home(|| {
            let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
            let drumkit = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("plugins/slimphonic_drumkit/drumkit.clap");
            let idx =
                app.add_track_with_clap_plugin(&drumkit, crate::BUNDLED_DRUMKIT_ID, "Drum Kit");
            let handle = app.tracks[idx].slot.handle().unwrap().clone();
            handle.controls[0].value.set(handle.controls[0].min());
            let gate = crate::clap_host::plugins_in_file(
                &PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("plugins/slimphonic_gate/gate.clap"),
            )
            .expect("the bundled Gate scans")
            .remove(0);
            let chain = app.tracks[idx].track.clone();
            app.add_effect_to_chain(&chain.effects, &AnyPluginInfo::from_arc(Arc::new(gate)));
            chain.effects.snapshot()[0]
                .controls
                .iter()
                .find(|c| c.has_name("Threshold"))
                .expect("the Gate's Threshold")
                .value
                .set(-20.0);
            let ladspa = crate::ladspa::scan_plugins()
                .into_iter()
                .find(|p| p.control_count > 0 && p.audio_in_count > 0);
            if let Some(info) = &ladspa {
                app.add_effect_to_chain(
                    &chain.effects,
                    &AnyPluginInfo::from_arc(Arc::new(info.clone())),
                );
                let slot = &chain.effects.snapshot()[1];
                let control = &slot.controls[0];
                control.value.set((control.min() + control.max()) / 2.0);
            } else {
                eprintln!("no LADSPA effect installed: only the CLAP half is checked");
            }

            let synth_state = instrument_state(&app, idx).expect("the Drum Kit keeps a state");
            let gate_state = effect_state(&app, idx, 0).expect("the Gate keeps a state");
            let ladspa_value = ladspa
                .as_ref()
                .map(|_| first_value(&chain.effects.snapshot()[1].controls));

            let dir = empty_dir("clap_ladspa");
            let reopened = save_and_reopen(&mut app, &dir);
            assert_eq!(instrument_state(&reopened, 0), Some(synth_state));
            assert_eq!(effect_state(&reopened, 0, 0), Some(gate_state));
            let slots = reopened.tracks[0].track.effects.snapshot();
            if let Some(value) = ladspa_value {
                assert_eq!(slots.len(), 2);
                assert!(slots[1].save_state(None).is_none(), "LADSPA keeps no state");
                assert_eq!(first_value(&slots[1].controls), value);
            }
            let msg = reopened.status_message.as_deref().unwrap_or_default();
            assert!(!msg.contains("refused"), "got: {msg:?}");
            std::fs::remove_dir_all(&dir).ok();
        });
    }

    /// An effect inserted before an automated one moves it up a position;
    /// the project stores the target by the position it has at save time,
    /// so it comes back on the same plugin, not on the newcomer.
    #[test]
    fn an_effect_inserted_before_an_automated_one_keeps_the_target_on_it() {
        crate::settings::with_temp_config_home(|| {
            let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
            let bundled = |dir: &str, file: &str| {
                let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("plugins")
                    .join(dir)
                    .join(file);
                let info = crate::clap_host::plugins_in_file(&path)
                    .expect("the bundled plugin scans")
                    .remove(0);
                AnyPluginInfo::from_arc(Arc::new(info))
            };
            let idx = app.add_empty_instrument_track();
            let chain = app.tracks[idx].track.clone();
            app.add_effect_to_chain(&chain.effects, &bundled("slimphonic_reverb", "reverb.clap"));
            let reverb = chain.effects.snapshot()[0].id;
            let auto = app.add_automation_track();
            let target = parameters::ParameterId::PluginParam(
                parameters::ParameterOwner::TrackEffect(app.tracks[idx].id, reverb),
                0,
            );
            assert!(app.tracks[auto].add_automation_target(target));
            app.add_effect_to_chain_at(
                &chain.effects,
                &bundled("slimphonic_gate", "gate.clap"),
                Some(0),
            );

            let dir = empty_dir("insert_before_automated");
            let reopened = save_and_reopen(&mut app, &dir);
            let ridx = reopened
                .tracks
                .iter()
                .position(|t| t.id == app.tracks[idx].id)
                .unwrap();
            let slots = reopened.tracks[ridx].track.effects.snapshot();
            let names: Vec<&str> = slots.iter().map(|s| s.display_name.as_str()).collect();
            assert_eq!(names, ["Gate", "Reverb"]);
            let rauto = reopened
                .tracks
                .iter()
                .position(|t| t.id == app.tracks[auto].id)
                .unwrap();
            assert_eq!(
                reopened.tracks[rauto].automation_targets,
                vec![parameters::ParameterId::PluginParam(
                    parameters::ParameterOwner::TrackEffect(reopened.tracks[ridx].id, slots[1].id),
                    0,
                )]
            );
            std::fs::remove_dir_all(&dir).ok();
        });
    }

    /// The same for VST3: Surge XT as the instrument, Surge XT Effects on
    /// its chain, each coming back with its component and controller
    /// state.
    #[test]
    #[ignore = "needs Surge XT VST3 installed"]
    fn live_surge_xt_vst3_state_round_trips_through_a_project() {
        let plugins = crate::vst3_host::scan_plugins();
        let instrument = plugins
            .iter()
            .find(|p| p.is_instrument && p.name == "Surge XT")
            .cloned();
        let effect = plugins
            .iter()
            .find(|p| p.name == "Surge XT Effects")
            .cloned();
        let (Some(instrument), Some(effect)) = (instrument, effect) else {
            eprintln!("skipping: Surge XT VST3 not installed");
            return;
        };
        crate::settings::with_temp_config_home(|| {
            let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
            let instrument = AnyPluginInfo::from_arc(Arc::new(instrument));
            let idx = app.add_track_with_plugin(&instrument.source(), instrument.name());
            let chain = app.tracks[idx].track.clone();
            app.add_effect_to_chain(&chain.effects, &AnyPluginInfo::from_arc(Arc::new(effect)));
            assert_eq!(chain.effects.snapshot().len(), 1, "Surge XT Effects loaded");

            let synth_state = instrument_state(&app, idx).expect("Surge XT keeps a state");
            let effect_state_before =
                effect_state(&app, idx, 0).expect("Surge XT Effects keeps a state");
            assert!(matches!(
                app.tracks[idx].track.save_instrument_state(None),
                Some(SavedPluginState::Vst3(_))
            ));

            let dir = empty_dir("vst3");
            let reopened = save_and_reopen(&mut app, &dir);
            let ridx = reopened.tracks.len() - 1;
            assert_eq!(instrument_state(&reopened, ridx), Some(synth_state));
            assert_eq!(effect_state(&reopened, ridx, 0), Some(effect_state_before));
            let msg = reopened.status_message.as_deref().unwrap_or_default();
            assert!(!msg.contains("refused"), "got: {msg:?}");
            reopened
                .tracks
                .iter()
                .for_each(|t| t.track.set_instrument(None));
            app.graceful_shutdown_plugins();
            std::fs::remove_dir_all(&dir).ok();
        });
    }
}

#[cfg(test)]
mod sample_clip_fields_tests {
    use super::*;
    use crate::app_samples::sample_clip_instance_tests::temp_wav;
    use crate::clip_mix::ClipFade;
    use eframe::egui;

    fn fade(manual_secs: Option<f32>, tension: f32) -> project::ClipFadeData {
        project::ClipFadeData {
            manual_secs,
            shape: project::FadeShapeData::SCurve,
            tension,
        }
    }

    fn saved_project(name: &str) -> (PathBuf, PathBuf) {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let track = app.add_track(crate::InstrumentKind::Sample);
        let wav = temp_wav(name, 44100, 4410);
        app.create_sample_instance(track, &wav, 0.0);
        app.tracks[track].sample_instances[0].fade_in = ClipFade {
            manual_secs: Some(0.125),
            shape: curve::FadeShape::Single,
            tension: -0.5,
        };
        app.tracks[track].sample_instances[0].gain_db = -3.5;
        app.declick_clip_edges = false;
        let dir = std::env::temp_dir().join(format!(
            "slimphonic_clip_fields_{name}_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        app.save_project_as(dir.clone()).expect("save");
        (dir, wav)
    }

    #[test]
    fn fades_gain_and_the_declick_flag_round_trip_through_the_project_file() {
        crate::settings::with_temp_config_home(|| {
            let (dir, wav) = saved_project("round_trip");
            let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
            assert!(reopened.declick_clip_edges, "on by default");
            reopened.open_project(dir.clone()).expect("open");
            let track = reopened
                .tracks
                .iter()
                .find(|t| !t.sample_instances.is_empty())
                .unwrap();
            let inst = &track.sample_instances[0];
            assert_eq!(
                inst.fade_in,
                ClipFade {
                    manual_secs: Some(0.125),
                    shape: curve::FadeShape::Single,
                    tension: -0.5
                }
            );
            assert_eq!(inst.fade_out, ClipFade::default());
            assert_eq!(inst.gain_db, -3.5);
            assert!(!reopened.declick_clip_edges);
            std::fs::remove_dir_all(&dir).ok();
            let _ = std::fs::remove_file(wav);
        });
    }

    #[test]
    fn tempo_and_stretch_round_trip() {
        crate::settings::with_temp_config_home(|| {
            let (dir, wav) = saved_project("stretch_round_trip");
            let path = dir.join("project.json");
            let mut json: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            json["sample_library"][0]["tempo_bpm"] = serde_json::json!(100.0);
            let track = json["tracks"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|t| !t["sample_instances"].as_array().unwrap().is_empty())
                .unwrap();
            track["sample_instances"][0]["stretch"] = serde_json::json!({"ratio": 1.5});
            std::fs::write(&path, serde_json::to_string(&json).unwrap()).unwrap();

            let mut opened = SlimphonicApp::new(egui::Context::default(), None, None);
            opened.open_project(dir.clone()).expect("open");
            assert_eq!(opened.sample_library[0].tempo_bpm, Some(100.0));
            let idx = opened
                .tracks
                .iter()
                .position(|t| !t.sample_instances.is_empty())
                .unwrap();
            assert_eq!(
                opened.tracks[idx].sample_instances[0].stretch,
                crate::clip_mix::ClipStretch::Ratio(1.5)
            );
            opened.tracks[idx].sample_instances[0].stretch = crate::clip_mix::ClipStretch::ToTempo;
            opened.save_project_as(dir.clone()).expect("save");
            let mut again = SlimphonicApp::new(egui::Context::default(), None, None);
            again.open_project(dir.clone()).expect("open");
            let idx = again
                .tracks
                .iter()
                .position(|t| !t.sample_instances.is_empty())
                .unwrap();
            assert_eq!(
                again.tracks[idx].sample_instances[0].stretch,
                crate::clip_mix::ClipStretch::ToTempo
            );
            assert_eq!(again.sample_library[0].tempo_bpm, Some(100.0));
            std::fs::remove_dir_all(&dir).ok();
            let _ = std::fs::remove_file(wav);
        });
    }

    #[test]
    fn a_bad_ratio_or_tempo_loads_with_a_line() {
        crate::settings::with_temp_config_home(|| {
            let (dir, wav) = saved_project("bad_stretch");
            let path = dir.join("project.json");
            let mut json: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            json["sample_library"][0]["tempo_bpm"] = serde_json::json!(5.0);
            let track = json["tracks"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|t| !t["sample_instances"].as_array().unwrap().is_empty())
                .unwrap();
            track["sample_instances"][0]["stretch"] = serde_json::json!({"ratio": 9.0});
            std::fs::write(&path, serde_json::to_string(&json).unwrap()).unwrap();

            let mut opened = SlimphonicApp::new(egui::Context::default(), None, None);
            opened.open_project(dir.clone()).expect("open");
            assert_eq!(opened.sample_library[0].tempo_bpm, None, "dropped");
            let inst = &opened
                .tracks
                .iter()
                .find(|t| !t.sample_instances.is_empty())
                .unwrap()
                .sample_instances[0];
            assert_eq!(inst.stretch, crate::clip_mix::ClipStretch::Ratio(4.0));
            let msg = opened.status_message.clone().unwrap_or_default();
            assert_eq!(msg.matches("invalid tempo").count(), 1, "got: {msg:?}");
            assert_eq!(msg.matches("stretch ratio").count(), 1, "got: {msg:?}");
            std::fs::remove_dir_all(&dir).ok();
            let _ = std::fs::remove_file(wav);
        });
    }

    #[test]
    fn a_project_without_the_stretch_fields_loads_unstretched() {
        crate::settings::with_temp_config_home(|| {
            let (dir, wav) = saved_project("no_stretch_fields");
            let path = dir.join("project.json");
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(
                !text.contains("\"stretch\""),
                "an unstretched clip writes no key"
            );
            let mut opened = SlimphonicApp::new(egui::Context::default(), None, None);
            opened.open_project(dir.clone()).expect("open");
            let inst = &opened
                .tracks
                .iter()
                .find(|t| !t.sample_instances.is_empty())
                .unwrap()
                .sample_instances[0];
            assert_eq!(inst.stretch, crate::clip_mix::ClipStretch::Off);
            assert_eq!(opened.status_message.as_deref(), Some("Project ready."));
            std::fs::remove_dir_all(&dir).ok();
            let _ = std::fs::remove_file(wav);
        });
    }

    #[test]
    fn a_hand_edited_invalid_fade_loads_as_the_default_with_one_warning() {
        crate::settings::with_temp_config_home(|| {
            let (dir, wav) = saved_project("invalid_fields");
            let path = dir.join("project.json");
            let mut json: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            let sample_track = json["tracks"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|t| !t["sample_instances"].as_array().unwrap().is_empty())
                .unwrap();
            let inst = &mut sample_track["sample_instances"][0];
            inst["fade_in"]["tension"] = serde_json::json!(7.0);
            inst["fade_out"]["manual_secs"] = serde_json::json!(-1.0);
            inst["gain_db"] = serde_json::json!(500.0);
            std::fs::write(&path, serde_json::to_string(&json).unwrap()).unwrap();

            let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
            reopened.open_project(dir.clone()).expect("open");
            let inst = &reopened
                .tracks
                .iter()
                .find(|t| !t.sample_instances.is_empty())
                .unwrap()
                .sample_instances[0];
            assert_eq!(inst.fade_in, ClipFade::default());
            assert_eq!(inst.fade_out, ClipFade::default());
            assert_eq!(inst.gain_db, crate::clip_mix::MAX_GAIN_DB, "clamped");
            let msg = reopened.status_message.clone().unwrap_or_default();
            assert_eq!(
                msg.matches("invalid fade or gain").count(),
                1,
                "got: {msg:?}"
            );
            std::fs::remove_dir_all(&dir).ok();
            let _ = std::fs::remove_file(wav);
        });
    }

    #[test]
    fn an_s_curve_fade_with_a_negative_tension_loads_clamped_with_one_warning() {
        crate::settings::with_temp_config_home(|| {
            let (dir, wav) = saved_project("negative_s");
            let path = dir.join("project.json");
            let mut json: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            let sample_track = json["tracks"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|t| !t["sample_instances"].as_array().unwrap().is_empty())
                .unwrap();
            let inst = &mut sample_track["sample_instances"][0];
            inst["fade_out"]["shape"] = serde_json::json!("s_curve");
            inst["fade_out"]["tension"] = serde_json::json!(-0.6);
            std::fs::write(&path, serde_json::to_string(&json).unwrap()).unwrap();

            let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
            reopened.open_project(dir.clone()).expect("open");
            let inst = &reopened
                .tracks
                .iter()
                .find(|t| !t.sample_instances.is_empty())
                .unwrap()
                .sample_instances[0];
            assert_eq!(inst.fade_out.shape, curve::FadeShape::SCurve);
            assert_eq!(inst.fade_out.tension, 0.0);
            assert_eq!(
                inst.fade_in.tension, -0.5,
                "a Single fade keeps its negative tension"
            );
            let msg = reopened.status_message.clone().unwrap_or_default();
            assert_eq!(
                msg.matches("invalid fade or gain").count(),
                1,
                "got: {msg:?}"
            );
            std::fs::remove_dir_all(&dir).ok();
            let _ = std::fs::remove_file(wav);
        });
    }

    #[test]
    fn an_old_project_s_hidden_sampler_is_ignored_with_one_warning() {
        crate::settings::with_temp_config_home(|| {
            let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
            app.add_track(crate::InstrumentKind::Sampler);
            app.add_track(crate::InstrumentKind::Sample);
            app.add_track(crate::InstrumentKind::Recording);
            let dir =
                std::env::temp_dir().join(format!("slimphonic_old_sampler_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            app.save_project_as(dir.clone()).expect("save");
            // An older file: the Sample and Recording tracks carry a Sampler.
            let path = dir.join("project.json");
            let mut json: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            let tracks = json["tracks"].as_array_mut().unwrap();
            let sampler = tracks[0]["instrument"].clone();
            assert_eq!(sampler["kind"], "Plugin");
            tracks[1]["instrument"] = sampler.clone();
            tracks[2]["instrument"] = sampler;
            std::fs::write(&path, serde_json::to_string(&json).unwrap()).unwrap();

            let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
            reopened.open_project(dir.clone()).expect("open");
            assert!(matches!(reopened.tracks[0].slot, InstrumentSlot::Plugin(_)));
            for idx in [1, 2] {
                assert!(matches!(reopened.tracks[idx].slot, InstrumentSlot::Empty));
                assert!(reopened.tracks[idx].kind.supports_sample_clips());
            }
            let msg = reopened.status_message.clone().unwrap_or_default();
            assert_eq!(msg.matches("hidden Sampler").count(), 1, "got: {msg:?}");
            std::fs::remove_dir_all(&dir).ok();
        });
    }

    #[test]
    fn nan_negative_and_out_of_range_fades_and_gains_are_rejected() {
        assert!(clip_fade_from_data(fade(None, 0.0)).is_some());
        assert!(clip_fade_from_data(fade(Some(0.0), 1.0)).is_some());
        assert!(clip_fade_from_data(fade(Some(f32::NAN), 0.0)).is_none());
        assert!(clip_fade_from_data(fade(Some(f32::INFINITY), 0.0)).is_none());
        assert!(clip_fade_from_data(fade(Some(-0.1), 0.0)).is_none());
        assert!(clip_fade_from_data(fade(None, f32::NAN)).is_none());
        assert!(clip_fade_from_data(fade(None, 1.5)).is_none());
        assert!(clip_fade_from_data(fade(None, -1.5)).is_none());
        assert_eq!(clip_gain_from_data(f32::NAN), None);
        assert_eq!(clip_gain_from_data(f32::NEG_INFINITY), None);
        assert_eq!(clip_gain_from_data(-500.0), Some(-96.0));
        assert_eq!(clip_gain_from_data(100.0), Some(24.0));
        assert_eq!(clip_gain_from_data(-3.0), Some(-3.0));
    }
}
