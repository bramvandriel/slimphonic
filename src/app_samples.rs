//! Sample clip/instance lifecycle (`SampleLibraryClip`/
//! `SampleClipInstance`), plus the Sampler/Recorder loading paths.

use crate::app_state::new_id;
use crate::edit_history::GestureEdge;
use crate::lane_owner::LaneOwner;
use crate::lock::LockIgnorePoison;
use std::path::Path;

use crate::load_safety::LoadWarnings;
use crate::names::make_unique_name;
use crate::one_shot::{JobPoll, OneShot, JOB_PANICKED};
use crate::project::pieces::PieceName;
use crate::{
    audio, waveform_overview, ClipRef, InstrumentKind, InstrumentSlot, SampleClipInstance,
    SampleLibraryClip, SlimphonicApp, TrackKind,
};

/// A dropped/opened file's duration in seconds, from the container
/// header alone (no decode): exact when the format reports a frame count
/// (WAV/AIFF/MP4), a placeholder otherwise, corrected once the worker's
/// overview measures the real duration (`poll_waveform_overviews`).
fn natural_length_secs_from_header(decoder: &audio::AudioFileDecoder) -> f32 {
    match (decoder.frame_count(), decoder.sample_rate()) {
        (Some(frames), Some(sample_rate)) if sample_rate > 0 => {
            (frames as f32 / sample_rate as f32).max(0.01)
        }
        _ => 0.01,
    }
}

/// A landed overview's own real duration in seconds (buckets / rate):
/// what corrects `natural_length_secs` once folding actually measures
/// the file.
fn duration_secs_from_overview(overview: &waveform_overview::WaveformOverview) -> f32 {
    if overview.buckets_per_second <= 0.0 || overview.buckets.is_empty() {
        return 0.01;
    }
    (overview.buckets.len() as f32 / overview.buckets_per_second).max(0.01)
}

/// The warning where a reversed clip's sample turns out too long.
pub(crate) fn too_long_to_reverse(track_idx: usize, name: &str) -> String {
    let track = track_idx + 1;
    let why = crate::texts::text("sample_editor.reverse_too_long");
    format!("track {track}, sample {name:?}: {why}")
}

/// A track name from a sample's file name: strips the numeric-id-and-
/// punctuation prefix many sample packs use and the extension; falls
/// back to the plain stem if nothing would remain.
pub(crate) fn sample_display_name(path: &Path) -> String {
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    // Digits only, never letters: `is_alphanumeric()` here was the bug --
    // it stripped a real, meaningful leading word too (a take named
    // "M4_1 take 261207 01" lost "M4" and came out "_1 take 261207 01",
    // exactly like a Freesound-style numeric id prefix would strip
    // "265998" but must never touch "bootstrap193").
    let stripped = file_name.trim_start_matches(|c: char| {
        c.is_ascii_digit() || c.is_whitespace() || c == '.' || c == '-'
    });
    let stem = Path::new(stripped)
        .file_stem()
        .map(|s| sample_asset::sample_stem_without_hash(&s.to_string_lossy()).to_string())
        .unwrap_or_default();
    if stem.trim().is_empty() {
        path.file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or(file_name)
    } else {
        stem
    }
}

impl SlimphonicApp {
    /// The sample clips whose length in beats a tempo change moves: every placed one not
    /// following the song tempo (`clip_mix::restretched_for_tempo`).
    pub(crate) fn clips_a_tempo_change_moves(&self) -> usize {
        self.tracks
            .iter()
            .flat_map(|t| &t.sample_instances)
            .filter(|i| !matches!(i.stretch, crate::clip_mix::ClipStretch::ToTempo))
            .count()
    }

    /// Restretches every sample clip for a tempo change from `old` to `new` BPM so each
    /// keeps its length in beats; returns how many changed. No undo step of its own.
    pub(crate) fn restretch_sample_clips(&mut self, old: f32, new: f32) -> usize {
        let mut changed = 0;
        for inst in self.tracks.iter_mut().flat_map(|t| &mut t.sample_instances) {
            let limits = inst.edits.stretch_limits();
            let stretch = crate::clip_mix::restretched_for_tempo(inst.stretch, limits, old, new);
            if let Some(stretch) = stretch {
                inst.stretch = stretch;
                changed += 1;
            }
        }
        changed
    }

    /// Same idea as `dragged_midi_name`, for a `DragPayload::
    /// SampleInstance` — "sample clip" if it's somehow already gone.
    pub(crate) fn dragged_sample_name(&self, source: &LaneOwner, instance_id: u64) -> String {
        let sample_id = self
            .tracks
            .get(source.track_idx().unwrap_or(usize::MAX))
            .and_then(|t| {
                t.sample_instances
                    .iter()
                    .find(|inst| inst.id == instance_id)
            })
            .map(|inst| inst.sample_id);
        sample_id
            .and_then(|id| self.sample_library.iter().find(|c| c.id == id))
            .map(|c| c.name.clone())
            .unwrap_or_else(|| "sample clip".to_string())
    }

    /// Whether `owner` is a sample or recording track; if not, the Status bar says so.
    pub(crate) fn lane_takes_samples(&mut self, owner: &LaneOwner) -> bool {
        let Some(track) = owner.track_idx().and_then(|i| self.tracks.get(i)) else {
            return false;
        };
        if track.kind.supports_sample_clips() {
            return true;
        }
        self.status.warn(format!("{} isn't a sample or recording track — drop a sample on one of those, or an instrument track's Sampler.", track.name));
        false
    }

    /// Places a sample dropped on a Sample or Recording track at
    /// `start_beat` (already snapped), sized to its real duration at the
    /// current tempo. A no-op with a status message on the wrong track
    /// kind or a decode failure. Returns the library `sample_id` so the
    /// drop handler can load the cursor.
    pub(crate) fn create_sample_instance(
        &mut self,
        track_idx: usize,
        path: &std::path::Path,
        start_beat: f32,
    ) -> Option<u64> {
        if !self.lane_takes_samples(&LaneOwner::Track(track_idx)) {
            return None;
        }
        self.push_app_undo();
        let sample_id = match self.find_or_create_sample_clip(path) {
            Ok(id) => id,
            Err(e) => {
                self.status.error(e);
                self.cancel_pending_undo(); // nothing actually changed
                return None;
            }
        };
        self.place_clip(
            &LaneOwner::Track(track_idx),
            crate::ClipRef::Sample(sample_id),
            start_beat,
        );
        Some(sample_id)
    }

    /// Finds an existing library entry for `path` by canonical path (so a
    /// re-dropped file reuses its entry and name) or adds one, deduped by
    /// name. Never decodes: only opens the container header (for a frame
    /// count/sample rate, if it reports one) and requests the real
    /// overview from the background worker (`plans/20260919.
    /// WaveformLodAndInlineAutomation.md` Part A) -- `poll_waveform_
    /// overviews` applies the reply once it lands. `Err` with a status
    /// message if the file can't even be opened.
    pub(crate) fn find_or_create_sample_clip(
        &mut self,
        path: &std::path::Path,
    ) -> Result<u64, String> {
        if let Some(id) = self.existing_sample_clip_id(path) {
            return Ok(id);
        }
        let decoder = audio::AudioFileDecoder::open(path)
            .map_err(|e| format!("Failed to open {}: {e}", path.display()))?;
        let natural_length_secs = natural_length_secs_from_header(&decoder);
        // The file's own (ACID) tempo wins over the guess from its length.
        let tempo_bpm = sample_tempo_of(
            path,
            f64::from(natural_length_secs),
            f64::from(self.tempo_bpm),
            self.time_sig(),
        );
        let id = self.push_new_sample_library_entry(path, natural_length_secs, tempo_bpm);
        self.sample_files.overviews.request(id, path.to_path_buf());
        Ok(id)
    }

    /// Registers a finished take's file exactly like a dropped sample,
    /// except the overview it already folded live as it wrote
    /// (`TakeWriter::take_overview`) is handed straight to the library
    /// entry -- no decode, and no redundant worker request for a file the
    /// writer already measured start to finish.
    pub(crate) fn register_take_sample_clip(
        &mut self,
        path: &std::path::Path,
        overview: waveform_overview::WaveformOverview,
    ) -> u64 {
        let natural_length_secs = duration_secs_from_overview(&overview);
        let id = match self.existing_sample_clip_id(path) {
            // A take's path is always freshly generated (`take_writer::
            // take_file_name` bakes in the day and a take number), so
            // this branch shouldn't run in practice -- kept only so a
            // second call for the same path still ends up correct rather
            // than silently discarding the fresher overview.
            Some(id) => id,
            None => self.push_new_sample_library_entry(path, natural_length_secs, None),
        };
        if let Some(entry) = self.sample_library.iter_mut().find(|c| c.id == id) {
            entry.natural_length_secs = natural_length_secs;
            entry.overview = Some(overview);
        }
        self.sample_files.overviews.cancel(id);
        id
    }

    /// Removes a take as if it had never been recorded (the export's real-time pass): its
    /// library entry, every placement and the undo step that made it. The file stays in the
    /// machine folder's `takes/`, where the 30-day cleanup removes it.
    pub(crate) fn discard_take_sample_clip(&mut self, sample_id: u64) {
        self.remove_sample_clip_everywhere(sample_id);
        self.forget_discarded_clip(crate::ClipRef::Sample(sample_id));
    }

    /// The Browser's Delete on a Project sample, one undo step: the library entry and every
    /// placement go, and its file is parked in `samples/.cleaned/` as the broom does when it
    /// lies in the project's `samples/` (a file elsewhere, a library's, is left alone).
    pub(crate) fn delete_sample_clip(&mut self, sample_id: u64) {
        if self.refuse_clip_delete(ClipRef::Sample(sample_id)) {
            return;
        }
        // Only a file inside the song folder is the other window's concern.
        let file = self.sample_library.iter().find(|c| c.id == sample_id);
        if let Err(refusal) = file.map_or(Ok(()), |c| self.refuse_inside_a_read_only_song(&c.path))
        {
            self.status.warn(refusal);
            return;
        }
        self.push_app_undo();
        let Some(path) = self.remove_sample_clip_everywhere(sample_id) else {
            return;
        };
        let Some(dir) = self.save.home.saved().map(std::path::Path::to_path_buf) else {
            return;
        };
        // Parked only when nothing else names it: the filter also keeps a file outside `samples/`.
        if self.sample_file_may_go(&dir, &path) {
            let parked = crate::project::park_samples(&dir, &[path]);
            self.save.parked_samples.extend(parked);
        }
    }

    /// Removes the library clip, every placement and every reference to it (rename, Browser
    /// selection, clip cursor). Returns the clip's file path.
    pub(crate) fn remove_sample_clip_everywhere(
        &mut self,
        sample_id: u64,
    ) -> Option<std::path::PathBuf> {
        let path = self
            .sample_library
            .iter()
            .find(|c| c.id == sample_id)
            .map(|c| c.path.clone());
        self.sample_library.retain(|c| c.id != sample_id);
        for track in &mut self.tracks {
            track.sample_instances.retain(|i| i.sample_id != sample_id);
        }
        if self.browser_selection.sample.is_some()
            && self.browser_selection.sample.as_deref() == path.as_deref()
        {
            self.browser_selection.sample = None;
        }
        if self.loaded_clip.as_ref().map(|l| l.clip) == Some(crate::ClipRef::Sample(sample_id)) {
            self.loaded_clip = None;
        }
        path
    }

    pub(crate) fn existing_sample_clip_id(&self, path: &std::path::Path) -> Option<u64> {
        let canonical =
            crate::platform::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        self.sample_library
            .iter()
            .find(|c| {
                crate::platform::fs::canonicalize(&c.path).unwrap_or_else(|_| c.path.clone())
                    == canonical
            })
            .map(|c| c.id)
    }

    fn push_new_sample_library_entry(
        &mut self,
        path: &std::path::Path,
        natural_length_secs: f32,
        tempo_bpm: Option<f32>,
    ) -> u64 {
        let desired = sample_display_name(path);
        let name = make_unique_name(&desired, |n| {
            self.sample_library.iter().any(|c| c.name == n)
        })
        .unwrap_or(desired);
        let id = new_id();
        self.sample_library.push(SampleLibraryClip {
            id,
            name,
            path: path.to_path_buf(),
            natural_length_secs,
            tempo_bpm,
            overview: None,
            original_frames: None,
        });
        id
    }

    /// Applies every waveform-overview reply that landed this frame:
    /// corrects the library entry's `natural_length_secs` to the real,
    /// measured duration (a no-op past float noise for a header that
    /// already knew it; the actual correction for one that didn't -- see
    /// `natural_length_secs_from_header`) and stores the overview
    /// itself. A missing entry (deleted mid-flight) is just skipped, the
    /// same shape `poll_pending_input_connects` uses. Called once per
    /// frame from `update()`.
    pub(crate) fn poll_waveform_overviews(&mut self) {
        let (song_bpm, meter) = (f64::from(self.tempo_bpm), self.time_sig());
        for (sample_id, result) in self.sample_files.overviews.poll() {
            match result {
                Ok(overview) => {
                    if let Some(entry) = self.sample_library.iter_mut().find(|c| c.id == sample_id)
                    {
                        entry.natural_length_secs = duration_secs_from_overview(&overview);
                        entry.overview = Some(overview);
                        // A header without a frame count had only a placeholder length
                        // to estimate from at import.
                        if entry.tempo_bpm.is_none() {
                            entry.tempo_bpm = sample_tempo_of(
                                &entry.path,
                                f64::from(entry.natural_length_secs),
                                song_bpm,
                                meter,
                            );
                        }
                    }
                    self.unreverse_long_sample(sample_id);
                }
                Err(e) => {
                    self.status
                        .error(format!("Failed to compute a waveform overview: {e}"));
                }
            }
        }
    }

