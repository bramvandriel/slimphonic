//! Undo/redo: the snapshot types and the snapshot/push/restore
//! machinery.

use crate::lock::LockIgnorePoison;
use serde::Serialize;
use std::path::PathBuf;

use crate::{
    audio, automation, parameters, piano_roll, AudioInputBinding, AutomationClipInstance,
    InstrumentSlot, MidiClipInstance, RouteEdge, SampleClipInstance, SampleLibraryClip,
    SlimphonicApp, Track, TrackKind,
};

#[derive(Serialize)]
pub(crate) struct DirtySnapshot {
    project_name: String,
    tempo_bpm: f32,
    time_sig_num: u32,
    time_sig_den: u32,
    grid_division: u32,
    snap_enabled: bool,
    master_volume: f32,
    master_pan: f32,
    midi_library: Vec<MidiClipSnapshot>,
    tracks: Vec<TrackSnapshot>,
}

#[derive(Serialize)]
struct MidiClipSnapshot {
    id: u64,
    name: String,
    notes: Vec<(u8, f32, f32)>,
}

#[derive(Serialize)]
struct TrackSnapshot {
    name: String,
    input_volume: f32,
    output_volume: f32,
    pan: f32,
    muted: bool,
    solo: bool,
    midi_instances: Vec<(u64, f32, f32, Option<f32>)>,
    instrument: InstrumentSnapshot,
}

#[derive(Serialize)]
enum InstrumentSnapshot {
    Empty,
    Clap {
        plugin_id: String,
        params: Vec<(String, f32)>,
        sample_path: Option<String>,
    },
    Vst3 {
        class_id: [u8; 16],
        params: Vec<(String, f32)>,
    },
}

// App-level undo/redo, coarser than the piano roll's: the whole track
// list is checkpointed before any structural action (add/remove a track,
// change an instrument, create or move a clip), never per-frame knob
// changes. Restoring rebuilds every track from scratch; window identity
// is keyed by the stable numeric id in the snapshot.
pub(crate) struct AppSnapshot {
    tracks: Vec<TrackSnap>,
    midi_library: Vec<piano_roll::MidiClip>,
    sample_library: Vec<SampleLibraryClip>,
    automation_library: Vec<automation::AutomationLibraryClip>,
}

struct TrackSnap {
    id: u64,
    name: String,
    input_volume: f32,
    output_volume: f32,
    pan: f32,
    muted: bool,
    solo: bool,
    kind: TrackKind,
    route_targets: Vec<RouteEdge>,
    slot: SlotSnap,
    midi_instances: Vec<MidiClipInstance>,
    sample_instances: Vec<SampleClipInstance>,
    automation_targets: Vec<parameters::ParameterId>,
    automation_instances: Vec<AutomationClipInstance>,
    audio_input: Option<AudioInputBinding>,
}

enum SlotSnap {
    Empty,
    Clap {
        plugin_path: PathBuf,
        plugin_id: String,
        display_name: String,
        params: Vec<(String, f32)>,
        sample_path: Option<PathBuf>,
    },
    Vst3 {
        so_path: PathBuf,
        class_id: [u8; 16],
        display_name: String,
        params: Vec<(String, f32)>,
    },
}

impl SlimphonicApp {
    /// Every track's structural state, restorable.
    pub(crate) fn snapshot_tracks(&self) -> AppSnapshot {
        AppSnapshot {
            tracks: self
                .tracks
                .iter()
                .map(|c| TrackSnap {
                    id: c.id,
                    name: c.name.clone(),
                    input_volume: c.input_volume,
                    output_volume: c.track.output_gain(),
                    pan: c.track.pan(),
                    muted: c.muted,
                    solo: c.solo,
                    kind: c.kind,
                    route_targets: c.route_targets.clone(),
                    slot: match &c.slot {
                        InstrumentSlot::Empty => SlotSnap::Empty,
                        InstrumentSlot::Clap(handle) => SlotSnap::Clap {
                            plugin_path: handle.plugin_path.clone(),
                            plugin_id: handle.plugin_id.clone(),
                            display_name: handle.display_name.clone(),
                            params: handle
                                .controls
                                .iter()
                                .map(|ctl| (ctl.name.clone(), ctl.value.get()))
                                .collect(),
                            sample_path: handle.sample_path.lock_ignore_poison().clone(),
                        },
                        InstrumentSlot::Vst3(handle) => SlotSnap::Vst3 {
                            so_path: handle.so_path.clone(),
                            class_id: handle.class_id,
                            display_name: handle.display_name.clone(),
                            params: handle
                                .controls
                                .iter()
                                .map(|ctl| (ctl.name.clone(), ctl.value.get()))
                                .collect(),
                        },
                    },
                    midi_instances: c.midi_instances.clone(),
                    sample_instances: c.sample_instances.clone(),
                    automation_targets: c.automation_targets.clone(),
                    automation_instances: c.automation_instances.clone(),
                    audio_input: c.audio_input.clone(),
                })
                .collect(),
            midi_library: self.midi_library.clone(),
            sample_library: self.sample_library.clone(),
            automation_library: self.automation_library.clone(),
        }
    }

