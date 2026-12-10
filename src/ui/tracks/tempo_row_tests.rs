//! Test-only: the tempo row in the Tracks pane through real frames and pointer input.

use super::central_panel_smoke_tests::{
    both_panes, click, click_with, drag_with, frame, key, layout_at, painted_texts, view_of,
};
use super::*;
use crate::automation::tempo::percent_of_bpm;
use crate::automation::{ClipDomain, ClipMode, ADJUSTMENT_CLIP, TEMPO_CLIP};
use crate::lane_owner::LaneOwner;
use crate::track_layout::timeline_header_height;
use crate::InstrumentKind;

fn app_with_track() -> (SlimphonicApp, egui::Context) {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    app.tempo_bpm = 120.0;
    app.add_track(InstrumentKind::Bus);
    app.selection = crate::Selection::None;
    app.tempo_row.shown = true;
    (app, crate::fonts::context())
}

fn tempo_clip(app: &mut SlimphonicApp, kind: (ClipDomain, ClipMode), percent: f32) -> u64 {
    let id = app.push_library_automation_clip(Vec::new(), 4.0);
    let clip = app
        .automation_library
        .iter_mut()
        .find(|c| c.id == id)
        .unwrap();
    (clip.domain, clip.mode) = kind;
    clip.points.iter_mut().for_each(|p| p.value = percent);
    id
}

fn place(app: &mut SlimphonicApp, clip: u64, beat: f32) {
    assert!(app.place_automation_instance(&LaneOwner::TempoRow, clip, beat));
}

fn lane_of(probe: &TracksLayoutProbe) -> egui::Rect {
    let row = probe.tempo_row.expect("the tempo row shows");
    egui::Rect::from_x_y_ranges(probe.split_x..=row.right(), row.y_range())
}

fn lane_point(app: &SlimphonicApp, probe: &TracksLayoutProbe, beat: f32) -> egui::Pos2 {
    let lane = lane_of(probe);
    egui::pos2(view_of(app).beat_to_x(lane, beat), lane.center().y)
}

fn shapes(app: &mut SlimphonicApp, ctx: &egui::Context) -> Vec<egui::Shape> {
    fn flat(s: &egui::Shape, out: &mut Vec<egui::Shape>) {
        match s {
            egui::Shape::Vec(v) => v.iter().for_each(|s| flat(s, out)),
            other => out.push(other.clone()),
        }
    }
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 700.0),
        )),
        ..Default::default()
    };
    let output = crate::headless_frame::run_frame(ctx, input, |ui| {
        app.draw_central_panel(ui);
    });
    let mut out = Vec::new();
    output.shapes.iter().for_each(|c| flat(&c.shape, &mut out));
    out
}

#[test]
fn only_the_toggle_shows_the_row_and_an_empty_shown_row_stays() {
    let (mut app, ctx) = app_with_track();
    app.tempo_row.shown = false;
    assert!(layout_at(&mut app, &ctx, 1200.0).tempo_row.is_none());
    let clip = tempo_clip(&mut app, TEMPO_CLIP, 50.0);
    place(&mut app, clip, 0.0);
    assert!(
        layout_at(&mut app, &ctx, 1200.0).tempo_row.is_none(),
        "a clip alone does not show the row"
    );
    app.set_tempo_row_shown(true);
    assert!(layout_at(&mut app, &ctx, 1200.0).tempo_row.is_some());
    let id = app.tempo_row.instances[0].id;
    app.remove_automation_instance(&LaneOwner::TempoRow, id);
    app.refresh_tempo_row();
    assert!(
        layout_at(&mut app, &ctx, 1200.0).tempo_row.is_some(),
        "the empty row stays"
    );
}

/// A height button of the tempo row, if the last frame drew it.
fn tempo_button(ctx: &egui::Context, step: HeightStep) -> Option<egui::Rect> {
    ctx.data(|d| {
        d.get_temp(egui::Id::new((
            "height_button_probe",
            header::RowId::TempoRow.probe_key(),
            step,
        )))
    })
}

fn header_point(probe: &TracksLayoutProbe) -> egui::Pos2 {
    let rect = probe.tempo_row.unwrap();
    egui::pos2(rect.left() + 4.0, rect.center().y)
}

#[test]
fn clicking_the_tempo_header_selects_the_row_and_only_it() {
    let (mut app, ctx) = app_with_track();
    app.click_track(0, crate::track_selection::ClickMods::Plain);
    let probe = layout_at(&mut app, &ctx, 1200.0);
    click(&mut app, &ctx, header_point(&probe));
    assert_eq!(app.selection, crate::Selection::TempoRow);
    let visuals = crate::track_selection::row_visuals(&app.tracks, &app.selection);
    assert!(visuals
        .values()
        .all(|v| *v == crate::track_selection::RowVisual::Default));
}

