use super::*;
use crate::span_edit::SnapGrid;
use crate::GRID_OPTIONS;

const METERS: [TimeSignature; 4] = [
    TimeSignature::COMMON,
    TimeSignature::new(7, 8),
    TimeSignature::new(5, 4),
    TimeSignature::new(6, 8),
];

/// The sweep covers this many bars of every meter.
const BARS: u32 = 4;

/// How far an `f32` snap of a line may land from the `f64` line: a few
/// `f32` ulps at the beats swept, far below any grid step (1/12).
const F32_SLACK: f64 = 1e-5;

/// Every grid and bar line from 0 to `BARS` bars, ascending, computed
/// apart from `span_edit` so the tests check its lines, not reuse them.
fn every_line(division: u32, meter: TimeSignature) -> Vec<f64> {
    let bar = meter.quarters_per_bar();
    let last = bar * BARS as f64;
    let mut lines: Vec<f64> = (0..)
        .map(|k| k as f64 / division as f64)
        .take_while(|&line| line <= last)
        .chain((0..=BARS).map(|m| m as f64 * bar))
        .collect();
    lines.sort_by(f64::total_cmp);
    lines.dedup_by(|a, b| (*a - *b).abs() < 1e-9);
    lines
}

/// Beats to test `step_at` at: a dense sweep, every line, and just before
/// and after each line.
fn swept_beats(division: u32, meter: TimeSignature) -> Vec<f64> {
    let last = meter.quarters_per_bar() * BARS as f64;
    let mut beats: Vec<f64> = (0..)
        .map(|i| i as f64 / 97.0)
        .take_while(|&beat| beat < last)
        .collect();
    for line in every_line(division, meter) {
        beats.extend([line, line - 1e-9, line + 1e-9]);
    }
    beats.retain(|&beat| (0.0..last).contains(&beat));
    beats
}

#[test]
fn every_zone_edge_and_one_point_inside_each_zone_has_its_target_and_hold() {
    let table = [
        (0.0, Target::Step, false, "on the step: on target"),
        (0.2, Target::Step, false, "late for the step"),
        (
            1.0 / 3.0,
            Target::Centre,
            true,
            "the first third's edge: early for the centre",
        ),
        (0.4, Target::Centre, true, "early for the centre"),
        (0.5, Target::Centre, false, "on the centre: on target"),
        (0.6, Target::Centre, false, "late for the centre"),
        (
            2.0 / 3.0,
            Target::NextStep,
            true,
            "the last third's edge: early for the next step",
        ),
        (0.9, Target::NextStep, true, "early for the next step"),
    ];
    for (position, want_target, want_held, case) in table {
        assert_eq!(target(position), want_target, "{case}");
        assert_eq!(held(position), want_held, "{case}");
    }
    // Just inside each edge's lower zone.
    let below = |edge: f64| edge - 1e-12;
    assert_eq!(target(below(1.0 / 3.0)), Target::Step);
    assert!(!held(below(1.0 / 3.0)));
    assert_eq!(target(below(0.5)), Target::Centre);
    assert!(held(below(0.5)));
    assert_eq!(target(below(2.0 / 3.0)), Target::Centre);
    assert!(!held(below(2.0 / 3.0)));
    assert_eq!(target(below(1.0)), Target::NextStep);
    assert!(held(below(1.0)));
}

#[test]
fn a_step_runs_between_neighbouring_snap_lines_for_every_grid_in_four_meters() {
    for meter in METERS {
        for division in GRID_OPTIONS {
            let snap_grid = SnapGrid::new(division, meter);
            let lines = every_line(division, meter);
            for beat in swept_beats(division, meter) {
                let case = format!("1/{division} in {}/{} at {beat}", meter.num, meter.den);
                let (start, end) = step_at(beat, division, meter);
                assert!(start <= beat && beat < end, "{case}: step {start}..{end}");
                for edge in [start, end] {
                    let snapped = crate::span_edit::snap(edge as f32, snap_grid, true) as f64;
                    assert!(
                        (snapped - edge).abs() < F32_SLACK,
                        "{case}: {edge} is a snap line ({snapped})"
                    );
                }
                assert!(
                    !lines.iter().any(|&l| l > start + 1e-9 && l < end - 1e-9),
                    "{case}: no line inside {start}..{end}"
                );
            }
        }
    }
}

