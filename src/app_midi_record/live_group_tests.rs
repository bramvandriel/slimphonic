//! Test-only: live keys recorded through the real chain short of the engine: the MIDI
//! thread's routing and held table, each track's live ring, the audio thread's capture rule
//! (`BlockCapture::capture`) and the recorder, on a Group and on a plain track.

use std::sync::atomic::AtomicU64;

use crate::live_events::{
    BlockCapture, CaptureQueue, CaptureSink, CapturedEvent, LiveEvent, LiveSource,
};
use crate::tempo_map::{SongClock, TempoMap};
use crate::SlimphonicApp;

const PAD_PORT: &str = "Pad:Pad MIDI 1 20:0";
/// The pad's registry index (1 is the computer keyboard).
const PAD: u16 = 2;
/// 120 BPM at 48 kHz: one beat is 24 000 samples.
static FLAT_120: TempoMap = TempoMap::flat(120.0);

const ON: [u8; 3] = [0x90, 60, 100];
const OFF: [u8; 3] = [0x80, 60, 0];
/// Polyphonic pressure on key 60: a per-note expression of the held note.
const PRESSURE: [u8; 3] = [0xA0, 60, 64];

/// An app recording and playing, a pad plugged in, the routes synced each send.
struct Rig {
    app: SlimphonicApp,
    queue: CaptureQueue,
    dropped: AtomicU64,
    /// Every event the capture rule took, in order.
    captured: Vec<CapturedEvent>,
}

impl Rig {
    fn new(app: SlimphonicApp) -> Self {
        let mut rig = Self {
            app,
            queue: CaptureQueue::new(),
            dropped: AtomicU64::new(0),
            captured: Vec::new(),
        };
        rig.app.midi.plug_for_test(&[PAD_PORT]);
        rig.app.recording = true;
        rig.app.playing = true;
        rig.app.update_midi_recording();
        rig
    }

    fn focus(&mut self, id: u64) {
        self.app.selection = crate::Selection::single(id);
    }

    /// `message` from the pad at song `beat`: each track's ring delivered in one block
    /// starting there, as the engine does, a frozen track's dropped uncaptured. Returns
    /// what each track was given, by track id.
    fn send(&mut self, beat: f64, message: &[u8]) -> Vec<(u64, LiveEvent, LiveSource)> {
        self.app.midi.set_routes(self.app.live_routes());
        self.app.midi.receive_from_for_test(PAD, message);
        let block = BlockCapture {
            base_sample: (beat * 24_000.0) as u64,
            song: SongClock::new(&FLAT_120, 48_000.0),
            playing: true,
            sink: Some(CaptureSink {
                queue: &self.queue,
                dropped: &self.dropped,
            }),
            ..BlockCapture::NONE
        };
        let mut delivered = Vec::new();
        for track in &self.app.tracks {
            while let Some((event, _, source)) = track.track.pop_live_event_timed() {
                if !track.is_frozen() {
                    block.capture(event, source, track.id, 0);
                }
                delivered.push((track.id, event, source));
            }
        }
        let captured: Vec<_> = std::iter::from_fn(|| self.queue.pop()).collect();
        for event in &captured {
            self.app.record_captured(*event, None);
        }
        self.captured.extend(captured);
        delivered
    }

    fn stop(&mut self) {
        self.app.playing = false;
        self.app.update_midi_recording();
    }

    /// The notes of the clips on `lane` as `(key, start, length)`, and their expressions.
    fn notes_on(&self, lane: u64) -> Vec<(u8, f32, f32, usize)> {
        let track = self.app.tracks.iter().find(|t| t.id == lane).unwrap();
        track
            .midi_instances
            .iter()
            .flat_map(|inst| {
                let clip = self.app.midi_library.iter().find(|c| c.id == inst.midi_id);
                clip.unwrap()
                    .notes
                    .iter()
                    .map(|n| (n.note, n.start_beat, n.length_beats, n.expressions.len()))
            })
            .collect()
    }

    /// The captured note-offs, by lane.
    fn offs(&self) -> Vec<u64> {
        self.captured
            .iter()
            .filter(|c| matches!(c.event, LiveEvent::NoteOff { .. }))
            .map(|c| c.lane)
            .collect()
    }
}

