//! Files dragged in from the OS file manager onto the main window. With the pointer's position
//! they land where they are dropped, resolved by the rules an in-app drag uses (a lane, the
//! space below the tracks); without one (`DropTarget::Elsewhere`) an audio or MIDI file lands
//! on the selected track at the playhead, or on a new one when none fits. A SoundFont makes or
//! fills a track of its own (`soundfont::drop_sound_font`), as dragged from the Browser; a
//! project folder opens.

use super::NewTrackDrop;
use crate::file_kind::{is_sound_font, FileKind};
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
    /// The Browser (OS files only): into the song's Project lists, onto no track.
    Browser,
    /// No target under the pointer, or no pointer: the focus track at the playhead.
    Elsewhere,
}

impl SlimphonicApp {
    /// Lands dropped files on `target`, the files of one drop following each other end to end
    /// and making one undo step.
    pub(crate) fn land_files(
        &mut self,
        ctx: &egui::Context,
        files: Vec<PathBuf>,
        target: DropTarget,
    ) {
        if files.is_empty() {
            return;
        }
        // A project replaces the session: it alone is acted on, the rest named.
        if let Some(at) = files
            .iter()
            .position(|p| FileKind::of_dropped(p) == FileKind::Project)
        {
            self.open_dropped_project(ctx, &files, at);
            return;
        }
        // A ZIP's sounds and MIDI files go to the lists wherever it is dropped.
        let (zips, files): (Vec<PathBuf>, Vec<PathBuf>) = files
            .into_iter()
            .partition(|p| crate::file_kind::has_extension(p, &["zip"]));
        let unpacked: Vec<PathBuf> = zips.iter().flat_map(|z| self.unpack_zip(z)).collect();
        // A SoundFont or kit file makes or fills a track of its own, one undo step each. Only
        // one let go alone on a row is that row's: several make a track each, at the end.
        let (kits, files): (Vec<PathBuf>, Vec<PathBuf>) = files
            .into_iter()
            .partition(|p| FileKind::Kit.is(p) || is_sound_font(p));
        let onto = match target {
            DropTarget::Lane { idx, .. } if kits.len() == 1 && files.is_empty() => {
                self.tracks.get(idx).map(|t| t.id)
            }
            _ => None,
        };
        if !kits.is_empty() {
            self.run_busy(move |app, _| {
                for file in &kits {
                    if is_sound_font(file) {
                        app.drop_sound_font(file, onto);
                    } else {
                        app.add_sound_font_track(file, true, None);
                    }
                }
            });
        }
        let single = files.len() == 1 && unpacked.is_empty();
        // The files' own target is moot when only a ZIP's contents are left.
        let target = if files.is_empty() {
            DropTarget::Browser
        } else {
            target
        };
        let mark = self.undo_mark();
        // Where the next audio / MIDI file goes: track index and beat, or `None` for a new
        // track at `start`. A lane takes every file (`drop_on_track` says why one is refused).
        // A frozen focus track, or one whose Lane another holds, takes no new clip (the holder
        // is named); an Elsewhere drop then goes to a new track instead.
        let (start, new_audio, mut audio_at, mut midi_at) = match target {
            DropTarget::Lane { idx, beat, .. } => (
                beat,
                NewTrackDrop::SamplesTrackWithClip,
                Some((idx, beat)),
                Some((idx, beat)),
            ),
            DropTarget::BelowTracks(drop, beat) => {
                let audio = match drop {
                    NewTrackDrop::EmptyInstrumentWithClip => NewTrackDrop::SamplesTrackWithClip,
                    other => other,
                };
                (beat, audio, None, None)
            }
            DropTarget::Browser => (0.0, NewTrackDrop::SamplesTrackWithClip, None, None),
            DropTarget::Elsewhere => {
                let start = self.playhead_beats;
                let free = self
                    .focus_track_idx()
                    .filter(|&i| !self.refuse_if_lane_held(i) && !self.tracks[i].is_frozen());
                let audio = free.filter(|&i| self.tracks[i].kind.supports_sample_clips());
                let midi = free.filter(|&i| {
                    crate::track_hierarchy::accepts_midi_clips(&self.tracks, self.tracks[i].id)
                });
                (
                    start,
                    NewTrackDrop::SamplesTrackWithClip,
                    audio.map(|i| (i, start)),
                    midi.map(|i| (i, start)),
                )
            }
        };
        let (mut skipped, mut sounds, mut clips) = (Vec::new(), 0, 0);
        let mut listed = Vec::new();
        let unpacked = unpacked.into_iter().map(|p| (p, DropTarget::Browser));
        for (path, target) in files.into_iter().map(|p| (p, target)).chain(unpacked) {
            let mut land = |app: &mut Self| match (FileKind::of(&path), target) {
                (FileKind::Audio, DropTarget::Browser) => match app.add_sample_to_project(&path) {
                    Some(true) => sounds += 1,
                    Some(false) => listed.push(crate::plugin_file_drop::file_name(&path)),
                    None => {}
                },
                // A MIDI file becomes a new clip in the Clips tab's Project list, placed nowhere.
                (FileKind::Midi, DropTarget::Browser) => {
                    let added = app.add_midi_file_to_library(&path);
                    clips += usize::from(added.map_err(|e| app.status.error(e)).is_ok())
                }
                // One sample file on a clip replaces that clip's sample.
                (
                    FileKind::Audio,
                    DropTarget::Lane {
                        idx,
                        over: Some(id),
                        ..
                    },
                ) if single => app.drop_wav_on_clip(idx, id, &path),
                (FileKind::Audio, _) => {
                    let wav = DragPayload::Wav(path.clone());
                    audio_at = app.land_file(wav, audio_at, start, new_audio)
                }
                (FileKind::Midi, _) => {
                    let mid = DragPayload::MidiFile(path.clone());
                    let new = NewTrackDrop::EmptyInstrumentWithClip;
                    midi_at = app.land_file(mid, midi_at, start, new)
                }
                // Kits were made into tracks above; a project was acted on first.
                _ => skipped.push(crate::plugin_file_drop::file_name(&path)),
            };
            self.land_in_one_step(mark, &mut land);
        }
        let added: Vec<String> = [(sounds, "sound"), (clips, "MIDI clip")]
            .into_iter()
            .filter(|(n, _)| *n > 0)
            .map(|(n, what)| format!("{n} {what}{}", if n == 1 { "" } else { "s" }))
            .collect();
        // (A file that failed holds its error on the Status bar against these lines.)
        if !added.is_empty() {
            self.status
                .info(format!("{} added to the project.", added.join(" and ")));
        } else if !listed.is_empty() {
            self.status.info(match listed.as_slice() {
                [name] => format!("{name} is already in the project."),
                _ => "These files are already in the project.".to_string(),
            });
        }
        match skipped.len() {
            0 => {}
            1 => self
                .status
                .warn(format!("{}: not an audio or MIDI file", skipped[0])),
            n => self.status.warn(format!("{n} files skipped")),
        }
    }

