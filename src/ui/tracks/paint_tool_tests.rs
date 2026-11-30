//! The Paint tool in the Tracks pane through real frames: stamping copies of the clip on the
//! cursor with a press or a drag, the offset a stamp keeps from the grid, one undo step per
//! gesture, and the hint when there is nothing to stamp.

use super::central_panel_smoke_tests::{clips_on_three_tracks, layout_at, view_of};
use super::cut_tool_tests::{frame, point, press_at, press_drag, sorted_starts, LEFT};
use super::*;
use crate::ui::widgets::EditTool;

const NONE: egui::Modifiers = egui::Modifiers::NONE;

/// Three tracks with a 2-beat clip at each `(track, start)`, the first one picked up on the
/// cursor (with its placement, as a click on it loads it), Paint selected, laid out.
fn rig(placements: &[(usize, f32)]) -> (SlimphonicApp, egui::Context) {
    let (mut app, ctx, sels) = clips_on_three_tracks(placements);
    let source = &sels[0];
    let copy = app.tracks[0].clip_instance_copy(ClipKind::Midi, source.instance_id);
    app.loaded_clip = Some(crate::app_clips::LoadedClip::from_placement(
        ClipRef::Midi(app.midi_library[0].id),
        copy,
    ));
    // An instrument track with no instrument takes no stamp; a MIDI track needs none.
    for track in &mut app.tracks[1..] {
        track.kind = crate::TrackKind::Midi;
    }
    app.tracks_view.tool = EditTool::Paint;
    layout_at(&mut app, &ctx, 1200.0);
    (app, ctx)
}

fn steps(app: &SlimphonicApp) -> usize {
    app.undo.undo_stack.len()
}

#[test]
fn paint_drag_one_undo_step_skips_overlaps_leftward() {
    let (mut app, ctx) = rig(&[(0, 0.0), (1, 6.0)]);
    let view = view_of(&app);
    let depth = steps(&app);
    // Rightwards from beat 2, 2 beats a slot: the slot at 6 is occupied and left out.
    press_drag(
        &mut app,
        &ctx,
        (point(view, &ctx, 1, 2.1), point(view, &ctx, 1, 9.5)),
        LEFT,
        NONE,
    );
    assert_eq!(sorted_starts(&app, 1), [2.0, 4.0, 6.0, 8.0]);
    assert_eq!(steps(&app), depth + 1, "the whole drag is one undo step");
    // Leftwards from beat 10.
    press_drag(
        &mut app,
        &ctx,
        (point(view, &ctx, 2, 10.1), point(view, &ctx, 2, 3.0)),
        LEFT,
        NONE,
    );
    assert_eq!(sorted_starts(&app, 2), [2.0, 4.0, 6.0, 8.0, 10.0]);
    assert_eq!(steps(&app), depth + 2);
    app.undo();
    assert!(app.tracks[2].midi_instances.is_empty());
    app.undo();
    assert_eq!(
        sorted_starts(&app, 1),
        [6.0],
        "one undo took every stamp back"
    );
}

#[test]
fn a_click_and_a_paint_press_stamp_the_same_start_off_grid_source() {
    // A quarter grid and a source a sixteenth past its line: copies keep that offset.
    let (mut app, ctx) = rig(&[(0, 0.25)]);
    app.grid_division = 1;
    let view = view_of(&app);
    app.tracks_view.tool = EditTool::Edit;
    press_at(&mut app, &ctx, point(view, &ctx, 1, 4.1), LEFT);
    app.tracks_view.tool = EditTool::Paint;
    press_drag(
        &mut app,
        &ctx,
        (point(view, &ctx, 2, 4.1), point(view, &ctx, 2, 4.7)),
        LEFT,
        NONE,
    );
    assert_eq!(sorted_starts(&app, 1), [4.25], "an Edit click");
    assert_eq!(sorted_starts(&app, 2), [4.25], "a Paint press");
}

#[test]
fn a_paint_click_stamps_once() {
    let (mut app, ctx) = rig(&[(0, 0.0)]);
    let view = view_of(&app);
    let depth = steps(&app);
    press_at(&mut app, &ctx, point(view, &ctx, 1, 4.1), LEFT);
    assert_eq!(sorted_starts(&app, 1), [4.0]);
    assert_eq!(steps(&app), depth + 1);
}

