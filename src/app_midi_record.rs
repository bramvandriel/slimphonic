//! MIDI recording, GUI side: the captured live events a recordable device
//! produced (`live_events::CapturedEvent`, dated on the song's timeline as
//! they were delivered) become per-track takes (`midi_take::MidiTake`)
//! that Stop or a punch-out turns into library clips, in one undo step.
//! Audio takes keep their own machinery in `app_inputs.rs`.

use crate::app_state::new_id;
use crate::live_events::{CapturedEvent, LiveEvent};
use crate::midi_clip::{MidiAutomationTarget, MidiNote};
use crate::midi_take::{wants_midi_take, MidiTake, RecordQuantize};
use crate::project::pieces::PieceName;
use crate::{automation, AutomationClipInstance, SlimphonicApp};

/// Shortest note a take keeps: a release in the same tick as its press.
pub(crate) const MIN_NOTE_BEATS: f32 = 1.0 / 960.0;

/// A clip `finish_midi_take` made, and what the record quantize reads it by.
struct MadeClip {
    midi_id: u64,
    /// The song beat of the clip's content beat 0 (a new clip has no trim).
    origin: f32,
    /// The loop range its take wrapped at (`MidiTake::wrapped_range`).
    range: Option<(f32, f32)>,
}

impl SlimphonicApp {
    /// Every event the audio thread captured since the last call, oldest
    /// first.
    pub(crate) fn drain_captured(&mut self) -> Vec<CapturedEvent> {
        let mut out = Vec::new();
        if let Some(audio) = self.audio.as_ref() {
            audio.drain_captured(&mut out);
        }
        out
    }

    /// Whether `lane` records MIDI when the Record button is on: the focus
    /// track or a claimed device's.
    pub(crate) fn midi_lane_is_target(&self, lane: u64) -> bool {
        // Refused silently, as a frozen lane is: no take starts, nothing is posted.
        if self.frozen_record_blocker(lane).is_some()
            || self.edit_refusal(PieceName::Lane(lane)).is_some()
        {
            return false;
        }
        self.selection.focus() == Some(lane) || self.lane_has_active_claim(lane)
    }

    /// The index of the frozen track that keeps `lane` from recording live MIDI: the lane
    /// itself (its clips are locked), or the first of its note sink when every track there
    /// is frozen, a Group's instruments (a frozen track drops its live keys uncaptured, so
    /// none could carry the Group's take).
    fn frozen_record_blocker(&self, lane: u64) -> Option<usize> {
        let index_of = |id: u64| self.tracks.iter().position(|t| t.id == id);
        let frozen = |idx: &usize| self.tracks[*idx].is_frozen();
        let own = index_of(lane)?;
        if frozen(&own) {
            return Some(own);
        }
        let sink: Vec<usize> = crate::app_midi::note_sink(&self.tracks, lane)
            .into_iter()
            .filter_map(index_of)
            .collect();
        sink.first().copied().filter(|_| sink.iter().all(frozen))
    }

    /// A track that claims a connected device hears it whatever has focus,
    /// so it records it too: a claimed keyboard on an unfocused track must
    /// not play without being recorded.
    fn lane_has_active_claim(&self, lane: u64) -> bool {
        self.tracks.iter().find(|t| t.id == lane).is_some_and(|t| {
            t.hears_its_claims()
                && t.midi_claims
                    .iter()
                    .any(|c| self.midi.devices().present_index_of(&c.device).is_some())
        })
    }

    /// The Instrument and Group lanes that will record MIDI but have no
    /// take yet: the Record button is on and the lane is the target. Their
    /// rows pulse like an armed audio track.
    pub(crate) fn will_record_midi_lanes(&self) -> std::collections::HashSet<u64> {
        self.tracks
            .iter()
            .filter(|t| t.kind.records_midi())
            .filter(|t| !self.takes.midi_takes.contains_key(&t.id))
            .filter(|t| self.recording && self.midi_lane_is_target(t.id))
            .map(|t| t.id)
            .collect()
    }

