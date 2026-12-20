//! `#[ignore]`d benchmark of the engine on a real set: 16 notes restruck in one block, and 16
//! held with the breath moving. Beside `piano_core`'s `bench_piano_engine` (same block size and
//! rate). `SLIMPHONIC_WIND_SETS=<folder holding trumpet/ and tenor_sax/>` (default
//! `~/.cache/slimphonic/winds-out`):
//! `cargo test --release bench_wind_engine -- --ignored --nocapture`
//! Note `powerprofilesctl get` with the numbers.

use crate::Engine;
use piano_core::SoundSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

const BLOCK: usize = 256;
const RATE: f64 = 48_000.0;
/// Blocks between two restrikes: shorter than the 80 ms fall, so faded notes are still sounding.
const CYCLE: usize = 12;

fn sets_dir() -> PathBuf {
    std::env::var_os("SLIMPHONIC_WIND_SETS").map_or_else(
        || {
            PathBuf::from(std::env::var_os("HOME").expect("HOME"))
                .join(".cache/slimphonic/winds-out")
        },
        PathBuf::from,
    )
}

fn row(name: &str, set: &Arc<SoundSet>, restruck: bool) {
    let mut e = Engine::new(set.clone(), RATE);
    let lowest = set.roots.iter().map(|r| r.midi).min().unwrap_or(0);
    let (mut l, mut r) = ([0.0f32; BLOCK], [0.0f32; BLOCK]);
    let mut times = Vec::new();
    for block in 0..CYCLE * 100 {
        let start = Instant::now();
        if restruck && block % CYCLE == 0 {
            (0..16).for_each(|k| e.note_on(lowest + 2 * k, 100.0, 0));
        } else if !restruck && block == 0 {
            (0..16).for_each(|k| e.note_on(lowest + 2 * k, 100.0, 0));
        }
        e.set_breath(0.5 + 0.5 * (block as f64 * 0.01).sin(), 0);
        e.render(&mut l, &mut r);
        if block >= CYCLE * 10 {
            times.push(start.elapsed().as_secs_f64() * 1e6);
        }
    }
    times.sort_by(f64::total_cmp);
    let period = BLOCK as f64 / RATE * 1e6;
    let median = times[times.len() / 2];
    println!(
        "[bench] {name:<28} median {median:>7.1} us  p90 {:>7.1}  worst {:>7.1}  {:>5.2} % of the period",
        times[times.len() * 9 / 10],
        times[times.len() - 1],
        median / period * 100.0
    );
}

#[test]
#[ignore = "benchmark on the real sets: run by hand, see the module docs"]
fn bench_wind_engine() {
    for name in ["trumpet", "tenor_sax"] {
        let set = Arc::new(SoundSet::load(&sets_dir().join(name)).expect("the real set loads"));
        row(&format!("{name} 16 restruck"), &set, true);
        row(&format!("{name} 16 held, breath moving"), &set, false);
    }
}
