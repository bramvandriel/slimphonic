//! Placed notes' expressions and release velocity on their way to the
//! instrument (`schedule_block`): 120 BPM at 48 kHz, one beat is 24 000
//! samples.

use super::*;
use crate::instrument::TransportInfo;
use crate::live_events::{BlockCapture, LiveEvent, LiveSource, LiveTiming};
use crate::midi_clip::{ExpressionPoint, ExpressionValues, NoteExpressionKind};
use crate::thread_pool::ThreadPool;

const BEAT: u32 = 24_000;

#[derive(Debug, PartialEq)]
enum Heard {
    On(u8, u8, u32),
    Expression(u8, i32, NoteExpressionKind, f32, u32),
    Off(u8, u8, u32),
}

struct Recorder(Vec<Heard>);

impl Instrument for Recorder {
    fn note_on(&mut self, note: u8, velocity: u8) {
        self.note_on_at(note, velocity, 0, 0, false);
    }
    fn note_off(&mut self, note: u8) {
        self.note_off_at(note, 0, 0, 0, false);
    }
    fn note_on_at(&mut self, note: u8, velocity: u8, _: u8, offset: u32, _: bool) {
        self.0.push(Heard::On(note, velocity, offset));
    }
    fn note_off_at(&mut self, note: u8, velocity: u8, _: u8, offset: u32, _: bool) {
        self.0.push(Heard::Off(note, velocity, offset));
    }
    fn note_expression_at(
        &mut self,
        note: u8,
        _channel: u8,
        note_id: i32,
        kind: NoteExpressionKind,
        value: f32,
        offset: u32,
        _live: bool,
    ) {
        self.0
            .push(Heard::Expression(note, note_id, kind, value, offset));
    }
    fn render(&mut self, _: &mut [f32], _: usize, _: u32, _: f32, _: f32, _: &TransportInfo) {}
    fn reset(&mut self) {}
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// One block of two beats over `notes`, as the instrument heard it.
fn heard(notes: Vec<PlacedMidiNote>) -> Vec<Heard> {
    let track = TrackHandle::new(1);
    track.set_midi_notes(notes);
    let mut recorder = Recorder(Vec::new());
    crate::lock::as_audio_thread(|| {
        track.refresh_published();
        schedule_block(
            &track,
            &mut recorder,
            &mut Vec::with_capacity(NOTES_RESERVED),
            &mut Vec::with_capacity(NOTES_RESERVED),
            0,
            2 * BEAT as usize,
            None,
            0,
            false,
            None,
            &song_120(),
        );
    });
    recorder.0
}

fn note(pitch: u8, release_velocity: u8, expressions: ExpressionValues) -> PlacedMidiNote {
    PlacedMidiNote {
        note: pitch,
        start_beat: 0.5,
        length_beats: 0.5,
        velocity: 90,
        release_velocity,
        expressions,
        bypass: false,
    }
}

#[test]
fn a_placed_note_with_expressions_sends_them_right_after_its_note_on_and_its_release_velocity() {
    let on = BEAT / 2;
    let expressions = ExpressionValues {
        pan: Some(0.5),
        tuning: Some(2.0),
        pressure: Some(0.3),
        brightness: None,
    };
    assert_eq!(
        heard(vec![note(60, 100, expressions)]),
        [
            Heard::On(60, 90, on),
            Heard::Expression(60, -1, NoteExpressionKind::Pan, 0.5, on),
            Heard::Expression(60, -1, NoteExpressionKind::Tuning, 2.0, on),
            Heard::Expression(60, -1, NoteExpressionKind::Pressure, 0.3, on),
            Heard::Off(60, 100, BEAT),
        ]
    );
}

#[test]
fn a_placed_note_at_the_defaults_sends_no_expression() {
    assert_eq!(
        heard(vec![note(62, 64, ExpressionValues::default())]),
        [Heard::On(62, 90, BEAT / 2), Heard::Off(62, 64, BEAT)]
    );
}

/// The note-off of a note cut by a retriggering one of the same pitch
/// carries the first note's release velocity, not the new one's.
#[test]
fn a_retriggered_pitch_releases_the_earlier_note_with_its_own_velocity() {
    let first = PlacedMidiNote {
        length_beats: 1.0,
        ..note(60, 10, ExpressionValues::default())
    };
    let second = PlacedMidiNote {
        start_beat: 1.0,
        length_beats: 0.5,
        ..note(60, 99, ExpressionValues::default())
    };
    let events = heard(vec![first, second]);
    assert!(events.contains(&Heard::Off(60, 10, BEAT)), "{events:?}");
    assert!(
        events.contains(&Heard::Off(60, 99, BEAT * 3 / 2)),
        "{events:?}"
    );
}

// ---- Mid-note expression points ----

const TUNING: NoteExpressionKind = NoteExpressionKind::Tuning;

/// A note at `pitch` from `start` for `length` beats with a tuning curve of
/// `(offset, value)` points; the first sets the note-on's value.
fn sliding(pitch: u8, start: f32, length: f32, tuning: &[(f32, f32)]) -> CurvedNote {
    let mut curved = CurvedNote::plain(PlacedMidiNote {
        note: pitch,
        start_beat: start,
        length_beats: length,
        velocity: 90,
        release_velocity: 64,
        expressions: ExpressionValues {
            tuning: tuning.first().map(|p| p.1),
            ..Default::default()
        },
        bypass: false,
    });
    curved.curves[0] = tuning
        .iter()
        .map(|&(offset_beats, value)| ExpressionPoint {
            offset_beats,
            value,
        })
        .collect();
    curved
}

/// One track played block by block, as the audio thread would.
struct Player {
    track: Arc<TrackHandle>,
    recorder: Recorder,
    offs: Vec<QueuedOff>,
    ons: Vec<Onset>,
}

impl Player {
    fn new(notes: Vec<CurvedNote>) -> Self {
        let track = TrackHandle::new(1);
        track.set_curved_notes(notes);
        Self {
            track,
            recorder: Recorder(Vec::new()),
            offs: Vec::with_capacity(NOTES_RESERVED),
            ons: Vec::with_capacity(NOTES_RESERVED),
        }
    }