    /// Once a frame: feeds the captured events to the takes, starts the
    /// ones a first note-on asks for and finishes them on Stop or a
    /// punch-out.
    pub(crate) fn update_midi_recording(&mut self) {
        let events = self.drain_captured();
        self.drop_takes_of_removed_tracks();
        let range = self
            .song_loop
            .active()
            .map(|range| (range.start(), range.end()));
        self.follow_playhead(range, events);
        self.follow_playhead_for_automation();

        let playing = self.playing;
        let stop_edge = self.takes.midi_saw_playing && !playing;
        let punch_out = self.takes.midi_saw_recording && !self.recording && playing;
        let ending: Vec<u64> = self
            .takes
            .midi_takes
            .keys()
            .copied()
            .filter(|_| !playing || !self.recording)
            .collect();
        if stop_edge || punch_out || !ending.is_empty() {
            let was_recording = self.recording || self.takes.midi_saw_recording;
            self.finish_recording(ending, was_recording && (stop_edge || punch_out));
        }
        self.takes.midi_saw_playing = playing;
        self.takes.midi_saw_recording = self.recording;

        if let Some(audio) = &self.audio {
            audio.set_take_flags(self.takes.take_running(), self.takes.midi_take_running());
        }
    }

    /// A take whose track was deleted is dropped, with a say in the status
    /// bar; the others keep their track's current name for the status line.
    fn drop_takes_of_removed_tracks(&mut self) {
        let mut removed = Vec::new();
        for (lane, take) in &mut self.takes.midi_takes {
            match self.tracks.iter().find(|t| t.id == *lane) {
                Some(track) => take.track_name = track.name.clone(),
                None => removed.push(*lane),
            }
        }
        for lane in removed {
            if let Some(take) = self.takes.midi_takes.remove(&lane) {
                self.status.info(format!(
                    "{} removed: its MIDI take was discarded",
                    take.track_name
                ));
            }
        }
        self.takes
            .midi_held_before
            .retain(|(lane, ..), _| self.tracks.iter().any(|t| t.id == *lane));
    }

    /// Records the drained `events` around the playhead: keeps each take's stop beat on it
    /// and sees a wrap at the loop range even when no event crosses it. At a turn the events
    /// from before it (above the new playhead) go in first, then the takes wrap, then the
    /// rest, so a release just before it is not lost to the wrap and a note just after it
    /// opens on the new pass. The playhead is read after the drain: no event is newer.
    fn follow_playhead(&mut self, range: Option<(f32, f32)>, events: Vec<CapturedEvent>) {
        let now = self
            .audio
            .as_ref()
            .filter(|_| self.playing)
            .map(|audio| audio.playhead_beats());
        let Some(now) = now else {
            if !self.playing {
                self.takes.midi_last_playhead = self.playhead_beats;
            }
            for event in events {
                self.record_captured(event, range);
            }
            return;
        };
        // With no take yet too: the one a note starts this frame must not see this turn again.
        let wrapped = range.filter(|&(start, end)| {
            now < self.takes.midi_last_playhead - 1.0
                && now >= start - 0.01
                && now < end
                && self.takes.midi_last_playhead >= end - 2.0
        });
        let (before, after): (Vec<_>, Vec<_>) = events
            .into_iter()
            .partition(|event| wrapped.is_some() && event.song_beat > f64::from(now));
        for event in before {
            self.record_captured(event, range);
        }
        for take in self.takes.midi_takes.values_mut() {
            if let Some(range) = wrapped {
                take.wrap(range);
            }
            take.note_playhead(f64::from(now));
        }
        self.takes.midi_last_playhead = now;
        for event in after {
            self.record_captured(event, range);
        }
    }

    /// One captured event: into its lane's running take, else (a note-on)
    /// possibly the start of one, else remembered as a key held before.
    pub(crate) fn record_captured(&mut self, mut event: CapturedEvent, range: Option<(f32, f32)>) {
        // Played against a swung project, kept as written: playback swings it again.
        event.song_beat = self
            .swing
            .unwarp(event.song_beat, self.time_sig(), &self.played_map());
        let key = |note: u8| (event.lane, event.device, event.channel, note);
        match event.event {
            LiveEvent::NoteOff { note, .. } => {
                self.takes.midi_held_before.remove(&key(note));
            }
            LiveEvent::NoteOn { note, velocity, .. } if !event.playing => {
                self.takes
                    .midi_held_before
                    .insert(key(note), (event.song_beat, velocity));
                return;
            }
            _ => {}
        }
        if !event.playing {
            return;
        }
        if let Some(take) = self.takes.midi_takes.get_mut(&event.lane) {
            take.apply(&event, range);
            return;
        }
        let LiveEvent::NoteOn { note, velocity, .. } = event.event else {
            return;
        };
        let accepts = crate::track_hierarchy::accepts_midi_clips(&self.tracks, event.lane);
        let wants = wants_midi_take(
            self.recording,
            self.playing,
            self.midi_lane_is_target(event.lane),
        );
        if !(accepts && wants) {
            self.takes
                .midi_held_before
                .insert(key(note), (event.song_beat, velocity));
            return;
        }
        self.takes.midi_held_before.remove(&key(note));
        let held: Vec<(u8, u8, u8)> = self
            .takes
            .midi_held_before
            .iter()
            .filter(|((lane, ..), _)| *lane == event.lane)
            .map(|(&(_, _, channel, note), &(_, velocity))| (channel, note, velocity))
            .collect();
        self.takes
            .midi_held_before
            .retain(|(lane, ..), _| *lane != event.lane);
        let start_bar = self.floor_to_bar(event.song_beat as f32);
        let mut take = MidiTake::start(event.lane, event.song_beat, start_bar, held.into_iter());
        take.apply(&event, range);
        if let Some(track) = self.tracks.iter().find(|t| t.id == event.lane) {
            take.track_name = track.name.clone();
        }
        self.takes.midi_takes.insert(event.lane, take);
    }

