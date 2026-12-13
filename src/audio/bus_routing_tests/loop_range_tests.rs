//! The loop range: where a playing block wraps (`schedule::wrap_plan` and
//! its latch), what plays after the wrap, and the handover of the range
//! itself (`AtomicLoopRange`, `LoopSamples::resolve`). 120 BPM at 48 kHz
//! throughout: one beat is 24 000 samples.

use super::*;
use crate::take_timing::MAX_PASS_STAMPS;

const BEAT: u64 = 24_000;

/// A playing harness with no tracks, the song `song_end` beats long and
/// the range `[rs, re)` beats, starting (a fresh Play) at `start` beats.
fn playing(song_end: f32, rs: f32, re: f32, start: f32) -> MixHarness {
    let harness = MixHarness::new(vec![]);
    harness.song_end_beats.set(song_end);
    harness.loop_range.store(rs, re);
    harness
        .playhead_samples
        .store((start as f64 * BEAT as f64) as u64, Ordering::Relaxed);
    harness.playing.store(true, Ordering::Relaxed);
    harness
}

fn playhead(harness: &MixHarness) -> u64 {
    harness.playhead_samples.load(Ordering::Relaxed)
}

/// Renders `frames`-frame blocks until the playhead goes back (at most
/// `max_blocks`) and returns where song time wrapped from and where the
/// next block starts, given the wrap lands on `rs` (samples).
fn first_wrap(harness: &MixHarness, frames: usize, rs: u64, max_blocks: usize) -> (u64, u64) {
    for _ in 0..max_blocks {
        let before = playhead(harness);
        harness.render_frames(frames);
        let after = playhead(harness);
        if after < before + frames as u64 {
            // `after = rs + (frames - w)`, the wrap at `before + w`.
            let w = rs + frames as u64 - after;
            return (before + w, after);
        }
    }
    panic!("no wrap in {max_blocks} blocks");
}

/// B1: a range a whole number of blocks long ends a block exactly on its
/// end every pass; the next block must still wrap to the range start, not
/// read the playhead as past the range and play on to the song end.
#[test]
fn an_exact_multiple_range_wraps_on_every_pass() {
    // 4 beats = 96 000 samples = 375 blocks of 256.
    let harness = playing(16.0, 4.0, 8.0, 4.0);
    let (rs, re) = (4 * BEAT, 8 * BEAT);
    let mut wraps = 0;
    for _ in 0..375 * 5 {
        let before = playhead(&harness);
        harness.render_frames(256);
        let after = playhead(&harness);
        assert!(
            rs < after && after <= re,
            "the playhead left the range: {after}"
        );
        if after < before {
            assert_eq!(before, re, "a block ended exactly on the range end");
            assert_eq!(after, rs + 256, "wrapped at its first frame");
            wraps += 1;
        }
    }
    assert_eq!(wraps, 4);
}

/// A tempo change that rescales the playhead exactly onto the range end
/// (one sample before it at the old tempo) still wraps to the range start.
#[test]
fn a_tempo_change_one_sample_before_the_range_end_still_wraps() {
    let harness = playing(16.0, 4.0, 8.0, 4.0);
    let re = 8 * BEAT;
    while playhead(&harness) + 256 < re - 1 {
        harness.render_frames(256);
    }
    let rest = (re - 1 - playhead(&harness)) as usize;
    harness.render_frames(rest);
    assert_eq!(playhead(&harness), re - 1);
    // At 190 BPM, 191 999 rescales to round(121 262.5) = 121 263, which is
    // also where 8 beats fall (round(121 263.16)): onto the range end.
    let tempo = 190.0;
    harness.publish_tempo(tempo);
    let at = |beats: f64| crate::time::frame_at_beat(beats, tempo as f64, 48_000.0) as u64;
    assert_eq!(
        ((re - 1) as f64 * 120.0 / tempo as f64).round() as u64,
        at(8.0)
    );
    harness.render_frames(256);
    assert_eq!(
        playhead(&harness),
        at(4.0) + 256,
        "wrapped to the range start"
    );
}

