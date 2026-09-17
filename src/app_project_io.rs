//! `SlimphonyApp`'s project file I/O: new/open/save, plus the sample-
//! folder housekeeping (`cleanup_unused_samples`/`rename_sample_file`)
//! that only ever runs as part of saving. Split out of `main.rs`
//! (`plans/S.MainRsRefactor.md`) -- purely a file move, no behavior
//! changed.

use crate::lock::LockIgnorePoison;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::{
    audio, automation, effects, midi_file, parameters, piano_roll, project, AutomationClipInstance,
    InstrumentSlot, MidiClipInstance, RouteEdge, RouteTarget, SampleClipInstance,
    SampleLibraryClip, SlimphonyApp, TrackKind, DEFAULT_VOLUME,
};

/// A filesystem-safe stand-in for a track name, used for its `.mid`
/// filename — track names can contain spaces and punctuation that are
/// fine on-screen but better avoided in a filename meant to be portable.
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

impl SlimphonyApp {
    pub(crate) fn start_new_project(&mut self, dir: PathBuf) -> Result<(), String> {
        if dir.join("project.json").exists() {
            return Err("A project already exists in this folder — use Open instead.".to_string());
        }
        std::fs::create_dir_all(dir.join("samples")).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(dir.join("midi")).map_err(|e| e.to_string())?;

        for track in self.tracks.drain(..) {
            if let Some(audio) = &self.audio {
                audio.remove_track(&track.track);
            }
        }
        self.midi_library.clear();
        self.selected_track = None;
        self.master_selected = false;
        self.app_undo_stack.clear();
        self.app_redo_stack.clear();
        self.project_name = dir
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "Untitled Project".to_string());
        self.tempo_bpm = 120.0;
        self.time_sig_num = 4;
        self.time_sig_den = 4;
        self.grid_division = 2;
        self.snap_enabled = true;
        self.master_volume = DEFAULT_VOLUME;
        self.master_pan = 50.0;
        self.project_dir = Some(dir);