#[test]
fn a_selected_tempo_row_shows_the_standard_height_buttons_and_they_step_only_the_row() {
    let (mut app, ctx) = app_with_track();
    let before = app.tracks[0].height;
    app.selection = crate::Selection::TempoRow;
    let probe = layout_at(&mut app, &ctx, 1200.0);
    assert_eq!(
        probe.tempo_row.unwrap().height(),
        app.tracks_view.track_layout_config.standard_height
    );
    let minus = tempo_button(&ctx, HeightStep::Smaller).expect("minus is drawn");
    assert!(
        tempo_button(&ctx, HeightStep::Larger).is_none(),
        "the tempo row never grows past Standard, so it has no \"+\""
    );
    click(&mut app, &ctx, minus.center());
    assert_eq!(app.tempo_row.height.state, HeightState::Collapsed);
    assert_eq!(app.tracks[0].height, before);
    assert_eq!(app.selection, crate::Selection::TempoRow);
    let probe = layout_at(&mut app, &ctx, 1200.0);
    assert_eq!(
        probe.tempo_row.unwrap().height(),
        app.tracks_view.track_layout_config.collapsed_height
    );
}

#[test]
fn an_unselected_tempo_row_shows_no_height_buttons() {
    let (mut app, ctx) = app_with_track();
    layout_at(&mut app, &ctx, 1200.0);
    assert!(tempo_button(&ctx, HeightStep::Smaller).is_none());
    assert!(tempo_button(&ctx, HeightStep::Larger).is_none());
}

#[test]
fn a_click_on_the_collapsed_tempo_line_selects_then_a_second_click_expands_it() {
    let (mut app, ctx) = app_with_track();
    app.tempo_row.height.state = HeightState::Collapsed;
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let rect = probe.tempo_row.unwrap();
    let on_line = egui::pos2(rect.center().x, rect.center().y);
    click(&mut app, &ctx, on_line);
    assert_eq!(app.selection, crate::Selection::TempoRow);
    assert_eq!(app.tempo_row.height.state, HeightState::Collapsed);
    layout_at(&mut app, &ctx, 1200.0);
    click(&mut app, &ctx, on_line);
    assert_eq!(app.tempo_row.height.state, HeightState::Standard);
}

#[test]
fn a_track_click_replaces_the_tempo_row_selection() {
    let (mut app, _ctx) = app_with_track();
    app.selection = crate::Selection::TempoRow;
    app.click_track(0, crate::track_selection::ClickMods::Plain);
    assert_eq!(app.selection, crate::Selection::single(app.tracks[0].id));
}

#[test]
fn the_rows_below_move_down_by_the_header_height_and_the_mixer_follows() {
    let (mut app, ctx) = app_with_track();
    app.tempo_row.shown = false;
    let (bare, _) = both_panes(&mut app, &ctx);
    app.tempo_row.shown = true;
    let (probe, mixer) = both_panes(&mut app, &ctx);
    let spacing = app.tracks_view.track_layout_config.track_spacing;
    let tempo = probe.tempo_row.unwrap();
    let moved = probe.rows[0].0.top() - bare.rows[0].0.top();
    let expected = timeline_header_height(None, Some(tempo.height()), spacing)
        - timeline_header_height(None, None, spacing);
    assert!((moved - expected).abs() < 0.01, "{moved} vs {expected}");
    assert!((probe.rows[0].0.top() - mixer[0].1.top()).abs() < 0.01);
}

#[test]
fn a_double_click_makes_a_one_bar_tempo_clip_at_the_tempo_there_and_closing_it_untouched_discards_it(
) {
    let (mut app, ctx) = app_with_track();
    app.tempo_row.shown = true;
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let at = lane_point(&app, &probe, 9.0);
    click(&mut app, &ctx, at);
    click(&mut app, &ctx, at);
    assert_eq!(app.tempo_row.instances.len(), 1);
    let inst = app.tempo_row.instances[0].clone();
    assert_eq!(inst.start_beat, 8.0);
    let clip = app
        .automation_library
        .iter()
        .find(|c| c.id == inst.clip_id)
        .unwrap();
    assert_eq!((clip.domain, clip.mode), TEMPO_CLIP);
    assert_eq!(clip.length_beats, app.bar_beats());
    assert!(clip
        .points
        .iter()
        .all(|p| (p.value - percent_of_bpm(120.0)).abs() < 1e-3));
    assert!(clip.show_editor, "the editor opens");
    app.close_editor();
    assert!(app.tempo_row.instances.is_empty());
    assert!(app.automation_library.iter().all(|c| c.id != inst.clip_id));
}

#[test]
fn ctrl_drag_copies_an_instance_of_the_same_library_clip() {
    let (mut app, ctx) = app_with_track();
    let clip = tempo_clip(&mut app, TEMPO_CLIP, 50.0);
    place(&mut app, clip, 0.0);
    let probe = layout_at(&mut app, &ctx, 1200.0);
    // Off the flat curve, which a press on would bend instead.
    let off_curve = egui::vec2(0.0, 12.0);
    let from = lane_point(&app, &probe, 2.0) + off_curve;
    let to = lane_point(&app, &probe, 10.0) + off_curve;
    // Ctrl as egui-winit reports it on Linux.
    let ctrl = egui::Modifiers {
        ctrl: true,
        command: true,
        ..egui::Modifiers::NONE
    };
    drag_with(&mut app, &ctx, from, to, ctrl);
    assert_eq!(app.tempo_row.instances.len(), 2);
    assert!(app.tempo_row.instances.iter().all(|i| i.clip_id == clip));
    let mut starts: Vec<f32> = app
        .tempo_row
        .instances
        .iter()
        .map(|i| i.start_beat)
        .collect();
    starts.sort_by(f32::total_cmp);
    assert_eq!(starts[0], 0.0);
    assert!(starts[1] > 4.0);
}

