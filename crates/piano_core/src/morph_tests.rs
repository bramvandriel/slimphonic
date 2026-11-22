use crate::morph::{self, TILT_DB};
use crate::test_support::{
    centroid, largest_step, level_db, load_layers, partials, phases, render,
};
use crate::{touch, Caps, Engine, SoundSet};
use biquad::{Biquad, BiquadCoeffs};
use decibel::db_to_gain_f64;
use std::sync::Arc;

const RATE: u32 = 48_000;
const CENTRES: [u8; 3] = [30, 70, 110];
const BLENDS: [f64; 3] = [0.0, 0.3, f64::INFINITY];

/// A take: the first twelve harmonics of 250 Hz at 1/k, each layer a quarter cycle on from the
/// one below (the two voices of a blend then add exactly in power, whatever the weights: the
/// comb of unrelated phases is `comb_tests`' to show), shelved at 2 kHz by `shelf_db`: layers
/// that differ by a smooth tilt, as the real ones do.
fn take(layer: usize, shelf_db: f64, secs: f64) -> Vec<f32> {
    let ph = phases(11, 12);
    let parts: Vec<_> = (0..12)
        .map(|k| {
            let phase = ph[k] + layer as f64 * std::f64::consts::FRAC_PI_2;
            (250.0 * (k + 1) as f64, 0.2 / (k as f64 + 1.0), phase)
        })
        .collect();
    let base = partials((secs * f64::from(RATE)) as usize, RATE, &parts);
    let mut high_pass = Biquad::new(BiquadCoeffs::first_order(true, 2000.0, RATE as f32));
    let extra = db_to_gain_f64(shelf_db) as f32 - 1.0;
    base.iter()
        .map(|&x| x + extra * high_pass.process(x))
        .collect()
}

/// Three layers, each brighter than the last by 3 dB above 2 kHz.
fn three_layers() -> Arc<SoundSet> {
    let audio = [-3.0, 0.0, 3.0]
        .iter()
        .enumerate()
        .map(|(i, &shelf)| take(i, shelf, 1.0))
        .collect();
    load_layers(RATE, &CENTRES, &["l0.wav", "l1.wav", "l2.wav"], audio)
}

fn engine_with(set: Arc<SoundSet>, blend_secs: f64, touch_value: f64, tone: f64) -> Engine {
    let mut engine = Engine::new(set, Caps::default(), f64::from(RATE));
    engine.set_blend_secs(blend_secs);
    engine.set_touch(touch_value);
    engine.set_tone(tone);
    engine
}

/// The note's render from `from` to `to` frames.
fn note(engine: &mut Engine, velocity: f64, from: usize, to: usize) -> Vec<f32> {
    engine.reset();
    engine.note_on(40, velocity, 0);
    render(engine, to).0[from..].to_vec()
}

#[test]
fn the_morph_weights_of_a_pair_are_equal_power_and_move_one_way() {
    let gaps = [3.0f32, 3.0];
    let weights = |x: f64| {
        let plan = morph::plan(x, &gaps);
        let mut by_layer = [0.0f64; 3];
        by_layer[plan.near.layer] = plan.near.weight;
        if let Some(far) = plan.far {
            by_layer[far.layer] = far.weight;
        }
        by_layer
    };
    let mut last = weights(0.0);
    for step in 1..=2000 {
        let x = f64::from(step) * 0.001;
        let w = weights(x);
        let power: f64 = w.iter().map(|w| w * w).sum();
        assert!((power - 1.0).abs() < 1e-12, "x {x}: power {power}");
        // Inside a gap the lower layer only falls and the upper only rises.
        let lo = x.floor() as usize;
        let lo = if x == x.floor() {
            lo.saturating_sub(1)
        } else {
            lo
        };
        assert!(
            w[lo] <= last[lo] + 1e-12 && w[lo + 1] >= last[lo + 1] - 1e-12,
            "x {x}"
        );
        last = w;
    }
    // One voice below a quarter and above three quarters of a gap, two between.
    assert!(morph::plan(0.2, &gaps).far.is_none());
    assert!(morph::plan(0.5, &gaps).far.is_some());
    assert!(morph::plan(0.8, &gaps).far.is_none());
    assert!(morph::plan(-0.3, &gaps).far.is_none());
    assert!(morph::plan(2.4, &gaps).far.is_none());
}

