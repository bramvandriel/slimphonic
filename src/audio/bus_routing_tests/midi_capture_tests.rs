//! The audio-thread capture of live MIDI events for the recorder
//! (`live_events::BlockCapture`, `TrackHandle::drain_live_events`): which
//! delivered events are captured, with what lane and at which song beat.
//! 120 BPM at 48 kHz unless a test says otherwise: one beat is 24 000
//! samples, 1 ms is 48 frames.

use super::*;
use crate::live_events::{
    BlockCapture, CaptureQueue, CaptureSink, CapturedEvent, LiveEvent, LiveSource, LiveTiming,
};
use std::sync::atomic::AtomicU64;

const PREV: u64 = 5_000_000_000;
const MS: u64 = 1_000_000;

fn tagged(device: u16, lane: Option<u64>) -> LiveSource {
    LiveSource {
        device,
        channel: 2,
        record_lane: lane,
        bypass_midi_effects: false,
        latch_release: false,
    }
}

fn track_with_instrument(id: u64) -> Arc<TrackHandle> {
    let track = TrackHandle::new(id);
    track.set_instrument(Some(Box::new(OffsetTrackingInstrument {
        events: Arc::new(Mutex::new(Vec::new())),
    })));
    track
}

/// A capture queue with its drop counter, and the block capturing into it.
struct Rig {
    queue: CaptureQueue,
    dropped: AtomicU64,
}

impl Rig {
    fn new() -> Self {
        Self {
            queue: CaptureQueue::new(),
            dropped: AtomicU64::new(0),
        }
    }

    fn block<'a>(&'a self, base_sample: u64, map: &'a TempoMap) -> BlockCapture<'a> {
        BlockCapture {
            base_sample,
            wrap_at: None,
            loop_start_sample: 0,
            song: SongClock::new(map, 48_000.0),
            frame_clock: 1_000,
            playing: true,
            sink: Some(CaptureSink {
                queue: &self.queue,
                dropped: &self.dropped,
            }),
            grid: None,
            hold: crate::live_events::HoldRule::NONE,
        }
    }

    fn captured(&self) -> Vec<CapturedEvent> {
        std::iter::from_fn(|| self.queue.pop()).collect()
    }
}

fn drain(track: &TrackHandle, capture: &BlockCapture) {
    let timing = LiveTiming {
        prev_block_start_ns: PREV,
        sample_rate: 48_000,
        frames: 2048,
    };
    let mut slot = track.instrument.lock_for_test();
    track.drain_live_events(
        slot.as_mut().unwrap().as_mut(),
        &timing,
        capture,
        &crate::audio::DropoutCounters::default(),
    );
}

fn note(n: u8) -> LiveEvent {
    LiveEvent::note_on(n, 90, 0)
}

#[test]
fn captured_event_lands_at_song_beat_across_mid_block_wrap() {
    let rig = Rig::new();
    let track = track_with_instrument(7);
    // Offsets 480, 960 and 1440 frames; the block wraps at 900 back to
    // sample 48 000 (beat 2).
    for (n, ms) in [(60, 10), (61, 20), (62, 30)] {
        track
            .live_events
            .push_at(note(n), PREV + ms * MS, tagged(1, None));
    }
    let capture = BlockCapture {
        wrap_at: Some(900),
        loop_start_sample: 48_000,
        ..rig.block(100_000, &FLAT_120)
    };
    drain(&track, &capture);
    let beats: Vec<f64> = rig.captured().iter().map(|c| c.song_beat).collect();
    let expected = [100_480.0, 48_060.0, 48_540.0].map(|s| s / 24_000.0);
    assert_eq!(beats.len(), 3);
    for (got, want) in beats.iter().zip(expected) {
        assert!((got - want).abs() < 1e-9, "{got} vs {want}");
    }
}

#[test]
fn captured_beat_follows_tempo_change() {
    let rig = Rig::new();
    let track = track_with_instrument(7);
    for tempo in [120.0, 240.0] {
        track.live_events.push_at(note(60), PREV, tagged(1, None));
        let map = TempoMap::flat(tempo);
        drain(&track, &rig.block(48_000, &map));
    }
    let beats: Vec<f64> = rig.captured().iter().map(|c| c.song_beat).collect();
    assert_eq!(beats, vec![2.0, 4.0], "one second in, at each tempo");
}

