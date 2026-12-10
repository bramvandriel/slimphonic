//! Groovebox Play (`plans/20261025.SlimGroovebox.md`, section 4.0, D1a/D3a/O1a): Space in
//! a Groovebox window loops the song over one pattern from the bar under the playhead (heard
//! here only: no Link peer or MIDI clock follows), and the pattern sounds there as temporary
//! MIDI, an extra note source beside the track's placed clips, never a clip in the model. It
//! sounds only while this play runs. The song's other tracks play that span too, through
//! clip play's loop override (`push_song_loop`).
//! A slot picked while playing waits for the pattern's end before it sounds.

use crate::midi_generator::groovebox::Groovebox;
use crate::midi_generator::ticks_to_beats;
use crate::SlimphonicApp;

/// A wrap is the playhead going back by more than this, in beats.
const WRAP_EPS: f32 = 1e-3;

/// One running Groovebox Play (`SlimphonicApp::groovebox_play`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct GrooveboxPlay {
    pub(crate) track_id: u64,
    /// The song beat of the pattern's step 1: the bar under the playhead at Play.
    pub(crate) anchor: f32,
    /// The slot sounding; another one picked waits for the pattern's end.
    pub(crate) playing_slot: usize,
    /// The playhead last frame, to see the engine wrap.
    last_playhead: f32,
}

impl GrooveboxPlay {
    /// Where the play is in the pattern, in beats from step 1.
    pub(crate) fn position(&self, playhead: f32) -> f32 {
        (playhead - self.anchor).max(0.0)
    }
}

/// The pattern's span in beats.
pub(crate) fn pattern_beats(groovebox: &Groovebox) -> f32 {
    ticks_to_beats(groovebox.pattern_ticks())
}

impl SlimphonicApp {
    /// Space in the Groovebox window of track `track_id`: anything playing stops (the Stop
    /// button); else the pattern plays in a loop from the bar under the playhead.
    pub(crate) fn toggle_groovebox_play(&mut self, track_id: u64) {
        let counting_in = self.audio.as_ref().is_some_and(|a| a.is_counting_in());
        let busy = self.playing
            || counting_in
            || self.clip_preview.is_some()
            || self.clip_play.is_some()
            || self.groovebox_play.is_some();
        if busy {
            self.stop_all();
            return;
        }
        let Some(groovebox) = self
            .tracks
            .iter()
            .find(|t| t.id == track_id)
            .and_then(|t| t.groovebox.as_ref())
        else {
            return;
        };
        let anchor = self.floor_to_bar(self.playhead_beats.max(0.0));
        self.groovebox_play = Some(GrooveboxPlay {
            track_id,
            anchor,
            playing_slot: groovebox.selected,
            last_playhead: anchor,
        });
        let Some(audio) = &self.audio else {
            return;
        };
        // Before the engine plays, so not even a first Start leaves.
        audio.set_clock_out_shared(false);
        self.push_song_loop(audio);
        audio.seek(anchor);
        self.playhead_beats = anchor;
        self.begin_playing();
    }

    /// Ends Groovebox Play, if it runs; the transport is left to the caller (`stop_all`).
    pub(crate) fn stop_groovebox_play(&mut self) {
        if self.groovebox_play.take().is_some() {
            self.end_local_clock_out();
        }
    }

    /// The song beats the engine loops while Groovebox Play runs.
    pub(crate) fn groovebox_play_span(&self) -> Option<(f32, f32)> {
        let play = self.groovebox_play.as_ref()?;
        let groovebox = self
            .tracks
            .iter()
            .find(|t| t.id == play.track_id)?
            .groovebox
            .as_ref()?;
        Some((play.anchor, play.anchor + pattern_beats(groovebox)))
    }

