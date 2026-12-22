//! Which track is selected after a press on Mute or Solo and after a clip lands on a lane,
//! through real frames.

use super::*;
use crate::track_selection::ClickMods;

fn focus_id(app: &SlimphonicApp) -> Option<u64> {
    app.selection.focus()
}

/// The Mute pill (`solo` false) or the Solo pill of row `i`.
fn pill(probe: &TracksLayoutProbe, i: usize, solo: bool) -> egui::Pos2 {
    let row = probe.rows[i].0;
    let dy = if solo { 5.0 } else { -5.0 };
    egui::pos2(
        probe.split_x - MUTE_COL_WIDTH / 2.0 - 4.0,
        row.center().y + dy,
    )
}

#[test]
fn pressing_mute_or_solo_on_an_unselected_track_leaves_the_selection_where_it_was() {
    let (mut app, ctx, probe) = buses(3);
    let ids = app.track_order();
    app.selection = crate::Selection::single(ids[0]);
    click(&mut app, &ctx, pill(&probe, 2, false));
    assert!(app.tracks[2].muted, "Mute toggled");
    assert_eq!(focus_id(&app), Some(ids[0]));
    assert!(app.selection.is_sole(ids[0]));
    click(&mut app, &ctx, pill(&probe, 2, true));
    assert!(app.tracks[2].solo, "Solo toggled");
    assert!(app.selection.is_sole(ids[0]));
}

#[test]
fn mute_on_a_track_outside_a_multi_selection_leaves_the_set() {
    let (mut app, ctx, probe) = buses(3);
    let ids = app.track_order();
    app.selection = crate::Selection::single(ids[0]).click(ids[1], ClickMods::Toggle, &ids);
    let before = app.selection.clone();
    click(&mut app, &ctx, pill(&probe, 2, false));
    assert!(app.tracks[2].muted);
    assert_eq!(app.selection, before);
}

/// Four tracks: a synth with a MIDI clip at 0, an empty instrument, Samples with a clip at
/// beat 1, Recording; nothing selected.
fn lanes() -> (
    SlimphonicApp,
    egui::Context,
    TracksLayoutProbe,
    std::path::PathBuf,
) {
    let (mut app, path) = populated_app();
    app.selection = crate::Selection::None;
    let ctx = crate::fonts::context();
    let probe = layout_at(&mut app, &ctx, 1200.0);
    (app, ctx, probe, path)
}

fn on_lane(app: &SlimphonicApp, probe: &TracksLayoutProbe, i: usize, beat: f32) -> egui::Pos2 {
    let lane = probe.rows[i].1;
    egui::pos2(view_of(app).beat_to_x(lane, beat), lane.center().y)
}

/// A Browser drag: pressed outside the Tracks pane, released at `pos` (a press on the lane
/// would select its track by itself).
fn release_from_browser(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    payload: DragPayload,
    pos: egui::Pos2,
) {
    let button = |at, pressed| egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    let browser = egui::pos2(-50.0, 300.0);
    app.dragging = Some(payload);
    frame(
        app,
        ctx,
        vec![egui::Event::PointerMoved(browser), button(browser, true)],
    );
    frame(app, ctx, vec![egui::Event::PointerMoved(pos)]);
    frame(app, ctx, vec![button(pos, false)]);
}

fn assert_selected(app: &SlimphonicApp, idx: usize) {
    assert!(
        app.selection.is_sole(app.tracks[idx].id),
        "selection {:?}, expected track {idx}",
        app.selection
    );
}

#[test]
fn a_browser_sample_dropped_on_a_lane_selects_that_track() {
    let (mut app, ctx, probe, path) = lanes();
    let recording = 3;
    let before = app.tracks[recording].sample_instances.len();
    let at = on_lane(&app, &probe, recording, 4.5);
    release_from_browser(&mut app, &ctx, DragPayload::Wav(path.clone()), at);
    assert_eq!(app.tracks[recording].sample_instances.len(), before + 1);
    assert_selected(&app, recording);
    let _ = std::fs::remove_file(path);
}

