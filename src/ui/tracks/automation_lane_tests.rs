use super::*;
use crate::automation::{AutomationLibraryClip, AutomationPoint};

fn map() -> AutomationLaneMap {
    AutomationLaneMap::new(
        egui::Rect::from_min_size(egui::pos2(100.0, 10.0), egui::vec2(200.0, 40.0)),
        2.0,
        8.0,
    )
}

#[test]
fn beat_to_x_and_x_to_beat_round_trip() {
    let map = map();
    for t in [2.0, 4.0, 6.0, 10.0] {
        let x = map.beat_to_x(t);
        assert!(
            (map.x_to_beat(x) - t).abs() < 1e-3,
            "time {t} round-tripped to x {x}"
        );
    }
}

#[test]
fn value_to_y_and_y_to_value_round_trip() {
    let map = map();
    for v in [0.0, 25.0, 50.0, 100.0] {
        let y = map.value_to_y(v);
        assert!(
            (map.y_to_value(y) - v).abs() < 1e-3,
            "value {v} round-tripped to y {y}"
        );
    }
}

#[test]
fn window_is_the_trim_start_through_the_effective_length() {
    assert_eq!(map().window(), (2.0, 10.0));
}

/// `map()` above uses a 40px-tall rect, matching a Standard Tracks-pane
/// row (38 px). The piano roll's own clip-bound automation
/// lane (`piano_roll.rs`) hands this same map a much taller rect
/// (`AUTOMATION_LANE_HEIGHT` = 200.0) -- confirming the round-trips
/// still hold there, not just at row height, is the concrete proof
/// that `AutomationLaneMap` is genuinely height-agnostic rather than
/// merely reviewed-and-assumed to be.
fn tall_map() -> AutomationLaneMap {
    AutomationLaneMap::new(
        egui::Rect::from_min_size(egui::pos2(100.0, 10.0), egui::vec2(200.0, 200.0)),
        2.0,
        8.0,
    )
}

#[test]
fn beat_to_x_and_x_to_beat_round_trip_at_piano_roll_lane_height() {
    let map = tall_map();
    for t in [2.0, 4.0, 6.0, 10.0] {
        let x = map.beat_to_x(t);
        assert!(
            (map.x_to_beat(x) - t).abs() < 1e-3,
            "time {t} round-tripped to x {x}"
        );
    }
}

#[test]
fn value_to_y_and_y_to_value_round_trip_at_piano_roll_lane_height() {
    let map = tall_map();
    for v in [0.0, 25.0, 50.0, 100.0] {
        let y = map.value_to_y(v);
        assert!(
            (map.y_to_value(y) - v).abs() < 1e-3,
            "value {v} round-tripped to y {y}"
        );
    }
    // The whole point of the taller rect: two distinct values must
    // land on two distinct, well-separated pixels rather than
    // collapsing toward each other the way a fixed-offset mapping
    // (one not actually driven by `clip_rect.height()`) would.
    let y_low = map.value_to_y(10.0);
    let y_high = map.value_to_y(90.0);
    assert!(
        (y_high - y_low).abs() > 100.0,
        "a 200px-tall lane should resolve values far more precisely \
         than a 40px row: got y_low={y_low}, y_high={y_high}"
    );
}

#[test]
fn usable_height_scales_with_the_rect_not_a_fixed_row_constant() {
    assert!((map().usable_height() - 36.0).abs() < 1e-3);
    assert!((tall_map().usable_height() - 196.0).abs() < 1e-3);
}

fn point(id: u64, time_beats: f32, value: f32) -> AutomationPoint {
    AutomationPoint {
        id,
        time_beats,
        value,
        tension: 0.0,
    }
}

