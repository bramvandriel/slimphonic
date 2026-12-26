//! The Cut tool in the Tracks pane through real frames: the overlay that takes the press, a
//! click (a selected clip alone), a drag across lanes, the right button, cut-repeat and Escape.

use super::central_panel_smoke_tests::{clips_on_three_tracks, layout_at, midi_starts, view_of};
use super::*;
use crate::app_clips::SelectedClipInstance;
use crate::ui::widgets::EditTool;
use crate::InstrumentKind;

pub(super) const LEFT: egui::PointerButton = egui::PointerButton::Primary;
const RIGHT: egui::PointerButton = egui::PointerButton::Secondary;

/// Three tracks with a 2-beat clip at beat 0 each (and `more` clips), Cut selected, laid out.
fn rig(placements: &[(usize, f32)]) -> (SlimphonicApp, egui::Context, Vec<SelectedClipInstance>) {
    let (mut app, ctx, sels) = clips_on_three_tracks(placements);
    app.loaded_clip = None;
    app.tracks_view.tool = EditTool::Cut;
    // Two frames: the overlay must exist in the frame before a press to take it.
    layout_at(&mut app, &ctx, 1200.0);
    (app, ctx, sels)
}

pub(super) fn point(
    view: crate::ui::TimelineView,
    ctx: &egui::Context,
    row: usize,
    beat: f32,
) -> egui::Pos2 {
    let probe = TracksLayoutProbe::last(ctx);
    super::central_panel_smoke_tests::lane_point(&view, &probe, row, beat)
}

pub(super) fn frame(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    time: f64,
    mods: egui::Modifiers,
    e: Vec<egui::Event>,
) -> egui::FullOutput {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 700.0),
        )),
        time: Some(time),
        modifiers: mods,
        events: e,
        ..Default::default()
    };
    crate::headless_frame::run_frame(ctx, input, |ui| {
        let ctx = &ui.ctx().clone();
        app.update_listening(ctx);
        app.update_eraser(ctx);
        app.draw_central_panel(ui);
    })
}

/// Presses `button` at `a`, moves to `b` in steps and lets go there.
pub(super) fn press_drag(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    (a, b): (egui::Pos2, egui::Pos2),
    button: egui::PointerButton,
    mods: egui::Modifiers,
) {
    let ev = |pos, pressed| egui::Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers: mods,
    };
    let t0 = ctx.input(|i| i.time) + 1.0;
    frame(
        app,
        ctx,
        t0,
        mods,
        vec![egui::Event::PointerMoved(a), ev(a, true)],
    );
    for step in 1..=10 {
        let pos = a + (b - a) * (step as f32 / 10.0);
        frame(
            app,
            ctx,
            t0 + step as f64 * 0.05,
            mods,
            vec![egui::Event::PointerMoved(pos)],
        );
    }
    frame(app, ctx, t0 + 0.6, mods, vec![ev(b, false)]);
    frame(app, ctx, t0 + 0.7, mods, Vec::new());
}

pub(super) fn press_at(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    p: egui::Pos2,
    button: egui::PointerButton,
) {
    press_drag(app, ctx, (p, p), button, egui::Modifiers::NONE);
}

pub(super) fn sorted_starts(app: &SlimphonicApp, row: usize) -> Vec<f32> {
    let mut s = midi_starts(app, row);
    s.sort_by(f32::total_cmp);
    s
}

fn length_of(app: &SlimphonicApp, row: usize, start: f32) -> f32 {
    let libs = app.clip_libraries();
    app.tracks[row]
        .midi_instances
        .iter()
        .find(|i| (i.placement.start_beat - start).abs() < 1e-4)
        .map(|i| i.effective_length(libs.midi, libs.beats_per_bar))
        .expect("a clip starts there")
}