/// Releases a carried Browser clip at `pos` over the pane.
fn drop_at(app: &mut SlimphonicApp, ctx: &egui::Context, pos: egui::Pos2) {
    let button = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(app, ctx, vec![egui::Event::PointerMoved(pos)]);
    frame(app, ctx, vec![button(true)]);
    frame(app, ctx, vec![button(false)]);
}

#[test]
fn a_tempo_clip_dropped_on_the_empty_row_is_placed_and_on_a_track_lane_refused() {
    let (mut app, ctx) = app_with_track();
    let track = app.add_automation_track();
    let clip = tempo_clip(&mut app, TEMPO_CLIP, 50.0);
    app.dragging = Some(DragPayload::AutomationFromLibrary(clip));
    let probe = layout_at(&mut app, &ctx, 1200.0);
    assert!(
        probe.tempo_row.is_some(),
        "an empty shown row is the target"
    );
    let lane = probe.rows[track].1;
    let on_track = egui::pos2(view_of(&app).beat_to_x(lane, 4.0), lane.center().y);
    drop_at(&mut app, &ctx, on_track);
    assert!(app.tracks[track].automation_instances.is_empty());
    assert!(app.status.text().unwrap_or("").contains("tempo row"));
    assert!(app.tempo_row.instances.is_empty());

    app.dragging = Some(DragPayload::AutomationFromLibrary(clip));
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let at = lane_point(&app, &probe, 4.0);
    drop_at(&mut app, &ctx, at);
    assert_eq!(app.tempo_row.instances.len(), 1);
    assert_eq!(app.tempo_row.instances[0].clip_id, clip);
}

#[test]
fn the_start_tempo_is_a_triangle_with_a_dotted_hold_line_at_its_height() {
    let (mut app, ctx) = app_with_track();
    app.tempo_row.shown = true;
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let lane = lane_of(&probe);
    let y = held_value_y(lane, percent_of_bpm(120.0));
    let playhead = theme::palette().playhead;
    let drawn = shapes(&mut app, &ctx);
    let triangle = drawn.iter().find_map(|s| match s {
        egui::Shape::Path(p) if p.points.len() == 3 && p.fill == playhead => Some(p.clone()),
        _ => None,
    });
    let triangle = triangle.expect("the start-tempo triangle");
    let mid = triangle.points.iter().map(|p| p.y).sum::<f32>() / 3.0;
    assert!((mid - y).abs() < 0.01);
    let dotted = drawn.iter().any(|s| match s {
        egui::Shape::LineSegment { points, stroke }
            if stroke.color == playhead && stroke.width == 1.0 =>
        {
            points[0].y == y && points[1].y == y
        }
        _ => false,
    });
    assert!(dotted, "the dotted hold line");
}

#[test]
fn the_played_tempo_is_one_line_in_the_playhead_colour_clamped_at_the_rows_edges() {
    let (mut app, ctx) = app_with_track();
    app.tempo_bpm = 200.0;
    let adj = tempo_clip(&mut app, ADJUSTMENT_CLIP, percent_of_factor(2.0));
    place(&mut app, adj, 0.0);
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let lane = lane_of(&probe);
    let top = held_value_y(lane, 100.0);
    let playhead = theme::palette().playhead;
    let line = shapes(&mut app, &ctx)
        .into_iter()
        .find_map(|s| match s {
            egui::Shape::Path(p)
                if p.points.len() > 10
                    && matches!(p.stroke.color, egui::epaint::ColorMode::Solid(c) if c == playhead) =>
            {
                Some(p)
            }
            _ => None,
        })
        .expect("the played tempo line");
    // 400 bpm inside the adjustment is drawn on the top edge, 200 outside it lower.
    let min_y = line
        .points
        .iter()
        .map(|p| p.y)
        .fold(f32::INFINITY, f32::min);
    assert!((min_y - top).abs() < 0.01, "{min_y} vs {top}");
    assert!(line.points.iter().any(|p| p.y > top + 1.0));
}

use crate::automation::tempo::percent_of_factor;

#[test]
fn dragging_the_start_tempo_triangle_sets_the_tempo_in_one_undo_step_and_asks_to_restretch() {
    let (mut app, ctx) = app_with_track();
    app.tempo_row.shown = true;
    let idx = app.add_track(InstrumentKind::Sample);
    let wav = crate::app_samples::sample_clip_instance_tests::temp_wav("triangle", 44100, 88200);
    app.create_sample_instance(idx, &wav, 0.0);
    std::fs::remove_file(&wav).ok();
    app.tracks[idx].sample_instances[0].stretch = crate::clip_mix::ClipStretch::Off;
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let lane = lane_of(&probe);
    let x = view_of(&app).beat_to_x(lane, 0.0) + 3.0;
    let from = egui::pos2(x, held_value_y(lane, percent_of_bpm(120.0)));
    let to = egui::pos2(x, held_value_y(lane, percent_of_bpm(150.0)));
    let depth = app.undo.undo_stack.len();
    drag_with(&mut app, &ctx, from, to, egui::Modifiers::NONE);
    assert_eq!(app.tempo_bpm, 150.0, "snapped to a whole BPM");
    assert_eq!(app.undo.undo_stack.len(), depth + 1, "one step per drag");
    assert_eq!(app.pending_tempo_restretch, Some((120.0, 150.0)));
    assert!(app.tempo_row.instances.is_empty(), "no clip was made");
    app.undo();
    assert_eq!(app.tempo_bpm, 120.0);
}

