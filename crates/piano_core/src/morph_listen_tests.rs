//! `#[ignore]`d: renders the velocity morph of a real set for the ear and measures the level
//! and centroid steps between adjacent velocities. Not part of CI.

use crate::test_support::{centroid, largest_step, level_db, render};
use crate::{Caps, Engine, SoundSet};
use std::path::PathBuf;
use std::sync::Arc;

const BLENDS: [(&str, f64); 3] = [("0", 0.0), ("0.3", 0.3), ("inf", f64::INFINITY)];
/// One note per velocity, this long apart and held this long.
const SPACING_SECS: f64 = 0.35;
const HELD_SECS: f64 = 0.3;

fn out_dir() -> PathBuf {
    let home = std::env::var_os("HOME").expect("HOME");
    let dir = PathBuf::from(home).join(".cache/slimphonic/live/piano-listen/E2b");
    std::fs::create_dir_all(&dir).expect("create the listening folder");
    dir
}

fn engine(set: &Arc<SoundSet>, rate: u32, blend: f64, tone: f64) -> Engine {
    let mut engine = Engine::new(set.clone(), Caps::default(), f64::from(rate));
    engine.set_blend_secs(blend);
    engine.set_tone(tone);
    engine
}

/// Velocities 1..=127 on `key`, one after the other, as 16-bit stereo.
fn write_sweep(set: &Arc<SoundSet>, name: &str, key: u8, blend: f64, tone: f64) {
    let rate = set.sample_rate;
    let mut engine = engine(set, rate, blend, tone);
    let frames = (127.0 * SPACING_SECS * f64::from(rate)) as usize + rate as usize;
    let (mut out, mut at) = (Vec::with_capacity(frames * 2), 0);
    while at < frames {
        let block = 512.min(frames - at);
        for v in 1..=127usize {
            let on = (((v - 1) as f64) * SPACING_SECS * f64::from(rate)) as usize;
            let off = on + (HELD_SECS * f64::from(rate)) as usize;
            if (at..at + block).contains(&on) {
                engine.note_on(key, v as f64, on - at);
            }
            if (at..at + block).contains(&off) {
                engine.note_off(key, 0.0, off - at);
            }
        }
        let (l, r) = render(&mut engine, block);
        out.extend(
            l.iter()
                .zip(&r)
                .flat_map(|(l, r)| [l, r])
                .map(|&s| (s * 32767.0).clamp(-32767.0, 32767.0) as i32),
        );
        at += block;
    }
    let path = out_dir().join(format!("{}-{name}.wav", set.name));
    wav_writer::write_wav_pcm(&path, 2, rate, 16, &out, &Default::default()).expect("write a WAV");
    println!("wrote {}", path.display());
}

/// The level (first 200 ms) and centroid (first 8192 frames, left) of every velocity on `key`.
fn measure(set: &Arc<SoundSet>, key: u8, blend: f64) -> (Vec<f64>, Vec<f64>) {
    let rate = set.sample_rate;
    let mut engine = engine(set, rate, blend, 0.0);
    let notes: Vec<(Vec<f32>, Vec<f32>)> = (1..=127)
        .map(|v| {
            engine.reset();
            engine.note_on(key, f64::from(v), 0);
            render(&mut engine, 9600)
        })
        .collect();
    let levels = notes
        .iter()
        .map(|(l, r)| level_db(&l.iter().chain(r).copied().collect::<Vec<_>>()))
        .collect();
    (
        levels,
        notes.iter().map(|(l, _)| centroid(l, rate)).collect(),
    )
}

/// `SLIMPHONIC_PIANO_SET=<set folder> cargo test --release listen_morph -- --ignored --nocapture`
#[test]
#[ignore]
fn listen_morph() {
    let Some(dir) = std::env::var_os("SLIMPHONIC_PIANO_SET") else {
        println!("SLIMPHONIC_PIANO_SET is not set: nothing to render");
        return;
    };
    let set = Arc::new(SoundSet::load(dir.as_ref()).expect("the real set loads"));
    println!(
        "{}: {} layers at velocity centres {:?}",
        set.name,
        set.layers.len(),
        set.layers
            .iter()
            .map(|l| l.velocity_centre)
            .collect::<Vec<_>>()
    );
    let tilts = crate::brightness::Tilts::measure(&set);
    let root_of = |key: u8| set.roots.iter().position(|r| r.midi.abs_diff(key) <= 1);
    for key in [60u8, 84] {
        if let Some(r) = root_of(key) {
            println!(
                "tilt between layers at root {}: {:?} dB",
                set.roots[r].midi,
                tilts.gaps(r)
            );
        }
    }
    for (label, key) in [("c2", 36u8), ("c4", 60), ("c6", 84)] {
        for (blend_name, blend) in BLENDS {
            write_sweep(&set, &format!("{label}-blend{blend_name}"), key, blend, 0.0);
        }
    }
    for (name, tone) in [("tone-minus", -1.0), ("tone-plus", 1.0)] {
        write_sweep(&set, &format!("c4-blend0.3-{name}"), 60, 0.3, tone);
    }
    println!("C4, adjacent velocities, first 200 ms (level) and first 8192 frames (centroid):");
    for (blend_name, blend) in BLENDS {
        let (levels, centroids) = measure(&set, 60, blend);
        let (level_step, level_at) = largest_step(&levels, false);
        let (centroid_step, centroid_at) = largest_step(&centroids, true);
        let steps = |values: &[f64], relative: bool| -> Vec<(usize, f64)> {
            let mut all: Vec<(usize, f64)> = values
                .windows(2)
                .enumerate()
                .map(|(i, w)| {
                    (
                        i + 1,
                        if relative {
                            (w[1] / w[0] - 1.0) * 100.0
                        } else {
                            w[1] - w[0]
                        },
                    )
                })
                .collect();
            all.sort_by(|a, b| b.1.abs().total_cmp(&a.1.abs()));
            all.truncate(3);
            all
        };
        println!(
            "  blend {blend_name}: largest level step {level_step:+.3} dB at v{level_at}->v{}, largest centroid step {:.2} % at v{centroid_at}->v{}; \
             top level steps {:?}; top centroid steps (%) {:?}; centroid v1 {:.0} Hz, v127 {:.0} Hz, monotonic rises {} of 126",
            level_at + 1,
            centroid_step * 100.0,
            centroid_at + 1,
            steps(&levels, false),
            steps(&centroids, true),
            centroids[0],
            centroids[126],
            centroids.windows(2).filter(|w| w[1] >= w[0]).count()
        );
    }
}
