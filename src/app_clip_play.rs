//! Clip play: Space in a focused piano roll plays the clip's play range
//! in a loop until Stop. Where the placement plays the content the song
//! plays (the engine loops the mapped span); where it does not, the clip's
//! own notes sound by wall clock on its track and the song stays parked
//! at the end of the audible part.

use std::sync::Arc;

use eframe::egui;

use crate::app_clip_preview::{release_all, release_ended, start_notes, AloneNotes, AloneWindow};
use crate::clip_time::ClipTime;
use crate::{audio, SlimphonicApp};

/// Smallest clip a range may be played over, for a clip with no notes.
const MIN_PLAY_BEATS: f32 = 0.25;
/// A note a hair before the cursor still counts as at it, so one at the
/// range start fires after a wrap.
const EPS: f32 = 1e-4;
/// Longest wall-clock step, so a stalled frame does not skip notes.
const MAX_STEP_SECS: f64 = 0.5;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum ClipPlayMode {
    /// The song transport plays the content.
    SongDriven,
    /// The clip's notes sound by wall clock; the song is parked.
    MidiOnly,
}

/// One running clip play (`SlimphonicApp::clip_play`).
pub(crate) struct ClipPlay {
    pub(crate) clip_id: u64,
    /// The clip's placement as it was at the start.
    time: ClipTime,
    /// Clip-local beats played in a loop.
    pub(crate) range: (f32, f32),
    /// Clip-local beats.
    pub(crate) cursor: f32,
    pub(crate) mode: ClipPlayMode,
    /// Where Play began: Stop puts the editor's playhead back here.
    start_cursor: f32,
    /// The song beats the engine loops while song-driven.
    span: Option<(f32, f32)>,
    /// The range reaches outside the audible content on either side, so
    /// the pass must end in the MIDI-only stretch, not in an engine wrap.
    stop_at_end: bool,
    handles: Vec<Arc<audio::TrackHandle>>,
    sounding: Vec<crate::app_clip_preview::SoundingNote>,
    /// `SlimphonicApp::ui_time` of the last step.
    last_time: f64,
    /// Clip notes starting at or before this beat were already fired.
    fired_to: f32,
    /// The clip's performed, swung notes on `time`'s content axis, for the MIDI-only stretch.
    notes: AloneNotes,
}

impl ClipPlay {
    /// The engine's span and whether it stops there instead of wrapping.
    pub(crate) fn engine_span(&self) -> Option<(f32, f32)> {
        self.span
    }

    pub(crate) fn stops_at_end(&self) -> bool {
        self.stop_at_end
    }
}

/// Where the editor shows a clip-play `cursor`: past a loop's end it starts over at the
/// loop's start, as the notes it plays there do (`expand_notes`).
fn shown_cursor(cursor: f32, looped: Option<crate::midi_clip::LoopRegion>) -> f32 {
    match looped {
        Some(r) if cursor >= r.end => r.start + (cursor - r.start).rem_euclid(r.end - r.start),
        _ => cursor,
    }
}

/// The song beats the engine loops for `range` and whether the pass must end in the MIDI-only
/// stretch instead of an engine wrap (the range reaches outside the audible content).
fn loop_geometry(time: &ClipTime, range: (f32, f32)) -> (Option<(f32, f32)>, bool) {
    let span = time.song_span(range);
    let stop_at_end = span.is_some()
        && time
            .audible()
            .is_some_and(|a| range.1 > a.1 || range.0 < a.0);
    (span, stop_at_end)
}

impl SlimphonicApp {
    /// Space in a piano roll or a generator window: anything playing is
    /// stopped (the Stop button); else this clip's play range plays from
    /// the editor's playhead.
    pub(crate) fn toggle_clip_play(&mut self, clip_id: u64) {
        let counting_in = self.audio.as_ref().is_some_and(|a| a.is_counting_in());
        if self.playing || counting_in || self.clip_preview.is_some() || self.clip_play.is_some() {
            self.stop_all();
        } else {
            self.start_clip_play(clip_id);
        }
    }

    fn start_clip_play(&mut self, clip_id: u64) {
        let bar = self.bar_beats();
        let Some(clip) = self.midi_library.iter().find(|c| c.id == clip_id) else {
            return;
        };
        let time = ClipTime::resolve(
            &self.tracks,
            &self.midi_library,
            clip_id,
            clip.editor_instance,
            bar,
        );
        let range = clip
            .play_range
            .unwrap_or((0.0, time.natural_length.max(MIN_PLAY_BEATS)));
        let playhead = clip.editor_playhead;
        if range.1 <= range.0 {
            return;
        }
        let Some(track_id) = self.resolved_preview_track_id(clip_id) else {
            return;
        };
        let cursor = if (range.0..range.1).contains(&playhead) {
            playhead
        } else {
            range.0
        };
        let (span, stop_at_end) = loop_geometry(&time, range);
        let play = ClipPlay {
            clip_id,
            time,
            range,
            cursor,
            mode: ClipPlayMode::MidiOnly,
            start_cursor: cursor,
            span,
            stop_at_end,
            handles: self.note_sink_handles(track_id),
            sounding: Vec::new(),
            last_time: self.ui_time,
            fired_to: cursor - EPS,
            notes: AloneNotes::default(),
        };
        self.clip_play_parked = None;
        self.clip_play = Some(play);
        if let Some(audio) = &self.audio {
            self.push_song_loop(audio);
        }
        if let Some(song_beat) = time.content_to_song(cursor) {
            self.enter_song_driven(song_beat);
        }
    }