#[test]
fn a_fast_drag_fills_every_slot() {
    let (mut app, ctx) = rig(&[(0, 0.0)]);
    let view = view_of(&app);
    let (a, b) = (point(view, &ctx, 1, 2.1), point(view, &ctx, 1, 13.0));
    let none = NONE;
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: LEFT,
        pressed,
        modifiers: none,
    };
    let t = ctx.input(|i| i.time) + 1.0;
    frame(
        &mut app,
        &ctx,
        t,
        none,
        vec![egui::Event::PointerMoved(a), button(a, true)],
    );
    // The pointer jumps six slots in one frame, then the button is let go there.
    frame(
        &mut app,
        &ctx,
        t + 0.1,
        none,
        vec![egui::Event::PointerMoved(b)],
    );
    frame(&mut app, &ctx, t + 0.2, none, vec![button(b, false)]);
    frame(&mut app, &ctx, t + 0.3, none, Vec::new());
    assert_eq!(
        sorted_starts(&app, 1),
        [2.0, 4.0, 6.0, 8.0, 10.0, 12.0],
        "no slot is skipped by a jump"
    );
}

#[test]
fn paint_with_nothing_loaded_shows_the_hint() {
    let (mut app, ctx) = rig(&[(0, 0.0)]);
    app.loaded_clip = None;
    let view = view_of(&app);
    let depth = steps(&app);
    press_drag(
        &mut app,
        &ctx,
        (point(view, &ctx, 1, 2.1), point(view, &ctx, 1, 9.5)),
        LEFT,
        NONE,
    );
    assert!(sorted_starts(&app, 1).is_empty(), "nothing stamped");
    assert_eq!(steps(&app), depth, "no undo step");
    assert_eq!(
        app.status.text(),
        Some("Click a clip first to pick it up"),
        "the Status bar says how"
    );
}

#[test]
fn paint_on_a_clip_selects_and_moves_as_edit() {
    let (mut app, ctx) = rig(&[(0, 0.0)]);
    let view = view_of(&app);
    press_at(&mut app, &ctx, point(view, &ctx, 0, 1.0), LEFT);
    assert_eq!(app.clip_selection.len(), 1, "the click selected the clip");
    press_drag(
        &mut app,
        &ctx,
        (point(view, &ctx, 0, 1.0), point(view, &ctx, 1, 5.0)),
        LEFT,
        NONE,
    );
    assert!(app.tracks[0].midi_instances.is_empty(), "the clip moved");
    assert_eq!(app.tracks[1].midi_instances.len(), 1, "nothing was stamped");
}

#[test]
fn painted_copies_share_the_library_clip() {
    let (mut app, ctx) = rig(&[(0, 0.0)]);
    let view = view_of(&app);
    press_drag(
        &mut app,
        &ctx,
        (point(view, &ctx, 1, 2.1), point(view, &ctx, 1, 9.5)),
        LEFT,
        NONE,
    );
    let library = app.midi_library[0].id;
    let copies = &app.tracks[1].midi_instances;
    assert_eq!(copies.len(), 4);
    assert!(copies.iter().all(|c| c.midi_id == library));
    assert_eq!(app.midi_library.len(), 1, "no new library clip");
}

#[test]
fn a_drag_whose_first_slot_is_skipped_is_its_own_undo_step() {
    // A clip at 5 leaves the gap 4..5, shorter than the 2-beat copy.
    let (mut app, ctx) = rig(&[(0, 0.0), (1, 5.0)]);
    let view = view_of(&app);
    press_drag(
        &mut app,
        &ctx,
        (point(view, &ctx, 1, 0.1), point(view, &ctx, 1, 3.0)),
        LEFT,
        NONE,
    );
    assert_eq!(sorted_starts(&app, 1), [0.0, 2.0, 5.0]);
    let depth = steps(&app);
    press_drag(
        &mut app,
        &ctx,
        (point(view, &ctx, 1, 4.1), point(view, &ctx, 1, 11.0)),
        LEFT,
        NONE,
    );
    assert_eq!(sorted_starts(&app, 1), [0.0, 2.0, 5.0, 8.0, 10.0]);
    assert_eq!(steps(&app), depth + 1);
    app.undo();
    assert_eq!(
        sorted_starts(&app, 1),
        [0.0, 2.0, 5.0],
        "the second drag's undo leaves the first run"
    );
    app.undo();
    assert_eq!(
        sorted_starts(&app, 1),
        [5.0],
        "the first run has its own step"
    );
}

