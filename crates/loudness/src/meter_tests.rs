use crate::meter::{LoudnessMeter, LUFS_OFFSET};
use std::f64::consts::PI;

pub(crate) const RATE: u32 = 48_000;

/// Linear amplitude of a 1 kHz stereo sine (both channels) that reads
/// `lufs`: the K-weighting is 0.698 dB up at 1 kHz.
pub(crate) fn amplitude_for(lufs: f64) -> f64 {
    10f64.powf((lufs - LUFS_OFFSET - 0.698) / 20.0)
}

/// Stereo 1 kHz sine segments `(seconds, LUFS)`, back to back.
pub(crate) fn sequence(segments: &[(f64, f64)]) -> Vec<f32> {
    let mut out = Vec::new();
    let mut n = 0u64;
    for &(seconds, lufs) in segments {
        let a = amplitude_for(lufs);
        for _ in 0..(seconds * RATE as f64).round() as u64 {
            let s = (a * (2.0 * PI * 1000.0 * n as f64 / RATE as f64).sin()) as f32;
            out.extend_from_slice(&[s, s]);
            n += 1;
        }
    }
    out
}

fn integrated(signal: &[f32]) -> f64 {
    let mut meter = LoudnessMeter::new(RATE, 2);
    // Odd chunk sizes: the result must not depend on them.
    for chunk in signal.chunks(2 * 3333) {
        meter.push_interleaved(chunk);
    }
    meter.integrated_lufs()
}

fn check(name: &str, got: f64, want: f64) {
    println!(
        "{name}: {got:.4} LUFS (want {want}), error {:+.4} LU",
        got - want
    );
    assert!((got - want).abs() <= 0.1, "{name}: {got}");
}

#[test]
fn ebu_3341_case_1_a_23_lufs_sine() {
    check("case 1", integrated(&sequence(&[(20.0, -23.0)])), -23.0);
}

#[test]
fn ebu_3341_case_2_a_33_lufs_sine() {
    check("case 2", integrated(&sequence(&[(20.0, -33.0)])), -33.0);
}

#[test]
fn ebu_3341_case_3_the_relative_gate_drops_the_quiet_edges() {
    let s = sequence(&[(10.0, -36.0), (60.0, -23.0), (10.0, -36.0)]);
    check("case 3", integrated(&s), -23.0);
}

#[test]
fn ebu_3341_case_4_both_gates_drop_the_quiet_parts() {
    let s = sequence(&[
        (10.0, -72.0),
        (10.0, -36.0),
        (60.0, -23.0),
        (10.0, -36.0),
        (10.0, -72.0),
    ]);
    check("case 4", integrated(&s), -23.0);
}

#[test]
fn ebu_3341_case_5_a_loud_part_between_two_quiet_ones_all_counts() {
    let s = sequence(&[(20.0, -26.0), (20.1, -20.0), (20.0, -26.0)]);
    check("case 5", integrated(&s), -23.0);
}

#[test]
fn rates_not_divisible_by_ten_keep_block_timing() {
    let rate = 44_105u32;
    let a = amplitude_for(-23.0);
    let mut meter = LoudnessMeter::new(rate, 2);
    let signal: Vec<f32> = (0..rate as u64 * 20)
        .flat_map(|n| {
            let s = (a * (2.0 * PI * 1000.0 * n as f64 / rate as f64).sin()) as f32;
            [s, s]
        })
        .collect();
    meter.push_interleaved(&signal);
    // 20 s of 100 ms steps, the first block after 400 ms.
    assert_eq!(meter.block_count(), 197);
    assert!((meter.integrated_lufs() + 23.0).abs() <= 0.1);
}

#[test]
fn silence_has_no_integrated_loudness() {
    let mut meter = LoudnessMeter::new(RATE, 2);
    meter.push_interleaved(&vec![0.0; 2 * RATE as usize * 2]);
    assert_eq!(meter.integrated_lufs(), f64::NEG_INFINITY);
    assert_eq!(meter.true_peak_dbtp(), f64::NEG_INFINITY);
}