/// A seek exactly to the range end is "at or past the range": it plays on
/// to the song end, then wraps to the range start, and from there loops
/// the range.
#[test]
fn a_seek_to_the_range_end_plays_to_the_song_end_then_loops_the_range() {
    let harness = playing(16.0, 4.0, 8.0, 0.0);
    harness.render_frames(256);
    harness.post_seek(8.0);
    let (from, landed) = first_wrap(&harness, 4096, 4 * BEAT, 200);
    assert_eq!(from, 16 * BEAT, "wrapped at the song end");
    assert!(landed > 4 * BEAT);
    let (from, _) = first_wrap(&harness, 4096, 4 * BEAT, 200);
    assert_eq!(from, 8 * BEAT, "the next pass ends at the range end");
}

/// Shrinking the range's end to before a playing playhead: it plays on to
/// the song end, then loops the new range.
#[test]
fn shrinking_the_range_end_past_the_playhead_plays_to_the_song_end() {
    let harness = playing(16.0, 4.0, 12.0, 10.0);
    harness.render_frames(256);
    harness.loop_range.store(4.0, 8.0);
    let (from, _) = first_wrap(&harness, 4096, 4 * BEAT, 200);
    assert_eq!(from, 16 * BEAT);
    let (from, _) = first_wrap(&harness, 4096, 4 * BEAT, 200);
    assert_eq!(from, 8 * BEAT);
}

/// Moving the range ahead of the playhead: the pass now ends at its end.
#[test]
fn moving_the_range_ahead_of_the_playhead_ends_the_pass_there() {
    let harness = playing(16.0, 2.0, 4.0, 6.0);
    harness.render_frames(256);
    harness.loop_range.store(8.0, 10.0);
    let (from, landed) = first_wrap(&harness, 4096, 8 * BEAT, 200);
    assert_eq!((from, landed > 8 * BEAT), (10 * BEAT, true));
}

#[test]
fn before_the_range_plays_into_its_end_then_wraps_to_its_start() {
    let harness = playing(16.0, 8.0, 12.0, 0.0);
    let (from, landed) = first_wrap(&harness, 512, 8 * BEAT, 2_000);
    assert_eq!(from, 12 * BEAT);
    assert!(8 * BEAT < landed && landed <= 8 * BEAT + 512);
}

#[test]
fn after_the_range_plays_to_the_song_end_then_wraps_to_its_start() {
    let harness = playing(16.0, 4.0, 8.0, 10.0);
    let (from, _) = first_wrap(&harness, 512, 4 * BEAT, 2_000);
    assert_eq!(from, 16 * BEAT);
}

/// A track playing note A (60) at the range start, B (64) from inside the
/// range to past its end, and C (67) from before the range start into it;
/// the range is `[1, 2)` beats of a 4-beat song.
fn range_notes_setup(playhead: u64) -> (MixHarness, NoteEvents) {
    let events = Arc::new(Mutex::new(Vec::new()));
    let track = TrackHandle::new(1);
    track.set_instrument(Some(Box::new(OffsetTrackingInstrument {
        events: events.clone(),
    })));
    let note = |note, start_beat, length_beats| PlacedMidiNote {
        note,
        start_beat,
        length_beats,
        velocity: 100,
        release_velocity: 64,
        expressions: Default::default(),
        bypass: false,
    };
    track.set_midi_notes(vec![
        note(60, 1.0, 0.25),
        note(64, 1.75, 1.0),
        note(67, 0.5, 1.0),
    ]);
    let harness = MixHarness::new(vec![track]);
    harness.song_end_beats.set(4.0);
    harness.loop_range.store(1.0, 2.0);
    harness.playing.store(true, Ordering::Relaxed);
    harness.playhead_samples.store(playhead, Ordering::Relaxed);
    (harness, events)
}

