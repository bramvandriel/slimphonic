//! The pieces of a save, each built from the session alone: no file written, no plugin asked.
//! A plugin's state file is named by the `StatePaths` the caller passes (the save's own, or
//! `autosave.state_paths`, the last Full or Manual write's).

use super::{
    audio_input_to_data, clip_fade_to_data, height_to_data, normalize_to_data, placement_to_data,
    source_to_data, stretch_to_data,
};
use crate::app_state::{StateOwner, StatePaths};
use crate::app_undo::{is_users_value, AutomatedCells};
use crate::effects::{EffectChain, EffectControl, EffectSlot, SlotInput};
use crate::lock::LockIgnorePoison;
use crate::midi_performance::Performance;
use crate::missing_plugin::MissingPlugin;
use crate::plugin_source::{PluginSource, SavedPluginState};
use crate::project::pieces::{
    order_keys, Clip, ClipBody, Lane, Machine, Master, PieceName, Pieces, Song, Sound,
    TempoRowView, TrackMachine,
};
use crate::{
    automation, midi_clip, midi_file, name_color, project, InstrumentHandle, InstrumentSlot,
    RouteEdge, RouteTarget, SlimphonicApp, Track,
};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;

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

    /// The state file a missing plugin names, read or not, for the save to name again.
    pub(super) fn saved_state_path(&self) -> Option<String> {
        match self {
            Held::Missing(_, plugin) => plugin.saved.state_path.clone(),
            _ => None,
        }
    }

    /// The plugin's record, its state file the one `paths` holds for it. A look (`steady`)
    /// leaves out the controls `is_users_value` refuses; a save writes every live value.
    fn data(&self, paths: &StatePaths, steady: Option<&AutomatedCells>) -> project::PluginData {
        let params = |controls: &[EffectControl]| {
            controls
                .iter()
                .filter(|ctl| steady.is_none_or(|automated| is_users_value(ctl, automated)))
                .map(|ctl| (ctl.name().to_string(), ctl.value.get()))
                .collect()
        };
        let (name, params) = match self {
            Held::Effect(slot) => (&slot.display_name, params(&slot.controls)),
            Held::Instrument(track, handle) => {
                let current = crate::soundfont::params_current(&track.track, &handle.controls);
                let values = current.then(|| params(&handle.controls));
                (&handle.display_name, values.unwrap_or_default())
            }
            Held::Missing(_, plugin) => (&plugin.display_name, plugin.saved.params.clone()),
        };
        let source = self.source();
        project::PluginData {
            source: source_to_data(source),
            display_name: name.to_string(),
            params,
            // A missing plugin whose kept state could not be read still names its file.
            state_path: state_path(paths, self.owner(), source).or_else(|| self.saved_state_path()),
            preset: None,
        }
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

/// What `build_all_pieces` made of the song.
pub(crate) struct Built {
    pub(crate) pieces: Pieces,
    /// The SHA-256 of each MIDI clip's `.mid`, by clip id, as its manifest names it.
    pub(crate) notes: HashMap<u64, String>,
    /// The `expansion_key` each of those was built at.
    pub(crate) expansion: HashMap<u64, u64>,
    /// The `.mid` files encoded this time, by clip id.
    pub(crate) files: Vec<(u64, Vec<u8>)>,
    /// What the format could not hold, worded.
    pub(crate) lost: Vec<String>,
}

fn placed(order: &HashMap<u64, String>, id: u64, body: ClipBody) -> Clip {
    Clip {
        deleted: false,
        order: order[&id].clone(),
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

fn effect_chain_data(
    chain: &EffectChain,
    paths: &StatePaths,
    steady: Option<&AutomatedCells>,
) -> Vec<project::EffectSlotData> {
    chain
        .snapshot()
        .iter()
        .map(|slot| project::EffectSlotData {
            id: Some(slot.id),
            plugin: Held::of_slot(slot).data(paths, steady),
            bypassed: slot.is_bypassed(),
            sidechain_source_track_id: slot.chosen(SlotInput::Sidechain),
            midi_source_track_id: slot.chosen(SlotInput::Midi),
            follows_reference: slot.bridge.as_ref().map(|b| b.follows()),
        })
        .collect()
}

impl SlimphonicApp {
    /// The `order` keys of this save, the tracks' and the clips' (a track and a clip may share
    /// an id): what did not move keeps the key the files hold.
    fn order_keys_for_save(
        &self,
        old: &HashMap<u64, String>,
    ) -> (HashMap<u64, String>, HashMap<u64, String>) {
        let tracks: Vec<u64> = self.tracks.iter().map(|t| t.id).collect();
        let mut clips = HashMap::new();
        let lists = [
            self.midi_library.iter().map(|c| c.id).collect(),
            self.sample_library.iter().map(|c| c.id).collect(),
            self.automation_library
                .iter()
                .map(|c| c.id)
                .collect::<Vec<_>>(),
        ];
        for ids in lists {
            clips.extend(order_keys(&ids, old));
        }
        (order_keys(&tracks, old), clips)
    }

    /// The bytes of the `index`th library MIDI clip's `.mid` and what the format could not
    /// hold (already worded).
    fn midi_clip_bytes(&self, index: usize) -> (Vec<u8>, Option<String>) {
        let clip = &self.midi_library[index];
        // A generator's notes and loop are rendered in the song's meter: its settings are
        // the content, so its file is the empty clip, whatever the meter.
        let (notes, loop_beats): (Vec<midi_file::SmfNote>, _) = if clip.generator.is_some() {
            (Vec::new(), None)
        } else {
            let notes = clip.notes.iter().map(midi_file::SmfNote::of).collect();
            (notes, clip.loop_region().map(|r| (r.start, r.end)))
        };
        let (bytes, lost) = midi_file::smf_bytes(&notes, loop_beats);
        (bytes, lost.map(|lost| format!("{}: {lost}", clip.name)))
    }

    /// The `index`th library MIDI clip's piece. A look (`steady`) leaves out the piano roll's
    /// tab: view state, saved with the clip, that moves no undo step.
    fn build_midi_clip(
        &self,
        index: usize,
        dir: &Path,
        order: &HashMap<u64, String>,
        steady: bool,
    ) -> Clip {
        let clip = &self.midi_library[index];
        // The id each note has after a reload (see `NoteExpressionData`).
        let smf_notes: Vec<midi_file::SmfNote> =
            clip.notes.iter().map(midi_file::SmfNote::of).collect();
        let mut load_order: Vec<usize> = (0..smf_notes.len()).collect();
        load_order.sort_by_key(|&i| midi_file::order_key(&smf_notes[i]));
        let mut loaded_id = std::collections::HashMap::new();
        for (rank, &i) in load_order.iter().enumerate() {
            loaded_id.insert(clip.notes[i].id, rank as u64 + 1);
        }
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
        placed(
            order,
            clip.id,
            ClipBody::Midi(project::MidiLibraryData {
                id: clip.id,
                name: clip.name.clone(),
                midi_file: project::pieces::clip_notes_file(clip.id),
                automation_lanes,
                generator: clip.generator.as_ref().map(project::generator_to_data),
                preset: clip.generator.as_ref().and(clip.bar.to_stored(dir)),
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
                pitch_view: (!steady && clip.pitch_view == midi_clip::PitchView::Scale)
                    .then(|| "scale".to_string()),
            }),
        )
    }

    fn build_sample_clip(&self, index: usize, dir: &Path, order: &HashMap<u64, String>) -> Clip {
        let clip = &self.sample_library[index];
        placed(
            order,
            clip.id,
            ClipBody::Sample(project::SampleLibraryData {
                id: clip.id,
                name: clip.name.clone(),
                path: project::relative_to(dir, &clip.path),
                natural_length_secs: clip.natural_length_secs,
                tempo_bpm: clip.tempo_bpm,
            }),
        )
    }

    /// The library indices of the tempo clips (the Song's) or of the knob clips (the clip files').
    fn automation_indices(&self, tempo: bool) -> impl Iterator<Item = usize> + '_ {
        (0..self.automation_library.len()).filter(move |&i| {
            (self.automation_library[i].domain == automation::ClipDomain::Tempo) == tempo
        })
    }

    fn build_automation_clip(&self, index: usize, order: &HashMap<u64, String>) -> Clip {
        let clip = &self.automation_library[index];
        placed(
            order,
            clip.id,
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

    /// Every plugin the song holds with the piece that names its state file and the folder the
    /// file sits in: the master chain, then each track's instrument, effects and MIDI effects.
    pub(super) fn plugins_by_owner(&self) -> Vec<(PieceName, String, Held<'_>)> {
        let mut held = Vec::new();
        if let Some(audio) = &self.audio {
            held.extend(audio.master_effects.snapshot().iter().map(|s| {
                let folder = project::pieces::MASTER_FOLDER.to_string();
                (PieceName::Master, folder, Held::of_slot(s))
            }));
        }
        for track in &self.tracks {
            let (piece, folder) = (
                PieceName::Sound(track.id),
                project::pieces::sound_folder(track.id),
            );
            if let InstrumentSlot::Plugin(handle) = &track.slot {
                held.push((piece, folder.clone(), Held::Instrument(track, handle)));
            } else if let InstrumentSlot::Missing { plugin, .. } = &track.slot {
                let owner = Held::Missing(StateOwner::Instrument(track.id), plugin.clone());
                held.push((piece, folder.clone(), owner));
            }
            for chain in track.track.effect_chains() {
                let slots = chain.snapshot();
                held.extend((slots.iter()).map(|s| (piece, folder.clone(), Held::of_slot(s))));
            }
        }
        held
    }

    pub(super) fn build_master(
        &self,
        paths: &StatePaths,
        steady: Option<&AutomatedCells>,
    ) -> Master {
        let (master_effects, master_effects_off) = match &self.audio {
            Some(a) => (
                effect_chain_data(&a.master_effects, paths, steady),
                !a.master_effects.is_enabled(),
            ),
            None => self.save.unloaded_master.clone(),
        };
        Master {
            master_effects,
            master_effects_off,
            master_volume: self.master_volume,
            master_pan: self.master_pan,
        }
    }

    /// The `index`th track's Sound and Lane, and its half for this machine. A device binding
    /// and a hardware port are per machine, so they leave the Sound.
    fn build_track(
        &self,
        index: usize,
        dir: &Path,
        paths: &StatePaths,
        order: &HashMap<u64, String>,
        steady: Option<&AutomatedCells>,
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
                plays: inst.plays,
                reversed: inst.reversed,
                swap_stereo: project::Checked::Valid(inst.edits.swap_stereo),
                remove_dc: project::Checked::Valid(inst.edits.remove_dc),
                tune_cents: project::Checked::Valid(inst.edits.tune_cents.into()),
                keep_length: project::Checked::Valid(inst.edits.keep_length),
                keep_onsets: project::Checked::Valid(inst.edits.keep_onsets),
                normalize: project::Checked::Valid(inst.normalize.map(normalize_to_data)),
            })
            .collect();
        let instrument = match &track.slot {
            InstrumentSlot::Empty => project::InstrumentData::Empty,
            InstrumentSlot::Missing {
                plugin,
                sample_path,
            } => project::InstrumentData::Plugin {
                plugin: project::PluginData {
                    preset: plugin.saved.bar.to_stored(dir),
                    ..Held::Missing(StateOwner::Instrument(track.id), plugin.clone())
                        .data(paths, steady)
                },
                sample_path: sample_path.as_ref().map(|p| project::relative_to(dir, p)),
            },
            InstrumentSlot::Plugin(handle) => project::InstrumentData::Plugin {
                plugin: project::PluginData {
                    preset: handle.bar.lock_ignore_poison().to_stored(dir),
                    ..Held::Instrument(track, handle).data(paths, steady)
                },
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
        // A strip control an automation lane drives is written at its default in a look.
        let strip = |ctl: &EffectControl| match steady {
            Some(automated) if !is_users_value(ctl, automated) => ctl.default(),
            _ => ctl.value.get(),
        };
        let sound = Sound {
            id: track.id,
            deleted: false,
            kind: track.kind.as_project_str().to_string(),
            instrument,
            effects: effect_chain_data(&track.track.effects, paths, steady),
            effects_off: !track.track.effects.is_enabled(),
            midi_effects: effect_chain_data(&track.track.midi_effects, paths, steady),
            midi_effects_off: !track.track.midi_effects.is_enabled(),
            input_volume: strip(&track.track.input_gain_control),
            input_pan: strip(&track.track.input_pan_control),
            output_volume: strip(&track.track.volume_control),
            pan: strip(&track.track.pan_control),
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
            order: order[&track.id].clone(),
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

    /// Every piece of the song, built once: the one whole-song build the save and the piece
    /// watch share. `old_keys` are the `order` keys the files hold, `paths` the state files the
    /// plugins' records name. `look` is the watch's (`Some` holds the `.mid` hashes it cached
    /// by clip id and `expansion_key`): the controls the plugin hash skips and the piano roll's
    /// tab are left out, and a clip whose key is cached is not encoded again.
    pub(crate) fn build_all_pieces(
        &self,
        dir: &Path,
        paths: &StatePaths,
        old_keys: &HashMap<u64, String>,
        look: Option<&HashMap<u64, (u64, String)>>,
    ) -> Built {
        let automated = look.map(|_| self.automated_cells());
        let steady = automated.as_ref();
        let (track_keys, keys) = self.order_keys_for_save(old_keys);
        let (mut notes, mut expansion) = (HashMap::new(), HashMap::new());
        let (mut files, mut lost) = (Vec::new(), Vec::new());
        let mut clips = Vec::new();
        for (index, clip) in self.midi_library.iter().enumerate() {
            clips.push(self.build_midi_clip(index, dir, &keys, look.is_some()));
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            clip.expansion_key(self.key, &mut hasher);
            let key = std::hash::Hasher::finish(&hasher);
            let cached = look.and_then(|cache| cache.get(&clip.id));
            let hash = match cached.filter(|(was, _)| *was == key) {
                Some((_, hash)) => hash.clone(),
                None => {
                    let (bytes, unfit) = self.midi_clip_bytes(index);
                    lost.extend(unfit);
                    let hash = project::pieces::sha256_hex(&bytes);
                    files.push((clip.id, bytes));
                    hash
                }
            };
            expansion.insert(clip.id, key);
            notes.insert(clip.id, hash);
        }
        clips.extend((0..self.sample_library.len()).map(|i| self.build_sample_clip(i, dir, &keys)));
        clips.extend(
            self.automation_indices(false)
                .map(|i| self.build_automation_clip(i, &keys)),
        );
        let mut sounds = Vec::with_capacity(self.tracks.len());
        let mut lanes = Vec::with_capacity(self.tracks.len());
        let mut machine_tracks = Vec::with_capacity(self.tracks.len());
        for index in 0..self.tracks.len() {
            let (sound, lane, machine) = self.build_track(index, dir, paths, &track_keys, steady);
            sounds.push(sound);
            lanes.push(lane);
            machine_tracks.push(machine);
        }
        let tempo_row =
            (self.tempo_row.shown || !self.tempo_row.instances.is_empty()).then(|| TempoRowView {
                shown: self.tempo_row.shown,
                height: height_to_data(self.tempo_row.height),
            });
        let machine = Machine {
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
        };
        Built {
            pieces: Pieces {
                song: self.build_song(&keys),
                master: self.build_master(paths, steady),
                sounds,
                lanes,
                clips,
                machine,
                read: Default::default(),
            },
            notes,
            expansion,
            files,
            lost,
        }
    }

    /// The Song: the settings of the whole piece of music, the tempo row's clips and placements.
    fn build_song(&self, order: &HashMap<u64, String>) -> Song {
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
            collect_anyway: self.save.collect_anyway.clone(),
            tempo_instances: instances(&self.tempo_row.instances),
            tempo_clips: self
                .automation_indices(true)
                .map(|i| self.build_automation_clip(i, order))
                .collect(),
            sections: self
                .sections
                .list
                .iter()
                .map(|s| project::SectionData {
                    placement: placement_to_data(&s.placement),
                    name: s.name.clone(),
                    color: s.color.map(name_color::color_to_hex),
                })
                .collect(),
        }
    }
}