#[test]
fn the_tilt_bridges_the_layers_brightness_and_never_exceeds_its_range() {
    let gaps = [3.0f32, 17.0];
    // Halfway between layers 0 and 1 (3 dB apart) either voice reaches +-1.5 dB.
    let plan = morph::plan(0.5, &gaps);
    assert!((plan.near.tilt_db - 1.5).abs() < 1e-9);
    assert!((plan.far.unwrap().tilt_db + 1.5).abs() < 1e-9);
    // Layers 17 dB apart are capped at the range.
    let plan = morph::plan(1.5, &gaps);
    assert_eq!(plan.near.tilt_db, TILT_DB);
    assert_eq!(plan.far.unwrap().tilt_db, -TILT_DB);
    // Below the softest layer the first gap's slope goes on, darker.
    assert!(morph::plan(-0.2, &gaps).near.tilt_db < 0.0);
}

#[test]
fn tone_moves_the_position_by_a_quarter_of_the_layer_range() {
    for velocity in [1.0, 45.0, 70.0, 100.0, 127.0] {
        let plain = morph::position(&CENTRES, velocity, 0.0);
        let range = (CENTRES.len() - 1) as f64;
        assert!((morph::position(&CENTRES, velocity, 1.0) - plain - 0.25 * range).abs() < 1e-12);
        assert!((morph::position(&CENTRES, velocity, -1.0) - plain + 0.25 * range).abs() < 1e-12);
    }
    assert_eq!(morph::position(&CENTRES, 30.0, 0.0), 0.0);
    assert_eq!(morph::position(&CENTRES, 70.0, 0.0), 1.0);
    assert_eq!(morph::position(&CENTRES, 50.0, 0.0), 0.5);
}

#[test]
fn tone_at_1_plays_the_velocity_the_shifted_position_stands_for_and_tone_0_is_the_unshifted_note() {
    // Velocity 50 is halfway between layers 0 and 1; Tone +1 shifts by half the range of 2
    // layers, one layer: where velocity 70 (layer 1's centre, x = 1) sits.
    let set = three_layers();
    let mut engine = engine_with(set.clone(), 0.3, 0.5, 0.0);
    let plain = note(&mut engine, 50.0, 0, 6000);
    let mut fresh = Engine::new(set, Caps::default(), f64::from(RATE));
    assert!(plain == note(&mut fresh, 50.0, 0, 6000));
    engine.set_tone(1.0);
    let shifted = note(&mut engine, 50.0, 0, 6000);
    engine.set_tone(0.0);
    let at_70 = note(&mut engine, 70.0, 0, 6000);
    // The level law still follows the played velocity: undo its ratio, and the notes match.
    let ratio = f64::from(touch::level(50.0, 0.5)) / f64::from(touch::level(70.0, 0.5));
    for (a, b) in shifted.iter().zip(&at_70) {
        assert!((f64::from(*a) - f64::from(*b) * ratio).abs() < 1e-5);
    }
    engine.set_tone(0.0);
    assert!(plain == note(&mut engine, 50.0, 0, 6000));
}

/// The level and centroid of every velocity 1..=127 over `from..to` frames of the note.
fn sweep(engine: &mut Engine, from: usize, to: usize) -> (Vec<f64>, Vec<f64>) {
    let notes: Vec<Vec<f32>> = (1..=127)
        .map(|v| note(engine, f64::from(v), from, to))
        .collect();
    (
        notes.iter().map(|n| level_db(n)).collect(),
        notes.iter().map(|n| centroid(n, RATE)).collect(),
    )
}

