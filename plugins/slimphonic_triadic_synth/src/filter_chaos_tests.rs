//! Filter Chaos as the synth plays it (`filter_chaos.rs`): heard, the
//! same at any buffer size, self-oscillating at the top of Resonance once
//! fed, bounded, and silent until fed.

use super::plugin_tests::{new_synth, param};
use super::*;
use clap_test_host::{EventList, TimedEvent};

const FS: f64 = 48_000.0;

/// A saw through the LP at 1 kHz, Resonance `res`, Filter Chaos `chaos`,
/// a held A3.
fn saw_lp(res: f64, chaos: f64) -> Vec<TimedEvent> {
    vec![
        param(PARAM_FILTER_TYPE, 1.0),
        param(PARAM_FILTER_CUTOFF, 1000.0),
        param(PARAM_FILTER_RESONANCE, res),
        param(PARAM_FILTER_CHAOS, chaos),
        param(osc_env(0, ENV_SUSTAIN), 1.0),
        TimedEvent::On(0, 57, 1.0),
    ]
}

fn energy(x: &[f32]) -> f64 {
    x.iter().map(|&v| v as f64 * v as f64).sum()
}

#[test]
fn filter_chaos_is_heard() {
    let (clean, _) = new_synth().render(&saw_lp(60.0, 0.0), 24_000, 256);
    let (chaos, _) = new_synth().render(&saw_lp(60.0, 0.8), 24_000, 256);
    let diff: Vec<f32> = clean.iter().zip(&chaos).map(|(a, b)| a - b).collect();
    let db = 10.0 * (energy(&diff) / energy(&clean)).log10();
    assert!(db > -40.0, "Filter Chaos 0.8 only {db:.1} dB from 0");
}

/// The drift steps per frame from the note, never per block.
#[test]
fn filter_chaos_does_not_depend_on_the_buffer_size() {
    let patch = saw_lp(90.0, 1.0);
    let reference = new_synth().render(&patch, 24_000, 256);
    for block in [64, 1000] {
        assert!(
            new_synth().render(&patch, 24_000, block) == reference,
            "block {block}"
        );
    }
}

/// `frames` after feeding the filter: the saw sounds for 50 ms, then its
/// Level goes to 0 while the note is held.
fn fed_then_quiet(chaos: f64, frames: usize) -> Vec<f32> {
    let synth = new_synth();
    let feed = 2400;
    let (mut l, mut r) = (vec![0.0f32; feed], vec![0.0f32; feed]);
    synth.process_events(None, &mut l, &mut r, &EventList::new(&saw_lp(100.0, chaos)));
    let quiet = [param(osc_level(0), 0.0)];
    let (mut out, _) = synth.render(&quiet, frames, 256);
    out.drain(..4800);
    out
}

/// At Resonance 100 with Filter Chaos at 1 a fed filter sings on alone at
/// its cutoff (rising zero crossings at about 1 kHz, give or take the
/// note's slop and the drift's reach), bounded and without DC; at Filter
/// Chaos 0 it dies away.
#[test]
fn a_fed_filter_self_oscillates_at_its_cutoff_and_stays_bounded() {
    let ring = fed_then_quiet(1.0, 48_000);
    let peak = ring.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    assert!(peak.is_finite() && peak > 0.01 && peak < 4.0, "peak {peak}");
    let crossings = ring
        .windows(2)
        .filter(|w| w[0] <= 0.0 && w[1] > 0.0)
        .count() as f64;
    let hz = crossings / (ring.len() as f64 / FS);
    let k = &crate::filter_chaos::FILTER_CALIBRATION;
    let reach = k.cutoff_slop.at(1.0) + 2.5 * k.cutoff_drift.at(1.0);
    assert!((hz / 1000.0 - 1.0).abs() < reach, "rings at {hz:.0} Hz");
    let mean = ring.iter().map(|&v| v as f64).sum::<f64>() / ring.len() as f64;
    assert!(mean.abs() < 0.05 * peak as f64, "DC {mean}");
    let clean = fed_then_quiet(0.0, 48_000);
    let tail = &clean[clean.len() - 4800..];
    assert!(
        energy(tail) < 1e-6 * energy(&ring),
        "the clean filter rang on"
    );
}

/// Nothing fed, nothing heard: with every Level at 0 the self-oscillating
/// filter stays silent (Bram, 2026-11-03).
#[test]
fn an_unfed_filter_stays_silent() {
    let mut patch = saw_lp(100.0, 1.0);
    patch.insert(0, param(osc_level(0), 0.0));
    let (l, r) = new_synth().render(&patch, 24_000, 256);
    assert!(l.iter().chain(&r).all(|&v| v == 0.0));
}