// Selecting and editing the row's clips like any lane's.

/// Ctrl held, `key` pressed and released in one frame.
fn ctrl_key(app: &mut SlimphonicApp, ctx: &egui::Context, key: egui::Key) {
    // C, X and V reach the app as clipboard events (`ui::clipboard_events`).
    let events = match key {
        egui::Key::C => vec![egui::Event::Copy],
        egui::Key::X => vec![egui::Event::Cut],
        egui::Key::V => vec![egui::Event::Paste(String::new())],
        _ => [true, false]
            .map(|pressed| egui::Event::Key {
                key,
                physical_key: Some(key),
                pressed,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            })
            .to_vec(),
    };
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 700.0),
        )),
        modifiers: egui::Modifiers::COMMAND,
        events,
        ..Default::default()
    };
    let _ = crate::headless_frame::run_frame(ctx, input, |ui| {
        app.draw_central_panel(ui);
    });
}

/// Off the flat curve, which a press on would bend instead.
const OFF_CURVE: egui::Vec2 = egui::vec2(0.0, 12.0);

fn row_clip_point(app: &SlimphonicApp, probe: &TracksLayoutProbe, beat: f32) -> egui::Pos2 {
    lane_point(app, probe, beat) + OFF_CURVE
}

fn on_row(app: &SlimphonicApp) -> Vec<crate::app_clips::SelectedClipInstance> {
    app.tempo_row
        .instances
        .iter()
        .map(|i| crate::app_clips::SelectedClipInstance::on_tempo_row(i.id))
        .collect()
}

/// A tempo clip on the row at `beat` and, on an Automation track, a knob clip at the same beat.
fn row_and_track_clips(beat: f32) -> (SlimphonicApp, egui::Context, usize) {
    let (mut app, ctx) = app_with_track();
    let track = app.add_automation_track();
    let tempo = tempo_clip(&mut app, TEMPO_CLIP, 50.0);
    place(&mut app, tempo, beat);
    let knob = app.create_automation_clip(4.0);
    app.create_automation_instance(track, knob, beat);
    (app, ctx, track)
}

fn track_clip_point(
    app: &SlimphonicApp,
    probe: &TracksLayoutProbe,
    track: usize,
    beat: f32,
) -> egui::Pos2 {
    let lane = probe.rows[track].1;
    egui::pos2(view_of(app).beat_to_x(lane, beat), lane.center().y)
}

#[test]
fn a_click_selects_a_tempo_clip_and_delete_removes_it() {
    let (mut app, ctx) = app_with_track();
    let clip = tempo_clip(&mut app, TEMPO_CLIP, 50.0);
    place(&mut app, clip, 0.0);
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let at = row_clip_point(&app, &probe, 2.0);
    click(&mut app, &ctx, at);
    assert_eq!(app.clip_selection.len(), 1);
    assert_eq!(app.clip_selection.focus(), on_row(&app).first().copied());
    let outlined = shapes(&mut app, &ctx).iter().any(|s| {
        matches!(s, egui::Shape::Rect(r) if r.stroke.color == theme::palette().selection_stroke)
    });
    assert!(outlined, "the selected stroke is drawn");

    let depth = app.undo.undo_stack.len();
    frame(&mut app, &ctx, key(egui::Key::Delete));
    assert!(app.tempo_row.instances.is_empty());
    assert!(app.clip_selection.is_empty());
    assert_eq!(app.undo.undo_stack.len(), depth + 1, "one undo step");
    app.undo();
    assert_eq!(app.tempo_row.instances.len(), 1);
}

#[test]
fn ctrl_c_ctrl_v_pastes_a_tempo_clip_onto_the_row_and_a_knob_clip_onto_the_track() {
    let (mut app, ctx, track) = row_and_track_clips(4.0);
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let at = row_clip_point(&app, &probe, 6.0);
    click(&mut app, &ctx, at);
    let on_track = track_clip_point(&app, &probe, track, 6.0);
    click_with(
        &mut app,
        &ctx,
        on_track,
        egui::PointerButton::Primary,
        egui::Modifiers::COMMAND,
    );
    assert_eq!(app.clip_selection.len(), 2);
    ctrl_key(&mut app, &ctx, egui::Key::C);
    assert_eq!(app.clip_clipboard.len(), 2);

    app.focus_track(track);
    app.playhead_beats = 16.0;
    let depth = app.undo.undo_stack.len();
    ctrl_key(&mut app, &ctx, egui::Key::V);
    let starts = |list: &[crate::AutomationClipInstance]| {
        let mut v: Vec<f32> = list.iter().map(|i| i.start_beat).collect();
        v.sort_by(f32::total_cmp);
        v
    };
    assert_eq!(starts(&app.tempo_row.instances), vec![4.0, 16.0]);
    assert_eq!(
        starts(&app.tracks[track].automation_instances),
        vec![4.0, 16.0]
    );
    assert_eq!(app.undo.undo_stack.len(), depth + 1, "one undo step");
    assert_eq!(app.clip_selection.len(), 2, "the copies are selected");
    // The tempo clip never lands on a track, whatever row is selected.
    assert!(app.tracks[track].automation_instances.iter().all(|i| app
        .automation_library
        .iter()
        .any(|c| c.id == i.clip_id && c.domain == crate::automation::ClipDomain::Knob)));
}