    /// The song takes over at `song_beat`: seek, play, no count-in.
    fn enter_song_driven(&mut self, song_beat: f32) {
        let Some(play) = &mut self.clip_play else {
            return;
        };
        release_all(&play.handles, &mut play.sounding);
        play.mode = ClipPlayMode::SongDriven;
        if let Some(audio) = &self.audio {
            audio.seek(song_beat);
            self.playhead_beats = song_beat;
            if !self.playing {
                self.begin_playing();
            }
        }
    }

    /// A click on an editor's ruler while something plays: what plays for `clip_id` moves to
    /// content beat `beat`. An audition and a MIDI-only clip play restart their cursor there
    /// (held notes released, as `start_clip_play` begins with none); the song, or a
    /// song-driven clip play, seeks like a Tracks ruler click but leaves the song's start
    /// position alone; a clip play's Stop returns to the click. `song` is where the clip's
    /// placement plays `beat`, if it does; a song-driven clip play given a beat outside its
    /// placement goes on MIDI only.
    pub(crate) fn seek_editor_to(&mut self, clip_id: u64, beat: f32, song: Option<f32>) {
        let now = self.ui_time;
        if let Some(p) = self
            .clip_preview
            .as_mut()
            .filter(|p| p.clip_id == clip_id && p.placed.is_none())
        {
            release_all(&p.handles, &mut p.sounding);
            p.loop_start_time =
                now - f64::from(crate::time::seconds_at_beat_f32(beat, self.tempo_bpm));
            p.cursor_beat = beat - 0.001;
            return;
        }
        if let Some(play) = self.clip_play.as_mut().filter(|p| p.clip_id == clip_id) {
            if !(play.range.0..play.range.1).contains(&beat) {
                return;
            }
            // Stop puts the editor's playhead back at the start cursor: the click.
            play.start_cursor = beat;
            let song = play.time.content_to_song(beat);
            match (song, play.mode) {
                (Some(song), ClipPlayMode::SongDriven) => self.seek_transport(song),
                (None, ClipPlayMode::SongDriven) => self.park_midi_only(beat),
                (song, ClipPlayMode::MidiOnly) => {
                    release_all(&play.handles, &mut play.sounding);
                    play.cursor = beat;
                    play.fired_to = beat - EPS;
                    play.last_time = now;
                    if let Some(song) = song {
                        self.enter_song_driven(song);
                    }
                }
            }
            return;
        }
        // Another clip's window while a clip play runs has no say over the song.
        if !self.playing || self.clip_play.is_some() {
            return;
        }
        if let Some(song) = song {
            self.seek_transport(song);
        }
    }

    /// Ends clip play, if it runs: its notes released, the engine back to
    /// wrapping, the editor's playhead where Play began. The song
    /// transport is left alone (`stop_all` stops it).
    pub(crate) fn stop_clip_play(&mut self) {
        // Groovebox Play is clip play's sibling: every path that ends one ends both.
        self.stop_groovebox_play();
        let Some(mut play) = self.clip_play.take() else {
            return;
        };
        release_all(&play.handles, &mut play.sounding);
        if let Some(audio) = &self.audio {
            audio.set_stop_at_loop_end(false);
        }
        if let Some(clip) = self.midi_library.iter_mut().find(|c| c.id == play.clip_id) {
            clip.editor_playhead = play.start_cursor;
        }
        self.clip_play_parked = Some(play.clip_id);
    }

    /// A Stop with no clip play running, right after one ended: the
    /// editor's playhead goes on to the range start, or bar 1 (the
    /// transport's second Stop).
    pub(crate) fn stop_clip_play_again(&mut self) {
        if self.clip_play.is_some() {
            return;
        }
        let Some(id) = self.clip_play_parked.take() else {
            return;
        };
        if let Some(clip) = self.midi_library.iter_mut().find(|c| c.id == id) {
            clip.editor_playhead = clip.play_range.map_or(0.0, |r| r.0);
        }
    }

    /// The clip clip play runs on and where it is in that clip's own
    /// beats, for the piano roll's playhead.
    pub(crate) fn clip_play_cursor(&self) -> Option<(u64, f32)> {
        let play = self.clip_play.as_ref()?;
        let looped = self
            .midi_library
            .iter()
            .find(|c| c.id == play.clip_id)
            .and_then(|c| c.loop_region());
        Some((play.clip_id, shown_cursor(play.cursor, looped)))
    }

    /// The song span the first open piano roll with a play range plays
    /// of it, for the Tracks ruler's second band.
    pub(crate) fn open_play_range_band(&self) -> Option<(f32, f32)> {
        let bar = self.bar_beats();
        self.midi_library.iter().find_map(|clip| {
            let range = clip.play_range.filter(|_| clip.show_piano_roll)?;
            let time = ClipTime::resolve(
                &self.tracks,
                &self.midi_library,
                clip.id,
                clip.editor_instance,
                bar,
            );
            time.song_span(range)
        })
    }

