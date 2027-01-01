//! A generated (LFO-macher) automation clip through the session model: its
//! renders, how the resolvers play it, the guards that keep hands off its
//! points, its growth to the fades' minimum and its save/load.

use super::*;
use crate::automation::lfo::{Division, LfoGenerator, LfoRate, LfoShape};
use crate::clip_placement::PlacementLength;

fn faded() -> LfoGenerator {
    LfoGenerator {
        fade_in_beats: 8.0,
        fade_out_beats: 8.0,
        ..LfoGenerator::default()
    }
}

/// A generated clip placed on a fresh Automation track at `start`; returns
/// (track index, clip id).
fn placed(app: &mut SlimphonicApp, lfo: LfoGenerator, start: f32) -> (usize, u64) {
    let track = app.add_automation_track();
    let clip = app.create_generated_automation_clip(lfo);
    app.create_automation_instance(track, clip, start);
    app.refresh_generated_automation();
    (track, clip)
}

fn clip(app: &SlimphonicApp, id: u64) -> &automation::AutomationLibraryClip {
    app.automation_library.iter().find(|c| c.id == id).unwrap()
}

#[test]
fn a_new_generated_clip_is_four_bars_long_and_named_in_order() {
    let mut app = SlimphonicApp::for_test();
    let a = app.create_generated_automation_clip(LfoGenerator::default());
    let b = app.create_generated_automation_clip(LfoGenerator::default());
    assert_eq!(clip(&app, a).name, "LFO-macher 1");
    assert_eq!(clip(&app, b).name, "LFO-macher 2");
    assert_eq!(clip(&app, a).length_beats, 16.0);
    assert!(clip(&app, a).is_generated());
}

#[test]
fn a_clips_natural_length_is_never_below_its_fades_minimum() {
    let mut app = SlimphonicApp::for_test();
    let long = LfoGenerator {
        fade_in_beats: 16.0,
        fade_out_beats: 8.0,
        ..LfoGenerator::default()
    };
    let id = app.create_generated_automation_clip(long);
    assert_eq!(clip(&app, id).length_beats, 24.0);
}

/// Any length is rendered the first time it is asked for, so a lane drawn in
/// the frame a resize drag changed the length shows the curve, never the stub
/// (the flicker of a dragged edge); asked again, the same copy comes back.
#[test]
fn a_generated_clip_renders_any_length_it_is_asked_for() {
    let mut app = SlimphonicApp::for_test();
    let (_, id) = placed(&mut app, LfoGenerator::default(), 0.0);
    let c = clip(&app, id);
    let expected = |len: f32| automation::lfo::render(c.generator().unwrap(), 120.0, 4.0, len);
    for length in [6.0, 16.0, 5.25] {
        let first = c.points_for(length);
        assert_eq!(first[..], expected(length)[..], "{length}");
        assert!(std::sync::Arc::ptr_eq(&first, &c.points_for(length)));
    }
}

#[test]
fn a_drawn_clip_plays_its_own_points_shared_until_they_change() {
    let mut app = SlimphonicApp::for_test();
    let id = app.push_library_automation_clip(Vec::new(), 4.0);
    let c = clip(&app, id);
    let shared = c.points_for(4.0);
    assert_eq!(shared[..], c.points[..]);
    assert!(std::sync::Arc::ptr_eq(&shared, &c.points_for(4.0)));
    assert_eq!(c.editable_points(), &c.points[..]);
    let c = app
        .automation_library
        .iter_mut()
        .find(|c| c.id == id)
        .unwrap();
    c.points[0].value = 40.0;
    let edited = c.points_for(4.0);
    assert_eq!(edited[0].value, 40.0, "an edit is seen at once");
    assert!(!std::sync::Arc::ptr_eq(&shared, &edited));
}

#[test]
fn a_tempo_change_renders_a_free_rate_again() {
    let mut app = SlimphonicApp::for_test();
    let hz = LfoGenerator {
        rate: LfoRate::Hz(1.0),
        ..LfoGenerator::default()
    };
    let (_, id) = placed(&mut app, hz, 0.0);
    let before = clip(&app, id).points_for(16.0).to_vec();
    app.tempo_bpm = 60.0;
    app.refresh_generated_automation();
    assert_ne!(clip(&app, id).points_for(16.0)[..], before[..]);
}

