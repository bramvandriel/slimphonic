//! The engine on a tempo map with ramps (`tempo_map.rs`): the GUI only publishes flat maps in
//! this unit, so a ramp is installed here directly. Notes, wraps, installs and clock ticks
//! land where `seconds_at` says, serial and parallel alike.

use super::*;
use crate::instrument::TransportInfo;
use crate::midi_sync::clock_out::{ClockBlock, ClockGenerator, ClockMessage};
use crate::tempo_map::Segment;
use crate::thread_pool::ThreadPool;

const SR: f64 = 48_000.0;
const BLOCK: usize = 256;

fn segment(start_beat: f64, end_beat: f64, from_bpm: f64, to_bpm: f64) -> Segment {
    Segment {
        start_beat,
        end_beat,
        from_bpm,
        to_bpm,
        start_secs: 0.0,
    }
}

/// 120 up to 180 over the first eight beats, 180 down to 90 over the next eight, 90 after.
pub(super) fn ramp_map() -> TempoMap {
    TempoMap::new(
        120.0,
        vec![
            segment(0.0, 8.0, 120.0, 180.0),
            segment(8.0, 16.0, 180.0, 90.0),
        ],
    )
}

/// Installs `map` for the harness' next block; its generation is the next one.
pub(super) fn install(harness: &MixHarness, mut map: TempoMap) -> u64 {
    map.generation = harness.map_generation() + 1;
    let generation = map.generation;
    harness.tempo_map.publish(map);
    generation
}

/// The frame a beat is at under `map`: the rule every position follows.
pub(super) fn frame_of(map: &TempoMap, beat: f64) -> i64 {
    crate::time::frame_at_seconds(map.seconds_at(beat), SR)
}

fn note(pitch: u8, start_beat: f32, length_beats: f32) -> PlacedMidiNote {
    PlacedMidiNote {
        note: pitch,
        start_beat,
        length_beats,
        velocity: 100,
        release_velocity: 64,
        expressions: Default::default(),
        bypass: false,
    }
}

type Events = Arc<Mutex<Vec<(u8, bool, u32)>>>;

fn tracked_track(id: u64, notes: Vec<PlacedMidiNote>) -> (Arc<TrackHandle>, Events) {
    let events = Arc::new(Mutex::new(Vec::new()));
    let track = TrackHandle::new(id);
    track.set_instrument(Some(Box::new(OffsetTrackingInstrument {
        events: events.clone(),
    })));
    track.set_midi_notes(notes);
    (track, events)
}

fn playing(tracks: Vec<Arc<TrackHandle>>) -> MixHarness {
    let harness = MixHarness::new(tracks);
    harness.song_end_beats.set(64.0f32);
    harness.playing.store(true, Ordering::Relaxed);
    harness
}

/// Renders `blocks` blocks and returns every event as (song frame it was delivered at, pitch,
/// is on), where the song frame is `first_frame` plus the frames rendered, wraps not allowed.
fn heard(
    harness: &MixHarness,
    events: &Events,
    first_frame: u64,
    blocks: usize,
) -> Vec<(u64, u8, bool)> {
    let mut out = Vec::new();
    for b in 0..blocks {
        harness.render_frames(BLOCK);
        for (pitch, on, offset) in events.lock_ignore_poison().drain(..) {
            out.push((
                first_frame + (b * BLOCK) as u64 + u64::from(offset),
                pitch,
                on,
            ));
        }
    }
    out
}

#[test]
fn notes_land_on_the_frames_the_map_gives_them() {
    let map = ramp_map();
    let beats = [
        0.0f32, 0.5, 1.25, 3.0, 7.75, 8.0, 8.125, 12.5, 15.75, 17.0, 20.0,
    ];
    let notes = beats.iter().map(|&b| note(60, b, 0.0625)).collect();
    let (track, events) = tracked_track(1, notes);
    let harness = playing(vec![track]);
    install(&harness, map.clone());
    let end = frame_of(&map, 21.0) as usize / BLOCK + 2;
    let got = heard(&harness, &events, 0, end);
    let ons: Vec<u64> = got.iter().filter(|e| e.2).map(|e| e.0).collect();
    let want: Vec<u64> = beats
        .iter()
        .map(|&b| frame_of(&map, b as f64) as u64)
        .collect();
    assert_eq!(ons, want, "every note-on at its beat's frame");
    let offs: Vec<u64> = got.iter().filter(|e| !e.2).map(|e| e.0).collect();
    let want: Vec<u64> = beats
        .iter()
        .map(|&b| frame_of(&map, b as f64 + 0.0625) as u64)
        .collect();
    assert_eq!(offs, want, "and every note-off at its end's frame");
}