fn assert_steady(levels: &[f64], centroids: &[f64], what: &str) {
    let (step, at) = largest_step(levels, false);
    assert!(step > 0.0 && step <= 0.5, "{what}: {step:.3} dB at v{at}");
    let (step, at) = largest_step(centroids, true);
    assert!(
        step <= 0.03,
        "{what}: centroid steps {:.1} % at v{at}",
        step * 100.0
    );
}

#[test]
fn adjacent_velocities_differ_by_under_half_a_db_and_3_percent_in_centroid_at_every_touch_tone_and_blend(
) {
    let set = three_layers();
    for blend in BLENDS {
        for touch_value in [0.0, 0.5, 1.0] {
            for tone in [-1.0, 0.0, 1.0] {
                let mut engine = engine_with(set.clone(), blend, touch_value, tone);
                let (levels, centroids) = sweep(&mut engine, 0, 9600);
                assert_steady(
                    &levels,
                    &centroids,
                    &format!("blend {blend} touch {touch_value} tone {tone}"),
                );
            }
        }
    }
}

#[test]
fn the_notes_stay_steady_across_velocities_once_a_finite_blend_has_ended() {
    // 0.3 s of blend and 0.15 s of fade are over by 0.5 s: the nearer layer plays alone.
    let set = three_layers();
    for tone in [-1.0, 0.0, 1.0] {
        let mut engine = engine_with(set.clone(), 0.3, 0.5, tone);
        let (levels, centroids) = sweep(&mut engine, 24_000, 33_600);
        assert_steady(
            &levels,
            &centroids,
            &format!("after the blend, tone {tone}"),
        );
    }
}

fn max_step(x: &[f32]) -> f32 {
    x.windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max)
}

#[test]
fn the_pair_cap_refuses_the_33rd_pair_and_plays_its_nearer_layer_alone() {
    let mut engine = engine_with(three_layers(), f64::INFINITY, 0.5, 0.0);
    // Velocity 50 is halfway between layers 0 and 1.
    for key in 40..=72u8 {
        engine.note_on(key, 50.0, 0);
    }
    render(&mut engine, 100);
    assert_eq!(engine.blend_pairs(), 32);
    assert_eq!(engine.active_voices(), 33);
    assert!((40..=71).all(|k| engine.voices_of(k) == 2));
    assert_eq!(engine.voices_of(72), 1);
    // A released pair makes room again.
    engine.note_off(40, 0.0, 0);
    render(&mut engine, 48_000);
    assert_eq!(engine.blend_pairs(), 31);
    engine.note_on(73, 50.0, 0);
    render(&mut engine, 100);
    assert_eq!((engine.blend_pairs(), engine.voices_of(73)), (32, 2));
}

#[test]
fn two_layers_that_are_one_file_play_as_one_voice_at_the_lower_layers_own_level() {
    let takes = [take(0, -3.0, 1.0), take(0, -3.0, 1.0), take(2, 3.0, 1.0)];
    let shared = load_layers(RATE, &CENTRES, &["a.wav", "a.wav", "c.wav"], takes.to_vec());
    let mut engine = engine_with(shared, 0.3, 0.5, 0.0);
    engine.note_on(40, 50.0, 0);
    render(&mut engine, 100);
    assert_eq!((engine.blend_pairs(), engine.voices_of(40)), (0, 1));
    let at_50 = level_db(&note(&mut engine, 50.0, 0, 9600));
    let at_30 = level_db(&note(&mut engine, 30.0, 0, 9600));
    let law = 20.0 * f64::from(touch::level(50.0, 0.5) / touch::level(30.0, 0.5)).log10();
    assert!(
        (at_50 - at_30 - law).abs() < 0.1,
        "{} against {law}",
        at_50 - at_30
    );
}