/// The natural length is set when the clip is made or edited, so a meter
/// change moves no placement; the next edit sets it at the new meter.
#[test]
fn a_meter_change_keeps_the_clips_length_until_the_next_edit() {
    let mut app = SlimphonicApp::for_test();
    let (_, id) = placed(&mut app, LfoGenerator::default(), 0.0);
    app.time_sig_num = 3;
    app.refresh_generated_automation();
    assert_eq!(clip(&app, id).length_beats, 16.0);
    let deeper = LfoGenerator {
        depth: 80.0,
        ..LfoGenerator::default()
    };
    app.apply_lfo_edits(vec![edit(id, deeper, GestureEdge::Instant)]);
    assert_eq!(clip(&app, id).length_beats, 12.0, "four bars of 3/4");
    assert_eq!(clip(&app, id).points.last().unwrap().time_beats, 12.0);
}

#[test]
fn the_render_cache_drops_the_oldest_length_past_eight() {
    let mut app = SlimphonicApp::for_test();
    let (_, id) = placed(&mut app, LfoGenerator::default(), 0.0);
    let c = clip(&app, id);
    let first = c.points_for(4.0);
    let mut last = first.clone();
    for n in 1..12 {
        last = c.points_for(4.0 + n as f32);
    }
    assert!(std::sync::Arc::ptr_eq(&last, &c.points_for(15.0)));
    assert!(
        !std::sync::Arc::ptr_eq(&first, &c.points_for(4.0)),
        "rendered again"
    );
}

fn free_hz() -> LfoGenerator {
    LfoGenerator {
        rate: LfoRate::Hz(1.0),
        ..LfoGenerator::default()
    }
}

#[test]
fn renders_at_different_tempi_are_cached_side_by_side() {
    let mut app = SlimphonicApp::for_test();
    let (_, id) = placed(&mut app, free_hz(), 0.0);
    let c = clip(&app, id);
    let slow = c.points_at(16.0, 60.0);
    let fast = c.points_at(16.0, 180.0);
    assert_ne!(
        slow[..],
        fast[..],
        "a free-Hz cycle is more beats at a faster tempo"
    );
    assert!(std::sync::Arc::ptr_eq(&slow, &c.points_at(16.0, 60.0)));
    assert!(std::sync::Arc::ptr_eq(&fast, &c.points_at(16.0, 180.0)));
    assert_eq!(
        fast[..],
        automation::lfo::render(c.generator().unwrap(), 180.0, 4.0, 16.0)[..]
    );
}

#[test]
fn a_free_hz_placement_renders_at_the_map_s_tempo_where_it_starts() {
    let mut app = SlimphonicApp::for_test();
    let (track, id) = placed(&mut app, free_hz(), 0.0);
    app.create_automation_instance(track, id, 32.0);
    let target = crate::parameters::ParameterId::PluginParam(
        crate::parameters::ParameterOwner::TrackStrip(app.tracks[track].id),
        0,
    );
    app.aim_lane(track, vec![target]);
    let map = crate::tempo_map::test_ramp_map();
    let resolved = app.resolve_automation_tracks_on(&map);
    let c = clip(&app, id);
    for placement in &resolved[0].clips {
        let bpm = map.bpm_at(f64::from(placement.start_beats)) as f32;
        assert!(std::sync::Arc::ptr_eq(
            &placement.points,
            &c.points_at(16.0, bpm)
        ));
    }
    let [first, second] = &resolved[0].clips[..] else {
        panic!("two placements");
    };
    assert_ne!(
        first.points[..],
        second.points[..],
        "120 and 90 BPM at their starts"
    );
    assert!(
        std::sync::Arc::ptr_eq(&first.points, &c.points_at(16.0, 120.0)),
        "the first placement's render is still cached after the second's"
    );
}

