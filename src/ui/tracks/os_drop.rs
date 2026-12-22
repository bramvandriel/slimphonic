//! Files dragged in from the OS file manager onto the main window. With the pointer's position
//! they land where they are dropped, resolved by the rules an in-app drag uses (a lane, the
//! space below the tracks); without one (`DropTarget::Elsewhere`) an audio or MIDI file lands
//! on the selected track at the playhead, or on a new one when none fits. A kit file makes a
//! Drum Kit track, a project folder opens.

use super::NewTrackDrop;
use crate::file_kind::FileKind;
use crate::ui::widgets::OsFileDrop;
use crate::{DragPayload, SlimphonicApp};
use std::path::PathBuf;

/// Where dropped files land, resolved once per frame from the rows the pointer is over.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum DropTarget {
    /// A track's lane at a beat, `over` the sample clip drawn under the pointer.
    Lane {
        idx: usize,
        beat: f32,
        over: Option<u64>,
    },
    /// The empty space below the last track: a new track, at a beat.
    BelowTracks(NewTrackDrop, f32),
    /// No target under the pointer, or no pointer: the focus track at the playhead.
    Elsewhere,
}

impl SlimphonicApp {
    /// Lands dropped files on `target`, the files of one drop following each other end to end
    /// and making one undo step.
    pub(crate) fn land_files(&mut self, files: Vec<PathBuf>, target: DropTarget) {
        if files.is_empty() {
            return;
        }
        // A project replaces the session: it alone is acted on, the rest named.
        if let Some(at) = files
            .iter()
            .position(|p| FileKind::of_dropped(p) == FileKind::Project)
        {
            self.open_dropped_project(&files, at);
            return;
        }
        // A kit makes a Drum Kit track of its own, one undo step each, ahead of the files that
        // land on the focus track.
        let (kits, files): (Vec<PathBuf>, Vec<PathBuf>) =
            files.into_iter().partition(|p| FileKind::Kit.is(p));
        for kit in &kits {
            self.add_drum_kit_track_with_kit(kit);
        }
        // One sample file on a clip replaces that clip's sample.
        if let (
            DropTarget::Lane {
                idx,
                over: Some(id),
                ..
            },
            [path],
        ) = (target, files.as_slice())
        {
            if FileKind::of(path) == FileKind::Audio {
                self.drop_wav_on_clip(idx, id, path);
                return;
            }
        }
        let mark = self.undo_mark();
        // The track a file goes on: a lane's own track, or the focus track. A frozen track, or
        // one whose Lane another holds, takes no new clip (the holder is named); an Elsewhere
        // drop then goes to a new track instead.
        let (track, start, new_audio, lane) = match target {
            DropTarget::Lane { idx, beat, .. } => (
                Some(idx),
                beat,
                NewTrackDrop::SamplesTrackWithClip,
                Some((idx, beat)),
            ),
            DropTarget::BelowTracks(drop, beat) => {
                let audio = match drop {
                    NewTrackDrop::EmptyInstrumentWithClip => NewTrackDrop::SamplesTrackWithClip,
                    other => other,
                };
                (None, beat, audio, None)
            }
            DropTarget::Elsewhere => (
                self.focus_track_idx(),
                self.playhead_beats,
                NewTrackDrop::SamplesTrackWithClip,
                None,
            ),
        };
        let free = match target {
            DropTarget::Elsewhere => {
                track.filter(|&i| !self.refuse_if_lane_held(i) && !self.tracks[i].is_frozen())
            }
            _ => track.filter(|&i| !self.refuse_lane_edit(i)),
        };
        // Where the next audio / MIDI file goes: track index and beat.
        let mut audio_at = free
            .filter(|&i| self.tracks[i].kind.supports_sample_clips())
            .map(|i| (i, start));
        let mut midi_at = free
            .filter(|&i| {
                crate::track_hierarchy::accepts_midi_clips(&self.tracks, self.tracks[i].id)
            })
            .map(|i| (i, start));
        let mut skipped = Vec::new();
        for path in files {
            let mut land = |app: &mut Self| match (FileKind::of(&path), lane) {
                // A lane that takes no such file: `drop_on_track` says why.
                (FileKind::Audio, Some((idx, beat))) if audio_at.is_none() => {
                    app.drop_on_track(idx, DragPayload::Wav(path.clone()), beat, true)
                }
                (FileKind::Midi, Some((idx, beat))) if midi_at.is_none() => {
                    app.drop_on_track(idx, DragPayload::MidiFile(path.clone()), beat, true)
                }
                (FileKind::Audio, _) => {
                    app.land_dropped_audio(&path, start, &mut audio_at, new_audio)
                }
                (FileKind::Midi, _) => app.land_dropped_midi(&path, start, &mut midi_at),
                // Kits were made into tracks above; a project was acted on first.
                _ => skipped.push(
                    path.file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_string(),
                ),
            };
            self.land_in_one_step(mark, &mut land);
        }
        // As a clip dropped on a lane does; a refused drop selects nothing.
        if let (Some((idx, _)), true) = (lane, self.made_step_since(mark)) {
            self.focus_track(idx);
        }
        match skipped.len() {
            0 => {}
            1 => self
                .status
                .warn(format!("{}: not an audio or MIDI file", skipped[0])),
            n => self.status.warn(format!("{n} files skipped")),
        }
    }

