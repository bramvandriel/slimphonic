//! When notes reach an instrument: sample offsets inside a block, retriggers, catch-up onsets, live events and the segment scan.

use super::*;
use crate::midi_clip::{ExpressionPoint, ExpressionValues, NoteExpressionKind};
use crate::note_log::{RecordingSink, TapEvent, TapKind};

/// 120 BPM at 48kHz: one beat is 24000 samples, so a note placed at
/// sample 100 must reach the instrument at offset 100 of the first
/// 256-frame block, and its end at sample 180 in the same block.
#[test]
fn notes_are_delivered_with_their_sample_offset_inside_the_block() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let track = TrackHandle::new(1);
    track.set_instrument(Some(Box::new(OffsetTrackingInstrument {
        events: events.clone(),
    })));
    track.set_midi_notes(vec![PlacedMidiNote {
        start_beat: 100.0 / 24000.0,
        length_beats: 80.0 / 24000.0,
        note: 60,
        velocity: 100,
        release_velocity: 64,
        expressions: Default::default(),
        bypass: false,
    }]);
    let harness = MixHarness::new(vec![track]);
    harness.playing.store(true, Ordering::Relaxed);
    harness.render_block();
    assert_eq!(
        *events.lock_ignore_poison(),
        vec![(60, true, 100), (60, false, 180)]
    );
}

/// A note ending mid-block used to be re-fired as a "catch-up"
/// onset in that same block (the sweep ran first, cleared its
/// active flag, and the note still ended after `block_start`),
/// giving every note a one-block blip at its end.
#[test]
fn a_note_ending_mid_block_is_released_once_and_not_retriggered() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let track = TrackHandle::new(1);
    track.set_instrument(Some(Box::new(OffsetTrackingInstrument {
        events: events.clone(),
    })));
    track.set_midi_notes(vec![PlacedMidiNote {
        start_beat: 0.0,
        length_beats: 300.0 / 24000.0,
        note: 60,
        velocity: 100,
        release_velocity: 64,
        expressions: Default::default(),
        bypass: false,
    }]);
    let harness = MixHarness::new(vec![track]);
    harness.playing.store(true, Ordering::Relaxed);
    for _ in 0..3 {
        harness.render_block();
    }
    assert_eq!(
        *events.lock_ignore_poison(),
        vec![(60, true, 0), (60, false, 44)]
    );
}

/// Two overlapping same-pitch notes across a block boundary: the
/// first one's note-off (due at sample 300, offset 44 of block 2)
/// is pulled forward to the second's onset (sample 280, offset 24)
/// and delivered *before* it, so the retrigger isn't cut short.
#[test]
fn an_overlapping_same_pitch_retrigger_gets_off_then_on_at_the_new_onset() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let track = TrackHandle::new(1);
    track.set_instrument(Some(Box::new(OffsetTrackingInstrument {
        events: events.clone(),
    })));
    track.set_midi_notes(vec![
        PlacedMidiNote {
            start_beat: 0.0,
            length_beats: 300.0 / 24000.0,
            note: 60,
            velocity: 100,
            release_velocity: 64,
            expressions: Default::default(),
            bypass: false,
        },
        PlacedMidiNote {
            start_beat: 280.0 / 24000.0,
            length_beats: 2.0,
            note: 60,
            velocity: 100,
            release_velocity: 64,
            expressions: Default::default(),
            bypass: false,
        },
    ]);
    let harness = MixHarness::new(vec![track]);
    harness.playing.store(true, Ordering::Relaxed);
    harness.render_block();
    harness.render_block();
    assert_eq!(
        *events.lock_ignore_poison(),
        vec![(60, true, 0), (60, false, 24), (60, true, 24)]
    );
}

/// Starting or seeking into the middle of a note must still trigger
/// it (`catch_up_onset`).
#[test]
fn starting_playback_mid_note_still_triggers_it() {
    let on = Arc::new(Mutex::new(Vec::new()));
    let track = TrackHandle::new(0);
    track.set_instrument(Some(Box::new(NoteTrackingInstrument {
        on: on.clone(),
        off: Arc::new(Mutex::new(Vec::new())),
    })));
    track.set_input_gain(100.0);
    track.set_output_gain(100.0);
    track.set_pan(50.0);
    // At the harness's 120bpm, one beat is 24000 samples @ 48kHz — a
    // 4-beat-long note spans samples [0, 96000).
    track.set_midi_notes(vec![PlacedMidiNote {
        note: 60,
        velocity: 100,
        start_beat: 0.0,
        length_beats: 4.0,
        release_velocity: 64,
        expressions: Default::default(),
        bypass: false,
    }]);

    let harness = MixHarness::new(vec![track]);
    harness.playing.store(true, Ordering::Relaxed);
    // Squarely inside the note, nowhere near its start sample.
    harness.playhead_samples.store(10_000, Ordering::Relaxed);
    harness.render_block();

    assert_eq!(*on.lock_ignore_poison(), vec![60], "expected the in-progress note to be triggered on the first block after the playhead jumped into the middle of it");
}