#[test]
fn notes_under_a_tempo_clip_and_an_adjustment_land_on_the_frames_of_the_rows_compiled_map() {
    use crate::automation::tempo::{compile, percent_of_bpm, percent_of_factor, PlacedTempoRow};
    use crate::automation::{AutomationPoint, PlacedAutomationClip};
    let line = |from: f32, to: f32, length: f32| -> Vec<AutomationPoint> {
        [(0.0, from), (length, to)]
            .iter()
            .enumerate()
            .map(|(i, &(time_beats, value))| AutomationPoint {
                id: i as u64 + 1,
                time_beats,
                value,
                tension: 0.0,
            })
            .collect()
    };
    let (slow, fast) = (percent_of_bpm(90.0), percent_of_bpm(200.0));
    let half = percent_of_factor(0.5);
    let row = PlacedTempoRow::new(
        vec![PlacedAutomationClip::placed(
            4.0,
            0.0,
            8.0,
            line(slow, fast, 8.0).into(),
        )],
        vec![PlacedAutomationClip::placed(
            14.0,
            0.0,
            4.0,
            line(half, half, 4.0).into(),
        )],
    );
    let map = compile(&row, 120.0, None).map;
    assert!(!map.is_flat());
    let beats = [
        0.0f32, 3.75, 4.0, 6.5, 11.875, 12.0, 14.0, 15.5, 17.9, 18.0, 22.0,
    ];
    let (track, events) = tracked_track(1, beats.iter().map(|&b| note(60, b, 0.0625)).collect());
    let harness = playing(vec![track]);
    install(&harness, map.clone());
    let end = frame_of(&map, 23.0) as usize / BLOCK + 2;
    let ons: Vec<u64> = heard(&harness, &events, 0, end)
        .iter()
        .filter(|e| e.2)
        .map(|e| e.0)
        .collect();
    let want: Vec<u64> = beats
        .iter()
        .map(|&b| frame_of(&map, f64::from(b)) as u64)
        .collect();
    assert_eq!(
        ons, want,
        "every note-on at its beat's frame under the compiled row"
    );
}

/// Holds a level while a note is down, switching at each event's own frame.
struct HeldTone {
    events: Vec<(u32, bool)>,
    held: bool,
}