#[test]
fn a_sample_refused_by_a_track_that_takes_none_selects_nothing() {
    let (mut app, ctx, probe, path) = lanes();
    let at = on_lane(&app, &probe, 1, 4.5);
    release_from_browser(&mut app, &ctx, DragPayload::Wav(path.clone()), at);
    assert!(app.tracks[1].sample_instances.is_empty());
    assert_eq!(app.selection, crate::Selection::None);
    let _ = std::fs::remove_file(path);
}

#[test]
fn a_sample_clip_dragged_to_another_track_selects_that_track() {
    let (mut app, ctx, probe, path) = lanes();
    let (from, to) = (2, 3);
    assert_eq!(app.tracks[from].sample_instances.len(), 1);
    let (start, end) = (
        on_lane(&app, &probe, from, 1.5),
        on_lane(&app, &probe, to, 6.5),
    );
    drag(&mut app, &ctx, start, end, 0.2);
    assert_eq!(app.tracks[from].sample_instances.len(), 0, "the clip moved");
    assert_eq!(app.tracks[to].sample_instances.len(), 2);
    assert_selected(&app, to);
    let _ = std::fs::remove_file(path);
}

#[test]
fn a_midi_clip_dragged_to_another_track_selects_that_track() {
    let (mut app, ctx, probe, path) = lanes();
    let (from, to) = (0, 1);
    assert_eq!(app.tracks[from].midi_instances.len(), 1);
    let (start, end) = (
        on_lane(&app, &probe, from, 0.5),
        on_lane(&app, &probe, to, 6.5),
    );
    drag(&mut app, &ctx, start, end, 0.2);
    assert_eq!(app.tracks[to].midi_instances.len(), 1, "the clip moved");
    assert_selected(&app, to);
    let _ = std::fs::remove_file(path);
}

#[test]
fn a_mute_applied_to_a_sound_another_holds_is_refused_with_the_holders_name() {
    let (mut app, ctx, _) = buses(1);
    let id = app.tracks[0].id;
    let mute = |app: &mut SlimphonicApp| {
        let actions = TracksPaneActions {
            toggle_mute: Some(id),
            ..Default::default()
        };
        app.apply_tracks_pane_actions(actions, &ctx, view_of(app), None, false, vec![]);
    };
    let piece = crate::project::pieces::PieceName::Sound(id);
    app.save.locks.others.insert(piece, "studio-pc".into());
    mute(&mut app);
    assert!(!app.tracks[0].muted);
    assert_eq!(
        app.status.text(),
        Some("studio-pc holds this track's Sound")
    );
    app.save.locks.others.clear();
    mute(&mut app);
    assert!(app.tracks[0].muted);
}

#[test]
fn a_rename_and_a_colour_over_two_tracks_skip_the_one_another_holds() {
    let (mut app, ctx, _) = buses(2);
    let ids = app.track_order();
    app.click_track(0, ClickMods::Plain);
    app.click_track(1, ClickMods::Toggle);
    let name = app.tracks[0].name.clone();
    let piece = crate::project::pieces::PieceName::Lane(ids[0]);
    app.save.locks.others.insert(piece, "studio-pc".into());
    let skipped = format!("Skipped {name} (held by studio-pc)");

    let targets = app.menu_targets(0);
    app.rename_tracks(&targets, "Drums");
    assert_eq!(app.tracks[0].name, name);
    assert_eq!(app.tracks[1].name, "Drums", "unique over the renamed alone");
    assert_eq!(app.status.text(), Some(&*skipped));

    let pick = crate::ui::tracks::ColorPick::Set(egui::Color32::RED);
    let actions = TracksPaneActions {
        set_track_color: Some((0, pick)),
        ..Default::default()
    };
    app.status.clear();
    app.apply_tracks_pane_actions(actions, &ctx, view_of(&app), None, false, vec![]);
    let colours = [app.tracks[0].color_override, app.tracks[1].color_override];
    assert_eq!(colours, [None, Some(egui::Color32::RED)]);
    assert_eq!(app.status.text(), Some(&*skipped));
}
