//! The standalone clip-audition transport: previewing a MIDI clip from
//! the library/piano roll independent of the song transport (see
//! `ClipPreview`).

use eframe::egui;

use std::sync::Arc;

use crate::audio::{CurvedNote, TrackHandle};
use crate::live_events::{LiveEvent, LiveSource};
use crate::midi_clip::{LoopRegion, MidiClip};
use crate::track_hierarchy::MAX_MIDI_DESTINATION;
#[cfg(test)]
use crate::InstrumentKind;
use crate::{ClipPreview, SlimphonicApp, Track};

/// A piano roll's track-dropdown entry for a placing track: a track
/// whose MIDI destination is other instruments (a Group) says how many it
/// plays.
pub(crate) fn preview_target_label(tracks: &[Track], id: u64, name: &str) -> String {
    let all = crate::track_hierarchy::midi_destination_uncapped(tracks, id);
    if all.is_empty() || all == [id] {
        return name.to_string();
    }
    let n = all.len();
    format!("{name} ({n} instrument{})", if n == 1 { "" } else { "s" })
}

/// A note a clip played alone (the audition, clip play) has started: the beat it ends on, its
/// release velocity, and whether it bypasses the track's MIDI effects, so its note-off takes
/// the path its note-on took.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SoundingNote {
    pub(crate) pitch: u8,
    pub(crate) off_beat: f32,
    pub(crate) release: u8,
    pub(crate) bypass: bool,
}

impl SoundingNote {
    fn end(&self, handles: &[Arc<TrackHandle>]) {
        let source = LiveSource::clip_alone(self.bypass);
        for handle in handles {
            handle.push_live(
                LiveEvent::note_off_velocity(self.pitch, self.release, 0),
                source,
            );
        }
    }
}

// Tests: how many times this thread built a clip's notes for playing it alone.
#[cfg(test)]
thread_local! {
    static ALONE_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The content a clip played alone reads: `window` beats from content beat 0, through
/// `region` (`midi_clip::expand_notes`), so an offset is a beat on the player's axis.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct AloneWindow {
    pub(crate) window: f32,
    pub(crate) region: Option<LoopRegion>,
    /// Added to every note's pass before it performs: a player restarts the window on each
    /// wrap, so with Vary per pass on it counts the passes it has played here
    /// ([`AloneNotes::wrapped`]).
    pub(crate) first_pass: u32,
}

/// The stretch of the song a Listen press on a MIDI placement plays, in song beats: from the
/// press to the placement's trimmed end, once.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PlacedSpan {
    pub(crate) from: f32,
    pub(crate) end: f32,
}

/// A clip's notes as it plays alone, kept by clip play and the audition between frames:
/// rebuilt only when `key` (everything they are built from) changes.
#[derive(Default)]
pub(crate) struct AloneNotes {
    key: Option<u64>,
    pub(crate) notes: Vec<CurvedNote>,
    /// The next window's [`AloneWindow::first_pass`].
    pub(crate) first_pass: u32,
}

impl AloneNotes {
    /// The player wrapped back over `axis`: with Vary per pass on, the next play of the
    /// window draws as the passes after the ones just played, as a placement's would.
    pub(crate) fn wrapped(&mut self, clip: &MidiClip, axis: AloneWindow) {
        if clip.performance.vary_per_pass {
            let passes = crate::midi_clip::content_segments(0.0, axis.window, axis.region).len();
            self.first_pass = self.first_pass.wrapping_add(passes as u32);
        }
    }
}

/// Note-offs for the `sounding` notes whose end is at or before `beat`.
pub(crate) fn release_ended(
    handles: &[Arc<TrackHandle>],
    sounding: &mut Vec<SoundingNote>,
    beat: f32,
) {
    sounding.retain(|note| {
        let done = note.off_beat <= beat;
        if done {
            note.end(handles);
        }
        !done
    });
}

/// Note-ons for the notes whose start `onset` accepts, each followed by its start
/// expressions, remembered in `sounding`. A note of a clip whose "MIDI effects" box is off
/// (`PlacedMidiNote::bypass`) goes around the track's MIDI effects, its expressions and its
/// note-off with it.
pub(crate) fn start_notes(
    handles: &[Arc<TrackHandle>],
    sounding: &mut Vec<SoundingNote>,
    notes: &[CurvedNote],
    onset: impl Fn(f32) -> bool,
) {
    for n in notes
        .iter()
        .map(|c| &c.note)
        .filter(|n| onset(n.start_beat))
    {
        let source = LiveSource::clip_alone(n.bypass);
        for handle in handles {
            handle.push_live(LiveEvent::note_on(n.note, n.velocity, 0), source);
            n.expressions.for_each(|kind, value| {
                let expression = LiveEvent::note_expression(n.note, 0, kind, value);
                handle.push_live(expression, source)
            });
        }
        sounding.push(SoundingNote {
            pitch: n.note,
            off_beat: n.start_beat + n.length_beats,
            release: n.release_velocity,
            bypass: n.bypass,
        });
    }
}

