//! R3: the bank's cost, `cargo test --release bench_ -- --ignored --nocapture --test-threads=1`.
//! Note `powerprofilesctl get` beside the numbers; this laptop's clocks swing with the profile.

use super::*;
use std::time::Instant;

/// Luthier's background resonator, `physmod_core` `cost.rs`: 1.33-1.39 ns per sample
/// (power-saver, Wide, Eco). Cited, not measured here: the crate does not depend on it.
const LUTHIER_NS: (f64, f64) = (1.33, 1.39);
const FRAMES: usize = 256;

/// A bank with `free` pair strings (key 12 up) free and the rest damped, so that many strings
/// ring; returns it with the number of resonators they hold.
fn bank_with(free: usize) -> (Bank, usize) {
    let mut b = Bank::new(48_000.0, &equal_temperament(440.0));
    let mut resonators = 0;
    for key in 0..KEYS {
        let on = if free == KEYS {
            true
        } else {
            key >= 12 && key < 12 + free
        };
        b.set_damped(key, if on { 0.0 } else { 1.0 });
        resonators += if on {
            if key >= 12 {
                3
            } else {
                2
            }
        } else {
            0
        };
    }
    (b, resonators)
}

/// Microseconds per block, the best of `blocks` timed after a warm-up.
fn time_blocks(b: &mut Bank, input: &[f32], blocks: usize) -> f64 {
    let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
    for _ in 0..200 {
        b.process(input, &mut l, &mut r);
    }
    let start = Instant::now();
    for _ in 0..blocks {
        b.process(input, &mut l, &mut r);
    }
    std::hint::black_box((&l, &r));
    start.elapsed().as_secs_f64() * 1e6 / blocks as f64
}

#[test]
#[ignore]
fn bench_string_bank() {
    // A constant loud input keeps every free string ringing for the whole run.
    let mut rng = xorshift::XorShift64Star::new(1);
    let input: Vec<f32> = (0..FRAMES)
        .map(|_| 0.5 * rng.next_bipolar() as f32)
        .collect();
    let (mut full, n_full) = bank_with(KEYS);
    let (mut some, n_some) = bank_with(10);
    let (mut none, _) = bank_with(0);
    assert_eq!((n_full, n_some), (252, 30));
    let mut best = [f64::MAX; 3];
    for round in 0..7 {
        let t = [
            time_blocks(&mut full, &input, 2000),
            time_blocks(&mut some, &input, 20000),
            time_blocks(&mut none, &input, 20000),
        ];
        println!(
            "round {round}: {:.2} / {:.2} / {:.2} us per {FRAMES}-frame block",
            t[0], t[1], t[2]
        );
        for i in 0..3 {
            best[i] = best[i].min(t[i]);
        }
    }
    assert!(full_awake(&full) && !full_awake(&none));
    let ns = |us: f64, resonators: usize| us * 1000.0 / (FRAMES * resonators) as f64;
    println!("active resonators   us/block   ns per resonator-sample");
    println!(
        "252 (88 strings)    {:8.2}   {:.3}",
        best[0],
        ns(best[0], 252)
    );
    println!(
        " 30 (10 strings)    {:8.2}   {:.3}",
        best[1],
        ns(best[1], 30)
    );
    println!("  0 (asleep)        {:8.2}", best[2]);
    println!(
        "Luthier's background resonator, cited: {}-{} ns; R3 budget 90 us at 252",
        LUTHIER_NS.0, LUTHIER_NS.1
    );
}

fn full_awake(b: &Bank) -> bool {
    !b.is_asleep()
}