    /// A dropped ZIP, unpacked like a downloaded sound pack (`extract_pack_to_temp`: listed,
    /// checked, extracted whole, litter removed) into the project's download staging as
    /// `<staging>/<zip's name>`: a Save copies what the song uses into `samples/`, and the
    /// 30-day prune takes the rest. Returns its audio and MIDI files, for the drop to list;
    /// anything else in it is left alone. A failure says why and returns none. Blocks on the
    /// GUI thread.
    fn unpack_zip(&mut self, zip: &std::path::Path) -> Vec<PathBuf> {
        let name = crate::plugin_file_drop::file_name(zip);
        let (staging, incoming) = {
            let online = self.online();
            let incoming = online
                .download_root
                .join(crate::online_libraries::INCOMING_DIR);
            (online.project_staging.clone(), incoming)
        };
        let (tmp, members) = match crate::app_online_libraries::extract_pack_to_temp(zip, &incoming)
        {
            Ok(unpacked) => unpacked,
            Err(why) => {
                self.status.error(why);
                return Vec::new();
            }
        };
        let stem = crate::online_libraries::names::archive_stem(&name);
        let dest = staging.join(crate::names::unique_name(&stem, |n| {
            staging.join(n).exists()
        }));
        if let Err(e) = std::fs::create_dir_all(&staging)
            .and_then(|()| crate::platform::fs::rename_when_free(&tmp, &dest))
        {
            let _ = std::fs::remove_dir_all(&tmp);
            self.status.error(format!("could not unpack {name}: {e}"));
            return Vec::new();
        }
        let files: Vec<PathBuf> = members
            .iter()
            .map(|m| dest.join(m))
            .filter(|p| matches!(FileKind::of(p), FileKind::Audio | FileKind::Midi))
            .collect();
        if files.is_empty() {
            let _ = std::fs::remove_dir_all(&dest);
            self.status
                .warn(format!("{name} holds no audio or MIDI files."));
        }
        files
    }

