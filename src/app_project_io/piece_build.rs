//! The pieces of a save, each built from the session alone: no file written, no plugin asked.
//! A plugin's state file is named by the `StatePaths` the caller passes (the save's own, once
//! it wrote them; or `autosave.state_paths`, the last Full or Manual write's), so one piece can
//! be rebuilt alone and compared with what a save wrote.

use super::{
    audio_input_to_data, clip_fade_to_data, height_to_data, placement_to_data, plugin_data,
    stretch_to_data,
};
use crate::app_state::{StateOwner, StatePaths};
use crate::effects::{EffectChain, EffectControl, EffectSlot, SlotInput};
use crate::lock::LockIgnorePoison;
use crate::midi_performance::Performance;
use crate::missing_plugin::MissingPlugin;
use crate::plugin_source::{PluginSource, SavedPluginState};
use crate::project::pieces::{
    order_key, Clip, ClipBody, Lane, Machine, Master, Song, Sound, TempoRowView, TrackMachine,
};
use crate::{
    automation, midi_clip, midi_file, name_color, project, InstrumentHandle, InstrumentSlot,
    RouteEdge, RouteTarget, SlimphonicApp, Track,
};
use std::path::Path;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;

/// A MIDI clip's `.mid`: its bytes, and what the format could not hold (already worded).
pub(super) struct NotesFile {
    pub bytes: Vec<u8>,
    pub lost: Option<String>,
}

/// A plugin the song holds, with the one lookup and fetch every caller shares.
pub(super) enum Held<'a> {
    Effect(Arc<EffectSlot>),
    Instrument(&'a Track, &'a InstrumentHandle),
    /// A plugin that is not running: its record is what it saved, kept as it was.
    Missing(StateOwner, Arc<MissingPlugin>),
}

impl Held<'_> {
    pub(super) fn of_slot(slot: &Arc<EffectSlot>) -> Held<'static> {
        match &slot.missing {
            Some(plugin) => Held::Missing(StateOwner::Effect(slot.id), plugin.clone()),
            None => Held::Effect(slot.clone()),
        }
    }

    pub(super) fn owner(&self) -> StateOwner {
        match self {
            Held::Effect(slot) => StateOwner::Effect(slot.id),
            Held::Instrument(track, _) => StateOwner::Instrument(track.id),
            Held::Missing(owner, _) => *owner,
        }
    }

    pub(super) fn source(&self) -> &PluginSource {
        match self {
            Held::Effect(slot) => &slot.source,
            Held::Instrument(_, handle) => &handle.source,
            Held::Missing(_, plugin) => &plugin.source,
        }
    }

    /// Asks the plugin for its state; a missing one hands out what it kept.
    pub(super) fn state(&self, heartbeat: Option<&AtomicU64>) -> Option<SavedPluginState> {
        match self {
            Held::Effect(slot) => slot.save_state(heartbeat),
            Held::Instrument(track, _) => track.track.save_instrument_state(heartbeat),
            Held::Missing(_, plugin) => plugin.saved.state.clone(),
        }
    }

    /// The plugin's record, its state file the one `paths` holds for it.
    fn data(&self, paths: &StatePaths) -> project::PluginData {
        let params = |controls: &[EffectControl]| {
            controls
                .iter()
                .map(|ctl| (ctl.name().to_string(), ctl.value.get()))
                .collect()
        };
        let (name, params) = match self {
            Held::Effect(slot) => (&slot.display_name, params(&slot.controls)),
            Held::Instrument(_, handle) => (&handle.display_name, params(&handle.controls)),
            Held::Missing(_, plugin) => (&plugin.display_name, plugin.saved.params.clone()),
        };
        let source = self.source();
        plugin_data(
            source,
            name,
            params,
            state_path(paths, self.owner(), source),
        )
    }
}

