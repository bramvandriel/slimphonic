//! The LFO -> Osc as the synth plays it (`lfo.rs`): independent of the
//! buffer size, replayed after a reset, a zero depth bit-identical to no
//! row, and each destination heard.

use super::test_support::{Ev, TestSynth};
use super::*;
use crate::lfo::OscTarget;

fn target_value(t: OscTarget) -> f64 {
    OscTarget::ALL.iter().position(|&x| x == t).unwrap() as f64
}

/// Osc 1 a sine alone, its row at `target` and `depth`, a 4 Hz sine LFO,
/// Retrig or Free, one held A3.
fn one_row(target: OscTarget, depth: f64, retrig: bool) -> Vec<Ev> {
    vec![
        Ev::Param(osc_wave(0), SINE_WAVE),
        Ev::Param(PARAM_OSC_LFO_RATE, 4.0),
        Ev::Param(PARAM_OSC_LFO_RETRIG, if retrig { 1.0 } else { 0.0 }),
        Ev::Param(osc_lfo_target(0), target_value(target)),
        Ev::Param(osc_lfo_depth(0), depth),
        Ev::On(57, 1.0),
    ]
}

/// Every row busy: Osc 1 Level, Osc 2 Pan, Osc 3 Fine (a unison stack),
/// a phase-in, a chord.
fn every_row(retrig: bool, shape: f64) -> Vec<Ev> {
    vec![
        Ev::Param(PARAM_OSC_LFO_JITTER, if retrig { 0.0 } else { 0.9 }),
        Ev::Param(osc_level(1), 0.6),
        Ev::Param(osc_level(2), 0.5),
        Ev::Param(PARAM_UNISON_VOICES, 3.0),
        Ev::Param(osc_freedom(0), 0.7),
        Ev::Param(PARAM_OSC_LFO_SHAPE, shape),
        Ev::Param(PARAM_OSC_LFO_RATE, 7.3),
        Ev::Param(PARAM_OSC_LFO_RETRIG, if retrig { 1.0 } else { 0.0 }),
        Ev::Param(PARAM_OSC_LFO_PHASE_IN, 150.0),
        Ev::Param(osc_lfo_target(0), target_value(OscTarget::Chaos)),
        Ev::Param(osc_lfo_depth(0), 70.0),
        Ev::Param(osc_lfo_target(1), target_value(OscTarget::Pan)),
        Ev::Param(osc_lfo_depth(1), -100.0),
        Ev::Param(osc_lfo_target(2), target_value(OscTarget::Fine)),
        Ev::Param(osc_lfo_depth(2), 60.0),
        Ev::On(48, 0.9),
        Ev::On(55, 0.9),
        Ev::On(64, 0.9),
    ]
}

/// The LFO runs on the voice's own grid and the Free cursor is read from
/// its last rate change: the same notes render the same at any buffer
/// size, Retrig and Free, smooth and stepped shapes.
#[test]
fn the_lfo_does_not_depend_on_the_buffer_size() {
    for (retrig, shape) in [(true, 0.0), (false, 0.0), (false, 4.0), (true, 5.0)] {
        let patch = every_row(retrig, shape);
        let reference = TestSynth::new().play(&patch, 24_000, 256);
        for block in [64, 1000] {
            assert!(
                TestSynth::new().play(&patch, 24_000, block) == reference,
                "retrig {retrig}, shape {shape}, block {block}"
            );
        }
    }
}

/// After a reset (the host's Stop) the shared Free cursor starts over:
/// the same notes play the same.
#[test]
fn reset_replays_the_lfo_exactly() {
    let patch = every_row(false, 4.0);
    let synth = TestSynth::new();
    let first = synth.play(&patch, 12_000, 256);
    synth.plugin().reset();
    assert!(synth.play(&patch, 12_000, 256) == first);
}

