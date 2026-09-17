//! `SlimphonyApp`'s sample clip/instance lifecycle: the library/instance
//! split for Sample-track clips (`SampleLibraryClip`/`SampleClipInstance`),
//! plus the Sampler/Recorder loading paths that create or reload one.
//! Split out of `main.rs` (`plans/S.MainRsRefactor.md`) -- purely a file
//! move, no behavior changed.

use crate::lock::LockIgnorePoison;
use std::path::Path;

use crate::app_midi::make_unique_name;
use crate::{
    audio, snap_beat, ClipRef, InstrumentKind, InstrumentSlot, RecorderPanelAction,
    SampleClipInstance, SampleLibraryClip, SlimphonyApp, TrackKind,
};

/// Derives a track name from a dropped sample's file name: strips a
/// leading run of alphanumeric characters, spaces, dots, and dashes —
/// the numeric-id-and-punctuation prefix many sample packs (Freesound's
/// own `<id>__<user>__<description>.<ext>` convention included) put in
/// front of the part that actually describes the sound — then drops the
/// extension. Falls back to the plain file stem if that strip would
/// otherwise leave nothing (a name with no such prefix to strip, e.g.
/// "kick.wav").
pub(crate) fn sample_display_name(path: &Path) -> String {
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let stripped = file_name.trim_start_matches(|c: char| {
        c.is_alphanumeric() || c.is_whitespace() || c == '.' || c == '-'
    });
    let stem = Path::new(stripped)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    if stem.trim().is_empty() {
        path.file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or(file_name)
    } else {
        stem
    }
}