#[test]
fn the_same_take_in_two_files_is_a_pair_that_the_measured_coherence_keeps_from_swelling() {
    // Waveforms that agree add in amplitude (+3 dB at equal weights); the correlation measured
    // at load takes it back out.
    let takes = [take(0, 0.0, 1.0), take(0, 0.0, 1.0), take(2, 3.0, 1.0)];
    let twins = load_layers(RATE, &CENTRES, &["a.wav", "b.wav", "c.wav"], takes.to_vec());
    let mut engine = engine_with(twins, 0.3, 0.5, 0.0);
    engine.note_on(40, 50.0, 0);
    render(&mut engine, 100);
    assert_eq!(engine.blend_pairs(), 1);
    let pair = level_db(&note(&mut engine, 50.0, 0, 9600));
    let single = level_db(&note(&mut engine, 30.0, 0, 9600));
    let law = 20.0 * f64::from(touch::level(50.0, 0.5) / touch::level(30.0, 0.5)).log10();
    assert!((pair - single - law).abs() < 0.1, "{}", pair - single - law);
}

#[test]
fn a_pair_is_stolen_and_released_as_one_note() {
    let set = three_layers();
    // A cap of two: the quiet pair on 40 is the victim of the third note.
    let mut engine = Engine::new(
        set.clone(),
        Caps {
            polyphony: 2,
            ..Caps::default()
        },
        f64::from(RATE),
    );
    engine.note_on(40, 50.0, 0);
    engine.note_on(41, 120.0, 0);
    render(&mut engine, 100);
    assert_eq!((engine.voices_of(40), engine.blend_pairs()), (2, 1));
    engine.note_on(42, 120.0, 0);
    render(&mut engine, 400);
    assert_eq!(engine.voices_of(40), 0);
    assert!(!engine.is_sounding(40));
    assert_eq!((engine.active_voices(), engine.blend_pairs()), (2, 0));
    // A release takes both voices too.
    let mut engine = engine_with(set, 0.3, 0.5, 0.0);
    engine.note_on(40, 50.0, 0);
    render(&mut engine, 100);
    engine.note_off(40, 0.0, 0);
    render(&mut engine, 48_000);
    assert_eq!((engine.active_voices(), engine.blend_pairs()), (0, 0));
    assert_eq!(engine.voices_of(40), 0);
}

#[test]
fn the_farther_voice_fades_out_without_a_step_above_the_notes_own() {
    let set = crate::comb_tests::comb_set();
    // Over the fade (0.3 s to 0.45 s) and well past it.
    let steps = |blend: f64| {
        let mut engine = engine_with(set.clone(), blend, 0.5, 0.0);
        max_step(&note(&mut engine, 55.0, 4_800, 40_000))
    };
    let own = steps(0.0).max(steps(f64::INFINITY));
    let fading = steps(0.3);
    assert!(fading <= 1.25 * own, "{fading} against {own}");
}

#[test]
fn note_on_and_render_allocate_nothing_with_pairs_and_steals() {
    let mut engine = Engine::new(
        three_layers(),
        Caps {
            polyphony: 8,
            ..Caps::default()
        },
        f64::from(RATE),
    );
    let (mut left, mut right) = (vec![0.0; 256], vec![0.0; 256]);
    engine.note_on(40, 50.0, 0);
    engine.render(&mut left, &mut right);
    let (allocs, frees) = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    for i in 0..30u8 {
        engine.note_on(36 + i, 45.0 + f64::from(i) * 2.0, usize::from(i));
        engine.render(&mut left, &mut right);
        engine.note_off(36 + i / 2, 0.0, 5);
        engine.render(&mut left, &mut right);
    }
    assert_eq!(alloc_counter::thread_alloc_count(), allocs);
    assert_eq!(alloc_counter::thread_free_count(), frees);
}

#[test]
fn two_blocks_split_anywhere_equal_one_block_bit_for_bit_with_a_pair_sounding_and_fading() {
    let set = three_layers();
    // A blend of 10 ms, then its 150 ms fade, inside the render.
    let play = |engine: &mut Engine| {
        engine.note_on(40, 55.0, 37);
        engine.note_on(47, 95.0, 150);
        engine.note_off(40, 0.0, 300);
        engine.note_on(52, 60.0, 400);
    };
    let mut whole = engine_with(set.clone(), 0.01, 0.5, 0.0);
    play(&mut whole);
    let (left, right) = render(&mut whole, 9000);
    for split in [
        1, 37, 150, 300, 301, 479, 480, 481, 999, 4000, 7679, 7680, 8999,
    ] {
        let mut halves = engine_with(set.clone(), 0.01, 0.5, 0.0);
        play(&mut halves);
        let (mut l, mut r) = render(&mut halves, split);
        let (l2, r2) = render(&mut halves, 9000 - split);
        l.extend(l2);
        r.extend(r2);
        assert!(l == left && r == right, "split at {split} differs");
    }
}

