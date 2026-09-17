//! `SlimphonyApp`'s automation clip/instance lifecycle: both binding
//! mechanisms' own session-model glue (track-bound automation clips, and
//! a MIDI clip's own clip-bound automation lanes), plus resolving both
//! into the audio thread's flattened `PlacedAutomationTrack`/
//! `PlacedMidiAutomation` shapes every frame. Split out of `main.rs`
//! (`plans/S.MainRsRefactor.md`) -- purely a file move, no behavior
//! changed.

use crate::app_midi::make_unique_name;
#[cfg(test)]
use crate::lock::LockIgnorePoison;
use crate::{
    automation, piano_roll, snap_beat, AutomationClipInstance, DragPayload, SlimphonyApp, TrackKind,
};
#[cfg(test)]
use crate::{
    clap_host, ladspa, parameters, vst3_host, AnyPluginInfo, InstrumentKind, InstrumentSlot,
    RouteEdge, RouteTarget,
};
#[cfg(test)]
use eframe::egui;
#[cfg(test)]
use std::sync::Arc;

impl SlimphonyApp {
    /// Creates a new library automation clip (two points at `(0, 0%)`
    /// and `(length_beats, 0%)` — see `automation::AutomationLibraryClip
    /// ::new`) and opens its editor immediately. The low-level piece
    /// `add_automation_clip_at` (the "click empty lane space" flow) and
    /// project-load both build on, mirroring `create_midi_clip`.
    pub(crate) fn create_automation_clip(&mut self, length_beats: f32) -> u64 {
        self.hide_all_instrument_editors();
        let id = self.next_automation_clip_id;
        self.next_automation_clip_id += 1;
        let mut clip = automation::AutomationLibraryClip::new(
            id,
            format!("Automation {}", id + 1),
            length_beats,
        );
        clip.show_editor = true;
        self.automation_library.push(clip);
        id
    }

    /// Places `clip_id` on `track_idx`'s automation lane at `start_beat`
    /// — mirrors `create_midi_instance`.
    pub(crate) fn create_automation_instance(
        &mut self,
        track_idx: usize,
        clip_id: u64,
        start_beat: f32,
    ) {
        let id = self.next_automation_instance_id;
        self.next_automation_instance_id += 1;
        if let Some(track) = self.tracks.get_mut(track_idx) {
            track.automation_instances.push(AutomationClipInstance {
                id,
                clip_id,
                start_beat,
            });
        }
    }

    /// Clicking empty automation-lane space: creates a fresh library
    /// clip one bar long (the user's own "end-of-bar" default), places
    /// it right there, and opens its editor — the automation-track
    /// equivalent of `place_new_midi_at` + `create_midi_clip` +
    /// `create_midi_instance` combined into one gesture, since (unlike a
    /// MIDI clip) an automation clip is never meaningfully "empty" to
    /// begin with, so there's no separate "create blank, maybe discard
    /// later" step worth keeping apart.
    pub(crate) fn add_automation_clip_at(&mut self, track_idx: usize, start_beat: f32) {
        let length_beats = self.time_sig_num.max(1) as f32;
        let clip_id = self.create_automation_clip(length_beats);
        self.create_automation_instance(track_idx, clip_id, start_beat);
    }

    /// Same idea as `add_automation_clip_at`, for a clip-bound automation
    /// lane (plans/D.Automation.md section 4.2) instead of a track-bound
    /// Automation track: clicking empty space in the piano roll's own
    /// mini-timeline (`piano_roll::draw_panel`'s automation mode)
    /// creates a fresh library clip, opens its editor (`create_automation
    /// _clip` already does both), and places it — clip-relative, `length_
    /// beats` long — on `midi_id`'s `target` lane, creating that lane on
    /// first use. Shared by two callers with different length defaults:
    /// `place_new_midi_clip_automation` (a deliberate click, one bar —
    /// matches `add_automation_clip_at`'s own default) and `ensure_
    /// default_midi_clip_automation` (auto-created on first selecting a
    /// target at all, spanning the whole clip).
    pub(crate) fn add_midi_clip_automation_at(
        &mut self,
        midi_id: u64,
        target: piano_roll::MidiAutomationTarget,
        start_beat: f32,
        length_beats: f32,
    ) {
        let clip_id = self.create_automation_clip(length_beats);
        let instance_id = self.next_automation_instance_id;
        self.next_automation_instance_id += 1;
        if let Some(clip) = self.midi_library.iter_mut().find(|c| c.id == midi_id) {
            let lane = match clip
                .automation_lanes
                .iter()
                .position(|l| l.target == target)
            {
                Some(idx) => &mut clip.automation_lanes[idx],
                None => {
                    clip.automation_lanes.push(piano_roll::MidiAutomationLane {
                        target,
                        instances: Vec::new(),
                    });
                    clip.automation_lanes.last_mut().expect("just pushed")
                }
            };
            lane.instances.push(AutomationClipInstance {
                id: instance_id,
                clip_id,
                start_beat,
            });
        }
    }

