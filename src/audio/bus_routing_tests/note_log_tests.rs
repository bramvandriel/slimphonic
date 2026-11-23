//! The per-track note log (`note_log.rs`, `TrackHandle::note_out`) the
//! callback fills while an effect takes the track as its MIDI source:
//! what it holds, when it is written, and that it costs no allocation.
//! 120 BPM at 48 kHz: one beat is 24 000 samples.

use super::*;
use crate::midi_clip::{ExpressionValues, NoteExpressionKind};
use crate::note_log::{RecordingSink, TapEvent, TapKind, NOTE_LOG_ROOM, NOTE_OUT_CAPACITY};

fn placed(pitch: u8, start_frame: u32, length_frames: u32) -> PlacedMidiNote {
    PlacedMidiNote {
        note: pitch,
        start_beat: start_frame as f32 / 24_000.0,
        length_beats: length_frames as f32 / 24_000.0,
        velocity: 100,
        release_velocity: 64,
        expressions: Default::default(),
        bypass: false,
    }
}

fn log_of(track: &TrackHandle) -> Vec<TapEvent> {
    track.note_out.contents()
}

/// `(kind, key, offset)` of the note events in `log`.
fn notes(log: &[TapEvent]) -> Vec<(bool, u8, u32)> {
    log.iter()
        .filter_map(|e| match e.kind {
            TapKind::NoteOn => Some((true, e.key, e.offset_frames)),
            TapKind::NoteOff => Some((false, e.key, e.offset_frames)),
            _ => None,
        })
        .collect()
}

fn playing(track: Arc<TrackHandle>) -> MixHarness {
    let harness = MixHarness::new(vec![track]);
    harness.playing.store(true, Ordering::Relaxed);
    harness
}

/// A track with an instrument that keeps its events, listened to.
fn listened_track(events: &NoteEvents) -> Arc<TrackHandle> {
    let track = TrackHandle::new(1);
    track.set_instrument(Some(Box::new(OffsetTrackingInstrument {
        events: events.clone(),
    })));
    track.set_note_listeners(1);
    track
}

#[test]
fn the_log_holds_what_the_instrument_received_at_the_same_offsets() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let track = listened_track(&events);
    let with_expression = PlacedMidiNote {
        expressions: ExpressionValues {
            pan: Some(0.5),
            ..Default::default()
        },
        ..placed(64, 150, 40)
    };
    track.set_midi_notes(vec![placed(60, 100, 80), with_expression]);
    // A live controller and key, which the instrument gets first.
    track.push_live(
        crate::live_events::LiveEvent::ControlChange { cc: 7, value: 99 },
        crate::live_events::LiveSource::NONE,
    );
    track.note_on(72, 90);
    let harness = playing(track.clone());
    harness.render_block();

    let heard: Vec<(bool, u8, u32)> = events
        .lock_ignore_poison()
        .iter()
        .map(|&(pitch, on, offset)| (on, pitch, offset))
        .collect();
    let log = log_of(&track);
    let mut by_time = heard.clone();
    by_time.sort_by_key(|&(_, _, offset)| offset);
    assert_eq!(notes(&log), by_time, "the same notes, in time order");
    assert!(heard.len() >= 5, "{heard:?}");
    assert!(
        log.windows(2)
            .all(|w| w[0].offset_frames <= w[1].offset_frames),
        "sorted by offset"
    );
    let cc = log
        .iter()
        .find(|e| e.kind == TapKind::ControlChange)
        .unwrap();
    assert_eq!((cc.key, cc.a), (7, 99.0));
    let pan = log
        .iter()
        .find(|e| e.kind == TapKind::Expression(NoteExpressionKind::Pan))
        .unwrap();
    assert_eq!((pan.key, pan.a, pan.offset_frames), (64, 0.5, 150));
    let on = log
        .iter()
        .find(|e| e.kind == TapKind::NoteOn && e.key == 60);
    assert_eq!(on.map(|e| (e.a, e.offset_frames)), Some((100.0, 100)));
}

