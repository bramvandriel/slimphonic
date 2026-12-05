//! Offline benchmarks of the mixer callback, run by hand (`--release -- --ignored --nocapture --test-threads=1`).

use super::*;
use crate::audio::bus_routing_tests::sync_latency_tests::{chain_track, latency_slot, slot_of};
use crate::effects::Effect;
use crate::midi_clip::ExpressionPoint;
use crate::note_log::TapEvent;

#[test]
#[ignore = "benchmark: run by hand with --release -- --ignored --nocapture --test-threads=1"]
fn bench_mix_callback() {
    bench_song("8 TriadicSynth tracks + 1 Reverb", |_| {});
}

/// `bench_mix_callback` with every track's MIDI effects chain set, empty (as a new track's
/// is): must match the plain case within noise.
#[test]
#[ignore = "benchmark: run by hand with --release -- --ignored --nocapture --test-threads=1"]
fn bench_mix_callback_empty_midi_chains() {
    bench_song(
        "8 TriadicSynth tracks + 1 Reverb, empty MIDI chains",
        |track| {
            track.midi_effects.edit(|slots| slots.clear());
        },
    );
}

/// `bench_mix_callback` with one transposing fake on every track's MIDI effects chain: the
/// stage's cost with a slot to run.
#[test]
#[ignore = "benchmark: run by hand with --release -- --ignored --nocapture --test-threads=1"]
fn bench_mix_callback_one_midi_slot_each() {
    bench_song(
        "8 TriadicSynth tracks + 1 Reverb, one MIDI slot each",
        |track| {
            let slot = super::midi_stage_tests::transposer(0);
            track.midi_effects.edit(|slots| slots.push(slot));
        },
    );
}

/// `bench_song_tracks` with `setup` run on each of its tracks, 256-frame blocks: prints the
/// median per block of 7 batches of 1000 on a `[bench] mix_callback, <label>` line.
fn bench_song(label: &str, setup: impl Fn(&TrackHandle)) {
    let tracks = bench_song_tracks(TrackHandle::new);
    for track in &tracks {
        setup(track);
    }
    let harness = MixHarness::new(tracks);
    harness.song_end_beats.set(8.0f32);
    harness.playing.store(true, Ordering::Relaxed);
    let mut scratch = BlockScratch::new(256);
    for _ in 0..200 {
        harness.render_into(&mut scratch);
    }
    const BATCH: usize = 1000;
    let mut per_block: Vec<f64> = (0..7)
        .map(|_| {
            let start = std::time::Instant::now();
            for _ in 0..BATCH {
                harness.render_into(&mut scratch);
            }
            start.elapsed().as_secs_f64() * 1e6 / BATCH as f64
        })
        .collect();
    per_block.sort_by(|a, b| a.total_cmp(b));
    println!(
        "[bench] mix_callback, {label}: {:.2} µs per 256-frame block \
             (median of 7 x {BATCH}); lost blocks: {:?}",
        per_block[3],
        harness.dropouts.snapshot()
    );
}

/// `bench_mix_callback_overhead`'s song: 32 trivial tracks, 24 of them via 8
/// buses, 8 volume-automated, looping.
fn overhead_harness() -> MixHarness {
    overhead_harness_over(overhead_tracks())
}

fn overhead_tracks() -> Vec<Arc<TrackHandle>> {
    let buses: Vec<Arc<TrackHandle>> = (100..108)
        .map(|id| {
            let bus = TrackHandle::new(id);
            bus.set_routes_to_master(true);
            bus
        })
        .collect();
    let mut tracks: Vec<Arc<TrackHandle>> = (0..32)
        .map(|id| {
            let track = TrackHandle::new(id);
            track.set_instrument(Some(Box::new(ConstantInstrument)));
            track.set_output_gain(10.0);
            if id < 24 {
                track.set_route_targets(vec![(buses[id as usize % 8].clone(), 100.0)]);
                track.set_routes_to_master(id % 3 == 0);
            } else {
                track.set_routes_to_master(true);
            }
            track
        })
        .collect();
    tracks.extend(buses);
    tracks
}

fn overhead_harness_over(tracks: Vec<Arc<TrackHandle>>) -> MixHarness {
    let harness = MixHarness::new(tracks);
    harness
        .automation_tracks
        .publish((0..8).map(|id| volume_automation(id, 50.0)).collect());
    harness.song_end_beats.set(8.0f32);
    harness.playing.store(true, Ordering::Relaxed);
    harness
}