/// Note-offs for everything in `sounding`, which it then empties.
pub(crate) fn release_all(handles: &[Arc<TrackHandle>], sounding: &mut Vec<SoundingNote>) {
    for note in sounding.iter() {
        note.end(handles);
    }
    sounding.clear();
}

impl SlimphonicApp {
    /// `clip`'s notes as it sounds played alone over `axis`: expanded, performed and swung
    /// as the song plays a placement (`performed_curved_notes`, `Swing::apply`, `cut_same_key_overlaps`), with content
    /// beat 0 on a bar line at the song's start tempo.
    fn clip_alone_notes(&self, clip: &MidiClip, axis: AloneWindow) -> Vec<CurvedNote> {
        #[cfg(test)]
        ALONE_BUILDS.with(|b| b.set(b.get() + 1));
        let mut notes = crate::performed_curved_notes(
            clip,
            0.0,
            axis.window,
            axis.region,
            axis.first_pass,
            0.0,
            self.key,
        );
        let map = crate::tempo_map::TempoMap::flat(f64::from(self.tempo_bpm));
        self.swing.apply(&mut notes, self.time_sig(), &map);
        crate::audio::cut_same_key_overlaps(&mut notes);
        notes
    }

    /// Brings `cache` up to date with `clip_alone_notes(clip, axis)`, building only when
    /// the clip's content or performance, the swing, the meter, the tempo or the axis changed.
    pub(crate) fn refresh_alone_notes(
        &self,
        cache: &mut AloneNotes,
        clip: &MidiClip,
        axis: AloneWindow,
    ) {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        clip.id.hash(&mut hasher);
        clip.expansion_key(self.key, &mut hasher);
        (self.swing.amount.to_bits(), self.swing.feel_ms.to_bits()).hash(&mut hasher);
        (self.time_sig(), self.tempo_bpm.to_bits()).hash(&mut hasher);
        axis.window.to_bits().hash(&mut hasher);
        axis.region
            .map(|r| (r.start.to_bits(), r.end.to_bits()))
            .hash(&mut hasher);
        axis.first_pass.hash(&mut hasher);
        let key = hasher.finish();
        if cache.key != Some(key) {
            cache.notes = self.clip_alone_notes(clip, axis);
            cache.key = Some(key);
        }
    }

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

    /// Starts (or restarts) `ClipPreview` for `clip_id`; a no-op if
    /// unplaced. Stops the main transport first: the two must never run at
    /// once on the same track (`toggle_playback` enforces the other
    /// direction).
    pub(crate) fn start_clip_preview(&mut self, clip_id: u64) {
        let track_id = self.resolved_preview_track_id(clip_id);
        self.begin_preview(clip_id, track_id, None);
    }

    /// The Listen tool's press on a MIDI placement (track index, instance id): the notes the
    /// song plays for it, from `from` (a song beat) to its trimmed end, once, on that track.
    pub(crate) fn start_placement_preview(&mut self, track: usize, instance: u64, from: f32) {
        let Some(t) = self.tracks.get(track) else {
            return;
        };
        let Some(inst) = t.midi_instances.iter().find(|i| i.id == instance) else {
            return;
        };
        let (bar, key) = (self.bar_beats(), self.key);
        let mut notes = crate::instance_performed_notes(inst, &self.midi_library, bar, key);
        let map = self.played_map();
        self.swing.apply(&mut notes, self.time_sig(), &map);
        crate::audio::cut_same_key_overlaps(&mut notes);
        let end = inst.start_beat + inst.effective_length(&self.midi_library, bar);
        let span = PlacedSpan {
            from: from.clamp(inst.start_beat, end),
            end,
        };
        // A note already held at the press sounds from it.
        for n in &mut notes {
            if n.note.start_beat < span.from && span.from < n.note.start_beat + n.note.length_beats
            {
                n.note.length_beats -= span.from - n.note.start_beat;
                n.note.start_beat = span.from;
            }
        }
        let (clip_id, track_id) = (inst.midi_id, t.id);
        self.begin_preview(clip_id, Some(track_id), Some((span, notes)));
    }

    /// Starts (or restarts) the preview on `track_id` (none: nothing plays); a placement's
    /// span and notes make it play those once instead of the clip's own content.
    fn begin_preview(
        &mut self,
        clip_id: u64,
        track_id: Option<u64>,
        placed: Option<(PlacedSpan, Vec<CurvedNote>)>,
    ) {
        self.stop_clip_preview();
        self.stop_clip_play();
        self.stop_song_for_preview();
        let Some(track_id) = track_id else {
            return;
        };
        let total = crate::track_hierarchy::midi_destination_uncapped(&self.tracks, track_id).len();
        if total > MAX_MIDI_DESTINATION {
            self.status.info(format!(
                "Previewing the first {MAX_MIDI_DESTINATION} of {total} instruments in this Group."
            ));
        }
        let mut notes = AloneNotes::default();
        let (span, cursor_beat) = match placed {
            Some((span, built)) => {
                notes.notes = built;
                (Some(span), span.from - 0.001)
            }
            None => (None, -0.001),
        };
        self.clip_preview = Some(ClipPreview {
            clip_id,
            track_id,
            handles: self.note_sink_handles(track_id),
            loop_start_time: self.ui_time,
            cursor_beat,
            sounding: Vec::new(),
            notes,
            placed: span,
        });
    }

