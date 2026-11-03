//! The standalone clip-audition transport: previewing a MIDI clip from
//! the library/piano roll independent of the song transport (see
//! `ClipPreview`).

use eframe::egui;

use std::sync::Arc;

use crate::audio::TrackHandle;
use crate::midi_clip::MidiNote;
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

impl ClipPreview {
    fn note_on(&self, pitch: u8, velocity: u8) {
        for handle in &self.handles {
            handle.note_on(pitch, velocity);
        }
    }

    fn note_off(&self, pitch: u8, release: u8) {
        for handle in &self.handles {
            handle.note_off_velocity(pitch, release);
        }
    }
}

/// Note-offs for the `sounding` notes whose end is at or before `beat`.
pub(crate) fn release_ended(
    handles: &[Arc<TrackHandle>],
    sounding: &mut Vec<(u8, f32, u8)>,
    beat: f32,
) {
    sounding.retain(|&(pitch, off_beat, release)| {
        let done = off_beat <= beat;
        if done {
            for handle in handles {
                handle.note_off_velocity(pitch, release);
            }
        }
        !done
    });
}

/// Note-ons for the clip notes whose start `onset` accepts, each followed
/// by its expressions, remembered in `sounding` with their end beat and
/// release velocity.
pub(crate) fn start_notes(
    handles: &[Arc<TrackHandle>],
    sounding: &mut Vec<(u8, f32, u8)>,
    notes: &[MidiNote],
    onset: impl Fn(f32) -> bool,
) {
    for n in notes.iter().filter(|n| onset(n.start_beat)) {
        for handle in handles {
            handle.note_on(n.note, n.velocity);
            for e in &n.expressions {
                if let Some(p) = e.points.first() {
                    handle.note_expression(n.note, e.kind, p.value);
                }
            }
        }
        sounding.push((n.note, n.start_beat + n.length_beats, n.release_velocity));
    }
}

/// Note-offs for everything in `sounding`, which it then empties.
pub(crate) fn release_all(handles: &[Arc<TrackHandle>], sounding: &mut Vec<(u8, f32, u8)>) {
    for &(pitch, _, release) in sounding.iter() {
        for handle in handles {
            handle.note_off_velocity(pitch, release);
        }
    }
    sounding.clear();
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

    /// Starts (or restarts) `ClipPreview` for `clip_id`; a no-op if
    /// unplaced. Stops the main transport first: the two must never run at
    /// once on the same track (`toggle_playback` enforces the other
    /// direction).
    pub(crate) fn start_clip_preview(&mut self, clip_id: u64) {
        self.stop_clip_preview();
        self.stop_clip_play();
        self.stop_song_for_preview();
        let Some(track_id) = self.resolved_preview_track_id(clip_id) else {
            return;
        };
        let total = crate::track_hierarchy::midi_destination_uncapped(&self.tracks, track_id).len();
        if total > MAX_MIDI_DESTINATION {
            self.status_message = Some(format!(
                "Previewing the first {MAX_MIDI_DESTINATION} of {total} instruments in this Group."
            ));
        }
        self.clip_preview = Some(ClipPreview {
            clip_id,
            track_id,
            handles: self.midi_destination_handles(track_id),
            loop_start_time: self.ui_time,
            cursor_beat: -0.001,
            sounding: Vec::new(),
        });
    }

    /// Releases every currently-sounding preview note and clears
    /// `clip_preview`, if any is active. Safe to call unconditionally.
    pub(crate) fn stop_clip_preview(&mut self) {
        if let Some(preview) = self.clip_preview.take() {
            for &(pitch, _, release) in &preview.sounding {
                preview.note_off(pitch, release);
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

    /// Space in an automation clip editor: stop the song if it plays, else
    /// play it from the loop range's start when there is one, else from the
    /// clip's earliest placement on any track, or from the song's start
    /// when it isn't placed.
    pub(crate) fn toggle_song_from_automation_clip(&mut self, clip_id: u64) {
        if self.stop_song_if_playing() {
            return;
        }
        let start_beat = match self.song_loop.active() {
            Some(range) => range.start(),
            None => first_automation_placement(&self.tracks, clip_id).unwrap_or(0.0),
        };
        self.play_song_from(start_beat);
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
            self.clip_preview = None;
            return;
        };
        let beats_per_bar = self.bar_beats();
        // Loop only with an explicit loop end; otherwise a single
        // play-through. A loop plays the intro before its start once,
        // like a placed instance (`midi_clip::content_beat_at`).
        let region = clip.loop_region();
        let looping = region.is_some();
        let (loop_start, loop_end) = region
            .map(|r| (r.start, r.end))
            .unwrap_or((0.0, clip.length_beats(beats_per_bar).max(0.25)));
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
            for &(pitch, _, release) in &preview.sounding {
                preview.note_off(pitch, release);
            }
            self.clip_preview = None;
            return;
        }

        if wrapped {
            for n in &clip.notes {
                if n.start_beat > preview.cursor_beat && n.start_beat < loop_end {
                    preview.note_on(n.note, n.velocity);
                    preview.sounding.push((
                        n.note,
                        n.start_beat + n.length_beats,
                        n.release_velocity,
                    ));
                }
            }
            for &(pitch, _, release) in &preview.sounding {
                preview.note_off(pitch, release);
            }
            preview.sounding.clear();
        } else {
            release_ended(&preview.handles, &mut preview.sounding, cur_beat);
        }
        let (handles, sounding) = (&preview.handles, &mut preview.sounding);
        start_notes(handles, sounding, &clip.notes, |start| {
            if wrapped {
                start >= loop_start && start <= cur_beat
            } else {
                start > preview.cursor_beat && start <= cur_beat
            }
        });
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
fn first_automation_placement(tracks: &[crate::Track], clip_id: u64) -> Option<f32> {
    tracks
        .iter()
        .flat_map(|t| &t.automation_instances)
        .filter(|inst| inst.clip_id == clip_id)
        .map(|inst| inst.start_beat)
        .min_by(f32::total_cmp)
}

#[cfg(test)]
mod audition_expression_tests {
    use super::*;
    use crate::live_events::LiveEvent;
    use crate::midi_clip::NoteExpressionKind;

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
        start_notes(&handles, &mut sounding, &[shaped, plain], |_| true);
        release_all(&handles, &mut sounding);

        let mut events = Vec::new();
        while let Some(e) = handle.pop_live_event() {
            events.push(e);
        }
        assert_eq!(
            events,
            [
                LiveEvent::NoteOn {
                    note: 60,
                    velocity: 100,
                    channel: 0
                },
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
                LiveEvent::NoteOn {
                    note: 64,
                    velocity: 100,
                    channel: 0
                },
                LiveEvent::NoteOffVelocity {
                    note: 60,
                    velocity: 90,
                    channel: 0
                },
                LiveEvent::NoteOffVelocity {
                    note: 64,
                    velocity: 64,
                    channel: 0
                },
            ]
        );
    }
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