    /// Auto-defaults a clip-bound automation lane the first time its
    /// target is ever selected (`PanelResult::newly_selected_automation_
    /// target`) — per the user's own spec, a single instance starting at
    /// clip-relative `0.0` and spanning the whole clip's own length
    /// (rounded up to bars, `MidiClip::length_beats`), so switching the
    /// Vel pane to e.g. "Mod Wheel" immediately has a full-width curve
    /// ready to edit instead of an empty lane requiring a manual click
    /// first (which still works for adding *additional*, shorter
    /// regions afterward). A no-op if that target already has at least
    /// one instance, so reselecting an already-automated target doesn't
    /// stomp it.
    pub(crate) fn ensure_default_midi_clip_automation(
        &mut self,
        midi_id: u64,
        target: piano_roll::MidiAutomationTarget,
    ) {
        let beats_per_bar = self.time_sig_num.max(1) as f32;
        let Some(clip) = self.midi_library.iter().find(|c| c.id == midi_id) else {
            return;
        };
        if clip
            .automation_lanes
            .iter()
            .any(|l| l.target == target && !l.instances.is_empty())
        {
            return;
        }
        let length_beats = clip.length_beats(beats_per_bar);
        self.add_midi_clip_automation_at(midi_id, target, 0.0, length_beats);
    }

    /// Removes one placed instance from `midi_id`'s clip-bound automation
    /// lanes by instance id — the library clip itself is untouched
    /// (same "unbind/detach, never delete the shared clip" reasoning as
    /// `remove_automation_instance` for track-bound automation).
    pub(crate) fn remove_midi_clip_automation_instance(&mut self, midi_id: u64, instance_id: u64) {
        if let Some(clip) = self.midi_library.iter_mut().find(|c| c.id == midi_id) {
            for lane in &mut clip.automation_lanes {
                lane.instances.retain(|inst| inst.id != instance_id);
            }
        }
    }

    /// Closes a library automation clip's editor window — unlike
    /// `close_piano_roll`, never discards the clip: an automation clip
    /// always has at least two points (its editor's own point-count
    /// floor — see `ui/automation_ui.rs`), so it's never "empty" the way
    /// a just-created, never-touched MIDI clip can be.
    pub(crate) fn close_automation_editor(&mut self, clip_id: u64) {
        if let Some(clip) = self.automation_library.iter_mut().find(|c| c.id == clip_id) {
            clip.show_editor = false;
        }
    }

    /// Flattens every automation track's own library-clip placements
    /// into the audio-engine-facing resolved shape (`automation::
    /// PlacedAutomationTrack`) — mirrors `instance_notes`'s own MIDI
    /// flattening: absolute session-time position, no library/instance
    /// indirection left for the audio thread to resolve itself. Called
    /// fresh every frame (`update`'s own per-frame push), same "cheap
    /// enough at hobby-project scale" reasoning as everything else
    /// pushed that way.
    pub(crate) fn resolve_automation_tracks(&self) -> Vec<automation::PlacedAutomationTrack> {
        self.tracks
            .iter()
            .filter(|track| track.kind == TrackKind::Automation)
            .map(|track| {
                let clips = track
                    .automation_instances
                    .iter()
                    .filter_map(|inst| {
                        let lib = self
                            .automation_library
                            .iter()
                            .find(|c| c.id == inst.clip_id)?;
                        let points = lib
                            .points
                            .iter()
                            .map(|p| automation::AutomationPoint {
                                id: p.id,
                                time_beats: p.time_beats + inst.start_beat,
                                value: p.value,
                                tension: p.tension,
                            })
                            .collect();
                        Some(automation::PlacedAutomationClip {
                            start_beats: inst.start_beat,
                            length_beats: lib.length_beats,
                            points,
                        })
                    })
                    .collect();
                automation::PlacedAutomationTrack {
                    target: track.automation_target,
                    clips,
                }
            })
            .collect()
    }