#[test]
fn a_one_bar_clip_painted_in_seven_eight_sits_on_the_bar_lines() {
    let (mut app, ctx) = rig(&[(0, 0.0)]);
    app.time_sig_num = 7;
    app.time_sig_den = 8;
    app.grid_division = 1;
    app.tracks[0].midi_instances[0].placement.length =
        crate::clip_placement::PlacementLength::Pinned(3.5);
    let id = app.tracks[0].midi_instances[0].id;
    app.loaded_clip = Some(crate::app_clips::LoadedClip::from_placement(
        ClipRef::Midi(app.midi_library[0].id),
        app.tracks[0].clip_instance_copy(ClipKind::Midi, id),
    ));
    layout_at(&mut app, &ctx, 1200.0);
    let view = view_of(&app);
    press_drag(
        &mut app,
        &ctx,
        (point(view, &ctx, 1, 0.1), point(view, &ctx, 1, 13.6)),
        LEFT,
        NONE,
    );
    assert_eq!(sorted_starts(&app, 1), [0.0, 3.5, 7.0, 10.5]);
}

#[test]
fn snap_off_stamps_from_the_pointer_in_exact_lengths() {
    let (mut app, ctx) = rig(&[(0, 0.0)]);
    app.snap_enabled = false;
    let view = view_of(&app);
    let a = point(view, &ctx, 1, 2.13);
    let lane = TracksLayoutProbe::last(&ctx).rows[1].1;
    press_drag(&mut app, &ctx, (a, point(view, &ctx, 1, 9.0)), LEFT, NONE);
    let starts = sorted_starts(&app, 1);
    assert!(
        (starts[0] - view.x_to_beat(lane, a.x)).abs() < 1e-3,
        "{starts:?}"
    );
    assert!(starts.len() >= 3);
    assert!(starts.windows(2).all(|w| (w[1] - w[0] - 2.0).abs() < 1e-4));
}

#[test]
fn paint_stamps_an_automation_clip_on_an_automation_lane() {
    let (mut app, ctx) = rig(&[(0, 0.0)]);
    let idx = app.add_automation_track();
    let clip = app.create_automation_clip(4.0);
    app.stamp_clips(
        idx,
        &crate::app_clips::LoadedClip::new(ClipRef::Automation(clip)),
        &[0.0],
        crate::edit_history::GestureEdge::Instant,
    );
    let source = app.tracks[idx].automation_instances[0].id;
    app.loaded_clip = Some(crate::app_clips::LoadedClip::from_placement(
        ClipRef::Automation(clip),
        app.tracks[idx].clip_instance_copy(ClipKind::Automation, source),
    ));
    layout_at(&mut app, &ctx, 1200.0);
    let view = view_of(&app);
    let depth = steps(&app);
    press_drag(
        &mut app,
        &ctx,
        (point(view, &ctx, idx, 8.1), point(view, &ctx, idx, 13.0)),
        LEFT,
        NONE,
    );
    let mut starts: Vec<f32> = app.tracks[idx]
        .automation_instances
        .iter()
        .map(|c| c.placement.start_beat)
        .collect();
    starts.sort_by(f32::total_cmp);
    assert_eq!(starts, [0.0, 8.0, 12.0]);
    assert_eq!(steps(&app), depth + 1);
}

/// How far each start sits past its quarter-beat grid line.
fn offsets(starts: &[f32]) -> Vec<f32> {
    starts.iter().map(|s| (s - s.floor()).abs()).collect()
}

#[test]
fn every_painted_copy_of_an_off_grid_clip_keeps_its_offset() {
    let (mut app, ctx) = rig(&[(0, 0.25)]);
    app.grid_division = 1;
    let view = view_of(&app);
    press_drag(
        &mut app,
        &ctx,
        (point(view, &ctx, 1, 4.1), point(view, &ctx, 1, 12.5)),
        LEFT,
        NONE,
    );
    let starts = sorted_starts(&app, 1);
    assert!(starts.len() >= 4, "{starts:?}");
    assert!(
        offsets(&starts).iter().all(|o| (o - 0.25).abs() < 1e-4),
        "{starts:?}"
    );
    press_at(&mut app, &ctx, point(view, &ctx, 2, 4.1), LEFT);
    assert_eq!(
        sorted_starts(&app, 2)[0],
        starts[0],
        "the same as one click"
    );
}