/// The state file `paths` names for `owner`, only if it was made for `source`: a swapped
/// instrument keeps its owner id.
pub(super) fn state_path(
    paths: &StatePaths,
    owner: StateOwner,
    source: &PluginSource,
) -> Option<String> {
    paths
        .get(&owner)
        .filter(|(kept, _)| kept == source)
        .map(|(_, path)| path.clone())
}

fn placed(index: usize, body: ClipBody) -> Clip {
    Clip {
        deleted: false,
        order: order_key(index),
        body,
    }
}

fn instances(list: &[crate::AutomationClipInstance]) -> Vec<project::AutomationInstanceData> {
    list.iter()
        .map(|inst| project::AutomationInstanceData {
            id: Some(inst.id),
            clip_id: inst.clip_id,
            placement: placement_to_data(&inst.placement),
        })
        .collect()
}

/// A route to a track that is not here is written as it is: it may arrive.
fn route_targets_data(route_targets: &[RouteEdge]) -> Vec<project::RouteEdgeData> {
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
}

fn effect_chain_data(chain: &EffectChain, paths: &StatePaths) -> Vec<project::EffectSlotData> {
    chain
        .snapshot()
        .iter()
        .map(|slot| project::EffectSlotData {
            id: Some(slot.id),
            plugin: Held::of_slot(slot).data(paths),
            bypassed: slot.is_bypassed(),
            sidechain_source_track_id: slot.chosen(SlotInput::Sidechain),
            midi_source_track_id: slot.chosen(SlotInput::Midi),
            follows_reference: slot.bridge.as_ref().map(|b| b.follows()),
        })
        .collect()
}