/// The catch-up path must fire only on the block right after a jump —
/// not keep retriggering the same in-progress note on every
/// subsequent block of ordinary, continuous playback.
#[test]
fn mid_note_catch_up_does_not_repeat_on_later_blocks() {
    let on = Arc::new(Mutex::new(Vec::new()));
    let track = TrackHandle::new(0);
    track.set_instrument(Some(Box::new(NoteTrackingInstrument {
        on: on.clone(),
        off: Arc::new(Mutex::new(Vec::new())),
    })));
    track.set_input_gain(100.0);
    track.set_output_gain(100.0);
    track.set_pan(50.0);
    track.set_midi_notes(vec![PlacedMidiNote {
        note: 60,
        velocity: 100,
        start_beat: 0.0,
        length_beats: 4.0,
        release_velocity: 64,
        expressions: Default::default(),
        bypass: false,
    }]);

    let harness = MixHarness::new(vec![track]);
    harness.playing.store(true, Ordering::Relaxed);
    harness.playhead_samples.store(10_000, Ordering::Relaxed);
    harness.render_block();
    // The harness doesn't advance the playhead; simulate one block.
    harness
        .playhead_samples
        .store(10_000 + 256, Ordering::Relaxed);
    harness.render_block();

    assert_eq!(
        *on.lock_ignore_poison(),
        vec![60],
        "expected exactly one note_on total, not a retrigger on the following continuous block"
    );
}

/// Step 5.3: live events reach the instrument at the offsets their
/// arrival times give, notes and controllers alike.
#[test]
fn live_events_reach_the_instrument_at_their_arrival_offsets() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let track = TrackHandle::new(1);
    track.set_instrument(Some(Box::new(OffsetTrackingInstrument {
        events: events.clone(),
    })));
    let prev = 5_000_000_000;
    let ms = 1_000_000;
    track.live_events.push_at(
        crate::live_events::LiveEvent::NoteOn {
            note: 60,
            velocity: 100,
            channel: 0,
        },
        prev + 2 * ms,
        crate::live_events::LiveSource::NONE,
    );
    track.live_events.push_at(
        crate::live_events::LiveEvent::NoteOff {
            note: 60,
            channel: 0,
        },
        prev + 7 * ms,
        crate::live_events::LiveSource::NONE,
    );
    let timing = crate::live_events::LiveTiming {
        prev_block_start_ns: prev,
        sample_rate: 48_000,
        frames: 512,
    };
    let mut slot = track.instrument.lock_for_test();
    track.drain_live_events(
        slot.as_mut().unwrap().as_mut(),
        &timing,
        &crate::live_events::BlockCapture::NONE,
        &crate::audio::DropoutCounters::default(),
    );
    drop(slot);
    assert_eq!(
        *events.lock_ignore_poison(),
        vec![(60, true, 96), (60, false, 336)]
    );
}

/// `SortedNotes::in_segment` never drops a note the full scan would
/// act on: over random, unsorted, overlapping notes (long, zero-length,
/// negative-start) and random segments and tempos, every note that
/// starts in the segment or spans its start is in the slice.
#[test]
fn in_segment_keeps_every_note_the_full_scan_would_consider() {
    let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut rand = move || {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (seed >> 33) as f32 / (1u64 << 31) as f32
    };
    for round in 0..200 {
        let notes: Vec<PlacedMidiNote> = (0..(1 + round % 60))
            .map(|_| PlacedMidiNote {
                note: 60,
                start_beat: rand() * 64.0 - 2.0,
                length_beats: match (rand() * 4.0) as u32 {
                    0 => 0.0,
                    1 => rand() * 40.0,
                    _ => rand() * 0.5,
                },
                velocity: 100,
                release_velocity: 64,
                expressions: Default::default(),
                bypass: false,
            })
            .collect();
        let sorted = SortedNotes::new(notes.clone());
        for _ in 0..50 {
            let tempo = 40.0 + rand() as f64 * 200.0;
            let sr = 48_000.0;
            let seg_start = (rand() as f64 * 70.0 * 60.0 / tempo * sr) as i64 - 4_000;
            let seg_end = seg_start + 1 + (rand() * 1024.0) as i64;
            let map = TempoMap::flat(tempo);
            let slice = sorted.in_segment(seg_start, seg_end, &SongClock::new(&map, sr));
            for n in &notes {
                let start = crate::time::frame_at_beat(n.start_beat as f64, tempo, sr);
                let end = crate::time::frame_at_beat(n.end_beat(), tempo, sr);
                let onset = start >= seg_start && start < seg_end;
                let spans = start < seg_start && end > seg_start;
                if onset || spans {
                    assert!(
                        slice.contains(n),
                        "{n:?} missing for [{seg_start}, {seg_end}) at {tempo} bpm"
                    );
                }
            }
        }
    }
}