/// An interior point mapped just outside `LANE_POINT_HIT_RADIUS` but
/// still within the clip's right edge zone: the point check
/// (priority 1) must miss it, leaving the edge (priority 2) to win
/// (`LANE_POINT_HIT_RADIUS` = 3.0 is narrower than `EDGE_GRAB_MAX_PX`
/// = 4.0).
#[test]
fn an_interior_dot_just_shy_of_its_own_radius_loses_to_the_edge_zone() {
    let view = TimelineView::new(100.0, 0.0, 1.0);
    let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 40.0));
    // Instance spans beats [0, 10) -> pixels [0, 100); its own library
    // clip has an interior point 4 beats (40px) from the start, so the
    // right edge sits 60px away from it -- irrelevant here, what
    // matters is the *press*, placed 3.5px from the right edge (inside
    // the edge zone) and, by construction, more than
    // LANE_POINT_HIT_RADIUS from every point.
    let clip = {
        let mut c = AutomationLibraryClip::new(1, "Test", 10.0);
        c.points = vec![
            point(1, 0.0, 0.0),
            point(2, 5.0, 50.0),
            point(3, 10.0, 100.0),
        ];
        c
    };
    let inst = AutomationClipInstance {
        id: 1,
        clip_id: 1,
        placement: crate::clip_placement::Placement::at(0.0),
    };
    let library = vec![clip.clone()];
    let clip_rect = automation_instance_rect(view, rect, &inst, &library).unwrap();
    let lane_map = AutomationLaneMap::new(clip_rect, inst.trim_start, 10.0);
    let beat_to_x = |t: f32| lane_map.beat_to_x(t);
    let value_to_y = |v: f32| lane_map.value_to_y(v);
    let press = egui::pos2(96.5, 20.0); // 3.5px from the right edge at x=100

    let point_hit = crate::ui::automation_ui::classify_automation_press(
        &clip.points,
        lane_map.window(),
        &beat_to_x,
        &value_to_y,
        Some(press),
    );
    assert!(
        point_hit.is_none(),
        "no point sits within LANE_POINT_HIT_RADIUS of this press"
    );

    let edge_hit = hit_test_edges(
        std::slice::from_ref(&inst),
        |inst: &AutomationClipInstance| inst.effective_length(&library),
        view,
        rect,
        press,
    );
    assert!(
        matches!(edge_hit, Some(InstanceHit::RightEdge(1))),
        "the edge zone should win this press instead, got {edge_hit:?}"
    );
}

/// `classify_automation_double_click`'s own plumbing: on the curve
/// and off every point snaps and returns `AddPoint`; landing on a
/// point (interior or not) returns `OpenEditor`, the deliberate
/// escape hatch Part B decided on rather than the lane's own hit-zone
/// being made more forgiving.
#[test]
fn classify_automation_double_click_snaps_an_add_and_routes_a_point_hit_to_the_editor() {
    let mut clip = AutomationLibraryClip::new(1, "Test", 8.0);
    clip.points = vec![point(1, 0.0, 0.0), point(2, 8.0, 100.0)];
    let clip_rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(80.0, 40.0));
    let lane_map = AutomationLaneMap::new(clip_rect, 0.0, 8.0);

    // Midway along the curve, snapped to a whole beat on a 4/4 grid of 1.
    let whole_beats = Some(crate::span_edit::SnapGrid::new(
        1,
        crate::time_signature::TimeSignature::COMMON,
    ));
    let mid = egui::pos2(lane_map.beat_to_x(4.1), lane_map.value_to_y(50.0));
    match classify_automation_double_click(&clip, &lane_map, mid, whole_beats) {
        AutomationDoubleClickOutcome::AddPoint { time_beats, .. } => {
            assert!(
                (time_beats - 4.0).abs() < 1e-3,
                "expected the add to snap to a whole beat, got {time_beats}"
            );
        }
        AutomationDoubleClickOutcome::OpenEditor => panic!("expected an add on the open curve"),
    }

    let on_first_point = egui::pos2(lane_map.beat_to_x(0.0), lane_map.value_to_y(0.0));
    assert!(matches!(
        classify_automation_double_click(&clip, &lane_map, on_first_point, whole_beats),
        AutomationDoubleClickOutcome::OpenEditor
    ));
}

/// A placed automation clip's points snap in song time: content time
/// `t` sits at song beat `start - trim + t`, so a clip placed off the
/// grid (Alt) still puts its points on the song's beats and bars.
#[test]
fn lane_points_snap_in_song_time_for_a_clip_starting_off_bar() {
    use crate::span_edit::SnapGrid;
    use crate::time_signature::TimeSignature;
    let mut placement = crate::clip_placement::Placement::at(1.25);
    placement.trim_start = 0.5;
    let inst = AutomationClipInstance {
        id: 1,
        clip_id: 1,
        placement,
    };
    // Content 0 is song 0.75. Content 2.3 = song 3.05 -> 3.0 = content 2.25.
    let four = automation_point_snap(SnapGrid::new(1, TimeSignature::COMMON), true, &inst);
    let t = crate::ui::automation_ui::snap_time(2.3, four);
    assert!((t - 2.25).abs() < 1e-6, "{t}");
    // In 7/8 the song's bar line at 3.5 is content 2.75.
    let seven = automation_point_snap(SnapGrid::new(1, TimeSignature::new(7, 8)), true, &inst);
    let t = crate::ui::automation_ui::snap_time(2.7, seven);
    assert!((t - 2.75).abs() < 1e-6, "{t}");
    // Snap off (or Alt): the time is left alone.
    let off = automation_point_snap(SnapGrid::new(1, TimeSignature::COMMON), false, &inst);
    assert_eq!(crate::ui::automation_ui::snap_time(2.3, off), 2.3);
}