    /// Turns the takes on `lanes` into library clips placed on their
    /// tracks, as one undo step together with whatever else a Stop or
    /// punch-out finishes, then moves their notes by the record Strength in
    /// a second step, and says what was made in one line. `announce_nothing`: the
    /// Stop or punch-out of a recording session, which says "Nothing
    /// recorded" when it produced nothing at all.
    pub(crate) fn finish_recording(&mut self, lanes: Vec<u64>, announce_nothing: bool) {
        let mut takes: Vec<MidiTake> = lanes
            .iter()
            .filter_map(|lane| self.takes.midi_takes.remove(lane))
            .collect();
        takes.sort_by_key(|take| {
            self.tracks
                .iter()
                .position(|t| t.id == take.lane)
                .unwrap_or(usize::MAX)
        });
        let beats_per_bar = self.bar_beats();
        let mut names = Vec::new();
        let mut made = Vec::new();
        let mut automation_clips = 0;
        let mut warnings = Vec::new();
        self.push_app_undo();
        self.within_last_undo_step(|app| {
            for take in takes {
                if let Some((name, clip)) = app.finish_midi_take(take, beats_per_bar) {
                    names.push(name);
                    made.push(clip);
                }
            }
            (automation_clips, warnings) = app.finish_automation_takes();
        });
        if names.is_empty() && automation_clips == 0 {
            self.cancel_pending_undo();
            if announce_nothing && self.takes.active_takes.is_empty() {
                self.status.warn("Nothing recorded");
            }
            return;
        }
        let mut line = names.join(", ");
        if let Some(strength) = self.quantize_recorded_clips(&made) {
            line.push_str(&format!(
                " on the grid at {:.0} % (Undo: as played)",
                strength * 100.0
            ));
        }
        if automation_clips > 0 {
            if !line.is_empty() {
                line.push_str(", ");
            }
            line.push_str(&format!(
                "{automation_clips} automation clip{}",
                if automation_clips == 1 { "" } else { "s" }
            ));
        }
        for warning in warnings {
            line.push_str(". ");
            line.push_str(&warning);
        }
        self.status.info(line);
    }

    /// The record quantize while Grid assist is on and the Strength moves notes: the Top
    /// menu's grid and the project's meter.
    pub(crate) fn record_quantize(&self) -> Option<RecordQuantize> {
        let strength = f64::from(self.play_helpers.strength());
        (self.play_helpers.grid_assist() && strength > 0.0).then(|| RecordQuantize {
            division: self.grid_division,
            meter: self.time_sig(),
            strength,
        })
    }

    /// The Strength's own undo step after a Stop: the clips just made, as played, get their
    /// notes moved by the record quantize, so one Undo brings back the take as played.
    /// Pushed only when a note moved; returns the Strength then.
    fn quantize_recorded_clips(&mut self, made: &[MadeClip]) -> Option<f64> {
        let quantize = self.record_quantize()?;
        let moved: Vec<(u64, Vec<f32>)> = made
            .iter()
            .filter_map(|clip| {
                let notes = &self
                    .midi_library
                    .iter()
                    .find(|c| c.id == clip.midi_id)?
                    .notes;
                let starts: Vec<f32> = notes
                    .iter()
                    .map(|n| quantize.start(n.start_beat, clip.origin, clip.range))
                    .collect();
                let any = notes.iter().zip(&starts).any(|(n, s)| n.start_beat != *s);
                any.then_some((clip.midi_id, starts))
            })
            .collect();
        if moved.is_empty() {
            return None;
        }
        self.as_one_undo_step(|app| {
            for (id, starts) in moved {
                if let Some(clip) = app.midi_library.iter_mut().find(|c| c.id == id) {
                    for (note, start) in clip.notes_mut().iter_mut().zip(starts) {
                        note.start_beat = start;
                    }
                }
            }
        });
        Some(quantize.strength)
    }