    /// Opens the project a dropped folder or `project.json` names, through File > Open's own
    /// path (`request_open_project`, which asks about unsaved work first, or saves a saved song), unless a dialog,
    /// an export or a recording has the app: then nothing is opened. The other dropped files
    /// are named as ignored.
    fn open_dropped_project(&mut self, files: &[PathBuf], at: usize) {
        let Some(dir) = FileKind::project_folder(&files[at]) else {
            self.status.warn("That project has no folder to open.");
            return;
        };
        let name = crate::project::pieces::shown_folder_name(dir);
        if let Some(reason) = self.open_blocked_reason() {
            self.status.warn(format!("Not opening {name}: {reason}."));
            return;
        }
        let ignored: Vec<String> = files
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != at)
            .map(|(_, p)| crate::plugin_file_drop::file_name(p))
            .collect();
        if !ignored.is_empty() {
            self.status
                .warn(format!("Opening {name}; ignored: {}.", ignored.join(", ")));
        }
        self.request_open_project(dir.to_path_buf());
    }

    /// Why a project cannot be opened now: a recording or export is running, or a dialog is
    /// open (its answer would be lost, or would open something else under it).
    fn open_blocked_reason(&self) -> Option<&'static str> {
        if self.recording || self.takes.take_running() {
            return Some("a recording is running");
        }
        if self.audio.as_ref().is_some_and(|a| a.is_rendering()) {
            return Some("an export is running");
        }
        let dialogs = &self.dialogs;
        let asking = self.folder_picker.is_some()
            || self.export_dialog.is_some()
            || dialogs.quit_dialog_open
            || dialogs.new_project_dialog_open
            || dialogs.open_question.is_some()
            || dialogs.open_failure.is_some()
            || dialogs.pending_delete.is_some()
            || dialogs.pending_feedback_confirm.is_some()
            || dialogs.versions.is_some()
            || dialogs.save_version.is_some()
            || dialogs.person_name.is_some();
        asking.then_some("a dialog is open")
    }

    /// Runs `land` as part of the undo step `mark` was taken before: once a file of a drop has
    /// made the step, the rest join it.
    pub(crate) fn land_in_one_step(
        &mut self,
        mark: crate::app_state::UndoMark,
        land: impl FnOnce(&mut Self),
    ) {
        if self.made_step_since(mark) {
            self.within_last_undo_step(land);
        } else {
            land(self);
        }
    }

    fn land_dropped_audio(
        &mut self,
        path: &std::path::Path,
        start: f32,
        at: &mut Option<(usize, f32)>,
        new_track: NewTrackDrop,
    ) {
        let snap =
            |app: &Self, beat| crate::clip_placement::snapped_place(beat, app.snap_grid(), true);
        let placed = match *at {
            Some((idx, beat)) => {
                let beat = snap(self, beat);
                self.create_sample_instance(idx, path, beat)
                    .map(|id| (idx, id))
            }
            None => {
                let tracks = self.tracks.len();
                let beat = snap(self, start);
                self.drop_below_tracks(new_track, DragPayload::Wav(path.to_path_buf()), beat, true);
                let idx = self
                    .tracks
                    .len()
                    .checked_sub(1)
                    .filter(|_| self.tracks.len() > tracks);
                idx.and_then(|i| {
                    self.tracks[i]
                        .sample_instances
                        .last()
                        .map(|n| (i, n.sample_id))
                })
            }
        };
        let Some((idx, sample_id)) = placed else {
            return;
        };
        self.loaded_clip = Some(crate::app_clips::LoadedClip::new(crate::ClipRef::Sample(
            sample_id,
        )));
        let map = self.played_map();
        let end = self.tracks[idx]
            .sample_instances
            .iter()
            .rev()
            .find(|n| n.sample_id == sample_id)
            .map(|n| n.start_beat + n.length_beats(&self.sample_library, &map));
        *at = end.map(|e| (idx, e));
    }

    /// A MIDI file as a clip on track `at`'s index at its beat (snapped), then the next beat
    /// after it; a new instrument track when `at` is `None`.
    pub(crate) fn land_dropped_midi(
        &mut self,
        path: &std::path::Path,
        start: f32,
        at: &mut Option<(usize, f32)>,
    ) {
        let snap =
            |app: &Self, beat| crate::clip_placement::snapped_place(beat, app.snap_grid(), true);
        let placed = match *at {
            Some((idx, beat)) => {
                let beat = snap(self, beat);
                match self.drop_midi_file(idx, path, beat) {
                    Ok(id) => Some((idx, id)),
                    Err(e) => {
                        self.status.error(e);
                        None
                    }
                }
            }
            None => {
                let tracks = self.tracks.len();
                let beat = snap(self, start);
                self.drop_below_tracks(
                    NewTrackDrop::EmptyInstrumentWithClip,
                    DragPayload::MidiFile(path.to_path_buf()),
                    beat,
                    true,
                );
                let idx = self
                    .tracks
                    .len()
                    .checked_sub(1)
                    .filter(|_| self.tracks.len() > tracks);
                idx.and_then(|i| self.tracks[i].midi_instances.last().map(|n| (i, n.midi_id)))
            }
        };
        let Some((idx, midi_id)) = placed else {
            return;
        };
        let bar = self.bar_beats();
        let end = self.tracks[idx]
            .midi_instances
            .iter()
            .rev()
            .find(|n| n.midi_id == midi_id)
            .map(|n| n.start_beat + n.effective_length(&self.midi_library, bar));
        *at = end.map(|e| (idx, e));
        self.loaded_clip = Some(crate::app_clips::LoadedClip::new(crate::ClipRef::Midi(
            midi_id,
        )));
    }
}

