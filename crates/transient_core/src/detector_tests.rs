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
    attack_trace_resetting(x, usize::MAX)
}

/// `attack_trace` with the level and the detector reset at sample `reset_at`.
fn attack_trace_resetting(x: &[f32], reset_at: usize) -> Vec<f32> {
    let hop_rate = SR / HOP as f32;
    let mut cross = crossover::Lr4Crossover::new(150.0, SR);
    let mut level = LevelHop::new(2.0, SR);
    let mut det = TransientDetector::new(1.0, 3.0, 150.0, hop_rate);
    let mut trace = Vec::new();
    for (i, &v) in x.iter().enumerate() {
        if i == reset_at {
            level.reset();
            det.reset();
        }
        if let Some(db) = level.push(cross.split(v).1) {
            trace.push(det.process_hop(db).attack_db);
        }
    }
    trace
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
fn quarter_note_hits_that_rose_39_db_now_rise_at_most_20_db_by_intent() {
    let t = attack_trace(&kick_loop(2000.0, 500.0, 16, 0.0));
    for (i, p) in hit_peaks(&t, 2000.0, 500.0, 16).iter().enumerate() {
        assert!((17.5..=19.5).contains(p), "hit {i}: {p}");
    }
}

#[test]
fn over_a_minus_60_db_noise_floor_every_hit_is_unchanged_by_the_bound_and_the_hold() {
    let t = attack_trace(&kick_loop(2000.0, 250.0, 16, 0.001));
    assert_eq!(hash(&t), PAD_LOOP);
}

/// Kicks at 250 ms, then (after `gap_ms` of digital silence) one more: its peak and the peak
/// of the second kick of an eighths loop.
fn peak_after_silence(gap_ms: f32) -> f32 {
    let mut rng = XorShift64Star::new(0x4b1c);
    let mut x = vec![0.0f32; samples(500.0 + gap_ms + 300.0)];
    add_kick(&mut x, samples(200.0), &mut rng);
    add_kick(&mut x, samples(500.0 + gap_ms), &mut rng);
    peak(&attack_trace(&x), 500.0 + gap_ms, 20.0)
}

#[test]
fn a_hit_after_1_5_and_30_s_of_silence_reads_like_the_hit_after_a_short_break() {
    // 250 ms gaps: the high band is under the floor well before the next hit.
    let short = peak_after_silence(250.0);
    for gap in [1000.0, 5000.0, 30000.0] {
        let p = peak_after_silence(gap);
        assert!((p - short).abs() <= 0.5, "{gap} ms: {p} against {short}");
    }
}

#[test]
fn a_tail_fading_through_the_floor_makes_no_jump_in_the_attack_reading() {
    // A kick, then 3 s of a pure decay from about -40 dB through -85 dB.
    let mut rng = XorShift64Star::new(0x4b1c);
    let mut x = vec![0.0f32; samples(3300.0)];
    add_kick(&mut x, 0, &mut rng);
    for (k, v) in x.iter_mut().enumerate().skip(samples(300.0)) {
        let t = (k - samples(300.0)) as f32 / SR;
        *v += 0.01 * (-t / 0.4).exp() * (TAU * 3000.0 * k as f32 / SR).sin();
    }
    let t = attack_trace(&x);
    let from = samples(400.0) / HOP;
    let worst = t[from..]
        .windows(2)
        .fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()));
    assert!(worst <= 0.5, "{worst}");
}

#[test]
fn a_reset_in_the_middle_of_audio_reads_the_next_hit_like_the_start() {
    let mut rng = XorShift64Star::new(0x4b1c);
    let mut x = vec![0.0f32; samples(2000.0)];
    add_kick(&mut x, samples(200.0), &mut rng);
    add_kick(&mut x, samples(1000.0), &mut rng);
    let fresh = peak(&attack_trace(&x), 200.0, 20.0);
    let reset = peak(&attack_trace_resetting(&x, samples(800.0)), 1000.0, 20.0);
    assert!((fresh - reset).abs() <= 0.5, "{fresh} against {reset}");
    // A detector that held still reads the same hit a little lower (it starts above -120 dB,
    // not on the bound): the difference stays within the bound's 1 dB deadband.
    let held = peak(&attack_trace(&x), 1000.0, 20.0);
    assert!((held - reset).abs() <= 1.1, "{held} against {reset}");
}

fn shape(params: ShaperParams, x: &[f32]) -> Vec<f32> {
    let mut shaper = TransientShaper::new(SR);
    shaper.set_params(&params);
    let (mut l, mut r) = (x.to_vec(), x.to_vec());
    for (cl, cr) in l.chunks_mut(HOP).zip(r.chunks_mut(HOP)) {
        shaper.process_stereo(cl, cr);
    }
    l
}

/// The plugin's defaults with the stages the test names; Link is off so every gain stands
/// alone.
fn params(attack: f32, sustain: f32, low: f32) -> ShaperParams {
    ShaperParams {
        attack_pct: attack,
        sustain_pct: sustain,
        low_pct: low,
        link: false,
        ..ShaperParams::default()
    }
}

/// The output's content below the 150 Hz split, peak over 40 ms from the first hit.
fn low_band_peak(out: &[f32], hit_ms: f32) -> f32 {
    let mut cross = crossover::Lr4Crossover::new(150.0, SR);
    let low: Vec<f32> = out.iter().map(|&v| cross.split(v).0).collect();
    let at = samples(hit_ms);
    low[at..at + samples(40.0)]
        .iter()
        .fold(0.0, |m, v| m.max(v.abs()))
}

