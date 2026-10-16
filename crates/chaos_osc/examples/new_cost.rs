//! What starting a generator costs (µs, fastest of several rounds): what a
//! note-on pays per chaos oscillator, one at a time (`AnyChaos::new`) and as
//! a 32-generator chord (`reset_all`, Osc 1 and 2 of 16 voices).
//! `cargo run --release --example new_cost`.

use chaos_osc::{reset_all, AnyChaos, Kind};
use std::hint::black_box;
use std::time::Instant;

const FS: f64 = 48_000.0;
const ROUNDS: usize = 9;
const PER_ROUND: u64 = 192;
const CHORD: usize = 32;

fn main() {
    let cal = chaos_osc::prepare();
    println!("{:<14} {:>9} {:>11}", "", "one", "in a chord");
    for kind in Kind::ALL {
        let (mut one, mut chord) = (f64::MAX, f64::MAX);
        for round in 0..ROUNDS as u64 {
            let start = Instant::now();
            for seed in 0..PER_ROUND {
                black_box(AnyChaos::new(kind, FS, seed + round * PER_ROUND, cal));
            }
            one = one.min(start.elapsed().as_secs_f64() * 1e6 / PER_ROUND as f64);

            let mut oscs = [AnyChaos::unstarted(kind, FS, cal); CHORD];
            let start = Instant::now();
            for batch in 0..PER_ROUND / CHORD as u64 {
                let base = round * PER_ROUND + batch * CHORD as u64;
                reset_all(oscs.iter_mut().zip(base..));
                black_box(&oscs);
            }
            chord = chord.min(start.elapsed().as_secs_f64() * 1e6 / PER_ROUND as f64);
        }
        println!("{:<14} {one:>7.2} µs {chord:>8.2} µs", kind.name());
    }
}
