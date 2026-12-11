//! The flanger's share of the chorus bench: `cargo test --release bench_ -- --ignored
//! --nocapture --test-threads=1`. Note `powerprofilesctl get` beside the numbers; this laptop's
//! clocks swing with the profile. The Chorus's "classic" row runs at Mix 1: compare that row.

use super::*;
use std::time::Instant;

const FRAMES: usize = 256;
const SR: f32 = 48_000.0;

/// Microseconds per block over `blocks` timed blocks after a warm-up; `each` runs before every
/// block with the block's number. Every block starts from the same noise, so the loop never
/// feeds its own output back in as input.
fn time_blocks(f: &mut Flanger, blocks: usize, mut each: impl FnMut(&mut Flanger, usize)) -> f64 {
    let mut rng = xorshift::XorShift64Star::new(1);
    let input: Vec<f32> = (0..FRAMES)
        .map(|_| 0.3 * rng.next_bipolar() as f32)
        .collect();
    let (mut l, mut r) = (input.clone(), input.clone());
    let mut block = |f: &mut Flanger, n: usize| {
        each(f, n);
        l.copy_from_slice(&input);
        r.copy_from_slice(&input);
        f.process_stereo(&mut l, &mut r);
    };
    (0..500).for_each(|n| block(f, n));
    let start = Instant::now();
    (0..blocks).for_each(|n| block(f, n));
    let per_block = start.elapsed().as_secs_f64() * 1e6 / blocks as f64;
    assert!(l.iter().chain(&r).all(|v| v.is_finite()));
    per_block
}

#[test]
#[ignore]
fn bench_flanger_block() {
    let rows = ["still", "gliding at 10 Hz", "still, mix 1", "Tape, mix 1"];
    let mut best = [f64::MAX; 4];
    for round in 0..7 {
        let at_mix_1 = |tape| {
            let mut f = Flanger::new(SR);
            f.set(&FlangerSettings {
                mix: 1.0,
                tape,
                ..FlangerSettings::default()
            });
            f
        };
        let (mut mix_1, mut tape) = (at_mix_1(false), at_mix_1(true));
        // Everything moves every block while a 10 Hz clock sweeps at full Depth.
        let t = [
            time_blocks(&mut Flanger::new(SR), 20_000, |_, _| {}),
            time_blocks(&mut Flanger::new(SR), 20_000, |f, n| {
                let wobble = (n as f32 * 0.01).sin();
                f.set(&FlangerSettings {
                    manual_ms: 4.0 + 3.0 * wobble,
                    depth: 0.7 + 0.3 * wobble,
                    feedback: 0.6 * wobble,
                    low_cut_hz: Some(200.0 + 100.0 * wobble),
                    width: 0.5 + 0.5 * wobble,
                    ..FlangerSettings::default()
                });
                let per_frame = 10.0 / f64::from(SR);
                f.set_clock(Some(Clock {
                    cycles: per_frame * (n * FRAMES) as f64,
                    cycles_per_frame: per_frame,
                }));
            }),
            time_blocks(&mut mix_1, 20_000, |_, _| {}),
            time_blocks(&mut tape, 20_000, |_, _| {}),
        ];
        println!("round {round}: {t:.2?} us per {FRAMES}-frame block ({rows:?})");
        for (b, v) in best.iter_mut().zip(&t) {
            *b = b.min(*v);
        }
    }
    for (row, b) in rows.iter().zip(best) {
        println!(
            "best {row}: {b:.2} us ({:.1} ns/frame)",
            b * 1000.0 / FRAMES as f64
        );
    }
}