#[test]
fn a_tilt_does_not_change_the_notes_level() {
    // Two layers alike below the corner and 6 dB apart above it: the nearer voice at half a
    // gap is tilted by about 3 dB, which alone would add to its power.
    let take = |top: f64, phase: f64| {
        partials(
            RATE as usize,
            RATE,
            &[
                (500.0, 0.1, phase),
                (3000.0, 0.1 * top, phase),
                (4500.0, 0.08 * top, phase),
            ],
        )
    };
    let set = load_layers(
        RATE,
        &[30, 90],
        &["l0.wav", "l1.wav"],
        vec![take(1.0, 0.0), take(2.0, 1.5)],
    );
    let mut engine = engine_with(set, 0.0, 0.5, 0.0);
    let tilted = level_db(&note(&mut engine, 60.0, 0, 9600));
    let plain = level_db(&note(&mut engine, 30.0, 0, 9600));
    let law = 20.0 * f64::from(touch::level(60.0, 0.5) / touch::level(30.0, 0.5)).log10();
    assert!(
        (tilted - plain - law).abs() < 0.05,
        "{} against {law}",
        tilted - plain
    );
}

/// Two takes of the same twelve partials, the second a third of a cycle on from the first: the
/// waveforms correlate by exactly 0.5 (a unit cosine of 60 degrees per partial) and play at
/// one level.
fn correlated_pair() -> Arc<SoundSet> {
    let ph = phases(5, 12);
    let take = |shift: f64| {
        let parts: Vec<_> = (0..12)
            .map(|k| {
                (
                    250.0 * (k + 1) as f64,
                    0.2 / (k as f64 + 1.0),
                    ph[k] + shift,
                )
            })
            .collect();
        partials(RATE as usize, RATE, &parts)
    };
    let audio = vec![take(0.0), take(std::f64::consts::FRAC_PI_3)];
    load_layers(RATE, &[30, 110], &["c0.wav", "c1.wav"], audio)
}

/// The level in dB of 20 ms of the note from `from` frames.
fn window_db(x: &[f32], from: usize) -> f64 {
    level_db(&x[from..from + 960])
}

#[test]
fn a_correlated_pair_keeps_its_level_across_the_instant_its_fade_begins() {
    let mut engine = engine_with(correlated_pair(), 0.3, 0.5, 0.0);
    let out = note(&mut engine, 70.0, 0, 24_000);
    let begins = (0.3 * f64::from(RATE)) as usize;
    let step = window_db(&out, begins) - window_db(&out, begins - 960);
    assert!(
        step.abs() < 0.1,
        "a step of {step:.2} dB where the fade begins"
    );
}

#[test]
fn a_correlated_pairs_level_goes_over_its_fade_along_a_line_to_the_single_voices() {
    let mut engine = engine_with(correlated_pair(), 0.3, 0.5, 0.0);
    let out = note(&mut engine, 70.0, 0, 24_000);
    let (begins, fade) = (14_400usize, 7_200usize);
    // Windows are 20 ms long: each stands at its centre.
    let (c0, c1) = (begins - 480, begins + fade + 480);
    let (pair, single) = (window_db(&out, c0 - 480), window_db(&out, c1 - 480));
    for start in (begins - 480..=begins + fade).step_by(240) {
        let t = ((start + 480) - c0) as f64 / (c1 - c0) as f64;
        let line = pair + (single - pair) * t;
        let got = window_db(&out, start);
        assert!(
            (got - line).abs() < 0.5,
            "{start} frames in: {got:.2} dB against the line's {line:.2}"
        );
    }
}
