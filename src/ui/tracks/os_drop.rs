//! Files dragged in from the OS file manager onto the main window. X11 gives no pointer
//! position, so an audio or MIDI file lands on the selected track, or on a new one when none
//! fits; a kit file makes a Drum Kit track, a project folder opens.

use super::NewTrackDrop;
use crate::file_kind::FileKind;
use crate::ui::widgets::OsFileDrop;
use crate::{DragPayload, SlimphonicApp};
use std::path::PathBuf;

impl SlimphonicApp {
    /// Lands this frame's OS file drop (see the module doc) from the playhead, the files of
    /// one drop following each other end to end and making one undo step.
    pub(crate) fn land_os_file_drop(&mut self, files: Vec<PathBuf>) {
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
        let mark = self.undo_mark();
        // A frozen track, or one whose Lane another holds, takes no new clip: the drop goes to
        // a new track instead (the holder is named, so the redirect is not silent).
        let focus = self.focus_track_idx();
        let held = focus.is_some_and(|i| self.refuse_if_lane_held(i));
        let focus = focus.filter(|&i| !held && !self.tracks[i].is_frozen());
        let start = self.playhead_beats;
        // Where the next audio / MIDI file goes: track index and beat.
        let mut audio_at = focus
            .filter(|&i| self.tracks[i].kind.supports_sample_clips())
            .map(|i| (i, start));
        let mut midi_at = focus
            .filter(|&i| {
                crate::track_hierarchy::accepts_midi_clips(&self.tracks, self.tracks[i].id)
            })
            .map(|i| (i, start));
        let mut skipped = Vec::new();
        for path in files {
            let mut land = |app: &mut Self| match FileKind::of(&path) {
                FileKind::Audio => app.land_dropped_audio(&path, start, &mut audio_at),
                FileKind::Midi => app.land_dropped_midi(&path, start, &mut midi_at),
                // Kits were made into tracks above; a project was acted on first.
                FileKind::Kit | FileKind::Project | FileKind::Other => skipped.push(
                    path.file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_string(),
                ),
            };
            self.land_in_one_step(mark, &mut land);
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
                self.drop_below_tracks(
                    NewTrackDrop::SamplesTrackWithClip,
                    DragPayload::Wav(path.to_path_buf()),
                    beat,
                    true,
                );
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

    /// While files hover: tints where they would land (the focus track's lane when it takes
    /// audio or MIDI, else the empty lanes below the tracks) and labels the drag.
    pub(super) fn paint_os_drop_target(
        &self,
        ui: &eframe::egui::Ui,
        count: usize,
        split_x: f32,
        rows: &[(u64, eframe::egui::Rect)],
        below: eframe::egui::Rect,
    ) {
        let fits = |t: &crate::Track| {
            t.kind.supports_sample_clips()
                || crate::track_hierarchy::accepts_midi_clips(&self.tracks, t.id)
        };
        let target = self
            .focus_track_idx()
            .map(|i| &self.tracks[i])
            .filter(|t| fits(t))
            .and_then(|t| rows.iter().find(|(id, _)| *id == t.id))
            .map(|(_, r)| {
                eframe::egui::Rect::from_min_max(
                    eframe::egui::pos2(split_x, r.top()),
                    r.right_bottom(),
                )
            })
            .unwrap_or(below);
        let target = target.intersect(ui.clip_rect());
        if target.is_positive() {
            ui.painter()
                .rect_filled(target, 0.0, eframe::egui::Color32::from_white_alpha(40));
            crate::ui::widgets::draw_drag_ghost(
                ui.ctx(),
                Some(target.center()),
                format!("{count} files"),
            );
        }
    }

    /// The file manager's drag over the Tracks pane: whether files hover (to tint the target)
    /// and the files released this frame, landed. Main window only: each editor window reads
    /// its own drops.
    pub(crate) fn take_os_file_drop(&mut self, ctx: &eframe::egui::Context) -> OsFileDrop {
        let mut drop = OsFileDrop::capture(ctx);
        if drop.hovering || !drop.dropped.is_empty() {
            drop.pos = crate::embedded_gui::main_window_pointer(ctx.pixels_per_point());
        }
        if drop.hovering {
            // winit reports the hover once, so no frame follows the pointer unless asked.
            ctx.request_repaint();
        }
        self.land_os_file_drop(std::mem::take(&mut drop.dropped));
        drop
    }
}
