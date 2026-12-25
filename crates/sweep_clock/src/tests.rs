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
    // `FLOOR` is a rounded -48 dB: an exact 0 hangs on the last bit of the math library's `log10`.
    assert!(run(&mut f, 1, 0.0).abs() < 1e-6, "silence reads the floor");
    let rise = level(run(&mut f, cells(5.0), 1.0));
    assert!((rise - 0.632).abs() < 0.01, "63 % after 5 ms: {rise}");
    let fall = level(run(&mut f, cells(100.0), 0.0));
    assert!(
        (fall - 0.632 * 0.368).abs() < 0.01,
        "37 % after 100 ms: {fall}"
    );
    f.push(1.0, 1.0);
    f.reset();
    assert!(run(&mut f, 1, 0.0).abs() < 1e-6, "reset: back at the floor");
}

/// The loop clip's ceiling is 1, however far the loop term runs.
#[test]
fn the_loop_clip_ends_at_plus_and_minus_one() {
    assert_eq!(loop_clip(9.0, 0.0, 1.5), 1.0);
    assert_eq!(loop_clip(-9.0, 0.0, 1.5), -1.0);
}