#[test]
fn a_midi_take_over_a_ramp_lands_notes_on_their_played_beats() {
    let rig = Rig::new();
    let track = track_with_instrument(7);
    let map = super::tempo_map_tests::ramp_map();
    // Notes 10, 20 and 30 ms into a block that starts 6 s into the song, inside the ramp
    // from 180 down to 90 BPM, where a flat tempo would be off by whole sixteenths.
    let base = 6 * 48_000;
    for (n, ms) in [(60, 10), (61, 20), (62, 30)] {
        track
            .live_events
            .push_at(note(n), PREV + ms * MS, tagged(1, None));
    }
    drain(&track, &rig.block(base, &map));
    let beats: Vec<f64> = rig.captured().iter().map(|c| c.song_beat).collect();
    assert_eq!(beats.len(), 3);
    for (got, ms) in beats.iter().zip([10.0, 20.0, 30.0]) {
        let want = map.beat_at(6.0 + ms / 1000.0);
        assert!((got - want).abs() < 1e-6, "{got} vs {want}");
    }
    let flat = 6.01 * 120.0 / 60.0;
    assert!((beats[0] - flat).abs() > 1.0, "not the flat tempo's beat");
}

#[test]
fn group_event_captured_once() {
    let rig = Rig::new();
    let (a, b) = (track_with_instrument(1), track_with_instrument(2));
    // The Group fan-out: one copy carries the Group's id as its lane, the
    // other is not recordable; each off is tagged as its copy's on.
    let off = LiveEvent::note_off(60, 0);
    for (track, source) in [(&a, tagged(1, Some(99))), (&b, LiveSource::NONE)] {
        track.live_events.push_at(note(60), PREV, source);
        track
            .live_events
            .push_at(off, PREV + MS, source.for_held_note(false));
    }
    drain(&a, &rig.block(0, &FLAT_120));
    drain(&b, &rig.block(0, &FLAT_120));
    let captured = rig.captured();
    assert_eq!(captured.len(), 2, "the on and the off, once each");
    for (event, want) in captured.iter().zip([note(60), off]) {
        assert_eq!((event.lane, event.device, event.channel), (99, 1, 2));
        assert_eq!(event.event, want);
    }
}

#[test]
fn a_tagged_event_without_a_lane_records_on_its_own_track() {
    let rig = Rig::new();
    let track = track_with_instrument(5);
    track.live_events.push_at(note(60), PREV, tagged(3, None));
    drain(&track, &rig.block(0, &FLAT_120));
    assert_eq!(rig.captured()[0].lane, 5);
}

#[test]
fn push_live_lights_and_latches_by_event_kind() {
    use crate::automation_override::NOT_OVERRIDDEN;
    use crate::live_events::{LiveEvent, LiveSource};
    let track = track_with_instrument(7);
    let none = LiveSource::NONE;
    let note_on = LiveEvent::note_on(60, 100, 0);
    track.push_live(note_on, none);
    assert!(track.is_note_active(60), "a note on lights its key");
    let expression =
        LiveEvent::note_expression(60, 0, crate::midi_clip::NoteExpressionKind::Pan, 0.5);
    track.push_live(expression, none);
    assert!(track.is_note_active(60), "an expression leaves the key lit");
    track.push_live(LiveEvent::note_off(60, 0), none);
    assert!(!track.is_note_active(60), "a note off unlights it");

    let latched = |slot: usize| track.controller_override[slot].load(Ordering::Relaxed);
    assert_eq!(latched(1), NOT_OVERRIDDEN);
    track.push_live(expression, none);
    assert_eq!(latched(1), NOT_OVERRIDDEN, "an expression latches nothing");
    track.push_live(LiveEvent::ControlChange { cc: 1, value: 5 }, none);
    assert_ne!(
        latched(1),
        NOT_OVERRIDDEN,
        "a controller latches its override"
    );
    assert_eq!(latched(2), NOT_OVERRIDDEN, "and only its own");
}