/// The note crossing the range end ends at the wrap's frame, the note at
/// the range start fires there, and the one spanning the range start is
/// chased there, on every pass.
#[test]
fn a_wrap_ends_notes_at_its_frame_and_starts_and_chases_the_range_start() {
    // The first block [47 288, 47 800) catches B up; the next wraps at 200.
    let (harness, events) = range_notes_setup(2 * BEAT - 200 - 512);
    harness.render_frames(512);
    assert_eq!(*events.lock_ignore_poison(), vec![(64, true, 0)]);
    events.lock_ignore_poison().clear();
    harness.render_frames(512);
    {
        let events = events.lock_ignore_poison();
        assert_eq!(events[0], (64, false, 200), "B ends at the wrap");
        let mut ons = events[1..].to_vec();
        ons.sort();
        assert_eq!(ons, vec![(60, true, 200), (67, true, 200)]);
    }
    assert_eq!(playhead(&harness), BEAT + 312);
    // A whole further pass and its wrap: each of A, C (chased) and B once.
    events.lock_ignore_poison().clear();
    for _ in 0..BEAT / 512 + 1 {
        harness.render_frames(512);
    }
    let events = events.lock_ignore_poison();
    for pitch in [60, 64, 67] {
        let ons = events.iter().filter(|e| e.0 == pitch && e.1).count();
        assert_eq!(ons, 1, "pitch {pitch} once per pass: {events:?}");
    }
    let c_on = events.iter().find(|e| e.0 == 67 && e.1).unwrap();
    let a_on = events.iter().find(|e| e.0 == 60 && e.1).unwrap();
    assert_eq!(c_on.2, a_on.2, "C chased on A's frame, the range start");
}

/// While a take runs the transport never wraps, past the range end and the
/// song end; once it stops past the song end, the next block plays from
/// the range start.
#[test]
fn recording_plays_past_the_range_and_the_song_end_until_it_stops() {
    let harness = playing(16.0, 4.0, 8.0, 9.0);
    harness.audio_take.store(true, Ordering::Relaxed);
    let mut last = playhead(&harness);
    while playhead(&harness) < 20 * BEAT {
        harness.render_frames(4096);
        assert_eq!(playhead(&harness), last + 4096, "no wrap while recording");
        last = playhead(&harness);
    }
    harness.audio_take.store(false, Ordering::Relaxed);
    harness.render_frames(4096);
    assert_eq!(playhead(&harness), 4 * BEAT + 4096);
}

/// The wrap rule: only a recording that began outside the range runs on.
#[test]
fn no_wrap_rule() {
    for (recording, in_range, expected) in [
        (false, false, false),
        (false, true, false),
        (true, false, true),
        (true, true, false),
    ] {
        assert_eq!(
            no_wrap(recording, in_range),
            expected,
            "{recording} {in_range}"
        );
    }
}

fn take_flag(harness: &MixHarness, audio: bool) -> &AtomicBool {
    if audio {
        &harness.audio_take
    } else {
        &harness.midi_take
    }
}

/// Renders 4096-frame blocks until beat 20 and returns the frame where song time wrapped
/// from, the first time it did.
fn wrap_before_beat_20(harness: &MixHarness) -> Option<u64> {
    while playhead(harness) < 20 * BEAT {
        let before = playhead(harness);
        harness.render_frames(4096);
        let after = playhead(harness);
        if after < before + 4096 {
            return Some(before + 4 * BEAT + 4096 - after);
        }
    }
    None
}

/// A take of either kind loops over the range it began in (or before: a lead-in), pass
/// after pass, and never wraps anywhere else: not past the range, not at the song end
/// without one.
#[test]
fn a_take_wraps_only_inside_the_range_it_started_in() {
    for audio in [true, false] {
        // (song end, range start, range end, start), where the wrap lands.
        for (song_end, rs, re, start, wraps_at) in [
            (16.0, 4.0, 8.0, 5.0, Some(8 * BEAT)),
            (16.0, 4.0, 8.0, 2.0, Some(8 * BEAT)),
            (16.0, 4.0, 8.0, 10.0, None),
            (16.0, 0.0, 16.0, 0.0, None),
        ] {
            let harness = playing(song_end, rs, re, start);
            take_flag(&harness, audio).store(true, Ordering::Relaxed);
            let first = wrap_before_beat_20(&harness);
            assert_eq!(first, wraps_at, "audio {audio}, start {start}");
            if wraps_at.is_some() {
                assert_eq!(wrap_before_beat_20(&harness), wraps_at, "second pass");
            }
        }
    }
}