    /// One take into a library clip, placed at its start on its track.
    /// Returns the clip's name and what the record quantize needs of it;
    /// `None` if its track is gone.
    fn finish_midi_take(
        &mut self,
        mut take: MidiTake,
        beats_per_bar: f32,
    ) -> Option<(String, MadeClip)> {
        let track_idx = self.tracks.iter().position(|t| t.id == take.lane)?;
        let (start, end) = take.bounds(take.last_beat, beats_per_bar);
        let range = take.wrapped_range();
        let length = end - start;
        let stop_relative = take.last_beat as f32 - take.start_bar_beat;
        take.close_open_notes(stop_relative);
        // Notes are relative to the first event's bar; an overdub clip
        // starts on its range's bar, which can be earlier.
        let shift = take.start_bar_beat - start;
        let notes: Vec<MidiNote> = take
            .notes
            .iter()
            .map(|n| MidiNote {
                start_beat: n.start_beat + shift,
                length_beats: n.length_beats.max(MIN_NOTE_BEATS),
                ..n.clone()
            })
            .collect();
        let name = crate::midi_take::take_name(
            &self.tracks[track_idx].name,
            self.midi_library.iter().map(|c| c.name.as_str()),
        );
        let midi_id = self.push_library_midi_clip(name, notes, Vec::new());
        let clip_name = self
            .midi_library
            .iter()
            .find(|c| c.id == midi_id)
            .map(|c| c.name.clone())
            .unwrap_or_default();
        for (target, mut samples) in std::mem::take(&mut take.controllers) {
            samples.sort_by(|a, b| a.0.total_cmp(&b.0));
            self.add_recorded_lane(midi_id, &clip_name, target, start, length, &samples);
        }
        self.create_midi_instance(track_idx, midi_id, start);
        // The take's bounds stand even where the notes end sooner.
        let natural = self
            .midi_library
            .iter()
            .find(|c| c.id == midi_id)
            .map_or(length, |c| c.length_beats(beats_per_bar));
        if (natural - length).abs() > f32::EPSILON {
            if let Some(inst) = self.tracks[track_idx].midi_instances.last_mut() {
                inst.placement.length = crate::clip_placement::PlacementLength::Pinned(length);
            }
        }
        let made = MadeClip {
            midi_id,
            origin: start,
            range,
        };
        Some((clip_name, made))
    }

    /// One recorded controller as a clip-bound lane: a library automation
    /// clip spanning the MIDI clip, placed at its beat 0.
    fn add_recorded_lane(
        &mut self,
        midi_id: u64,
        clip_name: &str,
        target: MidiAutomationTarget,
        clip_start: f32,
        length: f32,
        samples: &[(f64, f32)],
    ) {
        let Some(first) = samples.first() else { return };
        let points =
            automation::record_points(f64::from(clip_start), f64::from(length), first.1, samples);
        let clip_id = self.push_library_automation_clip(points, length);
        if let Some(clip) = self.automation_library.iter_mut().find(|c| c.id == clip_id) {
            clip.name = format!("{clip_name} {}", target.label());
        }
        let instance_id = new_id();
        if let Some(clip) = self.midi_library.iter_mut().find(|c| c.id == midi_id) {
            clip.lane_mut_or_insert(target)
                .instances
                .push(AutomationClipInstance {
                    id: instance_id,
                    clip_id,
                    placement: crate::clip_placement::Placement::at(0.0),
                });
        }
    }
}

/// Whether the transport button row says "Overdub": a MIDI take runs in
/// an active loop range.
pub(crate) fn overdub_label_shown(midi_take: bool, loop_active: bool) -> bool {
    midi_take && loop_active
}

#[cfg(test)]
mod live_group_tests;
#[cfg(test)]
mod record_quantize_tests;

#[cfg(test)]
mod midi_record_tests {
    use super::*;
    use crate::midi_clip::MidiAutomationTarget as Target;

    fn event(lane: u64, event: LiveEvent, song_beat: f64) -> CapturedEvent {
        CapturedEvent {
            event,
            lane,
            device: 1,
            channel: 0,
            song_beat,
            frame_clock: 0,
            playing: true,
        }
    }

    fn on(note: u8) -> LiveEvent {
        LiveEvent::NoteOn {
            note,
            velocity: 90,
            channel: 0,
        }
    }

