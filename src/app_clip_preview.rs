//! `SlimphonyApp`'s standalone clip-audition transport -- previewing a
//! MIDI clip from the library/piano-roll independent of the song's own
//! transport (see `ClipPreview`'s own doc comment in `main.rs`). Split
//! out of `main.rs` (`plans/S.MainRsRefactor.md`) -- purely a file move,
//! no behavior changed.

use eframe::egui;

#[cfg(test)]
use crate::InstrumentKind;
use crate::{ClipPreview, SlimphonyApp};

impl SlimphonyApp {
    /// Which track's instrument a piano roll's Space/Ctrl+Space preview
    /// and note-entry "ring" resolve to — the clip's own explicit
    /// dropdown override (`MidiClip::preview_track_id`) if it's still
    /// valid (that track still exists and still actually places this
    /// clip), else whichever track places it first, scanning top to
    /// bottom. `None` only when the clip isn't placed anywhere yet.
    pub(crate) fn resolved_preview_track_id(&self, clip_id: u64) -> Option<u64> {
        let explicit = self
            .midi_library
            .iter()
            .find(|c| c.id == clip_id)
            .and_then(|c| c.preview_track_id);
        if let Some(id) = explicit {
            if self
                .tracks
                .iter()
                .any(|c| c.id == id && c.midi_instances.iter().any(|i| i.midi_id == clip_id))
            {
                return Some(id);
            }
        }
        self.tracks
            .iter()
            .find(|c| c.midi_instances.iter().any(|i| i.midi_id == clip_id))
            .map(|c| c.id)
    }

    /// Starts (or restarts, if already previewing a different clip)
    /// `ClipPreview` for `clip_id` — a no-op if it isn't placed on any
    /// track yet (nothing to audition through). See `ClipPreview`.
    ///
    /// The real transport and a standalone clip preview must never run
    /// at once on the same track (see `step_clip_preview`) —
    /// `toggle_playback` already enforces this in one direction
    /// (starting the main transport stops any active preview); this is
    /// the other direction, so pressing Space in a piano roll while the
    /// song is already playing gets a clean, isolated preview instead
    /// of it overlapping the main transport's own instances of that
    /// same track.
    pub(crate) fn start_clip_preview(&mut self, clip_id: u64) {
        self.stop_clip_preview();
        if self.playing {
            if let Some(audio) = &self.audio {
                audio.stop();
            }
            self.playing = false;
            self.playhead_beats = 0.0;
        }
        let Some(track_id) = self.resolved_preview_track_id(clip_id) else {
            return;
        };
        self.clip_preview = Some(ClipPreview {
            clip_id,
            track_id,
            loop_start_time: self.ui_time,
            cursor_beat: -0.001,
            sounding: Vec::new(),
        });
    }

    /// Releases every currently-sounding preview note and clears
    /// `clip_preview`, if any is active. Safe to call unconditionally.
    pub(crate) fn stop_clip_preview(&mut self) {
        if let Some(preview) = self.clip_preview.take() {
            if let Some(track) = self.tracks.iter().find(|c| c.id == preview.track_id) {
                for &(pitch, _) in &preview.sounding {
                    track.track.note_off(pitch);
                }
            }
        }
    }

    /// Space, while a piano roll window has focus: start previewing this
    /// clip alone if nothing (or a different clip) is currently
    /// previewing, otherwise stop.
    pub(crate) fn toggle_clip_preview(&mut self, clip_id: u64) {
        if self
            .clip_preview
            .as_ref()
            .is_some_and(|p| p.clip_id == clip_id)
        {
            self.stop_clip_preview();
        } else {
            self.start_clip_preview(clip_id);
        }
    }

    /// Ctrl+Space, while a piano roll window has focus: jump the *song*
    /// transport to this clip's first placement on its resolved
    /// instrument-track and make sure it's playing — same "instrument"
    /// resolution as the dropdown/plain-Space preview, just seeking the
    /// real transport instead of auditioning standalone. Falls back to
    /// the plain-Space behavior (`start_clip_preview`) when that specific
    /// combination isn't placed anywhere, per the user's own spec.
    pub(crate) fn ctrl_space_seek_to_clip(&mut self, clip_id: u64) {
        self.stop_clip_preview();
        let target = self
            .resolved_preview_track_id(clip_id)
            .and_then(|track_id| {
                self.tracks
                    .iter()
                    .find(|c| c.id == track_id)
                    .and_then(|c| {
                        c.midi_instances
                            .iter()
                            .filter(|inst| inst.midi_id == clip_id)
                            .min_by(|a, b| a.start_beat.total_cmp(&b.start_beat))
                    })
                    .map(|inst| inst.start_beat)
            });
        match target {
            Some(start_beat) => {
                if let Some(audio) = &self.audio {
                    audio.seek(start_beat);
                    self.playhead_beats = start_beat;
                    if !self.playing {
                        audio.set_playing(true);
                        self.playing = true;
                    }
                }
            }
            None => self.start_clip_preview(clip_id),
        }
    }