/// A take of the other kind joining a running one leaves the judgement alone: one that began
/// in the range keeps looping, one that began past it does not start to because the playhead
/// was moved into the range.
#[test]
fn a_take_joining_a_running_one_does_not_judge_the_range_again() {
    for first_audio in [true, false] {
        let harness = playing(16.0, 4.0, 8.0, 5.0);
        take_flag(&harness, first_audio).store(true, Ordering::Relaxed);
        harness.render_frames(256);
        take_flag(&harness, !first_audio).store(true, Ordering::Relaxed);
        assert_eq!(
            wrap_before_beat_20(&harness),
            Some(8 * BEAT),
            "began in the range"
        );

        let harness = playing(16.0, 4.0, 8.0, 10.0);
        take_flag(&harness, first_audio).store(true, Ordering::Relaxed);
        harness.render_frames(256);
        harness.post_seek(5.0);
        take_flag(&harness, !first_audio).store(true, Ordering::Relaxed);
        harness.render_frames(256);
        assert_eq!(wrap_before_beat_20(&harness), None, "began past the range");
    }
}

/// The memory of where a take began ends with the take.
#[test]
fn a_new_take_judges_the_range_afresh() {
    for audio in [true, false] {
        let harness = playing(16.0, 4.0, 8.0, 5.0);
        let flag = take_flag(&harness, audio);
        flag.store(true, Ordering::Relaxed);
        assert_eq!(wrap_before_beat_20(&harness), Some(8 * BEAT));
        flag.store(false, Ordering::Relaxed);
        harness.render_frames(256);
        harness.post_seek(10.0);
        flag.store(true, Ordering::Relaxed);
        harness.render_frames(256);
        assert_eq!(wrap_before_beat_20(&harness), None, "audio {audio}");
    }
}

/// The callback stamps each wrap of an audio take: the output frame it fell on (mid-block and
/// on a block's first frame), the range start it went to; a 14th wrap is counted, not kept.
#[test]
fn the_callback_stamps_each_wrap_of_an_audio_take() {
    for (frames, start) in [(4096usize, 5.0f32), (6000, 4.0)] {
        let harness = playing(16.0, 4.0, 8.0, start);
        harness.audio_take.store(true, Ordering::Relaxed);
        let (mut rendered, mut expected) = (0u64, vec![]);
        while expected.len() < 14 {
            let before = playhead(&harness);
            harness.render_frames(frames);
            if playhead(&harness) < before + frames as u64 {
                expected.push(rendered + 8 * BEAT - before);
            }
            rendered += frames as u64;
        }
        let stamps = harness.pass_stamps.read();
        assert_eq!(stamps.wraps, 14);
        assert_eq!(stamps.filled().len(), MAX_PASS_STAMPS);
        for (stamp, frame) in stamps.filled().iter().zip(&expected) {
            assert_eq!(
                (stamp.frame, stamp.beat),
                (*frame, 4.0),
                "{frames}-frame blocks"
            );
        }
    }
}

/// A MIDI-only take loops without stamps; the next audio take starts its count at zero.
#[test]
fn only_an_audio_take_stamps_and_each_take_counts_afresh() {
    let harness = playing(16.0, 4.0, 8.0, 5.0);
    harness.midi_take.store(true, Ordering::Relaxed);
    wrap_before_beat_20(&harness).unwrap();
    assert_eq!(harness.pass_stamps.read().wraps, 0);
    harness.midi_take.store(false, Ordering::Relaxed);
    harness.audio_take.store(true, Ordering::Relaxed);
    wrap_before_beat_20(&harness).unwrap();
    assert_eq!(harness.pass_stamps.read().wraps, 1);
    harness.audio_take.store(false, Ordering::Relaxed);
    harness.render_frames(256);
    harness.audio_take.store(true, Ordering::Relaxed);
    harness.render_frames(256);
    assert_eq!(harness.pass_stamps.read().wraps, 0);
}