/// A Group of `members` empty instruments; returns the app, the Group's id and the members'.
fn group_of(members: usize) -> (SlimphonicApp, u64, Vec<u64>) {
    let mut app = SlimphonicApp::new(eframe::egui::Context::default(), None, None);
    let ids: Vec<u64> = (0..members)
        .map(|_| {
            let idx = app.add_empty_instrument_track();
            app.tracks[idx].id
        })
        .collect();
    let group = app.group_tracks(&ids).expect("grouped");
    (app, group, ids)
}

/// One key held from beat 4 to beat 5 on the focused `lane`, then Stop at beat 8.
fn play_one_key(rig: &mut Rig, lane: u64) {
    rig.focus(lane);
    rig.send(4.0, &ON);
    rig.send(5.0, &OFF);
    rig.app
        .takes
        .midi_takes
        .values_mut()
        .for_each(|t| t.note_playhead(8.0));
    rig.stop();
}

#[test]
fn a_key_on_a_group_is_recorded_on_its_take_with_the_length_played_and_nothing_on_the_member() {
    crate::settings::with_temp_config_home(|| {
        let (app, group, members) = group_of(1);
        let mut rig = Rig::new(app);
        play_one_key(&mut rig, group);
        assert_eq!(
            rig.notes_on(group),
            [(60, 0.0, 1.0, 0)],
            "the played length"
        );
        assert!(rig.notes_on(members[0]).is_empty());
        assert_eq!(rig.offs(), [group], "the off on the Group's lane");
    });
}

#[test]
fn a_key_on_a_group_of_two_is_recorded_once_and_the_unrecorded_copys_off_nowhere() {
    crate::settings::with_temp_config_home(|| {
        let (app, group, members) = group_of(2);
        let mut rig = Rig::new(app);
        play_one_key(&mut rig, group);
        assert_eq!(rig.notes_on(group), [(60, 0.0, 1.0, 0)]);
        for member in members {
            assert!(rig.notes_on(member).is_empty());
        }
        assert_eq!(rig.offs(), [group], "one off, the carrier's");
    });
}

#[test]
fn a_key_on_a_group_whose_chain_runs_is_recorded_on_its_take_as_before() {
    crate::settings::with_temp_config_home(|| {
        let (app, group, members) = group_of(2);
        let idx = app.tracks.iter().position(|t| t.id == group).unwrap();
        app.tracks[idx]
            .track
            .midi_effects
            .edit(|s| s.push(crate::app_midi::group_chain_tests::midi_slot()));
        let mut rig = Rig::new(app);
        play_one_key(&mut rig, group);
        assert_eq!(rig.notes_on(group), [(60, 0.0, 1.0, 0)]);
        for member in members {
            assert!(rig.notes_on(member).is_empty());
        }
        assert_eq!(rig.offs(), [group]);
    });
}

#[test]
fn a_per_note_expression_during_a_key_on_a_group_is_recorded_on_the_groups_take() {
    crate::settings::with_temp_config_home(|| {
        let (app, group, _) = group_of(2);
        let mut rig = Rig::new(app);
        rig.focus(group);
        rig.send(4.0, &ON);
        rig.send(4.5, &PRESSURE);
        rig.send(5.0, &OFF);
        rig.stop();
        assert_eq!(
            rig.notes_on(group),
            [(60, 0.0, 1.0, 1)],
            "with its pressure"
        );
        let expressions: Vec<_> = rig
            .captured
            .iter()
            .filter(|c| matches!(c.event, LiveEvent::NoteExpression { .. }))
            .map(|c| c.lane)
            .collect();
        assert_eq!(expressions, [group], "captured once, on the Group's lane");
    });
}

