//! Test-only: the sections lane and the ways to name the loop area into a section, through real
//! frames and pointer input.

use super::central_panel_smoke_tests::{
    both_panes, click, click_with, clips_on_three_tracks, drag_with, flat_shapes, frame, frame_at,
    key, layout_at, view_of,
};
use super::*;
use crate::app_state::SectionName;
use crate::loop_range::LoopRange;
use crate::sections::Section;
use crate::track_layout::timeline_header_height;
use crate::ui::timeline::section_edges;

/// One empty Instrument track, a bar grid, eight bars on screen, and a section over each of
/// `spans` (in beats; four beats a bar).
fn app_with(spans: &[(f32, f32)]) -> (SlimphonicApp, egui::Context) {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    app.add_empty_instrument_track();
    app.selection = crate::Selection::None;
    app.browser_active = false;
    app.grid_division = 1;
    app.snap_enabled = true;
    app.tracks_view.tracks_visible_bars = 8.0;
    app.tracks_view.tracks_scroll_beats = 0.0;
    for &(start, end) in spans {
        app.add_section_over(start, end, None).expect("room");
    }
    app.sections.selected = None;
    (app, crate::fonts::context())
}

fn lane_of(probe: &TracksLayoutProbe) -> egui::Rect {
    let row = probe.sections_row.expect("the lane shows");
    egui::Rect::from_x_y_ranges(probe.split_x..=row.right(), row.y_range())
}

/// The point on the lane over `beat`, `dx` pixels right of it.
fn at(app: &SlimphonicApp, probe: &TracksLayoutProbe, beat: f32, dx: f32) -> egui::Pos2 {
    let lane = lane_of(probe);
    egui::pos2(view_of(app).beat_to_x(lane, beat) + dx, lane.center().y)
}

fn spans(app: &SlimphonicApp) -> Vec<(f32, f32)> {
    app.sections
        .list
        .iter()
        .map(|s| (s.start(), s.end()))
        .collect()
}

#[test]
fn the_row_takes_height_only_while_a_section_exists_and_the_mixer_follows() {
    for tempo_row in [false, true] {
        let (mut app, ctx) = app_with(&[]);
        app.set_tempo_row_shown(tempo_row);
        let (bare, _) = both_panes(&mut app, &ctx);
        assert!(bare.sections_row.is_none());
        app.add_section_over(0.0, 8.0, None);
        let (probe, mixer) = both_panes(&mut app, &ctx);
        let row = probe.sections_row.expect("one row with one section");
        assert_eq!(Some(row.height()), app.sections_row_height());
        let spacing = app.tracks_view.track_layout_config.track_spacing;
        let expected = timeline_header_height(app.sections_row_height(), None, spacing)
            - timeline_header_height(None, None, spacing);
        let moved = probe.rows[0].0.top() - bare.rows[0].0.top();
        assert!((moved - expected).abs() < 0.01, "{moved} vs {expected}");
        let (track, strip) = (probe.rows[0].0.top(), mixer[0].1.top());
        assert!((track - strip).abs() < 0.01, "tempo row: {tempo_row}");
    }
}

#[test]
fn a_double_click_on_the_empty_lane_makes_a_section_at_its_bar_and_opens_its_name() {
    let (mut app, ctx) = app_with(&[(0.0, 8.0)]);
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let spot = at(&app, &probe, 13.0, 0.0);
    click(&mut app, &ctx, spot);
    click(&mut app, &ctx, spot);
    assert_eq!(spans(&app)[1].0, 12.0, "the bar line before the click");
    let out = frame(&mut app, &ctx, Vec::new());
    assert!(drawn_text(&out).contains(&"New Section".to_string()));
    let anchor = app.renames.section_name_anchor.expect("anchored");
    assert_eq!(anchor.center().x, spot.x, "over the click");
    let id = app.sections.list[1].id;
    assert!(app.renames.section_name.is(&SectionName::Section(id)));
    *app.renames.section_name.buffer_mut() = "Verse".to_string();
    frame(&mut app, &ctx, key(egui::Key::Enter));
    assert_eq!(app.sections.list[1].name, "Verse");
}