#[test]
fn a_track_nobody_listens_to_writes_no_log() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let track = listened_track(&events);
    track.set_note_listeners(0);
    track.set_midi_notes(vec![placed(60, 100, 80)]);
    playing(track.clone()).render_block();
    assert!(!events.lock_ignore_poison().is_empty());
    assert!(log_of(&track).is_empty());
}

#[test]
fn a_track_without_an_instrument_still_logs_its_clips() {
    let track = TrackHandle::new(1);
    track.set_note_listeners(1);
    track.set_midi_notes(vec![placed(60, 100, 80)]);
    playing(track.clone()).render_block();
    assert_eq!(notes(&log_of(&track)), [(true, 60, 100), (false, 60, 180)]);
}

#[test]
fn a_missed_instrument_lock_still_logs_the_song_and_counts_the_miss() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let track = listened_track(&events);
    track.set_midi_notes(vec![placed(60, 100, 80)]);
    let harness = playing(track.clone());
    let held = track.instrument.lock_for_test();
    harness.render_block();
    drop(held);
    assert_eq!(notes(&log_of(&track)), [(true, 60, 100), (false, 60, 180)]);
    assert!(
        events.lock_ignore_poison().is_empty(),
        "the instrument was busy"
    );
    let lost = harness
        .dropouts
        .lost_instrument_lock
        .load(Ordering::Relaxed);
    assert_eq!(lost, 1);
}

#[test]
fn a_muted_track_sends_no_notes() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let track = listened_track(&events);
    track.set_midi_notes(vec![placed(60, 100, 80)]);
    let harness = playing(track.clone());
    harness.render_block();
    assert!(track.note_out.is_current(harness.last_serial()));
    track.set_muted(true);
    harness.render_block();
    let mut copy = Vec::new();
    assert!(
        track
            .copy_note_log(
                harness.last_serial(),
                &mut copy,
                &DropoutCounters::default()
            )
            .is_none(),
        "a muted track writes no log this block"
    );
}

#[test]
fn the_log_is_this_blocks_only() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let track = listened_track(&events);
    track.set_midi_notes(vec![placed(60, 100, 80)]);
    let harness = playing(track.clone());
    harness.render_block();
    assert_eq!(log_of(&track).len(), 2);
    harness.render_block();
    assert!(log_of(&track).is_empty());
}

#[test]
fn a_full_log_drops_and_counts_what_does_not_fit() {
    let mut log = Vec::with_capacity(NOTE_LOG_ROOM);
    let mut sink = RecordingSink::new(None, &mut log);
    for i in 0..NOTE_OUT_CAPACITY + 3 {
        sink.note_on_at((i % 128) as u8, 100, 0, i as u32, false);
    }
    let dropped = sink.dropped;
    assert_eq!(dropped, 3);
    assert_eq!(log.len(), NOTE_OUT_CAPACITY);
    assert_eq!(log.capacity(), NOTE_LOG_ROOM, "never grew");

    // The engine adds the sink's count to the dropout counter.
    let counters = DropoutCounters::default();
    DropoutCounters::add(&counters.midi_events_dropped, dropped);
    assert!(counters
        .snapshot()
        .iter()
        .any(|(c, n)| c.name == "midi_events_dropped" && *n == 3));
}

#[test]
fn equal_offsets_keep_the_order_they_were_sent_in() {
    let event = |kind, offset_frames| TapEvent {
        kind,
        key: 60,
        channel: 0,
        note_id: -1,
        a: 0.0,
        b: 0.0,
        offset_frames,
        flags: 0,
    };
    let mut log = vec![
        event(TapKind::NoteOn, 9),
        event(TapKind::NoteOff, 4),
        event(TapKind::NoteOn, 4),
        event(TapKind::NoteOff, 4),
    ];
    crate::note_log::sort_by_offset(&mut log);
    let order: Vec<_> = log.iter().map(|e| (e.offset_frames, e.kind)).collect();
    assert_eq!(
        order,
        [
            (4, TapKind::NoteOff),
            (4, TapKind::NoteOn),
            (4, TapKind::NoteOff),
            (9, TapKind::NoteOn)
        ]
    );
}

