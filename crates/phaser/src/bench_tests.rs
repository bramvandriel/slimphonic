//! The phaser's block bench: `cargo test --release bench_ -- --ignored --nocapture
//! --test-threads=1`. Note `powerprofilesctl get` beside the numbers; this laptop's clocks swing
//! with the profile.

use super::*;
use std::time::Instant;

const FRAMES: usize = 256;
const SR: f32 = 48_000.0;

/// Microseconds per block over `blocks` timed blocks after a warm-up; `each` runs before every
/// block with the block's number. Every block starts from the same noise, so the loop never
/// feeds its own output back in as input.
fn time_blocks(p: &mut Phaser, blocks: usize, mut each: impl FnMut(&mut Phaser, usize)) -> f64 {
    let mut rng = xorshift::XorShift64Star::new(1);
    let input: Vec<f32> = (0..FRAMES)
        .map(|_| 0.3 * rng.next_bipolar() as f32)
        .collect();
    let (mut l, mut r) = (input.clone(), input.clone());
    let mut block = |p: &mut Phaser, n: usize| {
        each(p, n);
        l.copy_from_slice(&input);
        r.copy_from_slice(&input);
        p.process_stereo(&mut l, &mut r);
    };
    (0..500).for_each(|n| block(p, n));
    let start = Instant::now();
    (0..blocks).for_each(|n| block(p, n));
    let per_block = start.elapsed().as_secs_f64() * 1e6 / blocks as f64;
    assert!(l.iter().chain(&r).all(|v| v.is_finite()));
    per_block
}

#[test]
#[ignore]
fn bench_phaser_block() {
    let rows = ["still, 4", "moving, 4", "moving, 12"];
    let mut best = [f64::MAX; 3];
    let phaser = |stages| {
        let mut p = Phaser::new(SR);
        p.set(&PhaserSettings {
            stages,
            ..PhaserSettings::default()
        });
        p
    };
    // Everything moves every block while a 10 Hz clock sweeps at full Depth.
    let moving = |stages| {
        move |p: &mut Phaser, n: usize| {
            let wobble = (n as f32 * 0.01).sin();
            p.set(&PhaserSettings {
                centre_hz: 700.0 + 300.0 * wobble,
                depth: 0.7 + 0.3 * wobble,
                feedback: 0.6 * wobble,
                width: 0.5 + 0.5 * wobble,
                stages,
                ..PhaserSettings::default()
            });
            let per_frame = 10.0 / f64::from(SR);
            p.set_clock(Some(Clock {
                cycles: per_frame * (n * FRAMES) as f64,
                cycles_per_frame: per_frame,
            }));
        }
    };
    for round in 0..7 {
        let t = [
            time_blocks(&mut phaser(4), 20_000, |_, _| {}),
            time_blocks(&mut phaser(4), 20_000, moving(4)),
            time_blocks(&mut phaser(12), 20_000, moving(12)),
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