#[test]
fn ctrl_d_duplicates_a_tempo_clip_on_the_row() {
    let (mut app, ctx) = app_with_track();
    let clip = tempo_clip(&mut app, TEMPO_CLIP, 50.0);
    place(&mut app, clip, 0.0);
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let at = row_clip_point(&app, &probe, 2.0);
    click(&mut app, &ctx, at);
    let depth = app.undo.undo_stack.len();
    ctrl_key(&mut app, &ctx, egui::Key::D);
    assert_eq!(app.tempo_row.instances.len(), 2);
    assert!(app.tempo_row.instances.iter().all(|i| i.clip_id == clip));
    assert_eq!(app.tempo_row.instances[1].start_beat, 4.0);
    assert_eq!(app.undo.undo_stack.len(), depth + 1, "one undo step");
    assert_eq!(app.clip_selection.len(), 1);
    assert_eq!(
        app.clip_selection.focus().map(|s| s.instance_id),
        Some(app.tempo_row.instances[1].id),
        "the copy is selected"
    );
}

/// A box from empty row lane to the middle of the track's lane, taking both clips.
fn box_both(app: &mut SlimphonicApp, ctx: &egui::Context, track: usize) {
    let probe = layout_at(app, ctx, 1200.0);
    let from = lane_point(app, &probe, 1.0);
    let to = track_clip_point(app, &probe, track, 12.0);
    drag_with(app, ctx, from, to, egui::Modifiers::NONE);
}

#[test]
fn a_box_selection_takes_tempo_clips_and_track_clips_together() {
    let (mut app, ctx, track) = row_and_track_clips(4.0);
    box_both(&mut app, &ctx, track);
    let members = app.selection_members();
    assert_eq!(members.len(), 2, "{members:?}");
    assert!(members.iter().any(|m| m.0 == LaneOwner::TempoRow));
    assert!(members.iter().any(|m| m.0 == LaneOwner::Track(track)));
}

#[test]
fn a_set_move_moves_row_and_track_members_in_time() {
    let (mut app, ctx, track) = row_and_track_clips(4.0);
    box_both(&mut app, &ctx, track);
    assert_eq!(app.clip_selection.len(), 2);
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let from = row_clip_point(&app, &probe, 6.0);
    let to = row_clip_point(&app, &probe, 10.0);
    let depth = app.undo.undo_stack.len();
    drag_with(&mut app, &ctx, from, to, egui::Modifiers::NONE);
    let row_start = app.tempo_row.instances[0].start_beat;
    let track_start = app.tracks[track].automation_instances[0].start_beat;
    assert!(row_start > 4.0, "{row_start}");
    assert_eq!(
        row_start, track_start,
        "each member moved by the same travel"
    );
    assert_eq!(app.tempo_row.instances.len(), 1);
    assert_eq!(app.tracks[track].automation_instances.len(), 1);
    assert_eq!(app.undo.undo_stack.len(), depth + 1, "one undo step");
    app.undo();
    assert_eq!(app.tempo_row.instances[0].start_beat, 4.0);
    assert_eq!(app.tracks[track].automation_instances[0].start_beat, 4.0);
}

/// Shift+right-click (the placement's menu where right-click deletes) at `pos`.
fn shift_right_click(app: &mut SlimphonicApp, ctx: &egui::Context, pos: egui::Pos2) {
    click_with(
        app,
        ctx,
        pos,
        egui::PointerButton::Secondary,
        egui::Modifiers::SHIFT,
    );
}

/// Opens the menu on the row's clip at `beat` and clicks its entry `n` of 3.
fn pick_menu_entry(app: &mut SlimphonicApp, ctx: &egui::Context, beat: f32, n: f32) {
    let probe = layout_at(app, ctx, 1200.0);
    let at = row_clip_point(app, &probe, beat);
    shift_right_click(app, ctx, at);
    let menu = app.dialogs.clip_menu.clone().expect("the menu opened");
    assert_eq!(menu.owner, LaneOwner::TempoRow);
    let rect = ctx
        .memory(|m| m.area_rect(egui::Id::new("placed_clip_menu")))
        .expect("the menu was drawn");
    let at = egui::pos2(
        rect.left() + 12.0,
        rect.top() + rect.height() * (n * 2.0 - 1.0) / 6.0,
    );
    click(app, ctx, at);
    frame(app, ctx, Vec::new());
}

#[test]
fn the_clip_menu_on_a_tempo_clip_opens_renames_and_removes() {
    let (mut app, ctx) = app_with_track();
    let clip = tempo_clip(&mut app, TEMPO_CLIP, 50.0);
    place(&mut app, clip, 0.0);
    // Open.
    pick_menu_entry(&mut app, &ctx, 2.0, 1.0);
    assert!(
        app.automation_library
            .iter()
            .find(|c| c.id == clip)
            .unwrap()
            .show_editor,
        "Open shows the clip's editor"
    );
    app.close_editor();
    // Rename.
    pick_menu_entry(&mut app, &ctx, 2.0, 2.0);
    assert!(
        app.renames.clip_rename.is(&ClipRef::Automation(clip)),
        "Rename starts"
    );
    app.renames.clip_rename.finish();
    // Remove.
    let depth = app.undo.undo_stack.len();
    pick_menu_entry(&mut app, &ctx, 2.0, 3.0);
    assert!(app.tempo_row.instances.is_empty());
    assert!(app.dialogs.clip_menu.is_none());
    assert_eq!(app.undo.undo_stack.len(), depth + 1, "one undo step");
}