/// The egui temp-data key a test stores the OS pointer (an `egui::Pos2`) under.
#[cfg(test)]
pub(crate) const TEST_POINTER: &str = "test_os_pointer";

/// The file manager's drag over the main window: what hovers, the files released this frame
/// and the pointer. Main window only: each editor window reads its own drops.
pub(crate) fn read_os_file_drop(ctx: &eframe::egui::Context) -> OsFileDrop {
    let mut drop = OsFileDrop::capture(ctx);
    if drop.hovering || !drop.dropped.is_empty() {
        drop.pos = crate::embedded_gui::main_window_pointer(ctx.pixels_per_point());
        // Headless there is no X11 window: a test says where the pointer is.
        #[cfg(test)]
        {
            drop.pos = ctx
                .data(|d| d.get_temp(eframe::egui::Id::new(TEST_POINTER)))
                .or(drop.pos);
        }
    }
    if drop.hovering {
        // winit reports the hover once, so no frame follows the pointer unless asked.
        ctx.request_repaint();
    }
    drop
}

impl super::TracksPaneActions {
    /// The target the rows and the zones below the tracks resolved this frame, taken so no
    /// in-app drop applies it too; `None` when no row and no zone took the drop. A file a row
    /// refuses is still that row's lane (the landing says why).
    pub(super) fn take_drop_target(
        &mut self,
        pointer: Option<eframe::egui::Pos2>,
        view: super::TimelineView,
    ) -> Option<DropTarget> {
        let lane = self.drop_target.take();
        let below = self.drop_below_tracks.take();
        match (lane, pointer, below) {
            (Some((idx, rect, over)), Some(p), _) => Some(DropTarget::Lane {
                idx,
                beat: view.x_to_beat(rect, p.x),
                over,
            }),
            (_, _, Some((drop, beat))) => Some(DropTarget::BelowTracks(drop, beat)),
            _ => None,
        }
    }
}

/// The payload the rows and the zones below the tracks judge hovering or dropped files by, so
/// an in-app drag and an OS drag resolve through the same rules: the first audio or MIDI file.
/// `None` for a drop that holds a project (it replaces the session wherever it lands).
pub(crate) fn os_drop_payload(files: &[PathBuf]) -> Option<DragPayload> {
    if files
        .iter()
        .any(|p| FileKind::of_dropped(p) == FileKind::Project)
    {
        return None;
    }
    files.iter().find_map(|p| match FileKind::of(p) {
        FileKind::Audio => Some(DragPayload::Wav(p.clone())),
        FileKind::Midi => Some(DragPayload::MidiFile(p.clone())),
        _ => None,
    })
}