#[test]
fn a_drag_moves_or_resizes_a_section_and_stops_at_its_neighbour_in_one_undo_step() {
    // (what, press beat and pixels inside, release beat, the section dragged, where it ends)
    let cases = [
        ("a move", 4.0, 0.0, 8.0, 0, (4.0, 12.0)),
        ("a move into the neighbour", 4.0, 0.0, 24.0, 0, (8.0, 16.0)),
        ("a right edge into it", 8.0, -2.0, 30.0, 0, (0.0, 16.0)),
        ("a left edge into the first", 16.0, 2.0, 0.0, 1, (8.0, 24.0)),
    ];
    for (what, press, dx, release, which, expected) in cases {
        let (mut app, ctx) = app_with(&[(0.0, 8.0), (16.0, 24.0)]);
        let probe = layout_at(&mut app, &ctx, 1200.0);
        let (from, to) = (at(&app, &probe, press, dx), at(&app, &probe, release, 0.0));
        let steps = app.undo.undo_stack.len();
        drag_with(&mut app, &ctx, from, to, egui::Modifiers::NONE);
        assert_eq!(spans(&app)[which], expected, "{what}");
        assert_eq!(app.undo.undo_stack.len(), steps + 1, "{what}");
    }
}

#[test]
fn escape_during_a_drag_leaves_the_section_and_the_undo_history_alone() {
    let (mut app, ctx) = app_with(&[(0.0, 8.0)]);
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let steps = app.undo.undo_stack.len();
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let mut time = 100.0;
    // A drag on the section that Escape cancels, then one from the empty lane beside it: the
    // second must not pick up the first.
    for (beat, cancelled) in [(4.0, true), (20.0, false)] {
        let from = at(&app, &probe, beat, 0.0);
        let mut step = |events| {
            time += 0.1;
            frame_at(&mut app, &ctx, time, events);
        };
        step(vec![egui::Event::PointerMoved(from), button(from, true)]);
        for dx in (1..=10).map(|n| n as f32 * 20.0) {
            step(vec![egui::Event::PointerMoved(from + egui::vec2(dx, 0.0))]);
        }
        if cancelled {
            step(key(egui::Key::Escape));
        }
        let to = from + egui::vec2(300.0, 0.0);
        step(vec![egui::Event::PointerMoved(to)]);
        step(vec![button(to, false)]);
        assert_eq!(spans(&app), [(0.0, 8.0)], "cancelled: {cancelled}");
        assert_eq!(app.undo.undo_stack.len(), steps, "cancelled: {cancelled}");
    }
}

#[test]
fn the_right_button_removes_a_section_or_opens_its_menu_as_the_scheme_says() {
    // (modifiers held, whether the section goes)
    for (mods, removed) in [
        (egui::Modifiers::NONE, true),
        (egui::Modifiers::SHIFT, false),
    ] {
        let (mut app, ctx) = app_with(&[(0.0, 8.0)]);
        let probe = layout_at(&mut app, &ctx, 1200.0);
        let spot = at(&app, &probe, 4.0, 0.0);
        click_with(&mut app, &ctx, spot, egui::PointerButton::Secondary, mods);
        assert_eq!(app.sections.list.is_empty(), removed, "{mods:?}");
        assert_eq!(egui::Popup::is_any_open(&ctx), !removed, "{mods:?}");
    }
}

