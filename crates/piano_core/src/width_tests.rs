use crate::test_support::{level_db, render, ToneSet};
use crate::width::{self, Ramp};
use crate::{Caps, Engine, SoundSet};
use std::sync::Arc;

const RATE: u32 = 48_000;

fn stereo_set() -> Arc<SoundSet> {
    // The right channel of a test tone starts a phase on from the left: the two differ.
    ToneSet::new(RATE, 2, 1, 2).load(|_| {})
}

fn engine(set: &Arc<SoundSet>, rate: u32) -> Engine {
    let caps = Caps {
        polyphony: 8,
        unison: false,
        variation: false,
    };
    Engine::new(set.clone(), caps, f64::from(rate))
}

/// The largest step between neighbouring samples of `x`.
fn max_step(x: &[f32]) -> f32 {
    x.windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max)
}

#[test]
fn width_zero_is_mono_for_the_grand_and_the_electric() {
    for (set, rate) in [
        (stereo_set(), RATE),
        (ToneSet::new(32_000, 1, 1, 2).load(|_| {}), 32_000),
    ] {
        let mut e = engine(&set, rate);
        e.set_width(1.0);
        e.note_on(40, 100.0, 0);
        let (l, r) = render(&mut e, rate as usize / 2);
        assert!(l != r, "width 1 has a stereo image");
        e.set_width(0.0);
        render(&mut e, rate as usize / 2);
        let (l, r) = render(&mut e, 4800);
        assert!(l == r && l.iter().any(|&s| s.abs() > 0.05));
    }
}

#[test]
fn width_one_leaves_the_side_alone_bit_for_bit_and_a_sweep_back_to_it_restores_it() {
    let (mut l, mut r) = (vec![0.3f32, -0.2, 0.9], vec![0.1f32, 0.4, -0.9]);
    let before = (l.clone(), r.clone());
    width::apply_side(
        &mut l,
        &mut r,
        Ramp {
            from: 1.0,
            to: 1.0,
            start: 0,
        },
    );
    assert!((l.clone(), r.clone()) == before);
    // After a sweep away and back, the smoother lands exactly on 1.0 and the engine's output
    // equals an engine that never moved.
    let set = stereo_set();
    let play = |sweep: bool| {
        let mut e = engine(&set, RATE);
        if sweep {
            e.set_width(0.3);
            render(&mut e, 4800);
            e.set_width(1.0);
            render(&mut e, 9600);
        } else {
            render(&mut e, 14_400);
        }
        // 14 400 frames is a whole number of smoothing cells, so the grids line up.
        e.note_on(40, 100.0, 0);
        render(&mut e, 4800)
    };
    assert!(play(true) == play(false));
}

#[test]
fn a_width_sweep_makes_no_step_above_the_signals_own() {
    let set = stereo_set();
    let mut steady = engine(&set, RATE);
    steady.note_on(40, 100.0, 0);
    let (sl, sr) = render(&mut steady, 2 * RATE as usize);
    let own = max_step(&sl).max(max_step(&sr));
    let mut e = engine(&set, RATE);
    e.note_on(40, 100.0, 0);
    let (mut l, mut r) = (Vec::new(), Vec::new());
    // Jumps of the parameter every block: 0, 1.3, 0.2, 1.0 ...
    for (i, w) in [0.0, 1.3, 0.2, 1.3, 0.0, 1.0, 0.0, 1.3]
        .into_iter()
        .enumerate()
    {
        e.set_width(w);
        let (a, b) = render(&mut e, 12_000 + 17 * i);
        l.extend(a);
        r.extend(b);
    }
    let worst = max_step(&l).max(max_step(&r));
    assert!(
        worst <= own * 1.2,
        "step {worst} against the signal's own {own}"
    );
}

#[test]
fn the_electric_pans_by_key_position_and_width_scales_the_spread() {
    let set = ToneSet::new(32_000, 1, 4, 2).load(|_| {});
    // Left minus right level (dB) of key `key` at `w`.
    let balance = |key: u8, w: f64| {
        let mut e = engine(&set, 32_000);
        e.set_width(w);
        e.note_on(key, 100.0, 0);
        render(&mut e, 8_000);
        let (l, r) = render(&mut e, 16_000);
        level_db(&l) - level_db(&r)
    };
    assert!(balance(28, 1.0) > 1.0, "a low key sits left");
    assert!(balance(100, 1.0) < -1.0, "a high key sits right");
    assert!(balance(64, 1.0).abs() < 1.0, "the middle stays centred");
    let (narrow, wide) = (balance(28, 0.5), balance(28, 1.3));
    assert!(narrow > 0.3 && narrow < balance(28, 1.0) && balance(28, 1.0) < wide);
    assert_eq!(balance(28, 0.0), 0.0);
}

#[test]
fn the_banks_spread_follows_width() {
    // A short unlooped note the pedal lets ring into the bank: after the voice has ended only
    // the bank sounds.
    let mut tones = ToneSet::new(32_000, 1, 1, 2);
    tones.looped = false;
    tones.secs = 0.2;
    let set = tones.load(|_| {});
    let tail = |w: f64| {
        let mut e = engine(&set, 32_000);
        e.set_resonance(1.0);
        e.set_width(w);
        e.set_pedal(1.0, 0);
        e.note_on(40, 127.0, 0);
        render(&mut e, 16_000);
        render(&mut e, 16_000)
    };
    let (l, r) = tail(0.0);
    assert!(level_db(&l) > -90.0, "the bank rings");
    assert!(l == r, "a mono bank at width 0");
    let (l, r) = tail(1.0);
    assert!(l != r);
}