    /// One block at song sample `base`; returns what the instrument heard in it.
    fn block(
        &mut self,
        base: i64,
        frames: usize,
        wrap_at: Option<u32>,
        loop_start: i64,
        rechase: bool,
        stop_offset: Option<u32>,
    ) -> Vec<Heard> {
        let track = self.track.clone();
        crate::lock::as_audio_thread(|| {
            track.refresh_published();
            schedule_block(
                &track,
                &mut self.recorder,
                &mut self.offs,
                &mut self.ons,
                base,
                frames,
                wrap_at,
                loop_start,
                rechase,
                stop_offset,
                &song_120(),
            );
        });
        std::mem::take(&mut self.recorder.0)
    }

    fn plain_block(&mut self, base: i64, frames: usize) -> Vec<Heard> {
        self.block(base, frames, None, 0, false, None)
    }

    /// A live key down, as `TrackHandle::note_on_from` does it, stamped to land on `frame` of
    /// the next `live_block`.
    fn press(&self, key: u8, velocity: u8, frame: u32) {
        self.track.mark_note_on(key);
        self.track.live_events.push_at(
            LiveEvent::NoteOn {
                note: key,
                velocity,
                channel: 0,
            },
            live_stamp(frame),
            LiveSource::NONE,
        );
    }

    /// A live key up, as `note_off_on_channel` does it: the key goes dark at once, the event
    /// follows through the ring.
    fn release(&self, key: u8, frame: u32) {
        self.track.mark_note_off(key);
        self.push_release(key, frame);
    }

    fn push_release(&self, key: u8, frame: u32) {
        self.track.live_events.push_at(
            LiveEvent::NoteOff {
                note: key,
                channel: 0,
            },
            live_stamp(frame),
            LiveSource::NONE,
        );
    }

    /// One block as `feed_track_notes` plays it (the live ring, then the clips), what the
    /// instrument heard in the order the CLAP host plays it: by offset, then as sent.
    fn live_block(&mut self, base: i64, frames: usize) -> Vec<Heard> {
        self.live_block_over(base, frames, None, 0)
    }

    /// `live_block` across a loop wrap at offset `wrap_at`, back to `loop_start`.
    fn live_block_over(
        &mut self,
        base: i64,
        frames: usize,
        wrap_at: Option<u32>,
        loop_start: i64,
    ) -> Vec<Heard> {
        let track = self.track.clone();
        let timing = LiveTiming {
            prev_block_start_ns: LIVE_PREV_NS,
            sample_rate: 48_000,
            frames,
        };
        crate::lock::as_audio_thread(|| {
            track.refresh_published();
            track.consume_live(
                LiveFate::Play,
                Some(&mut self.recorder),
                &timing,
                &BlockCapture::NONE,
                &DropoutCounters::default(),
            );
            schedule_block(
                &track,
                &mut self.recorder,
                &mut self.offs,
                &mut self.ons,
                base,
                frames,
                wrap_at,
                loop_start,
                false,
                None,
                &song_120(),
            );
        });
        let mut events = std::mem::take(&mut self.recorder.0);
        events.sort_by_key(Heard::offset);
        events
    }
}

/// When the block before a `live_block` started; a frame is a 48 kHz sample, so a multiple of
/// 48 lands exactly.
const LIVE_PREV_NS: u64 = 5_000_000_000;

fn live_stamp(frame: u32) -> u64 {
    LIVE_PREV_NS + u64::from(frame) * 1_000_000_000 / 48_000
}

impl Heard {
    fn offset(&self) -> u32 {
        match self {
            Heard::On(_, _, o) | Heard::Expression(.., o) | Heard::Off(_, _, o) => *o,
        }
    }