    fn off(note: u8) -> LiveEvent {
        LiveEvent::NoteOff { note, channel: 0 }
    }

    /// An app with one focused Instrument track, Record on, transport
    /// playing and seen playing by the recorder.
    fn recording_app() -> (SlimphonicApp, u64) {
        let mut app = SlimphonicApp::for_test();
        let idx = app.add_empty_instrument_track();
        app.tracks[idx].name = "Keys".to_string();
        let lane = app.tracks[idx].id;
        app.recording = true;
        app.playing = true;
        app.update_midi_recording();
        (app, lane)
    }

    fn feed(app: &mut SlimphonicApp, events: &[CapturedEvent]) {
        let range = app
            .song_loop
            .active()
            .map(|range| (range.start(), range.end()));
        for e in events {
            app.record_captured(*e, range);
        }
    }

    fn stop(app: &mut SlimphonicApp) {
        app.playing = false;
        app.update_midi_recording();
    }

    fn lane_notes(app: &SlimphonicApp, clip: usize) -> Vec<(u8, f32, f32)> {
        app.midi_library[clip]
            .notes
            .iter()
            .map(|n| (n.note, n.start_beat, n.length_beats))
            .collect()
    }

    #[test]
    fn first_note_on_starts_take_and_a_note_off_does_not() {
        let (mut app, lane) = recording_app();
        feed(&mut app, &[event(lane, off(60), 5.0)]);
        assert!(
            app.takes.midi_takes.is_empty(),
            "a stray note-off starts nothing"
        );
        feed(&mut app, &[event(lane, on(60), 5.25)]);
        let take = &app.takes.midi_takes[&lane];
        assert_eq!(take.start_bar_beat, 4.0);
        assert_eq!(take.notes.len(), 1);
        assert_eq!(take.notes[0].start_beat, 1.25);
        assert!(app.takes.midi_take_running());
    }

    #[test]
    fn no_events_no_clip() {
        let (mut app, _) = recording_app();
        let undo_depth = app.undo.undo_stack.len();
        app.update_midi_recording();
        stop(&mut app);
        assert!(app.midi_library.is_empty());
        assert_eq!(app.undo.undo_stack.len(), undo_depth, "no undo step");
        assert_eq!(app.status.text(), Some("Nothing recorded"));
    }

    #[test]
    fn focus_change_keeps_the_take_running() {
        let (mut app, lane) = recording_app();
        feed(&mut app, &[event(lane, on(60), 4.0)]);
        let other = app.add_empty_instrument_track();
        assert_ne!(app.tracks[other].id, lane);
        app.update_midi_recording();
        assert!(app.takes.midi_takes.contains_key(&lane), "focus moved away");
        feed(
            &mut app,
            &[event(lane, off(60), 5.0), event(lane, on(62), 6.0)],
        );
        assert_eq!(
            app.takes.midi_takes[&lane].notes.len(),
            2,
            "appended, not a new take"
        );
        stop(&mut app);
        assert_eq!(app.midi_library.len(), 1);
    }

    #[test]
    fn punch_out_ends_take() {
        let (mut app, lane) = recording_app();
        feed(
            &mut app,
            &[event(lane, on(60), 4.0), event(lane, off(60), 5.0)],
        );
        app.recording = false;
        app.update_midi_recording();
        assert!(app.takes.midi_takes.is_empty());
        assert_eq!(app.midi_library.len(), 1);
        assert_eq!(app.status.text(), Some("Keys take 1"));
    }

    #[test]
    fn held_across_wrap_closed_at_range_end() {
        let (mut app, lane) = recording_app();
        app.song_loop.range = crate::loop_range::LoopRange::new(8.0, 16.0);
        feed(
            &mut app,
            &[
                event(lane, on(60), 9.0),
                event(lane, on(62), 15.5),
                event(lane, off(62), 8.5),
            ],
        );
        stop(&mut app);
        let notes = lane_notes(&app, 0);
        assert!(notes.contains(&(62, 7.5, 0.5)), "closed at 16: {notes:?}");
    }

