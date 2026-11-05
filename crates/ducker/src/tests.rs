//! The ducker on its own: attack and release times, the level law, a smooth
//! turn-off. The plugins' tests cover it wired into their wet paths.

use super::*;

const SR: f64 = 48_000.0;

fn ms(ms: f64) -> usize {
    (ms * 0.001 * SR) as usize
}

/// Amount 0 never touches a sample: the gain is exactly 1.
#[test]
fn amount_zero_returns_exactly_one() {
    let mut ducker = Ducker::new(SR as f32);
    let settings = DuckSettings {
        amount_db: 0.0,
        attack_ms: 1.0,
        release_ms: 50.0,
    };
    for i in 0..ms(600.0) {
        let s = if i % 2 == 0 { 0.9 } else { -0.9 };
        assert_eq!(
            ducker.next_gain(s, -s, settings, Ducker::ms_to_ticks(SR as f32)),
            1.0
        );
    }
}

fn gain_db_trace(ducker: &mut Ducker, input: f32, frames: usize, s: DuckSettings) -> Vec<f32> {
    let ticks = Ducker::ms_to_ticks(SR as f32);
    (0..frames)
        .map(|_| 20.0 * ducker.next_gain(input, input, s, ticks).log10())
        .collect()
}

/// Attack takes the wet down by Amount in Attack, linearly in dB; after
/// the input stops, Release brings it back up by Amount in Release
/// (after the detector's own hold and fall, ~30 ms to the full-duck
/// level here), then exactly to 0 dB.
#[test]
fn attack_and_release_times_hold() {
    let s = DuckSettings {
        amount_db: 24.0,
        attack_ms: 10.0,
        release_ms: 200.0,
    };
    let mut ducker = Ducker::new(SR as f32);
    let down = gain_db_trace(&mut ducker, 0.5, ms(50.0), s);
    // Halfway through Attack, about half the Amount.
    assert!((down[ms(5.0)] + 12.0).abs() < 1.0, "{}", down[ms(5.0)]);
    assert!(
        down[ms(9.0)] > -23.0,
        "not down before Attack: {}",
        down[ms(9.0)]
    );
    assert!(
        down[ms(11.0)] < -23.9,
        "down after Attack: {}",
        down[ms(11.0)]
    );

    let up = gain_db_trace(&mut ducker, 0.0, ms(400.0), s);
    // The detector holds and then falls past the full-duck level first.
    assert!(up[ms(25.0)] < -23.9, "{}", up[ms(25.0)]);
    let back = up.iter().position(|&g| g == 0.0).expect("never came back");
    let back_ms = back as f64 * 1000.0 / SR;
    assert!(
        (200.0..260.0).contains(&back_ms),
        "back to 100 % after {back_ms} ms"
    );
    // Linear in dB on the way up: about half way 100 ms before the end.
    let mid = up[back - ms(100.0)];
    assert!((mid + 12.0).abs() < 1.5, "{mid}");
}

/// A quiet input (near silence) barely ducks; the depth grows with the
/// input level up to the full Amount.
#[test]
fn the_duck_deepens_with_the_input_level() {
    assert_eq!(duck_depth_fraction(-70.0), 0.0);
    assert_eq!(duck_depth_fraction(-50.0), 0.0);
    assert_eq!(duck_depth_fraction(-20.0), 1.0);
    assert_eq!(duck_depth_fraction(0.0), 1.0);
    let mut last = 0.0;
    for db in -50..=-20 {
        let f = duck_depth_fraction(db as f32);
        assert!(f >= last);
        last = f;
    }
    let s = DuckSettings {
        amount_db: 24.0,
        attack_ms: 1.0,
        release_ms: 100.0,
    };
    let settled = |amp: f32| {
        *gain_db_trace(&mut Ducker::new(SR as f32), amp, ms(50.0), s)
            .last()
            .unwrap()
    };
    let quiet = settled(10f32.powf(-45.0 / 20.0));
    let mid = settled(10f32.powf(-35.0 / 20.0));
    let loud = settled(0.5);
    assert!(
        quiet > -2.0 && mid < -8.0 && mid > -16.0 && loud < -23.9,
        "{quiet} {mid} {loud}"
    );
}

/// Lowering Amount to 0 while ducked brings the wet back smoothly over
/// Release, never in a jump.
#[test]
fn turning_amount_off_while_ducked_releases_smoothly() {
    let mut ducker = Ducker::new(SR as f32);
    let on = DuckSettings {
        amount_db: 30.0,
        attack_ms: 5.0,
        release_ms: 100.0,
    };
    gain_db_trace(&mut ducker, 0.5, ms(50.0), on);
    let off = DuckSettings {
        amount_db: 0.0,
        ..on
    };
    let ticks = Ducker::ms_to_ticks(SR as f32);
    let mut last = ducker.next_gain(0.5, 0.5, off, ticks);
    let mut steps = 0;
    while last < 1.0 {
        let g = ducker.next_gain(0.5, 0.5, off, ticks);
        assert!(g >= last && g - last < 0.01, "jumped {last} -> {g}");
        last = g;
        steps += 1;
        assert!(steps < ms(200.0), "never came back");
    }
    assert!(steps > ms(80.0), "came back in {steps} frames");
}