#[test]
fn untagged_producers_are_not_captured() {
    let rig = Rig::new();
    let track = track_with_instrument(7);
    track.note_on(60, 100);
    track.note_off(60);
    track.push_live(
        crate::live_events::LiveEvent::PitchBend(9000),
        crate::live_events::LiveSource::NONE,
    );
    track.push_live(
        crate::live_events::LiveEvent::ControlChange { cc: 1, value: 5 },
        crate::live_events::LiveSource::NONE,
    );
    drain(&track, &rig.block(0, &FLAT_120));
    assert!(rig.captured().is_empty());
    assert_eq!(rig.dropped.load(Ordering::Relaxed), 0);

    track.push_live(LiveEvent::note_on(60, 100, 0), tagged(1, None));
    track.push_live(LiveEvent::note_off(60, 0), tagged(1, None));
    track.push_live(
        crate::live_events::LiveEvent::PitchBend(9000),
        tagged(1, None),
    );
    track.push_live(
        crate::live_events::LiveEvent::ControlChange { cc: 1, value: 5 },
        tagged(1, None),
    );
    drain(&track, &rig.block(0, &FLAT_120));
    assert_eq!(rig.captured().len(), 4, "the `_from` family is captured");
}

#[test]
fn capture_overflow_counts_drops() {
    let rig = Rig::new();
    let track = track_with_instrument(7);
    // The live queue holds 1024; drain it in rounds until the capture
    // queue (8192) has overflowed.
    for _ in 0..9 {
        for _ in 0..1000 {
            track.live_events.push_at(note(60), PREV, tagged(1, None));
        }
        drain(&track, &rig.block(0, &FLAT_120));
    }
    assert_eq!(rig.captured().len(), crate::live_events::CAPTURE_CAPACITY);
    assert_eq!(
        rig.dropped.load(Ordering::Relaxed),
        9000 - crate::live_events::CAPTURE_CAPACITY as u64
    );
}

/// Through the engine's callback: the block's transport reaches the
/// captured event, and a stopped transport captures too.
#[test]
fn stopped_transport_captures_with_playing_false() {
    let track = track_with_instrument(7);
    let harness = MixHarness::new(vec![track.clone()]);
    track.live_events.push_at(note(60), 1, tagged(1, None));
    harness.render_frames(256);
    let mut out = Vec::new();
    harness_drain(&harness, &mut out);
    assert_eq!(out.len(), 1);
    assert!(!out[0].playing);
    assert_eq!((out[0].lane, out[0].frame_clock), (7, 0));

    harness.playing.store(true, Ordering::Relaxed);
    track.live_events.push_at(note(61), 1, tagged(1, None));
    harness.render_frames(256);
    out.clear();
    harness_drain(&harness, &mut out);
    assert_eq!(out.len(), 1);
    assert!(out[0].playing);
    assert_eq!(out[0].frame_clock, 256, "the second block's first frame");
    assert_eq!(counter(&harness, "midi_capture_dropped"), 0);
}

fn harness_drain(harness: &MixHarness, out: &mut Vec<CapturedEvent>) {
    while let Some(event) = harness.shared.captured.pop() {
        out.push(event);
    }
}

/// The live ring's single consumer is whoever holds the instrument lock: a block that misses it
/// leaves the keys queued, and the next block captures them.
#[test]
fn a_muted_take_track_captures_its_live_keys_only_while_holding_the_instrument() {
    let track = track_with_instrument(7);
    track.set_drain_monitor(true);
    track.set_muted(true);
    let harness = MixHarness::new(vec![track.clone()]);
    track.live_events.push_at(note(60), 1, tagged(1, None));
    {
        let _swap = track.instrument.lock_structural();
        harness.render_frames(256);
        let mut out = Vec::new();
        harness_drain(&harness, &mut out);
        assert!(out.is_empty(), "a block that misses the lock pops nothing");
    }
    harness.render_frames(256);
    let mut out = Vec::new();
    harness_drain(&harness, &mut out);
    assert_eq!(out.len(), 1, "the next block captures the queued key");
}