    /// Same idea as `resolve_automation_tracks`, for clip-bound
    /// automation (plans/D.Automation.md section 4.2) instead of
    /// track-bound: every MIDI clip instance placed on any track, for
    /// each of its clip's own `automation_lanes`, flattened to absolute
    /// session time and grouped by `(track_id, target)` — several
    /// instances of the same clip (or several placed automation clips
    /// within one lane) targeting the same MIDI concept on the same
    /// track's instrument fold into one `PlacedMidiAutomation` entry's
    /// `clips`, the same "several clips on one timeline" shape
    /// `evaluate_track` already handles for a track-bound Automation
    /// track's own lane.
    pub(crate) fn resolve_midi_automation(&self) -> Vec<automation::PlacedMidiAutomation> {
        let mut result: Vec<automation::PlacedMidiAutomation> = Vec::new();
        for track in &self.tracks {
            for instance in &track.midi_instances {
                let Some(clip) = self.midi_library.iter().find(|c| c.id == instance.midi_id) else {
                    continue;
                };
                for lane in &clip.automation_lanes {
                    let placed_clips: Vec<automation::PlacedAutomationClip> = lane
                        .instances
                        .iter()
                        .filter_map(|inst| {
                            let lib = self
                                .automation_library
                                .iter()
                                .find(|c| c.id == inst.clip_id)?;
                            let start_beats = instance.start_beat + inst.start_beat;
                            let points = lib
                                .points
                                .iter()
                                .map(|p| automation::AutomationPoint {
                                    id: p.id,
                                    time_beats: p.time_beats + start_beats,
                                    value: p.value,
                                    tension: p.tension,
                                })
                                .collect();
                            Some(automation::PlacedAutomationClip {
                                start_beats,
                                length_beats: lib.length_beats,
                                points,
                            })
                        })
                        .collect();
                    if placed_clips.is_empty() {
                        continue;
                    }
                    match result
                        .iter_mut()
                        .find(|p| p.track_id == track.id && p.target == lane.target)
                    {
                        Some(existing) => existing.track.clips.extend(placed_clips),
                        None => result.push(automation::PlacedMidiAutomation {
                            track_id: track.id,
                            target: lane.target,
                            track: automation::PlacedAutomationTrack {
                                target: None,
                                clips: placed_clips,
                            },
                        }),
                    }
                }
            }
        }
        result
    }

    /// Same idea as `dragged_sample_name`, for a placed
    /// `AutomationClipInstance`.
    pub(crate) fn dragged_automation_name(&self, payload: &DragPayload) -> String {
        let clip_id = match payload {
            DragPayload::AutomationInstance {
                source_track_idx,
                instance_id,
                ..
            } => self
                .tracks
                .get(*source_track_idx)
                .and_then(|t| {
                    t.automation_instances
                        .iter()
                        .find(|inst| inst.id == *instance_id)
                })
                .map(|inst| inst.clip_id),
            DragPayload::AutomationFromLibrary(id) => Some(*id),
            _ => None,
        };
        clip_id
            .and_then(|id| self.automation_library.iter().find(|c| c.id == id))
            .map(|c| c.name.clone())
            .unwrap_or_else(|| "automation clip".to_string())
    }

    /// Same shape as `set_sample_clip_name`, for the automation library.
    pub(crate) fn set_automation_clip_name(
        &mut self,
        clip_id: u64,
        desired: &str,
    ) -> Result<(), ()> {
        let desired = desired.trim();
        let desired = if desired.is_empty() {
            match self.automation_library.iter().find(|c| c.id == clip_id) {
                Some(clip) => clip.name.clone(),
                None => return Err(()),
            }
        } else {
            desired.to_string()
        };
        let unique = make_unique_name(&desired, |n| {
            self.automation_library
                .iter()
                .any(|c| c.id != clip_id && c.name == n)
        })
        .ok_or(())?;
        if let Some(clip) = self.automation_library.iter_mut().find(|c| c.id == clip_id) {
            clip.name = unique;
        }
        Ok(())
    }

    /// Renames a library automation clip as one undo-able action — see
    /// `rename_midi_clip`'s own doc comment for the shape this mirrors.
    pub(crate) fn rename_automation_clip(&mut self, clip_id: u64, desired: &str) -> Result<(), ()> {
        self.push_app_undo();
        let result = self.set_automation_clip_name(clip_id, desired);
        if result.is_err() {
            self.app_undo_stack.pop();
        }
        result
    }

    /// Same shape as `move_sample_instance`, for a placed
    /// `AutomationClipInstance`.
    pub(crate) fn move_automation_instance(
        &mut self,
        source_idx: usize,
        instance_id: u64,
        target_idx: usize,
        new_start_beat: f32,
        snap: bool,
    ) {
        self.push_app_undo();
        let new_start_beat = snap_beat(new_start_beat.max(0.0), self.grid_division, snap);
        if source_idx == target_idx {
            if let Some(track) = self.tracks.get_mut(source_idx) {
                if let Some(inst) = track
                    .automation_instances
                    .iter_mut()
                    .find(|c| c.id == instance_id)
                {
                    inst.start_beat = new_start_beat;
                }
            }
            return;
        }
        let Some(source) = self.tracks.get_mut(source_idx) else {
            return;
        };
        let Some(pos) = source
            .automation_instances
            .iter()
            .position(|c| c.id == instance_id)
        else {
            return;
        };
        let mut inst = source.automation_instances.remove(pos);
        inst.start_beat = new_start_beat;
        if let Some(target) = self.tracks.get_mut(target_idx) {
            target.automation_instances.push(inst);
        } else if let Some(source) = self.tracks.get_mut(source_idx) {
            // Target vanished somehow (shouldn't happen) — put it back
            // rather than silently discarding it.
            source.automation_instances.push(inst);
        }
    }

