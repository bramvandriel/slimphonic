//! The Listen tool in the Tracks pane through real frames: a held press on a lane plays from
//! its snapped beat and the release puts everything back, and no primary gesture edits.

use super::central_panel_smoke_tests::{clips_on_three_tracks, layout_at, view_of};
use super::cut_tool_tests::{frame, point, press_at, press_drag, sorted_starts, LEFT};
use super::*;
use crate::audio_backend::fake::FakeBackend;
use crate::ui::widgets::EditTool;

const RIGHT: egui::PointerButton = egui::PointerButton::Secondary;
const NONE: egui::Modifiers = egui::Modifiers::NONE;

/// Three tracks with a 2-beat clip at each `(track, start)`, `tool` selected, laid out.
fn rig(tool: EditTool, placements: &[(usize, f32)]) -> (SlimphonicApp, egui::Context) {
    let (mut app, ctx, _) = clips_on_three_tracks(placements);
    app.loaded_clip = None;
    app.tracks_view.tool = tool;
    layout_at(&mut app, &ctx, 1200.0);
    (app, ctx)
}

#[test]
fn a_held_press_on_a_lane_plays_from_its_snapped_beat_and_the_release_puts_everything_back() {
    let (mut app, ctx) = rig(EditTool::Listen, &[(0, 0.0)]);
    let (backend, driver) = FakeBackend::new((48_000, 48_000));
    app.audio = Some(crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap());
    app.playhead_beats = 5.0;
    let start = app.transport_start;
    let at = point(view_of(&app), &ctx, 1, 4.1);
    let button = |pressed| egui::Event::PointerButton {
        pos: at,
        button: LEFT,
        pressed,
        modifiers: NONE,
    };
    let t = ctx.input(|i| i.time) + 1.0;
    frame(
        &mut app,
        &ctx,
        t,
        NONE,
        vec![egui::Event::PointerMoved(at), button(true)],
    );
    driver.pump(256);
    frame(&mut app, &ctx, t + 0.1, NONE, Vec::new());
    assert!(app.playing, "a held press plays");
    let beat = app.audio.as_ref().unwrap().playhead_beats();
    assert!(
        (4.0..4.1).contains(&beat),
        "from the grid line left of 4.1, at {beat}"
    );
    frame(&mut app, &ctx, t + 0.2, NONE, vec![button(false)]);
    frame(&mut app, &ctx, t + 0.3, NONE, Vec::new());
    assert!(!app.playing);
    assert_eq!((app.playhead_beats, app.transport_start), (5.0, start));
    assert_eq!(app.selection, crate::Selection::None);
}

#[test]
fn under_listen_no_primary_press_selects_moves_or_stamps() {
    let (mut app, ctx) = rig(EditTool::Listen, &[(0, 0.0)]);
    app.loaded_clip = Some(crate::app_clips::LoadedClip::new(ClipRef::Midi(
        app.midi_library[0].id,
    )));
    let view = view_of(&app);
    let at = |row, beat| point(view, &ctx, row, beat);
    press_drag(&mut app, &ctx, (at(0, 1.0), at(0, 5.0)), LEFT, NONE);
    press_drag(&mut app, &ctx, (at(1, 0.5), at(2, 6.0)), LEFT, NONE);
    press_at(&mut app, &ctx, at(2, 3.0), LEFT);
    assert_eq!(sorted_starts(&app, 0), [0.0], "the clip stayed");
    assert!(app.clip_selection.is_empty() && app.selection == crate::Selection::None);
    assert_eq!(super::central_panel_smoke_tests::placement_count(&app), 1);
}

