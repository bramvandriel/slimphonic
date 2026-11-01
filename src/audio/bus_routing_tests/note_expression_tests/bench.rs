//! Offline benchmark of the worst block MPE traffic can make: the densest
//! thinned curves on every note, a loop wrap inside the block, an effect
//! taking the track's MIDI.

use crate::audio::bus_routing_tests::sync_latency_tests::{chain_track, latency_slot, slot_of};
use crate::audio::bus_routing_tests::*;
use crate::effects::Effect;
use crate::midi_clip::ExpressionPoint;
use crate::note_log::TapEvent;

/// Takes the notes and does nothing with them.
struct NoteSink;

impl Effect for NoteSink {
    fn process(&mut self, _: &mut [f32], _: usize, _: u32) {}
    fn set_notes(&mut self, _: &[TapEvent]) {}
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// 16 notes in a 2-beat loop, each with three curves of 512 points (one per
/// ms at 120 BPM would be 500 per second: the thinned density, capped).
fn dense_notes(points: bool) -> Vec<crate::audio::CurvedNote> {
    (0..16)
        .map(|i| {
            let mut n = crate::audio::CurvedNote::plain(PlacedMidiNote {
                note: 48 + i as u8,
                start_beat: 0.0,
                length_beats: 1.9,
                velocity: 90,
                release_velocity: 64,
                expressions: Default::default(),
            });
            if points {
                for (slot, curve) in n.curves.iter_mut().enumerate() {
                    *curve = (0..512)
                        .map(|k| ExpressionPoint {
                            // 1 ms is 1/500 of a beat at 120 BPM.
                            offset_beats: k as f32 * 0.002,
                            value: ((k + slot) % 100) as f32 * 0.01,
                        })
                        .collect();
                }
            }
            n
        })
        .collect()
}

fn bench_rig(points: bool) -> (MixHarness, Arc<TrackHandle>) {
    let mut tracks: Vec<Arc<TrackHandle>> = (1..=8)
        .map(|id| chain_track(id, vec![latency_slot(0)]))
        .collect();
    let source = tracks[0].clone();
    source.set_instrument(Some(Box::new(ConstantInstrument)));
    source.set_note_listeners(1);
    source.set_curved_notes(dense_notes(points));
    let sink = slot_of(Box::new(NoteSink), 0, Vec::new());
    sink.set_midi_source(Some(1));
    tracks[1] = chain_track(2, vec![sink]);
    let harness = MixHarness::new(tracks);
    harness.song_end_beats.set(2.0f32);
    harness.playing.store(true, Ordering::Relaxed);
    (harness, source)
}

#[test]
#[ignore = "benchmark: run by hand with --release -- --ignored --nocapture --test-threads=1"]
fn bench_expression_block() {
    const BLOCKS: usize = 4000;
    let mut results: Vec<(bool, Vec<f64>, u64)> = Vec::new();
    let rigs = [bench_rig(false), bench_rig(true)];
    let mut scratch = BlockScratch::new(256);
    let mut times: [Vec<Vec<f64>>; 2] = [Vec::new(), Vec::new()];
    for run in 0..6 {
        for (which, (harness, _)) in rigs.iter().enumerate() {
            let mut block_us = Vec::with_capacity(BLOCKS);
            // Start 100 blocks before the loop end so every pass wraps once
            // or more inside the measured blocks.
            harness
                .playhead_samples
                .store(2 * 24_000 - 256 * 100, Ordering::Relaxed);
            for _ in 0..BLOCKS {
                let t = std::time::Instant::now();
                harness.render_into(&mut scratch);
                block_us.push(t.elapsed().as_secs_f64() * 1e6);
            }
            if run > 0 {
                times[which].push(block_us);
            }
        }
    }
    for (which, (harness, _)) in rigs.iter().enumerate() {
        let dropped = harness
            .dropouts
            .snapshot()
            .iter()
            .find(|(n, _)| *n == "midi_events_dropped")
            .unwrap()
            .1;
        let mut all: Vec<f64> = times[which].iter().flatten().copied().collect();
        all.sort_by(|a, b| a.total_cmp(b));
        results.push((which == 1, all, dropped));
    }
    // Spawning `powerprofilesctl` is reserved to web_catalog::tools: the
    // caller names the profile (`SLIMPHONIC_BENCH_PROFILE=$(powerprofilesctl get)`).
    let profile = std::env::var("SLIMPHONIC_BENCH_PROFILE").unwrap_or_default();
    for (points, all, dropped) in &results {
        let p99 = all[all.len() * 99 / 100];
        println!(
            "[bench] expression block, points {}: max {:.1} µs, p99 {:.1} µs, median {:.1} µs \
             over {} blocks (5 interleaved runs); midi_events_dropped {dropped}; power profile {profile}",
            if *points { "on" } else { "off" },
            all.last().unwrap(),
            p99,
            all[all.len() / 2],
            all.len(),
        );
    }
}