/// Notes published out of order still play in time order.
#[test]
fn unsorted_notes_play_in_order() {
    let (track, calls) = spy_track(1);
    track.set_midi_notes(vec![
        PlacedMidiNote {
            note: 67,
            start_beat: 1.0,
            length_beats: 0.1,
            velocity: 100,
            release_velocity: 64,
            expressions: Default::default(),
            bypass: false,
        },
        PlacedMidiNote {
            note: 60,
            start_beat: 0.0,
            length_beats: 0.1,
            velocity: 100,
            release_velocity: 64,
            expressions: Default::default(),
            bypass: false,
        },
        PlacedMidiNote {
            note: 64,
            start_beat: 0.5,
            length_beats: 0.1,
            velocity: 100,
            release_velocity: 64,
            expressions: Default::default(),
            bypass: false,
        },
    ]);
    let harness = MixHarness::new(vec![track]);
    harness.playing.store(true, Ordering::Relaxed);
    for _ in 0..200 {
        harness.render_block();
    }
    let ons: Vec<Spied> = notes_and_resets(&calls)
        .into_iter()
        .filter(|c| matches!(c, Spied::On(_)))
        .collect();
    assert_eq!(ons, vec![Spied::On(60), Spied::On(64), Spied::On(67)]);
}

/// The audio thread's live drain flags its events, a scheduled one doesn't.
#[test]
fn the_live_event_drain_marks_events_live() {
    #[derive(Default)]
    struct Seen(Vec<(&'static str, bool)>);
    impl crate::instrument::Instrument for Seen {
        fn note_on(&mut self, _: u8, _: u8) {}
        fn note_off(&mut self, _: u8) {}
        fn note_on_at(&mut self, _: u8, _: u8, _: u8, _: u32, live: bool) {
            self.0.push(("on", live));
        }
        fn note_off_at(&mut self, _: u8, _: u8, _: u8, _: u32, live: bool) {
            self.0.push(("off", live));
        }
        fn control_change_at(&mut self, _: u8, _: u8, _: u8, _: u32, live: bool) {
            self.0.push(("cc", live));
        }
        fn pitch_bend_at(&mut self, _: u16, _: u8, _: u32, live: bool) {
            self.0.push(("pb", live));
        }
        fn render(
            &mut self,
            _: &mut [f32],
            _: usize,
            _: u32,
            _: f32,
            _: f32,
            _: &crate::instrument::TransportInfo,
        ) {
        }
        fn reset(&mut self) {}
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }
    use crate::live_events::LiveEvent;
    let handle = TrackHandle::new(1);
    for event in [
        LiveEvent::NoteOn {
            note: 60,
            velocity: 100,
            channel: 0,
        },
        LiveEvent::NoteOff {
            note: 60,
            channel: 0,
        },
        LiveEvent::PitchBend(9000),
        LiveEvent::ControlChange { cc: 1, value: 5 },
    ] {
        handle
            .live_events
            .push_at(event, 1, crate::live_events::LiveSource::NONE);
    }
    let mut seen = Seen::default();
    handle.drain_live_events(
        &mut seen,
        &crate::live_events::LiveTiming::IMMEDIATE,
        &crate::live_events::BlockCapture::NONE,
        &crate::audio::DropoutCounters::default(),
    );
    assert_eq!(
        seen.0,
        [("on", true), ("off", true), ("pb", true), ("cc", true)]
    );
}

type MutedRig = (
    Arc<TrackHandle>,
    Arc<Mutex<Vec<(u8, bool, u32)>>>,
    MixHarness,
);

fn muted_track_with_events() -> MutedRig {
    let events = Arc::new(Mutex::new(Vec::new()));
    let track = TrackHandle::new(1);
    track.set_instrument(Some(Box::new(OffsetTrackingInstrument {
        events: events.clone(),
    })));
    let harness = MixHarness::new(vec![track.clone()]);
    (track, events, harness)
}

#[test]
fn notes_played_to_a_muted_track_do_not_fire_on_unmute() {
    let (track, events, harness) = muted_track_with_events();
    track.set_muted(true);
    track.note_on(60, 100);
    harness.render_block();
    track.set_muted(false);
    harness.render_block();
    // The reset on the way back may send offs; no note starts.
    assert!(events.lock_ignore_poison().iter().all(|(_, on, _)| !on));
}

#[test]
fn a_note_held_before_mute_is_released_while_muted() {
    let (track, events, harness) = muted_track_with_events();
    track.note_on(60, 100);
    harness.render_block();
    track.set_muted(true);
    track.note_off(60);
    harness.render_block();
    let events = events.lock_ignore_poison();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0], (60, true, 0));
    assert_eq!((events[1].0, events[1].1), (60, false));
}

// ---- Notes that bypass the MIDI effects (`PlacedMidiNote::bypass`) ----

/// A note at `pitch` from beat `start` for `length` beats, bypassing when `bypass`.
fn bypassing(pitch: u8, start: f32, length: f32, bypass: bool) -> CurvedNote {
    CurvedNote::plain(PlacedMidiNote {
        note: pitch,
        start_beat: start,
        length_beats: length,
        velocity: 90,
        release_velocity: 64,
        expressions: Default::default(),
        bypass,
    })
}

/// One track's notes scheduled block by block into the collecting sink the MIDI effects
/// stage feeds, which keeps each event's flags.
struct FlagRig {
    track: Arc<TrackHandle>,
    offs: Vec<QueuedOff>,
    ons: Vec<Onset>,
    log: Vec<TapEvent>,
}

