//! The standalone clip-audition transport: previewing a MIDI clip from
//! the library/piano roll independent of the song transport (see
//! `ClipPreview`).

use std::sync::Arc;

use eframe::egui;

use crate::audio::TrackHandle;
#[cfg(test)]
use crate::InstrumentKind;
use crate::{ClipPreview, SlimphonicApp, Track};

/// Most instruments one preview or piano-roll note reaches: a Group
/// holding more previews its first ones (with a status-bar note), so a
/// held key never fans out without bound.
pub(crate) const MAX_PREVIEW_INSTRUMENTS: usize = 16;

/// The Instrument tracks `target` sounds through (the track itself, or
/// every Instrument below a Group), capped at `MAX_PREVIEW_INSTRUMENTS`,
/// and how many there were before the cap.
pub(crate) fn preview_instrument_ids(tracks: &[Track], target: u64) -> (Vec<u64>, usize) {
    let is_group = tracks
        .iter()
        .any(|t| t.id == target && t.kind == crate::TrackKind::Group);
    let mut ids = if is_group {
        crate::track_hierarchy::instruments_below(tracks, target)
    } else {
        vec![target]
    };
    let total = ids.len();
    ids.truncate(MAX_PREVIEW_INSTRUMENTS);
    (ids, total)
}

/// A piano roll's track-dropdown entry for a placing track: a Group says
/// how many instruments it plays.
pub(crate) fn preview_target_label(tracks: &[Track], id: u64, name: &str) -> String {
    let is_group = tracks
        .iter()
        .any(|t| t.id == id && t.kind == crate::TrackKind::Group);
    if !is_group {
        return name.to_string();
    }
    let n = crate::track_hierarchy::instruments_below(tracks, id).len();
    format!("{name} ({n} instrument{})", if n == 1 { "" } else { "s" })
}

impl ClipPreview {
    fn note_on(&self, pitch: u8, velocity: u8) {
        for handle in &self.handles {
            handle.note_on(pitch, velocity);
        }
    }

    fn note_off(&self, pitch: u8) {
        for handle in &self.handles {
            handle.note_off(pitch);
        }
    }
}

impl SlimphonicApp {
    /// The track a piano roll's preview and note entry play through: the
    /// clip's dropdown override if still valid, else the first track
    /// placing it. An Instrument track, or a Group with instruments below
    /// it (`preview_handles` expands that to every one of them); `None` if
    /// unplaced or the Group holds no instrument.
    pub(crate) fn resolved_preview_track_id(&self, clip_id: u64) -> Option<u64> {
        let explicit = self
            .midi_library
            .iter()
            .find(|c| c.id == clip_id)
            .and_then(|c| c.preview_track_id);
        let places = |c: &&crate::Track| c.midi_instances.iter().any(|i| i.midi_id == clip_id);
        let audible = |id: u64| crate::track_hierarchy::accepts_midi_clips(&self.tracks, id);
        explicit
            .filter(|&id| self.tracks.iter().any(|c| c.id == id && places(&c)) && audible(id))
            .or_else(|| {
                self.tracks
                    .iter()
                    .filter(places)
                    .map(|c| c.id)
                    .find(|&id| audible(id))
            })
    }

    /// The live-event handle of every instrument `target` sounds through
    /// (itself, or each Instrument below a Group; at most
    /// `MAX_PREVIEW_INSTRUMENTS`). Each handle has its own event ring, so
    /// a note goes to all of them with no shared audio-thread state.
    pub(crate) fn preview_handles(&self, target: u64) -> Vec<Arc<TrackHandle>> {
        preview_instrument_ids(&self.tracks, target)
            .0
            .into_iter()
            .filter_map(|id| self.tracks.iter().find(|t| t.id == id))
            .map(|t| t.track.clone())
            .collect()
    }