    /// Takes in a finished note and chord analysis and states which files are wanted: every
    /// library sample whose waveform is there, so none waits behind an analysis, and before them
    /// the file of the open Sample editor and of each open Sampler. While a take records no job
    /// runs and the table stays as it is. Called once per frame, after the overviews.
    pub(crate) fn poll_sample_analyses(&mut self) {
        let edited = (self.dialogs.sample_editor.as_ref())
            .and_then(|editor| self.editable_sample(editor.instance))
            .map(|(_, _, sample)| sample.path.clone());
        let open = self.tracks.iter().filter(|t| t.view.show_editor);
        let samplers = (open.filter_map(|t| t.slot.handle()))
            .filter(|h| h.plugin_id() == crate::BUNDLED_SAMPLER_ID)
            .filter_map(|h| h.sample_path.lock_ignore_poison().clone());
        let shown: Vec<_> = edited.into_iter().chain(samplers).collect();
        let shown = || shown.iter().map(|path| path.as_path());
        let analyses = &mut self.sample_files.analyses;
        analyses.poll();
        if self.takes.take_running() || self.takes.midi_take_running() {
            analyses.stop_running();
            return;
        }
        let ready = self.sample_library.iter().filter(|c| c.overview.is_some());
        let files = ready.map(|c| c.path.as_path()).chain(shown()).collect();
        analyses.want(&files, shown());
    }

    /// Called once a sample's real length is known: when that is too long to reverse, its clips
    /// go forward. Without a mirror they already played forward from their trim, so it stays.
    pub(crate) fn unreverse_long_sample(&mut self, sample_id: u64) {
        let lib = self.sample_library.iter().find(|c| c.id == sample_id);
        let Some(lib) = lib.filter(|c| !c.reversible()) else {
            return;
        };
        let mut first = None;
        for (idx, track) in self.tracks.iter_mut().enumerate() {
            let clips = track.sample_instances.iter_mut();
            for inst in clips.filter(|i| i.reversed && i.sample_id == sample_id) {
                inst.reversed = false;
                first.get_or_insert(idx);
            }
        }
        if let Some(idx) = first {
            self.status.warn(too_long_to_reverse(idx, &lib.name));
        }
    }

    /// The rename logic without an undo entry, mirroring
    /// `set_midi_clip_name`; empty input falls back to the current name.
    pub(crate) fn set_sample_clip_name(&mut self, sample_id: u64, desired: &str) -> Result<(), ()> {
        let desired = desired.trim();
        let desired = if desired.is_empty() {
            match self.sample_library.iter().find(|c| c.id == sample_id) {
                Some(clip) => clip.name.clone(),
                None => return Err(()),
            }
        } else {
            desired.to_string()
        };
        let unique = make_unique_name(&desired, |n| {
            self.sample_library
                .iter()
                .any(|c| c.id != sample_id && c.name == n)
        })
        .ok_or(())?;
        if let Some(clip) = self.sample_library.iter_mut().find(|c| c.id == sample_id) {
            clip.name = unique;
        }
        Ok(())
    }

    /// Renames a library sample as one undo-able action.
    pub(crate) fn rename_sample_clip(&mut self, sample_id: u64, desired: &str) -> Result<(), ()> {
        if self.refuse_clip_edit(ClipRef::Sample(sample_id)) {
            return Ok(());
        }
        self.push_app_undo();
        let result = self.set_sample_clip_name(sample_id, desired);
        if result.is_err() {
            self.cancel_pending_undo();
        }
        result
    }

    /// Renames every clip grouped under `stem` (`names::letter_group`) to `desired` plus its own
    /// letter, as one undo step. Empty or unchanged does nothing; refused, renaming none, when
    /// any new name is taken.
    pub(crate) fn rename_sample_group(&mut self, stem: &str, desired: &str) -> Result<(), ()> {
        let desired = desired.trim();
        if desired.is_empty() || desired == stem {
            return Ok(());
        }
        let lib = &self.sample_library;
        let renamed: Vec<(u64, String)> = lib
            .iter()
            .filter(|c| crate::names::letter_group(&c.name) == Some(stem))
            .map(|c| (c.id, format!("{desired}{}", &c.name[stem.len()..])))
            .collect();
        if renamed
            .iter()
            .any(|(_, n)| lib.iter().any(|c| &c.name == n))
        {
            return Err(());
        }
        if renamed
            .iter()
            .any(|(id, _)| self.refuse_clip_edit(ClipRef::Sample(*id)))
        {
            return Ok(());
        }
        self.push_app_undo();
        for (id, new) in renamed {
            if let Some(clip) = self.sample_library.iter_mut().find(|c| c.id == id) {
                clip.name = new;
            }
        }
        Ok(())
    }

    /// Swaps a placed sample clip's content without touching its position
    /// or size (a Browser sample dropped onto an existing clip).
    /// `trim_start` resets to 0; `length_beats` stays as sized.
    pub(crate) fn replace_sample_instance_content(
        &mut self,
        track_idx: usize,
        instance_id: u64,
        path: &std::path::Path,
    ) {
        self.push_app_undo();
        let sample_id = match self.find_or_create_sample_clip(path) {
            Ok(id) => id,
            Err(e) => {
                self.status.error(e);
                self.cancel_pending_undo(); // nothing actually changed
                return;
            }
        };
        if let Some(track) = self.tracks.get_mut(track_idx) {
            if let Some(inst) = track
                .sample_instances
                .iter_mut()
                .find(|c| c.id == instance_id)
            {
                inst.sample_id = sample_id;
                inst.trim_start = 0.0;
                let lib = self.sample_library.iter().find(|c| c.id == sample_id);
                inst.reversed &= lib.is_some_and(SampleLibraryClip::reversible);
            }
        }
    }

    /// Right-click removal of one placed sample clip — same gesture as
    /// `remove_midi_instance`.
    pub(crate) fn remove_sample_instance(&mut self, track_idx: usize, instance_id: u64) {
        self.remove_placed_clip(
            Self::sample_instances_mut,
            &LaneOwner::Track(track_idx),
            instance_id,
        );
    }

    /// Repositions a sample clip (snapped unless `snap` is false), moving
    /// it to another track if dropped there.
    pub(crate) fn move_sample_instance(
        &mut self,
        source_idx: usize,
        instance_id: u64,
        target_idx: usize,
        new_start_beat: f32,
        snap: bool,
    ) {
        self.move_placed_clip(
            Self::sample_instances_mut,
            crate::ClipKind::Sample,
            &LaneOwner::Track(source_idx),
            instance_id,
            &LaneOwner::Track(target_idx),
            new_start_beat,
            snap,
        );
        // A moved clip lands on top of what it now overlaps (a cross-track move already
        // pushed it last); it joins the move's undo step. On its own track's open layer rows
        // a move changes only its place in time, never which clip is heard (rule 14).
        let in_place = source_idx == target_idx
            && self
                .tracks
                .get(target_idx)
                .is_some_and(|t| t.view.layers_unfolded());
        if let Some(list) = self.sample_instances_mut(&LaneOwner::Track(target_idx)) {
            if !in_place {
                raise_to_top(list, instance_id);
            }
        }
    }

    /// Lights (`heard`) or darkens a clip, one undo step. Lighting makes it play and brings it
    /// to the top of the stack (the end of `sample_instances`); nothing is pushed when it
    /// already plays and no later playing clip overlaps it. Darkening makes it silent.
    pub(crate) fn set_sample_heard(&mut self, track_idx: usize, instance_id: u64, heard: bool) {
        if self.refuse_lane_edit(track_idx) {
            return;
        }
        let map = self.played_map();
        let Some(track) = self.tracks.get(track_idx) else {
            return;
        };
        let span = |c: &SampleClipInstance| {
            let start = f64::from(c.start_beat);
            (
                start,
                start + f64::from(c.length_beats(&self.sample_library, &map)),
            )
        };
        let Some(pos) = track
            .sample_instances
            .iter()
            .position(|c| c.id == instance_id)
        else {
            return;
        };
        let clip = &track.sample_instances[pos];
        let (start, end) = span(clip);
        let covered = track.sample_instances[pos + 1..].iter().any(|later| {
            let (s, e) = span(later);
            later.plays && e.min(end) - s.max(start) > crate::clip_mix::ROW_EPS
        });
        if clip.plays == heard && (!heard || !covered) {
            return;
        }
        self.push_app_undo();
        if let Some(track) = self.tracks.get_mut(track_idx) {
            if let Some(clip) = track
                .sample_instances
                .iter_mut()
                .find(|c| c.id == instance_id)
            {
                clip.plays = heard;
            }
            if heard {
                raise_to_top(&mut track.sample_instances, instance_id);
            }
        }
    }

    /// Turns a clip's Reverse over, one undo step (`SampleClipInstance::flip`); nothing for a
    /// sample too long to reverse.
    pub(crate) fn toggle_sample_reversed(&mut self, track_idx: usize, instance_id: u64) {
        if self.refuse_lane_edit(track_idx) {
            return;
        }
        let map = self.played_map();
        let place = |app: &Self| {
            let lane = &app.tracks.get(track_idx)?.sample_instances;
            let at = lane.iter().position(|c| c.id == instance_id)?;
            let mut library = app.sample_library.iter();
            let lib = library.find(|c| c.id == lane[at].sample_id)?;
            lib.reversible().then_some(at)
        };
        if let Some(at) = place(self) {
            self.push_app_undo();
            self.tracks[track_idx].sample_instances[at].flip(&self.sample_library, &map);
        }
    }

    /// Sets a clip's edits (`SampleClipInstance::set_edits`) and Normalize, a drag as one undo
    /// step; nothing when it has them.
    pub(crate) fn set_sample_sound(
        &mut self,
        track_idx: usize,
        instance_id: u64,
        edits: crate::clip_mix::ClipEdits,
        normalize: Option<sample_asset::NormalizeMode>,
        edge: GestureEdge,
    ) {
        if self.refuse_lane_edit(track_idx) {
            return;
        }
        let clips = self.tracks.get(track_idx).map(|t| &t.sample_instances);
        let Some(at) = clips.and_then(|clips| clips.iter().position(|c| c.id == instance_id))
        else {
            return;
        };
        let clip = &self.tracks[track_idx].sample_instances[at];
        let map = self.played_map();
        let mut next = clip.clone();
        next.set_edits(edits, &map);
        next.normalize = normalize;
        if (next.edits, next.normalize) == (clip.edits, clip.normalize) {
            self.undo.frame_changed_nothing(edge);
            return;
        }
        self.gesture_step(edge, Self::push_app_undo, |app| {
            // Scaled from the press, which the gesture's step holds: frame by frame, a drag out
            // and back would not return the exact trim. Only what the edits scale: another
            // control may have opened the step.
            let step = app.undo.undo_stack.last();
            let press = step.and_then(|step| {
                let mut clips = step.tracks.iter().flat_map(|t| &t.sample_instances);
                clips.find(|c| c.id == instance_id)
            });
            if let Some(press) = press {
                (next.edits, next.placement) = (press.edits, press.placement);
                next.set_edits(edits, &map);
            }
            app.tracks[track_idx].sample_instances[at] = next;
        });
    }

    /// Edits one placed clip, whatever else is selected; a drag is one undo step.
    pub(crate) fn edit_sample_clip(
        &mut self,
        track_idx: usize,
        instance_id: u64,
        edge: GestureEdge,
        edit: impl FnOnce(&mut SampleClipInstance),
    ) {
        if self.refuse_lane_edit(track_idx) {
            return;
        }
        self.gesture_step(edge, Self::push_app_undo, |app| {
            let mut clips = app.tracks[track_idx].sample_instances.iter_mut();
            if let Some(clip) = clips.find(|c| c.id == instance_id) {
                edit(clip);
            }
        });
    }

    /// The clip menu's "Stretch to song tempo": one undo step. Without a sample tempo
    /// there is nothing to follow, so nothing happens. Turning it on turns Keep length on.
    pub(crate) fn toggle_stretch_to_tempo(&mut self, track_idx: usize, instance_id: u64) {
        use crate::clip_mix::ClipStretch;
        if self.refuse_lane_edit(track_idx) {
            return;
        }
        let Some(inst) = self
            .tracks
            .get(track_idx)
            .and_then(|t| t.sample_instances.iter().find(|i| i.id == instance_id))
        else {
            return;
        };
        let has_tempo = self
            .sample_library
            .iter()
            .any(|c| c.id == inst.sample_id && c.tempo_bpm.is_some());
        let next = match inst.stretch {
            ClipStretch::ToTempo => ClipStretch::Off,
            _ if has_tempo => ClipStretch::ToTempo,
            _ => return,
        };
        self.push_app_undo();
        let map = self.played_map();
        if let Some(inst) = self
            .tracks
            .get_mut(track_idx)
            .and_then(|t| t.sample_instances.iter_mut().find(|i| i.id == instance_id))
        {
            if next == ClipStretch::ToTempo {
                let mut edits = inst.edits;
                edits.keep_length = true;
                inst.set_edits(edits, &map);
            }
            inst.stretch = next;
            // Untuned, it is as a fresh clip again; a tuned one keeps its length.
            inst.edits.keep_length &= next != ClipStretch::Off || inst.edits.tune_cents != 0;
        }
    }