#[test]
fn a_generated_instance_resolves_to_its_render_at_the_instances_start() {
    let mut app = SlimphonicApp::for_test();
    let (track, id) = placed(&mut app, LfoGenerator::default(), 8.0);
    let target = crate::parameters::ParameterId::PluginParam(
        crate::parameters::ParameterOwner::TrackStrip(app.tracks[track].id),
        0,
    );
    app.aim_lane(track, vec![target]);
    let resolved = app.resolve_automation_tracks();
    let placed_clip = &resolved[0].clips[0];
    assert_eq!(
        (placed_clip.start_beats, placed_clip.length_beats),
        (8.0, 16.0)
    );
    // The render itself, shared, not a copy shifted to song time.
    assert!(std::sync::Arc::ptr_eq(
        &placed_clip.points,
        &clip(&app, id).points_for(16.0)
    ));
    assert_eq!(placed_clip.origin_beats, 8.0);
    let again = app.resolve_automation_tracks();
    assert_eq!(again, resolved, "an unchanged lane compares equal");
    // A quarter into the first cycle the sine is at its peak.
    let peak = automation::evaluate_track(&resolved[0], 9.0).unwrap();
    assert!((peak - 75.0).abs() < 0.6, "{peak}");
}

#[test]
fn a_multi_target_lane_shares_one_set_of_points() {
    let mut app = SlimphonicApp::for_test();
    let (track, _) = placed(&mut app, LfoGenerator::default(), 0.0);
    let owner = crate::parameters::ParameterOwner::TrackStrip(app.tracks[track].id);
    app.aim_lane(
        track,
        (0..2).map(|i| crate::parameters::ParameterId::PluginParam(owner, i)),
    );
    let resolved = app.resolve_automation_tracks();
    assert_eq!(resolved.len(), 2);
    assert!(std::sync::Arc::ptr_eq(
        &resolved[0].clips[0].points,
        &resolved[1].clips[0].points
    ));
    assert_eq!(resolved[0], resolved[1].with_target(resolved[0].target));
}

#[test]
fn growing_lifts_a_short_pinned_instance_and_leaves_the_rest() {
    let mut app = SlimphonicApp::for_test();
    let (track, id) = placed(&mut app, LfoGenerator::default(), 0.0);
    let short = app.tracks[track].automation_instances[0].id;
    app.tracks[track].automation_instances[0].placement.length = PlacementLength::Pinned(4.0);
    app.create_automation_instance(track, id, 40.0);
    app.create_automation_instance(track, id, 60.0);
    app.tracks[track].automation_instances[2].placement.length = PlacementLength::Pinned(30.0);
    app.automation_library
        .iter_mut()
        .find(|c| c.id == id)
        .unwrap()
        .set_generator(faded(), 4.0);
    // One on the tempo row, which a generated clip may sit on too.
    let mut on_row = app.tracks[track].automation_instances[0].clone();
    on_row.id = crate::app_state::new_id();
    app.tempo_row.instances.push(on_row);
    app.grow_instances_to_minimum(id);
    assert_eq!(
        app.tempo_row.instances[0].placement.length,
        PlacementLength::Pinned(16.0)
    );
    let lengths: Vec<_> = app.tracks[track]
        .automation_instances
        .iter()
        .map(|i| (i.id == short, i.placement.length))
        .collect();
    assert_eq!(
        lengths[0],
        (true, PlacementLength::Pinned(16.0)),
        "lifted to 2+2 bars"
    );
    assert_eq!(
        lengths[1].1,
        PlacementLength::FollowsClip,
        "following needs nothing"
    );
    assert_eq!(
        lengths[2].1,
        PlacementLength::Pinned(30.0),
        "longer ones stay"
    );
}

#[test]
fn growing_a_drawn_clip_does_nothing() {
    let mut app = SlimphonicApp::for_test();
    let id = app.push_library_automation_clip(Vec::new(), 4.0);
    let track = app.add_automation_track();
    app.create_automation_instance(track, id, 0.0);
    app.tracks[track].automation_instances[0].placement.length = PlacementLength::Pinned(1.0);
    app.grow_instances_to_minimum(id);
    assert_eq!(
        app.tracks[track].automation_instances[0].placement.length,
        PlacementLength::Pinned(1.0)
    );
}