#[test]
fn every_painted_copy_of_an_off_grid_sample_clip_keeps_its_offset() {
    let (mut app, ctx) = rig(&[(0, 0.0)]);
    let idx = app.add_track(crate::InstrumentKind::Sample);
    let path =
        crate::app_samples::sample_clip_instance_tests::temp_wav("paint_offset", 44100, 44100);
    let sample = app.create_sample_instance(idx, &path, 0.25).unwrap();
    let source = app.tracks[idx].sample_instances[0].id;
    app.loaded_clip = Some(crate::app_clips::LoadedClip::from_placement(
        ClipRef::Sample(sample),
        app.tracks[idx].clip_instance_copy(ClipKind::Sample, source),
    ));
    app.grid_division = 1;
    layout_at(&mut app, &ctx, 1200.0);
    let view = view_of(&app);
    press_drag(
        &mut app,
        &ctx,
        (point(view, &ctx, idx, 8.1), point(view, &ctx, idx, 20.0)),
        LEFT,
        NONE,
    );
    let mut starts: Vec<f32> = app.tracks[idx]
        .sample_instances
        .iter()
        .map(|c| c.placement.start_beat)
        .filter(|s| *s > 1.0)
        .collect();
    starts.sort_by(f32::total_cmp);
    assert!(starts.len() >= 4, "{starts:?}");
    assert!(
        offsets(&starts).iter().all(|o| (o - 0.25).abs() < 1e-4),
        "{starts:?}"
    );
    let _ = std::fs::remove_file(path);
}

#[test]
fn paint_stamps_a_sample_clip_end_to_end_without_overlap() {
    let (mut app, ctx) = rig(&[(0, 0.0)]);
    let idx = app.add_track(crate::InstrumentKind::Sample);
    let path =
        crate::app_samples::sample_clip_instance_tests::temp_wav("paint_sample", 44100, 44100);
    let sample = app.create_sample_instance(idx, &path, 0.0).unwrap();
    let source = app.tracks[idx].sample_instances[0].id;
    app.loaded_clip = Some(crate::app_clips::LoadedClip::from_placement(
        ClipRef::Sample(sample),
        app.tracks[idx].clip_instance_copy(ClipKind::Sample, source),
    ));
    layout_at(&mut app, &ctx, 1200.0);
    let view = view_of(&app);
    press_drag(
        &mut app,
        &ctx,
        (point(view, &ctx, idx, 8.1), point(view, &ctx, idx, 20.0)),
        LEFT,
        NONE,
    );
    let libs = app.clip_libraries();
    let mut spans: Vec<(f32, f32)> = app.tracks[idx]
        .sample_instances
        .iter()
        .map(|c| {
            (
                c.placement.start_beat,
                c.length_beats(libs.sample, &libs.map),
            )
        })
        .collect();
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    assert!(spans.len() >= 4, "{spans:?}");
    assert!(
        spans.windows(2).all(|w| w[0].0 + w[0].1 <= w[1].0 + 1e-4),
        "{spans:?}"
    );
    let _ = std::fs::remove_file(path);
}

#[test]
fn a_picked_up_clip_of_the_wrong_kind_stamps_nothing_and_shows_no_hint() {
    let (mut app, ctx) = rig(&[(0, 0.0)]);
    let idx = app.add_automation_track();
    layout_at(&mut app, &ctx, 1200.0);
    let view = view_of(&app);
    let depth = steps(&app);
    press_drag(
        &mut app,
        &ctx,
        (point(view, &ctx, idx, 2.1), point(view, &ctx, idx, 9.0)),
        LEFT,
        NONE,
    );
    assert!(app.tracks[idx].automation_instances.is_empty());
    assert_eq!(steps(&app), depth);
    assert_ne!(app.status.text(), Some("Click a clip first to pick it up"));
}

#[test]
fn a_paint_press_stamps_the_clip_the_browser_loaded_on_the_grid() {
    let (mut app, ctx) = rig(&[(0, 0.25)]);
    let clip = app.midi_library[0].id;
    // What a Browser click on the clip's row leaves on the cursor: the untrimmed clip.
    app.loaded_clip = Some(crate::app_clips::LoadedClip::new(ClipRef::Midi(clip)));
    let view = view_of(&app);
    press_at(&mut app, &ctx, point(view, &ctx, 1, 4.1), LEFT);
    assert_eq!(sorted_starts(&app, 1), [4.0], "on the grid, no offset");
}