    /// The clip menu's Halve / Double tempo: the library tempo times `factor`, so every
    /// ToTempo placement of the sample moves; one undo step. Refused outside `TEMPO_RANGE`.
    pub(crate) fn scale_sample_tempo(&mut self, sample_id: u64, factor: f32) {
        let Some(tempo) = self
            .sample_library
            .iter()
            .find(|c| c.id == sample_id)
            .and_then(|c| c.tempo_bpm)
        else {
            return;
        };
        // not song time: a tempo times a factor
        let scaled = tempo * factor;
        if !crate::time::TEMPO_RANGE.contains(&scaled) {
            let range = crate::time::TEMPO_RANGE;
            self.status.warn(format!(
                "{scaled:.1} BPM is outside {} to {} BPM.",
                range.start(),
                range.end()
            ));
            return;
        }
        if self.refuse_clip_edit(ClipRef::Sample(sample_id)) {
            return;
        }
        self.push_app_undo();
        if let Some(entry) = self.sample_library.iter_mut().find(|c| c.id == sample_id) {
            entry.tempo_bpm = Some(scaled);
        }
    }

    /// The clip menu's Detect tempo: the estimate over the whole sample at the song's
    /// tempo and meter; no result leaves the tempo as it is. One undo step.
    pub(crate) fn detect_sample_tempo(&mut self, sample_id: u64) {
        if self.refuse_clip_edit(ClipRef::Sample(sample_id)) {
            return;
        }
        let Some(entry) = self.sample_library.iter().find(|c| c.id == sample_id) else {
            return;
        };
        let found = sample_tempo_of(
            &entry.path,
            f64::from(entry.natural_length_secs),
            f64::from(self.tempo_bpm),
            self.time_sig(),
        );
        let Some(found) = found else {
            self.status.warn("No tempo found for this sample.");
            return;
        };
        if self
            .sample_library
            .iter()
            .any(|c| c.id == sample_id && c.tempo_bpm == Some(found))
        {
            return;
        }
        self.push_app_undo();
        if let Some(entry) = self.sample_library.iter_mut().find(|c| c.id == sample_id) {
            entry.tempo_bpm = Some(found);
        }
    }

    /// A double-click or right-click on a clip's fade handles: one undo step, pushed only
    /// when the edit changes the fade.
    pub(crate) fn apply_sample_fade_edit(
        &mut self,
        track_id: u64,
        edit: crate::ui::tracks::FadeEdit,
    ) {
        let Some(idx) = self.tracks.iter().position(|t| t.id == track_id) else {
            return;
        };
        if self.refuse_lane_edit(idx) {
            return;
        }
        let changes = self.tracks[idx]
            .sample_instances
            .iter()
            .find(|c| c.id == edit.instance_id)
            .is_some_and(|c| edit.changes(edit.fade(c)));
        if !changes {
            return;
        }
        self.push_app_undo();
        if let Some(inst) = self.tracks[idx]
            .sample_instances
            .iter_mut()
            .find(|c| c.id == edit.instance_id)
        {
            edit.apply(inst);
        }
    }

    /// A gain drag frame or right-click reset. A reset changes only that clip, in its own
    /// undo step (none when it is at 0 dB). A shift (the press opened the drag's undo step)
    /// moves every selected sample clip by the same dB when the dragged one is part of the
    /// selection, else just the dragged one; the Status bar names the dragged clip's gain.
    pub(crate) fn apply_sample_gain_edit(
        &mut self,
        track_id: u64,
        edit: crate::ui::tracks::GainEdit,
    ) {
        use crate::ui::tracks::fade_handles::{gain_text, shifted_gain_db, GainEditKind};
        let Some(idx) = self.tracks.iter().position(|t| t.id == track_id) else {
            return;
        };
        let find = |app: &Self| {
            app.tracks[idx]
                .sample_instances
                .iter()
                .find(|c| c.id == edit.instance_id)
                .map(|c| c.gain_db)
        };
        let Some(before) = find(self) else {
            return;
        };
        match edit.kind {
            GainEditKind::Reset => {
                if before == 0.0 || self.refuse_lane_edit(idx) {
                    return;
                }
                self.edit_sample_clip(idx, edit.instance_id, GestureEdge::Instant, |c| {
                    c.gain_db = 0.0
                });
                self.status.info(gain_text(0.0));
            }
            GainEditKind::Shift(delta) => {
                let dragged = crate::app_clips::SelectedClipInstance::on_track(
                    track_id,
                    crate::ClipKind::Sample,
                    edit.instance_id,
                );
                let mut targets: Vec<(u64, u64)> = vec![(track_id, edit.instance_id)];
                if self.clip_selection.contains(&dragged) {
                    targets = self
                        .clip_selection
                        .iter()
                        .filter(|s| s.kind == crate::ClipKind::Sample)
                        .filter_map(|s| Some((s.track_id()?, s.instance_id)))
                        .collect();
                }
                let held: Vec<u64> = (self.tracks.iter())
                    .filter(|t| self.edit_refusal(PieceName::Lane(t.id)).is_some())
                    .map(|t| t.id)
                    .collect();
                for (target_track, instance_id) in targets {
                    let Some(track) = self
                        .tracks
                        .iter_mut()
                        .find(|t| t.id == target_track && !t.is_frozen() && !held.contains(&t.id))
                    else {
                        continue;
                    };
                    if let Some(inst) = track
                        .sample_instances
                        .iter_mut()
                        .find(|c| c.id == instance_id)
                    {
                        inst.gain_db = shifted_gain_db(inst.gain_db, delta);
                    }
                }
                if let Some(db) = find(self) {
                    self.status.info(gain_text(db));
                }
            }
        }
    }

    /// Drops a WAV onto a track: feeds it to the loaded instrument via
    /// `clap.state` if it accepts one, or loads a fresh Sampler into an
    /// empty Instrument track. Any other instrument is left alone with a
    /// message, never silently swapped for a Sampler. Only an
    /// Instrument track: a Bus or Sample track's empty slot is deliberate,
    /// and dropping content must never change a track's kind.
    /// Auditions `path` through the Browser's preview voice: from the
    /// decode cache when it's there, otherwise once the worker delivers
    /// it (`poll_preview_decodes`), or streamed if the file is long
    /// -- see `sample_preview.rs`. A SoundFont plays the one sound middle C starts
    /// (`sfz::Needs::preview`), at its own pitch: from the index's facts, or read on a
    /// worker while the index has not read it.
    pub(crate) fn preview_sample(&mut self, path: &std::path::Path) {
        self.preview_decoder.awaited = None;
        if !crate::file_kind::is_sound_font(path) {
            self.play_preview(path);
            return;
        }
        if let Some(facts) = self.sample_dir_cache.search.sound_font(path) {
            let sound = facts.sound();
            self.preview_instrument(path, sound);
            return;
        }
        self.stop_sample_preview();
        let file = path.to_path_buf();
        let read = move || crate::ui::read_sound_font(&file).and_then(|facts| facts.sound());
        match OneShot::spawn("sound-font", read) {
            Ok(job) => self.preview_decoder.awaited = Some((path.to_path_buf(), job)),
            Err(why) => self.status.error(why),
        }
    }

    fn preview_instrument(
        &mut self,
        path: &std::path::Path,
        sound: Result<std::path::PathBuf, String>,
    ) {
        match sound {
            Ok(sound) => self.play_preview(&sound),
            Err(why) => {
                self.stop_sample_preview();
                let file = crate::plugin_file_drop::file_name(path);
                self.status
                    .warn(format!("{file} could not be played: {why}"));
            }
        }
    }

    fn play_preview(&mut self, path: &std::path::Path) {
        let Some(audio) = &self.audio else { return };
        match self.preview_decoder.play(path, audio.sample_rate) {
            crate::sample_preview::PlayOutcome::Cached(buffer) => audio.preview_play(buffer),
            crate::sample_preview::PlayOutcome::Pending => {}
            crate::sample_preview::PlayOutcome::Stream(stream) => audio.preview_play_stream(stream),
            crate::sample_preview::PlayOutcome::Error(e) => self
                .status
                .error(format!("Failed to preview {}: {e}", path.display())),
        }
    }

    /// Stops the Browser's preview (and one still decoding): a sample dragged
    /// out of the Browser is going onto a track, not being auditioned (Bram,
    /// 2026-10-31).
    pub(crate) fn stop_sample_preview(&mut self) {
        self.preview_decoder.stop();
        if let Some(audio) = &self.audio {
            audio.preview_stop();
        }
    }

    /// Once per frame: a preview whose decode just finished starts now.
    pub(crate) fn poll_preview_decodes(&mut self) {
        if let Some((path, job)) = self.preview_decoder.awaited.take() {
            let sound = match job.poll() {
                JobPoll::Pending => {
                    self.preview_decoder.awaited = Some((path, job));
                    None
                }
                JobPoll::Done(sound) => Some((path, sound)),
                JobPoll::Lost => Some((path, Err(JOB_PANICKED.to_string()))),
            };
            // Heard only while its row is still the one selected.
            let selected = self.browser_selection.sample.as_ref();
            if let Some((path, sound)) = sound.filter(|(path, _)| selected == Some(path)) {
                self.preview_instrument(&path, sound);
            }
        }
        match self.preview_decoder.poll() {
            Some(Ok(buffer)) => {
                if let Some(audio) = &self.audio {
                    audio.preview_play(buffer);
                }
            }
            Some(Err(e)) => self.status.error(format!("Failed to preview: {e}")),
            None => {}
        }
    }

    /// Double-click or Enter on a Samples-tab row, or a drop for a new Sampler: a new
    /// Instrument track with the Sampler and this sample, one undo step (a plain click only
    /// previews). A sample that does not load takes the track away again, leaving the reason
    /// on the Status bar. Whether it loaded.
    pub(crate) fn add_instrument_track_with_sample(&mut self, path: &std::path::Path) -> bool {
        let mark = self.undo_mark();
        let loaded = self.as_one_undo_step(|app| {
            let idx = app.add_track(InstrumentKind::Sampler);
            app.load_wav_as_sampler(idx, path)
        });
        if !loaded {
            self.retract_to(mark);
        }
        loaded
    }

    /// A kit file dropped on the Tracks pane: a new Drum Kit track with the kit imported
    /// (`drumkit_ui::import_kit`, as a pick in the preset picker does), one undo step. A kit that
    /// does not load takes the track away again, leaving the reason on the Status bar; one
    /// that does names the track and the kit. The track goes under the track `below`, else at
    /// the end. Whether it loaded.
    pub(crate) fn add_drum_kit_track_with_kit(
        &mut self,
        path: &std::path::Path,
        below: Option<u64>,
    ) -> bool {
        let mark = self.undo_mark();
        let source = crate::plugin_source::PluginSource::clap(
            &crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap"),
            crate::BUNDLED_DRUMKIT_ID,
        );
        let made = self.as_one_undo_step(|app| {
            let (idx, loaded) = app.add_plugin_track(&source, "Drum Kit");
            if !loaded {
                return Err("the Drum Kit did not load".to_string());
            }
            let kit = app.tracks[idx].track.clone();
            let said = crate::ui::drumkit_ui::import_kit(&kit, path)?;
            let bar = crate::ui::preset_ui::BarSnapshot::of_file(path, crate::BUNDLED_DRUMKIT_ID);
            app.tracks[idx].slot.keep_bar(&bar);
            let name = app.tracks[idx].name.clone();
            if let Some(below) = below {
                app.move_track_below(idx, below);
            }
            Ok((name, said))
        });
        let file = crate::plugin_file_drop::file_name(path);
        match made {
            Ok((track, said)) => {
                self.status
                    .info(format!("New track {track} with the kit {file}: {said}"));
                true
            }
            Err(reason) => {
                self.retract_to(mark);
                self.status
                    .warn(format!("{file} was not imported: {reason}"));
                false
            }
        }
    }

    /// A Sampler the user just created starts from the Slicer method and knobs last set in any
    /// Sampler (B16); its Mode stays the plugin's default, Playback. No undo step of its own:
    /// it is part of the creation.
    pub(crate) fn start_from_remembered_slicing(&mut self, idx: usize) {
        let Some((method, knobs)) = self.web_catalog.prefs.remembered_slicing() else {
            return;
        };
        let Some(track) = self.tracks.get(idx) else {
            return;
        };
        let Some(mut table) = track.track.sampler_slice_table() else {
            return;
        };
        table.set_method(method);
        // A remembered Manual is plain Manual, not the default table's onsets kept on show.
        table.claim_shown(&[]);
        table.set_knobs(knobs);
        track.track.set_sampler_slice_table(&table);
    }

    /// `load_guarded`-wrapped: a genuinely unexpected panic while decoding
    /// or loading `path` becomes a clean status message instead of taking
    /// the process down. Whether the Sampler took the sample.
    pub(crate) fn load_wav_as_sampler(&mut self, idx: usize, path: &std::path::Path) -> bool {
        let started = std::time::Instant::now();
        let result =
            crate::load_safety::load_guarded(|| Ok(self.load_wav_as_sampler_impl(idx, path)));
        crate::app_state::log_slow_job("sampler load", started.elapsed(), || {
            path.display().to_string()
        });
        match result {
            Ok(loaded) => loaded,
            Err(e) => {
                self.status.error(e);
                false
            }
        }
    }

