//! R4's chorus share: `cargo test --release bench_ -- --ignored --nocapture --test-threads=1`.
//! Note `powerprofilesctl get` beside the numbers; this laptop's clocks swing with the profile.

use super::*;
use std::time::Instant;

const FRAMES: usize = 256;

/// Microseconds per block over `blocks` timed blocks after a warm-up; `each` runs before every
/// block with the block's number.
fn time_blocks(
    c: &mut Chorus,
    mix: f32,
    blocks: usize,
    mut each: impl FnMut(&mut Chorus, usize),
) -> f64 {
    let mut rng = xorshift::XorShift64Star::new(1);
    let mut l: Vec<f32> = (0..FRAMES)
        .map(|_| 0.3 * rng.next_bipolar() as f32)
        .collect();
    let mut r = l.clone();
    for n in 0..500 {
        each(c, n);
        c.process_stereo(&mut l, &mut r, mix);
    }
    let start = Instant::now();
    for n in 0..blocks {
        each(c, n);
        c.process_stereo(&mut l, &mut r, mix);
    }
    std::hint::black_box((&l, &r));
    start.elapsed().as_secs_f64() * 1e6 / blocks as f64
}

#[test]
#[ignore]
fn bench_chorus_block() {
    let types = [
        ChorusSettings::classic(),
        ChorusSettings::ensemble(),
        ChorusSettings::wide(),
    ];
    let rows = [
        "piano mix 1",
        "piano mix 0",
        "classic",
        "ensemble",
        "wide",
        "overlap of 3",
        "classic clocked",
    ];
    let mut best = [f64::MAX; 7];
    for round in 0..7 {
        let mut piano = Chorus::new(48_000.0);
        piano.set(&ChorusSettings::electric_piano());
        let mut t = vec![
            time_blocks(&mut piano, 1.0, 20_000, |_, _| {}),
            time_blocks(&mut piano, 0.0, 20_000, |_, _| {}),
        ];
        for s in &types {
            let mut c = Chorus::new(48_000.0);
            c.set(s);
            t.push(time_blocks(&mut c, 1.0, 20_000, |_, _| {}));
        }
        // A switch every two blocks, round and round the Types: each layer fades for 960 frames
        // after it is deselected, so about three are alive at any time.
        let mut c = Chorus::new(48_000.0);
        c.set(&types[0]);
        t.push(time_blocks(&mut c, 1.0, 20_000, |c, n| {
            if n % 2 == 0 {
                c.switch_to(&types[n / 2 % 3]);
            }
        }));
        // A clock set every block, a 2.5 Hz line.
        let mut c = Chorus::new(48_000.0);
        c.set(&types[0]);
        t.push(time_blocks(&mut c, 1.0, 20_000, |c, n| {
            let per_frame = 2.5 / 48_000.0;
            c.set_clock(Some(Clock {
                cycles: per_frame * (n * FRAMES) as f64,
                cycles_per_frame: per_frame,
            }));
        }));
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
