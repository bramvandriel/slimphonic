use crate::meter::{LoudnessMeter, LUFS_OFFSET};
use crate::{lufs, SubBlocks};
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

/// True peak in dBTP of four fixed signals.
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
fn the_meter_true_peak_of_four_fixed_signals_is_pinned_for_the_8x24_detector() {
    let got = pinned_signals();
    let want = [-1.937776258, -0.914777291, -4.312140119, -14.007000022];
    for (g, w) in got.iter().zip(want) {
        assert!((g - w).abs() < 0.01, "{got:?}");
    }
}

/// The list form of the gated readings, straight from the standards' text: every block kept.
fn list_form(signal: &[f32]) -> (f64, Option<f64>, f64) {
    let mut sub_blocks = SubBlocks::new(2, RATE);
    let subs: Vec<f64> = signal
        .as_chunks::<2>()
        .0
        .iter()
        .filter_map(|frame| sub_blocks.push_frame(frame))
        .collect();
    let gated = |blocks: Vec<f64>, relative_lu: f64| -> Vec<f64> {
        let levels: Vec<f64> = blocks.into_iter().filter(|&z| lufs(z) > -70.0).collect();
        let mean = levels.iter().sum::<f64>() / levels.len().max(1) as f64;
        levels
            .into_iter()
            .filter(|&z| lufs(z) > lufs(mean) + relative_lu)
            .collect()
    };
    let max_short_term = lufs(
        subs.windows(30)
            .map(|w| w.iter().sum::<f64>() / 30.0)
            .fold(0.0, f64::max),
    );
    let mean_of = |zs: &[f64]| lufs(zs.iter().sum::<f64>() / zs.len() as f64);
    let blocks = gated(
        subs.windows(4)
            .map(|w| w.iter().sum::<f64>() / 4.0)
            .collect(),
        -10.0,
    );
    let windows = gated(
        subs.windows(30)
            .map(|w| w.iter().sum::<f64>() / 30.0)
            .collect(),
        -20.0,
    );
    let mut levels: Vec<f64> = windows.into_iter().map(lufs).collect();
    levels.sort_by(f64::total_cmp);
    let at = |p: f64| levels[(p * (levels.len() - 1) as f64).round() as usize];
    (
        mean_of(&blocks),
        (!levels.is_empty()).then(|| at(0.95) - at(0.10)),
        max_short_term,
    )
}

#[test]
fn integrated_max_short_term_and_range_match_the_list_form_within_their_bins() {
    let signals: [&[(f64, f64)]; 5] = [
        &[(20.0, -23.0)],
        &[
            (5.0, -24.0),
            (5.0, -23.63),
            (5.0, -23.26),
            (5.0, -22.89),
            (5.0, -22.52),
        ],
        &[(12.0, -45.0), (12.0, -14.0)],
        &[(6.0, -90.0), (12.0, -23.0)],
        &[
            (8.0, -45.0),
            (8.0, -30.0),
            (8.0, -20.0),
            (8.0, -12.0),
            (8.0, -26.0),
        ],
    ];
    for segments in signals {
        let signal = sequence(segments);
        let mut meter = LoudnessMeter::new(RATE, 2);
        meter.push_interleaved(&signal);
        let (integrated, range, max_short_term) = list_form(&signal);
        let drift = (meter.integrated_lufs() - integrated).abs();
        println!("{segments:?}: integrated off by {drift:.4} LU");
        assert!(drift <= 0.01, "{segments:?}: {drift}");
        let (got, want) = (meter.loudness_range().unwrap(), range.unwrap());
        println!("{segments:?}: range off by {:.4} LU", (got - want).abs());
        assert!(
            (got - want).abs() <= 0.2,
            "{segments:?}: {got} against {want}"
        );
        assert!((meter.max_short_term_lufs() - max_short_term).abs() < 1e-9);
    }
}

#[test]
fn uncounted_audio_moves_the_windows_and_leaves_the_integrated_readings_as_if_never_fed() {
    // The switches fall in the middle of a 100 ms sub-block (4.05 s off, 5.55 s on), and the
    // uncounted stretch is loud, so a leak into a counted block, window or peak shows. A
    // sub-block is counted only when counting was on at its open and its close, so the meter
    // drops the two straddling sub-blocks; the reference gets the same audio and switches at the
    // whole sub-block boundaries around them (4.0 s, 5.6 s), so the equality is exact.
    // A plain meter fed only the audio before the first cut sub-block anchors both: while
    // counting is off the integrated reading is exactly what that meter shows. The second
    // table turns counting off and on again inside one sub-block (4.02 s, 4.06 s).
    let frames = |seconds: f64| (seconds * RATE as f64).round() as usize * 2;
    let stream = sequence(&[(4.05, -23.0), (1.5, -10.0), (5.0, -18.0)]);
    let mut before = LoudnessMeter::new(RATE, 2);
    before.push_interleaved(&stream[..frames(4.0)]);
    let long_stop = [
        (4.0, true, false),
        (4.05, false, false),
        (5.55, true, false),
        (5.6, true, true),
        (10.55, true, true),
    ];
    let short_stop = [
        (4.0, true, false),
        (4.02, false, false),
        (4.06, true, false),
        (4.1, true, true),
        (10.55, true, true),
    ];
    for steps in [long_stop, short_stop] {
        let mut meter = LoudnessMeter::new(RATE, 2);
        let mut reference = LoudnessMeter::new(RATE, 2);
        let mut fed = 0;
        for (to, meter_counts, reference_counts) in steps {
            let end = frames(to);
            meter.push_interleaved(&stream[fed..end]);
            reference.push_interleaved(&stream[fed..end]);
            fed = end;
            if to == 5.55 {
                assert!(
                    (meter.momentary_lufs().unwrap() + 10.0).abs() < 0.1,
                    "the window moved"
                );
                assert_eq!(meter.integrated_lufs(), before.integrated_lufs());
            }
            meter.set_counting(meter_counts);
            reference.set_counting(reference_counts);
        }
        assert_eq!(meter.integrated_lufs(), reference.integrated_lufs());
        assert_eq!(meter.loudness_range(), reference.loudness_range());
        assert_eq!(meter.max_short_term_lufs(), reference.max_short_term_lufs());
        assert_eq!(
            meter.loudest_window_frame(),
            reference.loudest_window_frame()
        );
        assert_eq!(meter.true_peak(), reference.true_peak());
        assert_eq!(meter.sample_peak(), reference.sample_peak());
    }
}