    fn load_wav_as_sampler_impl(&mut self, idx: usize, path: &std::path::Path) -> bool {
        let Some(track) = self.tracks.get(idx) else {
            return false;
        };
        if track.kind != TrackKind::Instrument {
            self.status.warn(match track.kind {
                TrackKind::Bus => format!("{} is a bus — it has no instrument to load a sample into.", track.name),
                TrackKind::Group => format!("{} is a group — it has no instrument to load a sample into.", track.name),
                TrackKind::Sample | TrackKind::Recording | TrackKind::Reference => format!("Sample clips on {} aren't supported yet — drop on that track's own lane, or an instrument track's Sampler, or the + slot, for now.", track.name),
                TrackKind::Automation => format!("{} is an automation track — it has no instrument to load a sample into.", track.name),
                TrackKind::Midi => format!("{} is a MIDI track — it has no instrument to load a sample into.", track.name),
                TrackKind::Instrument => unreachable!("excluded by the `!= TrackKind::Instrument` check above"),
            });
            return false;
        }
        // The load names the track after the sample. A held Sound has no open window to load
        // through.
        if self.refuse_if_lane_held(idx) {
            return false;
        }

        let sample_rate = self.audio.as_ref().map(|a| a.sample_rate).unwrap_or(44100);
        let mut warnings = LoadWarnings::default();
        let buffer =
            match audio::load_audio_file_resampled_reporting(path, sample_rate, &mut warnings) {
                Ok(b) => b,
                Err(e) => {
                    self.status
                        .error(format!("Failed to load {}: {e}", path.display()));
                    return false;
                }
            };
        // Only metadata: a file without it or an unreadable header is not a problem.
        let meta = match read_wav_meta(path) {
            Ok(meta) => meta,
            Err(e) => {
                warnings.push(e);
                None
            }
        };
        for line in meta.iter().flat_map(|m| &m.warnings) {
            warnings.push(line.clone());
        }
        let mut load_warning = loaded_with_warnings(path, warnings);
        let buffer_frames_and_rate = (buffer.frames, sample_rate);

        let Some(track) = self.tracks.get(idx) else {
            return false;
        };
        let is_empty = matches!(track.slot, InstrumentSlot::Empty);
        // A swap: the outgoing sample's state rides on this step, so its undo brings back the
        // old sample's points and base key with it.
        let swaps = matches!(&track.slot, InstrumentSlot::Plugin(handle)
            if handle.sample_path.lock_ignore_poison().is_some());

        self.push_app_undo();
        if swaps {
            self.stash_outgoing_instrument_state(idx);
        }

        if is_empty {
            self.load_instrument_onto_track(
                idx,
                &InstrumentKind::Sampler.bundled_source(),
                InstrumentKind::Sampler.label(),
                &[],
                None,
                None,
            );
        }

        // A file without a root of its own: a pitch the detector is sure of
        // sets it (Bram, 2026-10-31); an unsure one leaves the root alone.
        let detected = if meta.as_ref().is_some_and(file_sets_root) {
            None
        } else {
            pitch_detect::detect_root(&onsets::mono_of(&buffer.samples, 2), sample_rate)
                .filter(pitch_detect::Detected::is_certain)
        };

        let Some(track) = self.tracks.get(idx) else {
            return false;
        };
        let too_long = buffer.frames > clap_abi::CLAP_SAMPLER_MAX_SAMPLE_FRAMES as usize;
        if !track.track.instrument_load_sample(buffer) {
            self.status.warn(if too_long {
                let name = path.file_name().map_or_else(
                    || path.display().to_string(),
                    |name| name.to_string_lossy().into_owned(),
                );
                format!("{name} is longer than the Sampler can hold (30 min at 192 kHz).")
            } else {
                format!(
                    "{} can't load samples — drop a WAV on an empty track or the + slot instead.",
                    track.name
                )
            });
            self.select_track(idx);
            return false;
        }

        if let Some(InstrumentSlot::Plugin(handle)) = self.tracks.get(idx).map(|c| &c.slot) {
            *handle.sample_path.lock_ignore_poison() = Some(path.to_path_buf());
        }
        if swaps {
            // The points, suppressed positions and base key described the old audio; the Mode,
            // the method, the knobs and the play settings stay (plan 4.5). After the PCM, so
            // the plugin resolves the cleared table for the new sample (C1), and in the swap's
            // undo step.
            if let Some(mut table) = self.tracks[idx].track.sampler_slice_table() {
                table.clear_for_new_sample();
                self.tracks[idx].track.set_sampler_slice_table(&table);
            }
        }

        // The file's own root and loop, applied once, here: a project open
        // or an undo reload sends raw PCM and keeps the saved settings.
        let applied = match (&meta, self.tracks.get(idx).map(|c| &c.slot)) {
            (Some(meta), Some(InstrumentSlot::Plugin(handle))) => {
                apply_wav_meta(&handle.controls, meta)
            }
            _ => Vec::new(),
        };
        let mut applied = applied;
        if let (Some(found), Some(InstrumentSlot::Plugin(handle))) =
            (detected, self.tracks.get(idx).map(|c| &c.slot))
        {
            let root = crate::ui::sampler_ui::apply_detected_root(&handle.controls, found);
            applied.push(format!("root {root} (detected)"));
        }
        if let Some(InstrumentSlot::Plugin(handle)) = self.tracks.get(idx).map(|c| &c.slot) {
            let beats_per_bar =
                crate::time_signature::quarters_per_bar(self.time_sig_num, self.time_sig_den);
            let from_file = set_sample_tempo(
                &handle.controls,
                meta.as_ref(),
                buffer_frames_and_rate,
                f64::from(self.tempo_bpm),
                beats_per_bar,
            );
            if let Some(bpm) = from_file {
                applied.push(format!("tempo {bpm:.1} BPM"));
            }
        }
        if !applied.is_empty() {
            let applied = applied.join(", ");
            load_warning = Some(match load_warning {
                Some(warned) => format!("{warned}; {applied}"),
                None => format!("Loaded {}: {applied}", sample_display_name(path)),
            });
        }

        // Renamed after a successful load, so a rejected drop never
        // touches the name.
        let base_name = sample_display_name(path);
        let new_name = self.unique_name_excluding(&base_name, Some(idx));
        if let Some(track) = self.tracks.get_mut(idx) {
            track.name = new_name;
        }

        self.select_track(idx);
        self.status
            .set(crate::app_state::Severity::Warn, load_warning);
        true
    }
}

/// The notes an automatic root is placed in (A3..F5): near the middle of the keyboard, a bit
/// wider than an octave so two distinct notes do not share one.
const ROOT_LOW: u8 = 57;
const ROOT_HIGH: u8 = 77;

/// `note` moved by whole octaves to the nearest position in `ROOT_LOW..=ROOT_HIGH`; a root the
/// load or Detect finds is folded, one the user sets is not.
pub(crate) fn fold_root(note: u8) -> u8 {
    let mut note = note;
    while note < ROOT_LOW {
        note += 12;
    }
    while note > ROOT_HIGH {
        note -= 12;
    }
    note
}

/// `fold_root(note)` and its name for the Status bar: "E4", or "E1 placed at E4" when moved.
pub(crate) fn placed_root(note: u8) -> (u8, String) {
    let name = |n| crate::midi_clip::note_name_in_key(n, None);
    let folded = fold_root(note);
    let text = if folded == note {
        name(note)
    } else {
        format!("{} placed at {}", name(note), name(folded))
    };
    (folded, text)
}

/// Whether `apply_wav_meta` takes a root from the file: an `smpl` chunk, or
/// an ACID root on a file that is no one-shot.
fn file_sets_root(meta: &wav_meta::WavMeta) -> bool {
    meta.smpl.is_some()
        || meta
            .acid
            .is_some_and(|acid| acid.root_note.is_some() && !acid.one_shot)
}

/// Sets the Sampler's Root Key, Fine Tune and loop points from the file's
/// own metadata; the phrases for what was set, for the Status bar. The loop
/// mode stays as it is.
fn apply_wav_meta(
    controls: &[crate::effects::EffectControl],
    meta: &wav_meta::WavMeta,
) -> Vec<String> {
    use crate::effects::find_control;
    use crate::parameters::apply_user_edit;
    let mut applied = Vec::new();
    let set = |name: &str, value: f32| {
        find_control(controls, name)
            .map(|c| apply_user_edit(c, value))
            .is_some()
    };
    if let Some(smpl) = meta.smpl {
        // The recording sits `fine_cents` above the unity note, so the
        // Sampler tunes down by that much.
        let (root, text) = placed_root(smpl.unity_note);
        if set("Root Key", f32::from(root)) {
            applied.push(format!("root {text}"));
            if smpl.fine_cents != 0.0 && set("Fine Tune", -smpl.fine_cents.clamp(0.0, 100.0)) {
                applied.push(format!("fine tune -{:.0} cents", smpl.fine_cents));
            }
        }
        if let (Some((start, end)), true) = (smpl.loop_frames, meta.frames > 0) {
            let value = |name: &str| find_control(controls, name).map(|c| c.value.get());
            let (lo, hi) = (
                value("Play Start").unwrap_or(0.0),
                value("Play End").unwrap_or(1.0),
            );
            let frames = meta.frames as f64;
            // The chunk's end is the last frame of the loop, inclusive.
            let start = ((start as f64 / frames) as f32).clamp(lo, hi);
            let end = (((end + 1) as f64 / frames).min(1.0) as f32).clamp(lo, hi);
            if start < end && set("Loop Start", start) && set("Loop End", end) {
                let off = value("Loop Mode") == Some(0.0);
                applied.push(format!(
                    "loop points loaded{}",
                    if off { " (Loop off)" } else { "" }
                ));
            }
        }
    } else if let Some(acid) = meta.acid {
        if let (Some(root), false) = (acid.root_note, acid.one_shot) {
            let (root, text) = placed_root(root);
            if set("Root Key", f32::from(root)) {
                applied.push(format!("root {text}"));
            }
        }
    }
    applied
}

/// Sets the Sampler's Sample Tempo for a fresh drop to `load_tempo`'s, and returns it when
/// it is the file's own (for the Status bar).
fn set_sample_tempo(
    controls: &[crate::effects::EffectControl],
    meta: Option<&wav_meta::WavMeta>,
    (frames, rate): (usize, u32),
    song_bpm: f64,
    beats_per_bar: f64,
) -> Option<f64> {
    use crate::effects::find_control;
    let value =
        |name: &str, default: f32| find_control(controls, name).map_or(default, |c| c.value.get());
    let play = f64::from((value("Play End", 1.0) - value("Play Start", 0.0)).clamp(0.0, 1.0));
    let region_secs = frames as f64 / f64::from(rate.max(1)) * play;
    let (bpm, from_file) = load_tempo(meta, region_secs, song_bpm, beats_per_bar);
    if let Some(control) = find_control(controls, "Sample Tempo") {
        crate::parameters::apply_user_edit(control, bpm as f32);
    }
    from_file.then_some(bpm)
}

/// The Sample Tempo a fresh load gives a sample whose play region lasts `region_secs`:
/// `sample_tempo_from_meta`'s, else the song's tempo, so Stretch does nothing until the user
/// says otherwise. The flag is true for the file's own (ACID) tempo.
fn load_tempo(
    meta: Option<&wav_meta::WavMeta>,
    region_secs: f64,
    song_bpm: f64,
    beats_per_bar: f64,
) -> (f64, bool) {
    sample_tempo_from_meta(meta, region_secs, song_bpm, beats_per_bar)
        .map_or((song_bpm, false), |(bpm, from_file)| {
            (f64::from(bpm), from_file)
        })
}

/// The tempo the WAV file at `path` states itself (its ACID chunk, not for a one-shot), which
/// the Sampler's Stretch pane reports; read once per sample, by the panel's cache.
pub(crate) fn file_tempo_of(path: &Path) -> Option<f32> {
    acid_tempo(read_wav_meta(path).ok().flatten().as_ref())
}

/// The Sample Tempo a fresh load gives a sample whose own tempo is `file_tempo` (`None`: it
/// states none) and whose play region lasts `region_secs`: the Length knob's automatic length.
pub(crate) fn automatic_tempo(
    file_tempo: Option<f32>,
    region_secs: f64,
    song_bpm: f64,
    beats_per_bar: f64,
) -> f64 {
    file_tempo
        .or_else(|| estimated_tempo(region_secs, song_bpm, beats_per_bar))
        .map_or(song_bpm, f64::from)
}

/// The ACID chunk's tempo when the file is not a one-shot.
fn acid_tempo(meta: Option<&wav_meta::WavMeta>) -> Option<f32> {
    meta.and_then(|m| m.acid)
        .filter(|acid| !acid.one_shot)
        .and_then(|acid| acid.tempo_bpm)
}

/// What `tempo_estimate` makes of a loop of `region_secs` (`None` for a long recording).
fn estimated_tempo(region_secs: f64, song_bpm: f64, beats_per_bar: f64) -> Option<f32> {
    use crate::tempo_estimate::{estimate, Estimate, TempoInput};
    match estimate(TempoInput {
        region_secs,
        beats_per_bar,
        song_bpm,
    }) {
        Some(Estimate::Loop { bpm, .. }) => Some(bpm as f32),
        Some(Estimate::LongRecording) | None => None,
    }
}