    /// Finishes a Ctrl+drag duplicate of an automation clip instance,
    /// started in `tracks.rs`'s row loop — same shape as
    /// `finish_duplicate_sample_instance`.
    pub(crate) fn finish_duplicate_automation_instance(
        &mut self,
        track_idx: usize,
        new_id: u64,
        mut dup: AutomationClipInstance,
    ) {
        self.push_app_undo();
        dup.id = new_id;
        self.next_automation_instance_id = self.next_automation_instance_id.max(new_id + 1);
        if let Some(track) = self.tracks.get_mut(track_idx) {
            track.automation_instances.push(dup);
        }
    }

    /// Removes just this one placement from an automation track's lane —
    /// the library clip itself (and any other placement of it) is
    /// completely untouched. Same shape as `remove_sample_instance`.
    pub(crate) fn remove_automation_instance(&mut self, track_idx: usize, instance_id: u64) {
        self.push_app_undo();
        if let Some(track) = self.tracks.get_mut(track_idx) {
            track
                .automation_instances
                .retain(|inst| inst.id != instance_id);
        }
    }
}

#[cfg(test)]
mod automation_persistence_tests {
    use super::*;

    pub(crate) fn temp_project_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "slimphony_automation_persist_{name}_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// End-to-end save/reload coverage for the app-level wiring
    /// `project.rs`'s own schema test can't reach: an Automation track's
    /// `automation_target` names another track by *runtime* id, which is
    /// freshly reassigned on every load — this exercises the actual
    /// channel-index resolution (`save_project`'s `automation_target_
    /// data`, `open_project`'s `pending_automation_targets`), not just
    /// that the JSON itself round-trips.
    #[test]
    pub(crate) fn automation_target_and_clip_survive_save_and_reload() {
        // `save_project`/`open_project` both call `settings::remember_
        // recent_project` on success, which writes the *real* settings
        // file unless sandboxed — see `with_temp_config_home`'s own doc
        // comment for why this matters here specifically.
        crate::settings::with_temp_config_home(|| {
            let ctx = egui::Context::default();
            let mut app = SlimphonyApp::new(ctx, None, None);
            let synth_idx = app.add_track(InstrumentKind::Sampler);
            let synth_id = app.tracks[synth_idx].id;

            let auto_idx = app.add_automation_track();
            app.tracks[auto_idx].automation_target = Some(parameters::ParameterId::PluginParam(
                parameters::ParameterOwner::TrackStrip(synth_id),
                0,
            ));
            app.add_automation_clip_at(auto_idx, 4.0);

            let dir = temp_project_dir("basic");
            app.project_dir = Some(dir.clone());
            app.save_project().expect("save should succeed");

            let mut reloaded = SlimphonyApp::new(egui::Context::default(), None, None);
            reloaded
                .open_project(dir.clone())
                .expect("reload should succeed");

            let reloaded_auto = reloaded
                .tracks
                .iter()
                .find(|t| t.kind == TrackKind::Automation)
                .expect("automation track should survive reload");
            assert_eq!(
                reloaded_auto.automation_instances.len(),
                1,
                "the placed automation clip instance should survive reload"
            );
            assert_eq!(reloaded_auto.automation_instances[0].start_beat, 4.0);
            assert_eq!(
                reloaded.automation_library.len(),
                1,
                "the library clip itself should survive reload"
            );

            let reloaded_synth_id = reloaded
                .tracks
                .iter()
                .find(|t| t.kind == TrackKind::Instrument)
                .expect("instrument track should survive reload")
                .id;
            assert_eq!(
                reloaded_auto.automation_target,
                Some(parameters::ParameterId::PluginParam(parameters::ParameterOwner::TrackStrip(reloaded_synth_id), 0)),
                "the target should resolve to the *reloaded* track's own freshly-assigned id, not the old (now-meaningless) one"
            );

            std::fs::remove_dir_all(&dir).ok();
        });
    }