impl SlimphonyApp {
    /// Same idea as `dragged_midi_name`, for a `DragPayload::
    /// SampleInstance` — "sample clip" if it's somehow already gone.
    pub(crate) fn dragged_sample_name(&self, source_track_idx: usize, instance_id: u64) -> String {
        let sample_id = self
            .tracks
            .get(source_track_idx)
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

    /// Places a sample dropped on a `TrackKind::Sample` track's lane at
    /// `start_beat` (already snapped by the caller), sized to the
    /// sample's own real playback duration at the current tempo — see
    /// `SampleClipInstance`'s own doc comment for why this doesn't go
    /// through the MIDI-clip-style shared-library/instance split. A no-op
    /// (with a status message) if the track isn't actually a Sample
    /// track, or if the file fails to decode — mirrors `load_wav_as_
    /// sampler`'s own refusal for the same "dropping content must never
    /// change what kind of track this is" reason.
    /// Returns the placed instance's library `sample_id` on success —
    /// used by the drop handler in `ui/tracks.rs` to "load the cursor"
    /// with whatever was just dropped (see `loaded_clip`).
    pub(crate) fn create_sample_instance(
        &mut self,
        track_idx: usize,
        path: &std::path::Path,
        start_beat: f32,
    ) -> Option<u64> {
        let track = self.tracks.get(track_idx)?;
        if track.kind != TrackKind::Sample {
            self.status_message = Some(format!("{} isn't a sample track — drop a sample on a sample track's lane, or an instrument track's Sampler.", track.name));
            return None;
        }
        self.push_app_undo();
        let sample_id = match self.find_or_create_sample_clip(path) {
            Ok(id) => id,
            Err(e) => {
                self.status_message = Some(e);
                self.app_undo_stack.pop(); // nothing actually changed
                return None;
            }
        };
        let length_beats = self
            .sample_library
            .iter()
            .find(|c| c.id == sample_id)
            .map(|c| c.natural_length_beats)
            .unwrap_or(0.01);

        let start_beat = start_beat.max(0.0);
        let id = self.next_sample_instance_id;
        self.next_sample_instance_id += 1;
        if let Some(track) = self.tracks.get_mut(track_idx) {
            track.sample_instances.push(SampleClipInstance {
                id,
                sample_id,
                start_beat,
                trim_start: 0.0,
                length_beats,
            });
        }
        Some(sample_id)
    }

    /// Decodes `sample_id`'s file and feeds it into `track_idx`'s (a
    /// `TrackKind::Sample` track) hidden Sampler, recording it in
    /// `loaded_sample_id` on success — the one place that actually does
    /// this (disk-decoding) work, shared by the playhead-driven auto-
    /// preload (`update`'s own per-frame track loop, which only collects
    /// *which* tracks need this rather than doing it inline, to avoid
    /// holding `self.tracks` borrowed two ways at once) and by forcing a
    /// specific clip's sample to be current when its editor is about to
    /// open (`set_sample_editor_target`). A no-op if `sample_id` is
    /// already loaded. Returns whether it ends up loaded, either just
    /// now or already.
    pub(crate) fn reload_sample_track_instrument(
        &mut self,
        track_idx: usize,
        sample_id: u64,
    ) -> bool {
        if self.tracks.get(track_idx).map(|t| t.loaded_sample_id) == Some(Some(sample_id)) {
            return true;
        }
        let Some(lib_clip) = self.sample_library.iter().find(|c| c.id == sample_id) else {
            return false;
        };
        let path = lib_clip.path.clone();
        let sample_rate = self.audio.as_ref().map(|a| a.sample_rate).unwrap_or(44100);
        match audio::load_audio_file_resampled(&path, sample_rate) {
            Ok(buffer) => {
                let Some(track) = self.tracks.get_mut(track_idx) else {
                    return false;
                };
                if track.track.instrument_load_sample(buffer) {
                    track.loaded_sample_id = Some(sample_id);
                    // Same bookkeeping `load_wav_as_sampler` does for an
                    // Instrument track's own drop — without this, the
                    // hidden Sampler has real audio loaded (playback
                    // works), but its own dedicated editor panel
                    // (`ui/sampler_ui.rs`), which reads `sample_path` to
                    // know whether/what to show, would still say "No
                    // sample loaded" and draw an empty waveform.
                    if let InstrumentSlot::Clap(handle) = &track.slot {
                        *handle.sample_path.lock_ignore_poison() = Some(path);
                    }
                    true
                } else {
                    false
                }
            }
            Err(e) => {
                self.status_message = Some(format!("Failed to load {}: {e}", path.display()));
                false
            }
        }
    }

    /// Forces `sample_id` to be what's loaded in `track_idx`'s hidden
    /// Sampler, overriding whatever the playhead-driven auto-preload
    /// would otherwise have chosen — used right before opening a Sample
    /// track's editor by clicking a specific placed clip (`ui/tracks.
    /// rs`), so the editor that opens actually shows/plays the clip the
    /// user just clicked rather than whatever happens to be under the
    /// playhead. The per-frame auto-preload itself then leaves this
    /// alone for as long as the editor stays open — see its own comment
    /// in `update`.
    pub(crate) fn set_sample_editor_target(&mut self, track_idx: usize, sample_id: u64) {
        self.reload_sample_track_instrument(track_idx, sample_id);
    }

    /// Applies one `RecorderPanelAction` gathered this frame from a
    /// Recorder effect's editor panel — see that enum's own doc comment
    /// for why this is deferred rather than handed `&mut self` directly.
    pub(crate) fn apply_recorder_panel_action(&mut self, action: RecorderPanelAction) {
        match action {
            RecorderPanelAction::AddToLibrary(path) => match self.find_or_create_sample_clip(&path)
            {
                Ok(_) => {
                    self.status_message = Some(format!(
                        "Added {} to the sample library",
                        sample_display_name(&path)
                    ))
                }
                Err(e) => self.status_message = Some(e),
            },
            RecorderPanelAction::LoadIntoCursor(path) => {
                match self.find_or_create_sample_clip(&path) {
                    Ok(sample_id) => {
                        self.loaded_clip = Some(ClipRef::Sample(sample_id));
                        self.status_message = Some(format!(
                            "Loaded {} — click a Sample track's lane to place it",
                            sample_display_name(&path)
                        ));
                    }
                    Err(e) => self.status_message = Some(e),
                }
            }
            RecorderPanelAction::SliceToLibrary(paths) => {
                let total = paths.len();
                let mut added = 0;
                let mut last_err = None;
                for path in paths {
                    match self.find_or_create_sample_clip(&path) {
                        Ok(_) => added += 1,
                        Err(e) => last_err = Some(e),
                    }
                }
                self.status_message = Some(match last_err {
                    Some(e) if added == 0 => e,
                    Some(e) => format!("Added {added}/{total} slices to the sample library ({e})"),
                    None => format!("Added {added} slice(s) to the sample library"),
                });
            }
            RecorderPanelAction::ShowError(e) => {
                self.status_message = Some(e);
            }
        }
    }

    /// Finds an existing library entry for `path` by canonicalized path
    /// (so the same file dropped again reuses the same entry — and its
    /// name, however it's been renamed since — rather than creating an
    /// unrelated duplicate), or decodes it fresh and adds a new one, deduped
    /// against existing library names the same way a MIDI clip import is
    /// (see `make_unique_name`). Returns its id, or `Err` with a status-
    /// message-ready reason if the file can't be decoded.
    pub(crate) fn find_or_create_sample_clip(
        &mut self,
        path: &std::path::Path,
    ) -> Result<u64, String> {
        let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        if let Some(existing) = self
            .sample_library
            .iter()
            .find(|c| c.path.canonicalize().unwrap_or_else(|_| c.path.clone()) == canonical)
        {
            return Ok(existing.id);
        }
        let sample_rate = self.audio.as_ref().map(|a| a.sample_rate).unwrap_or(44100);
        let buffer = audio::load_audio_file_resampled(path, sample_rate)
            .map_err(|e| format!("Failed to load {}: {e}", path.display()))?;
        let duration_secs = buffer.frames as f32 / sample_rate as f32;
        let natural_length_beats = (duration_secs * self.tempo_bpm / 60.0).max(0.01);
        let desired = sample_display_name(path);
        let name = make_unique_name(&desired, |n| {
            self.sample_library.iter().any(|c| c.name == n)
        })
        .unwrap_or(desired);
        let id = self.next_sample_clip_id;
        self.next_sample_clip_id += 1;
        let waveform_peaks = audio::compute_waveform_peaks(&buffer, audio::WAVEFORM_PEAK_POINTS);
        self.sample_library.push(SampleLibraryClip {
            id,
            name,
            path: path.to_path_buf(),
            natural_length_beats,
            waveform_peaks,
        });
        Ok(id)
    }

    /// The actual sample-clip rename logic, without pushing an app-undo
    /// entry — see `rename_sample_clip` (one undo-able action) vs.
    /// `live_rename_sample_clip` (no undo entry, per-keystroke), same
    /// split as `set_midi_clip_name`/`rename_midi_clip`/`live_rename_
    /// midi_clip`. Empty/whitespace-only input falls back to the clip's
    /// own current name (a no-op) rather than failing.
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

    /// Renames a library sample as one undo-able action — used by the
    /// shift-click-on-lane popup (`ui/tracks.rs`'s `draw_clip_rename_
    /// popup`); see `rename_midi_clip`'s own doc comment for the shape
    /// this mirrors.
    pub(crate) fn rename_sample_clip(&mut self, sample_id: u64, desired: &str) -> Result<(), ()> {
        self.push_app_undo();
        let result = self.set_sample_clip_name(sample_id, desired);
        if result.is_err() {
            self.app_undo_stack.pop();
        }
        result
    }

    /// Live-commits a sample clip's name on every edit, without an
    /// app-undo entry — see `live_rename_midi_clip`'s own doc comment.
    #[allow(dead_code)] // `live_rename_midi_clip`'s own call site is the piano roll toolbar's name field — samples have no equivalent per-keystroke-editable field anywhere (yet); the shift-click-on-lane popup commits once via `rename_sample_clip` instead, same as every other in-place rename here. Kept for whenever a sample editor/toolbar UI needs the same per-keystroke behavior MIDI's already has.
    pub(crate) fn live_rename_sample_clip(&mut self, sample_id: u64, desired: &str) {
        let _ = self.set_sample_clip_name(sample_id, desired);
    }

    /// Swaps a placed sample clip's own referenced content, without
    /// touching its position or size on the lane — used when a sample
    /// from the Browser is dropped directly onto an already-placed clip
    /// instead of empty lane space (which instead creates a new one via
    /// `create_sample_instance`). `trim_start` resets to 0 (whatever
    /// offset it held was into the *old* sample's content, meaningless
    /// for the new one); `length_beats` is left exactly as the user sized
    /// it, which may now run past the new sample's own natural length —
    /// harmless, same "stays silent past the content" behavior any
    /// stretched sample clip already has.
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
                self.status_message = Some(e);
                self.app_undo_stack.pop(); // nothing actually changed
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
            }
        }
    }

    /// Right-click removal of one placed sample clip — same gesture as
    /// `remove_midi_instance`.
    pub(crate) fn remove_sample_instance(&mut self, track_idx: usize, instance_id: u64) {
        self.push_app_undo();
        if let Some(track) = self.tracks.get_mut(track_idx) {
            track.sample_instances.retain(|c| c.id != instance_id);
        }
    }

    /// Repositions a sample clip (snapped to the grid unless `snap` is
    /// `false` — Alt held down, see `ui/tracks.rs`'s own drag handling),
    /// moving it to a different track's `sample_instances` list if
    /// dropped there — same shape as `move_midi_instance`.
    pub(crate) fn move_sample_instance(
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
                    .sample_instances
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
            .sample_instances
            .iter()
            .position(|c| c.id == instance_id)
        else {
            return;
        };
        let mut inst = source.sample_instances.remove(pos);
        inst.start_beat = new_start_beat;
        if let Some(target) = self.tracks.get_mut(target_idx) {
            target.sample_instances.push(inst);
        } else if let Some(source) = self.tracks.get_mut(source_idx) {
            // Target vanished somehow (shouldn't happen) — put it back
            // rather than silently discarding it.
            source.sample_instances.push(inst);
        }
    }

    /// Finishes a Ctrl+drag duplicate of a sample clip, started in
    /// `tracks.rs`'s row loop — same shape as
    /// `finish_duplicate_midi_instance`.
    pub(crate) fn finish_duplicate_sample_instance(
        &mut self,
        track_idx: usize,
        new_id: u64,
        mut dup: SampleClipInstance,
    ) {
        self.push_app_undo();
        dup.id = new_id;
        self.next_sample_instance_id = self.next_sample_instance_id.max(new_id + 1);
        if let Some(track) = self.tracks.get_mut(track_idx) {
            track.sample_instances.push(dup);
        }
    }

    /// Drops a WAV file onto a track: feeds it into whatever's
    /// currently loaded there via `clap.state` if it accepts one (the
    /// bundled Sampler does) — or, if the track is empty, loads a fresh
    /// bundled Sampler first and feeds it into that. A track that
    /// already has some *other* instrument loaded (TriadicSynth, a
    /// third-party synth, ...) is left alone: this used to silently swap
    /// such an instrument out for a Sampler whenever it didn't accept a
    /// sample, which is exactly backwards — dropping a WAV on a synth
    /// track should tell you it can't take a sample, not quietly
    /// replace the synth you deliberately chose.
    ///
    /// Only ever acts on an `Instrument`-kind track: a Bus or Sample
    /// track has an empty `slot` too, but "empty" there means
    /// deliberately instrument-less, not "not configured yet" — treating
    /// it the same as a fresh instrument track used to silently load a
    /// Sampler onto it, turning a Sample track into an instrument track
    /// just by dropping a sample on it. Dropping content onto a track
    /// must never change what kind of track it is.
    /// The Samples tab's own "select it, hear it" behavior: decodes and
    /// plays `path` once from the start through the standalone preview
    /// voice (`audio::PreviewPlayer`, via `AudioEngine::preview_play`),
    /// completely independent of any track. A decode failure just
    /// surfaces as a status message — nothing about the current
    /// selection changes.
    pub(crate) fn preview_sample(&mut self, path: &std::path::Path) {
        let Some(audio) = &self.audio else { return };
        match audio::load_audio_file_resampled(path, audio.sample_rate) {
            Ok(buffer) => audio.preview_play(buffer),
            Err(e) => {
                self.status_message = Some(format!("Failed to preview {}: {e}", path.display()))
            }
        }
    }

    /// Double-click or Enter on a Samples-tab row: creates a brand new
    /// Instrument track with the bundled Sampler loaded and this sample
    /// in it — distinct from a plain click/arrow-key selection, which
    /// only previews the sample without touching any track at all.
    pub(crate) fn add_instrument_track_with_sample(&mut self, path: &std::path::Path) {
        let idx = self.add_track(InstrumentKind::Sampler);
        self.load_wav_as_sampler(idx, path);
    }

    pub(crate) fn load_wav_as_sampler(&mut self, idx: usize, path: &std::path::Path) {
        let Some(track) = self.tracks.get(idx) else {
            return;
        };
        if track.kind != TrackKind::Instrument {
            self.status_message = Some(match track.kind {
                TrackKind::Bus => format!("{} is a bus — it has no instrument to load a sample into.", track.name),
                TrackKind::Sample => format!("Sample clips on {} aren't supported yet — drop on an instrument track's Sampler, or the + slot, for now.", track.name),
                TrackKind::Automation => format!("{} is an automation track — it has no instrument to load a sample into.", track.name),
                TrackKind::Instrument => unreachable!("excluded by the `!= TrackKind::Instrument` check above"),
            });
            return;
        }

        let sample_rate = self.audio.as_ref().map(|a| a.sample_rate).unwrap_or(44100);
        let buffer = match audio::load_audio_file_resampled(path, sample_rate) {
            Ok(b) => b,
            Err(e) => {
                self.status_message = Some(format!("Failed to load {}: {e}", path.display()));
                return;
            }
        };

        let Some(track) = self.tracks.get(idx) else {
            return;
        };
        let is_empty = matches!(track.slot, InstrumentSlot::Empty);

        self.push_app_undo();

        if is_empty {
            let (bundled_path, bundled_id) = InstrumentKind::Sampler.bundled_path_and_id();
            self.load_clap_instrument_onto_track(
                idx,
                Path::new(bundled_path),
                bundled_id,
                InstrumentKind::Sampler.label(),
                &[],
                &None,
                true,
            );
        }

        let Some(track) = self.tracks.get(idx) else {
            return;
        };
        if !track.track.instrument_load_sample(buffer) {
            self.status_message = Some(format!(
                "{} can't load samples — drop a WAV on an empty track or the + slot instead.",
                track.name
            ));
            self.select_track(idx);
            return;
        }

        if let Some(InstrumentSlot::Clap(handle)) = self.tracks.get(idx).map(|c| &c.slot) {
            *handle.sample_path.lock_ignore_poison() = Some(path.to_path_buf());
        }

        // Renaming after a successful load (not before) means a rejected
        // drop onto an incompatible instrument above never touches the
        // track's name.
        let base_name = sample_display_name(path);
        let new_name = self.unique_name_excluding(&base_name, Some(idx));
        if let Some(track) = self.tracks.get_mut(idx) {
            track.name = new_name;
        }

        self.select_track(idx);
        self.status_message = None;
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
    pub(crate) fn strips_a_short_alphanumeric_prefix_before_an_underscore() {
        assert_eq!(
            sample_display_name(Path::new("c5_synth_tone.wav")),
            "_synth_tone"
        );
    }

    #[test]
    pub(crate) fn falls_back_to_the_plain_stem_when_theres_no_prefix_to_strip() {
        // Every character here is alphanumeric or a dot, so the strip
        // would otherwise consume the whole name (extension included),
        // leaving nothing -- the fallback keeps this a sane result
        // instead of an empty track name.
        assert_eq!(sample_display_name(Path::new("kick.wav")), "kick");
    }
}