    /// Starts (or restarts) `ClipPreview` for `clip_id`; a no-op if
    /// unplaced. Stops the main transport first: the two must never run at
    /// once on the same track (`toggle_playback` enforces the other
    /// direction).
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
        let (_, total) = preview_instrument_ids(&self.tracks, track_id);
        if total > MAX_PREVIEW_INSTRUMENTS {
            self.status_message = Some(format!(
                "Previewing the first {MAX_PREVIEW_INSTRUMENTS} of {total} instruments in this Group."
            ));
        }
        self.clip_preview = Some(ClipPreview {
            clip_id,
            track_id,
            handles: self.preview_handles(track_id),
            loop_start_time: self.ui_time,
            cursor_beat: -0.001,
            sounding: Vec::new(),
        });
    }

    /// Releases every currently-sounding preview note and clears
    /// `clip_preview`, if any is active. Safe to call unconditionally.
    pub(crate) fn stop_clip_preview(&mut self) {
        if let Some(preview) = self.clip_preview.take() {
            for &(pitch, _) in &preview.sounding {
                preview.note_off(pitch);
            }
        }
    }

    /// Ctrl+Space in a piano roll: preview this clip alone, or stop.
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

    /// Space in a piano roll: stop the song if it plays (or counts in),
    /// else seek the song transport to this clip's first placement on its
    /// resolved track and play; falls back to `start_clip_preview` if that
    /// combination isn't placed.
    pub(crate) fn toggle_song_from_clip(&mut self, clip_id: u64) {
        if self.stop_song_if_playing() {
            return;
        }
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
            })
            // A Group's clip previews on an instrument below it, which
            // doesn't place the clip itself.
            .or_else(|| {
                crate::app_midi::first_instance_of(&self.tracks, clip_id).map(|i| i.start_beat)
            });
        match target {
            Some(start_beat) => self.play_song_from(start_beat),
            None => self.start_clip_preview(clip_id),
        }
    }

    /// Space in an automation clip editor: stop the song if it plays, else
    /// play it from the clip's earliest placement on any track, or from
    /// the song's start when it isn't placed.
    pub(crate) fn toggle_song_from_automation_clip(&mut self, clip_id: u64) {
        if self.stop_song_if_playing() {
            return;
        }
        let start_beat = first_automation_placement(&self.tracks, clip_id).unwrap_or(0.0);
        self.play_song_from(start_beat);
    }

    /// The Space-in-an-editor stop half: stops the song if it plays or
    /// counts in, and says whether it did.
    fn stop_song_if_playing(&mut self) -> bool {
        let counting_in = self.audio.as_ref().is_some_and(|a| a.is_counting_in());
        if self.playing || counting_in {
            self.toggle_playback();
            return true;
        }
        false
    }

    /// Seeks the song transport to `start_beat` and plays, ending any clip
    /// preview first.
    fn play_song_from(&mut self, start_beat: f32) {
        self.stop_clip_preview();
        if let Some(audio) = &self.audio {
            audio.seek(start_beat);
            self.playhead_beats = start_beat;
            if !self.playing {
                audio.set_playing(true);
                self.playing = true;
            }
        }
    }

    /// Steps `clip_preview` by the wall-clock time since last frame, firing
    /// notes on the resolved track and looping at the clip's length.
    /// Independent of the song transport, which stops this first.
    pub(crate) fn step_clip_preview(&mut self, ctx: &egui::Context) {
        let Some(mut preview) = self.clip_preview.take() else {
            return;
        };
        let (Some(clip), true) = (
            self.midi_library.iter().find(|c| c.id == preview.clip_id),
            self.tracks.iter().any(|c| c.id == preview.track_id),
        ) else {
            self.clip_preview = None;
            return;
        };
        let beats_per_bar = self.time_sig_num.max(1) as f32;
        // Loop only with an explicit loop end; otherwise a single
        // play-through. A loop plays the intro before its start once,
        // like a placed instance (`midi_clip::content_beat_at`).
        let region = clip.loop_region();
        let looping = region.is_some();
        let (loop_start, loop_end) = region
            .map(|r| (r.start, r.end))
            .unwrap_or((0.0, clip.length_beats(beats_per_bar).max(0.25)));
        let bps = self.tempo_bpm.max(1.0) / 60.0;
        let elapsed = (self.ui_time - preview.loop_start_time) as f32 * bps;
        let cur_beat = if looping {
            crate::midi_clip::content_beat_at(0.0, region, elapsed)
        } else {
            elapsed.rem_euclid(loop_end)
        };
        let wrapped = cur_beat < preview.cursor_beat;

        if wrapped && !looping {
            // Reached the end with no loop point to repeat — stop
            // cleanly rather than wrapping back to the start.
            for &(pitch, _) in &preview.sounding {
                preview.note_off(pitch);
            }
            self.clip_preview = None;
            return;
        }

        if wrapped {
            for n in &clip.notes {
                if n.start_beat > preview.cursor_beat && n.start_beat < loop_end {
                    preview.note_on(n.note, n.velocity);
                    preview
                        .sounding
                        .push((n.note, n.start_beat + n.length_beats));
                }
            }
            for &(pitch, _) in &preview.sounding {
                preview.note_off(pitch);
            }
            preview.sounding.clear();
        } else {
            preview.sounding.retain(|&(pitch, off_beat)| {
                let done = off_beat <= cur_beat;
                if done {
                    for handle in &preview.handles {
                        handle.note_off(pitch);
                    }
                }
                !done
            });
        }
        for n in &clip.notes {
            let onset = if wrapped {
                n.start_beat >= loop_start && n.start_beat <= cur_beat
            } else {
                n.start_beat > preview.cursor_beat && n.start_beat <= cur_beat
            };
            if onset {
                preview.note_on(n.note, n.velocity);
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

/// Moves one piano roll's mouse-held key from `held` to `wanted` (a
/// target and a pitch): nothing while both name the same key on the same
/// target, else a note-off for the old key before the note-on for the new
/// one. Generic over the target so tests can record the calls.
pub(crate) fn step_held_piano_key<T>(
    held: &mut Option<(T, u8)>,
    wanted: Option<(T, u8)>,
    same_target: impl Fn(&T, &T) -> bool,
    mut note_on: impl FnMut(&T, u8),
    mut note_off: impl FnMut(&T, u8),
) {
    let unchanged = match (held.as_ref(), wanted.as_ref()) {
        (Some((a, p)), Some((b, q))) => p == q && same_target(a, b),
        (None, None) => true,
        _ => false,
    };
    if unchanged {
        return;
    }
    if let Some((target, pitch)) = held.take() {
        note_off(&target, pitch);
    }
    if let Some((target, pitch)) = wanted {
        note_on(&target, pitch);
        *held = Some((target, pitch));
    }
}

/// Where the earliest placement of automation clip `clip_id` starts on any
/// track's lane, if it is placed at all.
fn first_automation_placement(tracks: &[crate::Track], clip_id: u64) -> Option<f32> {
    tracks
        .iter()
        .flat_map(|t| &t.automation_instances)
        .filter(|inst| inst.clip_id == clip_id)
        .map(|inst| inst.start_beat)
        .min_by(f32::total_cmp)
}

#[cfg(test)]
mod held_piano_key_tests {
    use super::step_held_piano_key;

    #[derive(Debug, PartialEq)]
    enum Call {
        On(u32, u8),
        Off(u32, u8),
    }

    fn step(held: &mut Option<(u32, u8)>, wanted: Option<(u32, u8)>) -> Vec<Call> {
        let calls = std::cell::RefCell::new(Vec::new());
        step_held_piano_key(
            held,
            wanted,
            |a, b| a == b,
            |t, p| calls.borrow_mut().push(Call::On(*t, p)),
            |t, p| calls.borrow_mut().push(Call::Off(*t, p)),
        );
        calls.into_inner()
    }

    #[test]
    fn a_held_key_sounds_once_glides_and_releases() {
        let mut held = None;
        assert_eq!(step(&mut held, Some((1, 60))), vec![Call::On(1, 60)]);
        assert_eq!(
            step(&mut held, Some((1, 60))),
            vec![],
            "holding must not retrigger"
        );
        assert_eq!(
            step(&mut held, Some((1, 62))),
            vec![Call::Off(1, 60), Call::On(1, 62)],
            "sliding to the next key releases the old one first"
        );
        assert_eq!(step(&mut held, None), vec![Call::Off(1, 62)]);
        assert_eq!(held, None);
        assert_eq!(step(&mut held, None), vec![]);
    }

    /// The note-off goes to the target that got the note-on, even when
    /// the clip now previews through another track.
    #[test]
    fn a_changed_target_releases_on_the_old_one() {
        let mut held = Some((1, 60));
        assert_eq!(
            step(&mut held, Some((2, 60))),
            vec![Call::Off(1, 60), Call::On(2, 60)]
        );
    }
}

#[cfg(test)]
mod clip_preview_transport_tests {
    use super::*;

    /// Space in a piano roll while the song plays must stop the transport,
    /// not overlap it.
    #[test]
    pub(crate) fn starting_a_clip_preview_stops_the_main_transport_if_it_was_playing() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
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
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        let midi_id = app.create_midi_clip(Some(idx));
        app.create_midi_instance(idx, midi_id, 0.0);

        assert!(!app.playing);
        app.start_clip_preview(midi_id);
        assert!(!app.playing);
        assert!(app.clip_preview.is_some());
    }

    /// Space in an automation editor plays from the clip's earliest
    /// placement on any track, or from the song's start if unplaced.
    #[test]
    fn an_automation_clip_plays_from_its_earliest_placement() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let a = app.add_automation_track();
        let b = app.add_automation_track();
        let placed = app.create_automation_clip(4.0);
        let unplaced = app.create_automation_clip(4.0);
        app.create_automation_instance(a, placed, 12.0);
        app.create_automation_instance(b, placed, 6.0);
        app.create_automation_instance(a, placed, 20.0);
        assert_eq!(first_automation_placement(&app.tracks, placed), Some(6.0));
        assert_eq!(first_automation_placement(&app.tracks, unplaced), None);
    }
}