#[test]
fn cut_overlay_takes_the_press_no_rubber_band_move_menu_or_eraser() {
    let (mut app, ctx, _) = rig(&[(0, 0.0)]);
    let view = view_of(&app);
    let clip = app.midi_library[0].id;
    app.loaded_clip = Some(crate::app_clips::LoadedClip::new(ClipRef::Midi(clip)));
    let at = |row, beat| point(view, &ctx, row, beat);
    let none = egui::Modifiers::NONE;
    // A drag on empty lanes would start the rubber band, a click would stamp the clip on the
    // cursor, a drag from the clip's body past its end would move it.
    press_drag(&mut app, &ctx, (at(1, 0.5), at(2, 6.0)), LEFT, none);
    press_at(&mut app, &ctx, at(2, 3.0), LEFT);
    press_drag(&mut app, &ctx, (at(0, 1.0), at(0, 5.0)), LEFT, none);
    assert_eq!(
        sorted_starts(&app, 0),
        [0.0],
        "the clip stayed where it was, uncut"
    );
    assert_eq!(placement_total(&app), 1, "nothing stamped");
    assert!(
        app.clip_selection.is_empty(),
        "no rubber band selected anything"
    );
    // A right press on empty lane opens no menu; on the clip it cuts, never erases or menus.
    press_at(&mut app, &ctx, at(1, 3.0), RIGHT);
    press_at(&mut app, &ctx, at(0, 1.0), RIGHT);
    assert!(app.dialogs.clip_menu.is_none() && app.eraser_stroke.is_none());
    assert_eq!(
        sorted_starts(&app, 0),
        [0.0],
        "the cut kept the left half, the clip lives"
    );
    assert_eq!(length_of(&app, 0, 0.0), 1.0);
}

fn placement_total(app: &SlimphonicApp) -> usize {
    super::central_panel_smoke_tests::placement_count(app)
}

#[test]
fn a_click_on_a_clip_cuts_it_at_the_snapped_beat_one_undo_step() {
    let (mut app, ctx, _) = rig(&[(0, 0.0), (1, 0.0)]);
    let view = view_of(&app);
    let mark = app.undo_mark();
    press_at(&mut app, &ctx, point(view, &ctx, 0, 1.1), LEFT);
    assert_eq!(
        sorted_starts(&app, 0),
        [0.0, 1.0],
        "1.1 snaps to the line at 1"
    );
    assert_eq!(sorted_starts(&app, 1), [0.0], "the other lane is untouched");
    assert_eq!(
        (length_of(&app, 0, 0.0), length_of(&app, 0, 1.0)),
        (1.0, 1.0)
    );
    assert!(app.made_step_since(mark));
    app.undo();
    assert_eq!(sorted_starts(&app, 0), [0.0], "one undo puts the clip back");
}

#[test]
fn a_click_on_a_selected_clip_cuts_that_clip_only() {
    let (mut app, ctx, sels) = rig(&[(0, 0.0), (1, 0.0), (2, 0.0)]);
    let view = view_of(&app);
    app.clip_selection.extend([sels[0], sels[1]]);
    press_at(&mut app, &ctx, point(view, &ctx, 0, 1.0), LEFT);
    assert_eq!(sorted_starts(&app, 0), [0.0, 1.0]);
    assert_eq!(
        sorted_starts(&app, 1),
        [0.0],
        "the other selected clip is not cut"
    );
    assert_eq!(sorted_starts(&app, 2), [0.0]);
}