impl FlagRig {
    fn new(notes: Vec<CurvedNote>) -> Self {
        let track = TrackHandle::new(1);
        track.set_curved_notes(notes);
        Self {
            track,
            offs: Vec::with_capacity(NOTES_RESERVED),
            ons: Vec::with_capacity(NOTES_RESERVED),
            log: Vec::with_capacity(crate::note_log::NOTE_LOG_ROOM),
        }
    }

    /// One block at song sample `base`: `(kind, key, offset, bypass)` of what it sent, in time
    /// order as the stage reads it.
    fn block(
        &mut self,
        base: i64,
        frames: usize,
        wrap_at: Option<u32>,
        rechase: bool,
        stop_offset: Option<u32>,
    ) -> Vec<(TapKind, u8, u32, bool)> {
        self.log.clear();
        let track = self.track.clone();
        let mut sink = RecordingSink::new(None, &mut self.log);
        crate::lock::as_audio_thread(|| {
            track.refresh_published();
            schedule_block(
                &track,
                &mut sink,
                &mut self.offs,
                &mut self.ons,
                base,
                frames,
                wrap_at,
                0,
                rechase,
                stop_offset,
                &song_120(),
            );
        });
        crate::note_log::sort_by_offset(&mut self.log);
        self.log
            .iter()
            .map(|e| (e.kind, e.key, e.offset_frames, e.is_bypass()))
            .collect()
    }
}

const TUNING: TapKind = TapKind::Expression(NoteExpressionKind::Tuning);

#[test]
fn a_bypassing_notes_on_start_expression_mid_note_point_and_later_off_all_carry_the_flag_and_the_next_notes_do_not(
) {
    // 120 BPM at 48 kHz: one beat is 24 000 samples, blocks of a quarter beat.
    let mut slide = bypassing(60, 0.0, 1.0, true);
    slide.note.expressions = ExpressionValues {
        tuning: Some(0.5),
        ..Default::default()
    };
    slide.curves[0] = vec![
        ExpressionPoint {
            offset_beats: 0.0,
            value: 0.5,
        },
        ExpressionPoint {
            offset_beats: 0.5,
            value: 1.0,
        },
    ];
    let mut rig = FlagRig::new(vec![slide, bypassing(62, 1.0, 0.25, false)]);
    let mut sent = Vec::new();
    for block in 0..6 {
        let base = block * 6_000;
        sent.extend(
            rig.block(base, 6_000, None, false, None)
                .into_iter()
                .map(|(kind, key, offset, bypass)| (kind, key, base as u32 + offset, bypass)),
        );
    }
    assert_eq!(
        sent,
        [
            (TapKind::NoteOn, 60, 0, true),
            (TUNING, 60, 0, true),
            (TUNING, 60, 12_000, true),
            (TapKind::NoteOn, 62, 24_000, false),
            (TapKind::NoteOff, 60, 24_000, true),
            (TapKind::NoteOff, 62, 30_000, false),
        ]
    );
}

#[test]
fn a_same_pitch_takeover_ends_the_earlier_note_on_its_own_path_in_either_order() {
    for first_bypasses in [true, false] {
        let mut rig = FlagRig::new(vec![
            bypassing(60, 0.0, 1.0, first_bypasses),
            bypassing(60, 0.5, 1.0, !first_bypasses),
        ]);
        assert_eq!(
            rig.block(0, 24_000, None, false, None),
            [
                (TapKind::NoteOn, 60, 0, first_bypasses),
                (TapKind::NoteOff, 60, 12_000, first_bypasses),
                (TapKind::NoteOn, 60, 12_000, !first_bypasses),
            ],
            "first bypasses: {first_bypasses}"
        );
        assert_eq!(
            rig.block(24_000, 24_000, None, false, None),
            [(TapKind::NoteOff, 60, 12_000, !first_bypasses)],
            "the second's own off, first bypasses: {first_bypasses}"
        );
    }
}

#[test]
fn a_loop_wrap_a_seek_and_a_render_stop_end_a_bypassing_note_with_the_flag() {
    let held = || FlagRig::new(vec![bypassing(60, 0.0, 4.0, true)]);
    let off_at = |sent: &[(TapKind, u8, u32, bool)], at: u32| {
        sent.contains(&(TapKind::NoteOff, 60, at, true))
    };
    // A wrap at frame 100 (the loop's start is song sample 0, where the note is chased again).
    let mut rig = held();
    rig.block(0, 256, None, false, None);
    let sent = rig.block(256, 256, Some(100), false, None);
    assert!(off_at(&sent, 100), "loop wrap: {sent:?}");
    // A seek chases the note again after ending it at frame 0.
    let mut rig = held();
    rig.block(0, 256, None, false, None);
    let sent = rig.block(10_000, 256, None, true, None);
    assert!(off_at(&sent, 0), "seek: {sent:?}");
    // A render's stop ends it at the stop frame.
    let mut rig = held();
    rig.block(0, 256, None, false, None);
    let sent = rig.block(256, 256, None, false, Some(50));
    assert!(off_at(&sent, 50), "render stop: {sent:?}");
    assert!(
        sent.iter().all(|&(_, _, _, bypass)| bypass),
        "every event of a bypassing note bypasses: {sent:?}"
    );
}

