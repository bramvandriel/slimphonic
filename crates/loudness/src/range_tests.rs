use crate::meter_tests::{sequence, RATE};
use crate::{
    loudest_window, loudness_range, lufs, max_short_term, short_term, KWeighting, LoudnessMeter,
};

fn meter_of(segments: &[(f64, f64)]) -> LoudnessMeter {
    let mut meter = LoudnessMeter::new(RATE, 2);
    for chunk in sequence(segments).chunks(2 * 4001) {
        meter.push_interleaved(chunk);
    }
    meter
}

fn assert_near(name: &str, got: f64, want: f64, tolerance: f64) {
    println!("{name}: {got:.4} (want {want})");
    assert!((got - want).abs() <= tolerance, "{name}: {got}");
}

#[test]
fn lufs_of_zero_is_minus_infinity() {
    assert_eq!(lufs(0.0), f64::NEG_INFINITY);
    assert_eq!(lufs(-1.0), f64::NEG_INFINITY);
    assert!((lufs(1.0) + 0.691).abs() < 1e-12);
}

/// EBU Tech 3341, the short-term test signal: a 1 kHz stereo sine at
/// -23 LUFS reads -23.0 +- 0.1 LU once 3 s are in. (Case numbers of the
/// standard's table not confirmed against the PDF.)
#[test]
fn ebu_3341_short_term_of_a_23_lufs_sine() {
    let m = meter_of(&[(3.0, -23.0)]);
    assert_near("short-term", m.short_term_lufs(), -23.0, 0.1);
    assert_near("max", m.max_short_term_lufs(), -23.0, 0.1);
}

/// EBU Tech 3341, the level-step signal: the short-term value follows a
/// step 3 s later, the maximum keeps the loud part.
#[test]
fn ebu_3341_short_term_follows_a_level_step_and_the_max_remembers() {
    let m = meter_of(&[(10.0, -20.0), (10.0, -30.0)]);
    assert_near("short-term", m.short_term_lufs(), -30.0, 0.1);
    assert_near("max", m.max_short_term_lufs(), -20.0, 0.1);
}

#[test]
fn short_term_needs_three_seconds() {
    assert_eq!(
        meter_of(&[(2.9, -23.0)]).short_term_lufs(),
        f64::NEG_INFINITY
    );
    assert_eq!(short_term(&[1.0; 29]), f64::NEG_INFINITY);
    assert_eq!(max_short_term(&[1.0; 29]), f64::NEG_INFINITY);
}

#[test]
fn short_term_equals_the_meter_method() {
    let segments = [(4.0, -30.0), (5.0, -18.0)];
    let signal = sequence(&segments);
    let mut meter = LoudnessMeter::new(RATE, 2);
    meter.push_interleaved(&signal);
    // The 100 ms mean squares, worked out on the side.
    let mut filters = [KWeighting::new(RATE as f64), KWeighting::new(RATE as f64)];
    let step = (RATE / 10) as usize;
    let subs: Vec<f64> = signal
        .chunks_exact(2 * step)
        .map(|block| {
            let mut sums = [0.0f64; 2];
            for (i, &s) in block.iter().enumerate() {
                let k = filters[i % 2].process(s) as f64;
                sums[i % 2] += k * k;
            }
            (sums[0] + sums[1]) / step as f64
        })
        .collect();
    assert_eq!(subs.len(), 90);
    assert!((short_term(&subs) - meter.short_term_lufs()).abs() < 1e-9);
    assert!((max_short_term(&subs) - meter.max_short_term_lufs()).abs() < 1e-9);
    let (a, b) = (
        loudness_range(&subs).unwrap(),
        meter.loudness_range().unwrap(),
    );
    assert!((a - b).abs() < 1e-9);
}

/// The two-level signal of EBU Tech 3342: 20 s at -20 LUFS then 20 s at
/// -30 LUFS reads LRA 10 +- 1.
#[test]
fn two_levels_10_lu_apart_read_10() {
    let m = meter_of(&[(20.0, -20.0), (20.0, -30.0)]);
    assert_near("lra", m.loudness_range().unwrap(), 10.0, 1.0);
}

/// The same with the steps 5 LU apart.
#[test]
fn two_levels_5_lu_apart_read_5() {
    let m = meter_of(&[(20.0, -20.0), (20.0, -15.0)]);
    assert_near("lra", m.loudness_range().unwrap(), 5.0, 1.0);
}

/// -40 then -20 LUFS: the quiet half sits above the relative gate (about
/// -43 LUFS), so it counts and the range is 20 LU.
#[test]
fn two_levels_20_lu_apart_read_20() {
    let m = meter_of(&[(20.0, -40.0), (20.0, -20.0)]);
    assert_near("lra", m.loudness_range().unwrap(), 20.0, 1.0);
}

/// -50, -35, -20, -35, -50: the -50 parts fall under the relative gate,
/// the rest span 15 LU.
#[test]
fn the_relative_gate_drops_the_quietest_part() {
    let m = meter_of(&[
        (20.0, -50.0),
        (20.0, -35.0),
        (20.0, -20.0),
        (20.0, -35.0),
        (20.0, -50.0),
    ]);
    assert_near("lra", m.loudness_range().unwrap(), 15.0, 1.0);
}

#[test]
fn a_constant_level_has_no_range() {
    assert_near(
        "lra",
        meter_of(&[(10.0, -23.0)]).loudness_range().unwrap(),
        0.0,
        0.05,
    );
}

#[test]
fn loudness_range_needs_its_minimum_duration() {
    // One 3 s window is the least: 29 values have none.
    assert_eq!(loudness_range(&[1e-3; 29]), None);
    assert_eq!(loudness_range(&[1e-3; 30]), Some(0.0));
    // Everything under the absolute gate leaves nothing.
    assert_eq!(loudness_range(&[1e-9; 100]), None);
    assert_eq!(meter_of(&[(2.5, -23.0)]).loudness_range(), None);
}

#[test]
fn the_loudest_window_starts_where_the_loud_passage_does() {
    // 4 s quiet, 3 s loud, 4 s quiet: the loud window starts at frame 4 s.
    let m = meter_of(&[(4.0, -30.0), (3.0, -14.0), (4.0, -30.0)]);
    let start = m.loudest_window_frame().unwrap();
    assert!(
        start.abs_diff(4 * u64::from(RATE)) <= u64::from(RATE) / 10,
        "{start}"
    );
    assert_eq!(loudest_window(&[1.0; 29]), None);
    assert_eq!(meter_of(&[(2.5, -23.0)]).loudest_window_frame(), None);
}

#[test]
fn the_true_peak_is_placed_on_its_click() {
    let mut signal = vec![0.0f32; 2 * 20_000];
    signal[2 * 12_345] = 0.9;
    signal[2 * 12_345 + 1] = 0.9;
    let mut m = LoudnessMeter::new(RATE, 2);
    m.push_interleaved(&signal);
    m.push_interleaved(&[0.0; 2 * 12]);
    let at = m.true_peak_frame().unwrap();
    assert!(at.abs_diff(12_345) <= 1, "{at}");
    assert_eq!(LoudnessMeter::new(RATE, 2).true_peak_frame(), None);
}