/// A temp file removed when it goes out of scope, a failing assert included.
struct TempFile(std::path::PathBuf);
impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[test]
fn cut_line_spans_rows_cuts_folded_skips_frozen_and_tempo_row() {
    // Rows in order: a MIDI lane, a frozen MIDI lane, a folded Group (its member hidden), a
    // sample lane, an automation lane; the tempo row above them all.
    let (mut app, ctx, _) = rig(&[(0, 0.0), (1, 0.0), (2, 0.0)]);
    let view = view_of(&app);
    app.tracks[1].frozen = Some(crate::Frozen::stub());
    let member = app.tracks[2].id;
    let group = app.group_tracks(&[member]).expect("grouped");
    assert!(app.toggle_fold(group));
    let wav = TempFile(crate::app_samples::sample_clip_instance_tests::temp_wav(
        "cut_tool_spans",
        44100,
        44100,
    ));
    let samples = app.add_track(InstrumentKind::Sample);
    app.create_sample_instance(samples, &wav.0, 0.0);
    let automation = app.add_automation_track();
    let clip = app.create_automation_clip(4.0);
    app.create_automation_instance(automation, clip, 0.0);
    app.tempo_row.shown = true;
    let tempo_clip = app.push_library_automation_clip(Vec::new(), 4.0);
    let entry = app
        .automation_library
        .iter_mut()
        .find(|c| c.id == tempo_clip)
        .unwrap();
    (entry.domain, entry.mode) = crate::automation::TEMPO_CLIP;
    assert!(app.place_automation_instance(
        &crate::lane_owner::LaneOwner::TempoRow,
        tempo_clip,
        0.0
    ));
    let probe = layout_at(&mut app, &ctx, 1200.0);
    assert_eq!(probe.rows.len(), 6, "the folded member keeps a 3 px row");
    let (from, to) = (point(view, &ctx, 0, 0.5), point(view, &ctx, 5, 0.5));
    press_drag(&mut app, &ctx, (from, to), LEFT, egui::Modifiers::NONE);
    assert_eq!(sorted_starts(&app, 0), [0.0, 0.5], "the MIDI lane");
    let sample_starts: Vec<f32> = app.tracks[samples]
        .sample_instances
        .iter()
        .map(|c| c.start_beat)
        .collect();
    assert_eq!(sample_starts.len(), 2, "the sample lane: {sample_starts:?}");
    assert_eq!(
        app.tracks[automation].automation_instances.len(),
        2,
        "the automation lane"
    );
    assert_eq!(
        sorted_starts(&app, 1),
        [0.0],
        "the frozen track is untouched"
    );
    assert_eq!(
        sorted_starts(&app, 3), // right under its Group
        [0.0, 0.5],
        "the folded member is cut like any other"
    );
    assert_eq!(
        app.tempo_row.instances.len(),
        1,
        "the tempo row is untouched"
    );
    let status = app.status.text().unwrap_or_default().to_string();
    assert_eq!(
        status,
        crate::app_freeze::unfreeze_to_edit_message(&app.tracks[1].name)
    );
}

#[test]
fn a_lane_another_holds_is_not_cut_or_dragged_and_the_holder_is_named() {
    let (mut app, ctx, _) = rig(&[(0, 0.0), (1, 0.0)]);
    let view = view_of(&app);
    let held = crate::project::pieces::PieceName::Lane(app.tracks[0].id);
    app.save.locks.others.insert(held, "studio-pc".into());
    let (from, to) = (point(view, &ctx, 0, 0.5), point(view, &ctx, 1, 0.5));
    press_drag(&mut app, &ctx, (from, to), LEFT, egui::Modifiers::NONE);
    assert_eq!(sorted_starts(&app, 0), [0.0], "the held lane");
    assert_eq!(sorted_starts(&app, 1), [0.0, 0.5], "the free lane");
    let said = format!("Skipped {} (held by studio-pc)", app.tracks[0].name);
    assert_eq!(app.status.text(), Some(&*said));
    // Under Edit the same lane grabs nothing: the clip's right edge dragged in stays put.
    app.tracks_view.tool = EditTool::Edit;
    layout_at(&mut app, &ctx, 1200.0);
    let (edge, inward) = (point(view, &ctx, 0, 1.98), point(view, &ctx, 0, 1.0));
    press_drag(&mut app, &ctx, (edge, inward), LEFT, egui::Modifiers::NONE);
    assert_eq!(length_of(&app, 0, 0.0), 2.0, "the clip was not trimmed");
}

#[test]
fn a_collapsed_track_is_cut_by_a_line_dragged_across_it() {
    let (mut app, ctx, _) = rig(&[(0, 0.0), (1, 0.0)]);
    let view = view_of(&app);
    app.tracks[1].height.state = crate::track_layout::HeightState::Collapsed;
    layout_at(&mut app, &ctx, 1200.0);
    let (from, to) = (point(view, &ctx, 0, 0.5), point(view, &ctx, 1, 0.5));
    press_drag(&mut app, &ctx, (from, to), LEFT, egui::Modifiers::NONE);
    assert_eq!(sorted_starts(&app, 0), [0.0, 0.5]);
    assert_eq!(sorted_starts(&app, 1), [0.0, 0.5], "the collapsed track");
}