/// A sample's tempo: the ACID chunk's when it has one and the file is not a one-shot,
/// else what `tempo_estimate` makes of `region_secs` at the song's tempo and meter
/// (`None` for a long recording). The flag is true for the file's own tempo.
fn sample_tempo_from_meta(
    meta: Option<&wav_meta::WavMeta>,
    region_secs: f64,
    song_bpm: f64,
    beats_per_bar: f64,
) -> Option<(f32, bool)> {
    if let Some(bpm) = acid_tempo(meta) {
        return Some((bpm, true));
    }
    estimated_tempo(region_secs, song_bpm, beats_per_bar).map(|bpm| (bpm, false))
}

/// The tempo of the sample file at `path` over a region of `region_secs`, as
/// `sample_tempo_from_meta` (the library entry's tempo and "Detect tempo").
pub(crate) fn sample_tempo_of(
    path: &Path,
    region_secs: f64,
    song_bpm: f64,
    meter: crate::time_signature::TimeSignature,
) -> Option<f32> {
    let meta = read_wav_meta(path).ok().flatten();
    sample_tempo_from_meta(
        meta.as_ref(),
        region_secs,
        song_bpm,
        f64::from(meter.bar_beats()),
    )
    .map(|(bpm, _)| bpm)
}

/// `path`'s metadata (a WAV's, or what a FLAC kept of one), `None` for a file that is
/// neither, behind the `catch_unwind` backstop: `Err` only if the reader panicked on a
/// crafted file.
fn read_wav_meta(path: &Path) -> Result<Option<wav_meta::WavMeta>, String> {
    crate::load_safety::load_guarded(|| Ok(wav_meta::read(path).ok()))
}

/// The status message for a sample that loaded with `warnings`, if any.
fn loaded_with_warnings(path: &Path, warnings: LoadWarnings) -> Option<String> {
    warnings.into_status_message(&format!("Loaded {}", sample_display_name(path)))
}

/// Moves instance `id` to the end of `instances`, the top of the stack.
pub(crate) fn raise_to_top(instances: &mut Vec<SampleClipInstance>, id: u64) {
    if let Some(pos) = instances.iter().position(|i| i.id == id) {
        let inst = instances.remove(pos);
        instances.push(inst);
    }
}

#[cfg(test)]
mod sample_display_name_tests {
    use super::*;

    #[test]
    pub(crate) fn strips_a_freesound_style_numeric_id_prefix() {
        assert_eq!(
            sample_display_name(Path::new("265998__bootstrap193__multi-clap.wav")),
            "__bootstrap193__multi-clap"
        );
    }

    #[test]
    pub(crate) fn never_strips_a_leading_letter_even_before_a_digit() {
        // A real, meaningful leading word (here starting with a letter
        // immediately followed by a digit) must survive intact -- only a
        // leading *digit* run is a strippable "numeric id prefix".
        assert_eq!(
            sample_display_name(Path::new("c5_synth_tone.wav")),
            "c5_synth_tone"
        );
    }

    #[test]
    pub(crate) fn a_recorded_takes_device_name_prefix_survives() {
        // The exact bug report: a Recording track named "M4_1" produced
        // a take file "M4_1 take 261207 01.wav", and the old
        // alphanumeric-strip predicate ate "M4", leaving "_1 take 1
        // (2026-09-19)".
        assert_eq!(
            sample_display_name(Path::new("M4_1 take 261207 01.wav")),
            "M4_1 take 261207 01"
        );
    }

    #[test]
    pub(crate) fn falls_back_to_the_plain_stem_when_theres_no_prefix_to_strip() {
        // Every character here is strippable, so the fallback keeps a
        // sane name.
        assert_eq!(sample_display_name(Path::new("kick.wav")), "kick");
    }
}

#[cfg(test)]
pub(crate) mod sample_clip_instance_tests {
    use super::*;