/// The fan-out can feed an instrument: another track's log replayed into
/// an Instrument track's instrument plays the same notes there. The
/// interface does not offer it; the code does not block it.
#[test]
fn an_instrument_track_fed_from_another_tracks_log_plays_its_notes() {
    let source_events = Arc::new(Mutex::new(Vec::new()));
    let source = listened_track(&source_events);
    source.set_midi_notes(vec![placed(60, 100, 80), placed(67, 200, 30)]);
    let harness = playing(source.clone());
    harness.render_block();
    let source_serial = harness.last_serial();

    let receiver_events = Arc::new(Mutex::new(Vec::new()));
    let mut receiver = OffsetTrackingInstrument {
        events: receiver_events.clone(),
    };
    let mut copy = Vec::with_capacity(NOTE_LOG_ROOM);
    assert!(source
        .copy_note_log(source_serial, &mut copy, &DropoutCounters::default())
        .is_some());
    for event in &copy {
        event.replay(&mut receiver, false);
    }
    let mut sent = source_events.lock_ignore_poison().clone();
    sent.sort_by_key(|&(_, _, offset)| offset);
    assert_eq!(*receiver_events.lock_ignore_poison(), sent);
    assert_eq!(sent.len(), 4);
}

/// Writing the log allocates and frees nothing once the block's scratch
/// has grown.
#[test]
fn logging_a_block_allocates_nothing() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let track = listened_track(&events);
    track.set_midi_notes(vec![placed(60, 100, 80), placed(64, 150, 400)]);
    let harness = playing(track.clone());
    let mut scratch = BlockScratch::new(256);
    // Grown: the first blocks size every scratch; the events list reserves.
    events.lock_ignore_poison().reserve(64);
    harness.render_into(&mut scratch);
    harness.render_into(&mut scratch);
    harness.playhead_samples.store(0, Ordering::Relaxed);
    track.push_live(
        crate::live_events::LiveEvent::ControlChange { cc: 7, value: 99 },
        crate::live_events::LiveSource::NONE,
    );
    let counts = || {
        (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        )
    };
    let before = counts();
    harness.render_into(&mut scratch);
    assert_eq!(counts(), before, "(allocations, frees) with a log written");
    assert!(!log_of(&track).is_empty());
}

/// Renders one block with the track's log busy, as a failed `try_write`
/// would leave it.
fn render_with_busy_log(track: &TrackHandle, harness: &MixHarness) {
    let _busy = track.note_out.hold();
    harness.render_block();
}

#[test]
fn a_track_skipped_for_one_core_sends_no_stale_notes() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let track = listened_track(&events);
    track.set_midi_notes(vec![placed(60, 100, 10_000)]);
    let harness = playing(track.clone());
    let misses = DropoutCounters::default();
    let mut copy = Vec::with_capacity(NOTE_LOG_ROOM);
    harness.render_block();
    assert!(track
        .copy_note_log(harness.last_serial(), &mut copy, &misses)
        .is_some());
    assert_eq!(notes(&copy), [(true, 60, 100)]);
    render_with_busy_log(&track, &harness);
    copy.clear();
    assert!(track
        .copy_note_log(harness.last_serial(), &mut copy, &misses)
        .is_none());
    assert!(copy.is_empty(), "last block's notes are not handed over");
    harness.render_block();
    assert!(track
        .copy_note_log(harness.last_serial(), &mut copy, &misses)
        .is_some());
}