/// An edge press carries the clip's minimum length into the drag state, so
/// the resize math can hold it; a clip without one carries none.
#[test]
fn an_edge_press_carries_the_clips_minimum_length() {
    let view = TimelineView::new(100.0, 0.0, 1.0);
    let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 40.0));
    let library = vec![AutomationLibraryClip::new(1, "Test", 10.0)];
    let inst = AutomationClipInstance {
        id: 1,
        clip_id: 1,
        placement: crate::clip_placement::Placement::at(0.0),
    };
    let press = |min: Option<f32>| match classify_press(
        std::slice::from_ref(&inst),
        |inst: &AutomationClipInstance| inst.effective_length(&library),
        |_| min,
        view,
        rect,
        Some(egui::pos2(98.0, 20.0)),
    ) {
        Some(PressAction::Resize(state)) => state.min_length,
        other => panic!("a right-edge press should resize, got {other:?}"),
    };
    assert_eq!(press(Some(8.0)), 8.0);
    assert_eq!(press(None), 0.0);
}

/// Segment-bend gesture priority (`plans/20260919.
/// WaveformLodAndInlineAutomation.md` Part C): priority 2 (an edge)
/// beats priority 3 (the curve) even when a press happens to sit on
/// both -- `classify_press` (which tests edges before body
/// containment) is what the row loop gates the curve/segment check
/// behind, so a press this close to an edge must resolve to a
/// `Resize`, never fall through to a segment grab.
#[test]
fn a_press_in_the_edge_zone_wins_over_the_curve_underneath_it() {
    let view = TimelineView::new(100.0, 0.0, 1.0);
    let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 40.0));
    let clip = {
        let mut c = AutomationLibraryClip::new(1, "Test", 10.0);
        c.points = vec![
            point(1, 0.0, 0.0),
            point(2, 5.0, 50.0),
            point(3, 10.0, 100.0),
        ];
        c
    };
    let inst = AutomationClipInstance {
        id: 1,
        clip_id: 1,
        placement: crate::clip_placement::Placement::at(0.0),
    };
    let library = vec![clip.clone()];
    let clip_rect = automation_instance_rect(view, rect, &inst, &library).unwrap();
    let lane_map = AutomationLaneMap::new(clip_rect, inst.trim_start, 10.0);
    let beat_to_x = |t: f32| lane_map.beat_to_x(t);
    let value_to_y = |v: f32| lane_map.value_to_y(v);
    // 3.5px from the right edge (inside its 4px zone), sitting right
    // on the curve itself (its value at beat 9.65 on the 5..10 segment).
    let beat = 9.65;
    let value = crate::automation::evaluate_curve(&clip.points, beat).unwrap();
    let press = egui::pos2(lane_map.beat_to_x(beat), lane_map.value_to_y(value));

    assert!(
        crate::ui::automation_ui::classify_automation_press(
            &clip.points,
            lane_map.window(),
            &beat_to_x,
            &value_to_y,
            Some(press),
        )
        .is_none(),
        "no point sits within LANE_POINT_HIT_RADIUS of this press"
    );
    assert!(
        crate::ui::automation_ui::curve_distance(&clip.points, &beat_to_x, &value_to_y, press)
            <= crate::ui::automation_ui::LANE_LINE_HIT_DISTANCE,
        "the press must genuinely sit on the curve for this to be a real priority conflict"
    );
    let action = classify_press(
        std::slice::from_ref(&inst),
        |inst: &AutomationClipInstance| inst.effective_length(&library),
        |_| None,
        view,
        rect,
        Some(press),
    );
    assert!(
        matches!(action, Some(PressAction::Resize(_))),
        "the edge must win this press over the curve underneath it, got {action:?}"
    );
}