#[test]
fn an_instance_knows_its_clips_minimum_and_that_it_is_generated() {
    let mut app = SlimphonicApp::for_test();
    let (track, id) = placed(&mut app, faded(), 0.0);
    let inst = &app.tracks[track].automation_instances[0];
    assert_eq!(
        inst.minimal_length(&app.automation_library, 4.0),
        Some(16.0)
    );
    assert!(inst.is_generated(&app.automation_library));
    let drawn = app.push_library_automation_clip(Vec::new(), 4.0);
    app.create_automation_instance(track, drawn, 50.0);
    let inst = &app.tracks[track].automation_instances[1];
    assert_eq!(inst.minimal_length(&app.automation_library, 4.0), None);
    assert!(!inst.is_generated(&app.automation_library));
    let _ = id;
}

#[test]
fn no_lane_edit_touches_a_generated_clips_points() {
    let mut app = SlimphonicApp::for_test();
    let (_, id) = placed(&mut app, LfoGenerator::default(), 0.0);
    let before = clip(&app, id).points.clone();
    let undo_depth = app.undo.undo_stack.len();
    use crate::ui::tracks::AutomationPointEdit as Edit;
    let (clip_id, point_id, value, first_frame) = (id, 1, 10.0, true);
    for edit in [
        Edit::Insert {
            clip_id,
            time_beats: 1.0,
            value,
        },
        Edit::Move {
            clip_id,
            point_id,
            time_beats: 1.0,
            value,
            first_frame,
        },
        Edit::MoveValueOnly {
            clip_id,
            point_id,
            value,
            first_frame,
        },
        Edit::Bend {
            clip_id,
            left_point_id: point_id,
            delta_y_px: 5.0,
            height_px: 100.0,
            first_frame,
        },
    ] {
        app.apply_automation_point_edit(edit);
    }
    app.delete_automation_point(id, 1);
    app.erase_automation_point(id, 1);
    assert_eq!(clip(&app, id).points, before);
    assert!(!clip(&app, id).history.can_undo());
    assert_eq!(
        app.undo.undo_stack.len(),
        undo_depth,
        "no undo step for a refused edit"
    );
    assert!(clip(&app, id).editable_points().is_empty());
}

#[test]
fn a_lane_double_click_on_a_generated_clip_opens_the_editor_not_a_point() {
    let mut app = SlimphonicApp::for_test();
    let (_, id) = placed(&mut app, LfoGenerator::default(), 0.0);
    let c = clip(&app, id);
    let map = crate::ui::tracks::AutomationLaneMap::new(
        egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(160.0, 40.0)),
        0.0,
        16.0,
    );
    // Right on the curve, where a drawn clip would take a new point.
    let on_curve = egui::pos2(map.beat_to_x(1.0), map.value_to_y(75.0));
    assert!(matches!(
        crate::ui::tracks::classify_automation_double_click(c, &map, on_curve, None),
        crate::ui::tracks::AutomationDoubleClickOutcome::OpenEditor
    ));
}

#[test]
fn pinning_trims_zeroes_a_generated_instances_trim_only() {
    let mut app = SlimphonicApp::for_test();
    let (track, _) = placed(&mut app, LfoGenerator::default(), 0.0);
    let drawn = app.push_library_automation_clip(Vec::new(), 4.0);
    app.create_automation_instance(track, drawn, 50.0);
    for inst in &mut app.tracks[track].automation_instances {
        inst.placement.trim_start = 1.0;
    }
    app.pin_generated_instance_trims();
    let trims: Vec<f32> = app.tracks[track]
        .automation_instances
        .iter()
        .map(|i| i.placement.trim_start)
        .collect();
    assert_eq!(trims, [0.0, 1.0]);
}

#[test]
fn recording_over_a_generated_instance_leaves_no_trim_on_the_piece_that_survives() {
    let mut app = SlimphonicApp::for_test();
    let (track, _) = placed(&mut app, LfoGenerator::default(), 0.0);
    app.clear_automation_span(track, 0.0, 6.0);
    let inst = &app.tracks[track].automation_instances[0];
    assert_eq!(inst.placement.trim_start, 0.0);
    assert_eq!(inst.placement.start_beat, 6.0);
}