#[test]
fn on_an_unfolded_track_the_line_cuts_only_the_layer_rows_it_crosses() {
    use super::central_panel_smoke_tests::layers::{on_row, unfolded};
    // Under beat 2 a clip on row 0 (from 0.5) and one on row 1 (from 1). From and to are layer
    // rows, `None` the lane above them; then whether row 0's and row 1's clip are cut.
    for (folded, from, to, cut) in [
        (false, Some(1), Some(1), [false, true]),
        (false, Some(0), Some(1), [true, true]),
        (false, None, None, [false, false]),
        (false, None, Some(0), [true, false]),
        (true, None, None, [true, true]),
    ] {
        let name = format!("folded {folded}, {from:?} to {to:?}");
        let (mut app, ctx, path) = unfolded();
        let _wav = TempFile(path);
        if folded {
            app.toggle_layers(app.tracks[2].id);
        }
        app.tracks_view.tool = EditTool::Cut;
        layout_at(&mut app, &ctx, 1200.0);
        let view = view_of(&app);
        let mut at = |row: Option<usize>| match row {
            Some(k) => on_row(&mut app, &ctx, k, 2.0, 20.0),
            None => point(view, &ctx, 2, 2.0),
        };
        let line = (at(from), at(to));
        let ids = [1, 0].map(|i| app.tracks[2].sample_instances[i].id);
        // Whether row 0's and row 1's clip now end at the line.
        let ends_there = |app: &SlimphonicApp| {
            let libs = app.clip_libraries();
            ids.map(|id| {
                let span = libs.span(&app.tracks[2], ClipKind::Sample, id);
                span.is_some_and(|(start, len)| (start + len - 2.0).abs() < 1e-3)
            })
        };
        press_drag(&mut app, &ctx, line, LEFT, egui::Modifiers::NONE);
        assert_eq!(ends_there(&app), cut, "{name}");
        if cut != [false, false] {
            app.undo();
        }
        assert_eq!(ends_there(&app), [false, false], "{name}: one undo step");
        assert_eq!(app.tracks[2].sample_instances.len(), 4, "{name}");
    }
}

#[test]
fn right_drag_cut_drops_shorter() {
    let none = egui::Modifiers::NONE;
    let (mut app, ctx, _) = rig(&[(0, 0.0)]);
    let view = view_of(&app);
    let p = point(view, &ctx, 0, 0.5);
    press_drag(&mut app, &ctx, (p, p), RIGHT, none);
    assert_eq!(sorted_starts(&app, 0), [0.5], "the shorter left part went");
    assert_eq!(length_of(&app, 0, 0.5), 1.5);
    // A right drag from another lane cuts the same way.
    let (mut app, ctx, _) = rig(&[(0, 0.0), (1, 0.0)]);
    let view = view_of(&app);
    let (a, b) = (point(view, &ctx, 1, 1.5), point(view, &ctx, 0, 1.5));
    press_drag(&mut app, &ctx, (a, b), RIGHT, none);
    assert_eq!(sorted_starts(&app, 0), [0.0], "the shorter right part went");
    assert_eq!(sorted_starts(&app, 1), [0.0]);
    assert_eq!(length_of(&app, 1, 0.0), 1.5);
    // Equal halves: the right part goes.
    let (mut app, ctx, _) = rig(&[(0, 0.0)]);
    let view = view_of(&app);
    let p = point(view, &ctx, 0, 1.0);
    press_drag(&mut app, &ctx, (p, p), RIGHT, none);
    assert_eq!(sorted_starts(&app, 0), [0.0]);
    assert_eq!(length_of(&app, 0, 0.0), 1.0);
}

#[test]
fn cut_repeat_cuts_each_grid_line() {
    let (mut app, ctx, _) = rig(&[(0, 0.0)]);
    let view = view_of(&app);
    let m = crate::controls::current().copy();
    let mods = egui::Modifiers {
        shift: m == crate::controls::Modifier::Shift,
        ctrl: m == crate::controls::Modifier::Ctrl,
        command: m == crate::controls::Modifier::Ctrl,
        alt: m == crate::controls::Modifier::Alt,
        ..Default::default()
    };
    let p = point(view, &ctx, 0, 0.5);
    let lines = [0.0, 0.5, 0.75, 1.0, 1.25, 1.5, 1.75];
    press_drag(&mut app, &ctx, (p, p), LEFT, mods);
    assert_eq!(
        sorted_starts(&app, 0),
        lines,
        "every sixteenth line from the click on"
    );
    // The right button repeats too, and keeps every part (as the piano roll does).
    let (mut app, ctx, _) = rig(&[(0, 0.0)]);
    press_drag(&mut app, &ctx, (p, p), RIGHT, mods);
    assert_eq!(sorted_starts(&app, 0), lines);
}