/// Presses at `from` and moves to `to` with the button still down.
fn hold_drag(app: &mut SlimphonicApp, ctx: &egui::Context, from: egui::Pos2, to: egui::Pos2) {
    let press = egui::Event::PointerButton {
        pos: from,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    };
    frame(app, ctx, vec![egui::Event::PointerMoved(from), press]);
    for step in 1..=10 {
        let pos = from + (to - from) * (step as f32 / 10.0);
        frame(app, ctx, vec![egui::Event::PointerMoved(pos)]);
    }
}

/// The landing shadows drawn inside `lane` this frame.
fn shadows_in(shapes: &[egui::Shape], lane: egui::Rect) -> usize {
    let fill = theme::palette().midi_clip_fill.gamma_multiply(0.55);
    shapes
        .iter()
        .filter(|s| {
            matches!(s, egui::Shape::Rect(r) if r.fill == fill && lane.contains(r.rect.center()))
        })
        .count()
}

#[test]
fn a_set_drag_started_on_a_track_moves_its_row_members_too() {
    let (mut app, ctx, track) = row_and_track_clips(4.0);
    box_both(&mut app, &ctx, track);
    assert_eq!(app.clip_selection.len(), 2);
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let from = track_clip_point(&app, &probe, track, 6.0) + OFF_CURVE;
    let to = row_clip_point(&app, &probe, 10.0);
    let depth = app.undo.undo_stack.len();
    drag_with(&mut app, &ctx, from, to, egui::Modifiers::NONE);
    let row_start = app.tempo_row.instances[0].start_beat;
    let track_start = app.tracks[track].automation_instances[0].start_beat;
    assert!(row_start > 4.0, "{row_start}");
    assert_eq!(
        row_start, track_start,
        "each member moved by the same travel"
    );
    assert_eq!(app.undo.undo_stack.len(), depth + 1, "one undo step");
    app.undo();
    assert_eq!(app.tempo_row.instances[0].start_beat, 4.0);
    assert_eq!(app.tracks[track].automation_instances[0].start_beat, 4.0);
}

#[test]
fn a_set_drag_shows_shadows_on_the_row_and_the_tracks() {
    let (mut app, ctx, track) = row_and_track_clips(4.0);
    box_both(&mut app, &ctx, track);
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let from = track_clip_point(&app, &probe, track, 6.0) + OFF_CURVE;
    let to = row_clip_point(&app, &probe, 10.0);
    hold_drag(&mut app, &ctx, from, to);
    let drawn = shapes(&mut app, &ctx);
    assert_eq!(shadows_in(&drawn, lane_of(&probe)), 1, "on the row");
    assert_eq!(shadows_in(&drawn, probe.rows[track].1), 1, "on the track");
    // The same from the row.
    frame(
        &mut app,
        &ctx,
        vec![egui::Event::PointerButton {
            pos: to,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    frame(&mut app, &ctx, Vec::new());
    app.undo();
    let from = row_clip_point(&app, &probe, 6.0);
    let to = track_clip_point(&app, &probe, track, 10.0) + OFF_CURVE;
    hold_drag(&mut app, &ctx, from, to);
    let drawn = shapes(&mut app, &ctx);
    assert_eq!(shadows_in(&drawn, lane_of(&probe)), 1, "on the row");
    assert_eq!(shadows_in(&drawn, probe.rows[track].1), 1, "on the track");
}

#[test]
fn ctrl_set_drag_from_the_row_copies_every_member() {
    let (mut app, ctx, track) = row_and_track_clips(4.0);
    box_both(&mut app, &ctx, track);
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let from = row_clip_point(&app, &probe, 6.0);
    let to = row_clip_point(&app, &probe, 10.0);
    let ctrl = egui::Modifiers {
        ctrl: true,
        command: true,
        ..egui::Modifiers::NONE
    };
    let depth = app.undo.undo_stack.len();
    drag_with(&mut app, &ctx, from, to, ctrl);
    assert_eq!(app.tempo_row.instances.len(), 2);
    assert_eq!(app.tracks[track].automation_instances.len(), 2);
    let starts = |list: &[crate::AutomationClipInstance]| {
        let mut v: Vec<f32> = list.iter().map(|i| i.start_beat).collect();
        v.sort_by(f32::total_cmp);
        v
    };
    let row = starts(&app.tempo_row.instances);
    let tracked = starts(&app.tracks[track].automation_instances);
    assert_eq!(row[0], 4.0, "the originals stay");
    assert_eq!(tracked[0], 4.0, "the originals stay");
    assert!(row[1] > 4.0);
    assert_eq!(row[1], tracked[1], "the copies moved together");
    assert_eq!(app.undo.undo_stack.len(), depth + 1, "one undo step");
}

#[test]
fn a_lone_track_clip_dropped_on_the_row_is_refused_with_a_status_line() {
    let (mut app, ctx, track) = row_and_track_clips(4.0);
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let from = track_clip_point(&app, &probe, track, 6.0) + OFF_CURVE;
    let to = row_clip_point(&app, &probe, 12.0);
    let depth = app.undo.undo_stack.len();
    drag_with(&mut app, &ctx, from, to, egui::Modifiers::NONE);
    assert_eq!(app.tracks[track].automation_instances[0].start_beat, 4.0);
    assert_eq!(app.tempo_row.instances.len(), 1);
    assert_eq!(app.tempo_row.instances[0].start_beat, 4.0);
    assert_eq!(
        app.status.text(),
        Some(crate::app_tempo_row::REFUSED_ON_THE_ROW)
    );
    assert_eq!(app.undo.undo_stack.len(), depth, "no undo step");
}

#[test]
fn f2_renames_a_selected_tempo_row_clip() {
    for (key, modifiers) in [
        (egui::Key::F2, egui::Modifiers::NONE),
        (egui::Key::R, egui::Modifiers::COMMAND),
    ] {
        let (mut app, ctx) = app_with_track();
        let clip = tempo_clip(&mut app, TEMPO_CLIP, 50.0);
        place(&mut app, clip, 0.0);
        let probe = layout_at(&mut app, &ctx, 1200.0);
        let at = row_clip_point(&app, &probe, 2.0);
        click(&mut app, &ctx, at);
        assert_eq!(app.clip_selection.len(), 1);
        app.browser_active = false;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 700.0),
            )),
            modifiers,
            events: vec![egui::Event::Key {
                key,
                physical_key: Some(key),
                pressed: true,
                repeat: false,
                modifiers,
            }],
            ..Default::default()
        };
        let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
            let ctx = &ui.ctx().clone();
            app.handle_rename_shortcut(ctx);
            app.draw_central_panel(ui);
        });
        assert!(
            app.renames.clip_rename.is(&ClipRef::Automation(clip)),
            "{key:?}"
        );
    }
}

