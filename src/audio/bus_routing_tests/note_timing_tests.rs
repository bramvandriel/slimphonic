//! When notes reach an instrument: sample offsets inside a block, retriggers, catch-up onsets, live events and the segment scan.

use super::*;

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
        },
        PlacedMidiNote {
            start_beat: 280.0 / 24000.0,
            length_beats: 2.0,
            note: 60,
            velocity: 100,
            release_velocity: 64,
            expressions: Default::default(),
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
        },
        PlacedMidiNote {
            note: 60,
            start_beat: 0.0,
            length_beats: 0.1,
            velocity: 100,
            release_velocity: 64,
            expressions: Default::default(),
        },
        PlacedMidiNote {
            note: 64,
            start_beat: 0.5,
            length_beats: 0.1,
            velocity: 100,
            release_velocity: 64,
            expressions: Default::default(),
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
    assert!(events.lock_ignore_poison().is_empty());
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