/// A sine at `fs / divisor` with `phase` degrees, amplitude `amp`, plus a
/// few silent frames after it.
fn quarter_rate_sine(amp: f64, divisor: f64, phase_deg: f64) -> LoudnessMeter {
    let mut meter = LoudnessMeter::new(RATE, 1);
    let signal: Vec<f32> = (0..RATE)
        .map(|n| {
            let p = 2.0 * PI * n as f64 / divisor + phase_deg.to_radians();
            // A fade in and out: a sine that starts abruptly rings.
            let edge = n.min(RATE - 1 - n) as f64 / 2000.0;
            let fade = 0.5 - 0.5 * (PI * edge.min(1.0)).cos();
            (amp * fade * p.sin()) as f32
        })
        .collect();
    meter.push_interleaved(&signal);
    meter
}

/// BS.1770 Annex 2: at fs/4 and 45 degrees every sample sits 3 dB under
/// the sine's peak, which the oversampler finds.
#[test]
fn true_peak_finds_the_peak_between_the_samples() {
    let m = quarter_rate_sine(1.0, 4.0, 45.0);
    println!(
        "fs/4 at 45 deg, 0 dBFS sine: sample {:.3} dB, true {:.3} dBTP",
        m.sample_peak_db(),
        m.true_peak_dbtp()
    );
    assert!((m.sample_peak_db() + 3.01).abs() < 0.01);
    assert!(m.true_peak_dbtp().abs() < 0.05, "{}", m.true_peak_dbtp());
}

/// The same sine 3 dB hotter has all its samples at exactly 0 dBFS and
/// reads +3 dBTP.
#[test]
fn a_sine_with_samples_at_full_scale_reads_plus_3_dbtp() {
    let m = quarter_rate_sine(2f64.sqrt(), 4.0, 45.0);
    println!("true {:.3} dBTP", m.true_peak_dbtp());
    assert!(m.sample_peak_db().abs() < 0.01);
    assert!(
        (m.true_peak_dbtp() - 3.01).abs() < 0.05,
        "{}",
        m.true_peak_dbtp()
    );
}

#[test]
fn true_peak_of_a_sine_at_fs_over_6_and_60_degrees() {
    let m = quarter_rate_sine(1.0, 6.0, 60.0);
    assert!(m.sample_peak_db() < -1.0);
    assert!(m.true_peak_dbtp().abs() < 0.05, "{}", m.true_peak_dbtp());
}

#[test]
fn true_peak_never_reads_below_the_sample_peak() {
    let mut meter = LoudnessMeter::new(RATE, 2);
    let noise: Vec<f32> = (0..20_000u32)
        .map(|k| ((k.wrapping_mul(2_654_435_761) >> 8) % 2001) as f32 / 1000.0 - 1.0)
        .collect();
    meter.push_interleaved(&noise);
    assert!(meter.true_peak() >= meter.sample_peak() * 0.999);
}

/// True peak in dBTP of four fixed signals; the figures were recorded
/// before `TruePeak` became its own type.
fn pinned_signals() -> [f64; 4] {
    let tp = |m: &LoudnessMeter| m.true_peak_dbtp();
    let noise: Vec<f32> = (0..20_000u32)
        .map(|k| ((k.wrapping_mul(2_654_435_761) >> 8) % 2001) as f32 / 2000.0 - 0.5)
        .collect();
    let mut stereo = LoudnessMeter::new(RATE, 2);
    stereo.push_interleaved(&noise);
    let mut sine = LoudnessMeter::new(RATE, 2);
    sine.push_interleaved(&sequence(&[(3.0, -14.0)]));
    [
        tp(&quarter_rate_sine(0.8, 4.0, 45.0)),
        tp(&quarter_rate_sine(0.9, 3.7, 20.0)),
        tp(&stereo),
        tp(&sine),
    ]
}

#[test]
fn the_meter_true_peak_is_unchanged() {
    let got = pinned_signals();
    let want = [-1.937178989, -0.919664001, -4.729524136, -14.007000022];
    for (g, w) in got.iter().zip(want) {
        assert!((g - w).abs() < 0.01, "{got:?}");
    }
}
