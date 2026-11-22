//! R4's chorus share: `cargo test --release bench_ -- --ignored --nocapture --test-threads=1`.
//! Note `powerprofilesctl get` beside the numbers; this laptop's clocks swing with the profile.

use super::*;
use std::time::Instant;

const FRAMES: usize = 256;

/// Microseconds per block over `blocks` timed blocks after a warm-up.
fn time_blocks(c: &mut Chorus, mix: f32, blocks: usize) -> f64 {
    let mut rng = xorshift::XorShift64Star::new(1);
    let mut l: Vec<f32> = (0..FRAMES)
        .map(|_| 0.3 * rng.next_bipolar() as f32)
        .collect();
    let mut r = l.clone();
    for _ in 0..500 {
        c.process_stereo(&mut l, &mut r, mix);
    }
    let start = Instant::now();
    for _ in 0..blocks {
        c.process_stereo(&mut l, &mut r, mix);
    }
    std::hint::black_box((&l, &r));
    start.elapsed().as_secs_f64() * 1e6 / blocks as f64
}

#[test]
#[ignore]
fn bench_chorus_block() {
    let mut c = Chorus::new(48_000.0);
    c.set(&ChorusSettings::electric_piano());
    let mut best = [f64::MAX; 2];
    for round in 0..7 {
        let t = [
            time_blocks(&mut c, 1.0, 20_000),
            time_blocks(&mut c, 0.0, 20_000),
        ];
        println!(
            "round {round}: mix 1 {:.2} us, mix 0 {:.2} us per {FRAMES}-frame block",
            t[0], t[1]
        );
        best[0] = best[0].min(t[0]);
        best[1] = best[1].min(t[1]);
    }
    println!(
        "best: mix 1 {:.2} us ({:.1} ns/frame), mix 0 {:.2} us; R4's budget is 20 us for Drive + Chorus + Tremolo",
        best[0],
        best[0] * 1000.0 / FRAMES as f64,
        best[1]
    );
}
