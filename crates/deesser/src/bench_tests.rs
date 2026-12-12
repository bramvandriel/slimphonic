//! The de-esser's block bench: `cargo test --release bench_ -- --ignored --nocapture
//! --test-threads=1`. Note `powerprofilesctl get` beside the numbers; this laptop's clocks swing
//! with the profile.

use super::*;
use std::time::Instant;

const FRAMES: usize = 256;
const SR: f32 = 48_000.0;

/// Microseconds per block over `blocks` timed blocks after a warm-up; `each` runs before every
/// block. Every block starts from the same noise, so the loop never feeds its output back in.
fn time_blocks(d: &mut DeEsser, blocks: usize, mut each: impl FnMut(&mut DeEsser, usize)) -> f64 {
    let mut rng = xorshift::XorShift64Star::new(1);
    let input: Vec<f32> = (0..FRAMES)
        .map(|_| 0.3 * rng.next_bipolar() as f32)
        .collect();
    let (mut l, mut r) = (input.clone(), input.clone());
    let mut block = |d: &mut DeEsser, n: usize| {
        each(d, n);
        l.copy_from_slice(&input);
        r.copy_from_slice(&input);
        d.process_stereo(&mut l, &mut r);
    };
    (0..500).for_each(|n| block(d, n));
    let start = Instant::now();
    (0..blocks).for_each(|n| block(d, n));
    let per_block = start.elapsed().as_secs_f64() * 1e6 / blocks as f64;
    assert!(l.iter().chain(&r).all(|v| v.is_finite()));
    per_block
}

#[test]
#[ignore]
fn bench_deesser_block() {
    let mut best = [f64::MAX; 2];
    for round in 0..7 {
        let t = [
            time_blocks(&mut DeEsser::new(SR), 20_000, |_, _| {}),
            time_blocks(&mut DeEsser::new(SR), 20_000, |d, n| {
                let wobble = (n as f32 * 0.01).sin();
                d.set(&Settings {
                    threshold_db: -20.0 + 10.0 * wobble,
                    frequency_hz: 6000.0 + 2000.0 * wobble,
                    wide: wobble > 0.0,
                    ..Settings::default()
                });
            }),
        ];
        println!("round {round}: {t:.2?} us per {FRAMES}-frame block (still, moving)");
        best.iter_mut().zip(&t).for_each(|(b, v)| *b = b.min(*v));
    }
    for (row, b) in ["still", "moving"].iter().zip(best) {
        println!(
            "best {row}: {b:.2} us ({:.1} ns/frame)",
            b * 1000.0 / FRAMES as f64
        );
    }
}