#[test]
fn a_placed_clips_equality_is_by_pointer_then_by_content() {
    let points: std::sync::Arc<[automation::AutomationPoint]> = vec![automation::AutomationPoint {
        id: 1,
        time_beats: 0.0,
        value: 5.0,
        tension: 0.0,
    }]
    .into();
    let a = automation::PlacedAutomationClip::new(0.0, 4.0, points.clone());
    assert_eq!(a, a.clone());
    let same_content = automation::PlacedAutomationClip::new(0.0, 4.0, points.to_vec());
    assert_eq!(a, same_content);
    let mut other = points.to_vec();
    other[0].value = 6.0;
    assert_ne!(a, automation::PlacedAutomationClip::new(0.0, 4.0, other));
}

// Persistence.

fn saved_and_reopened(app: &mut SlimphonicApp, tag: &str) -> SlimphonicApp {
    let dir = std::env::temp_dir().join(format!("slimphonic_lfo_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    app.save_project_as(dir.clone()).expect("save");
    let mut reopened = SlimphonicApp::for_test();
    reopened.open_project(dir.clone()).expect("open");
    std::fs::remove_dir_all(&dir).ok();
    reopened
}

#[test]
fn every_shape_survives_a_save_and_open_and_renders_the_same() {
    for shape in LfoShape::ALL {
        let mut app = SlimphonicApp::for_test();
        let lfo = LfoGenerator {
            shape,
            rate: LfoRate::Synced(Division(11)),
            phase_deg: 33.0,
            centre: 40.0,
            depth: 70.0,
            polarity: crate::automation::lfo::Polarity::UnipolarDown,
            pulse_width: 30.0,
            smooth: 0.4,
            steps: 5,
            fade_in_beats: 4.0,
            fade_in_tension: 0.3,
            fade_out_beats: 4.0,
            fade_out_tension: -0.6,
            seed: 0xdead_beef_1234_5678,
            ..LfoGenerator::default()
        };
        let (track, id) = placed(&mut app, lfo.clone(), 4.0);
        app.tracks[track].automation_instances[0].placement.length = PlacementLength::Pinned(20.0);
        app.refresh_generated_automation();
        let mut reopened = saved_and_reopened(&mut app, &format!("shape_{shape:?}"));
        reopened.refresh_generated_automation();
        let c = reopened
            .automation_library
            .iter()
            .find(|c| c.id == id)
            .unwrap();
        assert_eq!(c.generator(), Some(&lfo), "{shape:?}");
        assert!(c.is_generated());
        let original = clip(&app, id);
        assert_eq!(c.points_for(20.0), original.points_for(20.0), "{shape:?}");
        assert_eq!(
            reopened
                .tracks
                .iter()
                .find_map(|t| t.automation_instances.first())
                .unwrap()
                .placement
                .length,
            PlacementLength::Pinned(20.0)
        );
    }
}

#[test]
fn a_hz_rate_and_a_custom_curve_survive_too() {
    let mut app = SlimphonicApp::for_test();
    let mut lfo = LfoGenerator {
        shape: LfoShape::Custom,
        rate: LfoRate::Hz(2.5),
        ..LfoGenerator::default()
    };
    lfo.custom[1].value = 0.9;
    lfo.custom[1].tension = 0.25;
    let (_, id) = placed(&mut app, lfo.clone(), 0.0);
    let reopened = saved_and_reopened(&mut app, "hz_custom");
    let c = reopened
        .automation_library
        .iter()
        .find(|c| c.id == id)
        .unwrap();
    assert_eq!(c.generator(), Some(&lfo));
}

/// The saved length is the clip's own, not re-derived at the file's meter.
#[test]
fn a_generated_clip_keeps_its_saved_length() {
    let mut app = SlimphonicApp::for_test();
    let (_, id) = placed(&mut app, LfoGenerator::default(), 0.0);
    app.automation_library
        .iter_mut()
        .find(|c| c.id == id)
        .unwrap()
        .set_generated_length(20.0);
    let reopened = saved_and_reopened(&mut app, "length");
    assert_eq!(clip(&reopened, id).length_beats, 20.0);
}

/// The piece file of the one saved automation clip.
fn automation_clip_file(dir: &std::path::Path) -> std::path::PathBuf {
    crate::project::clip_piece(dir, |b| {
        matches!(b, crate::project::pieces::ClipBody::Automation(_))
    })
}

/// A hand-edited file's clip too short for its fades is lifted, with a warning.
#[test]
fn a_saved_length_shorter_than_the_fades_is_lifted() {
    let mut app = SlimphonicApp::for_test();
    let (_, id) = placed(&mut app, faded(), 0.0);
    let dir = std::env::temp_dir().join(format!("slimphonic_lfo_short_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    app.save_project_as(dir.clone()).unwrap();
    let file = automation_clip_file(&dir);
    crate::project::edit_piece(&file, |json: &mut serde_json::Value| {
        json["body"]["length_beats"] = serde_json::json!(4.0);
    });
    let mut reopened = SlimphonicApp::for_test();
    reopened.open_project(dir.clone()).expect("open");
    std::fs::remove_dir_all(&dir).ok();
    assert_eq!(clip(&reopened, id).length_beats, 16.0, "lifted to 2+2 bars");
    assert!(reopened
        .status
        .text()
        .is_some_and(|m| m.contains("shorter than its fades")));
}

#[test]
fn a_generated_clips_points_are_not_written_to_the_file() {
    let mut app = SlimphonicApp::for_test();
    let (_, id) = placed(&mut app, LfoGenerator::default(), 0.0);
    let dir = std::env::temp_dir().join(format!("slimphonic_lfo_nopoints_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    app.save_project_as(dir.clone()).unwrap();
    let json: serde_json::Value = crate::project::read_piece(&automation_clip_file(&dir));
    let entry = &json["body"];
    assert_eq!(entry["id"], id);
    assert!(entry.get("points").is_none(), "{entry}");
    assert_eq!(entry["generator"]["shape"], "sine");
    assert_eq!(entry["generator"]["rate"], "1 bar");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_bad_generator_in_a_file_loads_with_one_warning_per_problem() {
    use crate::load_safety::LoadWarnings;
    use crate::project::{lfo_from_data, lfo_to_data};
    let mut data = lfo_to_data(&LfoGenerator::default());
    data.shape = "wobble".into();
    data.polarity = "sideways".into();
    data.rate = "fortnightly".into();
    data.centre = f32::NAN;
    data.depth = 250.0;
    data.steps = 1000;
    data.custom.truncate(1);
    let mut warnings = LoadWarnings::default();
    let lfo = lfo_from_data(data, "Sweep", &mut warnings);
    let message = warnings.into_status_message("x").unwrap();
    for needle in [
        "shape",
        "polarity",
        "rate",
        "centre",
        "depth",
        "steps",
        "custom curve",
    ] {
        assert_eq!(message.matches(needle).count(), 1, "{needle}: {message}");
    }
    let defaults = LfoGenerator::default();
    assert_eq!(lfo.shape, defaults.shape);
    assert_eq!(lfo.polarity, defaults.polarity);
    assert_eq!(lfo.rate, defaults.rate);
    assert_eq!(lfo.centre, defaults.centre);
    assert_eq!(lfo.depth, 100.0);
    assert_eq!(lfo.steps, 64);
    assert_eq!(lfo.custom, defaults.custom);
    assert!(message.contains("Sweep"));
}

#[test]
fn a_good_generator_loads_without_a_warning() {
    use crate::load_safety::LoadWarnings;
    use crate::project::{lfo_from_data, lfo_to_data};
    let mut warnings = LoadWarnings::default();
    let lfo = lfo_from_data(lfo_to_data(&LfoGenerator::default()), "Ok", &mut warnings);
    assert_eq!(lfo, LfoGenerator::default());
    assert!(warnings.into_status_message("x").is_none());
}

#[test]
fn a_dirty_check_notices_an_edited_generator() {
    let mut app = SlimphonicApp::for_test();
    let (_, id) = placed(&mut app, LfoGenerator::default(), 0.0);
    app.mark_saved();
    let deeper = LfoGenerator {
        depth: 20.0,
        ..LfoGenerator::default()
    };
    assert!(!app.differs_from_saved());
    app.apply_lfo_edits(vec![edit(id, deeper, GestureEdge::Instant)]);
    assert!(app.differs_from_saved());
}

// Editing through `apply_lfo_edits`.

use crate::edit_history::GestureEdge;
use crate::ui::lfo_macher_ui::LfoEdit;

fn edit(clip_id: u64, lfo: LfoGenerator, gesture: GestureEdge) -> LfoEdit {
    LfoEdit {
        clip_id,
        lfo,
        gesture,
    }
}

#[test]
fn an_edit_that_lengthens_the_fades_grows_a_short_instance_inside_the_same_undo_step() {
    let mut app = SlimphonicApp::for_test();
    let (track, id) = placed(&mut app, LfoGenerator::default(), 0.0);
    app.tracks[track].automation_instances[0].placement.length = PlacementLength::Pinned(4.0);
    let undo_depth = app.undo.undo_stack.len();
    app.apply_lfo_edits(vec![edit(id, faded(), GestureEdge::Instant)]);
    assert_eq!(app.undo.undo_stack.len(), undo_depth + 1, "one app step");
    assert_eq!(
        app.tracks[track].automation_instances[0].placement.length,
        PlacementLength::Pinned(16.0)
    );
    assert_eq!(clip(&app, id).generator(), Some(&faded()));
    assert!(clip(&app, id).generator_history.can_undo());
    // The app's undo restores the generator and the length together.
    app.undo();
    assert_eq!(clip(&app, id).generator(), Some(&LfoGenerator::default()));
    assert_eq!(
        app.tracks[track].automation_instances[0].placement.length,
        PlacementLength::Pinned(4.0)
    );
}

#[test]
fn the_editors_undo_restores_the_generator_but_not_the_grown_length() {
    let mut app = SlimphonicApp::for_test();
    let (track, id) = placed(&mut app, LfoGenerator::default(), 0.0);
    app.tracks[track].automation_instances[0].placement.length = PlacementLength::Pinned(4.0);
    app.apply_lfo_edits(vec![edit(id, faded(), GestureEdge::Instant)]);
    let previous = crate::ui::lfo_macher_ui::step_history(
        app.automation_library
            .iter_mut()
            .find(|c| c.id == id)
            .unwrap(),
        crate::edit_history::UndoStep::Undo,
    )
    .unwrap();
    app.set_lfo(id, previous.0, previous.1);
    assert_eq!(clip(&app, id).generator(), Some(&LfoGenerator::default()));
    assert_eq!(
        app.tracks[track].automation_instances[0].placement.length,
        PlacementLength::Pinned(16.0),
        "accepted: the editor's undo leaves the lengths alone"
    );
}

#[test]
fn a_drag_of_edits_is_one_undo_step_and_one_history_entry() {
    let mut app = SlimphonicApp::for_test();
    let (_, id) = placed(&mut app, LfoGenerator::default(), 0.0);
    let undo_depth = app.undo.undo_stack.len();
    for (depth, gesture) in [
        (60.0, GestureEdge::Begin),
        (70.0, GestureEdge::Continue),
        (80.0, GestureEdge::Continue),
    ] {
        let lfo = LfoGenerator {
            depth,
            ..LfoGenerator::default()
        };
        app.apply_lfo_edits(vec![edit(id, lfo, gesture)]);
    }
    assert_eq!(app.undo.undo_stack.len(), undo_depth + 1);
    assert_eq!(clip(&app, id).generator().unwrap().depth, 80.0);
    app.undo();
    assert_eq!(clip(&app, id).generator().unwrap().depth, 50.0);
}

#[test]
fn an_edit_for_a_drawn_or_missing_clip_is_ignored() {
    let mut app = SlimphonicApp::for_test();
    let drawn = app.push_library_automation_clip(Vec::new(), 4.0);
    app.apply_lfo_edits(vec![
        edit(drawn, faded(), GestureEdge::Instant),
        edit(999, faded(), GestureEdge::Instant),
    ]);
    assert!(!clip(&app, drawn).is_generated());
    assert!(app.undo.undo_stack.is_empty());
}

#[test]
fn an_edit_makes_the_pre_pass_render_the_new_curve() {
    let mut app = SlimphonicApp::for_test();
    let (_, id) = placed(&mut app, LfoGenerator::default(), 0.0);
    let before = clip(&app, id).points_for(16.0).to_vec();
    let square = LfoGenerator {
        shape: LfoShape::Square,
        ..LfoGenerator::default()
    };
    app.apply_lfo_edits(vec![edit(id, square, GestureEdge::Instant)]);
    app.refresh_generated_automation();
    assert_ne!(clip(&app, id).points_for(16.0)[..], before[..]);
}