fn low_band_hit_gain_db(attack: f32, low: f32) -> f32 {
    let x = kick_loop(1000.0, 250.0, 8, 0.0);
    let shaped = low_band_peak(&shape(params(attack, 0.0, low), &x), 1000.0);
    let flat = low_band_peak(&shape(params(0.0, 0.0, low), &x), 1000.0);
    20.0 * (shaped / flat).log10()
}

/// Hashes of `shape(params(a, s, 0.0), kick_loop(1000, 250, 8, 0))` taken before the high
/// band's attack drove the low band: at Low 0 the low band has no gain at all.
const LOW_0_HASHES: [(f32, f32, bool, u64); 8] = [
    (100.0, 0.0, false, 0x1cfe73faa1a2ce7d),
    (100.0, 0.0, true, 0xc9b1a179654249d7),
    (0.0, 100.0, false, 0x178d3097c953792d),
    (0.0, 100.0, true, 0x3333a3e6d98f3db0),
    (100.0, 100.0, false, 0x703a2c75956568d0),
    (100.0, 100.0, true, 0x69b09d9c31e5471d),
    (-100.0, 50.0, false, 0x8a1d4a1a500101b5),
    (-100.0, 50.0, true, 0x4ced2772c9befd98),
];

#[test]
fn at_low_band_share_0_the_output_is_bit_identical_to_before_the_low_band_took_hits() {
    let x = kick_loop(1000.0, 250.0, 8, 0.0);
    for (a, s, link, expected) in LOW_0_HASHES {
        let q = ShaperParams {
            link,
            ..params(a, s, 0.0)
        };
        assert_eq!(
            hash(&shape(q, &x)),
            expected,
            "attack {a}, sustain {s}, link {link}"
        );
    }
}

#[test]
fn at_the_default_share_a_kicks_low_band_rises_at_the_hit() {
    let default = low_band_hit_gain_db(100.0, ShaperParams::default().low_pct);
    let full = low_band_hit_gain_db(100.0, 100.0);
    eprintln!(
        "default {default} full {full} none {}",
        low_band_hit_gain_db(100.0, 0.0)
    );
    assert!(default > 1.0, "{default}");
    assert!(full > default, "{full} against {default}");
    // Left over at share 0: the high band's boost leaking into the low content of the output.
    assert!(low_band_hit_gain_db(100.0, 0.0).abs() < 0.5);
}

#[test]
fn a_negative_transient_gain_softens_the_low_bands_hit_too() {
    let softened = low_band_hit_gain_db(-100.0, 60.0);
    assert!(softened < -0.2, "{softened}");
}

#[test]
fn at_share_1_the_low_bands_attack_gain_is_the_high_bands_at_every_hop() {
    let x = kick_loop(1000.0, 250.0, 8, 0.0);
    let mut shaper = TransientShaper::new(SR);
    shaper.set_params(&params(80.0, 0.0, 100.0));
    let (mut l, mut r) = (x.clone(), x);
    let mut moved = 0;
    for (cl, cr) in l.chunks_mut(HOP).zip(r.chunks_mut(HOP)) {
        shaper.process_stereo(cl, cr);
        let (low, high) = shaper.band_gains();
        assert_eq!(low.to_bits(), high.to_bits());
        moved += (high != 1.0) as usize;
    }
    assert!(moved > 100, "{moved}");
}

#[test]
fn the_meter_reads_the_high_band_whatever_the_low_band_share() {
    let x = kick_loop(1000.0, 250.0, 8, 0.0);
    let peak_for = |low: f32| {
        let mut shaper = TransientShaper::new(SR);
        shaper.set_params(&params(100.0, 0.0, low));
        let (mut l, mut r) = (x.clone(), x.clone());
        let mut peak = 0.0f32;
        for (cl, cr) in l.chunks_mut(HOP).zip(r.chunks_mut(HOP)) {
            shaper.process_stereo(cl, cr);
            peak = peak.max(shaper.take_shaping_peak_db());
        }
        peak
    };
    assert_eq!(peak_for(0.0).to_bits(), peak_for(100.0).to_bits());
    assert!(peak_for(0.0) > 5.0);
}

/// Writes the listening files for the low band's share of the hits into
/// `~/.cache/slimphonic/live/shaper-listen/` (`LISTEN_TAG` names the build: before, after).
#[test]
#[ignore]
fn write_shaper_listening_files() {
    let tag = std::env::var("LISTEN_TAG").unwrap_or_else(|_| "after".into());
    let dir = std::path::PathBuf::from(std::env::var("HOME").unwrap())
        .join(".cache/slimphonic/live/shaper-listen");
    std::fs::create_dir_all(&dir).unwrap();
    let x = kick_loop(1000.0, 250.0, 8, 0.0);
    let write = |name: String, y: &[f32]| {
        let stereo: Vec<f32> = y.iter().flat_map(|&v| [v, v]).collect();
        wav_writer::write_wav_f32(&dir.join(name), 2, SR as u32, &stereo).unwrap();
    };
    write("dry.wav".into(), &x);
    for (name, low) in [("default", 60.0), ("share0", 0.0), ("share100", 100.0)] {
        let q = ShaperParams {
            link: true,
            ..params(70.0, 0.0, low)
        };
        write(format!("{tag}_{name}.wav"), &shape(q, &x));
    }
}