    /// Once a frame: the play ends with its window, its track or its Groovebox, or when the
    /// transport stopped by other means; a pass that wrapped brings in the picked slot.
    pub(crate) fn step_groovebox_play(&mut self) {
        let Some(play) = &self.groovebox_play else {
            return;
        };
        let track = self.tracks.iter().find(|t| t.id == play.track_id);
        let alive = track.is_some_and(|t| t.groovebox.is_some() && t.view.show_editor);
        let transport = self
            .audio
            .as_ref()
            .map(|a| (a.is_playing(), a.playhead_beats()));
        let (playing, playhead) = transport.unwrap_or((self.playing, self.playhead_beats));
        if !alive {
            self.stop_all();
            return;
        }
        if !playing {
            self.stop_groovebox_play();
            return;
        }
        let selected = track.and_then(|t| t.groovebox.as_ref()).map(|g| g.selected);
        let Some(play) = &mut self.groovebox_play else {
            return;
        };
        if playhead + WRAP_EPS < play.last_playhead {
            if let Some(selected) = selected {
                play.playing_slot = selected;
            }
        }
        play.last_playhead = playhead;
    }

    /// The temporary MIDI of a running Groovebox Play: one pass of the sounding slot at the
    /// anchor, for `publish_midi_notes`. Empty when nothing plays.
    pub(crate) fn groovebox_play_notes(&self) -> Option<(u64, Vec<crate::audio::CurvedNote>)> {
        let play = self.groovebox_play.as_ref()?;
        let idx = self.tracks.iter().position(|t| t.id == play.track_id)?;
        self.tracks[idx].groovebox.as_ref()?;
        let track = &self.tracks[idx];
        let rendered = self.render_groovebox(idx, play.playing_slot);
        let notes = rendered
            .notes
            .iter()
            .map(|n| {
                let placed = crate::audio::PlacedMidiNote {
                    note: n.note,
                    start_beat: play.anchor + n.start_beat,
                    length_beats: n.length_beats,
                    velocity: n.velocity,
                    release_velocity: n.release_velocity,
                    expressions: crate::midi_clip::ExpressionValues::of(n),
                    bypass: false,
                };
                crate::audio::CurvedNote::with_expressions(placed, &n.expressions)
            })
            .collect();
        Some((track.id, notes))
    }

    /// The instruments a running Groovebox Play has taken over (its track's MIDI destination):
    /// placed clips stay silent there. Empty when nothing plays.
    pub(crate) fn pattern_taken_instruments(&self) -> Vec<u64> {
        let Some(play) = self.groovebox_play.as_ref() else {
            return Vec::new();
        };
        let has_pattern = self
            .tracks
            .iter()
            .any(|t| t.id == play.track_id && t.groovebox.is_some());
        if !has_pattern {
            return Vec::new();
        }
        crate::track_hierarchy::midi_destination(&self.tracks, play.track_id)
    }

    /// Where track `track_id`'s placed MIDI clips still sound while `taken` plays a pattern:
    /// its note sink less `taken`. A Group whose MIDI chain takes its notes is one sink for
    /// all its instruments, so it is left out only once the pattern takes every one of them.
    /// The one rule playback and the lane's dimming share.
    pub(crate) fn clip_destinations_left(&self, track_id: u64, taken: &[u64]) -> Vec<u64> {
        let mut sink = crate::app_midi::note_sink(&self.tracks, track_id);
        if sink == [track_id] {
            let instruments = crate::track_hierarchy::midi_destination(&self.tracks, track_id);
            if !instruments.contains(&track_id) && instruments.iter().all(|id| taken.contains(id)) {
                sink.clear();
            }
        }
        sink.retain(|id| !taken.contains(id));
        sink
    }

    /// Whether the running pattern silences every placed MIDI clip on track `track_id`'s lane:
    /// it has a MIDI destination and the pattern takes all of it.
    pub(crate) fn pattern_silences_lane(&self, track_id: u64) -> bool {
        let taken = self.pattern_taken_instruments();
        !taken.is_empty()
            && !crate::track_hierarchy::midi_destination(&self.tracks, track_id).is_empty()
            && self.clip_destinations_left(track_id, &taken).is_empty()
    }