#[test]
fn a_latched_keys_off_is_recorded_on_the_lane_its_on_was() {
    crate::settings::with_temp_config_home(|| {
        let (app, group, _) = group_of(2);
        let mut rig = Rig::new(app);
        rig.app.midi.set_latch(true);
        rig.focus(group);
        rig.send(4.0, &ON);
        rig.send(5.0, &OFF);
        // The next press ends the latched key, then sounds.
        rig.send(6.0, &[0x90, 62, 100]);
        rig.send(7.0, &[0x80, 62, 0]);
        rig.app.midi.set_latch(false);
        rig.send(7.5, &[]);
        rig.stop();
        let notes = rig.notes_on(group);
        assert_eq!(notes[0], (60, 0.0, 2.0, 0), "held until the next press");
        assert_eq!(notes[1], (62, 2.0, 1.5, 0), "until Latch went off");
        assert_eq!(rig.offs(), [group, group]);
    });
}

#[test]
fn a_key_on_a_plain_instrument_is_recorded_on_its_own_lane() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(eframe::egui::Context::default(), None, None);
        let idx = app.add_empty_instrument_track();
        let lane = app.tracks[idx].id;
        let mut rig = Rig::new(app);
        play_one_key(&mut rig, lane);
        assert_eq!(rig.notes_on(lane), [(60, 0.0, 1.0, 0)]);
        assert_eq!(rig.offs(), [lane]);
    });
}

/// Freezes `id` as a Dry render of the first bar, as far as the GUI's model goes.
fn freeze(app: &mut SlimphonicApp, id: u64) {
    let track = app.tracks.iter_mut().find(|t| t.id == id).unwrap();
    track.frozen = Some(crate::Frozen {
        render: 1,
        tap: crate::audio::TapPoint::Dry,
        start_beat: 0.0,
        frames: 96_000,
        sample_rate: 48_000,
        song_end_secs: 2.0,
        meter_denominator: 4,
        song_end_beats: 4.0,
        stale: false,
        stale_why: String::new(),
        baseline: None,
    });
}

#[test]
fn a_group_whose_first_member_is_frozen_is_recorded_through_the_next_which_sounds_the_key() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, group, members) = group_of(2);
        freeze(&mut app, members[0]);
        let mut rig = Rig::new(app);
        rig.focus(group);
        let delivered = rig.send(4.0, &ON);
        let on_second: Vec<_> = delivered
            .iter()
            .filter(|(id, event, _)| *id == members[1] && matches!(event, LiveEvent::NoteOn { .. }))
            .map(|(_, _, source)| source.record_lane)
            .collect();
        assert_eq!(
            on_second,
            [Some(group)],
            "it sounds there and carries the take"
        );
        rig.send(5.0, &OFF);
        rig.stop();
        assert_eq!(rig.notes_on(group), [(60, 0.0, 1.0, 0)]);
    });
}

#[test]
fn a_group_whose_every_member_is_frozen_is_no_record_target_and_record_now_says_why() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, group, members) = group_of(2);
        for &member in &members {
            freeze(&mut app, member);
        }
        let first = app
            .tracks
            .iter()
            .find(|t| t.id == members[0])
            .unwrap()
            .name
            .clone();
        let mut rig = Rig::new(app);
        rig.focus(group);
        assert!(!rig.app.midi_lane_is_target(group));
        assert!(
            !rig.app.will_record_midi_lanes().contains(&group),
            "no pulse"
        );
        rig.app.record_midi_now(group);
        assert!(!rig.app.takes.midi_record_now.contains(&group));
        assert_eq!(
            rig.app.status.text(),
            Some(format!("Unfreeze {first} to edit it").as_str())
        );
        rig.send(4.0, &ON);
        rig.send(5.0, &OFF);
        rig.stop();
        assert!(rig.notes_on(group).is_empty());
        assert!(rig.captured.is_empty());
    });
}

#[test]
fn a_frozen_instrument_is_no_record_target_and_record_now_says_why() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(eframe::egui::Context::default(), None, None);
        let idx = app.add_empty_instrument_track();
        let (lane, name) = (app.tracks[idx].id, app.tracks[idx].name.clone());
        freeze(&mut app, lane);
        let mut rig = Rig::new(app);
        rig.focus(lane);
        assert!(!rig.app.midi_lane_is_target(lane));
        rig.app.record_midi_now(lane);
        assert_eq!(
            rig.app.status.text(),
            Some(format!("Unfreeze {name} to edit it").as_str())
        );
        play_one_key(&mut rig, lane);
        assert!(rig.notes_on(lane).is_empty());
    });
}
