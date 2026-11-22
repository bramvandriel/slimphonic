//! The comb of two unrelated takes: why a blend ends after `blend_secs`.

use crate::test_support::{load_layers, partials, phases, render};
use crate::{touch, Caps, Engine, SoundSet};
use std::sync::Arc;

const RATE: u32 = 48_000;
const PARTIALS: usize = 20;
const F0: f64 = 200.0;
const AMP: f64 = 0.02;

/// Two takes of one 20-partial tone (the same frequencies and levels, seeded random phases),
/// layer centres 40 and 80.
pub fn comb_set() -> Arc<SoundSet> {
    let take = |seed| {
        let ph = phases(seed, PARTIALS);
        let parts: Vec<_> = (0..PARTIALS)
            .map(|k| (F0 * (k + 1) as f64, AMP, ph[k]))
            .collect();
        partials(RATE as usize, RATE, &parts)
    };
    load_layers(RATE, &[40, 80], &["a.wav", "b.wav"], vec![take(3), take(4)])
}

fn engine(set: &Arc<SoundSet>, blend_secs: f64) -> Engine {
    let mut engine = Engine::new(set.clone(), Caps::default(), f64::from(RATE));
    engine.set_blend_secs(blend_secs);
    engine
}

/// The level in dB of each partial over 0.5 s to 0.9 s of the note (whole cycles of every
/// partial, so each is read exactly by projection), the played velocity's law divided out.
fn partial_levels(engine: &mut Engine, velocity: f64) -> Vec<f64> {
    engine.reset();
    engine.note_on(40, velocity, 0);
    let (left, _) = render(engine, 43_200);
    let window = &left[24_000..];
    let law = f64::from(touch::level(velocity, 0.5));
    (0..PARTIALS)
        .map(|k| {
            let w = std::f64::consts::TAU * F0 * (k + 1) as f64 / f64::from(RATE);
            let (mut re, mut im) = (0.0, 0.0);
            for (i, &s) in window.iter().enumerate() {
                let phase = w * (i + 24_000) as f64;
                re += f64::from(s) * phase.cos();
                im += f64::from(s) * phase.sin();
            }
            let amplitude = 2.0 * (re * re + im * im).sqrt() / window.len() as f64 / law;
            20.0 * amplitude.log10()
        })
        .collect()
}

fn largest_deviation(levels: &[f64], reference: &[f64]) -> f64 {
    levels
        .iter()
        .zip(reference)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f64::max)
}

#[test]
fn a_blend_that_never_ends_combs_some_partial_by_over_1_db_and_a_finite_one_leaves_the_nearer_take_alone(
) {
    let set = comb_set();
    // Each take alone (a velocity at its own centre plays that layer only).
    let near_alone = partial_levels(&mut engine(&set, 0.0), 55.0);
    let first = partial_levels(&mut engine(&set, 0.0), 40.0);
    let second = partial_levels(&mut engine(&set, 0.0), 80.0);
    let power_mean: Vec<f64> = first
        .iter()
        .zip(&second)
        .map(|(a, b)| 10.0 * (0.5 * (10f64.powf(a / 10.0) + 10f64.powf(b / 10.0))).log10())
        .collect();

    // Velocity 60 is halfway: equal weights for ever.
    let forever = partial_levels(&mut engine(&set, f64::INFINITY), 60.0);
    let comb = largest_deviation(&forever, &power_mean);
    // Velocity 55 is nearer layer 0: 0.3 s of blend and its fade are over by 0.5 s.
    let finite = partial_levels(&mut engine(&set, 0.3), 55.0);
    let alone = largest_deviation(&finite, &near_alone);
    let zero = partial_levels(&mut engine(&set, 0.0), 60.0);
    println!(
        "comb: blend forever, partial off the takes' power mean by up to {comb:.2} dB; blend 0.3 s \
         after 0.5 s: up to {alone:.3} dB off the nearer take alone; blend 0: {:.3} dB off the nearer take",
        largest_deviation(&zero, &first)
    );
    assert!(comb > 1.0, "the comb is real: {comb:.2} dB");
    assert!(alone < 0.5, "after the blend: {alone:.3} dB");
}