// ---- Every live event kind reaches the instrument as the drain sends it ----

/// Every call an instrument gets, as a `TapEvent` whose `flags` are the ones
/// `set_event_flags` set at the time, with the call's `live`.
pub(super) type Calls = Arc<Mutex<Vec<(TapEvent, bool)>>>;

pub(super) struct CallRecorder {
    pub(super) calls: Calls,
    pub(super) flags: u8,
}

impl CallRecorder {
    /// `event` (no note id) as the call got it, with the flags set at the time.
    fn record(&mut self, event: TapEvent, live: bool) {
        let flags = self.flags;
        self.calls
            .lock_ignore_poison()
            .push((TapEvent { flags, ..event }, live));
    }
}

impl crate::instrument::Instrument for CallRecorder {
    fn note_on(&mut self, note: u8, velocity: u8) {
        self.note_on_at(note, velocity, 0, 0, false);
    }
    fn note_off(&mut self, note: u8) {
        self.note_off_at(note, 0, 0, 0, false);
    }
    fn note_on_at(&mut self, note: u8, velocity: u8, channel: u8, at: u32, live: bool) {
        let a = f32::from(velocity);
        self.record(TapEvent::new(TapKind::NoteOn, note, channel, a, at), live);
    }
    fn note_off_at(&mut self, note: u8, velocity: u8, channel: u8, at: u32, live: bool) {
        let a = f32::from(velocity);
        self.record(TapEvent::new(TapKind::NoteOff, note, channel, a, at), live);
    }
    fn note_expression_at(
        &mut self,
        note: u8,
        channel: u8,
        note_id: i32,
        kind: NoteExpressionKind,
        value: f32,
        at: u32,
        live: bool,
    ) {
        let event = TapEvent::new(TapKind::Expression(kind), note, channel, value, at);
        self.record(TapEvent { note_id, ..event }, live);
    }
    fn set_event_flags(&mut self, flags: u8) {
        self.flags = flags;
    }
    fn control_change_at(&mut self, cc: u8, value: u8, channel: u8, at: u32, live: bool) {
        let a = f32::from(value);
        self.record(
            TapEvent::new(TapKind::ControlChange, cc, channel, a, at),
            live,
        );
    }
    fn pitch_bend_at(&mut self, value: u16, channel: u8, at: u32, live: bool) {
        let a = f32::from(value);
        self.record(TapEvent::new(TapKind::PitchBend, 0, channel, a, at), live);
    }
    fn render(
        &mut self,
        _: &mut [f32],
        _: usize,
        _: u32,
        _: f32,
        _: f32,
        _: &crate::instrument::TransportInfo,
    ) {
    }
    fn reset(&mut self) {}
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

fn recorded_track() -> (Arc<TrackHandle>, Calls) {
    let calls = Calls::default();
    let track = TrackHandle::new(1);
    track.set_instrument(Some(Box::new(CallRecorder {
        calls: calls.clone(),
        flags: 0,
    })));
    (track, calls)
}

const PREV_BLOCK_NS: u64 = 5_000_000_000;

/// 1 ms is 48 frames at 48 kHz.
const LIVE_TIMING: crate::live_events::LiveTiming = crate::live_events::LiveTiming {
    prev_block_start_ns: PREV_BLOCK_NS,
    sample_rate: 48_000,
    frames: 512,
};

/// Every `LiveEvent` kind, `ms` milliseconds into the previous block, and the call the
/// instrument gets for it (`flags` none, `a` the velocity or value).
fn every_live_kind() -> Vec<(crate::live_events::LiveEvent, u32, TapEvent)> {
    use crate::live_events::LiveEvent;
    let expression = |kind: NoteExpressionKind, value: f32, ms: u32| {
        (
            LiveEvent::NoteExpression {
                note: 60,
                channel: 3,
                kind,
                value,
            },
            ms,
            TapEvent::new(TapKind::Expression(kind), 60, 3, value, ms * 48),
        )
    };
    vec![
        (
            LiveEvent::NoteOn {
                note: 60,
                velocity: 100,
                channel: 3,
            },
            1,
            TapEvent::new(TapKind::NoteOn, 60, 3, 100.0, 48),
        ),
        expression(NoteExpressionKind::Pan, 0.25, 2),
        expression(NoteExpressionKind::Tuning, -1.5, 2),
        expression(NoteExpressionKind::Pressure, 0.75, 3),
        expression(NoteExpressionKind::Brightness, 0.6, 3),
        (
            LiveEvent::PitchBend(9000),
            4,
            TapEvent::new(TapKind::PitchBend, 0, 0, 9000.0, 192),
        ),
        (
            LiveEvent::ControlChange { cc: 1, value: 5 },
            5,
            TapEvent::new(TapKind::ControlChange, 1, 0, 5.0, 240),
        ),
        (
            LiveEvent::NoteOffVelocity {
                note: 60,
                velocity: 64,
                channel: 3,
            },
            6,
            TapEvent::new(TapKind::NoteOff, 60, 3, 64.0, 288),
        ),
        (
            LiveEvent::NoteOn {
                note: 62,
                velocity: 80,
                channel: 0,
            },
            7,
            TapEvent::new(TapKind::NoteOn, 62, 0, 80.0, 336),
        ),
        (
            LiveEvent::NoteOff {
                note: 62,
                channel: 0,
            },
            8,
            TapEvent::new(TapKind::NoteOff, 62, 0, 0.0, 384),
        ),
    ]
}

/// `events` pushed from a source bypassing the MIDI effects when `bypass`, drained into the
/// track's instrument (only the releases when `releases_only`).
fn drained(
    events: &[(crate::live_events::LiveEvent, u32, TapEvent)],
    bypass: bool,
    releases_only: bool,
) -> Vec<(TapEvent, bool)> {
    let (track, calls) = recorded_track();
    let source = crate::live_events::LiveSource::clip_alone(bypass);
    for &(event, ms, _) in events {
        let t_ns = PREV_BLOCK_NS + u64::from(ms) * 1_000_000;
        track.live_events.push_at(event, t_ns, source);
    }
    let mut slot = track.instrument.lock_for_test();
    track.consume_live(
        if releases_only {
            crate::audio::LiveFate::ReleasesOnly
        } else {
            crate::audio::LiveFate::Play
        },
        Some(slot.as_mut().unwrap().as_mut()),
        &LIVE_TIMING,
        &crate::live_events::BlockCapture::NONE,
        &crate::audio::DropoutCounters::default(),
    );
    drop(slot);
    let calls = calls.lock_ignore_poison().clone();
    calls
}

fn expected(
    events: &[(crate::live_events::LiveEvent, u32, TapEvent)],
    bypass: bool,
    keep: impl Fn(&TapEvent) -> bool,
) -> Vec<(TapEvent, bool)> {
    let flags = if bypass { TapEvent::BYPASS } else { 0 };
    events
        .iter()
        .map(|&(_, _, call)| TapEvent { flags, ..call })
        .filter(|call| keep(call))
        .map(|call| (call, true))
        .collect()
}

#[test]
fn every_live_event_kind_reaches_the_instrument_live_at_its_offset_with_its_values_and_the_bypass_flag_only_when_its_source_bypasses(
) {
    let events = every_live_kind();
    for bypass in [false, true] {
        assert_eq!(
            drained(&events, bypass, false),
            expected(&events, bypass, |_| true),
            "bypass: {bypass}"
        );
        assert_eq!(
            drained(&events, bypass, true),
            expected(&events, bypass, |call| call.kind == TapKind::NoteOff),
            "a muted track's drain, bypass: {bypass}"
        );
    }
}

#[test]
fn a_live_note_on_with_velocity_0_reaches_the_instrument_as_a_note_off_muted_or_not() {
    use crate::live_events::LiveEvent;
    let events = [(
        LiveEvent::NoteOn {
            note: 64,
            velocity: 0,
            channel: 2,
        },
        2,
        TapEvent::new(TapKind::NoteOff, 64, 2, 0.0, 96),
    )];
    for (bypass, releases_only) in [(false, false), (true, false), (false, true)] {
        assert_eq!(
            drained(&events, bypass, releases_only),
            expected(&events, bypass, |_| true),
            "bypass: {bypass}, muted: {releases_only}"
        );
    }
}

/// Every live event kind through a track's MIDI effects stage (one slot echoing notes
/// untransposed, nothing else), from a source going through it and from one going around it:
/// what the instrument gets and what the track's note log holds, pinned from the drain as it
/// sends them.
#[test]
fn every_live_event_kind_through_a_midi_stage_reaches_the_instrument_and_the_log_as_pinned_with_and_without_bypass(
) {
    let events = every_live_kind();
    let through = |bypass: bool| {
        let (track, calls) = recorded_track();
        track.set_note_listeners(1);
        track
            .midi_effects
            .edit(|s| s.push(super::midi_stage_tests::transposer(0)));
        let source = crate::live_events::LiveSource::clip_alone(bypass);
        for &(event, ms, _) in &events {
            track.live_events.push_at(event, u64::from(ms), source);
        }
        let harness = MixHarness::new(vec![track.clone()]);
        harness.playing.store(true, Ordering::Relaxed);
        harness.render_block();
        let calls = calls.lock_ignore_poison().clone();
        (calls, track.note_out.contents())
    };
    // The first block knows no previous one: every event lands on frame 0. The stage hands its
    // instrument no flags; its log keeps them.
    let at_0 = |calls: Vec<(TapEvent, bool)>| -> Vec<(TapEvent, bool)> {
        calls
            .into_iter()
            .map(|(call, live)| {
                (
                    TapEvent {
                        offset_frames: 0,
                        ..call
                    },
                    live,
                )
            })
            .collect()
    };
    let flagged = |calls: Vec<(TapEvent, bool)>, flags: u8| -> Vec<TapEvent> {
        calls
            .into_iter()
            .map(|(call, _)| TapEvent { flags, ..call })
            .collect()
    };
    let around = at_0(expected(&events, false, |_| true));
    let (heard, log) = through(true);
    assert_eq!(heard, around, "around the chain");
    assert_eq!(
        log,
        flagged(around.clone(), TapEvent::LIVE | TapEvent::BYPASS),
        "around the chain, logged"
    );
    let notes = at_0(expected(&events, false, |call| {
        matches!(call.kind, TapKind::NoteOn | TapKind::NoteOff)
    }));
    let (heard, log) = through(false);
    assert_eq!(heard, notes, "through the chain, which echoes only notes");
    assert_eq!(
        log,
        flagged(notes, TapEvent::LIVE),
        "through the chain, logged"
    );
}

// ---- Two notes on one key of one track ----

/// A same-key note from sample `start` for `length` samples (120 BPM at 48 kHz: 24000 a beat).
fn key_note(start: f32, length: f32) -> CurvedNote {
    bypassing(60, start / 24_000.0, length / 24_000.0, false)
}

/// Every event of blocks of 256 frames from `first_block_start` until past `until`, as
/// `(kind, key, song sample)`, in time order.
fn key_events(rig: &mut FlagRig, first_block_start: i64, until: i64) -> Vec<(TapKind, u8, i64)> {
    let mut all = Vec::new();
    let mut base = first_block_start;
    while base < until {
        for (kind, key, offset, _) in rig.block(base, 256, None, false, None) {
            all.push((kind, key, base + i64::from(offset)));
        }
        base += 256;
    }
    all
}

/// The newest note owns the key: the key ends at its own end and the older note's later end is
/// dropped (the published copy is cut, see `cut_same_key_overlaps`).
#[test]
fn a_short_note_inside_a_long_one_on_its_key_reattacks_once_and_ends_at_the_short_ones_end() {
    let mut rig = FlagRig::new(vec![key_note(0.0, 1000.0), key_note(300.0, 200.0)]);
    assert_eq!(
        key_events(&mut rig, 0, 1500),
        [
            (TapKind::NoteOn, 60, 0),
            (TapKind::NoteOff, 60, 300),
            (TapKind::NoteOn, 60, 300),
            (TapKind::NoteOff, 60, 500),
        ]
    );
}

#[test]
fn a_later_note_starting_inside_an_earlier_one_takes_the_key_and_ends_it_at_its_own_end() {
    let mut rig = FlagRig::new(vec![key_note(0.0, 1000.0), key_note(600.0, 2400.0)]);
    assert_eq!(
        key_events(&mut rig, 0, 3300),
        [
            (TapKind::NoteOn, 60, 0),
            (TapKind::NoteOff, 60, 600),
            (TapKind::NoteOn, 60, 600),
            (TapKind::NoteOff, 60, 3000),
        ]
    );
}

#[test]
fn a_note_chased_after_a_seek_past_a_superseded_note_is_the_newer_one_alone() {
    let mut rig = FlagRig::new(vec![key_note(0.0, 1200.0), key_note(600.0, 2400.0)]);
    // Playback starts at 1000: the first note was cut at 600 and is not chased; the second
    // (started at 600, ending at 3000) is.
    assert_eq!(
        key_events(&mut rig, 1000, 3300),
        [(TapKind::NoteOn, 60, 1000), (TapKind::NoteOff, 60, 3000)]
    );
}

#[test]
fn a_seek_into_the_tail_of_a_superseded_note_sounds_nothing() {
    let mut rig = FlagRig::new(vec![key_note(0.0, 2000.0), key_note(600.0, 200.0)]);
    // 1000 is past the short note and inside the long one's stored length only.
    assert_eq!(key_events(&mut rig, 1000, 3000), []);
}

#[test]
fn a_loop_wrap_never_restarts_a_superseded_note_beyond_its_cut_end() {
    let mut rig = FlagRig::new(vec![key_note(0.0, 4000.0), key_note(100.0, 100.0)]);
    let played = key_events(&mut rig, 0, 512);
    assert_eq!(
        played,
        [
            (TapKind::NoteOn, 60, 0),
            (TapKind::NoteOff, 60, 100),
            (TapKind::NoteOn, 60, 100),
            (TapKind::NoteOff, 60, 200),
        ]
    );
    // The loop starts at sample 0 again (the wrap at frame 100 of this block): the first note
    // is chased there and sounds up to its cut end only, then the second plays as ever.
    let wrapped = rig.block(512, 256, Some(100), false, None);
    let after = rig.block(156, 256, None, false, None);
    assert_eq!(
        wrapped
            .iter()
            .chain(&after)
            .map(|&(kind, key, offset, _)| (kind, key, offset))
            .collect::<Vec<_>>(),
        [
            (TapKind::NoteOn, 60, 100),
            (TapKind::NoteOff, 60, 200),
            (TapKind::NoteOn, 60, 200),
            (TapKind::NoteOff, 60, 44),
        ]
    );
}

#[test]
fn a_third_note_inside_the_overlap_reattacks_and_each_key_end_is_its_own() {
    let mut rig = FlagRig::new(vec![
        key_note(0.0, 1000.0),
        key_note(300.0, 200.0),
        key_note(600.0, 200.0),
    ]);
    assert_eq!(
        key_events(&mut rig, 0, 1500),
        [
            (TapKind::NoteOn, 60, 0),
            (TapKind::NoteOff, 60, 300),
            (TapKind::NoteOn, 60, 300),
            (TapKind::NoteOff, 60, 500),
            (TapKind::NoteOn, 60, 600),
            (TapKind::NoteOff, 60, 800),
        ]
    );
}

// ---- `cut_same_key_overlaps`: the published copy, per key ----

/// `(key, start, length)` of every note in list order.
fn spans(notes: &[CurvedNote]) -> Vec<(u8, f32, f32)> {
    notes
        .iter()
        .map(|n| (n.note.note, n.note.start_beat, n.note.length_beats))
        .collect()
}

fn on_key(key: u8, start: f32, length: f32, velocity: u8) -> CurvedNote {
    let mut n = bypassing(key, start, length, false);
    n.note.velocity = velocity;
    n
}

#[test]
fn a_note_is_cut_where_the_next_note_on_its_key_starts_whichever_ends_later() {
    // Example 1: soft A [0,4), loud B [1,2).
    let mut notes = vec![on_key(60, 0.0, 4.0, 40), on_key(60, 1.0, 1.0, 120)];
    cut_same_key_overlaps(&mut notes);
    assert_eq!(spans(&notes), [(60, 0.0, 1.0), (60, 1.0, 1.0)]);
    // Example 2: loud A [0,4), soft B [2,6).
    let mut notes = vec![on_key(60, 0.0, 4.0, 120), on_key(60, 2.0, 4.0, 40)];
    cut_same_key_overlaps(&mut notes);
    assert_eq!(spans(&notes), [(60, 0.0, 2.0), (60, 2.0, 4.0)]);
}

#[test]
fn three_nested_notes_on_a_key_are_each_cut_at_the_next_start() {
    let mut notes = vec![
        on_key(60, 0.0, 8.0, 90),
        on_key(60, 1.0, 6.0, 90),
        on_key(60, 2.0, 1.0, 90),
    ];
    cut_same_key_overlaps(&mut notes);
    assert_eq!(
        spans(&notes),
        [(60, 0.0, 1.0), (60, 1.0, 1.0), (60, 2.0, 1.0)]
    );
}

#[test]
fn of_notes_starting_together_on_a_key_the_longer_then_the_louder_is_kept() {
    let mut notes = vec![on_key(60, 1.0, 1.0, 50), on_key(60, 1.0, 2.0, 40)];
    cut_same_key_overlaps(&mut notes);
    assert_eq!(spans(&notes), [(60, 1.0, 2.0)], "the longer");
    let mut notes = vec![
        on_key(60, 1.0, 2.0, 40),
        on_key(60, 1.0, 2.0, 90),
        on_key(60, 1.0, 1.0, 127),
    ];
    cut_same_key_overlaps(&mut notes);
    assert_eq!(spans(&notes), [(60, 1.0, 2.0)]);
    assert_eq!(notes[0].note.velocity, 90, "of equal length, the louder");
}

#[test]
fn a_cut_note_loses_the_points_at_or_past_its_new_end_and_other_keys_are_untouched() {
    let point = |offset_beats| ExpressionPoint {
        offset_beats,
        value: 1.0,
    };
    let mut long = on_key(60, 0.0, 4.0, 90);
    long.curves[0] = vec![point(0.0), point(0.5), point(1.0), point(3.0)];
    let mut notes = vec![long, on_key(62, 0.5, 4.0, 90), on_key(60, 1.0, 1.0, 90)];
    cut_same_key_overlaps(&mut notes);
    assert_eq!(
        spans(&notes),
        [(60, 0.0, 1.0), (62, 0.5, 4.0), (60, 1.0, 1.0)]
    );
    assert_eq!(notes[0].curves[0], [point(0.0), point(0.5)]);
}

#[test]
fn unsorted_input_comes_out_sorted_and_cut() {
    let mut notes = vec![on_key(60, 2.0, 1.0, 90), on_key(60, 0.0, 4.0, 90)];
    cut_same_key_overlaps(&mut notes);
    assert_eq!(spans(&notes), [(60, 0.0, 2.0), (60, 2.0, 1.0)]);
}

#[test]
fn publishing_cuts_the_copy_the_engine_reads_and_keeps_the_uncut_list() {
    let input = vec![key_note(0.0, 48_000.0), key_note(24_000.0, 24_000.0)];
    let track = TrackHandle::new(1);
    track.set_curved_notes(input.clone());
    assert_eq!(track.published_curved_notes(), input, "the list is not cut");
    let lengths: Vec<f32> = PlacedNotes::new(input)
        .notes()
        .iter()
        .map(|n| n.length_beats)
        .collect();
    assert_eq!(lengths, [1.0, 1.0], "the engine's copy is");
}
