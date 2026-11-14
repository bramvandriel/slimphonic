//! `bench_tempo_map`: the cost of the engine reading song time through the tempo map, run by
//! hand (`--release -- --ignored --nocapture --test-threads=1`) once per build; the printed
//! lines of an old and a new build are compared by the person alternating the two binaries.
//! 64 tracks, notes every 1/64 beat holding 128 notes at a time, 200 clips per track, two
//! latent slots per track (the second one asks for a delayed transport every block), a short
//! loop. Lines ending in `// NEW`, and the block between `NEW-BEGIN` and `NEW-END`, exist only in the
//! build that has the map (the old build's source is this file with those removed and the
//! `publish_tempo` calls turned back into the tempo atomic).

use super::clip_player_tests::{constant, input, schedule_at};
use super::sync_latency_tests::latency_slot;
use super::*;

const TRACKS: u64 = 64;
const BLOCK: usize = 256;
const SONG_BEATS: f32 = 8.0;
const BLOCKS_MEASURED: usize = 12_000;
const INSTALLS: usize = 30;

/// Counts its events and adds a constant, so the engine's own work dominates.
struct BenchTone {
    events: u64,
}

impl Instrument for BenchTone {
    fn note_on(&mut self, _note: u8, _velocity: u8) {
        self.events += 1;
    }
    fn note_off(&mut self, _note: u8) {
        self.events += 1;
    }
    fn note_on_at(&mut self, _n: u8, _v: u8, _c: u8, _offset: u32, _live: bool) {
        self.events += 1;
    }
    fn note_off_at(&mut self, _n: u8, _v: u8, _c: u8, _offset: u32, _live: bool) {
        self.events += 1;
    }
    fn render(
        &mut self,
        output: &mut [f32],
        _out_channels: usize,
        _sample_rate: u32,
        gain_l: f32,
        _gain_r: f32,
        _transport: &crate::instrument::TransportInfo,
    ) {
        output[0] += 1e-6 * gain_l * self.events as f32;
    }
    fn reset(&mut self) {}
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// Track `id`: 512 notes (one per 1/64 beat over the 8-beat song, each two beats long, so 128
/// are held at once), 200 short clips resolved at `tempo`, two latent effect slots.
fn bench_track(id: u64, tempo: f64, generation: u64) -> Arc<TrackHandle> {
    let track = TrackHandle::new(id);
    track.set_instrument(Some(Box::new(BenchTone { events: 0 })));
    track.set_midi_notes(
        (0..512)
            .map(|k| PlacedMidiNote {
                note: (k % 128) as u8,
                start_beat: k as f32 / 64.0,
                length_beats: 2.0,
                velocity: 100,
                release_velocity: 64,
                expressions: Default::default(),
                bypass: false,
            })
            .collect(),
    );
    let buffer = constant(2_048, 0.001);
    let clips: Vec<_> = (0..200)
        .map(|i| (input(i + 1, i as f64 * 0.04, 0.03, &buffer), buffer.clone()))
        .collect();
    let mut schedule = schedule_at(tempo, false, &clips);
    schedule.map_generation = generation; // NEW
    track.set_clip_schedule(schedule);
    track.effects.edit(|chain| {
        chain.extend(vec![latency_slot(16), latency_slot(32)]);
    });
    track.set_input_gain(100.0);
    track.set_output_gain(100.0);
    track.set_routes_to_master(true);
    track
}

/// The harness with the tempo `set_tempo` makes installed (`tempo` is the flat or start one),
/// and every track's schedule resolved by it.
fn bench_harness(tempo: f32, set_tempo: impl FnOnce(&MixHarness)) -> MixHarness {
    let harness = MixHarness::new(Vec::new());
    set_tempo(&harness);
    harness.render_frames(BLOCK); // NEW
    let generation = harness.map_generation(); // NEW
    let tracks = (1..=TRACKS)
        .map(|id| bench_track(id, f64::from(tempo), generation))
        .collect();
    harness.publish_tracks(tracks);
    harness.song_end_beats.set(SONG_BEATS);
    harness.loop_range.store(4.0, 6.0);
    harness
        .playhead_samples
        .store(4 * 24_000, Ordering::Relaxed);
    harness.playing.store(true, Ordering::Relaxed);
    harness
}

fn percentile(sorted: &[u64], p: f64) -> u64 {
    sorted[((sorted.len() as f64 * p) as usize).min(sorted.len() - 1)]
}

/// Renders `blocks` blocks on the harness' own scratch (the one that takes phase times),
/// timing each.
fn time_frames(harness: &MixHarness, blocks: usize) -> Vec<u64> {
    (0..blocks)
        .map(|_| {
            let start = std::time::Instant::now();
            harness.render_frames(BLOCK);
            start.elapsed().as_nanos() as u64
        })
        .collect()
}

/// Renders `blocks` blocks, timing each.
fn time_blocks(harness: &MixHarness, scratch: &mut BlockScratch, blocks: usize) -> Vec<u64> {
    (0..blocks)
        .map(|_| {
            let start = std::time::Instant::now();
            harness.render_into(scratch);
            start.elapsed().as_nanos() as u64
        })
        .collect()
}

fn report(name: &str, mut times: Vec<u64>) {
    times.sort_unstable();
    println!(
        "[bench] tempo_map {name}: p50 {} ns  p99 {} ns  p99.9 {} ns  max {} ns",
        percentile(&times, 0.5),
        percentile(&times, 0.99),
        percentile(&times, 0.999),
        times[times.len() - 1],
    );
}

fn steady(name: &str, harness: &MixHarness) {
    let mut scratch = BlockScratch::new(BLOCK);
    time_blocks(harness, &mut scratch, 1_000);
    report(name, time_blocks(harness, &mut scratch, BLOCKS_MEASURED));
    println!(
        "[bench] tempo_map {name}: lost blocks {:?}",
        harness
            .dropouts
            .snapshot()
            .iter()
            .filter(|(_, n)| *n > 0)
            .collect::<Vec<_>>()
    );
}

/// Installs a new tempo `INSTALLS` times with every track holding 128 notes: the install
/// block's wall time and its phases, then the blocks until the schedules are republished
/// (the clips resolved again every block).
fn installs(name: &str, harness: &MixHarness, publish: impl Fn(&MixHarness, usize)) {
    let n = harness.tracks.with_published(|graph| graph.tracks.len());
    harness.scratch.lock_ignore_poison().phases = Some(PhaseTimes {
        tracks: vec![0; n],
        ..Default::default()
    });
    time_frames(harness, 2_000);
    let (mut wall, mut begin, mut work, mut stale) = (vec![], vec![], vec![], vec![]);
    for i in 0..INSTALLS {
        publish(harness, i);
        wall.extend(time_frames(harness, 1));
        {
            let guard = harness.scratch.lock_ignore_poison();
            let phases = guard.phases.as_ref().expect("timing is on");
            begin.push(phases.begin_block);
            work.push(phases.track_work);
        }
        stale.extend(time_frames(harness, 20));
        // Back to schedules for the installed tempo, as the GUI republishes them.
        let tempo = harness.published_start_bpm() as f32;
        let generation = harness.map_generation(); // NEW
        harness.tracks.with_published(|graph| {
            for track in graph.tracks.iter() {
                let buffer = constant(2_048, 0.001);
                let clips: Vec<_> = (0..200)
                    .map(|c| (input(c + 1, c as f64 * 0.04, 0.03, &buffer), buffer.clone()))
                    .collect();
                let mut schedule = schedule_at(f64::from(tempo), false, &clips);
                schedule.map_generation = generation; // NEW
                track.set_clip_schedule(schedule);
            }
        });
        time_frames(harness, 20);
        harness.collect_retired();
    }
    let med = |v: &mut Vec<u64>| median_ns(v);
    println!(
        "[bench] tempo_map {name}: install block median {} ns (begin_block {} ns, tracks {} ns) \
         max {} ns; blocks on stale schedules median {} ns",
        med(&mut wall.clone()),
        med(&mut begin),
        med(&mut work),
        wall.iter().max().unwrap(),
        med(&mut stale),
    );
    harness.scratch.lock_ignore_poison().phases = None;
}

fn median_ns(values: &mut [u64]) -> u64 {
    values.sort_unstable();
    values[values.len() / 2]
}

// NEW-BEGIN
/// 1024 segments over 51.2 beats, the tempo wobbling between 100 and 160 BPM.
fn wobbling_map() -> crate::tempo_map::TempoMap {
    let bpm = |i: usize| 130.0 + 30.0 * (i as f64 * 0.1).sin();
    crate::tempo_map::TempoMap::new(
        bpm(0),
        (0..1024)
            .map(|i| crate::tempo_map::Segment {
                start_beat: i as f64 * 0.05,
                end_beat: (i + 1) as f64 * 0.05,
                from_bpm: bpm(i),
                to_bpm: bpm(i + 1),
                start_secs: 0.0,
            })
            .collect(),
    )
}

/// The ramp map: steady state, then installs flat to ramp and back.
fn ramp_section() {
    let ramp = bench_harness(130.0, |h| {
        super::tempo_map_tests::install(h, wobbling_map());
    });
    steady("ramp", &ramp);
    installs("ramp and flat", &ramp, |h, i| {
        if i % 2 == 0 {
            h.publish_tempo(130.0)
        } else {
            super::tempo_map_tests::install(h, wobbling_map());
        }
    });
    assert_eq!(counter(&ramp, "panicked_blocks"), 0);
}
// NEW-END

#[test]
#[ignore = "benchmark: run by hand with --release -- --ignored --nocapture --test-threads=1"]
fn bench_tempo_map() {
    let flat = bench_harness(130.0, |h| h.publish_tempo(130.0));
    steady("flat", &flat);
    installs("flat to flat", &flat, |h, i| {
        h.publish_tempo(130.0 + (i % 2) as f32 * 1.5)
    });
    assert_eq!(counter(&flat, "panicked_blocks"), 0);
    ramp_section(); // NEW
}
