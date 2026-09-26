//! Offline CPU benchmark of the host's own CLAP audio path, run by hand:
//! `cargo test --release bench_clap_host -- --ignored --nocapture --test-threads=1`.
//!
//! Times each bundled effect through a one-slot `EffectChain` and the
//! TriadicSynth through `Instrument::render`, 256-frame blocks at 48 kHz,
//! with every parameter still and with every parameter moving each block
//! (the host's param-sync path at its busiest), plus the Sampler playing a
//! rising arpeggio over a long sample. Prints µs per block, the median of
//! several batches, so old and new builds can be compared.

use super::*;
use crate::effects::{EffectChain, EffectSlot, EffectSource};
use crate::instrument::TransportInfo;
use std::time::Instant;

const FRAMES: usize = 256;
const WARMUP_BLOCKS: usize = 200;
const BATCH_BLOCKS: usize = 1000;
const BATCHES: usize = 7;

fn bundled(dir: &str, file: &str) -> ClapPluginInfo {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("plugins")
        .join(dir)
        .join(file);
    plugins_in_file(&path)
        .into_iter()
        .next()
        .unwrap_or_else(|| panic!("{file} loads"))
}

fn transport() -> TransportInfo {
    TransportInfo {
        tempo_bpm: 120.0,
        time_sig_num: 4,
        time_sig_den: 4,
        playing: true,
        song_pos_beats: 0.0,
    }
}

/// Moves every control a little, as automation on all of them would.
fn wiggle(controls: &[EffectControl], block: usize) {
    for (i, c) in controls.iter().enumerate() {
        let x = 0.5 + 0.4 * ((block as f32) * 0.05 + i as f32).sin();
        c.value.set(c.min + (c.max - c.min) * x);
    }
}

/// Median µs per block of `render_one` over `BATCHES` batches.
fn time_blocks(mut render_one: impl FnMut(usize)) -> f64 {
    for b in 0..WARMUP_BLOCKS {
        render_one(b);
    }
    let mut per_block: Vec<f64> = (0..BATCHES)
        .map(|batch| {
            let start = Instant::now();
            for b in 0..BATCH_BLOCKS {
                render_one(WARMUP_BLOCKS + batch * BATCH_BLOCKS + b);
            }
            start.elapsed().as_secs_f64() * 1e6 / BATCH_BLOCKS as f64
        })
        .collect();
    per_block.sort_by(|a, b| a.total_cmp(b));
    per_block[BATCHES / 2]
}

fn bench_effect(dir: &str, file: &str, moving: bool) -> f64 {
    let info = bundled(dir, file);
    let (effect, controls) = instantiate(&info, 48_000, FRAMES, None).expect("effect loads");
    let source = EffectSource::Clap {
        path: info.path.clone(),
        plugin_id: info.plugin_id.clone(),
    };
    let slot = EffectSlot::new(info.name.clone(), source, controls, effect, None);
    let chain = EffectChain::new();
    chain.edit(|slots| slots.push(slot.clone()));
    let transport = transport();
    let mut buffer = vec![0.0f32; FRAMES * 2];
    let mut scratch = Vec::new();
    let mut seed = 1u32;
    time_blocks(|block| {
        for s in buffer.iter_mut() {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            *s = (seed >> 9) as f32 / (1u32 << 23) as f32 - 0.5;
        }
        if moving {
            wiggle(&slot.controls, block);
        }
        chain.process(
            &mut buffer,
            2,
            48_000,
            &transport,
            (block * FRAMES) as u64,
            &mut scratch,
            &mut |_, _| false,
        );
    })
}

fn bench_synth(moving: bool) -> f64 {
    let info = bundled("slimphonic_triadic_synth", "triadic_synth.clap");
    let (mut synth, controls) =
        instantiate_instrument(&info, 48_000, FRAMES, None).expect("synth loads");
    let transport = transport();
    let mut buffer = vec![0.0f32; FRAMES * 2];
    time_blocks(|block| {
        // A four-note chord retriggered every 64 blocks (~0.34 s).
        if block % 64 == 0 {
            for n in [48, 55, 60, 64] {
                synth.note_off(n);
                synth.note_on_at(n, 100, 0);
            }
        }
        if moving {
            wiggle(&controls, block);
        }
        buffer.fill(0.0);
        synth.render(&mut buffer, 2, 48_000, 1.0, 1.0, &transport);
    })
}