    /// Same coverage as `automation_target_and_clip_survive_save_and_
    /// reload` just above, for a target on a track's own *instrument*
    /// slot instead of its built-in Volume/Pan (`ParameterOwner::
    /// TrackStrip`) — this is the one path that resolves by *two* levels
    /// of position (`track_index` and, for an effect-chain slot,
    /// `slot_index` too — see `project::ParameterOwnerData`'s own doc
    /// comment), so it needs its own dedicated round-trip check rather
    /// than trusting the simpler `TrackStrip` case to stand in for it.
    #[test]
    pub(crate) fn plugin_param_automation_target_survives_save_and_reload() {
        crate::settings::with_temp_config_home(|| {
            let ctx = egui::Context::default();
            let mut app = SlimphonyApp::new(ctx, None, None);
            let synth_idx = app.add_track(InstrumentKind::TriadicSynth);
            let synth_id = app.tracks[synth_idx].id;
            let InstrumentSlot::Clap(handle) = &app.tracks[synth_idx].slot else {
                panic!("TriadicSynth should load as a CLAP instrument")
            };
            assert!(
                !handle.controls.is_empty(),
                "TriadicSynth should expose at least one real CLAP param to target"
            );
            let param_name = handle.controls[0].name.clone();

            let auto_idx = app.add_automation_track();
            app.tracks[auto_idx].automation_target = Some(parameters::ParameterId::PluginParam(
                parameters::ParameterOwner::Instrument(synth_id),
                0,
            ));

            let dir = temp_project_dir("plugin_param");
            app.project_dir = Some(dir.clone());
            app.save_project().expect("save should succeed");

            let mut reloaded = SlimphonyApp::new(egui::Context::default(), None, None);
            reloaded
                .open_project(dir.clone())
                .expect("reload should succeed");

            let reloaded_auto = reloaded
                .tracks
                .iter()
                .find(|t| t.kind == TrackKind::Automation)
                .expect("automation track should survive reload");
            let reloaded_synth = reloaded
                .tracks
                .iter()
                .find(|t| t.kind == TrackKind::Instrument)
                .expect("instrument track should survive reload");
            let InstrumentSlot::Clap(reloaded_handle) = &reloaded_synth.slot else {
                panic!("TriadicSynth should reload as a CLAP instrument")
            };
            assert_eq!(
                reloaded_handle.controls[0].name, param_name,
                "reloading should rebuild the exact same param list, same order"
            );
            assert_eq!(
                reloaded_auto.automation_target,
                Some(parameters::ParameterId::PluginParam(parameters::ParameterOwner::Instrument(reloaded_synth.id), 0)),
                "the target should resolve to the *reloaded* track's own freshly-assigned id, not the old (now-meaningless) one"
            );

            std::fs::remove_dir_all(&dir).ok();
        });
    }

    /// Regression coverage distinct from `project_json_round_trips`
    /// (`project.rs`) and `automation_target_and_clip_survive_save_and_
    /// reload` above: neither exercises a MIDI clip with *no notes yet*
    /// (the state a freshly created, still-open clip is actually in) —
    /// this confirms one still shows up in the library after a save and
    /// reload, not just that a clip with real content does.
    #[test]
    pub(crate) fn freshly_created_note_less_midi_clip_survives_save_and_reload() {
        crate::settings::with_temp_config_home(|| {
            let ctx = egui::Context::default();
            let mut app = SlimphonyApp::new(ctx, None, None);
            let idx = app.add_track(InstrumentKind::Sampler);
            let midi_id = app.create_midi_clip(Some(idx));
            app.create_midi_instance(idx, midi_id, 0.0);

            let dir = temp_project_dir("midiclip_note_less");
            app.project_dir = Some(dir.clone());
            app.save_project().expect("save should succeed");

            let mut reloaded = SlimphonyApp::new(egui::Context::default(), None, None);
            reloaded
                .open_project(dir.clone())
                .expect("reload should succeed");
            assert_eq!(
                reloaded.midi_library.len(),
                1,
                "expected the created midi clip to survive save+reload, got {} clips",
                reloaded.midi_library.len()
            );

            std::fs::remove_dir_all(&dir).ok();
        });
    }