        self.save_project()
    }

    /// Loads a project from `dir` (must contain `project.json`), replacing
    /// whatever's currently open.
    pub(crate) fn open_project(&mut self, dir: PathBuf) -> Result<(), String> {
        let project_file = project::read(&dir)?;

        for track in self.tracks.drain(..) {
            if let Some(audio) = &self.audio {
                audio.remove_track(&track.track);
            }
        }
        self.midi_library.clear();
        self.selected_track = None;
        self.master_selected = false;
        self.app_undo_stack.clear();
        self.app_redo_stack.clear();

        self.project_name = project_file.project_name;
        self.tempo_bpm = project_file.tempo_bpm;
        self.time_sig_num = project_file.time_sig_num;
        self.time_sig_den = project_file.time_sig_den;
        self.grid_division = project_file.grid_division;
        self.snap_enabled = project_file.snap_enabled;
        self.master_volume = project_file.master_volume;
        self.master_pan = project_file.master_pan;

        let mut max_clip_id = self.next_midi_clip_id;
        for mld in project_file.midi_library {
            max_clip_id = max_clip_id.max(mld.id + 1);
            let abs = dir.join(&mld.midi_file);
            let automation_lanes_data = mld.automation_lanes;
            match midi_file::read_smf(&abs) {
                Ok((notes, _tempo)) => {
                    let mut clip = piano_roll::MidiClip::new(mld.id, mld.name);
                    clip.show_piano_roll = false;
                    clip.notes = notes
                        .into_iter()
                        .enumerate()
                        .map(|(i, n)| piano_roll::MidiNote {
                            id: i as u64 + 1,
                            note: n.note,
                            start_beat: n.start_beat,
                            length_beats: n.length_beats,
                            velocity: n.velocity,
                        })
                        .collect();
                    clip.next_note_id = clip.notes.len() as u64 + 1;
                    clip.automation_lanes = automation_lanes_data
                        .into_iter()
                        .map(|lane_data| {
                            let target = match lane_data.target {
                                project::MidiAutomationTargetData::Cc { number } => {
                                    piano_roll::MidiAutomationTarget::Cc(number)
                                }
                                project::MidiAutomationTargetData::PitchBend => {
                                    piano_roll::MidiAutomationTarget::PitchBend
                                }
                                project::MidiAutomationTargetData::ModWheel => {
                                    piano_roll::MidiAutomationTarget::ModWheel
                                }
                            };
                            let instances = lane_data
                                .instances
                                .into_iter()
                                .map(|ad| {
                                    let id = self.next_automation_instance_id;
                                    self.next_automation_instance_id += 1;
                                    AutomationClipInstance {
                                        id,
                                        clip_id: ad.clip_id,
                                        start_beat: ad.start_beat,
                                    }
                                })
                                .collect();
                            piano_roll::MidiAutomationLane { target, instances }
                        })
                        .collect();
                    self.midi_library.push(clip);
                }
                Err(e) => {
                    self.status_message = Some(format!("Failed to load {}: {e}", abs.display()))
                }
            }
        }
        self.next_midi_clip_id = max_clip_id;

        let mut max_sample_clip_id = self.next_sample_clip_id;
        let sample_rate = self.audio.as_ref().map(|a| a.sample_rate).unwrap_or(44100);
        for sld in project_file.sample_library {
            max_sample_clip_id = max_sample_clip_id.max(sld.id + 1);
            let abs_path = dir.join(sld.path);
            // Not persisted in the project file (it's a derived cache,
            // not real project state — see its own doc comment), so a
            // reopened project recomputes it here, same one-time decode
            // `find_or_create_sample_clip` does when a sample is first
            // dropped.
            let waveform_peaks = audio::load_audio_file_resampled(&abs_path, sample_rate)
                .map(|b| audio::compute_waveform_peaks(&b, audio::WAVEFORM_PEAK_POINTS))
                .unwrap_or_default();
            self.sample_library.push(SampleLibraryClip {
                id: sld.id,
                name: sld.name,
                path: abs_path,
                natural_length_beats: sld.natural_length_beats,
                waveform_peaks,
            });
        }
        self.next_sample_clip_id = max_sample_clip_id;

        let mut max_automation_clip_id = self.next_automation_clip_id;
        for ald in project_file.automation_library {
            max_automation_clip_id = max_automation_clip_id.max(ald.id + 1);
            let points: Vec<automation::AutomationPoint> = ald
                .points
                .into_iter()
                .map(|p| automation::AutomationPoint {
                    id: p.id,
                    time_beats: p.time_beats,
                    value: p.value,
                    tension: p.tension,
                })
                .collect();
            let next_point_id = points.iter().map(|p| p.id + 1).max().unwrap_or(1);
            self.automation_library
                .push(automation::AutomationLibraryClip {
                    id: ald.id,
                    name: ald.name,
                    points,
                    length_beats: ald.length_beats,
                    show_editor: false,
                    next_point_id,
                    needs_scroll_reset: true,
                    visible_bars: 4.0,
                    scroll_beats: 0.0,
                });
        }
        self.next_automation_clip_id = max_automation_clip_id;

        // A target's owner names the track it's on by its position among
        // `project_file.tracks` (see `project::AutomationTargetData`'s
        // own doc comment) — a *different* track's position may not
        // have its own `Track` created yet at the point a given track is
        // loaded below (a target can point at a track later in the
        // file), so every `(owning track index, requested target)` pair
        // is only recorded here and resolved in one pass once every
        // track below has been turned into a real `Track`.
        let mut pending_automation_targets: Vec<(usize, project::AutomationTargetData)> =
            Vec::new();
        // Same "resolve by position once every track exists" reasoning
        // as `pending_automation_targets`, for a route's own destination
        // track.
        let mut pending_route_targets: Vec<(usize, Vec<project::RouteEdgeData>)> = Vec::new();
        // Same "resolve by position once every track exists" reasoning
        // as the two above, for an effect slot's own `sidechain_source`
        // (`plans/P.Sidechain.md`) — the slot itself (not an owning
        // track index) is what gets resolved onto, since an effect slot
        // has no stable index of its own the way a track does.
        let mut pending_sidechain_sources: Vec<(Arc<effects::EffectSlot>, usize)> = Vec::new();

        for td in project_file.tracks {
            let idx = self.add_track_with_name(td.name);
            match td.instrument {
                project::InstrumentData::Empty => {}
                project::InstrumentData::Clap {
                    plugin_path,
                    plugin_id,
                    display_name,
                    params,
                    sample_path,
                } => {
                    let params: Vec<(String, f32)> = params.into_iter().collect();
                    let sample_path_abs = sample_path.map(|rel| dir.join(rel));
                    self.load_clap_instrument_onto_track(
                        idx,
                        Path::new(&plugin_path),
                        &plugin_id,
                        &display_name,
                        &params,
                        &sample_path_abs,
                        TrackKind::from_project_str(&td.kind) != TrackKind::Sample,
                    );
                }
                project::InstrumentData::Vst3 {
                    so_path,
                    class_id,
                    display_name,
                    params,
                } => {
                    self.load_vst3_instrument_onto_track(
                        idx,
                        Path::new(&so_path),
                        class_id,
                        &display_name,
                        &params,
                    );
                }
            }
            let Some(track) = self.tracks.get_mut(idx) else {
                continue;
            };
            track.input_volume = td.input_volume;
            track.track.set_output_gain(td.output_volume);
            track.track.set_pan(td.pan);
            track.muted = td.muted;
            track.solo = td.solo;
            track.kind = TrackKind::from_project_str(&td.kind);

            for mid in td.midi_instances {
                let id = self.next_midi_instance_id;
                self.next_midi_instance_id += 1;
                track.midi_instances.push(MidiClipInstance {
                    id,
                    midi_id: mid.midi_id,
                    start_beat: mid.start_beat,
                    trim_start: mid.trim_start,
                    length: mid.length,
                });
            }
            for sd in td.sample_instances {
                let id = self.next_sample_instance_id;
                self.next_sample_instance_id += 1;
                track.sample_instances.push(SampleClipInstance {
                    id,
                    sample_id: sd.sample_id,
                    start_beat: sd.start_beat,
                    trim_start: sd.trim_start,
                    length_beats: sd.length_beats,
                });
            }
            for ad in td.automation_instances {
                let id = self.next_automation_instance_id;
                self.next_automation_instance_id += 1;
                track.automation_instances.push(AutomationClipInstance {
                    id,
                    clip_id: ad.clip_id,
                    start_beat: ad.start_beat,
                });
            }
            if let Some(target) = td.automation_target {
                pending_automation_targets.push((idx, target));
            }
            pending_route_targets.push((idx, td.route_targets));

            if let Some(handle) = self.tracks.get(idx).map(|t| t.track.clone()) {
                for effect_data in &td.effects {
                    if let Some(slot) = self.load_effect_onto_chain(&handle.effects, effect_data) {
                        if let Some(track_index) = effect_data.sidechain_source_track_index() {
                            pending_sidechain_sources.push((slot, track_index));
                        }
                    }
                }
            }
        }

        for (owner_idx, route_data) in pending_route_targets {
            let resolved: Vec<RouteEdge> = route_data
                .into_iter()
                .filter_map(|edge| {
                    let target = match edge.target {
                        project::RouteTargetData::Master => RouteTarget::Master,
                        project::RouteTargetData::Track { track_index } => {
                            RouteTarget::Track(self.tracks.get(track_index)?.id)
                        }
                    };
                    Some(RouteEdge {
                        target,
                        gain: edge.gain,
                    })
                })
                .collect();
            if let Some(track) = self.tracks.get_mut(owner_idx) {
                track.route_targets = resolved;
            }
        }

        if let Some(audio) = &self.audio {
            let master_effects = audio.master_effects.clone();
            for effect_data in &project_file.master_effects {
                // Master's own effect chain never offers the Routing tab
                // (`ui/effects_ui.rs` — see `master_effects.process`'s
                // own call site in `audio.rs` for why), so a project
                // that somehow carries a sidechain source here (hand-
                // edited, or saved by a future build that does support
                // it) just has nothing to resolve it onto — no pending
                // entry is pushed.
                self.load_effect_onto_chain(&master_effects, effect_data);
            }
        }

        // Resolved only now, after every track's own effect chain *and*
        // Master's (just above) have both finished loading — a target
        // naming a `TrackEffect`/`MasterEffect` slot needs that slot to
        // already exist to resolve its position into a real (now
        // freshly-assigned) `EffectSlot::id` (see `project::
        // ParameterOwnerData`'s own doc comment); `TrackStrip`/
        // `Instrument` targets have no such dependency but are resolved
        // here too rather than splitting this into two passes.
        for (owner_idx, target) in pending_automation_targets {
            // A plain function body here can't use `?` directly (this
            // function returns `Result<(), String>`, not `Option`) — an
            // immediately-invoked closure gives this its own `Option`-
            // returning scope to short-circuit in, same reason `save_
            // project`'s own `automation_target_data` below is a real
            // closure rather than inline code.
            let resolve_owner =
                |owner: project::ParameterOwnerData| -> Option<parameters::ParameterOwner> {
                    match owner {
                        project::ParameterOwnerData::TrackStrip { track_index } => self
                            .tracks
                            .get(track_index)
                            .map(|t| parameters::ParameterOwner::TrackStrip(t.id)),
                        project::ParameterOwnerData::Instrument { track_index } => self
                            .tracks
                            .get(track_index)
                            .map(|t| parameters::ParameterOwner::Instrument(t.id)),
                        project::ParameterOwnerData::TrackEffect {
                            track_index,
                            slot_index,
                        } => {
                            let track = self.tracks.get(track_index)?;
                            let slot_id = track
                                .track
                                .effects
                                .slots
                                .lock_ignore_poison()
                                .get(slot_index)?
                                .id;
                            Some(parameters::ParameterOwner::TrackEffect(track.id, slot_id))
                        }
                        project::ParameterOwnerData::MasterEffect { slot_index } => {
                            let slot_id = self
                                .audio
                                .as_ref()?
                                .master_effects
                                .slots
                                .lock_ignore_poison()
                                .get(slot_index)?
                                .id;
                            Some(parameters::ParameterOwner::MasterEffect(slot_id))
                        }
                    }
                };
            let resolved = resolve_owner(target.owner)
                .map(|owner| parameters::ParameterId::PluginParam(owner, target.param_index));
            if let Some(track) = self.tracks.get_mut(owner_idx) {
                track.automation_target = resolved;
            }
        }

        for (slot, track_index) in pending_sidechain_sources {
            if let Some(track) = self.tracks.get(track_index) {
                slot.set_sidechain_source(Some(track.id));
            }
        }

        self.recompute_daw_mutes();
        let _ = crate::settings::remember_recent_project(&dir);
        self.project_dir = Some(dir);
        self.mark_saved();
        Ok(())
    }

    /// Writes the current state to `project_dir` (must already be set) as
    /// `project.json`, copying any referenced sample not already under
    /// `samples/` into it first, and writing a fresh `.mid` per track
    /// that has piano-roll notes — regenerated from current data every
    /// time rather than tracked as dirty/clean, so it's always correct.
    pub(crate) fn save_project(&mut self) -> Result<(), String> {
        let Some(dir) = self.project_dir.clone() else {
            return Err("No project folder selected yet.".to_string());
        };

        for track in &mut self.tracks {
            if let InstrumentSlot::Clap(handle) = &track.slot {
                let current = handle.sample_path.lock_ignore_poison().clone();
                if let Some(path) = current {
                    if !project::is_in_samples_dir(&dir, &path) {
                        let new_path =
                            project::copy_into_samples(&dir, &path).map_err(|e| e.to_string())?;
                        *handle.sample_path.lock_ignore_poison() = Some(new_path);
                    }
                }
            }
        }
        // Sample-library entries live once, project-wide (not per-track,
        // per-instance — see `SampleLibraryClip`), so their own paths
        // only need copying in once here too.
        for clip in &mut self.sample_library {
            if !project::is_in_samples_dir(&dir, &clip.path) {
                clip.path =
                    project::copy_into_samples(&dir, &clip.path).map_err(|e| e.to_string())?;
            }
        }

        let midi_dir = dir.join("midi");
        std::fs::create_dir_all(&midi_dir).map_err(|e| e.to_string())?;

        let mut midi_library_data = Vec::with_capacity(self.midi_library.len());
        // Every `.mid` filename this save actually (re)writes — swept
        // against what's already on disk below, so a renamed or deleted
        // clip's now-stale file doesn't linger forever (a `.mid` is
        // fully regenerated from `clip.notes` every save, unlike a WAV,
        // so there's nothing irreplaceable at risk in cleaning this up
        // automatically rather than needing a manual button).
        let mut kept_midi_paths = std::collections::HashSet::new();
        for clip in &self.midi_library {
            let file_name = format!("{}_{}.mid", sanitize_filename(&clip.name), clip.id);
            let path = midi_dir.join(&file_name);
            let smf_notes: Vec<midi_file::SmfNote> = clip
                .notes
                .iter()
                .map(|n| midi_file::SmfNote {
                    note: n.note,
                    start_beat: n.start_beat,
                    length_beats: n.length_beats,
                    velocity: n.velocity,
                })
                .collect();
            midi_file::write_smf(&path, &smf_notes, self.tempo_bpm, self.time_sig_num)
                .map_err(|e| e.to_string())?;
            // Canonicalized *after* writing — the file must already
            // exist on disk for this to succeed, which a brand-new or
            // just-renamed clip's target filename isn't guaranteed to
            // before `write_smf` runs.
            kept_midi_paths.insert(path.canonicalize().unwrap_or_else(|_| path.clone()));
            let automation_lanes = clip
                .automation_lanes
                .iter()
                .map(|lane| project::MidiAutomationLaneData {
                    target: match lane.target {
                        piano_roll::MidiAutomationTarget::Cc(number) => {
                            project::MidiAutomationTargetData::Cc { number }
                        }
                        piano_roll::MidiAutomationTarget::PitchBend => {
                            project::MidiAutomationTargetData::PitchBend
                        }
                        piano_roll::MidiAutomationTarget::ModWheel => {
                            project::MidiAutomationTargetData::ModWheel
                        }
                    },
                    instances: lane
                        .instances
                        .iter()
                        .map(|inst| project::AutomationInstanceData {
                            clip_id: inst.clip_id,
                            start_beat: inst.start_beat,
                        })
                        .collect(),
                })
                .collect();
            midi_library_data.push(project::MidiLibraryData {
                id: clip.id,
                name: clip.name.clone(),
                midi_file: project::relative_to(&dir, &path),
                automation_lanes,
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
                path: project::relative_to(&dir, &clip.path),
                natural_length_beats: clip.natural_length_beats,
            })
            .collect();

        let automation_library_data: Vec<project::AutomationLibraryData> = self
            .automation_library
            .iter()
            .map(|clip| project::AutomationLibraryData {
                id: clip.id,
                name: clip.name.clone(),
                points: clip
                    .points
                    .iter()
                    .map(|p| project::AutomationPointData {
                        id: p.id,
                        time_beats: p.time_beats,
                        value: p.value,
                        tension: p.tension,
                    })
                    .collect(),
                length_beats: clip.length_beats,
            })
            .collect();
        // A *runtime* track/slot id isn't itself persisted anywhere (see
        // `project::AutomationTargetData`'s own doc comment) — resolve it
        // to its own position in `self.tracks` (or a slot's own position
        // in whichever effect chain it lives in) instead, which is what
        // actually gets saved. A target whose track/slot was since
        // removed (shouldn't happen — removal unbinds it — but cheap to
        // guard) is just dropped rather than saving a dangling reference.
        let automation_target_data =
            |target: Option<parameters::ParameterId>| -> Option<project::AutomationTargetData> {
                let parameters::ParameterId::PluginParam(owner, param_index) = target?;
                let owner_data = match owner {
                    parameters::ParameterOwner::TrackStrip(id) => self
                        .tracks
                        .iter()
                        .position(|t| t.id == id)
                        .map(|track_index| project::ParameterOwnerData::TrackStrip { track_index }),
                    parameters::ParameterOwner::Instrument(track_id) => self
                        .tracks
                        .iter()
                        .position(|t| t.id == track_id)
                        .map(|track_index| project::ParameterOwnerData::Instrument { track_index }),
                    parameters::ParameterOwner::TrackEffect(track_id, slot_id) => {
                        let track_index = self.tracks.iter().position(|t| t.id == track_id)?;
                        let slot_index = self.tracks[track_index]
                            .track
                            .effects
                            .slots
                            .lock_ignore_poison()
                            .iter()
                            .position(|s| s.id == slot_id)?;
                        Some(project::ParameterOwnerData::TrackEffect {
                            track_index,
                            slot_index,
                        })
                    }
                    parameters::ParameterOwner::MasterEffect(slot_id) => {
                        let slot_index = self
                            .audio
                            .as_ref()?
                            .master_effects
                            .slots
                            .lock_ignore_poison()
                            .iter()
                            .position(|s| s.id == slot_id)?;
                        Some(project::ParameterOwnerData::MasterEffect { slot_index })
                    }
                };
                owner_data.map(|owner| project::AutomationTargetData { owner, param_index })
            };

        // Same "runtime id isn't itself persisted, resolve to position
        // in `self.tracks` instead" reasoning as `automation_target_
        // data` above, applied to a route's own destination track.
        let route_targets_data = |route_targets: &[RouteEdge]| -> Vec<project::RouteEdgeData> {
            route_targets
                .iter()
                .filter_map(|edge| {
                    let target = match edge.target {
                        RouteTarget::Master => project::RouteTargetData::Master,
                        RouteTarget::Track(id) => project::RouteTargetData::Track {
                            track_index: self.tracks.iter().position(|t| t.id == id)?,
                        },
                    };
                    Some(project::RouteEdgeData {
                        target,
                        gain: edge.gain,
                    })
                })
                .collect()
        };

        let effect_chain_data = |chain: &effects::EffectChain| -> Vec<project::EffectSlotData> {
            chain
                .slots
                .lock_ignore_poison()
                .iter()
                .map(|slot| {
                    let params: Vec<(String, f32)> = slot
                        .controls
                        .iter()
                        .map(|ctl| (ctl.name.clone(), ctl.value.get()))
                        .collect();
                    let bypassed = slot.bypassed.load(std::sync::atomic::Ordering::Relaxed);
                    let sidechain_source_track_index = slot
                        .sidechain_source()
                        .and_then(|id| self.tracks.iter().position(|t| t.id == id));
                    match &slot.source {
                        effects::EffectSource::Ladspa { path, index } => {
                            project::EffectSlotData::Ladspa {
                                plugin_path: path.display().to_string(),
                                index: *index,
                                display_name: slot.display_name.clone(),
                                params,
                                bypassed,
                                sidechain_source_track_index,
                            }
                        }
                        effects::EffectSource::Clap { path, plugin_id } => {
                            project::EffectSlotData::Clap {
                                plugin_path: path.display().to_string(),
                                plugin_id: plugin_id.clone(),
                                display_name: slot.display_name.clone(),
                                params,
                                bypassed,
                                sidechain_source_track_index,
                            }
                        }
                        effects::EffectSource::Vst3 { so_path, class_id } => {
                            project::EffectSlotData::Vst3 {
                                so_path: so_path.display().to_string(),
                                class_id: *class_id,
                                display_name: slot.display_name.clone(),
                                params,
                                bypassed,
                                sidechain_source_track_index,
                            }
                        }
                    }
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
                    start_beat: inst.start_beat,
                    trim_start: inst.trim_start,
                    length: inst.length,
                })
                .collect();
            let sample_instances = track
                .sample_instances
                .iter()
                .map(|inst| project::SampleInstanceData {
                    sample_id: inst.sample_id,
                    start_beat: inst.start_beat,
                    trim_start: inst.trim_start,
                    length_beats: inst.length_beats,
                })
                .collect();
            let automation_instances = track
                .automation_instances
                .iter()
                .map(|inst| project::AutomationInstanceData {
                    clip_id: inst.clip_id,
                    start_beat: inst.start_beat,
                })
                .collect();

            let instrument = match &track.slot {
                InstrumentSlot::Empty => project::InstrumentData::Empty,
                InstrumentSlot::Clap(handle) => project::InstrumentData::Clap {
                    plugin_path: handle.plugin_path.display().to_string(),
                    plugin_id: handle.plugin_id.clone(),
                    display_name: handle.display_name.clone(),
                    params: handle
                        .controls
                        .iter()
                        .map(|ctl| (ctl.name.clone(), ctl.value.get()))
                        .collect(),
                    sample_path: handle
                        .sample_path
                        .lock_ignore_poison()
                        .as_ref()
                        .map(|p| project::relative_to(&dir, p)),
                },
                InstrumentSlot::Vst3(handle) => project::InstrumentData::Vst3 {
                    so_path: handle.so_path.display().to_string(),
                    class_id: handle.class_id,
                    display_name: handle.display_name.clone(),
                    params: handle
                        .controls
                        .iter()
                        .map(|ctl| (ctl.name.clone(), ctl.value.get()))
                        .collect(),
                },
            };

            track_data.push(project::TrackData {
                name: track.name.clone(),
                input_volume: track.input_volume,
                output_volume: track.track.output_gain(),
                pan: track.track.pan(),
                muted: track.muted,
                solo: track.solo,
                kind: track.kind.as_project_str().to_string(),
                midi_instances,
                sample_instances,
                automation_target: automation_target_data(track.automation_target),
                automation_instances,
                instrument,
                effects: effect_chain_data(&track.track.effects),
                route_targets: route_targets_data(&track.route_targets),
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
            master_volume: self.master_volume,
            master_pan: self.master_pan,
            midi_library: midi_library_data,
            sample_library: sample_library_data,
            automation_library: automation_library_data,
            master_effects: master_effects_data,
            tracks: track_data,
        };

        project::write(&dir, &project_file)?;
        self.mark_saved();
        let _ = crate::settings::remember_recent_project(&dir);
        Ok(())
    }

    /// Deletes every file under `<project_dir>/samples/` that no current
    /// track *or sample-library clip* references. Returns how many were
    /// removed.
    pub(crate) fn cleanup_unused_samples(&self) -> usize {
        let Some(dir) = &self.project_dir else {
            return 0;
        };
        let mut keep = std::collections::HashSet::new();
        for track in &self.tracks {
            if let InstrumentSlot::Clap(handle) = &track.slot {
                if let Some(p) = handle.sample_path.lock_ignore_poison().as_ref() {
                    if let Ok(c) = p.canonicalize() {
                        keep.insert(c);
                    }
                }
            }
        }
        // `TrackKind::Sample` tracks never go through `InstrumentSlot::
        // Clap` — their clips reference a `sample_library` entry
        // directly (see `SampleClipInstance`/`create_sample_instance`),
        // so those paths must be kept too, or this cleanup deletes WAVs
        // that are still very much in use.
        for clip in &self.sample_library {
            if let Ok(c) = clip.path.canonicalize() {
                keep.insert(c);
            }
        }
        project::cleanup_unused_samples(dir, &keep)
    }

    /// Renames a sample file on disk in place (`old_path`'s directory,
    /// new file name `desired` — extension included, same as any file
    /// manager's rename). Updates any loaded track's `sample_path`, and
    /// any `sample_library` clip's own `path`, that currently points at
    /// `old_path` so neither ends up referencing a now-stale path.
    /// Leaves everything untouched and returns `Err` if `desired` is
    /// empty, a file already exists under that name, or the actual
    /// filesystem rename fails.
    pub(crate) fn rename_sample_file(
        &mut self,
        old_path: &Path,
        desired: &str,
    ) -> Result<(), String> {
        let desired = desired.trim();
        if desired.is_empty() {
            return Err("Name can't be empty.".to_string());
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
            if let InstrumentSlot::Clap(handle) = &track.slot {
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
}