    /// The turn falls between two frames, on the real capture path: a key pressed right
    /// after it, and one released right before it, each end at their release.
    #[test]
    fn a_note_around_the_loop_turn_ends_at_its_release() {
        const BLOCK: usize = 512;
        for released_before in [false, true] {
            let (mut app, driver) = crate::app_ab_tests::app_with_engine();
            app.midi.plug_for_test(&["Pad:Pad MIDI 1 20:0"]);
            // A track with no instrument drops its live keys uncaptured.
            let idx = app.add_track(crate::InstrumentKind::TriadicSynth);
            let lane = app.tracks[idx].id;
            app.selection = crate::Selection::single(lane);
            app.song_loop.range = crate::loop_range::LoopRange::new(8.0, 16.0);
            app.recording = true;
            app.start_engine_playing();
            app.push_song_loop(app.audio.as_ref().unwrap());
            app.seek_transport(if released_before { 15.0 } else { 15.9 });
            let frame = |app: &mut SlimphonicApp| {
                driver.pump_blocks(1, BLOCK);
                app.midi.set_routes(app.live_routes());
                app.update_midi_recording();
                app.playhead_beats = app.audio.as_ref().unwrap().playhead_beats();
            };
            let playhead = |app: &SlimphonicApp| app.audio.as_ref().unwrap().playhead_beats();
            frame(&mut app);
            assert!(app.playhead_beats > 15.0, "still before the turn");
            if released_before {
                app.midi.receive_from_for_test(2, &[0x90, 60, 100]);
                frame(&mut app);
                while playhead(&app) < 15.5 {
                    driver.pump_blocks(1, BLOCK);
                }
                app.midi.receive_from_for_test(2, &[0x80, 60, 0]);
                driver.pump_blocks(1, BLOCK);
            }
            while playhead(&app) > 9.0 {
                driver.pump_blocks(1, BLOCK);
            }
            if !released_before {
                app.midi.receive_from_for_test(2, &[0x90, 60, 100]);
                frame(&mut app);
                app.midi.receive_from_for_test(2, &[0x80, 60, 0]);
            }
            frame(&mut app);
            let notes = &app.takes.midi_takes[&lane].notes;
            assert_eq!(notes.len(), 1);
            let length = notes[0].length_beats;
            assert!(length < 0.8, "released before: {released_before}, {length}");
        }
    }

    #[test]
    fn a_midi_note_length_over_a_ramp_is_its_beat_difference() {
        use crate::tempo_map::{Segment, TempoMap};
        // 100 BPM up to 200 over the first sixteen beats: a note held for a second and a
        // half spans more than the 2.5 beats the song tempo alone would give it.
        let map = TempoMap::new(
            100.0,
            vec![Segment {
                start_beat: 0.0,
                end_beat: 16.0,
                from_bpm: 100.0,
                to_bpm: 200.0,
                start_secs: 0.0,
            }],
        );
        let (on_beat, off_beat) = (map.beat_at(2.0), map.beat_at(3.5));
        let (mut app, lane) = recording_app();
        app.tempo_bpm = 100.0;
        feed(
            &mut app,
            &[event(lane, on(60), on_beat), event(lane, off(60), off_beat)],
        );
        stop(&mut app);
        let bar_start = (on_beat / 4.0).floor() * 4.0;
        let notes = lane_notes(&app, 0);
        assert_eq!(notes.len(), 1);
        assert!((f64::from(notes[0].1) - (on_beat - bar_start)).abs() < 1e-4);
        assert!((f64::from(notes[0].2) - (off_beat - on_beat)).abs() < 1e-4);
        assert!(
            f64::from(notes[0].2) > 2.5 + 0.5,
            "longer than the 2.5 beats the song tempo gives: {notes:?}"
        );
    }

    #[test]
    fn overdub_adds_notes_to_same_clip() {
        let (mut app, lane) = recording_app();
        app.song_loop.range = crate::loop_range::LoopRange::new(8.0, 16.0);
        feed(
            &mut app,
            &[
                event(lane, on(60), 9.0),
                event(lane, off(60), 9.5),
                event(lane, on(64), 15.0),
                event(lane, off(64), 15.5),
                event(lane, on(67), 10.0),
                event(lane, off(67), 10.5),
            ],
        );
        stop(&mut app);
        assert_eq!(app.midi_library.len(), 1, "one clip for both passes");
        assert_eq!(app.midi_library[0].notes.len(), 3);
        let inst = &app.tracks[0].midi_instances[0];
        assert_eq!(inst.start_beat, 8.0);
        assert_eq!(inst.effective_length(&app.midi_library, 4.0), 8.0);
    }