/// Offline CPU benchmark of `mix_callback`'s own work, run by hand like
/// `bench_mix_callback`: 32 tracks with a trivial instrument (so the
/// mixer, not a plugin, dominates), 24 routed through 8 buses with a
/// fan-out to master, 8 of them volume-automated, playing a looping
/// song. Prints µs per 256-frame block, the median of several batches.
#[test]
#[ignore = "benchmark: run by hand with --release -- --ignored --nocapture --test-threads=1"]
fn bench_mix_callback_overhead() {
    let harness = overhead_harness();
    let mut scratch = BlockScratch::new(256);
    for _ in 0..500 {
        harness.render_into(&mut scratch);
    }
    const BATCH: usize = 500;
    let mut per_block: Vec<f64> = (0..7)
        .map(|_| {
            let start = std::time::Instant::now();
            for _ in 0..BATCH {
                harness.render_into(&mut scratch);
            }
            start.elapsed().as_secs_f64() * 1e6 / BATCH as f64
        })
        .collect();
    per_block.sort_by(|a, b| a.total_cmp(b));
    println!(
        "[bench] mix_callback overhead, 32 trivial tracks via 8 buses: {:.2} µs per 256-frame \
         block (median of 7 x {BATCH})",
        per_block[3]
    );
}

/// The p99 of a parked worker's wake-up at a 256-frame cadence, ns, from
/// `thread_pool::tests::bench_worker_wake_latency` (release, balanced power
/// profile, ordinary non-real-time threads, 2026-10-26).
const BENCH_WAKE_P99_NS: u64 = 349_801;

/// A bundled plugin's first entry, as `bench_song_tracks` loads them.
fn bundled_plugin(dir: &str, file: &str) -> crate::clap_host::ClapPluginInfo {
    let path = crate::plugin_library::bundled_clap(dir, file);
    crate::clap_host::plugins_in_file(&path)
        .unwrap_or_default()
        .into_iter()
        .next()
        .unwrap_or_else(|| panic!("{file} loads"))
}

/// A bundled effect in a slot, optionally keyed by `sidechain_source`.
fn bundled_effect_slot(
    dir: &str,
    file: &str,
    name: &str,
    sidechain_source: Option<u64>,
) -> Arc<crate::effects::EffectSlot> {
    let info = bundled_plugin(dir, file);
    let (effect, controls) =
        crate::clap_host::instantiate(&info, 48_000, 256).expect("the effect loads");
    let source = crate::plugin_source::PluginSource::Clap {
        path: info.path.clone(),
        plugin_id: info.plugin_id.clone(),
    };
    let slot = crate::effects::EffectSlot::new(name.into(), source, controls, effect, None);
    slot.set_live(crate::effects::SlotInput::Sidechain, sidechain_source);
    slot
}

/// Deterministic noise in -0.5..0.5 from `rng`.
fn bench_noise(rng: &mut graph_fixture::Rng, len: usize) -> Vec<f32> {
    (0..len)
        .map(|_| (rng.next() & 0xFFFF) as f32 / 65_536.0 - 0.5)
        .collect()
}

