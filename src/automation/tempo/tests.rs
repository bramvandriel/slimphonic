use super::*;
use crate::automation::AutomationPoint;
use crate::tempo_map::MAX_SEGMENTS;

fn points(list: &[(f32, f32)]) -> Vec<AutomationPoint> {
    list.iter()
        .enumerate()
        .map(|(i, &(time_beats, value))| AutomationPoint {
            id: i as u64 + 1,
            time_beats,
            value,
            tension: 0.0,
        })
        .collect()
}

/// A clip at song beat `start`, `length` long, with clip-relative points.
fn clip(start: f32, length: f32, list: &[(f32, f32)]) -> PlacedAutomationClip {
    PlacedAutomationClip::placed(start, 0.0, length, points(list).into())
}

/// A clip holding one axis value for its whole length.
fn level(start: f32, length: f32, percent: f32) -> PlacedAutomationClip {
    clip(start, length, &[(0.0, percent), (length, percent)])
}

fn bpm_percent(bpm: f32) -> f32 {
    percent_of_bpm(bpm)
}

fn row(tempo: Vec<PlacedAutomationClip>, adjustments: Vec<PlacedAutomationClip>) -> PlacedTempoRow {
    PlacedTempoRow::new(tempo, adjustments)
}

#[test]
fn the_axes_map_a_percent_to_a_bpm_and_a_factor_and_back() {
    assert_eq!(bpm_of_percent(0.0), 40.0);
    assert_eq!(bpm_of_percent(100.0), 300.0);
    assert_eq!(bpm_of_percent(50.0), 170.0);
    for bpm in [40.0, 87.5, 120.0, 300.0] {
        assert!(
            (bpm_of_percent(percent_of_bpm(bpm)) - bpm).abs() < 1e-3,
            "{bpm}"
        );
    }
    assert_eq!(factor_of_percent(50.0), 1.0);
    assert_eq!(factor_of_percent(0.0), 0.5);
    assert_eq!(factor_of_percent(100.0), 2.0);
    for factor in [0.5, 0.7, 1.0, 1.3, 2.0] {
        assert!(
            (factor_of_percent(percent_of_factor(factor)) - factor).abs() < 1e-5,
            "{factor}"
        );
    }
}

#[test]
fn the_start_tempo_plays_before_the_first_clip_and_with_no_clips() {
    assert_eq!(evaluate_tempo_row(&row(vec![], vec![]), 123.0, 5.0), 123.0);
    let r = row(vec![level(8.0, 4.0, bpm_percent(90.0))], vec![]);
    assert_eq!(evaluate_tempo_row(&r, 123.0, 7.9), 123.0);
    assert!((evaluate_tempo_row(&r, 123.0, 8.0) - 90.0).abs() < 1e-3);
}

#[test]
fn a_tempo_clip_plays_its_line_and_its_last_value_holds_after_it() {
    let r = row(
        vec![clip(
            4.0,
            4.0,
            &[(0.0, bpm_percent(100.0)), (4.0, bpm_percent(200.0))],
        )],
        vec![],
    );
    assert!((evaluate_tempo_row(&r, 120.0, 6.0) - 150.0).abs() < 1e-3);
    for beat in [8.0, 20.0, 1000.0] {
        assert!(
            (evaluate_tempo_row(&r, 120.0, beat) - 200.0).abs() < 1e-3,
            "{beat}"
        );
    }
}

#[test]
fn overlapping_tempo_clips_crossfade() {
    let r = row(
        vec![
            level(0.0, 8.0, bpm_percent(100.0)),
            level(4.0, 8.0, bpm_percent(200.0)),
        ],
        vec![],
    );
    assert!((evaluate_tempo_row(&r, 120.0, 2.0) - 100.0).abs() < 1e-3);
    assert!(
        (evaluate_tempo_row(&r, 120.0, 6.0) - 150.0).abs() < 1e-3,
        "mid-overlap"
    );
    assert!((evaluate_tempo_row(&r, 120.0, 10.0) - 200.0).abs() < 1e-3);
}

#[test]
fn adjustments_multiply_for_their_own_length_only_and_stack() {
    let double = level(4.0, 4.0, percent_of_factor(2.0));
    let half = level(6.0, 4.0, percent_of_factor(0.5));
    let r = row(vec![], vec![double, half]);
    let at = |beat| evaluate_tempo_row(&r, 100.0, beat);
    assert!((at(3.9) - 100.0).abs() < 1e-3);
    assert!((at(5.0) - 200.0).abs() < 1e-3);
    assert!((at(7.0) - 100.0).abs() < 1e-3, "2 x 0.5 stacked");
    assert!((at(9.0) - 50.0).abs() < 1e-3);
    assert!((at(10.0) - 100.0).abs() < 1e-3, "back to 1 at the end");
}

#[test]
fn an_adjustment_multiplies_the_tempo_clips_value_under_it() {
    let r = row(
        vec![level(0.0, 16.0, bpm_percent(80.0))],
        vec![level(4.0, 4.0, percent_of_factor(0.5))],
    );
    assert!((evaluate_tempo_row(&r, 120.0, 2.0) - 80.0).abs() < 1e-3);
    assert!((evaluate_tempo_row(&r, 120.0, 5.0) - 40.0).abs() < 1e-3);
}