impl Instrument for HeldTone {
    fn note_on(&mut self, _note: u8, _velocity: u8) {
        self.held = true;
    }
    fn note_off(&mut self, _note: u8) {
        self.held = false;
    }
    fn note_on_at(&mut self, _n: u8, _v: u8, _c: u8, offset: u32, _live: bool) {
        self.events.push((offset, true));
    }
    fn note_off_at(&mut self, _n: u8, _v: u8, _c: u8, offset: u32, _live: bool) {
        self.events.push((offset, false));
    }
    fn render(
        &mut self,
        output: &mut [f32],
        out_channels: usize,
        _sample_rate: u32,
        gain_l: f32,
        gain_r: f32,
        _transport: &TransportInfo,
    ) {
        let mut events = std::mem::take(&mut self.events);
        events.sort_by_key(|e| e.0);
        let mut next = 0;
        for (f, frame) in output.chunks_mut(out_channels).enumerate() {
            while next < events.len() && events[next].0 as usize <= f {
                self.held = events[next].1;
                next += 1;
            }
            if self.held {
                frame[0] += 0.25 * gain_l;
                frame[1] += 0.25 * gain_r;
            }
        }
        events.clear();
        self.events = events;
    }
    fn reset(&mut self) {
        self.held = false;
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

fn tone_tracks() -> Vec<Arc<TrackHandle>> {
    (0..4u64)
        .map(|i| {
            let track = TrackHandle::new(i + 1);
            track.set_instrument(Some(Box::new(HeldTone {
                events: Vec::new(),
                held: false,
            })));
            let step = 0.375 + i as f32 * 0.125;
            track.set_midi_notes(
                (0..40)
                    .map(|k| note(60 + i as u8, k as f32 * step, step * 0.6))
                    .collect(),
            );
            track.set_input_gain(100.0);
            track.set_output_gain(100.0);
            track.set_routes_to_master(true);
            track
        })
        .collect()
}

#[test]
fn a_ramp_map_renders_the_same_on_the_workers_as_on_one_thread() {
    let render = |parallel: bool| {
        let harness = playing(tone_tracks());
        if parallel {
            harness.enable_graph_for_test(Arc::new(ThreadPool::with_workers(2)), 2, Some(2));
        }
        install(&harness, ramp_map());
        let mut digest = Vec::new();
        for _ in 0..400 {
            digest.extend(harness.render_frames(BLOCK).iter().map(|s| s.to_bits()));
        }
        assert_eq!(counter(&harness, "graph_buffer_miss"), 0);
        assert_eq!(counter(&harness, "panicked_blocks"), 0);
        (digest, counter(&harness, "graph_serial_blocks"))
    };
    let (serial, _) = render(false);
    let (parallel, serial_blocks) = render(true);
    assert_eq!(serial_blocks, 0, "the graph really ran");
    assert!(
        serial.iter().any(|&b| f32::from_bits(b) != 0.0),
        "something sounded"
    );
    assert!(
        serial == parallel,
        "the workers give the serial mix, bit for bit"
    );
}

#[test]
fn a_loop_wrap_on_a_ramp_map_continues_from_the_range_start_and_fires_its_edge_notes_right() {
    let map = ramp_map();
    // A note on the range start fires at the wrap; one on the range end never does.
    let (track, events) = tracked_track(1, vec![note(60, 4.0, 0.25), note(62, 6.0, 0.25)]);
    let harness = playing(vec![track]);
    harness.loop_range.store(4.0, 6.0);
    install(&harness, map.clone());
    let (start, end) = (frame_of(&map, 4.0) as u64, frame_of(&map, 6.0) as u64);
    harness.playhead_samples.store(end - 100, Ordering::Relaxed);
    let mut wraps = 0;
    for _ in 0..800 {
        let before = harness.playhead_samples.load(Ordering::Relaxed);
        harness.render_frames(BLOCK);
        let after = harness.playhead_samples.load(Ordering::Relaxed);
        let heard: Vec<_> = events.lock_ignore_poison().drain(..).collect();
        assert!(
            heard.iter().all(|e| e.0 != 62),
            "the range end's note stays out: {heard:?}"
        );
        if after < before {
            let w = end - before;
            assert_eq!(
                after,
                start + BLOCK as u64 - w,
                "song time continues from the range start"
            );
            assert!(
                heard.contains(&(60, true, w as u32)),
                "the start's note on the wrap: {heard:?}"
            );
            wraps += 1;
            if wraps == 2 {
                return;
            }
        }
    }
    panic!("the loop wrapped {wraps} times");
}

#[test]
fn an_install_while_playing_keeps_the_beat_and_a_seek_in_the_same_block_wins() {
    let map = ramp_map();
    let harness = playing(vec![]);
    harness.playhead_samples.store(224_880, Ordering::Relaxed);
    harness.render_frames(BLOCK);
    let kept = f64::from_bits(harness.playhead_beat_bits.load(Ordering::Relaxed));
    assert!(
        (kept - (224_880.0 + BLOCK as f64) / 24_000.0).abs() < 1e-9,
        "flat 120"
    );
    install(&harness, map.clone());
    harness.render_frames(BLOCK);
    let want = frame_of(&map, kept) as u64 + BLOCK as u64;
    assert_eq!(
        harness.playhead_samples.load(Ordering::Relaxed),
        want,
        "the beat, now at the ramp's frame"
    );
    let stored = f64::from_bits(harness.playhead_beat_bits.load(Ordering::Relaxed));
    assert_eq!(
        stored,
        map.beat_at(want as f64 / SR),
        "the GUI's beat is the callback's"
    );

    // Another install with a seek in its block: the seek's beat, nothing remapped.
    install(&harness, TempoMap::flat(90.0));
    harness.post_seek(5.0);
    harness.render_frames(BLOCK);
    let at = crate::time::frame_at_beat(5.0, 90.0, SR) as u64 + BLOCK as u64;
    assert_eq!(harness.playhead_samples.load(Ordering::Relaxed), at);
}

#[test]
fn a_flat_map_over_a_flat_map_still_rescales_by_the_tempo_ratio() {
    let harness = playing(vec![]);
    harness.playhead_samples.store(100_000, Ordering::Relaxed);
    harness.render_frames(BLOCK);
    harness.publish_tempo(240.0);
    harness.render_frames(BLOCK);
    // 100 256 frames at 120, halved for 240, then the block.
    assert_eq!(
        harness.playhead_samples.load(Ordering::Relaxed),
        50_128 + BLOCK as u64
    );
}

#[test]
fn a_track_muted_across_installs_has_its_held_note_ended_where_the_last_map_says() {
    let (track, _events) = tracked_track(1, vec![note(60, 1.0, 10.0)]);
    let harness = playing(vec![track.clone()]);
    for _ in 0..200 {
        harness.render_frames(BLOCK);
    }
    assert_ne!(
        track.scheduled_note_off_sample(60),
        i64::MAX,
        "the note is held"
    );
    assert_eq!(
        track.scheduled_note_off_sample(60),
        frame_of(&TempoMap::flat(120.0), 11.0)
    );
    track.set_muted(true);
    let first = ramp_map();
    install(&harness, first);
    harness.render_frames(BLOCK);
    let mut last = TempoMap::new(100.0, vec![segment(0.0, 4.0, 100.0, 140.0)]);
    let generation = {
        // Two installs before the track runs again: it never saw the first map's ratio.
        install(&harness, last.clone())
    };
    last.generation = generation;
    harness.render_frames(BLOCK);
    assert_eq!(
        track.scheduled_note_off_sample(60),
        frame_of(&last, 11.0),
        "from the kept beat, under the map in force"
    );
    assert_eq!(
        track.map_generation_applied.load(Ordering::Relaxed),
        generation
    );
}

#[test]
fn a_clock_tick_on_a_block_edge_goes_out_once_in_the_block_that_starts_there() {
    let map = ramp_map();
    let song = crate::tempo_map::SongClock::new(&map, SR);
    let edge = song.frame_at_tick(48, 24) as u64;
    let mut generator = ClockGenerator::default();
    let mut block = |base: u64, frames: usize| -> Vec<u64> {
        let mut ticks = Vec::new();
        let b = ClockBlock {
            is_playing: true,
            seeked: false,
            base_sample: base,
            frame_count: frames,
            wrap_at: None,
            loop_start: 0,
            song,
        };
        generator.process(&b, &mut |offset, message| {
            if message == ClockMessage::Tick {
                ticks.push(base + u64::from(offset));
            }
        });
        ticks
    };
    let mut ticks = block(0, edge as usize);
    let next = block(edge, 6_000);
    assert_eq!(
        next[0], edge,
        "tick 48 is the first frame of the next block"
    );
    ticks.extend(next);
    let want: Vec<u64> = (0..)
        .map(|k| song.frame_at_tick(k, 24) as u64)
        .take_while(|&f| f < edge + 6_000)
        .collect();
    assert_eq!(ticks, want, "none lost or doubled, each at its own frame");
}

#[test]
fn a_delayed_transport_on_a_ramp_follows_the_map() {
    let map = ramp_map();
    let base = TransportInfo {
        playing: true,
        song_pos_beats: 6.0,
        playhead_samples: frame_of(&map, 6.0) as u64,
        loop_start_beats: 4.0,
        loop_end_beats: 6.0,
        ..Default::default()
    };
    let late = base.delayed(&map, 4_800, 48_000, u64::MAX);
    assert_eq!(late.song_pos_beats, map.beat_at(map.seconds_at(6.0) - 0.1));
    assert_eq!(late.tempo_bpm, map.bpm_at(late.song_pos_beats) as f32);
    assert_eq!(late.playhead_samples, base.playhead_samples - 4_800);
    // 1000 frames after a wrap to beat 4: the part older than the wrap is before beat 6.
    let wrapped = TransportInfo {
        song_pos_beats: map.beat_at(map.seconds_at(4.0) + 1_000.0 / SR),
        playhead_samples: frame_of(&map, 4.0) as u64 + 1_000,
        ..base
    };
    let carried = wrapped.delayed(&map, 4_800, 48_000, 1_000);
    assert_eq!(
        carried.song_pos_beats,
        map.beat_at(map.seconds_at(6.0) - 3_800.0 / SR)
    );
}

#[test]
fn a_map_install_mid_take_keeps_earlier_frames_where_they_were() {
    let map = ramp_map();
    let (track, _events) = tracked_track(1, Vec::new());
    let harness = playing(vec![track]);
    install(&harness, map.clone());
    for _ in 0..40 {
        harness.render_frames(BLOCK);
    }
    let before = harness.transport_stamps.read();
    let on_map = map.beat_at(before.latest_song_sample as f64 / SR);
    assert!(
        (before.latest_song_beat - on_map).abs() < 1e-9,
        "the stamp carries the map's beat"
    );

    // A slower map arrives while the take runs: the playhead keeps its beat, so the stamp of
    // the block before it stays where it was, and an arrival in that block is read from it.
    let later = TempoMap::flat(60.0);
    install(&harness, later.clone());
    harness.render_frames(BLOCK);
    let after = harness.transport_stamps.read();
    assert_eq!(after.prev_song_beat, before.latest_song_beat);
    assert!(after.prev_block_start_ns < after.latest_block_start_ns);
    let arrival = after.beat_at_ns(after.prev_block_start_ns, &later).unwrap();
    assert!(
        (arrival - before.latest_song_beat).abs() < 1e-9,
        "{arrival}"
    );
    let by_sample = later.beat_at(after.prev_song_sample as f64 / SR);
    assert!(
        (by_sample - before.latest_song_beat).abs() > 0.1,
        "reading the old sample through the new map would have moved the frame"
    );
}

/// Held notes whose ends the loop-wrap chase reads, 16 of them.
fn held_notes() -> Vec<PlacedMidiNote> {
    (0..16)
        .map(|k| note(40 + k as u8, k as f32 / 16.0 + 4.0, 3.3))
        .collect()
}

#[test]
fn a_notes_end_second_from_a_stale_or_foreign_cache_equals_a_fresh_computation() {
    let notes = SortedNotes::new(held_notes());
    let ramp = ramp_map();
    let mut republished = ramp.clone();
    republished.generation = 7;
    let other = TempoMap::new(100.0, vec![segment(0.0, 16.0, 60.0, 200.0)]);
    let flat = TempoMap::flat(133.0);
    // The same cache is read under one map after another, and once more under the first.
    for map in [&ramp, &ramp, &republished, &other, &flat, &ramp] {
        let song = SongClock::new(map, SR);
        for (idx, n) in notes.notes.iter().enumerate() {
            let end_beat = f64::from(n.start_beat) + f64::from(n.length_beats);
            let got = notes.end_secs_of(idx, end_beat, &song);
            assert_eq!(got.to_bits(), map.seconds_at(end_beat).to_bits());
        }
    }
}

#[test]
fn the_chase_on_a_ramp_allocates_nothing_once_the_cache_is_filled() {
    // An instrument that records nothing: a recording one allocates in the test's own sink.
    let track = TrackHandle::new(1);
    track.set_instrument(Some(Box::new(ConstantInstrument)));
    track.set_midi_notes(held_notes());
    let harness = playing(vec![track]);
    install(&harness, ramp_map());
    harness.loop_range.store(4.0, 6.0);
    let wrap_frame = frame_of(&ramp_map(), 6.0) as u64 - 100;
    harness
        .playhead_samples
        .store(wrap_frame, Ordering::Relaxed);
    let mut scratch = BlockScratch::new(BLOCK);
    harness.render_into(&mut scratch); // warm-up
    harness
        .playhead_samples
        .store(wrap_frame, Ordering::Relaxed);
    let before = alloc_counter::thread_alloc_count();
    harness.render_into(&mut scratch); // a wrap: chases the held notes
    let after = alloc_counter::thread_alloc_count();
    assert_eq!(before, after);
}
