use super::*;

/// The linear level a reading `e` stands for (the scale's inverse).
fn level(e: f32) -> f32 {
    10f32.powf((e - 1.0) * 48.0 / 20.0)
}

/// Runs `cells` cells of constant input `x` on the left and returns the last reading.
fn run(f: &mut Follower, cells: u32, x: f32) -> f32 {
    let mut e = 0.0;
    for _ in 0..cells {
        (0..CELL).for_each(|_| f.push(x, 0.0));
        e = f.cell();
    }
    e
}

#[test]
fn the_follower_rises_in_5_ms_and_falls_at_the_release() {
    let sr = 48_000.0;
    let cells = |ms: f32| (ms * 0.001 * sr / CELL as f32) as u32;
    let mut f = Follower::new(sr, 100.0);
    assert_eq!(run(&mut f, 1, 0.0), 0.0, "silence reads the floor");
    let rise = level(run(&mut f, cells(5.0), 1.0));
    assert!((rise - 0.632).abs() < 0.01, "63 % after 5 ms: {rise}");
    let fall = level(run(&mut f, cells(100.0), 0.0));
    assert!(
        (fall - 0.632 * 0.368).abs() < 0.01,
        "37 % after 100 ms: {fall}"
    );
    f.push(1.0, 1.0);
    f.reset();
    assert_eq!(run(&mut f, 1, 0.0), 0.0, "reset: back at the floor");
}

/// The loop clip is the cubic clamped at 1.5 (ceiling 1), morphed by `b` into the driven one.
#[test]
fn the_loop_clip_is_the_clamped_cubic_morphed_by_b() {
    let sat = |x: f32| {
        let x = x.clamp(-1.5, 1.5);
        x - x * x * x * (4.0 / 27.0)
    };
    for i in -400..=400 {
        let y = i as f32 * 0.01;
        for b in [0.0, 0.3, 1.0] {
            let driven = sat(1.5 * y) / 1.5;
            let expected = sat(y) + b * (driven - sat(y));
            assert_eq!(
                loop_clip(y, b, 1.5).to_bits(),
                expected.to_bits(),
                "{y} {b}"
            );
        }
    }
    assert_eq!(loop_clip(9.0, 0.0, 1.5), 1.0);
    assert_eq!(loop_clip(-9.0, 0.0, 1.5), -1.0);
}