impl SlimphonicApp {
    /// The `index`th library MIDI clip, and the `.mid` its manifest names.
    pub(super) fn build_midi_clip(&self, index: usize) -> (Clip, NotesFile) {
        let clip = &self.midi_library[index];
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
        let (bytes, lost) = midi_file::smf_bytes(written, loop_beats);
        let notes = NotesFile {
            bytes,
            lost: lost.map(|lost| format!("{}: {lost}", clip.name)),
        };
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
                instances: instances(&lane.instances),
            })
            .collect();
        let piece = placed(
            index,
            ClipBody::Midi(project::MidiLibraryData {
                id: clip.id,
                name: clip.name.clone(),
                midi_file: project::pieces::clip_notes_file(clip.id),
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
        );
        (piece, notes)
    }

    pub(super) fn build_sample_clip(&self, index: usize, dir: &Path) -> Clip {
        let clip = &self.sample_library[index];
        placed(
            index,
            ClipBody::Sample(project::SampleLibraryData {
                id: clip.id,
                name: clip.name.clone(),
                color: clip.color_override.map(name_color::color_to_hex),
                path: project::relative_to(dir, &clip.path),
                natural_length_secs: clip.natural_length_secs,
                tempo_bpm: clip.tempo_bpm,
            }),
        )
    }

    /// The library indices of the tempo clips (the Song's) or of the knob clips (the clip files').
    pub(super) fn automation_indices(&self, tempo: bool) -> impl Iterator<Item = usize> + '_ {
        (0..self.automation_library.len()).filter(move |&i| {
            (self.automation_library[i].domain == automation::ClipDomain::Tempo) == tempo
        })
    }

    pub(super) fn build_automation_clip(&self, index: usize) -> Clip {
        let clip = &self.automation_library[index];
        placed(
            index,
            ClipBody::Automation(project::AutomationLibraryData {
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
            }),
        )
    }

    /// Every plugin the song holds with the folder of its state file: the master chain, then
    /// each track's instrument, effects and MIDI effects. The one walk the save's state files
    /// and the listing of the files a state names both take.
    pub(super) fn plugins_by_owner(&self) -> Vec<(String, Held<'_>)> {
        let mut held = Vec::new();
        if let Some(audio) = &self.audio {
            held.extend(
                audio
                    .master_effects
                    .snapshot()
                    .iter()
                    .map(|s| (project::pieces::MASTER_FOLDER.to_string(), Held::of_slot(s))),
            );
        }
        for track in &self.tracks {
            let folder = project::pieces::sound_folder(track.id);
            if let InstrumentSlot::Plugin(handle) = &track.slot {
                held.push((folder.clone(), Held::Instrument(track, handle)));
            } else if let InstrumentSlot::Missing { plugin, .. } = &track.slot {
                held.push((
                    folder.clone(),
                    Held::Missing(StateOwner::Instrument(track.id), plugin.clone()),
                ));
            }
            for chain in track.track.effect_chains() {
                held.extend(
                    chain
                        .snapshot()
                        .iter()
                        .map(|s| (folder.clone(), Held::of_slot(s))),
                );
            }
        }
        held
    }

    pub(super) fn build_master(&self, paths: &StatePaths) -> Master {
        Master {
            master_effects: self
                .audio
                .as_ref()
                .map(|a| effect_chain_data(&a.master_effects, paths))
                .unwrap_or_default(),
            master_effects_off: self
                .audio
                .as_ref()
                .is_some_and(|a| !a.master_effects.is_enabled()),
            master_volume: self.master_volume,
            master_pan: self.master_pan,
        }
    }

    /// The `index`th track's Sound and Lane, and its half for this machine. A device binding
    /// and a hardware port are per machine, so they leave the Sound.
    pub(super) fn build_track(
        &self,
        index: usize,
        dir: &Path,
        paths: &StatePaths,
    ) -> (Sound, Lane, TrackMachine) {
        let track = &self.tracks[index];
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
        let instrument = match &track.slot {
            InstrumentSlot::Empty => project::InstrumentData::Empty,
            InstrumentSlot::Missing {
                plugin,
                sample_path,
            } => project::InstrumentData::Plugin {
                plugin: Held::Missing(StateOwner::Instrument(track.id), plugin.clone()).data(paths),
                sample_path: sample_path.as_ref().map(|p| project::relative_to(dir, p)),
            },
            InstrumentSlot::Plugin(handle) => project::InstrumentData::Plugin {
                plugin: Held::Instrument(track, handle).data(paths),
                sample_path: handle
                    .sample_path
                    .lock_ignore_poison()
                    .as_ref()
                    .map(|p| project::relative_to(dir, p)),
            },
        };
        let (audio_input, audio_input_bound) = match audio_input_to_data(track.audio_input.as_ref())
        {
            bound @ project::AudioInputData::Bound { .. } => {
                (project::AudioInputData::None, Some(bound))
            }
            other => (other, None),
        };
        let mut hardware = track
            .hardware()
            .map(crate::app_bus_hardware::hardware_to_data);
        let hardware_port = hardware.as_mut().and_then(|h| h.port.take());
        let sound = Sound {
            id: track.id,
            deleted: false,
            kind: track.kind.as_project_str().to_string(),
            instrument,
            effects: effect_chain_data(&track.track.effects, paths),
            effects_off: !track.track.effects.is_enabled(),
            midi_effects: effect_chain_data(&track.track.midi_effects, paths),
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
        };
        let lane = Lane {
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
            automation_instances: instances(&track.automation_instances),
        };
        let machine = TrackMachine {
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
        };
        (sound, lane, machine)
    }

    /// The Song: the settings of the whole piece of music, the tempo row's clips and placements.
    pub(super) fn build_song(&self) -> Song {
        Song {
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
            tempo_instances: instances(&self.tempo_row.instances),
            tempo_clips: self
                .automation_indices(true)
                .map(|i| self.build_automation_clip(i))
                .collect(),
        }
    }

    /// This machine's half of the song; `tracks` are the halves `build_track` returned.
    pub(super) fn build_machine(&self, tracks: Vec<TrackMachine>) -> Machine {
        let tempo_row =
            (self.tempo_row.shown || !self.tempo_row.instances.is_empty()).then(|| TempoRowView {
                shown: self.tempo_row.shown,
                height: height_to_data(self.tempo_row.height),
            });
        Machine {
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
            tracks,
        }
    }
}