/// `n` tracks with a clip at beat 0 each, Cut selected, laid out; most are below the pane.
fn tall_rig(n: usize) -> (SlimphonicApp, egui::Context, crate::ui::TimelineView) {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    for _ in 0..n {
        app.add_empty_instrument_track();
    }
    let clip = super::central_panel_smoke_tests::place_closed_clip(&mut app, 0);
    for i in 1..n {
        app.create_midi_instance(i, clip, 0.0);
    }
    app.snap_enabled = true;
    app.grid_division = 4;
    app.selection = crate::Selection::None;
    app.tracks_view.tool = EditTool::Cut;
    let ctx = crate::fonts::context();
    layout_at(&mut app, &ctx, 1200.0);
    let view = view_of(&app);
    (app, ctx, view)
}

#[test]
fn a_drag_released_below_the_pane_cuts_only_the_rows_on_screen() {
    let (mut app, ctx, view) = tall_rig(30);
    let drawn = TracksLayoutProbe::last(&ctx).rows.len();
    assert!(drawn < 30, "some rows are off screen");
    let from = point(view, &ctx, 0, 1.0);
    press_drag(
        &mut app,
        &ctx,
        (from, egui::pos2(from.x, 5000.0)),
        LEFT,
        egui::Modifiers::NONE,
    );
    assert_eq!(sorted_starts(&app, 0).len(), 2, "the first row was cut");
    for row in drawn..30 {
        assert_eq!(
            midi_starts(&app, row).len(),
            1,
            "row {row} is below the pane"
        );
    }
}

#[test]
fn a_scroll_while_the_line_is_pressed_cancels_it() {
    let none = egui::Modifiers::NONE;
    let (mut app, ctx, _) = rig(&[(0, 0.0)]);
    let view = view_of(&app);
    let p = point(view, &ctx, 0, 1.0);
    let button = |pressed| egui::Event::PointerButton {
        pos: p,
        button: LEFT,
        pressed,
        modifiers: none,
    };
    frame(
        &mut app,
        &ctx,
        50.0,
        none,
        vec![egui::Event::PointerMoved(p), button(true)],
    );
    let wheel = egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        phase: egui::TouchPhase::Move,
        delta: egui::vec2(0.0, -1.0),
        modifiers: none,
    };
    frame(&mut app, &ctx, 50.1, none, vec![wheel]);
    frame(&mut app, &ctx, 50.2, none, vec![button(false)]);
    frame(&mut app, &ctx, 50.3, none, Vec::new());
    assert_eq!(
        sorted_starts(&app, 0),
        [0.0],
        "the released line cut nothing"
    );
}

#[test]
fn a_press_on_the_scrollbar_scrolls_and_starts_no_cut() {
    let (mut app, ctx, view) = tall_rig(30);
    let probe = TracksLayoutProbe::last(&ctx);
    let x = probe.rows[0].0.right() - 2.0;
    let top = probe.rows[0].0.top() + 4.0;
    let mark = app.undo_mark();
    press_drag(
        &mut app,
        &ctx,
        (egui::pos2(x, top), egui::pos2(x, top + 150.0)),
        LEFT,
        egui::Modifiers::NONE,
    );
    let _ = view;
    assert!(
        app.tracks_view.tracks_scroll_y > 0.0,
        "the bar scrolled the rows"
    );
    assert!(!app.made_step_since(mark), "no cut");
}

#[test]
fn a_browser_clip_dropped_on_a_lane_still_lands_while_the_tool_is_cut() {
    let none = egui::Modifiers::NONE;
    let (mut app, ctx, _) = rig(&[(0, 0.0)]);
    let view = view_of(&app);
    let clip = app.midi_library[0].id;
    let pos = point(view, &ctx, 1, 3.0);
    app.dragging = Some(DragPayload::MidiFromLibrary(clip));
    let button = |pressed| egui::Event::PointerButton {
        pos,
        button: LEFT,
        pressed,
        modifiers: none,
    };
    frame(
        &mut app,
        &ctx,
        60.0,
        none,
        vec![egui::Event::PointerMoved(pos)],
    );
    frame(&mut app, &ctx, 60.1, none, vec![button(true)]);
    frame(&mut app, &ctx, 60.2, none, vec![button(false)]);
    assert_eq!(midi_starts(&app, 1).len(), 1, "the clip landed on the lane");
}