#[cfg(test)]
mod sample_clip_instance_tests {
    use super::*;

    /// A minimal valid PCM16 mono WAV file — just enough for
    /// `audio::load_audio_file_resampled` (via `symphonia`) to decode
    /// without pulling in a WAV-writing dependency just for tests.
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
        let path =
            std::env::temp_dir().join(format!("slimphony_test_{name}_{}.wav", std::process::id()));
        write_test_wav(&path, sample_rate, frames);
        path
    }

    #[test]
    pub(crate) fn dropping_a_sample_on_a_sample_track_creates_a_clip_and_keeps_the_track_name() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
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
        assert!(
            (clip.length_beats - 2.0).abs() < 0.01,
            "expected ~2 beats for a 1-second sample at 120 BPM, got {}",
            clip.length_beats
        );

        std::fs::remove_file(&path).ok();
    }

    #[test]
    pub(crate) fn opening_a_sample_clips_editor_populates_the_hidden_samplers_sample_path() {
        // Regression test: `reload_sample_track_instrument` loaded real
        // audio into the hidden Sampler (playback worked) but never told
        // its `ClapInstrumentHandle::sample_path` — the field its own
        // dedicated editor panel (`ui/sampler_ui.rs`) reads to decide
        // whether/what waveform to show — so opening a placed clip's
        // editor showed "No sample loaded" despite the plugin actually
        // having the sample loaded.
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sample);
        let path = temp_wav("sample_editor_path", 44100, 4410);
        app.create_sample_instance(idx, &path, 0.0);
        let sample_id = app.tracks[idx].sample_instances[0].sample_id;

        app.set_sample_editor_target(idx, sample_id);

        let InstrumentSlot::Clap(handle) = &app.tracks[idx].slot else {
            panic!("expected a Sample track to have its own hidden Sampler loaded")
        };
        let loaded_path = handle.sample_path.lock_ignore_poison().clone();
        assert_eq!(
            loaded_path.and_then(|p| p.canonicalize().ok()),
            path.canonicalize().ok(),
            "opening a sample clip's editor should populate the hidden Sampler's own sample_path"
        );

        std::fs::remove_file(&path).ok();
    }

    #[test]
    pub(crate) fn dropping_a_sample_on_a_bus_or_instrument_track_never_creates_a_sample_clip() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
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
        let mut app = SlimphonyApp::new(ctx, None, None);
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
        let mut app = SlimphonyApp::new(ctx, None, None);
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
        let mut app = SlimphonyApp::new(ctx, None, None);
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
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sample);
        let path_a = temp_wav("replace_a", 44100, 4410);
        let path_b = temp_wav("replace_b", 44100, 8820);
        app.create_sample_instance(idx, &path_a, 3.0);
        let id = app.tracks[idx].sample_instances[0].id;
        let original_sample_id = app.tracks[idx].sample_instances[0].sample_id;
        // Resize it away from its natural length first, so the test can
        // confirm the replace genuinely leaves placement/size alone.
        app.tracks[idx].sample_instances[0].length_beats = 1.5;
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
            inst.length_beats, 1.5,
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

        std::fs::remove_file(&path_a).ok();
        std::fs::remove_file(&path_b).ok();
    }

    #[test]
    pub(crate) fn duplicating_a_sample_clip_copies_its_position_without_removing_the_original() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sample);
        let path = temp_wav("duplicate_sample", 44100, 4410);
        app.create_sample_instance(idx, &path, 2.0);
        let original = app.tracks[idx].sample_instances[0].clone();

        let mut dup = original.clone();
        dup.start_beat = 10.0; // as if the drag had already moved the copy before drop
        let new_id = app.next_sample_instance_id;
        app.finish_duplicate_sample_instance(idx, new_id, dup);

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
        assert!(
            app.next_sample_instance_id > new_id,
            "the id counter must have moved past the predicted id"
        );

        std::fs::remove_file(&path).ok();
    }

    /// `ui/tracks.rs`'s drop handler leans on this return value to "load
    /// the cursor" with whatever sample was just dropped (see
    /// `SlimphonyApp::loaded_clip`) — a silent `()` would leave it with
    /// nothing to load.
    #[test]
    pub(crate) fn create_sample_instance_returns_the_placed_clips_library_id() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sample);
        let path = temp_wav("returns_library_id", 44100, 4410);

        let first = app
            .create_sample_instance(idx, &path, 0.0)
            .expect("expected a library id back");
        // Same file dropped again finds the existing library entry
        // rather than creating a second one (`find_or_create_sample_
        // clip`) — the returned id should reflect that reuse.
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
            "slimphony_sample_library_{name}_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Regression test: `cleanup_unused_samples` used to build its
    /// "still referenced" set only from `InstrumentSlot::Clap` handles,
    /// never from `sample_library` — so a WAV placed only on a Sample
    /// track (never loaded into any instrument's Sampler) looked
    /// unreferenced and got deleted by the "Clean Up Unused WAVs"
    /// button, even though a `SampleClipInstance` was still actively
    /// using it.
    #[test]
    pub(crate) fn cleanup_unused_samples_keeps_a_wav_used_only_by_a_sample_track() {
        // `save_project` calls `settings::remember_recent_project` on
        // success, which writes the *real* settings file unless
        // sandboxed — see `with_temp_config_home`'s own doc comment.
        crate::settings::with_temp_config_home(|| {
            let ctx = egui::Context::default();
            let mut app = SlimphonyApp::new(ctx, None, None);
            let idx = app.add_track(InstrumentKind::Sample);
            let path = temp_wav("cleanup_keeps_sample_track_wav", 44100, 4410);
            app.create_sample_instance(idx, &path, 0.0);

            let dir = temp_project_dir("cleanup");
            app.project_dir = Some(dir.clone());
            // Copies the dropped WAV into `<dir>/samples/` and repoints
            // `sample_library[0].path` there — the same step a real save
            // does, and the state `cleanup_unused_samples` actually runs
            // against in practice.
            app.save_project().expect("save should succeed");
            let library_path = app.sample_library[0].path.clone();
            assert!(
                library_path.exists(),
                "expected the sample to have been copied into the project's samples/ folder"
            );

            let removed = app.cleanup_unused_samples();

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

    /// Regression test: `rename_sample_file` used to patch only
    /// `InstrumentSlot::Clap` handles' `sample_path`, leaving any
    /// `sample_library` entry pointing at the same file with a now-
    /// dangling path after the rename.
    #[test]
    pub(crate) fn renaming_a_sample_file_updates_the_sample_library_path_too() {
        crate::settings::with_temp_config_home(|| {
            let ctx = egui::Context::default();
            let mut app = SlimphonyApp::new(ctx, None, None);
            let idx = app.add_track(InstrumentKind::Sample);
            let path = temp_wav("rename_updates_library", 44100, 4410);
            app.create_sample_instance(idx, &path, 0.0);

            let dir = temp_project_dir("rename");
            app.project_dir = Some(dir.clone());
            app.save_project().expect("save should succeed");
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