/// A take stopping between the range end and the song end: on to the song
/// end, then the range.
#[test]
fn a_take_stopping_past_the_range_end_plays_on_to_the_song_end() {
    let harness = playing(16.0, 4.0, 8.0, 9.0);
    harness.audio_take.store(true, Ordering::Relaxed);
    while playhead(&harness) < 10 * BEAT {
        harness.render_frames(4096);
    }
    harness.audio_take.store(false, Ordering::Relaxed);
    let (from, _) = first_wrap(&harness, 4096, 4 * BEAT, 200);
    assert_eq!(from, 16 * BEAT);
}

/// Without a range the GUI pushes `(0, song_end)`: the same blocks, events
/// and playheads as an engine that never got a range, through a loop
/// shortened in front of and behind the playhead.
#[test]
fn the_whole_song_as_a_range_is_no_range() {
    for playhead_start in [48_000 - 200 - 512, 48_000 - 1024, 50_000 - 512] {
        let run = |push_range: bool| {
            let (harness, events) = loop_wrap_setup(playhead_start);
            let mut seen = Vec::new();
            for _ in 0..200 {
                if push_range {
                    harness.loop_range.store(0.0, harness.song_end_beats.get());
                }
                harness.render_frames(512);
                seen.push(playhead(&harness));
            }
            let heard = events.lock_ignore_poison().clone();
            (seen, heard)
        };
        assert_eq!(run(false), run(true));
    }
}

#[test]
fn a_packed_range_round_trips_bit_for_bit() {
    for (start, end) in [
        (0.0f32, 0.0f32),
        (4.0, 8.0),
        (0.1, 1e9),
        (-3.5, f32::INFINITY),
        (f32::NAN, 2.0),
        (f32::MIN_POSITIVE, f32::MAX),
    ] {
        let (s, e) = AtomicLoopRange::unpack(AtomicLoopRange::pack(start, end));
        assert_eq!((s.to_bits(), e.to_bits()), (start.to_bits(), end.to_bits()));
        let atomic = AtomicLoopRange::new();
        atomic.store(start, end);
        assert_eq!(atomic.load_bits(), AtomicLoopRange::pack(start, end));
    }
}

/// An unusable range plays the whole song: NaN or infinite ends, a negative
/// start, an end not past the start, fewer samples than a block.
#[test]
fn an_unusable_range_is_no_range() {
    let resolve = |rs: f32, re: f32, frames| {
        LoopSamples::resolve(AtomicLoopRange::pack(rs, re), 16.0, &song_120(), frames)
    };
    for (rs, re) in [
        (f32::NAN, 8.0),
        (4.0, f32::NAN),
        (4.0, f32::INFINITY),
        (-1.0, 8.0),
        (8.0, 8.0),
        (8.0, 4.0),
        (0.0, 0.0),
    ] {
        let l = resolve(rs, re, 256);
        assert!(!l.valid, "({rs}, {re})");
        assert_eq!((l.start, l.end, l.song_end), (0, 16 * BEAT, 16 * BEAT));
        assert_eq!((l.start_beats, l.end_beats), (0.0, 16.0));
    }
    // 1/64 beat is 375 samples: shorter than a 376-frame block, not a 375.
    let short = 1.0 / 64.0;
    assert!(!resolve(4.0, 4.0 + short, 376).valid);
    let l = resolve(4.0, 4.0 + short, 375);
    assert!(l.valid);
    assert_eq!((l.start, l.end), (4 * BEAT, 4 * BEAT + 375));
}

/// End to end: a range shorter than a block loops the whole song.
#[test]
fn a_range_shorter_than_a_block_loops_the_whole_song() {
    let harness = playing(4.0, 1.0, 1.0 + 1.0 / 64.0, 0.0);
    let (from, landed) = first_wrap(&harness, 512, 0, 500);
    assert_eq!(from, 4 * BEAT);
    assert!(landed <= 512);
}