    fn key(&self) -> u8 {
        match self {
            Heard::On(k, ..) | Heard::Expression(k, ..) | Heard::Off(k, ..) => *k,
        }
    }
}

/// Whether the instrument is sounding `key` after `events` (the last On or Off of the key).
fn sounding(events: &[Heard], key: u8) -> bool {
    events
        .iter()
        .rfind(|e| e.key() == key && !matches!(e, Heard::Expression(..)))
        .is_some_and(|e| matches!(e, Heard::On(..)))
}

fn tune(pitch: u8, value: f32, offset: u32) -> Heard {
    Heard::Expression(pitch, -1, TUNING, value, offset)
}

#[test]
fn a_three_point_curve_reaches_the_instrument_at_each_points_frame() {
    let mut player = Player::new(vec![sliding(
        60,
        0.5,
        1.0,
        &[(0.0, 0.5), (0.25, 1.0), (0.5, 2.0)],
    )]);
    let on = BEAT / 2;
    assert_eq!(
        player.plain_block(0, 2 * BEAT as usize),
        [
            Heard::On(60, 90, on),
            tune(60, 0.5, on),
            tune(60, 1.0, on + BEAT / 4),
            tune(60, 2.0, on + BEAT / 2),
            Heard::Off(60, 64, BEAT * 3 / 2),
        ]
    );
}

#[test]
fn a_point_in_a_later_block_than_its_note_on_still_arrives_on_its_frame() {
    let mut player = Player::new(vec![sliding(60, 0.0, 2.0, &[(0.0, 0.0), (1.0, 3.0)])]);
    let first = player.plain_block(0, BEAT as usize);
    assert_eq!(first, [Heard::On(60, 90, 0), tune(60, 0.0, 0)]);
    let second = player.plain_block(BEAT as i64, BEAT as usize);
    assert_eq!(second, [tune(60, 3.0, 0)]);
}

#[test]
fn a_point_on_a_note_ons_frame_comes_right_after_that_note_on() {
    let mut player = Player::new(vec![
        sliding(60, 0.0, 2.0, &[(0.0, 0.0), (1.0, 1.0)]),
        sliding(64, 1.0, 0.5, &[]),
    ]);
    let events = player.plain_block(0, 2 * BEAT as usize);
    assert_eq!(
        &events[..4],
        [
            Heard::On(60, 90, 0),
            tune(60, 0.0, 0),
            Heard::On(64, 90, BEAT),
            tune(60, 1.0, BEAT),
        ]
    );
}

#[test]
fn a_seek_into_a_slide_starts_the_note_at_the_curves_value_there() {
    // 0 -> 1 -> 2 -> 3 at beats 0..3; the block starts at beat 2.5.
    let slide = [(0.0, 0.0), (1.0, 1.0), (2.0, 2.0), (3.0, 3.0)];
    let mut player = Player::new(vec![sliding(60, 0.0, 4.0, &slide)]);
    let events = player.plain_block(5 * BEAT as i64 / 2, BEAT as usize);
    assert_eq!(
        events,
        [
            Heard::On(60, 90, 0),
            tune(60, 2.0, 0),
            tune(60, 3.0, BEAT / 2),
        ]
    );
}

#[test]
fn a_loop_wrap_in_a_slide_restarts_the_note_at_the_value_at_the_loop_start() {
    let slide = [(0.0, 0.0), (1.0, 1.0), (2.0, 2.0), (3.0, 3.0)];
    let mut player = Player::new(vec![sliding(60, 0.0, 4.0, &slide)]);
    // Beats 2.5..3.5, then the loop starts again at beat 1.5.
    let events = player.block(
        5 * BEAT as i64 / 2,
        2 * BEAT as usize,
        Some(BEAT),
        3 * BEAT as i64 / 2,
        false,
        None,
    );
    assert_eq!(
        events,
        [
            Heard::On(60, 90, 0),
            tune(60, 2.0, 0),
            tune(60, 3.0, BEAT / 2),
            Heard::Off(60, 64, BEAT),
            Heard::On(60, 90, BEAT),
            tune(60, 1.0, BEAT),
            tune(60, 2.0, BEAT + BEAT / 2),
        ]
    );
}

#[test]
fn a_later_note_of_the_same_pitch_that_took_the_voice_gets_none_of_the_earlier_points() {
    let mut player = Player::new(vec![
        sliding(60, 0.0, 2.0, &[(0.0, 0.0), (1.0, 5.0)]),
        sliding(60, 0.5, 1.0, &[(0.0, 7.0)]),
    ]);
    let events = player.plain_block(0, 2 * BEAT as usize);
    assert!(
        !events.contains(&tune(60, 5.0, BEAT)),
        "the first note's point at beat 1 belongs to a note that no longer sounds: {events:?}"
    );
    assert!(events.contains(&tune(60, 7.0, BEAT / 2)), "{events:?}");
}

#[test]
fn a_held_live_key_that_suppressed_the_catch_up_gets_none_of_the_points() {
    let mut player = Player::new(vec![sliding(60, 0.0, 4.0, &[(0.0, 0.0), (1.0, 1.0)])]);
    player.track.mark_note_on(60); // a key held on the keyboard
    let events = player.plain_block(BEAT as i64 / 2, BEAT as usize);
    assert_eq!(events, [], "no catch-up, so no point either");
}

#[test]
fn a_note_ended_by_a_stop_gets_none_of_the_points_after_it() {
    let mut player = Player::new(vec![sliding(
        60,
        0.0,
        4.0,
        &[(0.0, 0.0), (0.1, 1.0), (0.5, 2.0)],
    )]);
    // A render's stop at frame 6000: the point at beat 0.1 (frame 2400) is
    // before it, the one at beat 0.5 (frame 12000) after.
    let events = player.block(0, BEAT as usize, None, 0, false, Some(6000));
    assert_eq!(
        events,
        [
            Heard::On(60, 90, 0),
            tune(60, 0.0, 0),
            tune(60, 1.0, 2400),
            Heard::Off(60, 64, 6000),
        ]
    );
}

/// Adds the last tuning it was sent to every output frame, from the frame it
/// was sent for.
struct TuningTone {
    pending: Vec<(u32, f32)>,
    current: f32,
}

impl Instrument for TuningTone {
    fn note_on(&mut self, _: u8, _: u8) {}
    fn note_off(&mut self, _: u8) {}
    fn note_expression_at(
        &mut self,
        _: u8,
        _: u8,
        _: i32,
        kind: NoteExpressionKind,
        value: f32,
        offset: u32,
        _: bool,
    ) {
        if kind == TUNING {
            self.pending.push((offset, value));
        }
    }
    fn render(
        &mut self,
        output: &mut [f32],
        channels: usize,
        _: u32,
        _: f32,
        _: f32,
        _: &TransportInfo,
    ) {
        for (frame, out) in output.chunks_mut(channels).enumerate() {
            for &(offset, value) in &self.pending {
                if offset as usize == frame {
                    self.current = value;
                }
            }
            out.iter_mut().for_each(|x| *x += self.current * 0.01);
        }
        self.pending.clear();
    }
    fn reset(&mut self) {}
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// Three tracks each sliding on its own beats (frames 48, 144 and 200 of the
/// first block), rendered by the mix callback.
fn sliding_graph() -> MixHarness {
    let tracks: Vec<_> = (0..3u64)
        .map(|i| {
            let track = TrackHandle::new(1 + i);
            track.set_instrument(Some(Box::new(TuningTone {
                pending: Vec::with_capacity(64),
                current: 0.0,
            })));
            track.set_input_gain(100.0);
            track.set_routes_to_master(true);
            let step = 0.001 * (i + 1) as f32;
            track.set_curved_notes(vec![sliding(
                60 + i as u8,
                0.0,
                8.0,
                &[(0.0, 1.0), (step, 2.0 + i as f32), (2.0 * step, 4.0)],
            )]);
            track
        })
        .collect();
    let harness = MixHarness::new(tracks);
    harness.song_end_beats.set(16.0);
    harness.playing.store(true, Ordering::Relaxed);
    harness
}

#[test]
fn points_render_bit_for_bit_the_same_on_the_serial_and_the_parallel_graph() {
    let pool = Arc::new(ThreadPool::with_workers(2));
    let serial = sliding_graph();
    let parallel = sliding_graph();
    parallel.enable_graph_for_test(pool, 2, Some(2));
    let mut distinct = std::collections::BTreeSet::new();
    for block in 0..4 {
        let (s, p) = (serial.render_frames(256), parallel.render_frames(256));
        assert_eq!(s, p, "block {block}");
        distinct.extend(s.iter().map(|x| x.to_bits()));
    }
    assert!(
        distinct.len() > 3,
        "the slide is audible: {}",
        distinct.len()
    );
}

#[test]
fn a_block_that_sends_points_does_not_allocate() {
    let harness = sliding_graph();
    let mut scratch = BlockScratch::new(256);
    harness.render_into(&mut scratch); // installs the notes, grows the scratch
    harness.playhead_samples.store(0, Ordering::Relaxed);
    harness.render_into(&mut scratch);
    harness.playhead_samples.store(0, Ordering::Relaxed);
    let before = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    for _ in 0..3 {
        harness.render_into(&mut scratch);
        harness.playhead_samples.store(0, Ordering::Relaxed);
    }
    let after = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    assert_eq!(
        before, after,
        "(allocations, frees) over blocks with points"
    );
    harness.collect_retired();
}

/// The GUI's cost of publishing 2,000 notes with 3 curves of 50 points each,
/// as `set_curved_notes` does it every frame (`cargo test --release
/// gui_cost_ -- --ignored --nocapture`).
#[test]
#[ignore]
fn gui_cost_of_publishing_two_thousand_notes_with_three_curves() {
    let notes = || -> Vec<CurvedNote> {
        (0..2000)
            .map(|i| {
                let mut n = sliding(36 + (i % 60) as u8, i as f32 * 0.25, 0.25, &[(0.0, 0.0)]);
                for (slot, curve) in n.curves.iter_mut().enumerate() {
                    *curve = (0..50)
                        .map(|k| ExpressionPoint {
                            offset_beats: k as f32 * 0.005,
                            value: (k + slot) as f32 * 0.01,
                        })
                        .collect();
                }
                n
            })
            .collect()
    };
    let track = TrackHandle::new(1);
    track.set_curved_notes(notes());
    let (first, again) = (notes(), notes());
    let t = std::time::Instant::now();
    track.set_curved_notes(first); // equal to the published list: build + compare
    let unchanged = t.elapsed();
    let t = std::time::Instant::now();
    let built = PlacedNotes::new(again);
    let build = t.elapsed();
    println!(
        "gui_cost: build {build:?} ({} points), unchanged frame (build + compare) {unchanged:?}",
        built.point_count()
    );
}

#[test]
fn an_unchanged_input_publishes_nothing_and_a_real_change_does() {
    let track = TrackHandle::new(1);
    let input = || vec![sliding(60, 0.0, 1.0, &[(0.0, 0.0), (0.5, 1.0)])];
    track.set_curved_notes(input());
    let published = track.midi_notes.offer_count();
    track.set_curved_notes(input());
    track.set_curved_notes(input());
    assert_eq!(track.midi_notes.offer_count(), published, "nothing new");
    track.set_curved_notes(vec![sliding(60, 0.0, 1.0, &[(0.0, 0.0), (0.5, 0.9)])]);
    assert_eq!(
        track.midi_notes.offer_count(),
        published + 1,
        "a moved point"
    );
    track.set_curved_notes(Vec::new());
    assert_eq!(track.midi_notes.offer_count(), published + 2, "emptied");
}

#[test]
fn the_points_of_a_note_cut_by_a_newer_one_on_its_key_stop_at_the_cut_and_the_newer_notes_are_sent()
{
    let mut player = Player::new(vec![
        sliding(
            60,
            0.0,
            3.0,
            &[(0.0, 0.0), (0.5, 1.0), (1.5, 2.0), (2.5, 3.0)],
        ),
        sliding(60, 1.0, 1.0, &[(0.0, 7.0)]),
    ]);
    // One block a beat: a block's points go to whoever attacked in it or before.
    let blocks: Vec<Vec<Heard>> = (0..4)
        .map(|b| player.plain_block(b * BEAT as i64, BEAT as usize))
        .collect();
    assert!(
        blocks[0].contains(&tune(60, 1.0, BEAT / 2)),
        "before the second note"
    );
    assert!(
        blocks[1].contains(&tune(60, 7.0, 0)),
        "the second note's own"
    );
    assert!(
        !blocks[1].contains(&tune(60, 2.0, BEAT / 2)),
        "during the second note"
    );
    assert!(
        !blocks[2].contains(&tune(60, 3.0, BEAT / 2)),
        "after the second note's end, the key still sounding: {blocks:?}"
    );
}

/// A live key played over a clip note and released: the clip note sounds again from the
/// release, at its own velocity, until its own end.
#[test]
fn a_clip_note_sounds_again_from_the_release_of_a_live_key_over_it() {
    let mut player = Player::new(vec![sliding(60, 0.0, 4.0, &[(0.0, 0.0)])]);
    let block = BEAT as usize;
    player.live_block(0, block);
    player.press(60, 100, 1_200);
    player.live_block(BEAT as i64, block);
    player.release(60, 4_800);
    let events = player.live_block(2 * BEAT as i64, block);
    assert!(sounding(&events, 60), "{events:?}");
    let last_on = events
        .iter()
        .rfind(|e| matches!(e, Heard::On(60, ..)))
        .unwrap();
    assert_eq!(*last_on, Heard::On(60, 90, 4_800), "{events:?}");
    assert!(
        events.contains(&tune(60, 0.0, 4_800)),
        "the clip note's own start value goes with the restart: {events:?}"
    );
    assert!(
        player.live_block(3 * BEAT as i64, block).is_empty(),
        "nothing more until the clip's own end"
    );
    assert_eq!(
        player.live_block(4 * BEAT as i64, block),
        [Heard::Off(60, 64, 0)]
    );
}

/// The callback runs between the producer's dark key and the off's arrival in the ring: the
/// restart waits for the off, which lands in the next block.
#[test]
fn a_clip_note_restarts_behind_a_live_off_that_reaches_the_ring_after_the_callback_ran() {
    let mut player = Player::new(vec![sliding(60, 0.0, 4.0, &[(0.0, 0.0)])]);
    let block = BEAT as usize;
    player.live_block(0, block);
    player.press(60, 100, 1_200);
    player.live_block(BEAT as i64, block);
    player.track.mark_note_off(60);
    let before_the_off = player.live_block(2 * BEAT as i64, block);
    assert!(
        before_the_off.is_empty(),
        "no restart ahead of the off: {before_the_off:?}"
    );
    player.push_release(60, 4_800);
    let events = player.live_block(3 * BEAT as i64, block);
    assert!(sounding(&events, 60), "{events:?}");
    assert!(
        events.contains(&Heard::On(60, 90, 4_800)),
        "the restart on the off's frame: {events:?}"
    );
}

/// A clip note on 60 of `length_beats`, two beats in, with a live press played over it.
fn pressed_over_a_clip_note(length_beats: f32) -> Player {
    let mut player = Player::new(vec![sliding(60, 0.0, length_beats, &[(0.0, 0.0)])]);
    player.live_block(0, BEAT as usize);
    player.press(60, 100, 1_200);
    player.live_block(BEAT as i64, BEAT as usize);
    player
}

#[test]
fn two_quick_live_taps_over_a_clip_note_each_restart_it_once() {
    let mut player = pressed_over_a_clip_note(6.0);
    let block = BEAT as usize;
    player.release(60, 4_800);
    let first = player.live_block(2 * BEAT as i64, block);
    assert_eq!(
        first
            .iter()
            .filter(|e| matches!(e, Heard::On(60, ..)))
            .count(),
        1,
        "{first:?}"
    );
    player.press(60, 100, 2_400);
    player.live_block(3 * BEAT as i64, block);
    player.release(60, 9_600);
    let second = player.live_block(4 * BEAT as i64, block);
    assert!(sounding(&second, 60), "{second:?}");
    assert_eq!(
        second
            .iter()
            .filter(|e| matches!(e, Heard::On(60, ..)))
            .count(),
        1,
        "{second:?}"
    );
    assert!(second.contains(&Heard::On(60, 90, 9_600)), "{second:?}");
}

/// A clip note on 60 for a beat and a half (ending 12 000 frames into the second beat's block),
/// its first beat played.
fn short_clip_note() -> Player {
    let mut player = Player::new(vec![sliding(60, 0.0, 1.5, &[(0.0, 0.0)])]);
    player.live_block(0, BEAT as usize);
    player
}

#[test]
fn a_live_release_before_the_clip_notes_own_end_in_the_same_block_restarts_it_up_to_that_end() {
    let mut player = short_clip_note();
    player.press(60, 100, 1_200);
    player.release(60, 6_000);
    let events = player.live_block(BEAT as i64, BEAT as usize);
    assert!(events.contains(&Heard::On(60, 90, 6_000)), "{events:?}");
    assert_eq!(
        events.last(),
        Some(&Heard::Off(60, 64, 12_000)),
        "{events:?}"
    );
}

#[test]
fn a_live_release_after_the_clip_notes_own_end_in_the_same_block_restarts_nothing() {
    let mut player = short_clip_note();
    player.press(60, 100, 1_200);
    player.release(60, 14_000);
    let events = player.live_block(BEAT as i64, BEAT as usize);
    assert!(
        !events.iter().any(|e| matches!(e, Heard::On(60, 90, _))),
        "{events:?}"
    );
    assert!(!sounding(&events, 60), "{events:?}");
}

/// What a clip note's end does to a live key held over it is unchanged: the clip's off ends the
/// voice (one voice per key), the live key's own release then finds nothing to restart.
#[test]
fn a_clip_notes_end_still_ends_a_live_key_held_over_it() {
    let mut player = short_clip_note();
    player.press(60, 100, 1_200);
    let events = player.live_block(BEAT as i64, BEAT as usize);
    assert_eq!(
        events,
        [Heard::On(60, 100, 1_200), Heard::Off(60, 64, 12_000)]
    );
    player.release(60, 1_000);
    let after = player.live_block(2 * BEAT as i64, BEAT as usize);
    assert!(
        !after.iter().any(|e| matches!(e, Heard::On(..))),
        "{after:?}"
    );
}

#[test]
fn the_same_key_released_from_two_sources_restarts_the_clip_note_behind_the_later_off() {
    let mut player = pressed_over_a_clip_note(6.0);
    player.press(60, 90, 100);
    player.live_block(2 * BEAT as i64, BEAT as usize);
    player.release(60, 4_800);
    player.push_release(60, 9_600);
    let events = player.live_block(3 * BEAT as i64, BEAT as usize);
    assert!(sounding(&events, 60), "{events:?}");
    assert_eq!(
        events.iter().rfind(|e| matches!(e, Heard::On(..))),
        Some(&Heard::On(60, 90, 9_600)),
        "{events:?}"
    );
}

#[test]
fn a_live_expression_on_the_key_is_not_carried_onto_the_restarted_clip_note() {
    let mut player = pressed_over_a_clip_note(6.0);
    player.track.live_events.push_at(
        LiveEvent::NoteExpression {
            note: 60,
            channel: 0,
            kind: TUNING,
            value: 3.0,
        },
        live_stamp(2_400),
        LiveSource::NONE,
    );
    player.release(60, 4_800);
    let events = player.live_block(2 * BEAT as i64, BEAT as usize);
    let last_tuning = events
        .iter()
        .rfind(|e| matches!(e, Heard::Expression(60, ..)))
        .unwrap();
    assert_eq!(*last_tuning, tune(60, 0.0, 4_800), "{events:?}");
}

/// The release lands after the loop wrap in the block: the wrap ends the clip note, and the
/// loop start's catch-up brings it back behind the off, not before it.
#[test]
fn a_live_release_after_a_loop_wrap_restarts_the_clip_note_behind_the_off() {
    let mut player = pressed_over_a_clip_note(6.0);
    player.release(60, 3_000);
    let events = player.live_block_over(
        2 * BEAT as i64 - 1_000,
        BEAT as usize,
        Some(1_000),
        BEAT as i64,
    );
    assert!(sounding(&events, 60), "{events:?}");
    let ons: Vec<_> = events
        .iter()
        .filter(|e| matches!(e, Heard::On(..)))
        .collect();
    assert_eq!(ons, [&Heard::On(60, 90, 3_000)], "{events:?}");
}

/// A known limit, not a design: a muted track's drain sends only the offs, so a release while
/// muted does not restart the clip note at the unmute.
#[test]
fn a_release_while_muted_does_not_restart_the_clip_note_at_the_unmute() {
    let player = pressed_over_a_clip_note(6.0);
    player.release(60, 4_800);
    let timing = LiveTiming {
        prev_block_start_ns: LIVE_PREV_NS,
        sample_rate: 48_000,
        frames: BEAT as usize,
    };
    let mut recorder = Recorder(Vec::new());
    player.track.consume_live(
        LiveFate::ReleasesOnly,
        Some(&mut recorder),
        &timing,
        &BlockCapture::NONE,
        &DropoutCounters::default(),
    );
    assert_eq!(player.track.live_off_frame(60), None);
}

/// A pause is a stop (`apply_reset`): a release recorded in the block it happened in must not
/// delay the first clip note on that key at the next Play.
#[test]
fn a_release_recorded_before_a_stop_leaves_the_next_plays_first_note_on_its_own_frame() {
    let mut player = Player::new(vec![sliding(60, 0.5, 1.0, &[(0.0, 0.0)])]);
    player.release(60, 20_000);
    let timing = LiveTiming {
        prev_block_start_ns: LIVE_PREV_NS,
        sample_rate: 48_000,
        frames: BEAT as usize,
    };
    player.track.consume_live(
        LiveFate::Play,
        Some(&mut player.recorder),
        &timing,
        &BlockCapture::NONE,
        &DropoutCounters::default(),
    );
    player.track.apply_reset(&mut player.recorder);
    player.recorder.0.clear();
    let events = player.live_block(0, BEAT as usize);
    assert!(events.contains(&Heard::On(60, 90, BEAT / 2)), "{events:?}");
}

#[test]
fn two_offs_on_one_key_popped_later_first_restart_the_clip_note_behind_the_later_one() {
    let mut player = pressed_over_a_clip_note(6.0);
    player.release(60, 9_000);
    player.push_release(60, 4_800);
    let events = player.live_block(2 * BEAT as i64, BEAT as usize);
    assert!(sounding(&events, 60), "{events:?}");
    assert_eq!(
        events.iter().rfind(|e| matches!(e, Heard::On(..))),
        Some(&Heard::On(60, 90, 9_000)),
        "{events:?}"
    );
}

/// A clip note starting at beat 1.5, under a live key held since the first beat.
fn clip_note_starting_under_a_held_key() -> Player {
    let mut player = Player::new(vec![sliding(60, 1.5, 4.0, &[(0.0, 0.0)])]);
    player.press(60, 100, 100);
    player.live_block(0, BEAT as usize);
    player
}

#[test]
fn a_clip_note_starting_under_a_held_key_released_later_in_its_block_starts_behind_the_release() {
    let mut player = clip_note_starting_under_a_held_key();
    player.release(60, 18_000);
    let events = player.live_block(BEAT as i64, BEAT as usize);
    assert!(sounding(&events, 60), "{events:?}");
    assert_eq!(
        events.iter().rfind(|e| matches!(e, Heard::On(..))),
        Some(&Heard::On(60, 90, 18_000)),
        "{events:?}"
    );
}

#[test]
fn a_release_before_a_clip_notes_start_in_the_block_leaves_its_onset_where_it_was() {
    let mut player = clip_note_starting_under_a_held_key();
    player.release(60, 6_000);
    let events = player.live_block(BEAT as i64, BEAT as usize);
    assert!(events.contains(&Heard::On(60, 90, 12_000)), "{events:?}");
    assert!(sounding(&events, 60), "{events:?}");
}

#[test]
fn a_clip_note_that_ends_before_the_release_behind_its_start_is_not_moved_past_its_end() {
    let mut player = Player::new(vec![sliding(60, 1.5, 0.25, &[(0.0, 0.0)])]);
    player.press(60, 100, 100);
    player.live_block(0, BEAT as usize);
    player.release(60, 20_000);
    let events = player.live_block(BEAT as i64, BEAT as usize);
    assert!(events.contains(&Heard::On(60, 90, 12_000)), "{events:?}");
    assert!(!events.contains(&Heard::On(60, 90, 20_000)), "{events:?}");
}

/// What a player does: holds the key, the clip note begins under the finger in a block, the key
/// is released blocks later.
#[test]
fn a_key_released_blocks_after_a_clip_note_began_under_it_restarts_the_note() {
    let mut player = clip_note_starting_under_a_held_key();
    player.live_block(BEAT as i64, BEAT as usize);
    player.release(60, 4_800);
    let events = player.live_block(2 * BEAT as i64, BEAT as usize);
    assert!(sounding(&events, 60), "{events:?}");
    assert_eq!(
        events.iter().rfind(|e| matches!(e, Heard::On(..))),
        Some(&Heard::On(60, 90, 4_800)),
        "{events:?}"
    );
}

/// The release lands after a wrap that puts the clip note's start (the loop start) in the block.
#[test]
fn a_key_released_after_a_loop_wrap_onto_a_clip_notes_start_restarts_it_behind_the_release() {
    let mut player = Player::new(vec![sliding(60, 1.0, 4.0, &[(0.0, 0.0)])]);
    player.press(60, 100, 100);
    player.live_block(0, BEAT as usize);
    player.release(60, 3_000);
    let events = player.live_block_over(
        2 * BEAT as i64 - 1_000,
        BEAT as usize,
        Some(1_000),
        BEAT as i64,
    );
    assert!(sounding(&events, 60), "{events:?}");
    assert_eq!(
        events.iter().rfind(|e| matches!(e, Heard::On(..))),
        Some(&Heard::On(60, 90, 3_000)),
        "{events:?}"
    );
}