/// `bench_realistic_song`: 16 tracks, ids 1-16. Sources: 6 Triadic synths
/// (1-6), 4 Samplers (7-10), 3 Drum Kits (11-13). Buses: 14 Reverb, fed by
/// Triadic 1-4; 15 Compressor, keyed by Drum Kit 1 (id 11) and fed by
/// Triadic 5-6 and the Samplers; 16 parametric EQ, fed by the Drum Kits.
/// Every bus goes to Master; sources go only to their bus.
fn bench_realistic_tracks() -> Vec<Arc<TrackHandle>> {
    use crate::clap_host::{self, ClapInstrument};
    let mut rng = graph_fixture::Rng::new(2026);
    let synth = bundled_plugin("slimphonic_triadic_synth", "triadic_synth.clap");
    let sampler = bundled_plugin("slimphonic_sampler", "sampler.clap");
    let kit = bundled_plugin("slimphonic_drumkit", "drumkit.clap");
    let smoke: Vec<PlacedMidiNote> = crate::app_smoke::smoke_clip(1)
        .notes
        .iter()
        .map(|n| PlacedMidiNote {
            note: n.note,
            start_beat: n.start_beat,
            length_beats: n.length_beats,
            velocity: n.velocity,
            release_velocity: 64,
            expressions: Default::default(),
            bypass: false,
        })
        .collect();
    // The smoke clip, shifted by up to an octave down per track.
    let melody = |rng: &mut graph_fixture::Rng| -> Vec<PlacedMidiNote> {
        let shift = rng.below(13) as u8;
        smoke
            .iter()
            .map(|n| PlacedMidiNote {
                note: n.note.saturating_sub(shift),
                ..*n
            })
            .collect()
    };
    // Kick on 1 and 3, snare on 2 and 4, a hat on most sixteenths.
    let drums = |rng: &mut graph_fixture::Rng| -> Vec<PlacedMidiNote> {
        let mut notes = Vec::new();
        for step in 0..32u32 {
            let mut hit = |note: u8, velocity: u8| {
                notes.push(PlacedMidiNote {
                    note,
                    start_beat: step as f32 * 0.25,
                    length_beats: 0.1,
                    velocity,
                    release_velocity: 64,
                    expressions: Default::default(),
                    bypass: false,
                });
            };
            if step % 8 == 0 {
                hit(36, 110);
            } else if step % 8 == 4 {
                hit(37, 100);
            }
            if rng.chance(7, 8) {
                hit(38, 70 + rng.below(40) as u8);
            }
        }
        notes
    };
    let dir = std::env::temp_dir().join(format!("slim_bench_realistic_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut tracks: Vec<Arc<TrackHandle>> = Vec::new();
    for id in 1..=13u64 {
        let track = TrackHandle::new(id);
        track.set_output_gain(80.0);
        track.set_routes_to_master(false);
        let notes = match id {
            1..=6 => {
                let (instrument, _) =
                    clap_host::instantiate_instrument(&synth, 48_000, 256).expect("synth loads");
                track.set_instrument(Some(instrument));
                melody(&mut rng)
            }
            7..=10 => {
                let (mut instrument, controls) =
                    clap_host::instantiate_instrument(&sampler, 48_000, 256)
                        .expect("sampler loads");
                controls
                    .iter()
                    .find(|c| c.has_name("Envelope"))
                    .expect("an Envelope switch")
                    .value
                    .set(1.0);
                let frames = 48_000 * 10;
                let buffer = AudioBuffer {
                    samples: bench_noise(&mut rng, frames * 2),
                    frames,
                };
                let loaded = instrument
                    .as_any_mut()
                    .downcast_mut::<ClapInstrument>()
                    .and_then(|s| s.main_thread_mut())
                    .map(|main| main.load_sample(&buffer));
                assert_eq!(loaded, Some(true), "the sample loads");
                track.set_instrument(Some(instrument));
                melody(&mut rng)
            }
            _ => {
                let (mut instrument, _) =
                    clap_host::instantiate_instrument(&kit, 48_000, 256).expect("kit loads");
                let main = instrument
                    .as_any_mut()
                    .downcast_mut::<ClapInstrument>()
                    .and_then(|k| k.main_thread_mut())
                    .expect("the kit's main-thread half");
                // Kick, snare, hat: a decaying 70 Hz tone and two noise bursts.
                let burst = bench_noise(&mut rng, 24_000);
                let pads: [Vec<f32>; 3] = [
                    (0..24_000)
                        .map(|i| {
                            let t = i as f32 / 48_000.0;
                            (std::f32::consts::TAU * 70.0 * t).sin() * (-t / 0.15).exp()
                        })
                        .collect(),
                    burst
                        .iter()
                        .enumerate()
                        .map(|(i, s)| s * (-(i as f32) / 6_000.0).exp())
                        .collect(),
                    burst[..4_800]
                        .iter()
                        .enumerate()
                        .map(|(i, s)| s * 0.5 * (-(i as f32) / 900.0).exp())
                        .collect(),
                ];
                for (pad, mono) in pads.iter().enumerate() {
                    let wav = dir.join(format!("kit{id}_pad{pad}.wav"));
                    let stereo: Vec<f32> = mono.iter().flat_map(|&s| [s, s]).collect();
                    wav_writer::write_wav_f32(&wav, 2, 48_000, &stereo).unwrap();
                    assert!(
                        main.load_drum_pad(pad as u32, &wav.to_string_lossy()),
                        "pad {pad} loads"
                    );
                }
                track.set_instrument(Some(instrument));
                drums(&mut rng)
            }
        };
        track.set_midi_notes(notes);
        tracks.push(track);
    }
    let _ = std::fs::remove_dir_all(&dir);
    let reverb = TrackHandle::new(14);
    reverb.effects.edit(|chain| {
        chain.push(bundled_effect_slot(
            "slimphonic_reverb",
            "reverb.clap",
            "Reverb",
            None,
        ))
    });
    let compressor = TrackHandle::new(15);
    compressor.effects.edit(|chain| {
        chain.push(bundled_effect_slot(
            "slimphonic_compressor",
            "compressor.clap",
            "Compressor",
            Some(11),
        ))
    });
    let eq = TrackHandle::new(16);
    eq.effects.edit(|chain| {
        chain.push(bundled_effect_slot(
            "slimphonic_parametric_eq",
            "parametric_eq.clap",
            "EQ",
            None,
        ))
    });
    for (track, bus) in tracks.iter().zip((0..13).map(|i| match i {
        0..=3 => &reverb,
        4..=9 => &compressor,
        _ => &eq,
    })) {
        track.set_route_targets(vec![(bus.clone(), 100.0)]);
    }
    for bus in [&reverb, &compressor, &eq] {
        bus.set_routes_to_master(true);
        bus.set_output_gain(80.0);
    }
    tracks.extend([reverb, compressor, eq]);
    tracks
}

/// `bench_realistic_song`'s harness, playing a looping 8 beats.
fn bench_realistic_song() -> MixHarness {
    let harness = MixHarness::new(bench_realistic_tracks());
    harness.song_end_beats.set(8.0f32);
    harness.playing.store(true, Ordering::Relaxed);
    harness
}

fn median_ns(values: &mut [u64]) -> u64 {
    values.sort_unstable();
    values[values.len() / 2]
}

/// Measures `harness`' 256-frame blocks phase by phase and prints what a
/// parallel track graph could win, by list scheduling over the medians.
fn report_phases(name: &str, harness: &MixHarness) {
    use graph_model::*;
    const FRAMES: usize = 256;
    const BLOCKS: usize = 1500;
    let n = harness.tracks.with_published(|graph| graph.tracks.len());
    harness.scratch.lock_ignore_poison().phases = Some(PhaseTimes {
        tracks: vec![0; n],
        ..Default::default()
    });
    for _ in 0..200 {
        harness.render_frames(FRAMES);
    }
    let mut serial_parts: [Vec<u64>; 5] = Default::default();
    let mut per_track: Vec<Vec<u64>> = vec![Vec::new(); n];
    for _ in 0..BLOCKS {
        harness.render_frames(FRAMES);
        let scratch = harness.scratch.lock_ignore_poison();
        let times = scratch.phases.as_ref().expect("timing is on");
        for (part, v) in serial_parts.iter_mut().zip([
            times.begin_block,
            times.plan_routing,
            times.track_automation,
            times.clip_automation,
            times.render_master,
        ]) {
            part.push(v);
        }
        for (samples, &v) in per_track.iter_mut().zip(&times.tracks) {
            samples.push(v);
        }
    }
    let serial: Vec<u64> = serial_parts.iter_mut().map(|v| median_ns(v)).collect();
    let costs: Vec<u64> = per_track.iter_mut().map(|v| median_ns(v)).collect();
    let (edges, ready_at_start) = {
        let scratch = harness.scratch.lock_ignore_poison();
        let routing = &scratch.routing;
        let edges = forward_edges(&routing.order, &routing.combined_edges[..n]);
        let mut has_pred = vec![false; n];
        edges.iter().flatten().for_each(|&t| has_pred[t] = true);
        (edges, has_pred.iter().filter(|p| !**p).count())
    };
    let serial_ns: u64 = serial.iter().sum();
    let tracks_ns: u64 = costs.iter().sum();
    let total_ns = serial_ns + tracks_ns;
    let wake = BENCH_WAKE_P99_NS;
    println!(
        "[bench] phases, {name}: {n} tracks, {FRAMES} frames (median of {BLOCKS} blocks), \
         wake p99 {wake} ns"
    );
    println!(
        "[bench]   serial parts ns: begin_block {}, plan_routing {}, track automation {}, \
         clip automation {}, render_master {} = {serial_ns}",
        serial[0], serial[1], serial[2], serial[3], serial[4]
    );
    println!("[bench]   track ns, in track order: {costs:?} = {tracks_ns}");
    println!(
        "[bench]   serial total {total_ns} ns; critical path {} ns (serial parts + longest \
         chain of tracks); {ready_at_start} tracks ready at block start",
        serial_ns + critical_path_ns(&costs, &edges)
    );
    for workers in [2usize, 4, 6] {
        let modelled = modelled_makespan(&costs, serial_ns, &edges, workers, wake);
        println!(
            "[bench]   {workers} workers: modelled {modelled} ns, speedup {:.2}x",
            total_ns as f64 / modelled as f64
        );
    }
    let budget_ns = (FRAMES as u64 * 1_000_000_000) / 48_000;
    println!(
        "[bench]   decision 16 picks k = {} of 6 (budget {budget_ns} ns, tracks {tracks_ns} ns)",
        parallel::workers_wanted(
            tracks_ns,
            critical_path_ns(&costs, &edges),
            budget_ns,
            wake,
            ready_at_start,
            6
        )
    );
}

/// Off against the graph on, block by block in one process (the machine's
/// clocks swing between runs): the median and p99 wall time of a
/// `frames`-frame block for each mode, and what the formula chose. The
/// graph's pool is private with six simulated real-time workers; the
/// callback thread here is an ordinary thread.
fn report_graph_ab(name: &str, harness: &MixHarness) {
    const BLOCKS: usize = 480;
    harness.scratch.lock_ignore_poison().phases = None;
    let pool = Arc::new(crate::thread_pool::ThreadPool::with_workers(6));
    let _ = harness.graph_hooks.pool.set(pool);
    harness.graph_hooks.set_allow_render(true);
    // (label, cap, forced worker count)
    let modes: [(&str, u32, Option<usize>); 5] = [
        ("off", 0, None),
        ("k=2", 6, Some(2)),
        ("k=4", 6, Some(4)),
        ("k=6", 6, Some(6)),
        ("formula", 6, None),
    ];
    for frames in [64usize, 256] {
        let mut times: Vec<Vec<u64>> = vec![Vec::new(); modes.len()];
        let mut formula_k = 0;
        let mut output = vec![0.0f32; frames * 2];
        let period = std::time::Duration::from_nanos(frames as u64 * 1_000_000_000 / 48_000);
        // Ten blocks per mode in a row, the first two thrown away: the block
        // after a switch pays for the instruments' state moving between cores,
        // which steady playback never does.
        for round in 0..(BLOCKS / 8 + 10) {
            for (m, (_, cap, force)) in modes.iter().enumerate() {
                harness.graph_cap.store(*cap, Ordering::Relaxed);
                harness.graph_hooks.force_k(*force);
                for block in 0..10 {
                    output.fill(0.0);
                    let start = std::time::Instant::now();
                    crate::lock::as_audio_thread(|| {
                        mix_callback(
                            &mut output,
                            2,
                            48_000,
                            &harness.shared,
                            &mut harness.scratch.lock_ignore_poison(),
                            &mut HardwareBlock::none(),
                        )
                    });
                    let took = start.elapsed();
                    if round >= 10 && block >= 2 {
                        times[m].push(took.as_nanos() as u64);
                    }
                    // A callback comes once per period: the workers really
                    // park in between, so the next wake is a real one.
                    std::thread::sleep(period);
                }
            }
            formula_k = harness.scratch.lock_ignore_poison().graph.workers_now();
        }
        let off_median = median_ns(&mut times[0].clone());
        println!(
            "[bench] graph on/off, {name}, {frames} frames (budget {} ns):",
            { frames as u64 * 1_000_000_000 / 48_000 }
        );
        for ((label, _, _), samples) in modes.iter().zip(&mut times) {
            samples.sort_unstable();
            let median = samples[samples.len() / 2];
            let p99 = samples[samples.len() * 99 / 100];
            println!(
                "[bench]   {label:8} median {median:>9} ns, p99 {p99:>9} ns, \
                 {:.2}x vs off",
                off_median as f64 / median as f64
            );
        }
        println!("[bench]   the formula's last k: {formula_k}");
    }
    harness.graph_cap.store(0, Ordering::Relaxed);
}

/// Where the time of a 256-frame block goes, phase by phase and track by
/// track, and what a parallel track graph could win (a list-scheduling
/// model, `graph_model`), on three songs: `bench_song_tracks`' eight
/// synths, `bench_mix_callback_overhead`'s 32+8 trivial tracks and
/// `bench_realistic_song`'s 16 tracks with three buses:
/// `cargo test --release bench_mix_callback_phases -- --ignored --nocapture --test-threads=1`.
#[test]
#[ignore = "benchmark: run by hand with --release -- --ignored --nocapture --test-threads=1"]
fn bench_mix_callback_phases() {
    let synths = MixHarness::new(bench_song_tracks(TrackHandle::new));
    synths.song_end_beats.set(8.0f32);
    synths.playing.store(true, Ordering::Relaxed);
    report_phases("8 Triadic synths + 1 Reverb", &synths);
    report_graph_ab("8 Triadic synths + 1 Reverb", &synths);
    let trivial = overhead_harness();
    report_phases("32 trivial tracks via 8 buses", &trivial);
    report_graph_ab("32 trivial tracks via 8 buses", &trivial);
    let realistic = bench_realistic_song();
    report_phases("realistic song (16 tracks, 3 buses)", &realistic);
    report_graph_ab("realistic song (16 tracks, 3 buses)", &realistic);
}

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
                bypass: false,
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
    sink.set_live(crate::effects::SlotInput::Midi, Some(1));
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
            .find(|(n, _)| n.name == "midi_events_dropped")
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