    /// Where a running Groovebox Play is in track `track_id`'s pattern, and the slot
    /// sounding, for its window's step markers and slot buttons.
    pub(crate) fn groovebox_play_state(&self, track_id: u64) -> Option<(f32, usize)> {
        let play = self
            .groovebox_play
            .as_ref()
            .filter(|p| p.track_id == track_id)?;
        Some((play.position(self.playhead_beats), play.playing_slot))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit_history::GestureEdge;

    fn app_with_groovebox() -> (SlimphonicApp, usize, u64) {
        let drumkit = crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap");
        let mut app = SlimphonicApp::for_test();
        let idx = app.add_track_with_clap_plugin(&drumkit, crate::BUNDLED_GROOVEBOX_ID, "Beat");
        let id = app.tracks[idx].id;
        app.tracks[idx].view.show_editor = true;
        (app, idx, id)
    }

    fn light(app: &mut SlimphonicApp, idx: usize, slot: usize, step: usize) {
        let id = app.tracks[idx].id;
        let mut g = app.tracks[idx].groovebox.clone().unwrap();
        g.slots[slot].rows[0].steps[step] = 100;
        app.apply_groovebox_edit(id, g, GestureEdge::Instant);
    }

    #[test]
    fn play_anchors_at_the_bar_under_the_playhead_and_its_notes_sound_there() {
        let (mut app, idx, id) = app_with_groovebox();
        light(&mut app, idx, 0, 4);
        app.playhead_beats = 9.5;
        app.toggle_groovebox_play(id);
        let play = app.groovebox_play.clone().expect("playing");
        assert_eq!(play.anchor, 8.0, "bar 3 in 4/4");
        assert_eq!(app.groovebox_play_span(), Some((8.0, 12.0)));
        let (track, notes) = app.groovebox_play_notes().unwrap();
        assert_eq!(track, id);
        assert_eq!(notes.len(), 1);
        assert_eq!(
            notes[0].note.start_beat, 9.0,
            "step 5 is beat 1 of the bar later"
        );
    }

    #[test]
    fn nothing_sounds_without_play_and_space_again_stops_it() {
        let (mut app, idx, id) = app_with_groovebox();
        light(&mut app, idx, 0, 0);
        assert!(app.groovebox_play_notes().is_none());
        app.toggle_groovebox_play(id);
        assert!(app.groovebox_play.is_some());
        app.toggle_groovebox_play(id);
        assert!(app.groovebox_play.is_none(), "Space again is the Stop");
    }

    #[test]
    fn closing_the_window_ends_play() {
        let (mut app, idx, id) = app_with_groovebox();
        app.toggle_groovebox_play(id);
        app.playing = true;
        app.step_groovebox_play();
        assert!(app.groovebox_play.is_some());
        app.tracks[idx].view.show_editor = false;
        app.step_groovebox_play();
        assert!(app.groovebox_play.is_none());
    }

    /// On a running engine: Play loops one pattern from the anchor bar, the song wraps
    /// there, and Stop hands the Tracks range back.
    #[test]
    fn the_engine_loops_the_pattern_span_and_stop_restores_the_song_loop() {
        let (backend, driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        let mut app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
        let drumkit = crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap");
        let idx = app.add_track_with_clap_plugin(&drumkit, crate::BUNDLED_GROOVEBOX_ID, "Beat");
        let id = app.tracks[idx].id;
        app.tracks[idx].view.show_editor = true;
        light(&mut app, idx, 0, 0);
        app.playhead_beats = 5.0;
        let audio = app.audio.as_ref().unwrap();
        audio.set_midi_clock_out_enabled(true);
        let clock = audio.midi_clock_out_queue();

        app.toggle_groovebox_play(id);
        assert!(app.playing);
        assert!(app.plays_locally(), "no Link peer or MIDI clock follows");
        assert_eq!(app.audio.as_ref().unwrap().loop_push(), ((4.0, 8.0), false));
        // 24000 frames are a beat at 120 BPM: five beats in, the song has wrapped once.
        for _ in 0..5 {
            assert!(driver.pump(24_000));
        }
        let playhead = app.audio.as_ref().unwrap().playhead_beats();
        assert!(
            (4.0..8.0).contains(&playhead),
            "inside the pattern: {playhead}"
        );
        app.step_groovebox_play();
        assert!(app.groovebox_play.is_some());
        assert!(clock.pop().is_none(), "no MIDI clock sent during the play");

        app.stop_all();
        assert!(app.groovebox_play.is_none() && !app.plays_locally());
        assert!(app.start_engine_playing());
        driver.pump_blocks(2, 1024);
        assert!(clock.pop().is_some(), "a normal Play sends its Start again");
        let audio = app.audio.as_ref().unwrap();
        app.push_song_loop(audio);
        assert_ne!(audio.loop_push().0, (4.0, 8.0), "the song's own loop again");
    }

    #[test]
    fn a_slot_picked_while_playing_waits_for_the_wrap() {
        let (mut app, idx, id) = app_with_groovebox();
        light(&mut app, idx, 0, 0);
        light(&mut app, idx, 1, 8);
        app.toggle_groovebox_play(id);
        let mut g = app.tracks[idx].groovebox.clone().unwrap();
        g.selected = 1;
        app.apply_groovebox_edit(id, g, GestureEdge::Instant);
        // No engine in a test: the app's own transport stands in for it.
        app.playing = true;
        app.playhead_beats = 3.0;
        app.step_groovebox_play();
        let first = app.groovebox_play_notes().unwrap().1;
        assert_eq!(first[0].note.start_beat, 0.0, "slot A plays out its pass");
        app.playhead_beats = 0.1;
        app.step_groovebox_play();
        let second = app.groovebox_play_notes().unwrap().1;
        assert_eq!(second[0].note.start_beat, 2.0, "slot B from the next pass");
    }

    fn published(app: &SlimphonicApp, idx: usize) -> Vec<(u8, f32)> {
        let mut notes: Vec<_> = app.tracks[idx]
            .track
            .published_curved_notes()
            .iter()
            .map(|n| (n.note.note, n.note.start_beat))
            .collect();
        notes.sort_by(|a, b| a.1.total_cmp(&b.1));
        notes
    }

    #[test]
    fn the_pattern_is_the_only_midi_while_play_runs_and_the_clips_return_after_stop() {
        let (mut app, idx, id) = app_with_groovebox();
        light(&mut app, idx, 0, 4);
        app.bake_groovebox(id);
        assert_eq!(app.tracks[idx].midi_instances.len(), 1);
        app.publish_midi_notes(4.0);
        let clip_notes = published(&app, idx);
        assert_eq!(clip_notes.len(), 1, "the clip sounds on its own");
        app.playhead_beats = 0.0;
        app.toggle_groovebox_play(id);
        app.publish_midi_notes(4.0);
        assert_eq!(
            published(&app, idx),
            clip_notes,
            "the pattern alone, no doubling"
        );
        app.toggle_groovebox_play(id);
        app.publish_midi_notes(4.0);
        assert_eq!(published(&app, idx), clip_notes);
    }

    #[test]
    fn baking_while_play_runs_does_not_double_the_notes() {
        let (mut app, idx, id) = app_with_groovebox();
        light(&mut app, idx, 0, 4);
        app.toggle_groovebox_play(id);
        app.publish_midi_notes(4.0);
        let before = published(&app, idx);
        app.playing = true;
        app.bake_groovebox(id);
        app.publish_midi_notes(4.0);
        assert_eq!(app.tracks[idx].midi_instances.len(), 1);
        assert_eq!(published(&app, idx), before);
    }

    #[test]
    fn a_running_take_and_other_tracks_clips_still_sound_during_play() {
        let (mut app, idx, id) = app_with_groovebox();
        light(&mut app, idx, 0, 4);
        app.bake_groovebox(id);
        // Another instrument track with its own clip.
        let other = app.add_empty_instrument_track();
        let clip = app.create_kept_midi_clip(Some(other));
        app.midi_library
            .iter_mut()
            .find(|c| c.id == clip)
            .unwrap()
            .notes
            .push(crate::midi_clip::MidiNote {
                id: 1,
                note: 72,
                start_beat: 0.0,
                length_beats: 1.0,
                velocity: 100,
                release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
                expressions: Vec::new(),
            });
        app.create_midi_instance(other, clip, 0.0);
        let mut take =
            crate::midi_take::MidiTake::start(id, 0.0, 0.0, [(0u8, 70u8, 90u8)].into_iter());
        take.close_open_notes(1.0);
        app.takes.midi_takes.insert(id, take);
        app.toggle_groovebox_play(id);
        app.publish_midi_notes(4.0);
        let own: Vec<u8> = published(&app, idx).iter().map(|n| n.0).collect();
        assert!(own.contains(&70), "the take is heard: {own:?}");
        assert_eq!(
            own.len(),
            2,
            "the take and the pattern, not the baked clip: {own:?}"
        );
        assert_eq!(published(&app, other), vec![(72, 0.0)]);
    }
}
