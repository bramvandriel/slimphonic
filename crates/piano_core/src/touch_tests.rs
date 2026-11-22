use crate::test_support::{render, ToneSet};
use crate::{touch, Caps, Engine};

const RATE: u32 = 48_000;
/// The grand's four layers: centres and true recorded levels, files equalised.
const CENTRES: [u8; 4] = [14, 50, 92, 124];
const LEVELS_DB: [f32; 4] = [-33.8, -23.8, -18.2, -13.2];

/// A set like the real grand: layers that differ in `level_db` and velocity centre only.
fn grand_like() -> Engine {
    let mut tones = ToneSet::new(RATE, 2, 1, 4);
    tones.hz = Some(500.0); // whole cycles in 200 ms, so a window's RMS is exact
    tones.secs = 0.6;
    let set = tones.load(|m| {
        for (i, layer) in m.layers.iter_mut().enumerate() {
            layer.velocity_centre = CENTRES[i];
            layer.level_db = LEVELS_DB[i];
        }
    });
    let mut engine = Engine::new(set, Caps::default(), f64::from(RATE));
    // The layers here are one tone in one phase, which a blend would sum coherently: these
    // tests are about the law alone (the morph's own level is in `morph_tests`).
    engine.set_blend_secs(0.0);
    engine
}

/// The note's level in dB: the RMS of its first 200 ms, both channels.
fn level_db(engine: &mut Engine, velocity: f64) -> f64 {
    engine.reset();
    engine.note_on(40, velocity, 0);
    let (left, right) = render(engine, RATE as usize / 5);
    let sum: f64 = left
        .iter()
        .chain(&right)
        .map(|&x| f64::from(x).powi(2))
        .sum();
    10.0 * (sum / (2 * left.len()) as f64).log10()
}

/// The law written out again, from its three anchors, as the tests' own reference.
fn law_db(velocity: f64, floor_db: f64, exponent: f64) -> f64 {
    let floor = 10f64.powf(floor_db / 20.0);
    let v = velocity / 127.0;
    20.0 * (floor + (1.0 - floor) * v.powf(exponent)).log10()
}

#[test]
fn the_level_follows_the_law_at_touch_0_0_5_and_1() {
    let mut engine = grand_like();
    let anchors = [(0.0, -24.0, 1.4), (0.5, -32.0, 2.0), (1.0, -36.0, 3.3)];
    for (touch_value, floor_db, exponent) in anchors {
        engine.set_touch(touch_value);
        let top = level_db(&mut engine, 127.0);
        for velocity in [1.0, 32.0, 64.0, 96.0, 127.0] {
            let measured = level_db(&mut engine, velocity) - top;
            let expected = law_db(velocity, floor_db, exponent);
            assert!(
                (measured - expected).abs() < 0.05,
                "touch {touch_value} velocity {velocity}: {measured:.3} dB, law {expected:.3} dB"
            );
        }
    }
}

#[test]
fn the_level_rises_without_a_step_over_0_5_db_across_every_layer_change() {
    let mut engine = grand_like();
    for touch_value in [0.0, 0.25, 0.5, 0.75, 1.0] {
        engine.set_touch(touch_value);
        let levels: Vec<f64> = (1..=127)
            .map(|v| level_db(&mut engine, f64::from(v)))
            .collect();
        for (i, pair) in levels.windows(2).enumerate() {
            let step = pair[1] - pair[0];
            assert!(
                step > 0.0 && step <= 0.5,
                "touch {touch_value}: velocity {} to {} steps {step:.3} dB",
                i + 1,
                i + 2
            );
        }
    }
}

#[test]
fn touch_sets_the_dynamic_range_wider_when_heavier() {
    let mut engine = grand_like();
    let mut range = |touch_value: f64| {
        engine.set_touch(touch_value);
        level_db(&mut engine, 127.0) - level_db(&mut engine, 1.0)
    };
    let (light, normal, heavy) = (range(0.0), range(0.5), range(1.0));
    assert!(light < normal && normal < heavy, "{light} {normal} {heavy}");
    assert!(
        normal >= 30.0,
        "M2 asks 30 dB at the default Touch: {normal}"
    );
    // A light touch plays soft notes louder than a heavy one at every velocity below 127.
    engine.set_touch(0.0);
    let light_at_64 = level_db(&mut engine, 64.0);
    engine.set_touch(1.0);
    assert!(light_at_64 > level_db(&mut engine, 64.0));
}

#[test]
fn at_the_default_touch_the_level_matches_the_sources_own_law_from_velocity_48_up() {
    // The SFZ: amp_veltrack 98.5 %, the default squared velocity curve, in amplitude.
    let source = |velocity: f64| 20.0 * (0.015 + 0.985 * (velocity / 127.0).powi(2)).log10();
    for velocity in 48..=127 {
        let ours = 20.0 * f64::from(touch::level(f64::from(velocity), 0.5)).log10();
        let theirs = source(f64::from(velocity));
        assert!(
            (ours - theirs).abs() < 0.5,
            "velocity {velocity}: {ours:.2} dB, the source's {theirs:.2} dB"
        );
    }
}

#[test]
fn layers_recorded_at_different_levels_show_no_step_where_the_layer_changes() {
    // The electric set's layers are equal on average but not at every root.
    let mut tones = ToneSet::new(RATE, 2, 1, 4);
    tones.hz = Some(500.0);
    tones.secs = 0.6;
    tones.layer_amps = vec![1.3, 0.8, 1.1, 0.6];
    let set = tones.load(|m| {
        for (layer, centre) in m.layers.iter_mut().zip(CENTRES) {
            layer.velocity_centre = centre;
        }
    });
    let mut engine = Engine::new(set, Caps::default(), f64::from(RATE));
    engine.set_blend_secs(0.0);
    let levels: Vec<f64> = (1..=127)
        .map(|v| level_db(&mut engine, f64::from(v)))
        .collect();
    for (i, pair) in levels.windows(2).enumerate() {
        let step = pair[1] - pair[0];
        assert!(
            step > 0.0 && step <= 0.5,
            "velocity {}: {step:.3} dB",
            i + 1
        );
    }
    // The top layer is the reference: velocity 127 plays it at the law's 0 dB.
    let expected = 20.0 * (0.25f64 * 0.6 * 1.5 / 2f64.sqrt()).log10();
    assert!(
        (levels[126] - expected).abs() < 0.05,
        "{} against {expected}",
        levels[126]
    );
}

#[test]
fn the_law_alone_leaves_the_morph_a_margin_under_0_5_db_at_every_touch() {
    for hundredth in 0..=100 {
        let touch_value = f64::from(hundredth) / 100.0;
        let db = |v: u32| 20.0 * f64::from(touch::level(f64::from(v), touch_value)).log10();
        let worst = (1..127).map(|v| db(v + 1) - db(v)).fold(0.0, f64::max);
        assert!(worst <= 0.43, "touch {touch_value}: {worst:.3} dB");
    }
}