/// The Sampler with a 10 s stereo sample and a rising arpeggio (a new note
/// every 4 blocks, C4..C7, most above the root key), so the cubic path's
/// band-limit cutoff keeps changing. Returns the median µs per block and
/// the slowest single block: whole-sample work on the audio thread shows
/// up in the second, not the first.
fn bench_sampler() -> (f64, f64) {
    let info = bundled("slimphonic_sampler", "sampler.clap");
    let (mut sampler, controls) =
        instantiate_instrument(&info, 48_000, FRAMES, None).expect("sampler loads");
    // Envelope on, so a note-off releases its voice (50 ms): about one
    // voice at a time, and the timing shows the per-block overhead rather
    // than dozens of overlapping voices.
    controls
        .iter()
        .find(|c| c.name == "Envelope")
        .expect("an Envelope switch")
        .value
        .set(1.0);
    let frames = 48_000 * 10;
    let mut seed = 7u32;
    let samples: Vec<f32> = (0..frames * 2)
        .map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((seed >> 9) as f32 / (1u32 << 23) as f32 - 0.5) * 0.5
        })
        .collect();
    let buffer = crate::audio::AudioBuffer { samples, frames };
    let loaded = sampler
        .as_any_mut()
        .downcast_mut::<ClapInstrument>()
        .and_then(|s| s.main_thread_mut())
        .map(|main| main.load_sample(&buffer));
    assert_eq!(loaded, Some(true), "the sample loads");
    let transport = transport();
    let mut out = vec![0.0f32; FRAMES * 2];
    let mut worst = 0.0f64;
    let mut last_key = None;
    let median = time_blocks(|block| {
        let start = Instant::now();
        if block % 4 == 0 {
            if let Some(key) = last_key {
                sampler.note_off(key);
            }
            let key = 60 + ((block / 4) % 37) as u8;
            sampler.note_on_at(key, 100, 0);
            last_key = Some(key);
        }
        out.fill(0.0);
        sampler.render(&mut out, 2, 48_000, 1.0, 1.0, &transport);
        if block >= WARMUP_BLOCKS {
            worst = worst.max(start.elapsed().as_secs_f64() * 1e6);
        }
    });
    (median, worst)
}

#[test]
#[ignore = "benchmark: run by hand with --release -- --ignored --nocapture --test-threads=1"]
fn bench_clap_host() {
    let effects = [
        ("slimphonic_gate", "gate.clap"),
        ("slimphonic_compressor", "compressor.clap"),
        ("slimphonic_limiter", "limiter.clap"),
        ("slimphonic_parametric_eq", "parametric_eq.clap"),
        ("slimphonic_saturation", "saturation.clap"),
        ("slimphonic_delay", "delay.clap"),
        ("slimphonic_reverb", "reverb.clap"),
        ("slimphonic_wummsgeber", "wummsgeber.clap"),
        ("slimphonic_portable_gain", "portable_gain.clap"),
    ];
    println!("[bench] µs per {FRAMES}-frame block (median of {BATCHES} x {BATCH_BLOCKS})");
    println!("[bench] {:<16} {:>9} {:>9}", "plugin", "still", "moving");
    for (dir, file) in effects {
        let still = bench_effect(dir, file, false);
        let moving = bench_effect(dir, file, true);
        let name = file.trim_end_matches(".clap");
        println!("[bench] {name:<16} {still:>9.2} {moving:>9.2}");
    }
    let still = bench_synth(false);
    let moving = bench_synth(true);
    println!("[bench] {:<16} {still:>9.2} {moving:>9.2}", "triadic_synth");
    let (median, worst) = bench_sampler();
    println!(
        "[bench] {:<16} {median:>9.2} (worst block {worst:.0} µs), 10 s sample, rising arpeggio",
        "sampler"
    );
}