    /// Pushes the current state (capped) and clears the redo stack; call
    /// right before a structural mutation.
    pub(crate) fn push_app_undo(&mut self) {
        self.app_undo_stack.push(self.snapshot_tracks());
        if self.app_undo_stack.len() > 50 {
            self.app_undo_stack.remove(0);
        }
        self.app_redo_stack.clear();
    }

    /// Pops the most recent `push_app_undo`, for a plugin's `begin_change`
    /// followed by `cancel_change`.
    pub(crate) fn cancel_pending_undo(&mut self) {
        self.app_undo_stack.pop();
    }

    /// Tears down every track and rebuilds the list from `snapshot`; undo
    /// and redo differ only in which stack the pre-restore state goes to.
    pub(crate) fn restore_snapshot(&mut self, snapshot: AppSnapshot) {
        if let Some(audio) = &self.audio {
            for track in &self.tracks {
                audio.remove_track(&track.track);
            }
        }
        self.tracks.clear();
        self.selected_track = None;
        self.master_selected = false;

        let mut max_id = self.next_track_id;
        let mut pending_input_reconnects: Vec<usize> = Vec::new();
        for cs in snapshot.tracks {
            max_id = max_id.max(cs.id + 1);
            let track = match &self.audio {
                Some(engine) => engine.add_track(cs.id),
                None => audio::TrackHandle::new(cs.id),
            };
            let mut track = Track::new(&cs.name, track, cs.id);
            track.input_volume = cs.input_volume;
            track.track.set_output_gain(cs.output_volume);
            track.track.set_pan(cs.pan);
            track.muted = cs.muted;
            track.solo = cs.solo;
            track.kind = cs.kind;
            track.route_targets = cs.route_targets;
            track.midi_instances = cs.midi_instances;
            track.sample_instances = cs.sample_instances;
            track.automation_targets = cs.automation_targets;
            track.automation_instances = cs.automation_instances;
            track.audio_input = cs.audio_input;
            self.tracks.push(track);
            let idx = self.tracks.len() - 1;
            // A bound track's `Simple::new` reconnect must never happen
            // on this (GUI) thread -- queued, kicked off once every
            // track exists (`app_inputs::reconnect_track_input`).
            if self.tracks[idx].audio_input.is_some() {
                pending_input_reconnects.push(idx);
            }

            match cs.slot {
                SlotSnap::Empty => {}
                SlotSnap::Clap {
                    plugin_path,
                    plugin_id,
                    display_name,
                    params,
                    sample_path,
                } => {
                    self.load_clap_instrument_onto_track(
                        idx,
                        &plugin_path,
                        &plugin_id,
                        &display_name,
                        &params,
                        &sample_path,
                        None,
                        !cs.kind.supports_sample_clips(),
                    );
                }
                SlotSnap::Vst3 {
                    so_path,
                    class_id,
                    display_name,
                    params,
                } => {
                    self.load_vst3_instrument_onto_track(
                        idx,
                        &so_path,
                        class_id,
                        &display_name,
                        &params,
                        None,
                    );
                }
            }
        }
        self.next_track_id = max_id;

        let mut max_instance_id = self.next_midi_instance_id;
        for track in &self.tracks {
            for inst in &track.midi_instances {
                max_instance_id = max_instance_id.max(inst.id + 1);
            }
        }
        self.next_midi_instance_id = max_instance_id;

        let mut max_clip_id = self.next_midi_clip_id;
        for clip in &snapshot.midi_library {
            max_clip_id = max_clip_id.max(clip.id + 1);
        }
        self.next_midi_clip_id = max_clip_id;
        self.midi_library = snapshot.midi_library;

        let mut max_sample_instance_id = self.next_sample_instance_id;
        for track in &self.tracks {
            for inst in &track.sample_instances {
                max_sample_instance_id = max_sample_instance_id.max(inst.id + 1);
            }
        }
        self.next_sample_instance_id = max_sample_instance_id;

        let mut max_sample_clip_id = self.next_sample_clip_id;
        for clip in &snapshot.sample_library {
            max_sample_clip_id = max_sample_clip_id.max(clip.id + 1);
        }
        self.next_sample_clip_id = max_sample_clip_id;
        self.sample_library = snapshot.sample_library;

        let mut max_automation_instance_id = self.next_automation_instance_id;
        for track in &self.tracks {
            for inst in &track.automation_instances {
                max_automation_instance_id = max_automation_instance_id.max(inst.id + 1);
            }
        }
        self.next_automation_instance_id = max_automation_instance_id;

        let mut max_automation_clip_id = self.next_automation_clip_id;
        for clip in &snapshot.automation_library {
            max_automation_clip_id = max_automation_clip_id.max(clip.id + 1);
        }
        self.next_automation_clip_id = max_automation_clip_id;
        self.automation_library = snapshot.automation_library;

        for idx in pending_input_reconnects {
            self.reconnect_track_input(idx);
        }

        // `daw_muted` isn't in the snapshot; recompute from the restored
        // `solo` flags.
        self.recompute_daw_mutes();
    }