#[test]
fn a_cut_through_empty_space_takes_no_undo_step() {
    let (mut app, ctx, _) = rig(&[(0, 0.0)]);
    let view = view_of(&app);
    let mark = app.undo_mark();
    press_at(&mut app, &ctx, point(view, &ctx, 0, 5.0), LEFT);
    press_drag(
        &mut app,
        &ctx,
        (point(view, &ctx, 1, 3.0), point(view, &ctx, 2, 3.0)),
        LEFT,
        egui::Modifiers::NONE,
    );
    press_drag(
        &mut app,
        &ctx,
        (point(view, &ctx, 0, 4.0), point(view, &ctx, 2, 4.0)),
        RIGHT,
        egui::Modifiers::NONE,
    );
    assert!(!app.made_step_since(mark));
    assert_eq!(sorted_starts(&app, 0), [0.0]);
}

#[test]
fn escape_cancels_a_pressed_cut_line() {
    let none = egui::Modifiers::NONE;
    let (mut app, ctx, _) = rig(&[(0, 0.0)]);
    let view = view_of(&app);
    let p = point(view, &ctx, 0, 1.0);
    let button = |pressed| egui::Event::PointerButton {
        pos: p,
        button: LEFT,
        pressed,
        modifiers: none,
    };
    let key = |pressed| egui::Event::Key {
        key: egui::Key::Escape,
        physical_key: Some(egui::Key::Escape),
        pressed,
        repeat: false,
        modifiers: none,
    };
    frame(
        &mut app,
        &ctx,
        50.0,
        none,
        vec![egui::Event::PointerMoved(p), button(true)],
    );
    frame(&mut app, &ctx, 50.1, none, vec![key(true), key(false)]);
    frame(&mut app, &ctx, 50.2, none, vec![button(false)]);
    frame(&mut app, &ctx, 50.3, none, Vec::new());
    assert_eq!(
        sorted_starts(&app, 0),
        [0.0],
        "the released line cut nothing"
    );
}

#[test]
fn in_edit_and_paint_a_click_on_a_clip_does_not_cut() {
    for tool in [EditTool::Edit, EditTool::Paint] {
        let (mut app, ctx, _) = rig(&[(0, 0.0)]);
        let view = view_of(&app);
        app.tracks_view.tool = tool;
        layout_at(&mut app, &ctx, 1200.0);
        press_at(&mut app, &ctx, point(view, &ctx, 0, 1.0), LEFT);
        assert_eq!(sorted_starts(&app, 0), [0.0], "{tool:?}");
        assert_eq!(
            app.clip_selection.len(),
            1,
            "{tool:?}: the click selected the clip"
        );
    }
}

/// The vertical extent of the knife line a frame painted.
fn knife_span(out: &egui::FullOutput) -> Option<(f32, f32)> {
    let color = crate::theme::palette().selection_stroke;
    out.shapes.iter().find_map(|s| match &s.shape {
        egui::Shape::LineSegment { points, stroke } if stroke.color == color => {
            Some((points[0].y, points[1].y))
        }
        _ => None,
    })
}

#[test]
fn the_knife_line_shows_on_the_hovered_row_until_a_press_then_spans_the_pressed_rows() {
    let none = egui::Modifiers::NONE;
    let (mut app, ctx, _) = rig(&[(0, 0.0)]);
    let view = view_of(&app);
    let rows = TracksLayoutProbe::last(&ctx).rows.clone();
    let (p2, p3) = (point(view, &ctx, 1, 1.0), point(view, &ctx, 2, 1.0));
    let (lane2, lane3) = (rows[1].1, rows[2].1);
    let hover = frame(
        &mut app,
        &ctx,
        50.0,
        none,
        vec![egui::Event::PointerMoved(p2)],
    );
    let (top, bottom) = knife_span(&hover).expect("a line over the hovered row");
    assert!(top >= lane2.top() - 0.5 && bottom <= lane2.bottom() + 0.5);
    let press = egui::Event::PointerButton {
        pos: p2,
        button: LEFT,
        pressed: true,
        modifiers: none,
    };
    frame(&mut app, &ctx, 50.1, none, vec![press]);
    let drag = frame(
        &mut app,
        &ctx,
        50.2,
        none,
        vec![egui::Event::PointerMoved(p3)],
    );
    let (top, bottom) = knife_span(&drag).expect("a line over the pressed rows");
    assert!(top <= lane2.top() + 0.5 && bottom >= lane3.bottom() - 0.5);
}