/// A row at depth 0 runs no modulation: bit for bit the patch without it.
#[test]
fn a_zero_depth_row_is_no_row() {
    let plain = TestSynth::new().play(&one_row(OscTarget::None, 0.0, true), 12_000, 256);
    for target in OscTarget::ALL {
        let row = TestSynth::new().play(&one_row(target, 0.0, true), 12_000, 256);
        assert!(row == plain, "{target:?} at depth 0");
    }
}

/// RMS per 10 ms window of the left channel.
fn window_rms(x: &[f32]) -> Vec<f64> {
    x.chunks(480)
        .map(|w| (w.iter().map(|&v| v as f64 * v as f64).sum::<f64>() / w.len() as f64).sqrt())
        .collect()
}

/// A Level row is a tremolo: the level swings down from the setting.
#[test]
fn a_level_row_swings_the_level() {
    let (l, _) = TestSynth::new().play(&one_row(OscTarget::Level, 100.0, true), 48_000, 256);
    let rms = window_rms(&l[9600..]);
    let (lo, hi) = rms
        .iter()
        .fold((f64::MAX, 0.0f64), |(a, b), &v| (a.min(v), b.max(v)));
    assert!(hi > 4.0 * lo, "level swing {lo:.4}..{hi:.4}");
}

/// A Pan row moves the sound between the channels.
#[test]
fn a_pan_row_moves_the_balance() {
    let (l, r) = TestSynth::new().play(&one_row(OscTarget::Pan, 100.0, true), 48_000, 256);
    let (rl, rr) = (window_rms(&l[9600..]), window_rms(&r[9600..]));
    let balance: Vec<f64> = rl.iter().zip(&rr).map(|(a, b)| a - b).collect();
    let (lo, hi) = balance
        .iter()
        .fold((f64::MAX, f64::MIN), |(a, b), &v| (a.min(v), b.max(v)));
    assert!(lo < -0.1 && hi > 0.1, "balance {lo:.3}..{hi:.3}");
}

/// A Fine row bends the pitch: the period measured per 50 ms window
/// moves by several per cent at depth 100 (±100 cents is ±6 %).
#[test]
fn a_fine_row_bends_the_pitch() {
    let (l, _) = TestSynth::new().play(&one_row(OscTarget::Fine, 100.0, true), 96_000, 256);
    let rates: Vec<f64> = l[9600..]
        .chunks(2400)
        .map(|w| w.windows(2).filter(|p| p[0] <= 0.0 && p[1] > 0.0).count() as f64)
        .collect();
    let (lo, hi) = rates
        .iter()
        .fold((f64::MAX, 0.0f64), |(a, b), &v| (a.min(v), b.max(v)));
    assert!(
        hi / lo > 1.05,
        "rising crossings per window {lo}..{hi} (A3 is 11 per 50 ms)"
    );
}

/// A Mod amount row moves the cross-mod: the FM'd Osc 2 sounds different
/// with it than without.
#[test]
fn a_mod_amount_row_moves_the_cross_mod() {
    let patch = |depth: f64| {
        vec![
            Ev::Param(osc_level(0), 0.0),
            Ev::Param(osc_level(1), 1.0),
            Ev::Param(mod_type(0), MOD_FM as f64),
            Ev::Param(mod_amount(0), 0.6),
            Ev::Param(osc_lfo_target(0), target_value(OscTarget::ModAmount)),
            Ev::Param(osc_lfo_depth(0), depth),
            Ev::On(57, 1.0),
        ]
    };
    let (a, _) = TestSynth::new().play(&patch(0.0), 24_000, 256);
    let (b, _) = TestSynth::new().play(&patch(100.0), 24_000, 256);
    let diff: f64 = a
        .iter()
        .zip(&b)
        .map(|(x, y)| ((x - y) as f64).powi(2))
        .sum();
    let power: f64 = a.iter().map(|&x| (x as f64).powi(2)).sum();
    assert!(10.0 * (diff / power).log10() > -20.0);
}