/// A Ctrl set copy started on the row keeps both members selected, whether it copies or a
/// frozen member refuses it (then nothing is copied and no undo step is left).
#[test]
fn a_row_started_ctrl_set_copy_keeps_the_selection_whatever_the_outcome() {
    for frozen in [false, true] {
        let (mut app, ctx, track) = row_and_track_clips(4.0);
        box_both(&mut app, &ctx, track);
        if frozen {
            app.tracks[track].frozen = Some(crate::Frozen {
                ..crate::Frozen::stub()
            });
        }
        let probe = layout_at(&mut app, &ctx, 1200.0);
        let from = row_clip_point(&app, &probe, 6.0);
        let to = row_clip_point(&app, &probe, 10.0);
        let ctrl = egui::Modifiers {
            ctrl: true,
            command: true,
            ..egui::Modifiers::NONE
        };
        let depth = app.undo.undo_stack.len();
        drag_with(&mut app, &ctx, from, to, ctrl);
        assert_eq!(app.clip_selection.len(), 2, "frozen {frozen}");
        let made = if frozen { 1 } else { 2 };
        assert_eq!(app.tempo_row.instances.len(), made);
        assert_eq!(app.tracks[track].automation_instances.len(), made);
        assert_eq!(app.undo.undo_stack.len(), depth + usize::from(!frozen));
    }
}

#[test]
fn a_hidden_row_is_no_drop_target_even_while_a_tempo_clip_is_dragged() {
    let (mut app, ctx) = app_with_track();
    app.tempo_row.shown = false;
    let clip = tempo_clip(&mut app, TEMPO_CLIP, 50.0);
    app.dragging = Some(DragPayload::AutomationFromLibrary(clip));
    assert!(layout_at(&mut app, &ctx, 1200.0).tempo_row.is_none());
    assert!(app.tempo_row.instances.is_empty());
}

/// Right button held at `pos` for several frames, as the eraser re-hit-tests every frame.
fn hold_right_button(app: &mut SlimphonicApp, ctx: &egui::Context, pos: egui::Pos2) {
    let button = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Secondary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(app, ctx, vec![egui::Event::PointerMoved(pos), button(true)]);
    for _ in 0..4 {
        frame(app, ctx, Vec::new());
    }
    frame(app, ctx, vec![button(false)]);
}

#[test]
fn erasing_the_rows_only_clip_with_a_held_right_click_keeps_the_row_and_the_track_below() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        let track = app.add_automation_track();
        let knob = app.create_automation_clip(4.0);
        app.create_automation_instance(track, knob, 0.0);
        let clip = tempo_clip(&mut app, TEMPO_CLIP, 50.0);
        place(&mut app, clip, 0.0);
        app.tempo_row.shown = true;
        let probe = layout_at(&mut app, &ctx, 1200.0);
        let at = lane_point(&app, &probe, 1.0);
        hold_right_button(&mut app, &ctx, at);
        assert!(
            app.tempo_row.instances.is_empty(),
            "the row's clip is erased"
        );
        assert_eq!(
            app.tracks[track].automation_instances.len(),
            1,
            "nothing slides up under the pointer and goes too"
        );
        assert!(layout_at(&mut app, &ctx, 1200.0).tempo_row.is_some());
    });
}

#[test]
fn the_tempo_word_sits_where_an_instrument_tracks_name_does() {
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx.clone(), None, None);
    let idx = app.add_empty_instrument_track();
    // Same word, same width: the left edges say whether the centres agree.
    app.tracks[idx].name = "Tempo".to_string();
    app.tempo_row.shown = true;
    let words: Vec<f32> = painted_texts(&mut app, &ctx, Vec::new())
        .into_iter()
        .filter(|(text, _)| text == "Tempo")
        .map(|(_, pos)| pos.x)
        .collect();
    assert_eq!(words.len(), 2, "{words:?}");
    assert!((words[0] - words[1]).abs() <= 1.0, "{words:?}");
}