/// The other half of the same priority story: a press on the curve,
/// away from every point and edge, must resolve to a segment grab --
/// `classify_press` returning `Body` (not `Resize`) and `segment_at`
/// finding the segment it landed on.
#[test]
fn a_press_on_the_curve_away_from_edges_and_points_resolves_to_a_segment_grab() {
    let view = TimelineView::new(100.0, 0.0, 1.0);
    let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 40.0));
    let clip = {
        let mut c = AutomationLibraryClip::new(1, "Test", 10.0);
        c.points = vec![
            point(1, 0.0, 0.0),
            point(2, 5.0, 50.0),
            point(3, 10.0, 100.0),
        ];
        c
    };
    let inst = AutomationClipInstance {
        id: 1,
        clip_id: 1,
        placement: crate::clip_placement::Placement::at(0.0),
    };
    let library = vec![clip.clone()];
    let clip_rect = automation_instance_rect(view, rect, &inst, &library).unwrap();
    let lane_map = AutomationLaneMap::new(clip_rect, inst.trim_start, 10.0);
    let beat_to_x = |t: f32| lane_map.beat_to_x(t);
    let value_to_y = |v: f32| lane_map.value_to_y(v);
    // Mid-segment on [5, 10]: 25px from the right edge (past its zone)
    // and 25px from the interior point at beat 5 (past LANE_POINT_
    // HIT_RADIUS).
    let beat = 7.5;
    let value = crate::automation::evaluate_curve(&clip.points, beat).unwrap();
    let press = egui::pos2(lane_map.beat_to_x(beat), lane_map.value_to_y(value));

    assert!(
        crate::ui::automation_ui::classify_automation_press(
            &clip.points,
            lane_map.window(),
            &beat_to_x,
            &value_to_y,
            Some(press),
        )
        .is_none(),
        "no point sits within LANE_POINT_HIT_RADIUS of this press"
    );
    let action = classify_press(
        std::slice::from_ref(&inst),
        |inst: &AutomationClipInstance| inst.effective_length(&library),
        |_| None,
        view,
        rect,
        Some(press),
    );
    assert!(
        matches!(action, Some(PressAction::Body { .. })),
        "away from any edge this press must classify as a body hit, got {action:?}"
    );
    assert!(
        crate::ui::automation_ui::curve_distance(&clip.points, &beat_to_x, &value_to_y, press)
            <= crate::ui::automation_ui::LANE_LINE_HIT_DISTANCE,
        "the press must sit on the curve for the segment check to even apply"
    );
    assert_eq!(
        crate::ui::automation_ui::segment_at(
            &clip.points,
            lane_map.window(),
            lane_map.x_to_beat(press.x)
        ),
        Some(2),
        "expected the [5, 10] segment, whose left point is id 2"
    );
}

/// End-point gesture priority (Part C, the mirror image of `an_
/// interior_dot_just_shy_of_its_own_radius_loses_to_the_edge_zone`): an end point coincides with the placement's own edge in
/// the common untrimmed case, so it must win exactly the way an
/// interior point already does -- inside its own `LANE_POINT_HIT_
/// RADIUS`, the point wins even though the edge zone also covers that
/// pixel; just outside that radius (still within the wider edge
/// zone), the edge wins as it always did.
#[test]
fn an_end_point_within_its_own_radius_wins_over_the_coincident_edge() {
    let view = TimelineView::new(100.0, 0.0, 1.0);
    let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 40.0));
    let clip = {
        let mut c = AutomationLibraryClip::new(1, "Test", 10.0);
        c.points = vec![
            point(1, 0.0, 0.0),
            point(2, 5.0, 50.0),
            point(3, 10.0, 100.0),
        ];
        c
    };
    let inst = AutomationClipInstance {
        id: 1,
        clip_id: 1,
        placement: crate::clip_placement::Placement::at(0.0),
    };
    let library = vec![clip.clone()];
    let clip_rect = automation_instance_rect(view, rect, &inst, &library).unwrap();
    let lane_map = AutomationLaneMap::new(clip_rect, inst.trim_start, 10.0);
    let beat_to_x = |t: f32| lane_map.beat_to_x(t);
    let value_to_y = |v: f32| lane_map.value_to_y(v);
    let last_point = egui::pos2(beat_to_x(10.0), value_to_y(100.0)); // = the right edge, x = 100

    // 2px from the dot (within LANE_POINT_HIT_RADIUS = 3, and also
    // within the 4px edge zone): the point must win.
    let inside_radius = last_point + egui::vec2(-2.0, 0.0);
    assert_eq!(
        crate::ui::automation_ui::end_point_near(
            &clip.points,
            lane_map.window(),
            &beat_to_x,
            &value_to_y,
            Some(inside_radius),
        ),
        Some(3),
        "a press this close to the dot must grab it"
    );

    // 3.5px from the dot (outside LANE_POINT_HIT_RADIUS, still inside
    // the edge zone): the point must decline, leaving the edge to win.
    let outside_radius = last_point + egui::vec2(-3.5, 0.0);
    assert_eq!(
        crate::ui::automation_ui::end_point_near(
            &clip.points,
            lane_map.window(),
            &beat_to_x,
            &value_to_y,
            Some(outside_radius),
        ),
        None,
        "3.5px is past the point's own radius"
    );
    let edge_hit = hit_test_edges(
        std::slice::from_ref(&inst),
        |inst: &AutomationClipInstance| inst.effective_length(&library),
        view,
        rect,
        outside_radius,
    );
    assert!(
        matches!(edge_hit, Some(InstanceHit::RightEdge(1))),
        "the edge must still win once the point check has declined, got {edge_hit:?}"
    );
}