#[test]
fn a_click_selects_the_section_clears_the_clip_selection_and_sets_the_start_position() {
    let (mut app, ctx, sels) = clips_on_three_tracks(&[(0, 40.0)]);
    app.tracks_view.tracks_visible_bars = 8.0;
    app.add_section_over(16.0, 24.0, None);
    app.sections.selected = None;
    app.click_clip(sels[0], crate::track_selection::ClickMods::Plain);
    assert!(app.clip_selection.focus().is_some());
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let spot = at(&app, &probe, 20.0, 0.0);
    click(&mut app, &ctx, spot);
    assert_eq!(app.sections.selected, Some(app.sections.list[0].id));
    assert!(app.clip_selection.focus().is_none());
    assert_eq!(app.transport_start.start_beat, 16.0);
}

#[test]
fn clicking_a_clip_or_a_track_deselects_the_section() {
    let (mut app, _ctx, sels) = clips_on_three_tracks(&[(0, 40.0)]);
    let plain = crate::track_selection::ClickMods::Plain;
    for track in [false, true] {
        app.add_section_over(0.0, 8.0, None);
        assert!(app.sections.selected.is_some());
        if track {
            app.click_track(1, plain);
        } else {
            app.click_clip(sels[0], plain);
        }
        assert_eq!(app.sections.selected, None, "track: {track}");
        app.sections.list.clear();
    }
}

#[test]
fn delete_removes_the_selected_section_and_no_clip() {
    let (mut app, ctx, _) = clips_on_three_tracks(&[(0, 40.0)]);
    let id = app.add_section_over(0.0, 8.0, None).unwrap();
    app.select_all_clips();
    app.sections.selected = Some(id);
    assert!(app.clip_selection.focus().is_some());
    frame(&mut app, &ctx, key(egui::Key::Delete));
    assert!(app.sections.list.is_empty());
    assert_eq!(app.tracks[0].midi_instances.len(), 1);
}

#[test]
fn escape_and_a_click_on_the_empty_lane_deselect_the_section_so_delete_removes_nothing() {
    for (what, escape) in [("Escape", true), ("a click on the empty lane", false)] {
        let (mut app, ctx) = app_with(&[(0.0, 8.0)]);
        let probe = layout_at(&mut app, &ctx, 1200.0);
        app.select_section(Some(app.sections.list[0].id));
        if escape {
            let input = egui::RawInput {
                events: key(egui::Key::Escape),
                ..Default::default()
            };
            let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
                app.handle_fixed_keys(&ui.ctx().clone());
            });
        } else {
            let spot = at(&app, &probe, 20.0, 0.0);
            click(&mut app, &ctx, spot);
        }
        assert_eq!(app.sections.selected, None, "{what}");
        frame(&mut app, &ctx, key(egui::Key::Delete));
        assert_eq!(app.sections.list.len(), 1, "{what}");
    }
}

#[derive(Debug, Clone, Copy)]
enum Way {
    PlusButton,
    RenameGesture,
    F2,
}

/// Opens the loop area's name field by `way`, over a loop area `range`.
fn open_loop_name(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    way: Way,
    range: (f32, f32),
) -> egui::FullOutput {
    app.song_loop.range = LoopRange::new(range.0, range.1);
    let probe = layout_at(app, ctx, 1200.0);
    let (ruler, view) = (probe.ruler, view_of(app));
    let x = |beat| view.beat_to_x(ruler, beat);
    match way {
        Way::PlusButton => click(app, ctx, egui::pos2(x(range.1) - 16.0, ruler.center().y)),
        Way::RenameGesture => click_with(
            app,
            ctx,
            egui::pos2(x(range.0) + 40.0, ruler.center().y),
            egui::PointerButton::Primary,
            egui::Modifiers::SHIFT,
        ),
        Way::F2 => {
            assert!(app.rename_selection());
            frame(app, ctx, Vec::new());
        }
    }
    frame(app, ctx, Vec::new())
}

/// The text the frame drew, the popup's title among it.
fn drawn_text(out: &egui::FullOutput) -> Vec<String> {
    flat_shapes(&out.shapes)
        .iter()
        .filter_map(|shape| match shape {
            egui::Shape::Text(t) => Some(t.galley.text().to_string()),
            _ => None,
        })
        .collect()
}