    /// Releases every currently-sounding preview note and clears
    /// `clip_preview`, if any is active. Safe to call unconditionally.
    pub(crate) fn stop_clip_preview(&mut self) {
        if let Some(mut preview) = self.clip_preview.take() {
            release_all(&preview.handles, &mut preview.sounding);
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

    /// Space in an automation clip editor: `toggle_song_from` the clip's earliest placement on
    /// any track, or the song's start when it isn't placed.
    pub(crate) fn toggle_song_from_automation_clip(&mut self, clip_id: u64) {
        self.toggle_song_from(first_automation_placement(self, clip_id).unwrap_or(0.0));
    }

    /// Space in a clip's editor: stop the song if it plays, else play it from the loop range's
    /// start when there is one, else from `clip_start`.
    pub(crate) fn toggle_song_from(&mut self, clip_start: f32) {
        if !self.stop_song_if_playing() {
            let range = self.song_loop.active();
            self.play_song_from(range.map_or(clip_start, |range| range.start()));
        }
    }

    /// The Space-in-an-editor stop half: the Stop button if the song plays or
    /// counts in, and says whether it did.
    fn stop_song_if_playing(&mut self) -> bool {
        let counting_in = self.audio.as_ref().is_some_and(|a| a.is_counting_in());
        if self.playing || counting_in {
            self.stop_all();
            return true;
        }
        false
    }

    /// Seeks the song transport to `start_beat` and plays (no count-in),
    /// ending any clip preview first. Through `begin_playing`, so a take
    /// starting on this play raises the recording flag first; the start
    /// position stays where it was.
    fn play_song_from(&mut self, start_beat: f32) {
        self.stop_clip_preview();
        self.stop_clip_play();
        if let Some(audio) = &self.audio {
            audio.seek(start_beat);
            self.playhead_beats = start_beat;
            if !self.playing {
                self.begin_playing();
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
            release_all(&preview.handles, &mut preview.sounding);
            return;
        };
        if let Some(span) = preview.placed {
            let beat = span.from
                + crate::time::beat_at_seconds_f32(
                    (self.ui_time - preview.loop_start_time) as f32,
                    self.tempo_bpm.max(1.0),
                );
            let (from, upto) = (preview.cursor_beat, beat.min(span.end));
            release_ended(&preview.handles, &mut preview.sounding, upto);
            start_notes(
                &preview.handles,
                &mut preview.sounding,
                &preview.notes.notes,
                |start| start > from && start <= upto && start < span.end,
            );
            if beat >= span.end {
                release_all(&preview.handles, &mut preview.sounding);
                return;
            }
            preview.cursor_beat = beat;
            self.clip_preview = Some(preview);
            crate::ui::pace::keep_moving(ctx, crate::ui::pace::Pace::Motion);
            return;
        }
        let beats_per_bar = self.bar_beats();
        // Loop only with an explicit loop end; otherwise a single
        // play-through. A loop plays the intro before its start once,
        // like a placed instance (`midi_clip::content_beat_at`).
        let region = clip.loop_region();
        let looping = region.is_some();
        let (loop_start, loop_end) = region
            .map(|r| (r.start, r.end))
            .unwrap_or((0.0, clip.length_beats(beats_per_bar).max(0.25)));
        // The intro and one loop cycle (offsets are content beats), or the whole clip.
        let axis = AloneWindow {
            window: loop_end,
            region,
            first_pass: preview.notes.first_pass,
        };
        self.refresh_alone_notes(&mut preview.notes, clip, axis);
        let elapsed = crate::time::beat_at_seconds_f32(
            (self.ui_time - preview.loop_start_time) as f32,
            self.tempo_bpm.max(1.0),
        );
        let cur_beat = if looping {
            crate::midi_clip::content_beat_at(0.0, region, elapsed)
        } else {
            elapsed.rem_euclid(loop_end)
        };
        let wrapped = cur_beat < preview.cursor_beat;

        if wrapped && !looping {
            // Reached the end with no loop point to repeat — stop
            // cleanly rather than wrapping back to the start.
            release_all(&preview.handles, &mut preview.sounding);
            self.clip_preview = None;
            return;
        }

        let from = preview.cursor_beat;
        if wrapped {
            // The cycle's tail, then everything released: a note ends at the loop end.
            start_notes(
                &preview.handles,
                &mut preview.sounding,
                &preview.notes.notes,
                |start| start > from && start < loop_end,
            );
            release_all(&preview.handles, &mut preview.sounding);
            // The next cycle plays the next pass.
            preview.notes.wrapped(clip, axis);
            let axis = AloneWindow {
                first_pass: preview.notes.first_pass,
                ..axis
            };
            self.refresh_alone_notes(&mut preview.notes, clip, axis);
            start_notes(
                &preview.handles,
                &mut preview.sounding,
                &preview.notes.notes,
                |start| start >= loop_start && start <= cur_beat,
            );
        } else {
            release_ended(&preview.handles, &mut preview.sounding, cur_beat);
            start_notes(
                &preview.handles,
                &mut preview.sounding,
                &preview.notes.notes,
                |start| start > from && start <= cur_beat,
            );
        }
        preview.cursor_beat = cur_beat;
        self.clip_preview = Some(preview);
        crate::ui::pace::keep_moving(ctx, crate::ui::pace::Pace::Motion);
    }
}

/// Moves one mouse-held key (the Sampler strip's) from `held` to `wanted` (a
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

/// Moves a piano roll's sounding notes (a key-column key, a Listen press's notes) from `held`
/// to `wanted` (pitch, velocity): the note-offs of the pitches that left first, then the
/// note-ons of the ones that joined. A kept
/// pitch is untouched, whatever its velocity now.
pub(crate) fn step_held_set(
    held: &mut Vec<(u8, u8)>,
    wanted: Vec<(u8, u8)>,
    mut note_on: impl FnMut(u8, u8),
    mut note_off: impl FnMut(u8),
) {
    held.retain(|&(pitch, _)| {
        let keep = wanted.iter().any(|w| w.0 == pitch);
        if !keep {
            note_off(pitch);
        }
        keep
    });
    for (pitch, velocity) in wanted {
        if !held.iter().any(|h| h.0 == pitch) {
            note_on(pitch, velocity);
            held.push((pitch, velocity));
        }
    }
}

/// Velocity of a Sampler piano strip key.
pub(crate) const STRIP_KEY_VELOCITY: u8 = 100;

/// Moves a Sampler editor's mouse-held strip key to `wanted` on its own track.
pub(crate) fn step_strip_key(
    held: &mut Option<(Arc<TrackHandle>, u8)>,
    track: &Arc<TrackHandle>,
    wanted: Option<u8>,
) {
    step_held_piano_key(
        held,
        wanted.map(|pitch| (track.clone(), pitch)),
        Arc::ptr_eq,
        |t, pitch| t.note_on(pitch, STRIP_KEY_VELOCITY),
        |t, pitch| t.note_off(pitch),
    );
}

/// Where the earliest placement of automation clip `clip_id` starts on any
/// track's lane, if it is placed at all.
fn first_automation_placement(app: &crate::SlimphonicApp, clip_id: u64) -> Option<f32> {
    app.all_automation_instances()
        .filter(|(owner, inst)| owner.track_idx().is_some() && inst.clip_id == clip_id)
        .map(|(_, inst)| inst.start_beat)
        .min_by(f32::total_cmp)
}

#[cfg(test)]
mod audition_expression_tests {
    use super::*;
    use crate::live_events::LiveEvent;
    use crate::midi_clip::{MidiNote, NoteExpressionKind};

    /// The audition plays a clip's notes through the live ring: each
    /// note-on is followed by its expressions, and the note-off carries the
    /// note's release velocity; a note at the defaults adds no expression.
    #[test]
    fn the_audition_sends_expressions_after_the_note_on_and_the_release_velocity_on_the_note_off() {
        let handle = TrackHandle::new(1);
        let mut shaped = MidiNote {
            id: 1,
            note: 60,
            start_beat: 0.0,
            length_beats: 1.0,
            velocity: 100,
            release_velocity: 90,
            expressions: Vec::new(),
        };
        shaped.set_expression(NoteExpressionKind::Pan, 0.5);
        shaped.set_expression(NoteExpressionKind::Pressure, 0.25);
        let plain = MidiNote {
            id: 2,
            note: 64,
            release_velocity: 64,
            expressions: Vec::new(),
            ..shaped.clone()
        };
        let handles = vec![handle.clone()];
        let mut sounding = Vec::new();
        let notes = crate::placed_curved_notes(
            0.0,
            crate::midi_clip::expand_notes(&[shaped, plain], 0.0, 4.0, None),
        );
        start_notes(&handles, &mut sounding, &notes, |_| true);
        release_all(&handles, &mut sounding);

        let mut events = Vec::new();
        while let Some(e) = handle.pop_live_event() {
            events.push(e);
        }
        assert_eq!(
            events,
            [
                LiveEvent::note_on(60, 100, 0),
                LiveEvent::NoteExpression {
                    note: 60,
                    kind: NoteExpressionKind::Pan,
                    value: 0.5,
                    channel: 0
                },
                LiveEvent::NoteExpression {
                    note: 60,
                    kind: NoteExpressionKind::Pressure,
                    value: 0.25,
                    channel: 0
                },
                LiveEvent::note_on(64, 100, 0),
                LiveEvent::note_off_velocity(60, 90, 0),
                LiveEvent::note_off_velocity(64, 64, 0),
            ]
        );
    }
}

#[cfg(test)]
mod audition_overlap_tests {
    use super::*;
    use crate::live_events::LiveEvent;
    use crate::midi_clip::MidiNote;

    fn note(id: u64, velocity: u8, start_beat: f32, length_beats: f32) -> MidiNote {
        MidiNote {
            id,
            note: 60,
            start_beat,
            length_beats,
            velocity,
            release_velocity: 64,
            expressions: Vec::new(),
        }
    }

    /// Soft A [0,4) under a loud B [1,2): the audition sends on A, off A, on B, off B at beat 2
    /// and nothing at beat 4 (the newest note owns the key, as in the song).
    #[test]
    fn an_audition_of_overlapping_notes_on_a_key_follows_the_newest_note() {
        let app = SlimphonicApp::for_test();
        let mut clip = MidiClip::new(1, "overlap".into());
        clip.notes.push(note(1, 40, 0.0, 4.0));
        clip.notes.push(note(2, 120, 1.0, 1.0));
        let axis = AloneWindow {
            window: 8.0,
            region: None,
            first_pass: 0,
        };
        let notes = app.clip_alone_notes(&clip, axis);
        let handle = TrackHandle::new(1);
        let handles = vec![handle.clone()];
        let mut sounding = Vec::new();
        let mut heard = Vec::new();
        for beat in [0.0, 1.0, 2.0, 4.0] {
            release_ended(&handles, &mut sounding, beat);
            start_notes(&handles, &mut sounding, &notes, |s| s == beat);
            while let Some(e) = handle.pop_live_event() {
                heard.push((beat, e));
            }
        }
        let on = |velocity| LiveEvent::note_on(60, velocity, 0);
        let off = LiveEvent::note_off_velocity(60, 64, 0);
        assert_eq!(
            heard,
            [(0.0, on(40)), (1.0, off), (1.0, on(120)), (2.0, off),]
        );
    }
}

#[cfg(test)]
mod held_piano_key_tests {
    use super::{step_held_piano_key, step_held_set};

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

    #[test]
    fn a_held_set_releases_the_leavers_before_the_joiners_sound_and_never_retriggers() {
        let step = |held: &mut Vec<(u8, u8)>, wanted: &[(u8, u8)]| {
            let calls = std::cell::RefCell::new(Vec::new());
            step_held_set(
                held,
                wanted.to_vec(),
                |p, v| calls.borrow_mut().push(Call::On(v as u32, p)),
                |p| calls.borrow_mut().push(Call::Off(0, p)),
            );
            calls.into_inner()
        };
        let mut held = Vec::new();
        assert_eq!(
            step(&mut held, &[(60, 90), (64, 70)]),
            vec![Call::On(90, 60), Call::On(70, 64)]
        );
        assert_eq!(
            step(&mut held, &[(64, 70), (67, 50)]),
            vec![Call::Off(0, 60), Call::On(50, 67)],
            "the pitch that stays is untouched"
        );
        assert_eq!(
            step(&mut held, &[(64, 99), (67, 50)]),
            vec![],
            "no retrigger"
        );
        assert_eq!(
            step(&mut held, &[]),
            vec![Call::Off(0, 64), Call::Off(0, 67)]
        );
        assert!(held.is_empty());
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
        assert_eq!(first_automation_placement(&app, placed), Some(6.0));
        assert_eq!(first_automation_placement(&app, unplaced), None);
    }
}

/// The editors' Space with and without a loop range, on the fake backend.
#[cfg(test)]
mod editor_space_tests {
    use super::*;
    use crate::audio_backend::fake::{FakeBackend, FakeDriver};
    use crate::loop_range::LoopRange;

    fn app_on_fake() -> (SlimphonicApp, FakeDriver) {
        let (backend, driver) = FakeBackend::new((48_000, 48_000));
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        (
            SlimphonicApp::new(egui::Context::default(), Some(engine), None),
            driver,
        )
    }

    fn engine_playhead(app: &SlimphonicApp) -> f32 {
        app.audio.as_ref().unwrap().playhead_beats()
    }

    fn set_range(app: &mut SlimphonicApp, start: f32, end: f32) {
        app.song_loop.range = LoopRange::new(start, end);
    }

    /// Space, then a block: where the song plays from.
    fn space_plays_from(
        app: &mut SlimphonicApp,
        driver: &FakeDriver,
        space: impl Fn(&mut SlimphonicApp),
    ) -> f32 {
        space(app);
        assert!(app.playing, "Space plays");
        assert!(app.clip_preview.is_none());
        let from = app.playhead_beats;
        assert!(driver.pump(256));
        let heard = engine_playhead(app);
        assert!(heard >= from && heard < from + 0.1, "{heard} from {from}");
        from
    }

    /// Space while playing is the Stop button: the playhead goes back to the
    /// start position, which stays. Leaves the transport stopped.
    fn space_stops(
        app: &mut SlimphonicApp,
        driver: &FakeDriver,
        space: impl Fn(&mut SlimphonicApp),
    ) {
        let start_position = app.transport_start.start_beat;
        assert!(driver.pump(256));
        space(app);
        assert!(!app.playing, "Space stops");
        assert!(driver.pump(256));
        assert_eq!(engine_playhead(app), start_position, "back at the start");
        assert_eq!(app.transport_start.start_beat, start_position);
    }

    /// Checks one editor's Space for a placed clip: with a range, stopped,
    /// it plays from the range start (the start position untouched);
    /// playing, it stops; without a range it plays from `placed_at`.
    fn check_placed(
        app: &mut SlimphonicApp,
        driver: &FakeDriver,
        placed_at: f32,
        space: impl Fn(&mut SlimphonicApp) + Copy,
    ) {
        app.click_ruler_at(2.0);
        set_range(app, 16.0, 24.0);
        assert_eq!(
            space_plays_from(app, driver, space),
            16.0,
            "the range start"
        );
        assert_eq!(
            app.transport_start.start_beat, 2.0,
            "the start position stays"
        );
        space_stops(app, driver, space);
        // Stopped: Space plays it from its start again.
        assert_eq!(space_plays_from(app, driver, space), 16.0);
        space_stops(app, driver, space);

        app.song_loop.range = None;
        assert_eq!(
            space_plays_from(app, driver, space),
            placed_at,
            "today's seek"
        );
        space_stops(app, driver, space);
    }

    /// The Sample editor: the same rule, through a key press in its window.
    #[test]
    fn sample_editor_space() {
        let (mut app, driver) = app_on_fake();
        let track = app.add_track(crate::InstrumentKind::Sample);
        let dir = test_tmp::TestDir::new("sample_editor_space");
        wav_writer::write_wav_f32(&dir.join("a.wav"), 1, 48_000, &[0.5; 48_000]).unwrap();
        app.create_sample_instance(track, &dir.join("a.wav"), 6.0);
        let id = app.tracks[track].sample_instances[0].id;
        app.open_editor(crate::editor_window::EditorWindow::Sample(id));
        check_placed(&mut app, &driver, 6.0, |app| {
            let ctx = crate::fonts::context();
            crate::headless_frame::draw_viewports_in_the_frame(&ctx);
            let mut input = egui::RawInput::default();
            (input.events).push(crate::ui::panel_probe::key_press(egui::Key::Space));
            let draw = |ui: &mut egui::Ui| app.draw_sample_editor_window(ui.ctx());
            crate::headless_frame::run_frame(&ctx, input, draw);
        });
    }

    /// The automation clip editor: the same rule; unplaced and without a
    /// range it plays from the song start, as before.
    #[test]
    fn automation_editor_space() {
        let (mut app, driver) = app_on_fake();
        let track = app.add_automation_track();
        let clip = app.create_automation_clip(4.0);
        app.create_automation_instance(track, clip, 6.0);
        check_placed(&mut app, &driver, 6.0, |app| {
            app.toggle_song_from_automation_clip(clip)
        });

        let unplaced = app.create_automation_clip(4.0);
        app.stop_all();
        app.click_ruler_at(3.0);
        let space = |app: &mut SlimphonicApp| app.toggle_song_from_automation_clip(unplaced);
        assert_eq!(space_plays_from(&mut app, &driver, space), 0.0);
        space_stops(&mut app, &driver, space);
        set_range(&mut app, 16.0, 24.0);
        assert_eq!(space_plays_from(&mut app, &driver, space), 16.0);
    }

    /// An unplaced clip previews alone on Space, range or not (the song
    /// wouldn't play it); Ctrl+Space previews a placed clip with a range.
    #[test]
    fn unplaced_clips_and_ctrl_space_preview() {
        let (mut app, _driver) = app_on_fake();
        let idx = app.add_track(InstrumentKind::Sampler);
        let unplaced = app.create_midi_clip(Some(idx));
        let placed = app.create_midi_clip(Some(idx));
        app.create_midi_instance(idx, placed, 4.0);
        set_range(&mut app, 16.0, 24.0);

        // An unplaced clip has no resolved track: nothing to play through.
        app.toggle_clip_play(unplaced);
        assert!(!app.playing, "an unplaced clip never plays the song");
        assert!(app.clip_play.is_none());

        app.toggle_clip_preview(placed);
        assert!(!app.playing);
        assert_eq!(app.clip_preview.as_ref().map(|p| p.clip_id), Some(placed));
        app.toggle_clip_preview(placed);
        assert!(app.clip_preview.is_none());
    }
}

#[cfg(test)]
mod strip_key_tests {
    use super::step_strip_key;
    use crate::live_events::LiveEvent::{NoteOff, NoteOn};

    #[test]
    fn a_strip_key_presses_glides_and_releases_on_its_track() {
        let track = crate::audio::TrackHandle::new(1);
        let mut held = None;
        let mut step = |wanted| {
            step_strip_key(&mut held, &track, wanted);
            std::iter::from_fn(|| track.pop_live_event()).collect::<Vec<_>>()
        };
        let on = |note| NoteOn {
            note,
            velocity: 100,
            channel: 0,
        };
        assert_eq!(step(Some(60)), vec![on(60)]);
        assert_eq!(step(Some(60)), vec![], "holding is silent");
        assert_eq!(
            step(Some(62)),
            vec![
                NoteOff {
                    note: 60,
                    channel: 0
                },
                on(62)
            ]
        );
        assert_eq!(
            step(None),
            vec![NoteOff {
                note: 62,
                channel: 0
            }]
        );
    }
}

/// The audition plays what the song would: performed, swung, looped, with expressions.
#[cfg(test)]
mod audition_performance_tests {
    use super::*;
    use crate::live_events::LiveEvent;
    use crate::midi_clip::{MidiNote, NoteExpressionKind, DEFAULT_RELEASE_VELOCITY};

    /// A clip with a beat-long note at each of `starts` (pitch 60 + index, velocity 100),
    /// placed at bar 1 of a new Sampler track, its audition started at `ui_time` 100.
    fn auditioned(starts: &[f32]) -> (SlimphonicApp, u64) {
        let mut app = SlimphonicApp::for_test();
        let track = app.add_track(InstrumentKind::Sampler);
        let clip = app.create_midi_clip(Some(track));
        clip_mut(&mut app, clip).notes = starts
            .iter()
            .enumerate()
            .map(|(i, &start_beat)| MidiNote {
                id: i as u64 + 1,
                note: 60 + i as u8,
                start_beat,
                length_beats: 1.0,
                velocity: 100,
                release_velocity: DEFAULT_RELEASE_VELOCITY,
                expressions: Vec::new(),
            })
            .collect::<Vec<_>>()
            .into();
        app.create_midi_instance(track, clip, 0.0);
        app.ui_time = 100.0;
        app.start_clip_preview(clip);
        (app, clip)
    }

    fn clip_mut(app: &mut SlimphonicApp, clip: u64) -> &mut MidiClip {
        app.midi_library.iter_mut().find(|c| c.id == clip).unwrap()
    }

    fn events(app: &SlimphonicApp) -> Vec<LiveEvent> {
        let handle = &app.clip_preview.as_ref().unwrap().handles[0];
        std::iter::from_fn(|| handle.pop_live_event()).collect()
    }

    fn step(app: &mut SlimphonicApp, secs: f64) {
        app.ui_time += secs;
        app.step_clip_preview(&egui::Context::default());
    }

    fn sounding(app: &SlimphonicApp) -> Vec<u8> {
        let preview = app.clip_preview.as_ref().unwrap();
        preview.sounding.iter().map(|s| s.pitch).collect()
    }

    fn builds() -> usize {
        ALONE_BUILDS.with(|b| b.get())
    }

    /// Every event the audition queued, with whether it bypasses the MIDI effects.
    fn bypassing_events(app: &SlimphonicApp) -> Vec<(LiveEvent, bool)> {
        let handle = &app.clip_preview.as_ref().unwrap().handles[0];
        std::iter::from_fn(|| handle.pop_live_event_timed())
            .map(|(event, _, source)| (event, source.bypass_midi_effects))
            .collect()
    }

    #[test]
    fn the_audition_of_a_clip_that_skips_midi_effects_sends_on_expression_and_off_around_the_chain()
    {
        for bypass in [true, false] {
            let (mut app, clip) = auditioned(&[0.0]);
            let clip = clip_mut(&mut app, clip);
            if bypass {
                clip.skips_midi_effects = true;
            }
            let mut notes = Vec::clone(&clip.notes);
            notes[0].set_expression(NoteExpressionKind::Pan, 0.5);
            clip.notes = notes.into();
            step(&mut app, 0.0);
            // A beat at 120 BPM is half a second: the note ends.
            step(&mut app, 0.6);
            let events = bypassing_events(&app);
            assert!(
                matches!(
                    events.as_slice(),
                    [
                        (LiveEvent::NoteOn { .. }, _),
                        (LiveEvent::NoteExpression { .. }, _),
                        (LiveEvent::NoteOffVelocity { .. }, _),
                    ]
                ),
                "{events:?}"
            );
            assert!(
                events.iter().all(|&(_, flagged)| flagged == bypass),
                "bypass {bypass}: {events:?}"
            );
        }
    }

    #[test]
    fn the_audition_plays_the_performed_velocity() {
        let (mut app, clip) = auditioned(&[0.0]);
        clip_mut(&mut app, clip).performance.velocity.offset = -20;
        step(&mut app, 0.0);
        assert_eq!(events(&app), [LiveEvent::note_on(60, 80, 0)]);
    }

    #[test]
    fn a_swung_song_swings_the_audition() {
        // An off-sixteenth: at 75 % swing it plays at 0.375.
        let (mut app, _) = auditioned(&[0.25]);
        app.swing = crate::swing::Swing::STRAIGHT.with_amount(75.0).unwrap();
        step(&mut app, 0.15);
        assert!(sounding(&app).is_empty(), "not yet at 0.3");
        step(&mut app, 0.05);
        assert_eq!(sounding(&app), vec![60], "sounding at 0.4");
    }

    /// A one-bar loop with a note at its start (panned) and one in its last half beat
    /// (with pressure): the wrap frame plays the tail with its expression and releases it,
    /// then the loop start's note again with its own.
    #[test]
    fn the_audition_still_loops_and_sends_expressions_for_the_tail_and_the_loop_start_after_a_wrap()
    {
        let (mut app, clip) = auditioned(&[0.0, 2.0, 3.75]);
        let c = clip_mut(&mut app, clip);
        (c.loop_start, c.loop_end) = (0.0, 4.0);
        let mut notes = Vec::clone(&c.notes);
        notes[0].set_expression(NoteExpressionKind::Pan, 0.5);
        notes[2].set_expression(NoteExpressionKind::Pressure, 0.25);
        c.notes = notes.into();
        // Half a beat a frame: 3.5 is the last frame before the wrap.
        step(&mut app, 0.0);
        for _ in 0..7 {
            step(&mut app, 0.25);
        }
        events(&app);
        step(&mut app, 0.25);
        assert_eq!(
            events(&app),
            [
                LiveEvent::note_on(62, 100, 0),
                LiveEvent::NoteExpression {
                    note: 62,
                    kind: NoteExpressionKind::Pressure,
                    value: 0.25,
                    channel: 0
                },
                LiveEvent::note_off_velocity(62, DEFAULT_RELEASE_VELOCITY, 0),
                LiveEvent::note_on(60, 100, 0),
                LiveEvent::NoteExpression {
                    note: 60,
                    kind: NoteExpressionKind::Pan,
                    value: 0.5,
                    channel: 0
                },
            ]
        );
        // The cycle goes on: the note at beat 2 sounds again.
        for _ in 0..4 {
            step(&mut app, 0.25);
        }
        assert_eq!(sounding(&app), vec![61]);
    }

    #[test]
    fn a_quiet_frame_rebuilds_nothing_and_a_settings_or_swing_change_rebuilds() {
        let (mut app, clip) = auditioned(&[0.0, 1.0]);
        step(&mut app, 0.0);
        let first = builds();
        assert_eq!(first, 1);
        step(&mut app, 0.1);
        step(&mut app, 0.1);
        assert_eq!(builds(), first, "quiet frames");
        clip_mut(&mut app, clip).performance.velocity.offset = 5;
        step(&mut app, 0.1);
        assert_eq!(builds(), first + 1, "a performance setting");
        app.swing = crate::swing::Swing::STRAIGHT.with_amount(60.0).unwrap();
        step(&mut app, 0.1);
        assert_eq!(builds(), first + 2, "the swing");
        step(&mut app, 0.1);
        assert_eq!(builds(), first + 2);
    }

    /// The velocities of the audition's notes for the cycle it plays now.
    fn cycle_velocities(app: &SlimphonicApp) -> Vec<u8> {
        let preview = app.clip_preview.as_ref().unwrap();
        preview
            .notes
            .notes
            .iter()
            .map(|n| n.note.velocity)
            .collect()
    }

    /// A one-bar loop with Humanize's Velocity at its maximum, auditioned through one wrap:
    /// the second cycle's velocities against the first's.
    fn two_cycles(vary_per_pass: bool) -> (Vec<u8>, Vec<u8>) {
        let (mut app, clip) = auditioned(&[0.0, 1.0, 2.0, 3.0]);
        let c = clip_mut(&mut app, clip);
        (c.loop_start, c.loop_end) = (0.0, 4.0);
        let p = &mut c.performance;
        p.enabled = true;
        p.vary_per_pass = vary_per_pass;
        p.humanize.velocity = *crate::midi_performance::HUMANIZE_VELOCITY.end();
        step(&mut app, 0.0);
        let first = cycle_velocities(&app);
        // Half a beat a frame at 120 BPM: the eighth frame wraps.
        for _ in 0..8 {
            step(&mut app, 0.25);
        }
        (first, cycle_velocities(&app))
    }

    #[test]
    fn with_vary_per_pass_on_the_auditions_second_loop_cycle_differs_from_the_first() {
        let (first, second) = two_cycles(true);
        assert_eq!(first.len(), 4);
        assert_ne!(first, second);
    }

    #[test]
    fn with_vary_per_pass_off_the_auditions_loop_cycles_are_equal() {
        let (first, second) = two_cycles(false);
        assert_eq!(first, second);
    }
}