    /// An audio file into the song's sample library (the Project list), placed nowhere; a file
    /// already listed stays as it is. `Some(whether one was added)`, `None` when it failed (the
    /// error is on the Status bar).
    fn add_sample_to_project(&mut self, path: &std::path::Path) -> Option<bool> {
        if self.existing_sample_clip_id(path).is_some() {
            return Some(false);
        }
        self.push_app_undo();
        if let Err(e) = self.find_or_create_sample_clip(path) {
            self.status.error(e);
            self.cancel_pending_undo();
            return None;
        }
        Some(true)
    }

    /// Opens the project a dropped folder or `project.json` names, through File > Open's own
    /// path (`request_open_project`, which asks about unsaved work first, or saves a saved song), unless a dialog,
    /// an export or a recording has the app: then nothing is opened. The other dropped files
    /// are named as ignored.
    fn open_dropped_project(&mut self, ctx: &egui::Context, files: &[PathBuf], at: usize) {
        let Some(dir) = FileKind::project_folder(&files[at]) else {
            self.status.warn("That project has no folder to open.");
            return;
        };
        let name = crate::project::pieces::shown_folder_name(dir);
        if let Some(reason) = self.open_blocked_reason(ctx) {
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
    fn open_blocked_reason(&self, ctx: &egui::Context) -> Option<&'static str> {
        if self.recording_blocks_reason().is_some() {
            return Some("a recording is running");
        }
        if self.audio.as_ref().is_some_and(|a| a.is_rendering()) {
            return Some("an export is running");
        }
        // The folder picker is a window of its own, not a modal dialog.
        let asking =
            self.folder_picker.is_some() || crate::ui::window_placement::modal_dialog_showing(ctx);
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

    /// One audio or MIDI file of a drop: a clip on track `at`'s index at its beat (snapped), or
    /// on a new track made at `start` when `at` is `None`. Returns where the next file of its
    /// kind goes: after the clip placed, `at` itself when none was.
    pub(crate) fn land_file(
        &mut self,
        payload: DragPayload,
        at: Option<(usize, f32)>,
        start: f32,
        new_track: NewTrackDrop,
    ) -> Option<(usize, f32)> {
        let clips_on = |app: &Self, i: usize| {
            app.tracks
                .get(i)
                .map_or(0, |t| t.sample_instances.len() + t.midi_instances.len())
        };
        let tracks = self.tracks.len();
        let is_sample = matches!(payload, DragPayload::Wav(_));
        let before = at.map(|(i, _)| clips_on(self, i));
        match at {
            Some((idx, beat)) => self.drop_on_track(idx, payload, beat, true),
            None => self.drop_below_tracks(new_track, payload, start, true),
        }
        let idx = match at {
            Some((idx, _)) => idx,
            None if self.tracks.len() > tracks => self.tracks.len() - 1,
            None => return at,
        };
        if clips_on(self, idx) <= before.unwrap_or(0) {
            return at;
        }
        let (map, bar) = (self.played_map(), self.bar_beats());
        let track = &self.tracks[idx];
        // The clip placed is the last of its kind: a placement goes on top of the lane's.
        let end = if is_sample {
            track
                .sample_instances
                .last()
                .map(|n| n.start_beat + n.length_beats(&self.sample_library, &map))
        } else {
            track
                .midi_instances
                .last()
                .map(|n| n.start_beat + n.effective_length(&self.midi_library, bar))
        };
        end.map(|e| (idx, e)).or(at)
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
        // Several make a track each at the end, so only one alone lands on a row.
        _ if files.len() == 1 && is_sound_font(p) => Some(DragPayload::SoundFont(p.clone())),
        _ => None,
    })
}
