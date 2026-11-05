//! The three clip modes' rule: `combine`, the Add and Multiply axes, and a lane of each
//! mode evaluated clip by clip (neutral outside its clips, no blend, no hold, no lead-in).

use super::modes::*;
use super::tempo::{factor_of_percent, percent_of_factor};
use super::*;

fn point(id: u64, time_beats: f32, value: f32) -> AutomationPoint {
    AutomationPoint {
        id,
        time_beats,
        value,
        tension: 0.0,
    }
}

/// A clip at song beats `start..start + length`, flat at `percent`.
fn flat(start: f32, length: f32, percent: f32) -> PlacedAutomationClip {
    PlacedAutomationClip::new(
        start,
        length,
        vec![point(1, start, percent), point(2, start + length, percent)],
    )
}

fn lane(mode: ClipMode, clips: Vec<PlacedAutomationClip>) -> PlacedAutomationTrack {
    PlacedAutomationTrack::new(None, clips).with_mode(mode)
}

#[test]
fn combine_multiplies_first_then_adds_and_snaps_a_near_neutral_factor() {
    assert_eq!(
        combine(40.0, 2.0, 5.0),
        85.0,
        "x2 then +5, not (40 + 5) x 2"
    );
    assert_eq!(
        combine(120.0, 1.0 + 1e-7, 0.0),
        120.0,
        "a near-neutral factor is 1"
    );
    assert_eq!(combine(33.3, 1.0, 0.0), 33.3, "neutral is the base itself");
    assert_ne!(combine(120.0, 1.001, 0.0), 120.0);
    assert_eq!(snap_factor(1.0 - 5e-7), 1.0);
}

#[test]
fn the_add_axis_spans_minus_fifty_to_plus_fifty_and_multiply_is_log2() {
    assert_eq!(add_offset_of_percent(0.0), -50.0);
    assert_eq!(add_offset_of_percent(50.0), 0.0);
    assert_eq!(add_offset_of_percent(100.0), 50.0);
    // Multiply: the tempo adjustment clips' axis, 0.5x .. 2x.
    assert_eq!(factor_of_percent(0.0), 0.5);
    assert_eq!(factor_of_percent(50.0), 1.0);
    assert_eq!(factor_of_percent(100.0), 2.0);
    assert!((factor_of_percent(percent_of_factor(1.5)) - 1.5).abs() < 1e-5);
}

#[test]
fn an_adjust_clip_is_neutral_outside_its_length() {
    let add = lane(ClipMode::Add, vec![flat(4.0, 2.0, 100.0)]);
    let mul = lane(ClipMode::Multiply, vec![flat(4.0, 2.0, 100.0)]);
    for beat in [0.0, 3.99, 6.0, 9.0] {
        assert_eq!(evaluate_add(&add, beat), 0.0, "+0 at {beat}");
        assert_eq!(evaluate_multiply(&mul, beat), 1.0, "x1 at {beat}");
    }
    for beat in [4.0, 5.0, 5.99] {
        assert_eq!(evaluate_add(&add, beat), 50.0, "+50 at {beat}");
        assert_eq!(evaluate_multiply(&mul, beat), 2.0, "x2 at {beat}");
    }
}

#[test]
fn overlapping_adjust_clips_sum_or_multiply() {
    let clips = vec![flat(0.0, 4.0, 100.0), flat(2.0, 4.0, 75.0)];
    let add = lane(ClipMode::Add, clips.clone());
    let mul = lane(ClipMode::Multiply, clips);
    assert_eq!(evaluate_add(&add, 1.0), 50.0);
    assert_eq!(evaluate_add(&add, 3.0), 50.0 + 25.0, "the overlap sums");
    assert_eq!(
        evaluate_multiply(&mul, 3.0),
        2.0 * 2f32.powf(0.5),
        "the overlap multiplies"
    );
    assert_eq!(evaluate_add(&add, 5.0), 25.0);
}

#[test]
fn a_neutral_multiply_clip_counts_as_one() {
    let mul = lane(
        ClipMode::Multiply,
        vec![flat(0.0, 4.0, 50.0), flat(0.0, 4.0, 50.0)],
    );
    assert_eq!(evaluate_multiply(&mul, 1.0), 1.0);
}

#[test]
fn mixed_modes_on_one_lane_do_not_blend_hold_or_lead_in() {
    // The same two overlapping clips (beats 4..8 at 20 %, 6..10 at 80 %) as each mode.
    let clips = || vec![flat(4.0, 4.0, 20.0), flat(6.0, 4.0, 80.0)];
    let absolute = lane(ClipMode::Absolute, clips());
    let add = lane(ClipMode::Add, clips());
    let mul = lane(ClipMode::Multiply, clips());
    // Absolute keeps its lead-in, its hold and its crossfade, exactly as before.
    assert_eq!(evaluate_lane(&absolute, 0.0), Some(20.0), "lead-in");
    assert_eq!(evaluate_lane(&absolute, 12.0), Some(80.0), "hold");
    let blended = evaluate_lane(&absolute, 7.0).unwrap();
    assert!(
        blended > 20.0 && blended < 80.0,
        "a weighted mean: {blended}"
    );
    // Add and Multiply do none of that.
    assert_eq!(evaluate_add(&add, 0.0), 0.0, "no lead-in");
    assert_eq!(evaluate_add(&add, 12.0), 0.0, "no hold");
    assert_eq!(
        evaluate_add(&add, 7.0),
        (20.0 - 50.0) + (80.0 - 50.0),
        "overlaps sum: no blend"
    );
    assert_eq!(evaluate_multiply(&mul, 0.0), 1.0, "no lead-in");
    assert_eq!(evaluate_multiply(&mul, 12.0), 1.0, "no hold");
    let both = factor_of_percent(20.0) * factor_of_percent(80.0);
    assert!(
        (evaluate_multiply(&mul, 7.0) - both).abs() < 1e-6,
        "overlaps multiply: no blend"
    );
}

#[test]
fn with_target_keeps_the_mode() {
    let lane = lane(ClipMode::Multiply, vec![flat(0.0, 1.0, 50.0)]);
    assert_eq!(lane.with_target(None).mode, ClipMode::Multiply);
}