    /// Steps `clip_preview` (if any) by however much wall-clock time has
    /// passed since last frame, firing `note_on`/`note_off` on the
    /// resolved track's track for whatever the clip's own notes cross
    /// this frame, looping at the clip's length. Entirely independent of
    /// the song transport (`audio::AudioEngine`) — it never touches the
    /// real playhead or `set_midi_notes`, so it can never conflict with
    /// normal playback of the very same track; `toggle_playback` and
    /// `ctrl_space_seek_to_clip` both stop this first specifically so the
    /// two mechanisms never run at once on the same notes.
    pub(crate) fn step_clip_preview(&mut self, ctx: &egui::Context) {
        let Some(mut preview) = self.clip_preview.take() else {
            return;
        };
        let (Some(clip), Some(track)) = (
            self.midi_library.iter().find(|c| c.id == preview.clip_id),
            self.tracks.iter().find(|c| c.id == preview.track_id),
        ) else {
            self.clip_preview = None;
            return;
        };
        let beats_per_bar = self.time_sig_num.max(1) as f32;
        // Only actually loop if the clip has an explicit loop point set
        // (the same marker used to repeat a motif when this clip's block
        // is stretched on a track's lane) — otherwise this is a single
        // play-through: reaching the end just stops, it doesn't repeat.
        let looping = clip.loop_point > 0.0;
        let loop_len = if looping {
            clip.loop_point.max(0.05)
        } else {
            clip.length_beats(beats_per_bar).max(0.25)
        };
        let bps = self.tempo_bpm.max(1.0) / 60.0;
        let elapsed = (self.ui_time - preview.loop_start_time) as f32 * bps;
        let cur_beat = elapsed.rem_euclid(loop_len);
        let wrapped = cur_beat < preview.cursor_beat;

        if wrapped && !looping {
            // Reached the end with no loop point to repeat — stop
            // cleanly rather than wrapping back to the start.
            for &(pitch, _) in &preview.sounding {
                track.track.note_off(pitch);
            }
            self.clip_preview = None;
            return;
        }

        if wrapped {
            for n in &clip.notes {
                if n.start_beat > preview.cursor_beat && n.start_beat <= loop_len {
                    track.track.note_on(n.note, n.velocity);
                    preview
                        .sounding
                        .push((n.note, n.start_beat + n.length_beats));
                }
            }
            for &(pitch, _) in &preview.sounding {
                track.track.note_off(pitch);
            }
            preview.sounding.clear();
        } else {
            preview.sounding.retain(|&(pitch, off_beat)| {
                let done = off_beat <= cur_beat;
                if done {
                    track.track.note_off(pitch);
                }
                !done
            });
        }
        for n in &clip.notes {
            let onset = if wrapped {
                n.start_beat <= cur_beat
            } else {
                n.start_beat > preview.cursor_beat && n.start_beat <= cur_beat
            };
            if onset {
                track.track.note_on(n.note, n.velocity);
                preview
                    .sounding
                    .push((n.note, n.start_beat + n.length_beats));
            }
        }
        preview.cursor_beat = cur_beat;
        self.clip_preview = Some(preview);
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod clip_preview_transport_tests {
    use super::*;

    /// The user's own explicit call: the real transport and a
    /// standalone clip preview must never run at once on the same
    /// track (see `step_clip_preview`'s own doc comment) —
    /// `toggle_playback` already enforced this in one direction
    /// (starting the main transport stops any active preview); Space in
    /// a piano roll while the song is already playing must stop it in
    /// the other direction too, rather than the two silently
    /// overlapping.
    #[test]
    pub(crate) fn starting_a_clip_preview_stops_the_main_transport_if_it_was_playing() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        let midi_id = app.create_midi_clip(Some(idx));
        app.create_midi_instance(idx, midi_id, 0.0);

        app.playing = true;
        app.start_clip_preview(midi_id);

        assert!(
            !app.playing,
            "expected starting a clip preview to stop the main transport"
        );
        assert!(
            app.clip_preview.is_some(),
            "expected the clip preview to actually start"
        );
    }

    /// The same guard must not misfire when the transport was already
    /// stopped — no spurious state churn for the common case.
    #[test]
    pub(crate) fn starting_a_clip_preview_leaves_a_stopped_transport_alone() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        let midi_id = app.create_midi_clip(Some(idx));
        app.create_midi_instance(idx, midi_id, 0.0);

        assert!(!app.playing);
        app.start_clip_preview(midi_id);
        assert!(!app.playing);
        assert!(app.clip_preview.is_some());
    }
}
