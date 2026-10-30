use super::*;
use crate::clip_placement::PlacementLength;
use crate::MidiClipInstance;

fn test_view_and_rect() -> (TimelineView, egui::Rect) {
    // 100 beats across 1000px: 1 beat == 10px, scrolled to 0.
    (
        TimelineView::new(100.0, 0.0, 1.0),
        egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 40.0)),
    )
}

fn instance_at(id: u64, midi_id: u64, start_beat: f32, length: Option<f32>) -> MidiClipInstance {
    MidiClipInstance {
        id,
        midi_id,
        placement: crate::clip_placement::Placement {
            start_beat,
            trim_start: 0.0,
            length: match length {
                Some(v) => PlacementLength::Pinned(v),
                None => PlacementLength::FollowsClip,
            },
        },
    }
}

// hit_test_instance_edges: an exclusive `beat < end` pre-filter once
// made the exact right edge unreachable.

#[test]
fn hit_test_finds_right_edge_exactly_at_the_boundary_pixel() {
    let (view, rect) = test_view_and_rect();
    let midi_library = Vec::new();
    // Instance spans beats [2, 6) -> pixels [20, 60).
    let instances = vec![instance_at(1, 100, 2.0, Some(4.0))];
    let hit = hit_test_edges(
        &instances,
        |inst| inst.effective_length(&midi_library, 4.0),
        view,
        rect,
        egui::pos2(60.0, 20.0),
    );
    assert!(
        matches!(hit, Some(InstanceHit::RightEdge(1))),
        "expected RightEdge exactly at the boundary pixel, got {:?}",
        hit.is_some()
    );
}

#[test]
fn hit_test_finds_left_edge_exactly_at_the_boundary_pixel() {
    let (view, rect) = test_view_and_rect();
    let midi_library = Vec::new();
    let instances = vec![instance_at(1, 100, 2.0, Some(4.0))];
    let hit = hit_test_edges(
        &instances,
        |inst| inst.effective_length(&midi_library, 4.0),
        view,
        rect,
        egui::pos2(20.0, 20.0),
    );
    assert!(matches!(hit, Some(InstanceHit::LeftEdge(1))));
}

#[test]
fn hit_test_finds_body_between_the_edges() {
    let (view, rect) = test_view_and_rect();
    let midi_library = Vec::new();
    let instances = vec![instance_at(1, 100, 2.0, Some(4.0))];
    let hit = hit_test_edges(
        &instances,
        |inst| inst.effective_length(&midi_library, 4.0),
        view,
        rect,
        egui::pos2(40.0, 20.0),
    );
    assert!(matches!(hit, Some(InstanceHit::Body(1))));
}

#[test]
fn edge_zones_are_capped_and_proportional() {
    // A wide item: 4px zones at each end, the rest is body.
    assert_eq!(edge_grab_inside(0.0, 100.0, 96.5), Some(EdgeGrab::Right));
    assert_eq!(edge_grab_inside(0.0, 100.0, 95.0), Some(EdgeGrab::Body));
    assert_eq!(edge_grab_inside(0.0, 100.0, 3.5), Some(EdgeGrab::Left));
    assert_eq!(edge_grab_inside(0.0, 100.0, 5.0), Some(EdgeGrab::Body));
    // 15px: zones shrink to 20 % (3px), leaving 9px of body.
    assert_eq!(edge_grab_inside(0.0, 15.0, 11.5), Some(EdgeGrab::Body));
    assert_eq!(edge_grab_inside(0.0, 15.0, 12.5), Some(EdgeGrab::Right));
    assert_eq!(edge_grab_inside(0.0, 15.0, 2.5), Some(EdgeGrab::Left));
    assert_eq!(edge_grab_inside(0.0, 15.0, 7.5), Some(EdgeGrab::Body));
    // Outside the item: not the inside classifier's business.
    assert_eq!(edge_grab_inside(0.0, 15.0, 15.5), None);
    assert_eq!(edge_grab_inside(0.0, 15.0, -0.5), None);
}

#[test]
fn a_narrow_item_is_body_except_its_last_pixels() {
    // 8px: no left zone at all, a 1.6px right zone.
    assert_eq!(edge_grab_inside(0.0, 8.0, 0.0), Some(EdgeGrab::Body));
    assert_eq!(edge_grab_inside(0.0, 8.0, 6.0), Some(EdgeGrab::Body));
    assert_eq!(edge_grab_inside(0.0, 8.0, 7.0), Some(EdgeGrab::Right));
    // Grabbable from just outside its end, never from before its start.
    assert_eq!(edge_grab_outside(0.0, 8.0, 9.5), Some(EdgeGrab::Right));
    assert_eq!(edge_grab_outside(0.0, 8.0, -1.0), None);
    assert_eq!(edge_grab_outside(0.0, 8.0, 10.5), None);
    // A normal item's left edge is reachable from just outside too.
    assert_eq!(edge_grab_outside(20.0, 60.0, 18.5), Some(EdgeGrab::Left));
}