/// An automation track with a three-point clip, its middle point's menu opened by a
/// shift+right-click and "Delete" clicked: how many points the clip has left.
fn points_left_after_a_menu_delete(app: &mut SlimphonicApp, ctx: &egui::Context) -> usize {
    let track = app.add_automation_track();
    let clip_id = app.create_automation_clip(4.0);
    app.create_automation_instance(track, clip_id, 0.0);
    let new_point = |id, time_beats, value| crate::automation::AutomationPoint {
        id,
        time_beats,
        value,
        tension: 0.0,
    };
    let clip = app
        .automation_library
        .iter_mut()
        .find(|c| c.id == clip_id)
        .unwrap();
    clip.points = vec![
        new_point(1, 0.0, 40.0),
        new_point(2, 2.0, 60.0),
        new_point(3, 4.0, 40.0),
    ];
    clip.next_point_id = 4;
    layout_at(app, ctx, 1200.0);
    let view = view_of(app);
    let lane = crate::ui::tracks::TracksLayoutProbe::last(ctx).rows[track].1;
    let mut time = ctx.input(|i| i.time) + 1.0;
    let mut step = |app: &mut SlimphonicApp, mods, events| {
        time += 0.05;
        frame(app, ctx, time, mods, events)
    };
    let shift = egui::Modifiers::SHIFT;
    let button = |pos, button, pressed, modifiers| egui::Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers,
    };
    let x = point(view, ctx, track, 2.0).x;
    // The menu's "Delete" entry shows once a shift+right-click has landed on the point.
    let mut y = lane.top() + 2.0;
    let delete = loop {
        assert!(y < lane.bottom(), "no point menu opened");
        let at = egui::pos2(x, y);
        step(app, shift, vec![egui::Event::PointerMoved(at)]);
        step(app, shift, vec![button(at, RIGHT, true, shift)]);
        step(app, shift, vec![button(at, RIGHT, false, shift)]);
        let out = step(app, NONE, Vec::new());
        if let Some(rect) = crate::ui::panel_probe::find_text(&out.shapes, "Delete") {
            break rect.center();
        }
        y += 3.0;
    };
    step(app, NONE, vec![egui::Event::PointerMoved(delete)]);
    step(app, NONE, vec![button(delete, LEFT, true, NONE)]);
    step(app, NONE, vec![button(delete, LEFT, false, NONE)]);
    step(app, NONE, Vec::new());
    app.automation_library
        .iter()
        .find(|c| c.id == clip_id)
        .unwrap()
        .points
        .len()
}

#[test]
fn a_right_click_on_a_clip_or_a_point_menu_pick_does_the_same_under_listen_as_under_edit() {
    let outcome = |tool| {
        let (mut app, ctx) = rig(tool, &[(0, 0.0)]);
        let at = point(view_of(&app), &ctx, 0, 1.0);
        press_at(&mut app, &ctx, at, RIGHT);
        let clip = (sorted_starts(&app, 0), app.dialogs.clip_menu.is_some());
        (clip, points_left_after_a_menu_delete(&mut app, &ctx))
    };
    let edit = outcome(EditTool::Edit);
    assert_ne!(
        edit.0,
        (vec![0.0], false),
        "the right button does something"
    );
    assert_eq!(edit.1, 2, "the menu's Delete removed the middle point");
    assert_eq!(outcome(EditTool::Listen), edit);
}

#[test]
fn a_press_on_a_frozen_lane_plays_only_under_listen() {
    for (tool, plays) in [(EditTool::Edit, false), (EditTool::Listen, true)] {
        let (mut app, ctx) = rig(tool, &[(0, 0.0), (1, 0.0)]);
        app.tracks[1].frozen = Some(crate::Frozen::stub());
        let (backend, driver) = FakeBackend::new((48_000, 48_000));
        app.audio = Some(crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap());
        let at = point(view_of(&app), &ctx, 1, 1.0);
        let t = ctx.input(|i| i.time) + 1.0;
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: LEFT,
            pressed,
            modifiers: NONE,
        };
        frame(
            &mut app,
            &ctx,
            t,
            NONE,
            vec![egui::Event::PointerMoved(at), button(true)],
        );
        assert_eq!(app.tracks_view.listening.is_some(), plays, "{tool:?}");
        driver.pump(256);
        frame(&mut app, &ctx, t + 0.1, NONE, Vec::new());
        assert_eq!(app.playing, plays, "{tool:?}");
    }
}
