//! What starting a generator costs (µs, fastest of several rounds): what a
//! note-on pays per chaos oscillator (`AnyChaos::new`, a copy of a stored
//! start), at freedom 0 and 1, and what `prepare` costs once per process.
//! `cargo run --release --example new_cost`.

use chaos_osc::{AnyChaos, Kind};
use std::hint::black_box;
use std::time::Instant;

const FS: f64 = 48_000.0;
const ROUNDS: usize = 9;
const PER_ROUND: u64 = 192;

fn main() {
    let start = Instant::now();
    let cal = chaos_osc::prepare();
    println!("prepare: {:.1} ms", start.elapsed().as_secs_f64() * 1e3);
    println!("{:<14} {:>11} {:>11}", "", "freedom 0", "freedom 1");
    for kind in Kind::ALL {
        let mut best = [f64::MAX; 2];
        for round in 0..ROUNDS as u64 {
            for (best, freedom) in best.iter_mut().zip([0.0, 1.0]) {
                let start = Instant::now();
                for seed in 0..PER_ROUND {
                    black_box(AnyChaos::new(
                        kind,
                        FS,
                        freedom,
                        seed + round * PER_ROUND,
                        cal,
                    ));
                }
                *best = best.min(start.elapsed().as_secs_f64() * 1e6 / PER_ROUND as f64);
            }
        }
        println!(
            "{:<14} {:>8.3} µs {:>8.3} µs",
            kind.name(),
            best[0],
            best[1]
        );
    }
}
