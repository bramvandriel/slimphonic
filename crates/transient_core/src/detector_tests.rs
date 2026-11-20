//! The detector's attack reading of a kick-like hit after silence and in loops, measured on
//! the high band the way the shaper feeds it (crossover, 2 ms RMS, 1 ms / 3 ms attack pair).

use super::*;
use std::f32::consts::TAU;
use xorshift::XorShift64Star;

const SR: f32 = 48_000.0;

fn samples(ms: f32) -> usize {
    (ms * 0.001 * SR) as usize
}

/// A kick: a 120 -> 50 Hz sine sweep with a 20 ms click of noise on top, 300 ms long.
fn add_kick(x: &mut [f32], at: usize, rng: &mut XorShift64Star) {
    let mut phase = 0.0f32;
    for k in 0..samples(300.0) {
        let t = k as f32 / SR;
        phase += TAU * (50.0 + 70.0 * (-t / 0.02).exp()) / SR;
        let click = 0.5 * (rng.next_f32() * 2.0 - 1.0) * (-t / 0.002).exp();
        if let Some(v) = x.get_mut(at + k) {
            *v += 0.7 * phase.sin() * (-t / 0.09).exp() + click;
        }
    }
}

/// `hits` kicks `gap_ms` apart after `lead_ms` of digital silence, over a pad of amplitude
/// `pad` (0 for none).
fn kick_loop(lead_ms: f32, gap_ms: f32, hits: usize, pad: f32) -> Vec<f32> {
    let mut rng = XorShift64Star::new(0x4b1c);
    let n = samples(lead_ms + gap_ms * hits as f32 + 300.0);
    let mut x: Vec<f32> = (0..n).map(|_| pad * (rng.next_f32() * 2.0 - 1.0)).collect();
    for h in 0..hits {
        add_kick(&mut x, samples(lead_ms + gap_ms * h as f32), &mut rng);
    }
    x
}

/// The high band's attack_db after every hop, from a detector set as the plugin's default.
fn attack_trace(x: &[f32]) -> Vec<f32> {
    let hop_rate = SR / HOP as f32;
    let mut cross = crossover::Lr4Crossover::new(150.0, SR);
    let mut level = LevelHop::new(2.0, SR);
    let mut det = TransientDetector::new(1.0, 3.0, 150.0, hop_rate);
    x.iter()
        .filter_map(|&v| level.push(cross.split(v).1))
        .map(|db| det.process_hop(db).attack_db)
        .collect()
}

/// The largest attack_db of the hop range covering `len_ms` from `at_ms`.
fn peak(trace: &[f32], at_ms: f32, len_ms: f32) -> f32 {
    let (a, b) = (samples(at_ms) / HOP, samples(at_ms + len_ms) / HOP);
    trace[a..b.min(trace.len())]
        .iter()
        .fold(0.0, |m, &v| m.max(v))
}

fn hash(trace: &[f32]) -> u64 {
    trace.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, v| {
        (h ^ v.to_bits() as u64).wrapping_mul(0x100_0000_01b3)
    })
}

/// Peaks of the first `n` hits of a loop, each read over the 20 ms after its start.
fn hit_peaks(trace: &[f32], lead_ms: f32, gap_ms: f32, n: usize) -> Vec<f32> {
    (0..n)
        .map(|h| peak(trace, lead_ms + gap_ms * h as f32, 20.0))
        .collect()
}

/// Hashes taken on the detector before `MAX_RISE_DB` existed: a rise under the bound must
/// not move by a bit.
const EIGHTHS_HITS_2_ON: u64 = 0x0c3e5a77c471d93f;
const PAD_LOOP: u64 = 0x05f56b5561174b7d;

#[test]
fn the_first_hit_after_2_s_of_silence_reads_within_1_db_of_the_next_eighth_note_hit() {
    let t = attack_trace(&kick_loop(2000.0, 250.0, 16, 0.0));
    let peaks = hit_peaks(&t, 2000.0, 250.0, 4);
    assert!((peaks[0] - peaks[1]).abs() <= 1.0, "{peaks:?}");
}

#[test]
fn eighth_note_hits_2_to_16_are_bit_identical_to_the_detector_without_the_bound() {
    let t = attack_trace(&kick_loop(2000.0, 250.0, 16, 0.0));
    assert_eq!(hash(&t[samples(2250.0) / HOP..]), EIGHTHS_HITS_2_ON);
}

#[test]
fn quarter_note_hits_that_rose_39_db_now_rise_20_db_by_intent() {
    let t = attack_trace(&kick_loop(2000.0, 500.0, 16, 0.0));
    for (i, p) in hit_peaks(&t, 2000.0, 500.0, 16).iter().enumerate() {
        assert!((19.0..=20.5).contains(p), "hit {i}: {p}");
    }
}

#[test]
fn over_a_minus_60_db_noise_floor_every_hit_is_unchanged() {
    let t = attack_trace(&kick_loop(2000.0, 250.0, 16, 0.001));
    assert_eq!(hash(&t), PAD_LOOP);
}