#[test]
fn a_short_clip_is_mostly_grabbable_as_a_whole() {
    let (view, rect) = test_view_and_rect();
    let midi_library = Vec::new();
    // Beats [2, 3) -> pixels [20, 30): only 10px wide.
    let instances = vec![instance_at(1, 100, 2.0, Some(1.0))];
    let natural = |inst: &MidiClipInstance| inst.effective_length(&midi_library, 4.0);
    let body = (20..=27)
        .filter(|x| {
            matches!(
                hit_test_edges(&instances, natural, view, rect, egui::pos2(*x as f32, 20.0)),
                Some(InstanceHit::Body(1))
            )
        })
        .count();
    assert_eq!(body, 8, "every pixel but the last two moves the clip");
    assert!(matches!(
        hit_test_edges(&instances, natural, view, rect, egui::pos2(29.0, 20.0)),
        Some(InstanceHit::RightEdge(1))
    ));
}

/// A press on the neighbour's body just past a clip's end moves the
/// neighbour: the outside margin never beats a real body.
#[test]
fn a_body_under_the_pointer_beats_a_neighbours_outside_edge_margin() {
    let (view, rect) = test_view_and_rect();
    let midi_library = Vec::new();
    // [0, 40) and [40, 80) abut at pixel 40; the later one is on top.
    let instances = vec![
        instance_at(1, 100, 0.0, Some(4.0)),
        instance_at(2, 100, 4.0, Some(4.0)),
    ];
    let natural = |inst: &MidiClipInstance| inst.effective_length(&midi_library, 4.0);
    let hit = hit_test_edges(&instances, natural, view, rect, egui::pos2(45.0, 20.0));
    assert!(matches!(hit, Some(InstanceHit::Body(2))), "{hit:?}");
    let hit = hit_test_edges(&instances, natural, view, rect, egui::pos2(37.0, 20.0));
    assert!(matches!(hit, Some(InstanceHit::RightEdge(1))), "{hit:?}");
}

#[test]
fn hit_test_finds_nothing_in_the_gap_between_instances() {
    let (view, rect) = test_view_and_rect();
    let midi_library = Vec::new();
    let instances = vec![
        instance_at(1, 100, 0.0, Some(2.0)),
        instance_at(2, 100, 5.0, Some(2.0)),
    ];
    // Gap is beats [2, 5) -> pixels [20, 50); well clear of both
    // instances' own edge tolerance.
    let hit = hit_test_edges(
        &instances,
        |inst| inst.effective_length(&midi_library, 4.0),
        view,
        rect,
        egui::pos2(35.0, 20.0),
    );
    assert!(hit.is_none());
}

/// Two overlapping instances: the one drawn on top (later in the
/// list) is the one a click or edge grab lands on, so a clip placed
/// over another's extended tail still opens and trims itself.
#[test]
fn overlapping_instances_resolve_to_the_one_drawn_on_top() {
    let (view, rect) = test_view_and_rect();
    let midi_library = Vec::new();
    // First spans [0, 8), second [4, 8) on top of its tail.
    let instances = vec![
        instance_at(1, 100, 0.0, Some(8.0)),
        instance_at(2, 100, 4.0, Some(4.0)),
    ];
    let natural = |inst: &MidiClipInstance| inst.effective_length(&midi_library, 4.0);
    assert_eq!(hit_test_body(&instances, 6.0, natural), Some(2));
    assert_eq!(hit_test_body(&instances, 2.0, natural), Some(1));
    let hit = hit_test_edges(&instances, natural, view, rect, egui::pos2(60.0, 20.0));
    assert!(matches!(hit, Some(InstanceHit::Body(2))), "{hit:?}");
    let hit = hit_test_edges(&instances, natural, view, rect, egui::pos2(40.0, 20.0));
    assert!(matches!(hit, Some(InstanceHit::LeftEdge(2))), "{hit:?}");
}

// effective_length: grow while adding notes, stop the instant the
// user shortens it.

#[test]
fn unpinned_instance_tracks_the_clips_current_length() {
    let mut clip = crate::midi_clip::MidiClip::new(100, "Test".to_string());
    let midi_library = vec![clip.clone()];
    let inst = instance_at(1, 100, 0.0, None);
    assert_eq!(
        inst.effective_length(&midi_library, 4.0),
        4.0,
        "empty clip should report one bar"
    );

    clip.notes.push(crate::midi_clip::MidiNote {
        id: 1,
        note: 60,
        start_beat: 0.0,
        length_beats: 9.0,
        velocity: 100,
        release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
        expressions: Vec::new(),
    });
    let midi_library = vec![clip];
    assert_eq!(
        inst.effective_length(&midi_library, 4.0),
        12.0,
        "an unpinned instance should grow to the clip's new content length"
    );
}

#[test]
fn pinned_instance_ignores_further_clip_growth() {
    let mut clip = crate::midi_clip::MidiClip::new(100, "Test".to_string());
    clip.notes.push(crate::midi_clip::MidiNote {
        id: 1,
        note: 60,
        start_beat: 0.0,
        length_beats: 2.0,
        velocity: 100,
        release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
        expressions: Vec::new(),
    });
    let inst = instance_at(1, 100, 0.0, Some(3.0));
    let midi_library = vec![clip.clone()];
    assert_eq!(
        inst.effective_length(&midi_library, 4.0),
        3.0,
        "a pinned instance should report exactly the pinned length"
    );

    clip.notes.push(crate::midi_clip::MidiNote {
        id: 2,
        note: 60,
        start_beat: 0.0,
        length_beats: 20.0,
        velocity: 100,
        release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
        expressions: Vec::new(),
    });
    let midi_library = vec![clip];
    assert_eq!(
        inst.effective_length(&midi_library, 4.0),
        3.0,
        "growing the clip's own content must not move a pinned instance's length"
    );
}