    /// Once a frame: follows the song while it plays the content, and
    /// plays the rest by wall clock.
    pub(crate) fn step_clip_play(&mut self, ctx: &egui::Context) {
        let Some(play) = &self.clip_play else {
            return;
        };
        let gone = !self.midi_library.iter().any(|c| c.id == play.clip_id);
        if gone {
            self.stop_all();
            return;
        }
        crate::ui::pace::keep_moving(ctx, crate::ui::pace::Pace::Motion);
        self.follow_clip_length();
        if self
            .clip_play
            .as_ref()
            .is_some_and(|p| p.mode == ClipPlayMode::SongDriven)
        {
            self.follow_song();
        }
        if self
            .clip_play
            .as_ref()
            .is_some_and(|p| p.mode == ClipPlayMode::MidiOnly)
        {
            self.step_midi_only();
        }
    }

    /// A play with no range of its own loops the whole clip, so the loop grows (or shrinks)
    /// with the clip while notes are added (or deleted). A cursor left past a shorter end
    /// starts over at the range start, as at a normal loop end.
    fn follow_clip_length(&mut self) {
        let bar = self.bar_beats();
        let Some(play) = &self.clip_play else {
            return;
        };
        let Some(clip) = self.midi_library.iter().find(|c| c.id == play.clip_id) else {
            return;
        };
        if clip.play_range.is_some() {
            return;
        }
        let time = ClipTime::resolve(
            &self.tracks,
            &self.midi_library,
            play.clip_id,
            clip.editor_instance,
            bar,
        );
        let range = (0.0, time.natural_length.max(MIN_PLAY_BEATS));
        if range == play.range {
            return;
        }
        let (span, stop_at_end) = loop_geometry(&time, range);
        let Some(play) = &mut self.clip_play else {
            return;
        };
        play.time = time;
        play.range = range;
        play.span = span;
        play.stop_at_end = stop_at_end;
        let past_end = play.cursor >= range.1;
        if past_end {
            release_all(&play.handles, &mut play.sounding);
            play.cursor = range.0;
            play.fired_to = range.0 - EPS;
            play.last_time = self.ui_time;
        }
        let restart = past_end
            .then(|| play.time.content_to_song(range.0))
            .flatten();
        if let Some(audio) = &self.audio {
            self.push_song_loop(audio);
        }
        if let Some(song_beat) = restart {
            self.enter_song_driven(song_beat);
        }
    }

    /// Song-driven: the cursor is where the song is; when the engine has
    /// stopped itself at the end of the span, the rest is MIDI only.
    fn follow_song(&mut self) {
        let Some(audio) = &self.audio else {
            return;
        };
        let (playing, playhead) = (audio.is_playing(), audio.playhead_beats());
        let Some(play) = &mut self.clip_play else {
            return;
        };
        if playing {
            if let Some(content) = play.time.song_to_content(playhead) {
                play.cursor = content;
            }
            return;
        }
        let hi = play
            .range
            .1
            .min(play.time.audible().map_or(play.range.1, |a| a.1));
        self.park_midi_only(hi);
    }

    /// A song-driven clip play goes on MIDI only with its cursor at `cursor`: the song stops
    /// with its playhead exactly on the span's end and the instruments reset.
    fn park_midi_only(&mut self, cursor: f32) {
        let Some(play) = &mut self.clip_play else {
            return;
        };
        let Some((_, span_end)) = play.span else {
            return;
        };
        play.mode = ClipPlayMode::MidiOnly;
        play.cursor = cursor;
        play.fired_to = cursor - EPS;
        play.last_time = self.ui_time;
        self.stop_transport_at(span_end);
    }