#[test]
fn wrap_plan_covers_every_case() {
    let (rs, re, end) = (1_000, 5_000, 9_000);
    let plan = |base, no_wrap, latch| wrap_plan(base, 512, rs, re, end, no_wrap, latch);
    // Inside the pass: no wrap, the latch kept.
    let p = plan(2_000, false, true);
    assert_eq!(
        (p.wrap_at, p.next_playhead, p.latch, p.cycle_to_range),
        (None, 2_512, true, true)
    );
    // Ending exactly on the range end, then starting on it.
    assert_eq!(plan(4_488, false, true).wrap_at, None);
    let p = plan(5_000, false, true);
    assert_eq!(
        (p.wrap_at, p.loop_start, p.next_playhead, p.latch),
        (Some(0), rs, rs + 512, true)
    );
    // A wrap inside the block.
    let p = plan(4_800, false, true);
    assert_eq!((p.wrap_at, p.next_playhead), (Some(200), rs + 312));
    // Past the range: to the song end, then the latch is set.
    let p = plan(5_000, false, false);
    assert_eq!((p.wrap_at, p.latch, p.cycle_to_range), (None, false, false));
    let p = plan(8_800, false, false);
    assert_eq!(
        (p.wrap_at, p.next_playhead, p.latch, p.cycle_to_range),
        (Some(200), rs + 312, true, false)
    );
    let p = plan(9_000, false, false);
    assert_eq!((p.wrap_at, p.cycle_to_range), (Some(0), true));
    // No wrap while recording, whatever the latch.
    for latch in [false, true] {
        let p = plan(9_500, true, latch);
        assert_eq!((p.wrap_at, p.next_playhead, p.latch), (None, 10_012, latch));
    }
}

/// A wrap to a range start that chases a note allocates nothing, stamping an audio take's wrap
/// included.
#[test]
fn a_range_wrap_with_a_chase_does_not_allocate() {
    let track = TrackHandle::new(0);
    track.set_instrument(Some(Box::new(ConstantInstrument)));
    track.set_routes_to_master(true);
    track.set_midi_notes(vec![PlacedMidiNote {
        note: 60,
        start_beat: 0.5,
        length_beats: 1.0,
        velocity: 100,
        release_velocity: 64,
        expressions: Default::default(),
        bypass: false,
    }]);
    let harness = MixHarness::new(vec![track.clone()]);
    harness.song_end_beats.set(4.0);
    harness.loop_range.store(1.0, 2.0);
    harness.playing.store(true, Ordering::Relaxed);
    harness.audio_take.store(true, Ordering::Relaxed);
    let before_end = 2 * BEAT - 100;
    harness
        .playhead_samples
        .store(before_end, Ordering::Relaxed);
    let mut scratch = BlockScratch::new(256);
    harness.render_into(&mut scratch); // warm-up
    harness
        .playhead_samples
        .store(before_end, Ordering::Relaxed);
    let before = alloc_counter::thread_alloc_count();
    harness.render_into(&mut scratch);
    let after = alloc_counter::thread_alloc_count();
    assert_eq!(before, after);
    assert_eq!(playhead(&harness), BEAT + 156, "the measured block wrapped");
    assert!(track.is_note_active(60), "and chased the note");
}

/// Frames where sound starts after at least 100 silent frames (left
/// channel): a click starts at phase 0, so its first sounding frame is the
/// one after its trigger.
fn onsets(output: &[f32]) -> Vec<usize> {
    let mut silent = 100;
    let mut found = Vec::new();
    for (frame, s) in output.chunks(2).map(|f| f[0]).enumerate() {
        if s == 0.0 {
            silent += 1;
        } else {
            if silent >= 100 {
                found.push(frame);
            }
            silent = 0;
        }
    }
    found
}