#[test]
fn a_neutral_adjustment_and_a_clip_at_the_start_tempo_change_nothing_exactly() {
    let r = row(
        vec![level(0.0, 8.0, bpm_percent(120.0))],
        vec![level(2.0, 4.0, 50.0)],
    );
    for beat in [0.0, 1.0, 3.0, 7.9, 8.0, 50.0] {
        assert_eq!(evaluate_tempo_row(&r, 120.0, beat), 120.0, "{beat}");
    }
}

#[test]
fn a_row_that_never_leaves_the_start_tempo_compiles_to_the_flat_map() {
    let r = row(
        vec![level(0.0, 8.0, bpm_percent(120.0))],
        vec![level(2.0, 4.0, 50.0)],
    );
    let compiled = compile(&r, 120.0, None);
    assert!(compiled.map.is_flat());
    assert_eq!(compiled.map, TempoMap::flat(120.0));
    assert!(!compiled.widened);
    assert!(compile(&row(vec![], vec![]), 97.3, None).map.is_flat());
}

#[test]
fn a_tempo_clips_ramp_compiles_to_the_exact_closed_form() {
    let r = row(
        vec![clip(
            4.0,
            4.0,
            &[(0.0, bpm_percent(120.0)), (4.0, bpm_percent(180.0))],
        )],
        vec![],
    );
    let map = compile(&r, 120.0, None).map;
    assert_eq!(map.seconds_at(4.0), 2.0, "flat 120 before the clip");
    let ramp = 60.0 * 4.0 / 60.0 * (1.5_f64).ln();
    assert!((map.seconds_at(8.0) - 2.0 - ramp).abs() < 1e-4);
    assert!(
        (map.bpm_at(100.0) - 180.0).abs() < 1e-3,
        "the last value holds"
    );
    assert!((map.bpm_at(6.0) - 150.0).abs() < 1e-3);
}

#[test]
fn an_adjustment_steps_the_played_tempo_and_back_where_it_starts_and_ends() {
    let r = row(vec![], vec![level(4.0, 4.0, percent_of_factor(0.5))]);
    let map = compile(&r, 120.0, None).map;
    assert!((map.bpm_at(3.99) - 120.0).abs() < 1e-6);
    assert!((map.bpm_at(4.0) - 60.0).abs() < 1e-6);
    assert!((map.bpm_at(7.99) - 60.0).abs() < 1e-6);
    assert!(
        (map.bpm_at(8.0) - 120.0).abs() < 1e-6,
        "the factor steps back to 1 and holds"
    );
    assert!((map.bpm_at(500.0) - 120.0).abs() < 1e-6);
    // Four beats at half tempo last twice as long.
    assert!((map.seconds_at(8.0) - (2.0 + 4.0)).abs() < 1e-9);
}

#[test]
fn a_curved_crossfade_stays_within_the_cut_tolerance_of_the_evaluator() {
    let r = row(
        vec![
            level(0.0, 8.0, bpm_percent(80.0)),
            level(4.0, 8.0, bpm_percent(220.0)),
        ],
        vec![],
    );
    let map = compile(&r, 120.0, None).map;
    for k in 0..400 {
        let beat = f64::from(k) * 0.04;
        let truth = evaluate_tempo_row(&r, 120.0, beat as f32);
        assert!(
            (map.bpm_at(beat) - truth).abs() <= tempo_map::CUT_TOLERANCE_BPM + 1e-9,
            "beat {beat}: {} vs {truth}",
            map.bpm_at(beat)
        );
    }
}

#[test]
fn the_clock_overrides_the_row_with_a_flat_map_at_its_tempo() {
    let r = row(vec![level(0.0, 8.0, bpm_percent(200.0))], vec![]);
    let map = compile(&r, 120.0, Some(133.0)).map;
    assert_eq!(map, TempoMap::flat(133.0));
}

#[test]
fn a_row_of_too_many_changes_widens_the_cut_and_says_so() {
    // A curved zig-zag between the axis edges: every piece needs many segments.
    let zigzag: Vec<(f32, f32)> = (0..=300)
        .map(|i| (i as f32 * 0.25, if i % 2 == 0 { 0.0 } else { 100.0 }))
        .collect();
    let mut pts = points(&zigzag);
    for p in &mut pts {
        p.tension = 0.9;
    }
    let long = PlacedAutomationClip::placed(0.0, 0.0, 75.0, pts.into());
    let r = row(vec![long], vec![]);
    let compiled = compile(&r, 120.0, None);
    assert!(compiled.widened);
    assert!(compiled.map.segments.len() <= MAX_SEGMENTS);
    assert!(
        compiled.map.segments.len() > 300,
        "still follows every point"
    );
    let calm = compile(
        &row(vec![level(0.0, 8.0, bpm_percent(100.0))], vec![]),
        120.0,
        None,
    );
    assert!(!calm.widened);
}

#[test]
fn a_row_with_more_clip_edges_than_the_map_holds_says_so_instead_of_dropping_the_rest() {
    let clips: Vec<_> = (0..300)
        .map(|i| level(i as f32 * 2.0, 1.0, bpm_percent(100.0 + i as f32 % 7.0)))
        .collect();
    let compiled = compile(&row(clips, vec![]), 120.0, None);
    assert!(compiled.widened);
    assert!(compiled.map.segments.len() <= MAX_SEGMENTS);
}