#[test]
fn each_way_to_name_the_loop_area_opens_one_field_and_enter_makes_the_section() {
    for way in [Way::PlusButton, Way::RenameGesture, Way::F2] {
        let (mut app, ctx) = app_with(&[]);
        let out = open_loop_name(&mut app, &ctx, way, (4.0, 20.0));
        assert!(
            drawn_text(&out).contains(&"New Section".to_string()),
            "{way:?}"
        );
        assert!(
            app.renames.section_name.is(&SectionName::LoopArea),
            "{way:?}"
        );
        let anchor = app.renames.section_name_anchor.expect("anchored");
        let view = view_of(&app);
        let ruler = layout_at(&mut app, &ctx, 1200.0).ruler;
        let over = view.beat_to_x(ruler, 4.0)..=view.beat_to_x(ruler, 20.0);
        assert!(over.contains(&anchor.center().x), "{way:?}: {anchor:?}");
        assert_eq!(app.renames.section_name.buffer(), "Section 1", "{way:?}");
        *app.renames.section_name.buffer_mut() = "Chorus".to_string();
        frame(&mut app, &ctx, key(egui::Key::Enter));
        assert_eq!(spans(&app), [(4.0, 20.0)], "{way:?}");
        assert_eq!(app.sections.list[0].name, "Chorus", "{way:?}");
        assert!(app.renames.section_name.target().is_none(), "{way:?}");
        assert_eq!(app.song_loop.range, LoopRange::new(4.0, 20.0), "{way:?}");
    }
}

#[test]
fn a_named_loop_area_is_trimmed_to_the_free_part_and_says_so_when_none_is_free() {
    // (the loop area, the sections that exist, the spans after Enter)
    let cases = [
        ((0.0, 20.0), (8.0, 16.0), vec![(0.0, 8.0), (8.0, 16.0)]),
        ((10.0, 14.0), (8.0, 16.0), vec![(8.0, 16.0)]),
    ];
    for (range, existing, expected) in cases {
        let (mut app, ctx) = app_with(&[existing]);
        open_loop_name(&mut app, &ctx, Way::F2, range);
        frame(&mut app, &ctx, key(egui::Key::Enter));
        assert_eq!(spans(&app), expected, "{range:?}");
        let said = app.status.text() == Some("No room: the loop area is inside a section");
        assert_eq!(said, expected.len() == 1, "{range:?}");
    }
}

#[test]
fn the_rename_gesture_or_f2_on_a_section_opens_its_name_and_enter_renames_it_in_one_undo_step() {
    for f2 in [false, true] {
        let (mut app, ctx) = app_with(&[(0.0, 8.0)]);
        let probe = layout_at(&mut app, &ctx, 1200.0);
        let id = app.sections.list[0].id;
        let steps = app.undo.undo_stack.len();
        if f2 {
            app.select_section(Some(id));
            frame(&mut app, &ctx, Vec::new());
            assert!(app.rename_selection());
            frame(&mut app, &ctx, Vec::new());
        } else {
            let spot = at(&app, &probe, 4.0, 0.0);
            let shift = egui::Modifiers::SHIFT;
            click_with(&mut app, &ctx, spot, egui::PointerButton::Primary, shift);
        }
        let out = frame(&mut app, &ctx, Vec::new());
        assert!(
            drawn_text(&out).contains(&"Rename Section".to_string()),
            "f2: {f2}"
        );
        assert!(
            app.renames.section_name.is(&SectionName::Section(id)),
            "f2: {f2}"
        );
        let anchor = app.renames.section_name_anchor.expect("anchored");
        let bar = view_of(&app).beat_to_x(lane_of(&probe), 8.0);
        assert!(anchor.center().x < bar, "f2: {f2}: {anchor:?}");
        *app.renames.section_name.buffer_mut() = "Bridge".to_string();
        frame(&mut app, &ctx, key(egui::Key::Enter));
        assert_eq!(app.sections.list[0].name, "Bridge", "f2: {f2}");
        assert_eq!(app.undo.undo_stack.len(), steps + 1, "f2: {f2}");
    }
}