/// Regression: neither right-click nor double-click near an end point
/// changed meaning -- both go through `interior_point_near`/
/// `should_add_point_on_double_click`, neither of which this change
/// touches, so a point right at the first/last position is still
/// "not an interior point to delete" and "not an empty add-a-point
/// spot" respectively.
#[test]
fn right_click_and_double_click_near_an_end_point_keep_their_existing_meaning() {
    let mut clip = AutomationLibraryClip::new(1, "Test", 8.0);
    clip.points = vec![
        point(1, 0.0, 0.0),
        point(2, 4.0, 50.0),
        point(3, 8.0, 100.0),
    ];
    let clip_rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(80.0, 40.0));
    let lane_map = AutomationLaneMap::new(clip_rect, 0.0, 8.0);
    let beat_to_x = |t: f32| lane_map.beat_to_x(t);
    let value_to_y = |v: f32| lane_map.value_to_y(v);
    let last_pos = egui::pos2(beat_to_x(8.0), value_to_y(100.0));

    // Right-click: `interior_point_near` still refuses the last point,
    // so the lane's existing "remove the whole placement" path is
    // still what runs, not a point delete.
    assert_eq!(
        crate::ui::automation_ui::interior_point_near(
            &clip.points,
            &beat_to_x,
            &value_to_y,
            last_pos,
            crate::ui::automation_ui::LANE_POINT_HIT_RADIUS,
        ),
        None,
        "the last point must never be offered to the delete hit test"
    );

    // Double-click: still routes to the full editor, not an add,
    // because a point (any point) sits right there.
    assert!(matches!(
        classify_automation_double_click(&clip, &lane_map, last_pos, None),
        AutomationDoubleClickOutcome::OpenEditor
    ));
}

/// The dotted hold line sits exactly where a clip in the same lane draws the same value,
/// short lane or tall (Bram: it left a few pixels off the clip's last point).
#[test]
fn the_hold_line_meets_the_clips_last_point_at_every_value() {
    for height in [18.0, 40.0, 120.0] {
        let lane = egui::Rect::from_min_size(egui::pos2(0.0, 100.0), egui::vec2(800.0, height));
        let clip = AutomationLaneMap::new(clip_box(lane, 100.0, 300.0), 0.0, 4.0);
        for value in [0.0, 12.5, 50.0, 87.5, 100.0] {
            assert_eq!(
                held_value_y(lane, value),
                clip.value_to_y(value),
                "height {height}, value {value}"
            );
        }
    }
}