    /// A minimal PCM16 mono WAV, so tests need no WAV-writing crate.
    pub(crate) fn write_test_wav(path: &std::path::Path, sample_rate: u32, frames: u32) {
        let data_size = frames * 2; // 16-bit mono: 2 bytes/frame
        let mut bytes = Vec::with_capacity(44 + data_size as usize);
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_size).to_le_bytes());
        bytes.extend_from_slice(b"WAVE");
        bytes.extend_from_slice(b"fmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes()); // PCM
        bytes.extend_from_slice(&1u16.to_le_bytes()); // mono
        bytes.extend_from_slice(&sample_rate.to_le_bytes());
        bytes.extend_from_slice(&(sample_rate * 2).to_le_bytes()); // byte rate
        bytes.extend_from_slice(&2u16.to_le_bytes()); // block align
        bytes.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_size.to_le_bytes());
        bytes.extend(std::iter::repeat_n(0u8, data_size as usize));
        std::fs::write(path, bytes).unwrap();
    }

    pub(crate) fn temp_wav(name: &str, sample_rate: u32, frames: u32) -> std::path::PathBuf {
        // One file per call: tests sharing a name run in parallel, and one removing its file
        // under another's decode made that one's clip vanish (a flaky tempo-menu test).
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "slimphonic_test_{name}_{}_{n}.wav",
            std::process::id()
        ));
        write_test_wav(&path, sample_rate, frames);
        path
    }

    #[test]
    fn an_untrimmed_sample_clip_keeps_its_true_length_at_any_tempo_and_a_pinned_one_its_beats() {
        let mut app = SlimphonicApp::for_test();
        let idx = app.add_track(InstrumentKind::Sample);
        let path = temp_wav("sample_tempo_follow", 44100, 88200); // 2 seconds
        app.create_sample_instance(idx, &path, 0.0);
        let _ = std::fs::remove_file(&path);
        let clip = app.sample_library[0].clone();
        assert!((clip.natural_length_secs - 2.0).abs() < 0.001);
        assert!((clip.natural_length_beats(1.0, 120.0) - 4.0).abs() < 0.001);
        assert!((clip.natural_length_beats(1.0, 60.0) - 2.0).abs() < 0.001);

        let inst = &mut app.tracks[idx].sample_instances[0];
        assert!(
            (inst.length_beats(
                &app.sample_library,
                &crate::tempo_map::TempoMap::flat(120.0)
            ) - 4.0)
                .abs()
                < 0.001
        );
        assert!(
            (inst.length_beats(&app.sample_library, &crate::tempo_map::TempoMap::flat(60.0)) - 2.0)
                .abs()
                < 0.001
        );
        inst.placement.length = crate::clip_placement::PlacementLength::Pinned(3.0);
        assert_eq!(
            inst.length_beats(
                &app.sample_library,
                &crate::tempo_map::TempoMap::flat(120.0)
            ),
            3.0
        );
        assert_eq!(
            inst.length_beats(&app.sample_library, &crate::tempo_map::TempoMap::flat(60.0)),
            3.0
        );
    }

    #[test]
    pub(crate) fn dropping_a_sample_on_a_sample_track_creates_a_clip_and_keeps_the_track_name() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sample);
        let original_name = app.tracks[idx].name.clone();
        let path = temp_wav("sample_track_ok", 44100, 44100); // exactly 1 second

        app.create_sample_instance(idx, &path, 2.0);

        assert_eq!(
            app.tracks[idx].kind,
            TrackKind::Sample,
            "placing a sample clip must never change the track's own kind"
        );
        assert_eq!(
            app.tracks[idx].name, original_name,
            "a sample track's name must stay generic, not get renamed to the dropped file's name"
        );
        assert_eq!(app.tracks[idx].sample_instances.len(), 1);
        let clip = &app.tracks[idx].sample_instances[0];
        assert_eq!(clip.start_beat, 2.0);
        // 1 second at the default 120 BPM is exactly 2 beats.
        let length = clip.length_beats(&app.sample_library, &app.played_map());
        assert!(
            (length - 2.0).abs() < 0.01,
            "expected ~2 beats for a 1-second sample at 120 BPM, got {length}"
        );

        std::fs::remove_file(&path).ok();
    }

    #[test]
    pub(crate) fn dropping_a_sample_on_a_recording_track_creates_a_clip_the_same_as_a_sample_track()
    {
        // The structural guarantee from `TrackKind::supports_sample_clips`:
        // a Recording track must accept a sample-clip drop exactly like a
        // plain Samples track, with no separate code path to fall out of
        // sync with it.
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Recording);
        let path = temp_wav("recording_track_ok", 44100, 44100);

        app.create_sample_instance(idx, &path, 2.0);

        assert_eq!(app.tracks[idx].kind, TrackKind::Recording);
        assert_eq!(app.tracks[idx].sample_instances.len(), 1);
        assert_eq!(app.tracks[idx].sample_instances[0].start_beat, 2.0);

        std::fs::remove_file(&path).ok();
    }

    #[test]
    pub(crate) fn dropping_a_sample_on_a_bus_or_instrument_track_never_creates_a_sample_clip() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let bus_idx = app.add_track(InstrumentKind::Bus);
        let instrument_idx = app.add_track(InstrumentKind::Sampler);
        let path = temp_wav("non_sample_track", 44100, 4410);

        app.create_sample_instance(bus_idx, &path, 0.0);
        app.create_sample_instance(instrument_idx, &path, 0.0);

        assert!(app.tracks[bus_idx].sample_instances.is_empty());
        assert!(app.tracks[instrument_idx].sample_instances.is_empty());
        assert_eq!(app.tracks[bus_idx].kind, TrackKind::Bus);
        assert_eq!(app.tracks[instrument_idx].kind, TrackKind::Instrument);

        std::fs::remove_file(&path).ok();
    }

    #[test]
    pub(crate) fn removing_a_sample_clip_leaves_others_and_the_track_untouched() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sample);
        let path = temp_wav("remove_sample", 44100, 4410);
        app.create_sample_instance(idx, &path, 0.0);
        app.create_sample_instance(idx, &path, 4.0);
        assert_eq!(app.tracks[idx].sample_instances.len(), 2);

        let doomed_id = app.tracks[idx].sample_instances[0].id;
        let survivor_id = app.tracks[idx].sample_instances[1].id;
        app.remove_sample_instance(idx, doomed_id);

        assert_eq!(app.tracks[idx].sample_instances.len(), 1);
        assert_eq!(app.tracks[idx].sample_instances[0].id, survivor_id);
        assert_eq!(app.tracks[idx].kind, TrackKind::Sample);

        std::fs::remove_file(&path).ok();
    }

    #[test]
    pub(crate) fn moving_a_sample_clip_within_its_own_track_repositions_it() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sample);
        let path = temp_wav("move_same_track", 44100, 4410);
        app.create_sample_instance(idx, &path, 0.0);
        let id = app.tracks[idx].sample_instances[0].id;

        app.move_sample_instance(idx, id, idx, 8.0, true);

        assert_eq!(
            app.tracks[idx].sample_instances.len(),
            1,
            "moving within the same track must not duplicate it"
        );
        assert_eq!(app.tracks[idx].sample_instances[0].start_beat, 8.0);

        std::fs::remove_file(&path).ok();
    }

    #[test]
    pub(crate) fn moving_a_sample_clip_to_another_track_transfers_it() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx_a = app.add_track(InstrumentKind::Sample);
        let idx_b = app.add_track(InstrumentKind::Sample);
        let path = temp_wav("move_cross_track", 44100, 4410);
        app.create_sample_instance(idx_a, &path, 0.0);
        let id = app.tracks[idx_a].sample_instances[0].id;

        app.move_sample_instance(idx_a, id, idx_b, 4.0, true);

        assert!(
            app.tracks[idx_a].sample_instances.is_empty(),
            "the source track must no longer have it"
        );
        assert_eq!(app.tracks[idx_b].sample_instances.len(), 1);
        assert_eq!(app.tracks[idx_b].sample_instances[0].id, id);
        assert_eq!(app.tracks[idx_b].sample_instances[0].start_beat, 4.0);

        std::fs::remove_file(&path).ok();
    }

    #[test]
    pub(crate) fn replacing_a_sample_clips_content_keeps_its_position_and_length_but_swaps_the_sample(
    ) {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sample);
        let path_a = temp_wav("replace_a", 44100, 4410);
        let path_b = temp_wav("replace_b", 44100, 8820);
        app.create_sample_instance(idx, &path_a, 3.0);
        let id = app.tracks[idx].sample_instances[0].id;
        let original_sample_id = app.tracks[idx].sample_instances[0].sample_id;
        // Resize it away from its natural length first, so the test can
        // confirm the replace genuinely leaves placement/size alone.
        app.tracks[idx].sample_instances[0].length =
            crate::clip_placement::PlacementLength::Pinned(1.5);
        app.tracks[idx].sample_instances[0].trim_start = 0.5;

        app.replace_sample_instance_content(idx, id, &path_b);

        let inst = &app.tracks[idx].sample_instances[0];
        assert_eq!(
            inst.id, id,
            "replacing content must not change the placement's own identity"
        );
        assert_eq!(
            inst.start_beat, 3.0,
            "position on the lane must be untouched"
        );
        assert_eq!(
            inst.length_beats(&app.sample_library, &app.played_map()),
            1.5,
            "the user's own resize must be untouched"
        );
        assert_eq!(
            inst.trim_start, 0.0,
            "trim was an offset into the old sample's content — meaningless for the new one"
        );
        assert_ne!(
            inst.sample_id, original_sample_id,
            "expected the referenced library sample to actually change"
        );
        assert_eq!(
            app.sample_library
                .iter()
                .find(|c| c.id == inst.sample_id)
                .unwrap()
                .path,
            path_b
        );

        // Reverse stays on a sample that can be reversed, not on one over a minute.
        let long = temp_wav("replace_long", 8_000, 488_000);
        app.tracks[idx].sample_instances[0].reversed = true;
        for (path, stays) in [(&path_a, true), (&long, false)] {
            app.replace_sample_instance_content(idx, id, path);
            assert_eq!(app.tracks[idx].sample_instances[0].reversed, stays);
        }

        std::fs::remove_file(&path_a).ok();
        std::fs::remove_file(&path_b).ok();
        std::fs::remove_file(&long).ok();
    }

    #[test]
    pub(crate) fn duplicating_a_sample_clip_copies_its_position_without_removing_the_original() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sample);
        let path = temp_wav("duplicate_sample", 44100, 4410);
        app.create_sample_instance(idx, &path, 2.0);
        let original = app.tracks[idx].sample_instances[0].clone();

        let mut dup = original.clone();
        dup.start_beat = 10.0; // as if the drag had already moved the copy before drop
        let new_id = new_id();
        app.finish_duplicate_clip_instance(
            &LaneOwner::Track(idx),
            new_id,
            crate::app_clips::ClipInstanceCopy::Sample(dup),
        );

        assert_eq!(
            app.tracks[idx].sample_instances.len(),
            2,
            "the original must stay in place alongside the new copy"
        );
        assert!(app.tracks[idx]
            .sample_instances
            .iter()
            .any(|i| i.id == original.id));
        let copy = app.tracks[idx]
            .sample_instances
            .iter()
            .find(|i| i.id == new_id)
            .expect("expected the duplicate at the predicted id");
        assert_eq!(copy.start_beat, 10.0);

        std::fs::remove_file(&path).ok();
    }

    fn ids(app: &SlimphonicApp, idx: usize) -> Vec<u64> {
        app.tracks[idx]
            .sample_instances
            .iter()
            .map(|i| i.id)
            .collect()
    }

    fn two_clips(name: &str) -> (SlimphonicApp, usize, std::path::PathBuf, Vec<u64>) {
        let mut app = SlimphonicApp::for_test();
        let idx = app.add_track(InstrumentKind::Sample);
        let path = temp_wav(name, 44100, 4410);
        app.create_sample_instance(idx, &path, 0.0);
        app.create_sample_instance(idx, &path, 4.0);
        let order = ids(&app, idx);
        (app, idx, path, order)
    }

    #[test]
    fn a_new_sample_clip_is_placed_on_top_with_default_fades_and_gain() {
        let (app, idx, path, order) = two_clips("stack_create");
        assert_eq!(order.len(), 2);
        assert!(order[0] < order[1], "the later placement is last, on top");
        let top = &app.tracks[idx].sample_instances[1];
        assert_eq!(top.fade_in, crate::clip_mix::ClipFade::default());
        assert_eq!(top.fade_out, crate::clip_mix::ClipFade::default());
        assert_eq!(top.gain_db, 0.0);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn moving_a_sample_clip_brings_it_to_the_top_of_the_stack() {
        let (mut app, idx, path, order) = two_clips("stack_move");
        app.move_sample_instance(idx, order[0], idx, 3.0, true);
        assert_eq!(ids(&app, idx), vec![order[1], order[0]]);
        // Across tracks it arrives last on the target.
        let other = app.add_track(InstrumentKind::Sample);
        app.create_sample_instance(other, &path, 0.0);
        let resident = app.tracks[other].sample_instances[0].id;
        app.move_sample_instance(idx, order[1], other, 0.0, true);
        assert_eq!(ids(&app, other), vec![resident, order[1]]);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn duplicating_a_sample_clip_puts_the_copy_on_top() {
        let (mut app, idx, path, order) = two_clips("stack_duplicate");
        let copy = app.tracks[idx].sample_instances[0].clone();
        let new_id = new_id();
        app.finish_duplicate_clip_instance(
            &LaneOwner::Track(idx),
            new_id,
            crate::app_clips::ClipInstanceCopy::Sample(copy),
        );
        assert_eq!(ids(&app, idx), vec![order[0], order[1], new_id]);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn trimming_a_sample_clip_does_not_reorder_the_stack() {
        use crate::clip_placement::{apply_resize, InstanceDragKind, InstanceDragState};
        let (mut app, idx, path, order) = two_clips("stack_trim");
        let grid = crate::span_edit::SnapGrid::new(2, crate::time_signature::TimeSignature::COMMON);
        let list = &mut app.tracks[idx].sample_instances;
        let state = InstanceDragState::begin(&list[0], InstanceDragKind::ResizeLeft, 1.0, None);
        apply_resize(list, &state, 0.5, grid, false);
        assert_eq!(ids(&app, idx), order);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn lighting_a_covered_clip_brings_it_to_the_top_and_darkening_silences_it_each_in_one_step() {
        let (mut app, idx, path, order) = two_clips("stack_front");
        app.tracks[idx].sample_instances[1].start_beat = 0.0;
        app.set_sample_heard(idx, order[0], true);
        assert_eq!(ids(&app, idx), vec![order[1], order[0]]);
        app.undo();
        assert_eq!(ids(&app, idx), order, "one undo restores the order");
        // Heard in full (nothing later overlaps it): no step is pushed.
        let steps = app.undo.undo_stack.len();
        app.set_sample_heard(idx, order[1], true);
        assert_eq!(app.undo.undo_stack.len(), steps);
        app.set_sample_heard(idx, order[0], false);
        assert!(!app.tracks[idx].sample_instances[0].plays);
        assert_eq!(app.undo.undo_stack.len(), steps + 1);
        app.set_sample_heard(idx, order[0], false);
        assert_eq!(
            app.undo.undo_stack.len(),
            steps + 1,
            "already silent: no step"
        );
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn each_gesture_is_one_undo_step() {
        use crate::ui::tracks::{
            fade_handles::{bend_tension, set_manual_secs, FadeEditKind, FadeSide},
            FadeEdit,
        };
        let (mut app, idx, path, order) = two_clips("fade_undo");
        let track_id = app.tracks[idx].id;
        let fresh = crate::clip_mix::ClipFade::default();
        // A click-type gesture: one step, and one undo restores it.
        app.tracks[idx].sample_instances[0].fade_in.tension = Some(0.4);
        let curved = app.tracks[idx].sample_instances[0].fade_in;
        let edit = FadeEdit {
            instance_id: order[0],
            side: FadeSide::In,
            kind: FadeEditKind::ResetCurve,
        };
        let steps = app.undo.undo_stack.len();
        app.apply_sample_fade_edit(track_id, edit);
        assert_eq!(app.undo.undo_stack.len(), steps + 1);
        assert_eq!(app.tracks[idx].sample_instances[0].fade_in, fresh);
        app.undo();
        assert_eq!(app.tracks[idx].sample_instances[0].fade_in, curved);
        // A reset that changes nothing pushes nothing.
        let steps = app.undo.undo_stack.len();
        let reset = FadeEdit {
            kind: FadeEditKind::ResetToAuto,
            ..edit
        };
        app.apply_sample_fade_edit(track_id, reset);
        assert_eq!(app.undo.undo_stack.len(), steps);
        // A drag: the checkpoint at its start, then any number of frames.
        app.push_app_undo();
        let steps = app.undo.undo_stack.len();
        for frame in 0..5 {
            let fade = &mut app.tracks[idx].sample_instances[0].fade_out;
            set_manual_secs(fade, 0.1 * frame as f32);
            bend_tension(fade, 0.0, -3.0);
        }
        assert_eq!(app.undo.undo_stack.len(), steps, "the frames push nothing");
        app.undo();
        assert_eq!(app.tracks[idx].sample_instances[0].fade_out, fresh);
        std::fs::remove_file(&path).ok();
    }

    fn gain_of(app: &SlimphonicApp, idx: usize, n: usize) -> f32 {
        app.tracks[idx].sample_instances[n].gain_db
    }

    fn shift(instance_id: u64, delta: f32) -> crate::ui::tracks::GainEdit {
        crate::ui::tracks::GainEdit {
            instance_id,
            kind: crate::ui::tracks::fade_handles::GainEditKind::Shift(delta),
        }
    }

    #[test]
    fn right_click_on_the_semicircle_resets_to_zero_db() {
        let (mut app, idx, path, order) = two_clips("gain_reset");
        let track_id = app.tracks[idx].id;
        app.tracks[idx].sample_instances[0].gain_db = -3.5;
        let reset = crate::ui::tracks::GainEdit {
            instance_id: order[0],
            kind: crate::ui::tracks::fade_handles::GainEditKind::Reset,
        };
        app.apply_sample_gain_edit(track_id, reset);
        assert_eq!(gain_of(&app, idx, 0), 0.0);
        app.undo();
        assert_eq!(gain_of(&app, idx, 0), -3.5, "one undo step");
        // At 0 dB already: nothing to reset, nothing pushed.
        app.tracks[idx].sample_instances[0].gain_db = 0.0;
        let steps = app.undo.undo_stack.len();
        app.apply_sample_gain_edit(track_id, reset);
        assert_eq!(app.undo.undo_stack.len(), steps);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn a_gain_drag_on_a_selected_clip_shifts_every_selected_sample_clip() {
        let (mut app, idx, path, order) = two_clips("gain_selection");
        let track_id = app.tracks[idx].id;
        app.tracks[idx].sample_instances[1].gain_db = 20.0;
        let sel = |instance_id| {
            crate::app_clips::SelectedClipInstance::on_track(
                track_id,
                crate::ClipKind::Sample,
                instance_id,
            )
        };
        app.clip_selection
            .replace(vec![sel(order[0]), sel(order[1])]);
        app.apply_sample_gain_edit(track_id, shift(order[0], -6.0));
        assert_eq!(gain_of(&app, idx, 0), -6.0);
        assert_eq!(
            gain_of(&app, idx, 1),
            14.0,
            "the same dB, each from its own gain"
        );
        assert_eq!(app.status.text(), Some("Gain −6.0 dB"));
        // Each clamps on its own.
        app.apply_sample_gain_edit(track_id, shift(order[0], 100.0));
        assert_eq!(gain_of(&app, idx, 0), crate::clip_mix::MAX_GAIN_DB);
        assert_eq!(gain_of(&app, idx, 1), crate::clip_mix::MAX_GAIN_DB);
        // A clip outside the selection is dragged alone.
        app.clip_selection.replace(vec![sel(order[1])]);
        app.apply_sample_gain_edit(track_id, shift(order[0], -4.0));
        assert_eq!(gain_of(&app, idx, 0), 20.0);
        assert_eq!(gain_of(&app, idx, 1), crate::clip_mix::MAX_GAIN_DB);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn a_gain_drag_is_one_undo_step() {
        let (mut app, idx, path, order) = two_clips("gain_undo");
        let track_id = app.tracks[idx].id;
        // The press pushes the checkpoint; the frames after it push nothing.
        app.push_app_undo();
        let steps = app.undo.undo_stack.len();
        for _ in 0..6 {
            app.apply_sample_gain_edit(track_id, shift(order[0], -1.5));
        }
        assert_eq!(app.undo.undo_stack.len(), steps);
        assert_eq!(gain_of(&app, idx, 0), -9.0);
        app.undo();
        assert_eq!(gain_of(&app, idx, 0), 0.0);
        std::fs::remove_file(&path).ok();
    }

    /// The drop handler needs this return value to load the cursor.
    #[test]
    pub(crate) fn create_sample_instance_returns_the_placed_clips_library_id() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sample);
        let path = temp_wav("returns_library_id", 44100, 4410);

        let first = app
            .create_sample_instance(idx, &path, 0.0)
            .expect("expected a library id back");
        // The same file dropped again reuses the library entry.
        let second = app
            .create_sample_instance(idx, &path, 4.0)
            .expect("expected a library id back");
        assert_eq!(
            first, second,
            "the same file dropped twice should resolve to the same library clip"
        );

        let instrument_idx = app.add_track(InstrumentKind::Sampler);
        assert_eq!(
            app.create_sample_instance(instrument_idx, &path, 0.0),
            None,
            "an instrument track isn't a sample track — nothing to load"
        );

        std::fs::remove_file(&path).ok();
    }

    pub(crate) fn temp_project_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "slimphonic_sample_library_{name}_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// `cleanup_unused_samples` only looked at instrument handles, so a
    /// WAV placed only on a Sample track got deleted.
    #[test]
    pub(crate) fn cleanup_unused_samples_keeps_a_wav_used_only_by_a_sample_track() {
        // `save_project` writes the real settings file unless sandboxed.
        crate::settings::with_temp_config_home(|| {
            let ctx = egui::Context::default();
            let mut app = SlimphonicApp::new(ctx, None, None);
            let idx = app.add_track(InstrumentKind::Sample);
            let path = temp_wav("cleanup_keeps_sample_track_wav", 44100, 4410);
            app.create_sample_instance(idx, &path, 0.0);

            let dir = temp_project_dir("cleanup");
            app.save.home = crate::app_state::ProjectHome::Saved(dir.clone());
            // Copies the WAV into `samples/` and repoints the library entry.
            app.save_project(crate::app_state::SaveTier::Manual)
                .expect("save should succeed");
            let library_path = app.sample_library[0].path.clone();
            assert!(
                library_path.exists(),
                "expected the sample to have been copied into the project's samples/ folder"
            );

            let removed = app.cleanup_unused_samples().unwrap();

            assert_eq!(
                removed, 0,
                "a WAV still referenced by a sample-track clip must not be deleted"
            );
            assert!(
                library_path.exists(),
                "the sample-library clip's own file must still be on disk after cleanup"
            );

            std::fs::remove_file(&path).ok();
            std::fs::remove_dir_all(&dir).ok();
        });
    }

    /// `rename_sample_file` left a `sample_library` entry dangling.
    #[test]
    pub(crate) fn renaming_a_sample_file_updates_the_sample_library_path_too() {
        crate::settings::with_temp_config_home(|| {
            let ctx = egui::Context::default();
            let mut app = SlimphonicApp::new(ctx, None, None);
            app.save.samples = crate::project::SamplesChoice::Collect;
            let idx = app.add_track(InstrumentKind::Sample);
            let path = temp_wav("rename_updates_library", 44100, 4410);
            app.create_sample_instance(idx, &path, 0.0);

            let dir = temp_project_dir("rename");
            app.save.home = crate::app_state::ProjectHome::Saved(dir.clone());
            app.save_project(crate::app_state::SaveTier::Manual)
                .expect("save should succeed");
            let old_path = app.sample_library[0].path.clone();

            app.rename_sample_file(&old_path, "renamed.wav")
                .expect("rename should succeed");

            let new_path = old_path.parent().unwrap().join("renamed.wav");
            assert_eq!(
                app.sample_library[0].path, new_path,
                "the sample-library entry must follow the file to its new name"
            );
            assert!(new_path.exists());
            assert!(!old_path.exists());

            std::fs::remove_file(&path).ok();
            std::fs::remove_dir_all(&dir).ok();
        });
    }
}

#[cfg(test)]
mod cleanup_undo_tests;
#[cfg(test)]
mod playback_tests;
#[cfg(test)]
mod rename_undo_tests;
#[cfg(test)]
mod sample_delete_tests;
#[cfg(test)]
mod slicer_settings_tests;

#[cfg(test)]
pub(crate) mod wav_meta_tests {
    use super::*;
    use eframe::egui;

    /// A mono float WAV of one second at 48 kHz with a `smpl` chunk
    /// (unity note `unity`, 25 cents sharp, a loop over frames 12000..=35999)
    /// appended by hand.
    fn wav_with_smpl(name: &str, unity: u32) -> std::path::PathBuf {
        let path =
            std::env::temp_dir().join(format!("slimphonic_test_{name}_{}.wav", std::process::id()));
        let samples: Vec<f32> = (0..48_000).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        wav_writer::write_wav_f32(&path, 1, 48_000, &samples).unwrap();
        let mut smpl = vec![0u8; 36];
        smpl[12..16].copy_from_slice(&unity.to_le_bytes());
        smpl[16..20].copy_from_slice(&((0.25f64 * 4_294_967_296.0) as u32).to_le_bytes());
        smpl[28..32].copy_from_slice(&1u32.to_le_bytes());
        let mut lp = vec![0u8; 24];
        lp[8..12].copy_from_slice(&12_000u32.to_le_bytes());
        lp[12..16].copy_from_slice(&35_999u32.to_le_bytes());
        smpl.extend(lp);
        let mut bytes = std::fs::read(&path).unwrap();
        bytes.extend_from_slice(b"smpl");
        bytes.extend_from_slice(&(smpl.len() as u32).to_le_bytes());
        bytes.extend(smpl);
        let riff_len = (bytes.len() - 8) as u32;
        bytes[4..8].copy_from_slice(&riff_len.to_le_bytes());
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn param(app: &SlimphonicApp, idx: usize, name: &str) -> f32 {
        let InstrumentSlot::Plugin(handle) = &app.tracks[idx].slot else {
            panic!("no plugin");
        };
        crate::effects::find_control(&handle.controls, name)
            .unwrap()
            .value
            .get()
    }

    #[test]
    fn a_dropped_wav_with_smpl_sets_root_fine_and_loop() {
        crate::settings::with_temp_config_home(|| {
            let mut app = SlimphonicApp::for_test();
            let idx = app.add_track(crate::InstrumentKind::Sampler);
            // A low and a high unity note are placed in A3..F5, the fine cents untouched; one
            // inside stays.
            for (unity, root) in [(36, 60.0), (96, 72.0), (64, 64.0)] {
                let wav = wav_with_smpl("smpl_drop", unity);
                app.load_wav_as_sampler(idx, &wav);
                assert_eq!(param(&app, idx, "Root Key"), root, "unity {unity}");
                assert!((param(&app, idx, "Fine Tune") + 25.0).abs() < 0.01);
                assert!((param(&app, idx, "Loop Start") - 0.25).abs() < 1e-4);
                assert!((param(&app, idx, "Loop End") - 0.75).abs() < 1e-4);
                std::fs::remove_file(&wav).ok();
            }
        });
    }

    #[test]
    fn a_root_set_by_hand_is_not_folded() {
        crate::settings::with_temp_config_home(|| {
            let mut app = SlimphonicApp::for_test();
            let idx = app.add_track(crate::InstrumentKind::Sampler);
            let InstrumentSlot::Plugin(handle) = &app.tracks[idx].slot else {
                panic!("no plugin");
            };
            let root = crate::effects::find_control(&handle.controls, "Root Key").unwrap();
            crate::parameters::apply_user_edit(root, 28.0);
            assert_eq!(param(&app, idx, "Root Key"), 28.0);
        });
    }

    #[test]
    fn fold_root_places_every_note_in_a3_to_f5_by_whole_octaves_at_the_nearest() {
        for note in 0..=127u8 {
            let folded = fold_root(note);
            assert!((57..=77).contains(&folded), "{note} -> {folded}");
            assert_eq!(
                (i32::from(folded) - i32::from(note)) % 12,
                0,
                "{note} -> {folded}"
            );
            if (57..=77).contains(&note) {
                assert_eq!(folded, note);
            }
            // No other position inside the range is nearer by octaves.
            for other in (0..=127u8).filter(|o| (i32::from(*o) - i32::from(note)) % 12 == 0) {
                if (57..=77).contains(&other) {
                    assert!(
                        (i32::from(folded) - i32::from(note)).abs()
                            <= (i32::from(other) - i32::from(note)).abs(),
                        "{note} -> {folded}, not {other}"
                    );
                }
            }
        }
        for (note, folded) in [(28, 64), (33, 57), (96, 72), (48, 60), (56, 68), (78, 66)] {
            assert_eq!(fold_root(note), folded, "{note}");
        }
    }

    #[test]
    fn the_status_line_names_what_the_file_set() {
        crate::settings::with_temp_config_home(|| {
            let mut app = SlimphonicApp::for_test();
            let idx = app.add_track(crate::InstrumentKind::Sampler);
            let wav = wav_with_smpl("smpl_status", 36);
            app.load_wav_as_sampler(idx, &wav);
            let msg = app.status.text().unwrap_or_default().to_string();
            assert!(
                msg.contains("root C2 placed at C4")
                    && msg.contains("loop points loaded (Loop off)"),
                "got: {msg:?}"
            );
            std::fs::remove_file(&wav).ok();
        });
    }

    /// A file with no root of its own gets the detected one when the detector
    /// is sure (a steady A3), and keeps the default when it is not (noise).
    #[test]
    fn a_sure_pitch_sets_the_root_on_load_and_an_unsure_one_does_not() {
        crate::settings::with_temp_config_home(|| {
            let write = |name: &str, samples: Vec<f32>| {
                let path = std::env::temp_dir()
                    .join(format!("slimphonic_test_{name}_{}.wav", std::process::id()));
                wav_writer::write_wav_f32(&path, 1, 48_000, &samples).unwrap();
                path
            };
            let a3 = write(
                "detect_a3",
                (0..48_000)
                    .map(|i| (std::f32::consts::TAU * 220.0 * i as f32 / 48_000.0).sin() * 0.5)
                    .collect(),
            );
            let mut seed = 7u32;
            let noise = write(
                "detect_noise",
                (0..48_000)
                    .map(|_| {
                        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                        (seed >> 8) as f32 / (1u32 << 23) as f32 - 1.0
                    })
                    .collect(),
            );
            let mut app = SlimphonicApp::for_test();
            let idx = app.add_track(crate::InstrumentKind::Sampler);
            let before = param(&app, idx, "Root Key");
            app.load_wav_as_sampler(idx, &noise);
            assert_eq!(
                param(&app, idx, "Root Key"),
                before,
                "noise leaves the root"
            );
            app.load_wav_as_sampler(idx, &a3);
            assert_eq!(param(&app, idx, "Root Key"), 57.0);
            let msg = app.status.text().unwrap_or_default().to_string();
            assert!(msg.contains("(detected)"), "got: {msg:?}");
            // A tone far below or above is placed in A3..F5 too, and the Status says so.
            for (name, hz, root, said) in [
                ("detect_a2", 110.0, 57.0, "root A2 placed at A3"),
                ("detect_a6", 1760.0, 69.0, "root A6 placed at A4"),
            ] {
                let tone = write(
                    name,
                    (0..48_000)
                        .map(|i| (std::f32::consts::TAU * hz * i as f32 / 48_000.0).sin() * 0.5)
                        .collect(),
                );
                app.load_wav_as_sampler(idx, &noise);
                app.load_wav_as_sampler(idx, &tone);
                assert_eq!(param(&app, idx, "Root Key"), root, "{name}");
                let msg = app.status.text().unwrap_or_default().to_string();
                assert!(msg.contains(said), "got: {msg:?}");
                std::fs::remove_file(&tone).ok();
            }
            std::fs::remove_file(&a3).ok();
            std::fs::remove_file(&noise).ok();
        });
    }

    /// A mono float WAV of `secs` at 48 kHz, plus an `acid` chunk when
    /// `acid_tempo` is given.
    pub(crate) fn wav_with_acid(
        name: &str,
        secs: f32,
        acid_tempo: Option<f32>,
    ) -> std::path::PathBuf {
        let path =
            std::env::temp_dir().join(format!("slimphonic_test_{name}_{}.wav", std::process::id()));
        let samples: Vec<f32> = (0..(48_000.0 * secs) as usize)
            .map(|i| (i as f32 * 0.05).sin() * 0.5)
            .collect();
        wav_writer::write_wav_f32(&path, 1, 48_000, &samples).unwrap();
        if let Some(tempo) = acid_tempo {
            // Flags 0: a loop, no root note. Beats, meter, tempo.
            let mut acid = vec![0u8; 24];
            acid[12..16].copy_from_slice(&8u32.to_le_bytes());
            acid[16..18].copy_from_slice(&4u16.to_le_bytes());
            acid[18..20].copy_from_slice(&4u16.to_le_bytes());
            acid[20..24].copy_from_slice(&tempo.to_le_bytes());
            let mut bytes = std::fs::read(&path).unwrap();
            bytes.extend_from_slice(b"acid");
            bytes.extend_from_slice(&(acid.len() as u32).to_le_bytes());
            bytes.extend(acid);
            let riff_len = (bytes.len() - 8) as u32;
            bytes[4..8].copy_from_slice(&riff_len.to_le_bytes());
            std::fs::write(&path, bytes).unwrap();
        }
        path
    }

    #[test]
    fn a_dropped_acid_loop_sets_sample_tempo() {
        crate::settings::with_temp_config_home(|| {
            let mut app = SlimphonicApp::for_test();
            let idx = app.add_track(crate::InstrumentKind::Sampler);
            // Two seconds would estimate 120 BPM; the chunk says 100.
            let wav = wav_with_acid("acid_tempo", 2.0, Some(100.0));
            app.load_wav_as_sampler(idx, &wav);
            assert!((param(&app, idx, "Sample Tempo") - 100.0).abs() < 0.01);
            let msg = app.status.text().unwrap_or_default().to_string();
            assert!(msg.contains("tempo 100.0 BPM"), "got: {msg:?}");
            std::fs::remove_file(&wav).ok();
        });
    }

    #[test]
    fn a_dropped_plain_loop_gets_the_estimated_tempo() {
        crate::settings::with_temp_config_home(|| {
            let mut app = SlimphonicApp::for_test();
            let idx = app.add_track(crate::InstrumentKind::Sampler);
            app.tempo_bpm = 120.0;
            // Two bars of 4/4 in 2.4 s is 200 BPM, one bar 100: the song's
            // 120 is nearest to 100.
            let wav = wav_with_acid("plain_loop", 2.4, None);
            app.load_wav_as_sampler(idx, &wav);
            assert!((param(&app, idx, "Sample Tempo") - 100.0).abs() < 0.01);
            let msg = app.status.text().unwrap_or_default().to_string();
            assert!(
                !msg.contains("tempo"),
                "an estimate is not announced: {msg:?}"
            );
            std::fs::remove_file(&wav).ok();
        });
    }

    #[test]
    fn an_acid_sample_gets_its_tempo_at_import() {
        let mut app = SlimphonicApp::for_test();
        let idx = app.add_track(crate::InstrumentKind::Sample);
        // Two seconds would estimate 120 BPM; the chunk says 100.
        let wav = wav_with_acid("acid_import", 2.0, Some(100.0));
        app.create_sample_instance(idx, &wav, 0.0);
        assert_eq!(app.sample_library[0].tempo_bpm, Some(100.0));
        std::fs::remove_file(&wav).ok();
    }

    #[test]
    fn a_wav_whose_format_chunk_is_over_the_cap_reads_no_tempo_and_does_not_panic() {
        // A 1 s file whose `fmt ` chunk is padded past the metadata cap: it used to index
        // an empty buffer.
        let wav = wav_with_acid("crafted_fmt", 1.0, Some(100.0));
        let bytes = std::fs::read(&wav).unwrap();
        let fmt_len = u32::from_le_bytes(bytes[16..20].try_into().unwrap()) as usize;
        let pad = (1 << 20) + 16;
        let mut crafted = bytes[..12].to_vec();
        crafted.extend_from_slice(b"fmt ");
        crafted.extend_from_slice(&((fmt_len + pad) as u32).to_le_bytes());
        crafted.extend_from_slice(&bytes[20..20 + fmt_len]);
        crafted.extend(std::iter::repeat_n(0u8, pad));
        crafted.extend_from_slice(&bytes[20 + fmt_len..]);
        let riff_len = (crafted.len() - 8) as u32;
        crafted[4..8].copy_from_slice(&riff_len.to_le_bytes());
        std::fs::write(&wav, crafted).unwrap();
        let meter = crate::time_signature::TimeSignature::default();
        let tempo = sample_tempo_of(&wav, 2.0, 120.0, meter);
        std::fs::remove_file(&wav).ok();
        // The ACID chunk still reads; the format chunk is reported, not indexed.
        assert_eq!(tempo, Some(100.0));
    }

    /// The tempo a fresh load gives a file, which the Sampler's Length knob puts back: the
    /// ACID tempo first, else the estimate over the region, else the song's tempo.
    #[test]
    fn the_load_tempo_is_the_acid_tempo_then_the_estimate_then_the_songs() {
        let acid = wav_with_acid("load_tempo_acid", 2.4, Some(90.0));
        let plain = wav_with_acid("load_tempo_plain", 2.4, None);
        let of = |path: Option<&Path>, secs| {
            automatic_tempo(path.and_then(file_tempo_of), secs, 120.0, 4.0)
        };
        let found = [
            of(Some(&acid), 2.4),
            of(Some(&plain), 2.4),
            of(None, 2.4),
            of(Some(&plain), 600.0),
        ];
        std::fs::remove_file(&acid).ok();
        std::fs::remove_file(&plain).ok();
        assert_eq!(found[0], 90.0, "the file's own tempo, not the estimate");
        assert!((found[1] - 100.0).abs() < 0.01, "{}", found[1]);
        assert!((found[2] - 100.0).abs() < 0.01, "no file: the estimate");
        assert_eq!(found[3], 120.0, "a long recording: the song's tempo");
    }

    #[test]
    fn a_long_recording_has_no_tempo() {
        let mut app = SlimphonicApp::for_test();
        // One beat per bar: no loop of 17 s is 60 BPM or more.
        app.time_sig_num = 1;
        let idx = app.add_track(crate::InstrumentKind::Sample);
        let wav = wav_with_acid("long_import", 17.0, None);
        app.create_sample_instance(idx, &wav, 0.0);
        assert_eq!(app.sample_library[0].tempo_bpm, None);
        std::fs::remove_file(&wav).ok();
    }

    /// Two ToTempo placements of one 100 BPM sample at song tempo 120.
    fn app_with_two_stretched_clips(name: &str) -> (SlimphonicApp, std::path::PathBuf) {
        let mut app = SlimphonicApp::for_test();
        app.tempo_bpm = 120.0;
        let idx = app.add_track(crate::InstrumentKind::Sample);
        let wav = wav_with_acid(name, 2.0, Some(100.0));
        app.create_sample_instance(idx, &wav, 0.0);
        app.create_sample_instance(idx, &wav, 8.0);
        (app, wav)
    }

    fn ratios(app: &SlimphonicApp) -> Vec<f64> {
        let lib_tempo = app.sample_library[0].tempo_bpm;
        let track = app.tracks.iter().find(|t| !t.sample_instances.is_empty());
        let instances = &track.unwrap().sample_instances;
        instances
            .iter()
            .map(|i| i.stretch.ratio(lib_tempo, app.tempo_bpm))
            .collect()
    }

    #[test]
    fn stretch_to_song_tempo_toggles_and_is_one_undo_step() {
        let (mut app, wav) = app_with_two_stretched_clips("stretch_toggle");
        let (track, id) = (0, app.tracks[0].sample_instances[0].id);
        let before = app.undo.undo_stack.len();
        app.toggle_stretch_to_tempo(track, id);
        assert_eq!(app.undo.undo_stack.len(), before + 1);
        assert!((ratios(&app)[0] - 100.0 / 120.0).abs() < 1e-5);
        assert_eq!(ratios(&app)[1], 1.0, "only the picked clip");
        app.toggle_stretch_to_tempo(track, id);
        assert_eq!(ratios(&app)[0], 1.0, "a second pick turns it off");
        let edits = app.tracks[0].sample_instances[0].edits;
        assert_eq!(edits, Default::default(), "Keep length is off again");
        app.undo();
        assert!((ratios(&app)[0] - 100.0 / 120.0).abs() < 1e-5);
        app.undo();
        assert_eq!(ratios(&app)[0], 1.0);
        std::fs::remove_file(&wav).ok();
    }

    #[test]
    fn a_freshly_placed_clip_tuned_an_octave_up_is_half_as_long() {
        let (mut app, wav) = app_with_two_stretched_clips("tape_default");
        let clip = app.tracks[0].sample_instances[0].clone();
        let beats = |app: &SlimphonicApp| {
            app.tracks[0].sample_instances[0].length_beats(&app.sample_library, &app.played_map())
        };
        let (before, mut edits) = (beats(&app), clip.edits);
        edits.tune_cents = 1200;
        app.set_sample_sound(0, clip.id, edits, None, GestureEdge::Instant);
        assert!((beats(&app) - before / 2.0).abs() < 1e-3);
        std::fs::remove_file(&wav).ok();
    }

    #[test]
    fn a_tune_stops_at_its_range_and_as_on_tape_at_the_stretch_range() {
        use crate::clip_mix::{ClipEdits, ClipStretch};
        let (mut app, wav) = app_with_two_stretched_clips("tune_limits");
        let id = app.tracks[0].sample_instances[0].id;
        let edits = |tune_cents, keep_length| ClipEdits {
            tune_cents,
            keep_length,
            ..ClipEdits::PLAIN
        };
        for (stretch, asked, got) in [
            (ClipStretch::Off, edits(9999, true), edits(2500, true)),
            (ClipStretch::Off, edits(-9999, false), edits(-2500, false)),
            (ClipStretch::Ratio(8.0), edits(-900, false), edits(0, false)),
            (
                ClipStretch::Ratio(0.25),
                edits(2400, false),
                edits(1200, false),
            ),
            (ClipStretch::ToTempo, edits(700, false), edits(700, true)),
        ] {
            app.tracks[0].sample_instances[0].stretch = stretch;
            app.set_sample_sound(0, id, asked, None, GestureEdge::Instant);
            let clip = &app.tracks[0].sample_instances[0];
            assert_eq!(clip.edits, got, "{stretch:?} {asked:?}");
        }
        // The menu's "Stretch to song tempo" on a clip tuned as on tape.
        app.toggle_stretch_to_tempo(0, id);
        let clip = &mut app.tracks[0].sample_instances[0];
        clip.placement.trim_start = 0.5;
        clip.placement.length = crate::clip_placement::PlacementLength::Pinned(2.0);
        let placement = clip.placement;
        app.set_sample_sound(0, id, edits(1200, false), None, GestureEdge::Instant);
        let steps = app.undo.undo_stack.len();
        app.toggle_stretch_to_tempo(0, id);
        assert_eq!(app.undo.undo_stack.len(), steps + 1, "one undo step");
        let clip = &app.tracks[0].sample_instances[0];
        assert_eq!(clip.edits, edits(1200, true));
        assert!(clip.placement == placement, "its untuned trim and length");
        std::fs::remove_file(&wav).ok();
    }

    /// Restretching after a tempo change keeps each clip's length in beats: an unstretched
    /// clip and a stretched one get the ratio times old over new; one following the song
    /// tempo already is left alone and not counted.
    #[test]
    fn restretching_after_a_tempo_change_keeps_every_clips_beats() {
        let (mut app, wav) = app_with_two_stretched_clips("restretch_tempo");
        app.create_sample_instance(0, &wav, 16.0);
        app.tracks[0].sample_instances[1].stretch = crate::clip_mix::ClipStretch::Ratio(1.5);
        app.tracks[0].sample_instances[2].stretch = crate::clip_mix::ClipStretch::ToTempo;
        let beats = |app: &SlimphonicApp| -> Vec<f32> {
            app.tracks[0]
                .sample_instances
                .iter()
                .map(|i| i.length_beats(&app.sample_library, &app.played_map()))
                .collect()
        };
        let before = beats(&app);
        assert_eq!(app.clips_a_tempo_change_moves(), 2);
        app.tempo_bpm = 90.0;
        assert_eq!(app.restretch_sample_clips(120.0, 90.0), 2);
        for (was, now) in before.iter().zip(beats(&app)) {
            assert!((was - now).abs() < 1e-3, "{was} -> {now}");
        }
        assert!((ratios(&app)[0] - 120.0 / 90.0).abs() < 1e-4);
        assert!((ratios(&app)[1] - 1.5 * 120.0 / 90.0).abs() < 1e-4);
        // Tuned down as on tape, a clip is stretched no further than its played length can go.
        let clip = &mut app.tracks[0].sample_instances[0];
        (clip.edits.tune_cents, clip.edits.keep_length) = (-2500, false);
        let most = 8.0 / clip.edits.tape_factor();
        app.restretch_sample_clips(90.0, 45.0);
        assert!((ratios(&app)[0] - most).abs() < 1e-4);
        std::fs::remove_file(&wav).ok();
    }

    /// The dialog after a tempo edit: Restretch restretches, inside the tempo's undo step.
    #[test]
    fn the_tempo_dialogs_restretch_answer_restretches_in_the_tempo_step() {
        let (mut app, wav) = app_with_two_stretched_clips("restretch_dialog");
        let ctx = crate::fonts::context();
        let before = app.song_settings();
        app.tempo_bpm = 90.0;
        app.push_song_step(crate::edit_history::GestureEdge::Instant, before);
        let depth = app.undo.undo_stack.len();
        app.pending_tempo_restretch = Some((120.0, 90.0));
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 700.0));
        let frame = |app: &mut SlimphonicApp, events: Vec<egui::Event>| {
            crate::headless_frame::run_frame(
                &ctx,
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let ctx = &ui.ctx().clone();
                    app.draw_tempo_restretch_dialog(ctx)
                },
            )
        };
        // A new window sizes itself on its first frame and shows on the second.
        frame(&mut app, Vec::new());
        let shapes = frame(&mut app, Vec::new()).shapes;
        let button = crate::ui::panel_probe::find_text(&shapes, "Restretch")
            .unwrap()
            .center();
        frame(&mut app, vec![egui::Event::PointerMoved(button)]);
        let press = |pressed| egui::Event::PointerButton {
            pos: button,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&mut app, vec![press(true)]);
        frame(&mut app, vec![press(false)]);
        assert_eq!(app.pending_tempo_restretch, None);
        assert!((ratios(&app)[0] - 120.0 / 90.0).abs() < 1e-4);
        assert_eq!(app.undo.undo_stack.len(), depth, "no step of its own");
        app.undo();
        assert_eq!(
            (app.tempo_bpm, ratios(&app)[0]),
            (120.0, 1.0),
            "one undo, both back"
        );
        std::fs::remove_file(&wav).ok();
    }

    #[test]
    fn halving_the_tempo_moves_every_to_tempo_placement() {
        let (mut app, wav) = app_with_two_stretched_clips("stretch_halve");
        for inst in &mut app.tracks[0].sample_instances {
            inst.stretch = crate::clip_mix::ClipStretch::ToTempo;
        }
        let sample_id = app.sample_library[0].id;
        let before = app.undo.undo_stack.len();
        app.scale_sample_tempo(sample_id, 0.5);
        assert_eq!(app.undo.undo_stack.len(), before + 1, "one undo step");
        assert_eq!(app.sample_library[0].tempo_bpm, Some(50.0));
        for ratio in ratios(&app) {
            assert!((ratio - 50.0 / 120.0).abs() < 1e-5);
        }
        app.undo();
        assert_eq!(app.sample_library[0].tempo_bpm, Some(100.0));
        std::fs::remove_file(&wav).ok();
    }

    #[test]
    fn an_undo_restores_the_params_a_drop_set() {
        crate::settings::with_temp_config_home(|| {
            let mut app = SlimphonicApp::for_test();
            let idx = app.add_track(crate::InstrumentKind::Sampler);
            let before = param(&app, idx, "Root Key");
            let wav = wav_with_smpl("smpl_undo", 28);
            app.load_wav_as_sampler(idx, &wav);
            assert_eq!(param(&app, idx, "Root Key"), 64.0);
            app.undo();
            assert_eq!(param(&app, idx, "Root Key"), before);
            std::fs::remove_file(&wav).ok();
        });
    }
}