    pub(crate) fn write_test_wav(path: &std::path::Path, sample_rate: u32, frames: u32) {
        let data_size = frames * 2;
        let mut bytes = Vec::with_capacity(44 + data_size as usize);
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_size).to_le_bytes());
        bytes.extend_from_slice(b"WAVE");
        bytes.extend_from_slice(b"fmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&sample_rate.to_le_bytes());
        bytes.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_size.to_le_bytes());
        bytes.extend(std::iter::repeat_n(0u8, data_size as usize));
        std::fs::write(path, bytes).unwrap();
    }
    pub(crate) fn temp_wav(name: &str, sample_rate: u32, frames: u32) -> std::path::PathBuf {
        let path =
            std::env::temp_dir().join(format!("slimphony_test_{name}_{}.wav", std::process::id()));
        write_test_wav(&path, sample_rate, frames);
        path
    }

    /// Full-coverage save/reload regression test: one project exercising
    /// as much user-reachable state as possible without a live audio
    /// device — every track kind, both bundled instruments, a MIDI clip
    /// with notes plus a clip-bound automation lane, a sample clip, a
    /// track-bound automation clip, a non-default route (to a Bus, not
    /// Master, with a custom gain), and an effect chain (CLAP, plus
    /// LADSPA if one happens to be installed) on a track. Written after
    /// an assessment found two real gaps this test exists to pin down:
    /// effect chains and routing weren't persisted at all before
    /// `EffectSlot::source`/`EffectSlotData`/`TrackData::route_targets`
    /// (see their own doc comments).
    #[test]
    pub(crate) fn full_demo_song_survives_save_and_reload() {
        crate::settings::with_temp_config_home(|| {
            let ctx = egui::Context::default();
            let mut app = SlimphonyApp::new(ctx, None, None);

            // --- Instrument track 1: TriadicSynth, MIDI clip + clip-bound automation ---
            let synth_idx = app.add_track(InstrumentKind::TriadicSynth);
            let midi_id = app.create_midi_clip(Some(synth_idx));
            if let Some(clip) = app.midi_library.iter_mut().find(|c| c.id == midi_id) {
                clip.notes.push(piano_roll::MidiNote {
                    id: 1,
                    note: 60,
                    start_beat: 0.0,
                    length_beats: 1.0,
                    velocity: 100,
                });
                clip.next_note_id = 2;
            }
            app.create_midi_instance(synth_idx, midi_id, 0.0);
            app.ensure_default_midi_clip_automation(
                midi_id,
                piano_roll::MidiAutomationTarget::ModWheel,
            );
            let clip_automation_id = app.automation_library.last().unwrap().id;
            if let Some(clip) = app
                .automation_library
                .iter_mut()
                .find(|c| c.id == clip_automation_id)
            {
                clip.points[0].value = 77.0;
                clip.points[0].tension = 0.5;
            }

            // --- Instrument track 2: Sampler, real decoded WAV + custom ADSR ---
            let sampler_idx = app.add_track(InstrumentKind::Sampler);
            let sampler_id = app.tracks[sampler_idx].id;
            let instrument_wav = temp_wav("full_demo_instrument", 44100, 4410);
            app.load_wav_as_sampler(sampler_idx, &instrument_wav);
            if let InstrumentSlot::Clap(handle) = &app.tracks[sampler_idx].slot {
                handle
                    .controls
                    .iter()
                    .find(|c| c.name == "Attack")
                    .expect("Attack param")
                    .value
                    .set(0.123);
            } else {
                panic!("expected the Sampler to load into a Clap slot");
            }

            // --- Bus track, and a non-default route into it ---
            let bus_idx = app.add_track(InstrumentKind::Bus);
            let bus_id = app.tracks[bus_idx].id;
            app.tracks[synth_idx].route_targets = vec![RouteEdge {
                target: RouteTarget::Track(bus_id),
                gain: 42.0,
            }];

            // --- Instrument track 3 (conditional): a real installed VST3 instrument ---
            let vst3_instrument_info = vst3_host::scan_plugins()
                .into_iter()
                .find(|p| p.is_instrument);
            let vst3_instrument_available = vst3_instrument_info.is_some();
            if let Some(info) = &vst3_instrument_info {
                app.add_track_with_vst3_plugin(&info.so_path, info.class_id, &info.name);
            } else {
                eprintln!("skipping VST3 instrument coverage: no instrument-capable VST3 plugin found on this system");
            }

            // --- Sample track + sample clip ---
            let sample_idx = app.add_track(InstrumentKind::Sample);
            let sample_wav = temp_wav("full_demo_sample_clip", 44100, 44100);
            let sample_id = app
                .create_sample_instance(sample_idx, &sample_wav, 2.0)
                .expect("dropping a wav on a Sample track should create a library entry");

            // --- Automation track targeting the Sampler's own Volume ---
            let auto_idx = app.add_automation_track();
            app.tracks[auto_idx].automation_target = Some(parameters::ParameterId::PluginParam(
                parameters::ParameterOwner::TrackStrip(sampler_id),
                0,
            ));
            app.add_automation_clip_at(auto_idx, 4.0);

            // --- Effect chain: bundled Parametric EQ on the TriadicSynth track ---
            let eq_info = clap_host::scan_plugins()
                .into_iter()
                .find(|p| p.name == "Slimphony Parametric EQ");
            let synth_handle = app.tracks[synth_idx].track.clone();
            let eq_available = eq_info.is_some();
            if let Some(info) = eq_info {
                app.add_effect_to_chain(
                    &synth_handle.effects,
                    &AnyPluginInfo::Clap(Arc::new(info)),
                );
                let slots = synth_handle.effects.slots.lock_ignore_poison();
                let slot = slots.first().expect("EQ should have loaded into a slot");
                slot.controls
                    .iter()
                    .find(|c| c.name == "Input Gain")
                    .expect("Input Gain param")
                    .value
                    .set(3.0);
                slot.bypassed
                    .store(true, std::sync::atomic::Ordering::Relaxed);
            } else {
                eprintln!("skipping EQ effect coverage: parametric_eq.clap not built");
            }
            // --- Effect chain: any installed LADSPA plugin on the Bus track ---
            let ladspa_info = ladspa::scan_plugins().into_iter().next();
            let bus_handle = app.tracks[bus_idx].track.clone();
            if let Some(info) = ladspa_info.clone() {
                app.add_effect_to_chain(
                    &bus_handle.effects,
                    &AnyPluginInfo::Ladspa(Arc::new(info)),
                );
            } else {
                eprintln!(
                    "skipping LADSPA effect coverage: no LADSPA plugins found on this system"
                );
            }
            // --- Effect chain: any installed VST3 plugin on the Sample track ---
            let vst3_info = vst3_host::scan_plugins().into_iter().next();
            let sample_handle = app.tracks[sample_idx].track.clone();
            if let Some(info) = vst3_info.clone() {
                app.add_effect_to_chain(
                    &sample_handle.effects,
                    &AnyPluginInfo::Vst3(Arc::new(info)),
                );
            } else {
                eprintln!("skipping VST3 effect coverage: no VST3 plugins found on this system");
            }

            // --- Save, then reload into a *fresh* app (simulates close+reopen) ---
            let dir = temp_project_dir("full_demo_song");
            app.project_dir = Some(dir.clone());
            app.save_project().expect("save should succeed");

            let mut reloaded = SlimphonyApp::new(egui::Context::default(), None, None);
            reloaded
                .open_project(dir.clone())
                .expect("reload should succeed");

            assert_eq!(
                reloaded.tracks.len(),
                5 + usize::from(vst3_instrument_available),
                "every track should survive reload"
            );
            let r_synth = reloaded.tracks.iter().find(|t| t.kind == TrackKind::Instrument && matches!(&t.slot, InstrumentSlot::Clap(h) if h.plugin_id.contains("triwave"))).expect("Triadic Synth track should survive reload");
            let r_sampler =
                reloaded.tracks.iter().find(|t| matches!(&t.slot, InstrumentSlot::Clap(h) if h.plugin_id.contains("sampler"))).expect("Sampler track should survive reload");
            let r_bus = reloaded
                .tracks
                .iter()
                .find(|t| t.kind == TrackKind::Bus)
                .expect("Bus track should survive reload");
            let r_sample_track = reloaded
                .tracks
                .iter()
                .find(|t| t.kind == TrackKind::Sample)
                .expect("Sample track should survive reload");
            let r_auto = reloaded
                .tracks
                .iter()
                .find(|t| t.kind == TrackKind::Automation)
                .expect("Automation track should survive reload");

            // MIDI clip + notes + clip-bound automation.
            assert_eq!(
                r_synth.midi_instances.len(),
                1,
                "the placed MIDI clip instance should survive reload"
            );
            let r_midi_clip = reloaded
                .midi_library
                .iter()
                .find(|c| c.id == r_synth.midi_instances[0].midi_id)
                .expect("MIDI library clip should survive reload");
            assert_eq!(
                r_midi_clip.notes.len(),
                1,
                "the MIDI clip's own note should survive reload"
            );
            assert_eq!(r_midi_clip.notes[0].note, 60);
            let r_lane = r_midi_clip
                .automation_lanes
                .iter()
                .find(|l| l.target == piano_roll::MidiAutomationTarget::ModWheel)
                .expect("the clip-bound Mod Wheel lane should survive reload");
            assert_eq!(r_lane.instances.len(), 1);
            let r_clip_auto = reloaded
                .automation_library
                .iter()
                .find(|c| c.id == r_lane.instances[0].clip_id)
                .expect("the clip-bound automation library entry should survive reload");
            assert_eq!(
                r_clip_auto.points[0].value, 77.0,
                "the edited automation point's own value should survive reload"
            );
            assert_eq!(r_clip_auto.points[0].tension, 0.5);

            // Sampler + ADSR param.
            if let InstrumentSlot::Clap(handle) = &r_sampler.slot {
                let attack = handle
                    .controls
                    .iter()
                    .find(|c| c.name == "Attack")
                    .expect("Attack param should exist after reload");
                assert!(
                    (attack.value.get() - 0.123).abs() < 1e-4,
                    "the custom Attack value should survive reload, got {}",
                    attack.value.get()
                );
            } else {
                panic!("expected the reloaded Sampler track to still be a Clap slot");
            }

            // Routing: the TriadicSynth track should still point at the Bus, not
            // silently revert to Master, with its own custom gain intact.
            assert_eq!(
                r_synth.route_targets,
                vec![RouteEdge {
                    target: RouteTarget::Track(r_bus.id),
                    gain: 42.0
                }],
                "custom routing to a Bus (instead of the default Master) should survive reload"
            );

            // Sample track + clip.
            assert_eq!(
                r_sample_track.sample_instances.len(),
                1,
                "the placed sample clip instance should survive reload"
            );
            let r_sample_lib = reloaded
                .sample_library
                .iter()
                .find(|c| c.id == sample_id)
                .expect("sample library entry should survive reload (by the same id)");
            assert_eq!(r_sample_lib.id, sample_id);

            // Track-bound automation.
            assert_eq!(
                r_auto.automation_target,
                Some(parameters::ParameterId::PluginParam(
                    parameters::ParameterOwner::TrackStrip(r_sampler.id),
                    0
                )),
                "the automation target should resolve to the reloaded Sampler track"
            );
            assert_eq!(r_auto.automation_instances.len(), 1);

            // Effect chains.
            if eq_available {
                let r_synth_slots = r_synth.track.effects.slots.lock_ignore_poison();
                assert_eq!(
                    r_synth_slots.len(),
                    1,
                    "the Parametric EQ effect slot on the TriadicSynth track should survive reload"
                );
                let slot = r_synth_slots.first().expect("checked len == 1 above");
                let gain = slot
                    .controls
                    .iter()
                    .find(|c| c.name == "Input Gain")
                    .expect("Input Gain param should exist after reload");
                assert!(
                    (gain.value.get() - 3.0).abs() < 1e-4,
                    "the custom Input Gain value should survive reload, got {}",
                    gain.value.get()
                );
                assert!(
                    slot.bypassed.load(std::sync::atomic::Ordering::Relaxed),
                    "the bypassed flag should survive reload"
                );
            }
            if ladspa_info.is_some() {
                let r_bus_slots = r_bus.track.effects.slots.lock_ignore_poison();
                assert_eq!(
                    r_bus_slots.len(),
                    1,
                    "the LADSPA effect slot on the Bus track should survive reload"
                );
            }
            if vst3_info.is_some() {
                let r_sample_slots = r_sample_track.track.effects.slots.lock_ignore_poison();
                assert_eq!(
                    r_sample_slots.len(),
                    1,
                    "the VST3 effect slot on the Sample track should survive reload"
                );
            }
            if vst3_instrument_available {
                let r_vst3_instrument = reloaded
                    .tracks
                    .iter()
                    .find(|t| matches!(&t.slot, InstrumentSlot::Vst3(_)))
                    .expect("the VST3 instrument track should survive reload");
                assert_eq!(
                    r_vst3_instrument.kind,
                    TrackKind::Instrument,
                    "a reloaded VST3 instrument track should still be TrackKind::Instrument"
                );
            }

            std::fs::remove_file(&instrument_wav).ok();
            std::fs::remove_file(&sample_wav).ok();
            std::fs::remove_dir_all(&dir).ok();
        });
    }
}