/// Before the first clip the lane draws its lead-in: a dotted line from the song's start to
/// the first clip, at the height of the value that clip starts on (what plays there).
#[test]
fn the_lead_in_runs_from_the_song_start_to_the_first_clip_at_its_first_value() {
    let mut clip = AutomationLibraryClip::new(1, "Test", 4.0);
    clip.points = vec![point(1, 0.0, 30.0), point(2, 4.0, 80.0)];
    let instances = vec![crate::AutomationClipInstance {
        id: 1,
        clip_id: 1,
        placement: crate::clip_placement::Placement::at(8.0),
    }];
    let lane = egui::Rect::from_min_size(egui::pos2(0.0, 100.0), egui::vec2(800.0, 40.0));
    let view = crate::ui::timeline::TimelineView::new(4.0, 0.0, 4.0);
    let ctx = crate::fonts::context();
    let mut shapes = Vec::new();
    let _ = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| {
        let ctx = &ui.ctx().clone();
        let painter = ctx.layer_painter(egui::LayerId::background());
        draw_automation_instances(
            &painter,
            view,
            lane,
            &instances,
            std::slice::from_ref(&clip),
            None,
            egui::Color32::RED,
            egui::Color32::WHITE,
            true,
            None,
        );
    });
    let out = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| {
        let ctx = &ui.ctx().clone();
        let painter = ctx.layer_painter(egui::LayerId::background());
        draw_automation_instances(
            &painter,
            view,
            lane,
            &instances,
            std::slice::from_ref(&clip),
            None,
            egui::Color32::RED,
            egui::Color32::WHITE,
            true,
            None,
        );
    });
    for clipped in &out.shapes {
        crate::ui::panel_probe::walk(&clipped.shape, &mut |shape| {
            if let egui::Shape::LineSegment { points, .. } = shape {
                shapes.push(*points);
            }
        });
    }
    let y = held_value_y(lane, 30.0);
    let first_x = view.beat_to_x(lane, 8.0);
    let dashes: Vec<_> = shapes
        .iter()
        .filter(|p| (p[0].y - y).abs() < 0.01 && (p[1].y - y).abs() < 0.01)
        .filter(|p| p[1].x <= first_x + 0.01)
        .collect();
    assert!(!dashes.is_empty(), "no lead-in dashes at y {y}: {shapes:?}");
    let left = dashes.iter().map(|p| p[0].x).fold(f32::MAX, f32::min);
    assert!(
        (left - lane.left()).abs() < 0.5,
        "starts at the song start: {left}"
    );
}

#[test]
fn a_placed_automation_clip_is_drawn_in_the_colour_it_is_given() {
    let clip = AutomationLibraryClip::new(1, String::from("Sweep"), 4.0);
    let instances = vec![crate::AutomationClipInstance {
        id: 1,
        clip_id: 1,
        placement: crate::clip_placement::Placement::at(0.0),
    }];
    let lane = egui::Rect::from_min_size(egui::pos2(0.0, 100.0), egui::vec2(800.0, 40.0));
    let view = crate::ui::timeline::TimelineView::new(4.0, 0.0, 4.0);
    let ctx = crate::fonts::context();
    let color = egui::Color32::from_rgb(10, 200, 30);
    let mut found = false;
    for _ in 0..2 {
        let out = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| {
            let ctx = &ui.ctx().clone();
            let painter = ctx.layer_painter(egui::LayerId::background());
            draw_automation_instances(
                &painter,
                view,
                lane,
                &instances,
                std::slice::from_ref(&clip),
                None,
                color,
                egui::Color32::WHITE,
                true,
                None,
            );
        });
        for clipped in &out.shapes {
            crate::ui::panel_probe::walk(&clipped.shape, &mut |shape| {
                if let egui::Shape::Rect(r) = shape {
                    found |= r.stroke.color == color;
                }
            });
        }
    }
    assert!(found, "the clip's border carries the given colour");
}

#[test]
fn a_stepped_clip_box_loses_three_points_per_overlapping_clip_and_a_short_lane_none() {
    let lane =
        |height| egui::Rect::from_min_size(egui::pos2(0.0, 100.0), egui::vec2(800.0, height));
    // (lane height, (below, above), expected (top, bottom) below the lane's top)
    for (height, depth, expected) in [
        (40.0, (0, 0), (2.0, 39.0)),
        // The owner's two clips: the lower keeps its top and loses 3 at the bottom, the
        // upper loses 3 at the top and keeps its bottom.
        (40.0, (0, 1), (2.0, 36.0)),
        (40.0, (1, 0), (5.0, 39.0)),
        (40.0, (2, 2), (8.0, 33.0)),
        (11.0, (2, 2), (0.0, 11.0)),
        (12.0, (2, 2), (2.0, 11.0)),
    ] {
        let rect = stepped_clip_box(lane(height), 10.0, 90.0, depth);
        assert_eq!(
            (rect.top() - 100.0, rect.bottom() - 100.0),
            expected,
            "lane {height}, depth {depth:?}"
        );
    }
}