    /// MIDI only: the cursor advances with the wall clock at the song's
    /// tempo, the clip's notes sound on its track, the range end wraps to
    /// its start, and the song resumes where the placement plays again.
    fn step_midi_only(&mut self) {
        let now = self.ui_time;
        let Some(clip) = self
            .clip_play
            .as_ref()
            .and_then(|p| self.midi_library.iter().find(|c| c.id == p.clip_id))
        else {
            return;
        };
        let Some(mut play) = self.clip_play.take() else {
            return;
        };
        // A repeating placement plays its unrolled loop; otherwise every written note
        // sounds once at its content beat, past a loop end too.
        let axis = if play.time.repeats() {
            AloneWindow {
                window: play.time.natural_length,
                region: clip.loop_region(),
                first_pass: play.notes.first_pass,
            }
        } else {
            AloneWindow {
                window: play.time.natural_length.max(play.range.1),
                region: None,
                first_pass: play.notes.first_pass,
            }
        };
        self.refresh_alone_notes(&mut play.notes, clip, axis);
        let dt = (now - play.last_time).clamp(0.0, MAX_STEP_SECS) as f32;
        play.last_time = now;
        let old = play.cursor;
        let mut new = old + crate::time::beat_at_seconds_f32(dt, self.tempo_bpm.max(1.0));
        let wrapped = new >= play.range.1;
        let audible = play.time.audible();
        // The song takes over at the audible start when the cursor crosses
        // it; its own notes play from there.
        let entry = audible.filter(|a| !wrapped && old < a.0 && new >= a.0 && new < a.1);
        let fire_to = if wrapped {
            play.range.1 - EPS
        } else if let Some(a) = entry {
            a.0 - EPS
        } else {
            new
        };
        release_ended(&play.handles, &mut play.sounding, fire_to);
        let from = play.fired_to;
        start_notes(&play.handles, &mut play.sounding, &play.notes.notes, |s| {
            s > from && s <= fire_to
        });
        play.fired_to = fire_to;
        let resume = if wrapped {
            release_all(&play.handles, &mut play.sounding);
            // The next play of the range draws as the next passes.
            play.notes.wrapped(clip, axis);
            let axis = AloneWindow {
                first_pass: play.notes.first_pass,
                ..axis
            };
            self.refresh_alone_notes(&mut play.notes, clip, axis);
            new = play.range.0;
            play.fired_to = new - EPS;
            let song = play.time.content_to_song(new);
            if song.is_none() {
                // The pass restarts with the notes at the range start.
                let from = new - EPS;
                start_notes(&play.handles, &mut play.sounding, &play.notes.notes, |s| {
                    s > from && s <= new
                });
                play.fired_to = new;
            }
            song
        } else if let Some(a) = entry {
            new = a.0;
            play.time.content_to_song(a.0)
        } else {
            None
        };
        play.cursor = new;
        self.clip_play = Some(play);
        if let Some(song_beat) = resume {
            self.enter_song_driven(song_beat);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio_backend::fake::{FakeBackend, FakeDriver};
    use crate::clip_placement::PlacementLength;
    use crate::midi_clip::MidiNote;
    use crate::InstrumentKind;

    /// 24000 frames are one beat at 120 BPM and 48 kHz.
    const BEAT: usize = 24_000;

    fn app_on_fake() -> (SlimphonicApp, FakeDriver, egui::Context) {
        let (backend, driver) = FakeBackend::new((48_000, 48_000));
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        let ctx = egui::Context::default();
        let app = SlimphonicApp::new(ctx.clone(), Some(engine), None);
        (app, driver, ctx)
    }

    /// A clip with one note at each of `starts` (pitch 60 + index, a beat
    /// long), placed on a new track at `at` with `length` (clip beats).
    fn placed_clip(
        app: &mut SlimphonicApp,
        starts: &[f32],
        at: f32,
        length: PlacementLength,
    ) -> u64 {
        let track = app.add_track(InstrumentKind::Sampler);
        let clip = app.create_midi_clip(Some(track));
        app.midi_library
            .iter_mut()
            .find(|c| c.id == clip)
            .unwrap()
            .notes = starts
            .iter()
            .enumerate()
            .map(|(i, &start_beat)| MidiNote {
                id: i as u64 + 1,
                note: 60 + i as u8,
                start_beat,
                length_beats: 1.0,
                velocity: 100,
                release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
                expressions: Vec::new(),
            })
            .collect::<Vec<_>>()
            .into();
        app.create_midi_instance(track, clip, at);
        app.tracks[track].midi_instances[0].length = length;
        clip
    }

    fn set_range(app: &mut SlimphonicApp, clip: u64, range: Option<(f32, f32)>) {
        let clip = app.midi_library.iter_mut().find(|c| c.id == clip).unwrap();
        clip.play_range = range;
        clip.show_piano_roll = true;
    }

    fn sounding(app: &SlimphonicApp) -> Vec<u8> {
        let play = app.clip_play.as_ref().unwrap();
        let mut pitches: Vec<u8> = play.sounding.iter().map(|s| s.pitch).collect();
        pitches.sort_unstable();
        pitches
    }

    /// Runs the wall clock `secs` forward in steps, one frame each.
    fn advance(app: &mut SlimphonicApp, ctx: &egui::Context, secs: f64) {
        for _ in 0..(secs / 0.25) as usize {
            app.ui_time += 0.25;
            app.step_clip_play(ctx);
        }
    }

    /// Bram's example: a six-bar clip cropped to bars 1-4 at song bar 9,
    /// played over bars 3-6.
    #[test]
    fn a_range_past_the_cropped_end_plays_the_song_then_the_clip_alone_then_the_song_again() {
        let (mut app, driver, ctx) = app_on_fake();
        // Notes in bar 1, bar 5 and bar 6; the clip is 24 beats.
        let clip = placed_clip(
            &mut app,
            &[0.0, 16.0, 20.0],
            32.0,
            PlacementLength::Pinned(16.0),
        );
        set_range(&mut app, clip, Some((8.0, 24.0)));
        app.ui_time = 100.0;

        app.toggle_clip_play(clip);
        let play = app.clip_play.as_ref().unwrap();
        assert_eq!(play.mode, ClipPlayMode::SongDriven);
        assert_eq!(play.cursor, 8.0);
        assert!(app.playing);
        assert_eq!(app.playhead_beats, 40.0, "song bar 9 plus two bars");
        assert_eq!(
            app.audio.as_ref().unwrap().loop_push(),
            ((40.0, 48.0), true),
            "song bars 11..13, stopping at the end"
        );

        // Past the span end (4 s of song, 8 beats).
        for _ in 0..9 {
            assert!(driver.pump(BEAT));
        }
        app.step_clip_play(&ctx);
        let play = app.clip_play.as_ref().unwrap();
        assert_eq!(play.mode, ClipPlayMode::MidiOnly);
        assert_eq!(play.cursor, 16.0, "the cropped end, four bars in");
        assert!(!app.audio.as_ref().unwrap().is_playing());
        assert_eq!(app.audio.as_ref().unwrap().playhead_beats(), 48.0, "parked");
        assert_eq!(sounding(&app), vec![61], "the bar-5 note starts at once");

        // Two seconds are four beats: the bar-6 note.
        advance(&mut app, &ctx, 2.0);
        assert_eq!(app.clip_play.as_ref().unwrap().cursor, 20.0);
        assert_eq!(sounding(&app), vec![62]);
        assert!(!app.audio.as_ref().unwrap().is_playing(), "still parked");

        // Four beats more reach the range end: back to bar 3 with the song.
        advance(&mut app, &ctx, 2.0);
        let play = app.clip_play.as_ref().unwrap();
        assert_eq!(play.mode, ClipPlayMode::SongDriven);
        assert_eq!(play.cursor, 8.0);
        assert!(app.playing);
        assert_eq!(app.playhead_beats, 40.0);
        assert!(sounding(&app).is_empty());
    }

    /// With no range the clip plays from the editor's playhead to its end
    /// and the engine wraps it.
    #[test]
    fn without_a_range_the_whole_placement_loops_by_the_engines_own_wrap() {
        let (mut app, _driver, _ctx) = app_on_fake();
        let clip = placed_clip(&mut app, &[15.0], 8.0, PlacementLength::FollowsClip);
        let c = app.midi_library.iter_mut().find(|c| c.id == clip).unwrap();
        c.show_piano_roll = true;
        c.editor_playhead = 4.0;

        app.toggle_clip_play(clip);
        let play = app.clip_play.as_ref().unwrap();
        assert_eq!(play.range, (0.0, 16.0));
        assert_eq!(play.mode, ClipPlayMode::SongDriven);
        assert_eq!(app.playhead_beats, 12.0, "bar 2 of the clip");
        assert_eq!(
            app.audio.as_ref().unwrap().loop_push(),
            ((8.0, 24.0), false)
        );
    }

    /// A range the placement does not play at all sounds the clip alone.
    #[test]
    fn a_range_outside_the_placement_sounds_the_clip_alone_and_wraps() {
        let (mut app, _driver, ctx) = app_on_fake();
        let clip = placed_clip(&mut app, &[8.0, 12.0], 0.0, PlacementLength::Pinned(4.0));
        set_range(&mut app, clip, Some((8.0, 16.0)));
        app.ui_time = 100.0;

        app.toggle_clip_play(clip);
        let play = app.clip_play.as_ref().unwrap();
        assert_eq!(play.mode, ClipPlayMode::MidiOnly);
        assert!(!app.playing, "the song stays stopped");
        assert!(!app.audio.as_ref().unwrap().loop_push().1);
        app.step_clip_play(&ctx);
        assert_eq!(sounding(&app), vec![60], "the note on the range start");
        advance(&mut app, &ctx, 2.0);
        assert_eq!(sounding(&app), vec![61]);
        advance(&mut app, &ctx, 2.0);
        let play = app.clip_play.as_ref().unwrap();
        assert_eq!(play.cursor, 8.0, "wrapped");
        assert_eq!(play.mode, ClipPlayMode::MidiOnly);
        assert_eq!(sounding(&app), vec![60], "the first note again");
        assert!(!app.playing);
    }

    #[test]
    fn a_ruler_seek_moves_the_playing_song_to_the_placement_plus_the_beat_and_keeps_the_start_position(
    ) {
        let (mut app, _driver, _ctx) = app_on_fake();
        let clip = placed_clip(&mut app, &[0.0], 8.0, PlacementLength::FollowsClip);
        app.begin_playing();
        let start = app.transport_start.start_beat;

        app.seek_editor_to(clip, 1.0, Some(9.0));
        assert_eq!(app.playhead_beats, 9.0);
        assert_eq!(app.transport_start.start_beat, start);
    }

    #[test]
    fn a_ruler_seek_moves_a_midi_only_clip_play_cursor_and_not_the_song() {
        let (mut app, _driver, ctx) = app_on_fake();
        let clip = placed_clip(&mut app, &[8.0, 10.0], 0.0, PlacementLength::Pinned(4.0));
        set_range(&mut app, clip, Some((8.0, 16.0)));
        app.ui_time = 100.0;
        app.toggle_clip_play(clip);
        app.step_clip_play(&ctx);
        assert_eq!(sounding(&app), vec![60]);

        app.seek_editor_to(clip, 10.0, None);
        let play = app.clip_play.as_ref().unwrap();
        assert_eq!((play.cursor, play.mode), (10.0, ClipPlayMode::MidiOnly));
        assert!(sounding(&app).is_empty(), "held notes let go");
        assert_eq!(app.playhead_beats, 0.0);
        assert!(!app.playing);
    }

    #[test]
    fn a_ruler_seek_during_a_song_driven_clip_play_follows_its_own_clip_only_and_stop_keeps_the_click(
    ) {
        // (click on the other clip, beat, song beat, mode, the song playhead, the editor
        // playhead after Stop)
        let rows = [
            (true, 1.0, Some(17.0), ClipPlayMode::SongDriven, 0.0, 0.0),
            (false, 6.0, None, ClipPlayMode::MidiOnly, 4.0, 6.0),
            (false, 2.0, Some(2.0), ClipPlayMode::SongDriven, 2.0, 2.0),
        ];
        for (other, beat, song, mode, engine, editor) in rows {
            let (mut app, _driver, _ctx) = app_on_fake();
            let clip = placed_clip(&mut app, &[0.0], 0.0, PlacementLength::Pinned(4.0));
            let b = placed_clip(&mut app, &[0.0], 16.0, PlacementLength::FollowsClip);
            set_range(&mut app, clip, Some((0.0, 8.0)));
            app.toggle_clip_play(clip);
            assert_eq!(
                app.clip_play.as_ref().unwrap().mode,
                ClipPlayMode::SongDriven
            );

            app.seek_editor_to(if other { b } else { clip }, beat, song);
            let play = app.clip_play.as_ref().unwrap();
            assert_eq!(play.mode, mode, "{beat}");
            assert_eq!(app.playhead_beats, engine, "{beat}");
            if mode == ClipPlayMode::MidiOnly {
                assert_eq!(play.cursor, beat);
            }
            app.stop_clip_play();
            let held = app.midi_library.iter().find(|c| c.id == clip).unwrap();
            assert_eq!(held.editor_playhead, editor, "{beat}");
        }
    }

    #[test]
    fn stop_puts_the_editor_playhead_back_where_play_began_and_a_second_stop_on_the_range_start() {
        let (mut app, _driver, _ctx) = app_on_fake();
        let clip = placed_clip(&mut app, &[0.0], 0.0, PlacementLength::FollowsClip);
        set_range(&mut app, clip, Some((4.0, 12.0)));
        app.midi_library[0].editor_playhead = 6.0;
        let editor_playhead = |app: &SlimphonicApp| app.midi_library[0].editor_playhead;

        app.toggle_clip_play(clip);
        app.midi_library[0].editor_playhead = 9.0;
        app.toggle_clip_play(clip);
        assert!(app.clip_play.is_none());
        assert!(!app.playing);
        assert!(
            !app.audio.as_ref().unwrap().loop_push().1,
            "the flag is down"
        );
        assert_eq!(editor_playhead(&app), 6.0);
        app.stop_all();
        assert_eq!(editor_playhead(&app), 4.0);
    }

    #[test]
    fn space_in_the_main_window_stops_clip_play() {
        let (mut app, _driver, _ctx) = app_on_fake();
        let clip = placed_clip(&mut app, &[0.0], 0.0, PlacementLength::Pinned(4.0));
        set_range(&mut app, clip, Some((8.0, 16.0)));
        app.toggle_clip_play(clip);
        assert!(app.clip_play.is_some());

        app.toggle_playback_by_space();
        assert!(app.clip_play.is_none(), "stopped, as the audition is");
        assert!(!app.audio.as_ref().unwrap().loop_push().1);
    }

    #[test]
    fn closing_the_piano_roll_stops_its_clip_play() {
        let (mut app, _driver, _ctx) = app_on_fake();
        let clip = placed_clip(&mut app, &[0.0], 0.0, PlacementLength::FollowsClip);
        app.toggle_clip_play(clip);
        assert!(app.clip_play.is_some());
        assert!(app.playing);

        app.close_piano_roll(clip);
        assert!(app.clip_play.is_none());
        assert!(!app.playing);
    }

    #[test]
    fn the_tracks_ruler_band_is_the_mapped_span_of_an_open_roll_with_a_range() {
        let (mut app, _driver, _ctx) = app_on_fake();
        let clip = placed_clip(&mut app, &[0.0, 20.0], 32.0, PlacementLength::Pinned(16.0));
        assert_eq!(app.open_play_range_band(), None, "no range");
        set_range(&mut app, clip, Some((8.0, 24.0)));
        assert_eq!(app.open_play_range_band(), Some((40.0, 48.0)));
        app.midi_library[0].show_piano_roll = false;
        assert_eq!(app.open_play_range_band(), None, "the editor is closed");
    }

    /// The note-ons clip play has sent since the last call, as (pitch, velocity).
    fn note_ons(app: &SlimphonicApp) -> Vec<(u8, u8)> {
        let handle = &app.clip_play.as_ref().unwrap().handles[0];
        std::iter::from_fn(|| handle.pop_live_event())
            .filter_map(|e| match e {
                crate::live_events::LiveEvent::NoteOn { note, velocity, .. } => {
                    Some((note, velocity))
                }
                _ => None,
            })
            .collect()
    }

    fn clip_mut(app: &mut SlimphonicApp, clip: u64) -> &mut crate::midi_clip::MidiClip {
        app.midi_library.iter_mut().find(|c| c.id == clip).unwrap()
    }

    #[test]
    fn clip_play_outside_the_placement_plays_the_performed_velocity_and_the_written_one_with_the_master_switch_off(
    ) {
        let (mut app, _driver, ctx) = app_on_fake();
        let clip = placed_clip(&mut app, &[8.0, 12.0], 0.0, PlacementLength::Pinned(4.0));
        set_range(&mut app, clip, Some((8.0, 16.0)));
        clip_mut(&mut app, clip).performance.velocity.offset = 10;
        app.ui_time = 100.0;

        app.toggle_clip_play(clip);
        app.step_clip_play(&ctx);
        assert_eq!(note_ons(&app), vec![(60, 110)], "written 100, offset +10");

        clip_mut(&mut app, clip).performance.enabled = false;
        advance(&mut app, &ctx, 2.0);
        assert_eq!(note_ons(&app), vec![(61, 100)], "as written");
    }

    #[test]
    fn clip_play_outside_the_placement_of_a_clip_that_skips_midi_effects_bypasses_the_chain_on_and_off(
    ) {
        for bypass in [true, false] {
            let (mut app, _driver, ctx) = app_on_fake();
            let clip = placed_clip(&mut app, &[8.0, 12.0], 0.0, PlacementLength::Pinned(4.0));
            set_range(&mut app, clip, Some((8.0, 16.0)));
            if bypass {
                clip_mut(&mut app, clip).skips_midi_effects = true;
            }
            app.ui_time = 100.0;
            app.toggle_clip_play(clip);
            app.step_clip_play(&ctx);
            advance(&mut app, &ctx, 2.0);
            let handle = &app.clip_play.as_ref().unwrap().handles[0];
            let events: Vec<_> = std::iter::from_fn(|| handle.pop_live_event_timed())
                .map(|(event, _, source)| (event, source.bypass_midi_effects))
                .collect();
            assert!(
                events.iter().any(|(e, _)| matches!(
                    e,
                    crate::live_events::LiveEvent::NoteOffVelocity { .. }
                )),
                "the first note ended: {events:?}"
            );
            assert!(
                events.iter().all(|&(_, flagged)| flagged == bypass),
                "bypass {bypass}: {events:?}"
            );
        }
    }

    #[test]
    fn a_swung_song_swings_clip_play_outside_the_placement() {
        let (mut app, _driver, ctx) = app_on_fake();
        // An off-sixteenth: at 75 % swing it plays an eighth of a beat late, at 8.375.
        let clip = placed_clip(&mut app, &[8.25], 0.0, PlacementLength::Pinned(4.0));
        set_range(&mut app, clip, Some((8.0, 16.0)));
        app.swing = crate::swing::Swing::STRAIGHT.with_amount(75.0).unwrap();
        app.ui_time = 100.0;

        app.toggle_clip_play(clip);
        app.step_clip_play(&ctx);
        // 0.15 s is 0.3 beats at 120 BPM: past the written start, before the swung one.
        app.ui_time += 0.15;
        app.step_clip_play(&ctx);
        assert!(sounding(&app).is_empty(), "not yet at 8.3");
        app.ui_time += 0.05;
        app.step_clip_play(&ctx);
        assert_eq!(sounding(&app), vec![60], "sounding at 8.4");
    }

    /// A clip looping its first bar, placed over that bar only: a range past the loop end
    /// plays the notes written there, as clip play always has.
    #[test]
    fn clip_play_of_a_range_past_the_loop_end_of_a_non_repeating_placement_still_sounds_the_content_there(
    ) {
        let (mut app, _driver, ctx) = app_on_fake();
        let clip = placed_clip(&mut app, &[0.0, 8.0], 0.0, PlacementLength::Pinned(4.0));
        let c = clip_mut(&mut app, clip);
        (c.loop_start, c.loop_end) = (0.0, 4.0);
        set_range(&mut app, clip, Some((8.0, 12.0)));
        app.ui_time = 100.0;

        app.toggle_clip_play(clip);
        assert!(!app.clip_play.as_ref().unwrap().time.repeats());
        assert_eq!(app.clip_play.as_ref().unwrap().mode, ClipPlayMode::MidiOnly);
        app.step_clip_play(&ctx);
        assert_eq!(sounding(&app), vec![61], "the note written at beat 8");
    }

    /// A one-bar generator clip placed over eight bars from `at`, its phase
    /// as given.
    fn placed_generator(
        app: &mut SlimphonicApp,
        at: f32,
        phase: crate::midi_generator::Phase,
    ) -> u64 {
        use crate::midi_generator::{Generator, GeneratorKind};
        let track = app.add_track(InstrumentKind::Sampler);
        let clip = app.create_generator_clip(GeneratorKind::Schrittmacher, app.generator_init());
        let c = app.midi_library.iter_mut().find(|c| c.id == clip).unwrap();
        let Some(Generator::Schrittmacher(s)) = &mut c.generator else {
            unreachable!()
        };
        s.phase = phase;
        c.show_piano_roll = true;
        app.create_midi_instance(track, clip, at);
        app.tracks[track].midi_instances[0].length = PlacementLength::Pinned(32.0);
        clip
    }

    /// A note written at `start` (beats) into the running clip, as the piano roll does.
    fn write_note(app: &mut SlimphonicApp, clip: u64, id: u64, start: f32) {
        clip_mut(app, clip).notes.push(MidiNote {
            id,
            note: 70,
            start_beat: start,
            length_beats: 1.0,
            velocity: 100,
            release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
            expressions: Vec::new(),
        });
    }

    /// Bram, 2026-11-19: Space in a new clip loops its first bar; notes added meanwhile
    /// must grow the loop with the clip.
    #[test]
    fn a_note_added_in_bar_two_grows_the_running_loop_without_moving_the_cursor() {
        let (mut app, driver, ctx) = app_on_fake();
        let clip = placed_clip(&mut app, &[0.0], 0.0, PlacementLength::FollowsClip);
        clip_mut(&mut app, clip).show_piano_roll = true;
        app.ui_time = 100.0;
        app.toggle_clip_play(clip);
        assert_eq!(app.clip_play.as_ref().unwrap().range, (0.0, 4.0));
        for _ in 0..2 {
            assert!(driver.pump(BEAT));
        }
        app.step_clip_play(&ctx);
        let cursor = app.clip_play.as_ref().unwrap().cursor;
        assert!(cursor > 0.0, "the loop is running");

        write_note(&mut app, clip, 2, 5.0);
        app.step_clip_play(&ctx);
        let play = app.clip_play.as_ref().unwrap();
        assert_eq!(play.range, (0.0, 8.0));
        assert_eq!(play.cursor, cursor, "no jump");
        assert_eq!(app.audio.as_ref().unwrap().loop_push(), ((0.0, 8.0), false));

        // Past the old end (beat 4) the pass goes on into bar 2.
        for _ in 0..4 {
            assert!(driver.pump(BEAT));
        }
        app.step_clip_play(&ctx);
        let cursor = app.clip_play.as_ref().unwrap().cursor;
        assert!((4.0..8.0).contains(&cursor), "cursor {cursor}");
    }

    #[test]
    fn a_clip_with_a_play_range_of_its_own_keeps_it_while_notes_are_added() {
        let (mut app, _driver, ctx) = app_on_fake();
        let clip = placed_clip(&mut app, &[0.0], 0.0, PlacementLength::FollowsClip);
        set_range(&mut app, clip, Some((0.0, 4.0)));
        app.ui_time = 100.0;
        app.toggle_clip_play(clip);
        write_note(&mut app, clip, 2, 5.0);
        app.step_clip_play(&ctx);
        assert_eq!(app.clip_play.as_ref().unwrap().range, (0.0, 4.0));
        assert_eq!(app.audio.as_ref().unwrap().loop_push(), ((0.0, 4.0), false));
    }

    /// Deleting the notes of the later bar shortens the loop; a cursor left beyond the new
    /// end starts over at the range start.
    #[test]
    fn a_shorter_clip_shortens_the_running_loop_and_wraps_a_cursor_past_its_end() {
        let (mut app, driver, ctx) = app_on_fake();
        let clip = placed_clip(&mut app, &[0.0, 5.0], 0.0, PlacementLength::Pinned(4.0));
        clip_mut(&mut app, clip).show_piano_roll = true;
        app.ui_time = 100.0;
        app.toggle_clip_play(clip);
        assert_eq!(app.clip_play.as_ref().unwrap().range, (0.0, 8.0));
        // The song plays bar 1 and stops; the clip alone plays on.
        for _ in 0..5 {
            assert!(driver.pump(BEAT));
        }
        app.step_clip_play(&ctx);
        advance(&mut app, &ctx, 1.0);
        let play = app.clip_play.as_ref().unwrap();
        assert_eq!(play.mode, ClipPlayMode::MidiOnly);
        assert!(play.cursor > 4.0, "cursor {}", play.cursor);

        clip_mut(&mut app, clip)
            .notes
            .retain(|n| n.start_beat < 4.0);
        app.step_clip_play(&ctx);
        let play = app.clip_play.as_ref().unwrap();
        assert_eq!(play.range, (0.0, 4.0));
        assert_eq!(play.cursor, 0.0, "wrapped to the range start");
        assert_eq!(play.mode, ClipPlayMode::SongDriven);
    }

    #[test]
    fn clip_play_on_a_generator_clip_spans_its_whole_placement_and_never_stops_at_the_end() {
        use crate::midi_generator::Phase;
        for (at, phase) in [
            (16.0, Phase::ClipStart),
            (16.0, Phase::SongBars),
            (17.0, Phase::SongBars),
        ] {
            let (mut app, driver, _ctx) = app_on_fake();
            let clip = placed_generator(&mut app, at, phase);
            app.toggle_clip_play(clip);
            let play = app.clip_play.as_ref().unwrap();
            assert_eq!(play.mode, ClipPlayMode::SongDriven, "{at} {phase:?}");
            assert_eq!(play.range, (0.0, 32.0));
            assert!(!play.stop_at_end, "{at} {phase:?}");
            assert_eq!(
                app.audio.as_ref().unwrap().loop_push(),
                ((at, at + 32.0), false),
                "{at} {phase:?}"
            );
            // Eight bars at 120 BPM are 16 s; render past the span end.
            for _ in 0..70 {
                assert!(driver.pump(BEAT));
            }
            assert!(app.audio.as_ref().unwrap().is_playing(), "{at} {phase:?}");
            let head = app.audio.as_ref().unwrap().playhead_beats();
            assert!((at..at + 32.0).contains(&head), "wrapped, at {head}");

            // Stop, then the main window's Play runs the song on: the flag is down.
            app.stop_all();
            assert!(!app.audio.as_ref().unwrap().loop_push().1);
        }
    }
}

#[cfg(test)]
mod shown_cursor_tests {
    use super::shown_cursor;
    use crate::midi_clip::LoopRegion;

    /// The editor's playhead starts over at the loop's start once clip play passes its end.
    #[test]
    fn the_shown_cursor_wraps_at_the_loop_end() {
        let looped = LoopRegion::new(0.0, 2.0);
        assert_eq!(shown_cursor(1.5, looped), 1.5);
        assert_eq!(shown_cursor(2.5, looped), 0.5);
        assert_eq!(shown_cursor(3.0, LoopRegion::new(1.0, 2.0)), 1.0);
        assert_eq!(shown_cursor(3.0, None), 3.0);
    }
}
