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

#[test]
fn a_right_click_on_a_clip_does_the_same_under_listen_as_under_edit() {
    let outcome = |tool| {
        let (mut app, ctx) = rig(tool, &[(0, 0.0)]);
        let at = point(view_of(&app), &ctx, 0, 1.0);
        press_at(&mut app, &ctx, at, RIGHT);
        (sorted_starts(&app, 0), app.dialogs.clip_menu.is_some())
    };
    let edit = outcome(EditTool::Edit);
    assert_ne!(edit, (vec![0.0], false), "the right button does something");
    assert_eq!(outcome(EditTool::Listen), edit);
}