    #[test]
    fn stop_creates_clip_in_one_undo_step() {
        let (mut app, lane) = recording_app();
        feed(
            &mut app,
            &[event(lane, on(60), 5.0), event(lane, off(60), 5.5)],
        );
        let before = app.undo.undo_stack.len();
        stop(&mut app);
        assert_eq!(app.undo.undo_stack.len(), before + 1, "one undo step");
        assert_eq!(app.midi_library[0].name, "Keys take 1");
        assert_eq!(app.tracks[0].midi_instances.len(), 1);
        assert_eq!(app.tracks[0].midi_instances[0].start_beat, 4.0);
        assert_eq!(lane_notes(&app, 0), vec![(60, 1.0, 0.5)]);
        app.undo();
        assert!(app.midi_library.is_empty());
        assert!(app.tracks[0].midi_instances.is_empty());
        app.redo();
        assert_eq!(app.midi_library.len(), 1);
        assert_eq!(app.tracks[0].midi_instances.len(), 1);
    }

    #[test]
    fn group_clip_lands_on_group_lane() {
        let mut app = SlimphonicApp::for_test();
        let a = app.add_empty_instrument_track();
        let b = app.add_empty_instrument_track();
        let ids = [app.tracks[a].id, app.tracks[b].id];
        let group_id = app.group_tracks(&ids).expect("grouped");
        app.selection = crate::Selection::single(group_id);
        app.recording = true;
        app.playing = true;
        app.update_midi_recording();
        feed(
            &mut app,
            &[event(group_id, on(60), 4.0), event(group_id, off(60), 5.0)],
        );
        stop(&mut app);
        let group = app.tracks.iter().find(|t| t.id == group_id).unwrap();
        assert_eq!(group.midi_instances.len(), 1);
        for id in ids {
            let child = app.tracks.iter().find(|t| t.id == id).unwrap();
            assert!(child.midi_instances.is_empty());
        }
    }

    #[test]
    fn unlinked_cc_goes_to_clip_lane_and_cc1_is_mod_wheel() {
        let (mut app, lane) = recording_app();
        let cc = |cc, value| LiveEvent::ControlChange { cc, value };
        feed(
            &mut app,
            &[
                event(lane, on(60), 4.0),
                event(lane, cc(1, 20), 4.5),
                event(lane, cc(74, 100), 5.0),
                event(lane, LiveEvent::PitchBend(16383), 5.5),
                event(lane, off(60), 6.0),
            ],
        );
        stop(&mut app);
        let clip = &app.midi_library[0];
        let mut targets: Vec<String> = clip
            .automation_lanes
            .iter()
            .map(|l| l.target.label())
            .collect();
        targets.sort();
        assert_eq!(
            targets,
            vec!["CC 74 Cutoff (Brightness)", "Mod Wheel", "Pitch Bend"]
        );
        assert!(clip
            .automation_lanes
            .iter()
            .all(|l| l.target != Target::Cc(1)));
        for lane in &clip.automation_lanes {
            assert_eq!(lane.instances.len(), 1);
            assert_eq!(lane.instances[0].start_beat, 0.0);
            let curve = app
                .automation_library
                .iter()
                .find(|c| c.id == lane.instances[0].clip_id)
                .unwrap();
            assert_eq!(curve.points[0].time_beats, 0.0);
            assert_eq!(curve.points.last().unwrap().time_beats, curve.length_beats);
        }
    }

    #[test]
    fn track_deleted_mid_take_drops_it() {
        let (mut app, lane) = recording_app();
        feed(&mut app, &[event(lane, on(60), 4.0)]);
        let other = app.add_empty_instrument_track();
        assert_ne!(app.tracks[other].id, lane);
        app.remove_track(0);
        app.update_midi_recording();
        assert!(app.takes.midi_takes.is_empty());
        assert_eq!(
            app.status.text(),
            Some("Keys removed: its MIDI take was discarded")
        );
        stop(&mut app);
        assert!(app.midi_library.is_empty());
    }

    #[test]
    fn key_held_at_start_recorded_from_clip_start() {
        let (mut app, lane) = recording_app();
        let mut held = event(lane, on(64), 0.5);
        held.playing = false;
        feed(&mut app, &[held]);
        feed(&mut app, &[event(lane, on(60), 5.0)]);
        feed(
            &mut app,
            &[event(lane, off(64), 6.0), event(lane, off(60), 6.5)],
        );
        stop(&mut app);
        let notes = lane_notes(&app, 0);
        assert!(notes.contains(&(64, 0.0, 2.0)), "{notes:?}");
        assert!(notes.contains(&(60, 1.0, 1.5)), "{notes:?}");
    }