    pub(crate) fn undo(&mut self) {
        if let Some(snapshot) = self.app_undo_stack.pop() {
            let current = self.snapshot_tracks();
            self.app_redo_stack.push(current);
            self.restore_snapshot(snapshot);
            self.pending_track_removal = None;
            self.status_message = Some("Undo".to_string());
        }
    }

    pub(crate) fn redo(&mut self) {
        if let Some(snapshot) = self.app_redo_stack.pop() {
            let current = self.snapshot_tracks();
            self.app_undo_stack.push(current);
            self.restore_snapshot(snapshot);
            self.pending_track_removal = None;
            self.status_message = Some("Redo".to_string());
        }
    }

    /// The saveable state as a `DirtySnapshot`.
    pub(crate) fn build_dirty_snapshot(&self) -> DirtySnapshot {
        DirtySnapshot {
            project_name: self.project_name.clone(),
            tempo_bpm: self.tempo_bpm,
            time_sig_num: self.time_sig_num,
            time_sig_den: self.time_sig_den,
            grid_division: self.grid_division,
            snap_enabled: self.snap_enabled,
            master_volume: self.master_volume,
            master_pan: self.master_pan,
            midi_library: self
                .midi_library
                .iter()
                .map(|c| MidiClipSnapshot {
                    id: c.id,
                    name: c.name.clone(),
                    notes: c
                        .notes
                        .iter()
                        .map(|n| (n.note, n.start_beat, n.length_beats))
                        .collect(),
                })
                .collect(),
            tracks: self
                .tracks
                .iter()
                .map(|c| TrackSnapshot {
                    name: c.name.clone(),
                    input_volume: c.input_volume,
                    output_volume: c.track.output_gain(),
                    pan: c.track.pan(),
                    muted: c.muted,
                    solo: c.solo,
                    midi_instances: c
                        .midi_instances
                        .iter()
                        .map(|inst| {
                            let pinned = match inst.length {
                                crate::clip_placement::PlacementLength::Pinned(v) => Some(v),
                                crate::clip_placement::PlacementLength::FollowsClip => None,
                            };
                            (inst.midi_id, inst.start_beat, inst.trim_start, pinned)
                        })
                        .collect(),
                    instrument: match &c.slot {
                        InstrumentSlot::Empty => InstrumentSnapshot::Empty,
                        InstrumentSlot::Clap(handle) => InstrumentSnapshot::Clap {
                            plugin_id: handle.plugin_id.clone(),
                            params: handle
                                .controls
                                .iter()
                                .map(|ctl| (ctl.name.clone(), ctl.value.get()))
                                .collect(),
                            sample_path: handle
                                .sample_path
                                .lock_ignore_poison()
                                .as_ref()
                                .map(|p| p.display().to_string()),
                        },
                        InstrumentSlot::Vst3(handle) => InstrumentSnapshot::Vst3 {
                            class_id: handle.class_id,
                            params: handle
                                .controls
                                .iter()
                                .map(|ctl| (ctl.name.clone(), ctl.value.get()))
                                .collect(),
                        },
                    },
                })
                .collect(),
        }
    }

    /// Marks the current state as the last saved one (after a save, or a
    /// fresh New/Open).
    pub(crate) fn mark_saved(&mut self) {
        self.last_saved_snapshot = Some(self.dirty_fingerprint());
        self.last_dirty_check = f64::NEG_INFINITY;
    }

    /// A 64-bit hash of the saveable state, streamed through a hasher.
    pub(crate) fn dirty_fingerprint(&self) -> u64 {
        use std::hash::Hasher;
        struct HashWriter(std::collections::hash_map::DefaultHasher);
        impl std::io::Write for HashWriter {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.write(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut w = HashWriter(std::collections::hash_map::DefaultHasher::new());
        let _ = serde_json::to_writer(&mut w, &self.build_dirty_snapshot());
        w.0.finish()
    }
}