#[test]
fn a_tempo_clip_is_the_daw_accent_in_the_row() {
    let (mut app, ctx) = app_with_track();
    let clip = tempo_clip(&mut app, TEMPO_CLIP, 50.0);
    place(&mut app, clip, 0.0);
    let accent = crate::theme::palette().daw_accent;
    let drawn = shapes(&mut app, &ctx);
    assert!(
        drawn.iter().any(|s| matches!(s,
            egui::Shape::Rect(r) if r.stroke.color == accent && r.stroke.width == crate::theme::BORDER_WIDTH)),
        "the clip's border is the accent"
    );
}

// While the tempo comes from outside (Follow MIDI clock) the row is inactive and inert.

fn in_sync_mode(app: &mut SlimphonicApp, mode: crate::midi_sync::SyncMode) {
    app.midi_sync = crate::midi_sync::MidiSync::new(crate::midi_sync::MidiSyncSettings {
        mode,
        ..Default::default()
    });
    app.refresh_tempo_row();
}

/// Whether one frame fills the lane with the inactive pane colour over its content.
fn lane_is_greyed(app: &mut SlimphonicApp, ctx: &egui::Context) -> bool {
    let probe = layout_at(app, ctx, 1200.0);
    let lane = lane_of(&probe);
    let grey = crate::ui::widgets::inactive_look(&ctx.global_style().visuals)
        .pill
        .gamma_multiply(0.6);
    shapes(app, ctx)
        .iter()
        .any(|s| matches!(s, egui::Shape::Rect(r) if r.rect == lane && r.fill == grey))
}

#[test]
fn only_following_a_clock_takes_the_tempo_from_outside() {
    use crate::midi_sync::SyncMode::{FollowClock, Internal, SendClock};
    let (mut app, _ctx) = app_with_track();
    for (mode, outside) in [(Internal, false), (SendClock, false), (FollowClock, true)] {
        in_sync_mode(&mut app, mode);
        assert_eq!(app.tempo_from_outside(), outside, "{mode:?}");
    }
}

#[test]
fn the_row_is_drawn_inactive_while_following_and_normal_in_send_and_internal() {
    use crate::midi_sync::SyncMode::{FollowClock, Internal, SendClock};
    let (mut app, ctx) = app_with_track();
    for (mode, greyed) in [(Internal, false), (SendClock, false), (FollowClock, true)] {
        in_sync_mode(&mut app, mode);
        assert_eq!(lane_is_greyed(&mut app, &ctx), greyed, "{mode:?}");
    }
}

#[test]
fn a_double_click_on_the_lane_while_following_makes_no_clip_and_no_undo_step() {
    use crate::midi_sync::SyncMode::{FollowClock, SendClock};
    let (mut app, ctx) = app_with_track();
    in_sync_mode(&mut app, FollowClock);
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let at = lane_point(&app, &probe, 9.0);
    let mark = app.undo_mark();
    click(&mut app, &ctx, at);
    click(&mut app, &ctx, at);
    assert!(app.tempo_row.instances.is_empty());
    assert!(!app.made_step_since(mark));
    // The same gesture in Send mode makes the clip (a fresh app: a third click would count
    // as a triple).
    let (mut app, ctx) = app_with_track();
    in_sync_mode(&mut app, SendClock);
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let at = lane_point(&app, &probe, 9.0);
    click(&mut app, &ctx, at);
    click(&mut app, &ctx, at);
    assert_eq!(app.tempo_row.instances.len(), 1);
}

#[test]
fn dragging_the_start_tempo_triangle_while_following_changes_nothing() {
    let (mut app, ctx) = app_with_track();
    in_sync_mode(&mut app, crate::midi_sync::SyncMode::FollowClock);
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let lane = lane_of(&probe);
    let x = view_of(&app).beat_to_x(lane, 0.0) + 3.0;
    let from = egui::pos2(x, held_value_y(lane, percent_of_bpm(120.0)));
    let to = egui::pos2(x, held_value_y(lane, percent_of_bpm(150.0)));
    let mark = app.undo_mark();
    drag_with(&mut app, &ctx, from, to, egui::Modifiers::NONE);
    assert_eq!(app.tempo_bpm, 120.0);
    assert!(!app.made_step_since(mark));
}

#[test]
fn the_tempo_name_says_why_the_row_is_off_while_following() {
    let (mut app, ctx) = app_with_track();
    ctx.global_style_mut(|s| s.interaction.tooltip_delay = 0.0);
    let hover_of = |app: &mut SlimphonicApp| {
        let probe = layout_at(app, &ctx, 1200.0);
        let name = super::central_panel_smoke_tests::name_pos(&probe, 0);
        let at = egui::pos2(name.x, probe.tempo_row.unwrap().center().y);
        let mut texts = Vec::new();
        for _ in 0..3 {
            texts = painted_texts(app, &ctx, vec![egui::Event::PointerMoved(at)]);
        }
        texts
            .iter()
            .any(|(t, _)| t == crate::texts::text("tempo_row.external"))
    };
    in_sync_mode(&mut app, crate::midi_sync::SyncMode::Internal);
    assert!(!hover_of(&mut app));
    in_sync_mode(&mut app, crate::midi_sync::SyncMode::FollowClock);
    assert!(hover_of(&mut app));
}