#[test]
fn consecutive_steps_tile_the_bars_with_no_gap_and_meet_every_line() {
    for meter in METERS {
        for division in GRID_OPTIONS {
            let case = format!("1/{division} in {}/{}", meter.num, meter.den);
            let lines = every_line(division, meter);
            let mut at = 0.0;
            let mut boundaries = vec![at];
            while at < *lines.last().unwrap() - 1e-9 {
                let (start, end) = step_at(at, division, meter);
                assert_eq!(
                    start, at,
                    "{case}: the next step starts where the last ended"
                );
                at = end;
                boundaries.push(at);
            }
            assert_eq!(boundaries.len(), lines.len(), "{case}");
            for (boundary, line) in boundaries.iter().zip(&lines) {
                assert!(
                    (boundary - line).abs() < 1e-9,
                    "{case}: {boundary} vs {line}"
                );
            }
        }
    }
}

#[test]
fn seven_eight_at_one_beat_has_a_half_step_before_the_bar_line_with_zones_of_its_own() {
    let meter = TimeSignature::new(7, 8);
    assert_eq!(step_at(2.9, 1, meter), (2.0, 3.0));
    assert_eq!(step_at(3.0, 1, meter), (3.0, 3.5), "the short step");
    assert_eq!(step_at(3.4, 1, meter), (3.0, 3.5));
    assert_eq!(
        step_at(3.5, 1, meter),
        (3.5, 4.0),
        "the next bar's first step"
    );
    assert_eq!(step_at(4.0, 1, meter), (4.0, 5.0));
    // Fractions of the half-beat step, not of a beat: 3.1 is a fifth in,
    // late for the step, where a whole beat's step would still be early.
    assert_eq!(position_in_step(3.25, 1, meter), 0.5, "the centre");
    let table = [
        (3.0, 3.0, false),
        (3.1, 3.0, false),
        (3.2, 3.25, true),
        (3.25, 3.25, false),
        (3.3, 3.25, false),
        (3.4, 3.5, true),
        (3.45, 3.5, true),
    ];
    for (beat, want, want_held) in table {
        assert_eq!(target_beat(beat, 1, meter), want, "at {beat}");
        assert_eq!(
            held(position_in_step(beat, 1, meter)),
            want_held,
            "at {beat}"
        );
    }
}

#[test]
fn strength_zero_keeps_the_start_half_goes_halfway_and_full_lands_on_the_target() {
    let meter = TimeSignature::COMMON;
    // A quarter grid: steps of 0.25 from 2.0, centre 2.125.
    let table = [
        (2.0 + 0.25 * 0.2, 2.0, "late for the step"),
        (2.0 + 0.25 * 0.4, 2.125, "early for the centre"),
        (2.0 + 0.25 * 0.6, 2.125, "late for the centre"),
        (2.0 + 0.25 * 0.9, 2.25, "early for the next step"),
    ];
    for (start, want_target, case) in table {
        assert_eq!(target_beat(start, 4, meter), want_target, "{case}");
        let at = |strength| recorded(start, 4, meter, strength);
        assert_eq!(at(0.0).to_bits(), start.to_bits(), "{case}: 0 % as played");
        assert_eq!(at(1.0), want_target, "{case}: 100 % on the target");
        let halfway = start + (want_target - start) / 2.0;
        assert!((at(0.5) - halfway).abs() < 1e-12, "{case}: 50 % halfway");
        for strength in [0.0, 0.5, 1.0] {
            let shift = recorded_shift(start, 4, meter, strength);
            assert_eq!(
                start + shift,
                at(strength),
                "{case}: the end moves as the start"
            );
        }
        assert_eq!(recorded_shift(start, 4, meter, 0.0), 0.0, "{case}");
    }
}

#[test]
fn a_target_on_the_step_end_is_handed_out_as_that_beat_for_the_loop_rule() {
    // A loop ending on bar 2 (beat 8): a key early for beat 8 targets 8
    // itself, which the callers map to the loop start.
    assert_eq!(target_beat(7.8, 1, TimeSignature::COMMON), 8.0);
    assert_eq!(recorded(7.8, 1, TimeSignature::COMMON, 1.0), 8.0);
}

#[test]
fn step_at_target_beat_and_recorded_allocate_nothing() {
    let meter = TimeSignature::new(7, 8);
    let before = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    let mut sum = 0.0;
    for i in 0..1000 {
        let beat = i as f64 * 0.013;
        let (start, end) = step_at(beat, 3, meter);
        sum += start + end + target_beat(beat, 3, meter) + recorded(beat, 3, meter, 0.5);
    }
    let after = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    assert_eq!(before, after);
    assert!(sum > 0.0);
}