#[test]
fn f2_renames_the_selected_clip_not_the_loop_area() {
    let (mut app, _ctx, sels) = clips_on_three_tracks(&[(0, 0.0)]);
    app.song_loop.range = LoopRange::new(4.0, 20.0);
    app.browser_active = false;
    app.click_clip(sels[0], crate::track_selection::ClickMods::Plain);
    assert!(app.rename_selection());
    assert!(app.renames.clip_rename.target().is_some());
    assert!(app.renames.section_name.target().is_none());
}

#[test]
fn the_washes_are_the_loop_tint_then_each_section_in_view_and_none_beyond_it() {
    let rect = egui::Rect::from_x_y_ranges(0.0..=320.0, 0.0..=20.0);
    let view = TimelineView::new(8.0, 0.0, 4.0);
    let sections = [
        Section::new(1, 0.0, 8.0, "A".into()),
        Section::new(2, 8.0, 8.0, "B".into()),
        Section::new(3, 40.0, 8.0, "Far".into()),
    ];
    let spans = sections_lane::visible_spans(&sections, view);
    assert_eq!(
        spans.len(),
        2,
        "the section past the 32 visible beats is culled"
    );
    let overlays = Overlays {
        loop_range: Some((4.0, 12.0)),
        sections: &spans,
    };
    // Ten pixels a beat.
    let band = |x0, x1| egui::Rect::from_x_y_ranges(x0..=x1, rect.y_range());
    assert_eq!(
        overlay_tints(rect, view, overlays),
        vec![
            (band(40.0, 120.0), theme::loop_range_colors().tint),
            (band(0.0, 80.0), theme::section_tint(spans[0].color)),
            (band(80.0, 160.0), theme::section_tint(spans[1].color)),
        ]
    );
}

#[test]
fn touching_sections_share_the_line_at_their_meeting_beat() {
    let color = egui::Color32::RED;
    let span = |start, end| SectionSpan { start, end, color };
    let beats =
        |spans: &[SectionSpan]| -> Vec<f32> { section_edges(spans).iter().map(|e| e.0).collect() };
    assert_eq!(beats(&[span(0.0, 8.0), span(8.0, 16.0)]), [0.0, 8.0, 16.0]);
    assert_eq!(
        beats(&[span(0.0, 8.0), span(12.0, 16.0)]),
        [0.0, 8.0, 12.0, 16.0]
    );
}

#[test]
fn a_track_lane_and_the_ruler_draw_a_line_at_a_sections_edge_in_its_colour() {
    let (mut app, ctx) = app_with(&[(0.0, 8.0)]);
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let color = sections_lane::visible_spans(&app.sections.list, view_of(&app))[0].color;
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 700.0));
    let input = egui::RawInput {
        screen_rect: Some(screen),
        ..Default::default()
    };
    let out = crate::headless_frame::run_frame(&ctx, input, |ui| app.draw_central_panel(ui));
    let lane = probe.rows[0].1;
    let x = view_of(&app).beat_to_x(lane, 8.0);
    let lines_at_x = |y: f32| {
        flat_shapes(&out.shapes)
            .iter()
            .filter(|s| match s {
                egui::Shape::LineSegment { points, stroke } => {
                    stroke.color == color
                        && (points[0].x - x).abs() < 0.01
                        && points[0].y <= y
                        && points[1].y >= y
                }
                _ => false,
            })
            .count()
    };
    assert!(lines_at_x(lane.center().y) >= 1, "over the track lane");
    assert!(lines_at_x(probe.ruler.center().y) >= 1, "in the ruler");
}