#[cfg(test)]
mod clip_bound_automation_tests {
    use super::*;

    /// `resolve_midi_automation`'s own flattening: a clip-bound
    /// automation lane's placed instance must land at the *sum* of the
    /// MIDI clip instance's own placement on the track and the
    /// automation instance's placement within the clip — clip-relative,
    /// per plans/D.Automation.md section 4.2, so dragging the MIDI clip
    /// in time carries its automation with it automatically.
    #[test]
    pub(crate) fn placement_is_midi_instance_start_plus_automation_instance_start() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let track_idx = app.add_track(InstrumentKind::Sampler);
        let track_id = app.tracks[track_idx].id;

        let midi_id = app.create_midi_clip(Some(track_idx));
        app.create_midi_instance(track_idx, midi_id, 8.0);

        let lib_id = app.create_automation_clip(4.0);
        if let Some(lib) = app.automation_library.iter_mut().find(|c| c.id == lib_id) {
            lib.points[0].value = 60.0;
        }
        if let Some(clip) = app.midi_library.iter_mut().find(|c| c.id == midi_id) {
            clip.automation_lanes.push(piano_roll::MidiAutomationLane {
                target: piano_roll::MidiAutomationTarget::Cc(74),
                instances: vec![AutomationClipInstance {
                    id: 1,
                    clip_id: lib_id,
                    start_beat: 2.0,
                }],
            });
        }

        let resolved = app.resolve_midi_automation();
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].track_id, track_id);
        assert_eq!(resolved[0].target, piano_roll::MidiAutomationTarget::Cc(74));
        // 8.0 (midi instance placement) + 2.0 (automation instance
        // placement within the clip) + 0.0 (the point's own clip-
        // relative time) = 10.0.
        assert_eq!(
            automation::evaluate_track(&resolved[0].track, 10.0),
            Some(60.0)
        );
        // Well before the clip starts (session time), nothing has
        // happened yet.
        assert_eq!(automation::evaluate_track(&resolved[0].track, 5.0), None);
    }
}