    #[test]
    fn a_midi_take_lands_on_the_take_track() {
        use crate::app_bus_hardware::{HardwareKind, PortPick, Signal};
        use crate::ui::bus_window::BusAction;
        let mut app = SlimphonicApp::for_test();
        app.midi.plug_for_test(&["Pad:Pad MIDI 1 20:0"]);
        let pad = crate::midi::DeviceId::new("Pad:Pad MIDI 1");
        let bus_idx = app.add_track(crate::InstrumentKind::Bus);
        let bus = app.tracks[bus_idx].id;
        app.apply_bus_action(bus, BusAction::SetKind(Some(HardwareKind::Input)));
        app.apply_bus_action(bus, BusAction::SetSignal(Signal::Midi));
        app.apply_bus_action(
            bus,
            BusAction::SetPort(Some(PortPick::Midi {
                id: pad.clone(),
                channel: 1,
            })),
        );
        let take_idx = app
            .take_track_idx(bus)
            .expect("a MIDI port makes the take track");
        let take = app.tracks[take_idx].id;
        assert_eq!(app.tracks[take_idx].kind, crate::TrackKind::Midi);
        assert!(app.tracks[take_idx].muted);
        app.recording = true;
        app.playing = true;
        app.update_midi_recording();

        let device = app.midi.devices().present_index_of(&pad).unwrap();
        let routes = app.live_routes();
        let reached: Vec<_> = crate::midi::routing::route(&routes, device, 0).collect();
        assert_eq!(
            reached.len(),
            1,
            "the claim routes the port to the take track"
        );
        assert_eq!(reached[0].0.id(), take);
        assert!(app.midi_lane_is_target(take), "and makes it record");

        feed(
            &mut app,
            &[event(take, on(60), 4.0), event(take, off(60), 5.0)],
        );
        stop(&mut app);
        assert_eq!(
            app.tracks[take_idx].midi_instances.len(),
            1,
            "the clip is on its lane"
        );
        assert!(lane_notes(&app, 0).iter().any(|n| n.0 == 60));

        // Unmuted, the take track plays its clips and hears no live port.
        app.tracks[take_idx].muted = false;
        let routes = app.live_routes();
        assert!(crate::midi::routing::route(&routes, device, 0)
            .next()
            .is_none());
        assert!(!app.midi_lane_is_target(take));
    }

    /// Played against 75 % swing, a note on the second sixteenth is kept where it is
    /// written (0.25 into the bar), and playback swings it back to where it was played.
    #[test]
    fn a_take_in_a_swung_project_is_stored_as_written_and_played_swung() {
        let (mut app, lane) = recording_app();
        app.swing = crate::swing::Swing::STRAIGHT.with_amount(75.0).unwrap();
        feed(
            &mut app,
            &[event(lane, on(60), 4.375), event(lane, off(60), 4.5)],
        );
        let take = &app.takes.midi_takes[&lane];
        assert!((take.notes[0].start_beat - 0.25).abs() < 1e-6);
        assert!((take.notes[0].length_beats - 0.25).abs() < 1e-6);
        app.publish_midi_notes(4.0);
        let published: Vec<(f32, f32)> = app.tracks[0].track.midi_notes.with_published(|s| {
            s.notes()
                .iter()
                .map(|n| (n.start_beat, n.length_beats))
                .collect()
        });
        assert_eq!(published.len(), 1);
        assert!((published[0].0 - 4.375).abs() < 1e-6, "{published:?}");
        assert!((published[0].1 - 0.125).abs() < 1e-6, "{published:?}");
    }

    #[test]
    fn running_take_is_heard_through_publish_midi_notes() {
        let (mut app, lane) = recording_app();
        feed(
            &mut app,
            &[
                event(lane, on(60), 5.0),
                event(lane, off(60), 5.5),
                event(lane, on(62), 6.0),
            ],
        );
        app.publish_midi_notes(4.0);
        let published: Vec<(u8, f32)> = app.tracks[0]
            .track
            .midi_notes
            .with_published(|s| s.notes().iter().map(|n| (n.note, n.start_beat)).collect());
        assert_eq!(
            published,
            vec![(60, 5.0)],
            "the held note waits for its end"
        );
    }

    #[test]
    fn a_recorded_take_marks_the_project_unsaved() {
        let (mut app, lane) = recording_app();
        app.mark_saved();
        let cc = LiveEvent::ControlChange { cc: 74, value: 100 };
        feed(
            &mut app,
            &[
                event(lane, on(60), 4.0),
                event(lane, cc, 4.5),
                event(lane, off(60), 5.0),
            ],
        );
        assert!(!app.differs_from_saved(), "nothing is final while it runs");
        stop(&mut app);
        assert!(app.differs_from_saved());
    }
}