/// A note the receiver began ends once when the source skips a block, not
/// again on the blocks after.
#[test]
fn a_skipped_block_ends_held_notes_once() {
    use crate::note_input::{NoteBlock, NoteInput};
    let events = Arc::new(Mutex::new(Vec::new()));
    let track = listened_track(&events);
    track.set_midi_notes(vec![placed(60, 100, 10_000)]);
    let harness = playing(track.clone());
    let mut input = NoteInput::new();
    let dropped = AtomicU64::new(0);
    let misses = DropoutCounters::default();
    let run = |input: &mut NoteInput, frame_clock: u64| -> Vec<(bool, u8, u32)> {
        let block = NoteBlock {
            source: Some(1),
            pick_epoch: 0,
            slot_late: 0,
            frame_clock,
            frames: 256,
            playing: true,
            epoch: 0,
            seeked: false,
            bypassed: false,
        };
        let serial = harness.last_serial();
        let due = input.block(
            &block,
            &mut |_, scratch| track.copy_note_log(serial, scratch, &misses),
            &dropped,
            &AtomicU64::new(0),
        );
        notes(due)
    };
    harness.render_block();
    assert_eq!(run(&mut input, 0), [(true, 60, 100)]);
    render_with_busy_log(&track, &harness);
    assert_eq!(run(&mut input, 256), [(false, 60, 0)], "ended once");
    harness.render_block();
    assert!(run(&mut input, 512).is_empty(), "and not again");
}

/// Reading a stale log copies nothing and allocates nothing.
#[test]
fn a_stale_note_log_read_allocates_nothing() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let track = listened_track(&events);
    track.set_midi_notes(vec![placed(60, 100, 10_000)]);
    let harness = playing(track.clone());
    harness.render_block();
    render_with_busy_log(&track, &harness);
    let serial = harness.last_serial();
    let mut copy = Vec::with_capacity(NOTE_LOG_ROOM);
    let misses = DropoutCounters::default();
    let before = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    assert!(track.copy_note_log(serial, &mut copy, &misses).is_none());
    let after = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    assert_eq!(after, before, "(allocations, frees) of a stale read");
}

#[test]
fn a_log_full_of_expressions_still_takes_note_ons_and_every_note_off() {
    use crate::note_queue::{HELD_NOTE_SLOTS, NOTE_RESERVE};
    let mut log = Vec::with_capacity(NOTE_LOG_ROOM);
    let mut sink = RecordingSink::new(None, &mut log);
    for i in 0..NOTE_OUT_CAPACITY {
        sink.pitch_bend_at(8192, 0, i as u32, false);
    }
    assert_eq!(
        sink.dropped, NOTE_RESERVE as u32,
        "refused past the reserve"
    );
    for i in 0..NOTE_RESERVE {
        sink.note_on_at((i % 128) as u8, 100, 0, 5000, false);
    }
    assert_eq!(
        sink.dropped, NOTE_RESERVE as u32,
        "the reserve took the note-ons"
    );
    sink.note_on_at(1, 100, 0, 5000, false);
    assert_eq!(
        sink.dropped,
        NOTE_RESERVE as u32 + 1,
        "a note-on past the capacity"
    );
    for i in 0..HELD_NOTE_SLOTS {
        sink.note_off_at((i % 128) as u8, 0, (i / 128) as u8, 6000, false);
    }
    assert_eq!(sink.dropped, NOTE_RESERVE as u32 + 1, "every note-off fit");
    assert_eq!(log.len(), NOTE_OUT_CAPACITY + HELD_NOTE_SLOTS);
    assert_eq!(log.capacity(), NOTE_LOG_ROOM, "never grew");
}

#[test]
fn a_full_log_takes_a_release_without_allocating() {
    let mut log = Vec::with_capacity(NOTE_LOG_ROOM);
    let mut sink = RecordingSink::new(None, &mut log);
    for i in 0..NOTE_OUT_CAPACITY {
        sink.note_on_at((i % 128) as u8, 100, 0, i as u32, false);
    }
    let before = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    sink.note_off_at(60, 0, 0, 3000, false);
    sink.control_change_at(64, 0, 0, 3000, false);
    sink.note_on_at(61, 100, 0, 3000, false);
    let after = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    assert_eq!(before, after, "(allocations, frees) with the log full");
    assert_eq!(sink.dropped, 1, "only the note-on was refused");
    assert_eq!(log.len(), NOTE_OUT_CAPACITY + 2);
}