/// The metronome clicks song-time beats on both sides of a wrap: the beat
/// before the range end, then the range start's beat on the wrap frame.
#[test]
fn the_metronome_clicks_both_sides_of_a_range_wrap() {
    // Range 1..2.125 beats; the 8192-frame block reaches its end after
    // 4096 frames, beat 2 at frame 1096, beat 1 on the wrap at 4096.
    let re = 51_000;
    let harness = playing(8.0, 1.0, 2.125, 0.0);
    harness.playhead_samples.store(re - 4096, Ordering::Relaxed);
    harness.metronome_enabled.store(true, Ordering::Relaxed);
    let output = harness.render_frames(8192);
    assert_eq!(playhead(&harness), BEAT + 4096, "the block wrapped");
    assert_eq!(onsets(&output), vec![1097, 4097]);
}

/// A range starting between beats clicks at its next beat, not on the
/// wrap; one starting on a bar line clicks there (accented: the
/// metronome's own `a_bar_aligned_range_start_clicks_the_downbeat_on_the_wrap`).
#[test]
fn the_metronome_waits_for_the_beat_after_an_off_beat_range_start() {
    let harness = playing(16.0, 1.5, 4.0, 0.0);
    harness
        .playhead_samples
        .store(4 * BEAT - 100, Ordering::Relaxed);
    harness.metronome_enabled.store(true, Ordering::Relaxed);
    let output = harness.render_frames(8192);
    assert_eq!(playhead(&harness), 36_000 + 8092);
    assert!(onsets(&output).is_empty(), "no click on the wrap at 1.5");
    let output = harness.render_frames(8192);
    // Beat 2 (48 000) is 12 000 samples after the range start: frame
    // 12 000 - 8092 of this block.
    assert_eq!(onsets(&output), vec![12_000 - 8092 + 1]);

    let harness = playing(16.0, 4.0, 8.0, 0.0);
    harness
        .playhead_samples
        .store(8 * BEAT - 50, Ordering::Relaxed);
    harness.metronome_enabled.store(true, Ordering::Relaxed);
    let output = harness.render_frames(256);
    assert_eq!(onsets(&output), vec![51]);
}

/// A range wrap with the metronome on allocates nothing.
#[test]
fn a_range_wrap_with_the_metronome_does_not_allocate() {
    let harness = playing(8.0, 1.0, 2.125, 0.0);
    harness.metronome_enabled.store(true, Ordering::Relaxed);
    let mut scratch = BlockScratch::new(8192);
    harness
        .playhead_samples
        .store(51_000 - 4096, Ordering::Relaxed);
    harness.render_into(&mut scratch); // warm-up
    harness
        .playhead_samples
        .store(51_000 - 4096, Ordering::Relaxed);
    let before = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    harness.render_into(&mut scratch);
    let after = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    assert_eq!(before, after);
    assert_eq!(
        playhead(&harness),
        BEAT + 4096,
        "the measured block wrapped"
    );
    assert_eq!(onsets(&scratch.output), vec![1097, 4097]);
}

/// Renders `blocks` more 512-frame blocks and returns how often note A
/// started.
fn onsets_of_a_over(
    harness: &MixHarness,
    events: &Mutex<Vec<(u8, bool, u32)>>,
    blocks: usize,
) -> usize {
    events.lock_ignore_poison().clear();
    for _ in 0..blocks {
        harness.render_frames(512);
    }
    let events = events.lock_ignore_poison();
    events.iter().filter(|e| e.0 == 60 && e.1).count()
}

#[test]
fn a_mid_block_wrap_cuts_clip_notes_and_restarts_at_the_exact_frame() {
    // Block 1 is [47288, 47800); the wrap block [47800, 48312) wraps at 200.
    let (harness, events) = loop_wrap_setup(48_000 - 200 - 512);
    harness.render_frames(512);
    assert_eq!(
        *events.lock_ignore_poison(),
        vec![(64, false, 200), (60, true, 200)]
    );
    assert_eq!(harness.playhead_samples.load(Ordering::Relaxed), 312);
    assert_eq!(
        onsets_of_a_over(&harness, &events, 50),
        0,
        "no second attack of A"
    );
}

#[test]
fn a_block_ending_exactly_on_the_loop_end_wraps_at_the_next_block_start() {
    // Block 2 is [47488, 48000): no wrap inside it.
    let (harness, events) = loop_wrap_setup(48_000 - 1024);
    harness.render_frames(512);
    assert_eq!(*events.lock_ignore_poison(), vec![]);
    assert_eq!(harness.playhead_samples.load(Ordering::Relaxed), 48_000);
    harness.render_frames(512);
    assert_eq!(
        *events.lock_ignore_poison(),
        vec![(64, false, 0), (60, true, 0)]
    );
    assert_eq!(harness.playhead_samples.load(Ordering::Relaxed), 512);
    assert_eq!(
        onsets_of_a_over(&harness, &events, 50),
        0,
        "no second attack of A"
    );
}

#[test]
fn the_stop_flag_parks_the_playhead_on_the_loop_end_instead_of_wrapping() {
    // A 2-beat loop is 48 000 samples; the setup block plays 512 of the 712 before the end.
    let (harness, _events) = loop_wrap_setup(48_000 - 200 - 512);
    harness.stop_at_loop_end.store(true, Ordering::Relaxed);
    harness.render_frames(512);
    assert!(
        !harness.playing.load(Ordering::Relaxed),
        "the block that crosses the end stops the transport"
    );
    assert_eq!(harness.playhead_samples.load(Ordering::Relaxed), 48_000);
    harness.render_frames(512);
    assert_eq!(
        harness.playhead_samples.load(Ordering::Relaxed),
        48_000,
        "a stopped transport stays parked"
    );
}

#[test]
fn the_stop_flag_stops_a_block_that_starts_on_the_loop_end_without_playing_it() {
    let (harness, _events) = loop_wrap_setup(48_000 - 1024);
    harness.stop_at_loop_end.store(true, Ordering::Relaxed);
    harness.render_frames(512);
    assert_eq!(harness.playhead_samples.load(Ordering::Relaxed), 48_000);
    assert!(harness.playing.load(Ordering::Relaxed));
    harness.render_frames(512);
    assert!(!harness.playing.load(Ordering::Relaxed));
    assert_eq!(harness.playhead_samples.load(Ordering::Relaxed), 48_000);
}

#[test]
fn a_loop_shortened_behind_the_playhead_cuts_at_offset_0_and_plays_from_0() {
    // 50 000 is inside the 4-beat loop, past the 2-beat one.
    let (harness, events) = loop_wrap_setup(50_000 - 512);
    harness.render_frames(512);
    assert_eq!(
        *events.lock_ignore_poison(),
        vec![(64, false, 0), (60, true, 0)]
    );
    assert_eq!(harness.playhead_samples.load(Ordering::Relaxed), 512);
    assert_eq!(
        onsets_of_a_over(&harness, &events, 50),
        0,
        "no second attack of A"
    );
}

#[test]
fn a_held_live_key_keeps_sounding_across_the_wrap() {
    let (harness, events) = loop_wrap_setup(48_000 - 200 - 512);
    harness.published_tracks()[0].note_on(70, 100);
    harness.render_frames(512);
    let events = events.lock_ignore_poison();
    // At whatever offset its arrival gives (step 5.3's one-block delay).
    assert!(
        events.iter().any(|e| e.0 == 70 && e.1),
        "the live key was delivered"
    );
    assert!(
        !events.iter().any(|e| e.0 == 70 && !e.1),
        "the wrap must not cut a held live key: {events:?}"
    );
    assert!(harness.published_tracks()[0].is_note_active(70));
}

#[test]
fn loop_wrap_offset_covers_every_case() {
    assert_eq!(loop_wrap_offset(0, 512, 48_000), None);
    assert_eq!(
        loop_wrap_offset(47_488, 512, 48_000),
        None,
        "ends exactly on the loop end"
    );
    assert_eq!(loop_wrap_offset(47_800, 512, 48_000), Some(200));
    assert_eq!(loop_wrap_offset(48_000, 512, 48_000), Some(0));
    assert_eq!(
        loop_wrap_offset(60_000, 512, 48_000),
        Some(0),
        "shortened loop"
    );
    assert_eq!(loop_wrap_offset(47_999, 512, 48_000), Some(1));
    assert_eq!(loop_wrap_offset(123, 512, 0), None, "no loop");
}
