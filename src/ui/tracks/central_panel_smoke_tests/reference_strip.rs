//! The Reference tracks' pinned strip in the Tracks pane (plan `20261203.ReferenceTrack`, K2a):
//! rows by kind wherever they sit in the track list, the same scroll and zoom as the list, the
//! heights, and what skips a reference.

use super::*;
use crate::track_selection::ClickMods;

/// A WAV removed again when the test ends, passing or not.
struct Wav(std::path::PathBuf);

impl Drop for Wav {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// A song of `[Samples, Reference, Samples]` plus `extra` more references at the end, each
/// Samples and Reference lane holding a clip at beat 1; laid out, nothing selected.
fn song(extra: usize) -> (SlimphonicApp, egui::Context, Wav) {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let wav = Wav(temp_wav(&format!("reference_strip_{n}"), 44100, 44100));
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    let kinds = [
        InstrumentKind::Sample,
        InstrumentKind::Reference,
        InstrumentKind::Sample,
    ]
    .into_iter()
    .chain(std::iter::repeat_n(InstrumentKind::Reference, extra));
    for kind in kinds {
        let idx = app.add_track(kind);
        app.create_sample_instance(idx, &wav.0, 1.0);
    }
    app.selection = crate::Selection::None;
    app.refresh_track_layout();
    (app, crate::fonts::context(), wav)
}

fn ids(app: &SlimphonicApp) -> Vec<u64> {
    app.tracks.iter().map(|t| t.id).collect()
}

/// Presses in the header gutter of `row`, drags 30 px up and lets go: whether the drag was
/// ever a track reorder.
fn gutter_drag_reorders(app: &mut SlimphonicApp, ctx: &egui::Context, row: egui::Rect) -> bool {
    let press = egui::pos2(row.left() + 3.0, row.center().y);
    let release = press - egui::vec2(0.0, 30.0);
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame_at(
        app,
        ctx,
        200.0,
        vec![egui::Event::PointerMoved(press), button(press, true)],
    );
    let mut reordered = false;
    for step in 1..=10 {
        let pos = press + (release - press) * (step as f32 / 10.0);
        frame_at(
            app,
            ctx,
            200.0 + step as f64 * 0.05,
            vec![egui::Event::PointerMoved(pos)],
        );
        reordered |= matches!(app.dragging, Some(DragPayload::TrackReorder { .. }));
    }
    frame_at(app, ctx, 201.0, vec![button(release, false)]);
    app.dragging = None;
    reordered
}

#[test]
fn rows_and_the_strip_follow_each_tracks_kind_wherever_it_sits() {
    let (mut app, ctx, _wav) = song(0);
    let probe = layout_at(&mut app, &ctx, 1200.0);
    assert_eq!(
        probe.rows.len(),
        2,
        "the two Samples rows scroll with the list"
    );
    assert_eq!(
        probe.reference_rows.len(),
        1,
        "the reference sits in the strip"
    );
    let (strip, list) = (probe.reference_rows[0].0, probe.rows[1].0);
    assert!(
        strip.top() > list.bottom(),
        "the strip is below the list's rows"
    );
    assert!(strip.bottom() <= 700.0, "inside the pane");
}

#[test]
fn reference_rows_stay_put_while_tracks_scrolls() {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    for _ in 0..30 {
        app.add_track(InstrumentKind::Bus);
    }
    app.add_track(InstrumentKind::Reference);
    app.selection = crate::Selection::None;
    let ctx = crate::fonts::context();
    let before = layout_at(&mut app, &ctx, 1200.0);
    let over_the_list = egui::pos2(before.split_x + 100.0, before.ruler.bottom() + 40.0);
    let wheel = egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, -300.0),
        modifiers: egui::Modifiers::NONE,
        phase: egui::TouchPhase::Move,
    };
    frame(
        &mut app,
        &ctx,
        vec![egui::Event::PointerMoved(over_the_list), wheel],
    );
    for _ in 0..3 {
        frame(&mut app, &ctx, Vec::new());
    }
    let after = TracksLayoutProbe::last(&ctx);
    assert!(app.tracks_view.tracks_scroll_y > 0.0, "the list scrolled");
    assert!(
        after.add_slot.top() < before.add_slot.top(),
        "its rows moved up"
    );
    assert_eq!(
        after.reference_rows, before.reference_rows,
        "the strip did not"
    );
}

/// 40 instrument tracks (more than a window shows), a Reference, a section and the tempo row.
fn long_list_with_header() -> (SlimphonicApp, egui::Context) {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    for _ in 0..40 {
        app.add_empty_instrument_track();
    }
    app.add_track(InstrumentKind::Reference);
    app.selection = crate::Selection::None;
    app.add_section_over(0.0, 8.0, None);
    app.set_tempo_row_shown(true);
    // A scroll request lands in one frame, not over the animation's time.
    let ctx = crate::fonts::context();
    ctx.all_styles_mut(|s| s.scroll_animation = egui::style::ScrollAnimation::none());
    (app, ctx)
}

#[test]
fn the_ruler_and_sections_row_stay_put_while_the_list_scrolls() {
    let (mut app, ctx) = long_list_with_header();
    let (before, mixer_before) = both_panes(&mut app, &ctx);
    app.tracks_view.scroll_to_track = Some(app.tracks[39].id);
    both_panes(&mut app, &ctx);
    let (after, mixer_after) = both_panes(&mut app, &ctx);
    let offset = app.tracks_view.tracks_scroll_y;
    assert!(offset > 0.0, "the list scrolled");
    assert_eq!(after.ruler, before.ruler);
    assert_eq!(after.sections_row, before.sections_row);
    let moved = |a: egui::Rect, b: egui::Rect| a.top() - b.top();
    assert_eq!(
        moved(before.tempo_row.unwrap(), after.tempo_row.unwrap()),
        offset
    );
    assert_eq!(moved(before.add_slot, after.add_slot), offset);
    // Each drawn track's Mixer strip is level with its row at both positions: row `k` of the
    // list sits `k` pitches under the first, less the scroll offset.
    let first = before.rows[0].0.top();
    let pitch = before.rows[1].0.top() - first;
    for (probe, mixer, offset) in [
        (&before, &mixer_before, 0.0),
        (&after, &mixer_after, offset),
    ] {
        for (row, _) in &probe.rows {
            let k = ((row.top() + offset - first) / pitch).round() as usize;
            let id = app.tracks[k].id;
            let strip = mixer.iter().find(|(m, _)| *m == id).expect("a strip").1;
            assert!((strip.top() - row.top()).abs() < 0.01, "track {k}");
        }
    }
}

#[test]
fn the_list_is_clipped_to_exactly_its_own_area() {
    let (mut app, ctx) = long_list_with_header();
    layout_at(&mut app, &ctx, 1200.0);
    app.tracks_view.scroll_to_track = Some(app.tracks[39].id);
    layout_at(&mut app, &ctx, 1200.0);
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let sections = probe.sections_row.expect("a section shows");
    let strip = probe.reference_rows[0].0;
    assert!(
        probe.on_screen.top() >= sections.bottom(),
        "below the header"
    );
    assert!(probe.on_screen.bottom() <= strip.top(), "above the strip");
    assert!(
        probe.footer.top() >= probe.reference_rows.last().unwrap().0.bottom(),
        "the footer lies under the strip"
    );
    assert!(
        probe.rows[0].0.top() < probe.on_screen.top(),
        "a row is scrolled under the header"
    );
    // A press just inside the sections row's lower edge, where a row's 3 px of clip margin
    // would take it, is the sections row's: its double-click makes a section.
    let lane = egui::Rect::from_x_y_ranges(probe.split_x..=sections.right(), sections.y_range());
    let spot = egui::pos2(view_of(&app).beat_to_x(lane, 13.0), sections.bottom() - 0.5);
    click(&mut app, &ctx, spot);
    click(&mut app, &ctx, spot);
    assert_eq!(
        app.sections.list.len(),
        2,
        "the sections row took the press"
    );
    assert_eq!(app.selection, crate::Selection::None, "no row was selected");
}

#[test]
fn the_strip_grows_with_every_reference() {
    let mut tops = Vec::new();
    for extra in 0..4 {
        let (mut app, ctx, _wav) = song(extra);
        let probe = layout_at(&mut app, &ctx, 1200.0);
        assert_eq!(probe.reference_rows.len(), 1 + extra);
        tops.push(probe.reference_rows[0].0.top());
        // The rows stack in the strip, in track order, each as tall as the layout says.
        for pair in probe.reference_rows.windows(2) {
            assert!(pair[1].0.top() >= pair[0].0.bottom());
        }
    }
    let step = 39.5;
    for pair in tops.windows(2) {
        assert_eq!(
            pair[0] - pair[1],
            step,
            "each reference lifts the strip by a row"
        );
    }
}

#[test]
fn the_add_row_and_drop_zones_sit_under_the_main_segment() {
    let (mut with, ctx_with, _a) = song(2);
    let mut without = SlimphonicApp::new(crate::fonts::context(), None, None);
    for _ in 0..2 {
        without.add_track(InstrumentKind::Sample);
    }
    let ctx = crate::fonts::context();
    let (a, b) = (
        layout_at(&mut with, &ctx_with, 1200.0),
        layout_at(&mut without, &ctx, 1200.0),
    );
    assert_eq!(
        a.add_slot, b.add_slot,
        "the references take no room in the list"
    );
    assert_eq!(a.separator.top(), b.separator.top());
}

#[test]
fn the_strip_shares_the_timelines_scroll_and_zoom() {
    let (mut app, ctx, _wav) = song(0);
    app.tracks_view.tracks_visible_bars = 2.0;
    app.tracks_view.tracks_scroll_beats = 0.5;
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let view = view_of(&app);
    let (main, strip) = (probe.rows[0].1, probe.reference_rows[0].1);
    assert_eq!(main.x_range(), strip.x_range(), "one lane width");
    assert_eq!(probe.split_x, strip.left());
    for beat in [1.0, 2.5] {
        assert_eq!(view.beat_to_x(main, beat), view.beat_to_x(strip, beat));
    }
    // The clip at beat 1 starts left of the lane's edge's neighbour in both: scrolled by 0.5.
    assert!(view.beat_to_x(strip, 1.0) > strip.left());
}

#[test]
fn a_reference_row_expands_like_a_samples_track() {
    let (mut app, ctx, _wav) = song(0);
    let reference = app
        .tracks
        .iter()
        .position(|t| t.kind.is_outside_mix())
        .unwrap();
    let (reference_id, song_id) = (app.tracks[reference].id, app.tracks[0].id);
    app.tracks[reference].height.state = HeightState::Expanded;
    app.tracks[0].height.state = HeightState::Expanded;
    app.refresh_track_layout();
    let standard = app.tracks_view.track_layout_config.standard_height;
    let row = app.tracks_view.track_layout.row(reference).unwrap();
    assert!(row.height > standard, "an Expanded reference is taller");
    assert_eq!(
        row.height,
        app.tracks_view.track_layout.row(0).unwrap().height
    );
    // Standard again, both selected: the reference offers the plus as the song row does.
    app.tracks[reference].height.state = HeightState::Standard;
    app.refresh_track_layout();
    app.click_track(0, ClickMods::Plain);
    app.click_track(reference, ClickMods::Toggle);
    layout_at(&mut app, &ctx, 1200.0);
    let button = |id, step| -> Option<egui::Rect> {
        ctx.data(|d| d.get_temp(egui::Id::new(("height_button_probe", id, step))))
    };
    assert!(button(reference_id, HeightStep::Smaller).is_some());
    assert!(button(reference_id, HeightStep::Larger).is_some());
    assert!(button(song_id, HeightStep::Smaller).is_some());
    // The collapsed height is there for it, as for any row.
    app.tracks[reference].height.state = HeightState::Collapsed;
    app.refresh_track_layout();
    let collapsed = app.tracks_view.track_layout.row(reference).unwrap();
    assert_eq!(
        collapsed.height,
        app.tracks_view.track_layout_config.collapsed_height
    );
}

#[test]
fn row_drag_shift_range_rubber_band_and_grouping_skip_references() {
    let (mut app, ctx, _wav) = song(0);
    let probe = layout_at(&mut app, &ctx, 1200.0);
    // Row drag: a press and drag on a song row's header reorders; on the reference's it does not.
    assert!(gutter_drag_reorders(&mut app, &ctx, probe.rows[1].0));
    assert!(!gutter_drag_reorders(
        &mut app,
        &ctx,
        probe.reference_rows[0].0
    ));
    // Rubber band: dragged from an empty song lane over the clips above it, it selects them;
    // started on the strip's empty lane it starts nothing.
    let view = view_of(&app);
    let (list, strip) = (probe.rows[1].1, probe.reference_rows[0].1);
    let at = |lane: egui::Rect, beat: f32| egui::pos2(view.beat_to_x(lane, beat), lane.center().y);
    let top = probe.rows[0].1;
    drag(&mut app, &ctx, at(list, 6.0), at(top, 0.2), 0.5);
    assert!(
        !app.clip_selection.is_empty(),
        "the band from a song lane selects"
    );
    app.clip_selection.clear();
    drag(&mut app, &ctx, at(strip, 6.0), at(top, 0.2), 0.5);
    assert!(app.clip_selection.is_empty(), "the strip starts no band");
    // Shift range: from the first song row to the second, across the reference between them.
    app.tracks
        .iter_mut()
        .for_each(|t| t.height.state = HeightState::Standard);
    let reference = app
        .tracks
        .iter()
        .position(|t| t.kind.is_outside_mix())
        .unwrap();
    let songs: Vec<usize> = (0..app.tracks.len()).filter(|&i| i != reference).collect();
    let (first, second) = (songs[0], songs[1]);
    app.click_track(first, ClickMods::Plain);
    app.click_track(second, ClickMods::Range);
    let selected = app.selection.track_ids().to_vec();
    assert!(
        !selected.contains(&app.tracks[reference].id),
        "the range runs through song rows"
    );
    assert_eq!(selected.len(), 2);
    // A range from a song row to a reference is just the reference.
    app.click_track(first, ClickMods::Plain);
    app.click_track(reference, ClickMods::Range);
    assert_eq!(app.selection.track_ids(), &[app.tracks[reference].id]);
    // Grouping leaves the reference out of the group.
    let all = ids(&app);
    let group = app.group_tracks(&all).expect("the song rows group");
    let at = |id: u64| app.tracks.iter().find(|t| t.id == id).unwrap();
    assert_eq!(
        at(all[reference]).parent_id,
        None,
        "the reference stays ungrouped"
    );
    assert_eq!(at(all[first]).parent_id, Some(group));
    assert!(
        app.group_tracks(&[all[reference]]).is_none(),
        "a lone reference is no group"
    );
}

#[test]
fn a_clip_is_dragged_between_a_song_track_and_a_reference_as_between_any_two_tracks() {
    let (mut app, ctx, _wav) = song(0);
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let (list, strip) = (probe.rows[0].1, probe.reference_rows[0].1);
    assert_eq!(clip_counts(&app), [1, 1, 1]);
    let (on_list, on_strip) = (on_lane(&app, list, 2.0), on_lane(&app, strip, 2.0));
    let clip = app.tracks[0].sample_instances[0].id;
    let on_track = |i: usize| {
        crate::app_clips::SelectedClipInstance::on_track(app.tracks[i].id, ClipKind::Sample, clip)
    };
    let (before, after) = (on_track(0), on_track(1));
    app.clip_selection.single(before);
    drag(&mut app, &ctx, on_list, on_strip, 0.5);
    assert_eq!(clip_counts(&app), [0, 2, 1], "onto the reference");
    assert!(app.clip_selection.contains(&after), "still selected");
    app.undo();
    assert_eq!(clip_counts(&app), [1, 1, 1], "one undo step");
    drag(&mut app, &ctx, on_strip, on_list, 0.5);
    assert_eq!(clip_counts(&app), [2, 0, 1], "and back to the song");
}

#[test]
fn a_row_cut_off_behind_the_strip_takes_no_drop_there() {
    let (mut app, ctx, _wav) = song(0);
    for _ in 0..30 {
        app.add_track(InstrumentKind::Sample);
    }
    app.selection = crate::Selection::None;
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let strip = probe.reference_rows[0].1;
    let behind = (probe.rows.iter().map(|r| r.1.intersect(strip)))
        .find(|both| both.is_positive())
        .expect("a song row reaches behind the strip");
    let at = |beat| egui::pos2(view_of(&app).beat_to_x(strip, beat), behind.center().y);
    let (from, to) = (at(2.0), at(6.0));
    drag(&mut app, &ctx, from, to, 0.5);
    let clips = &app.tracks[1].sample_instances;
    assert_eq!(clips.len(), 1, "the clip stays on its reference");
    assert_eq!(clips[0].start_beat, 5.0, "and moved along it");
}

#[test]
fn selecting_a_reference_shows_its_effect_chain() {
    let (mut app, ctx, _wav) = song(0);
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let strip = probe.reference_rows[0].0;
    let reference = app
        .tracks
        .iter()
        .position(|t| t.kind.is_outside_mix())
        .unwrap();
    click(
        &mut app,
        &ctx,
        egui::pos2(strip.left() + 3.0, strip.center().y),
    );
    assert_eq!(app.selection.track_ids(), &[app.tracks[reference].id]);
    assert_eq!(
        app.focus_track_idx(),
        Some(reference),
        "the chain pane follows the focus"
    );
}

#[test]
fn tracks_and_mixer_reference_rows_align() {
    let (mut app, ctx, _wav) = song(2);
    // One of them expanded: both strips draw it at the expanded height, level row for row.
    let first = app
        .tracks
        .iter()
        .position(|t| t.kind.is_outside_mix())
        .unwrap();
    app.tracks[first].height.state = HeightState::Expanded;
    app.refresh_track_layout();
    let (probe, mixer) = both_panes(&mut app, &ctx);
    let strip: Vec<egui::Rect> = probe.reference_rows.iter().map(|(row, _)| *row).collect();
    assert!(strip[0].height() > app.tracks_view.track_layout_config.standard_height);
    let pinned: Vec<egui::Rect> = app
        .tracks
        .iter()
        .filter(|t| t.kind.is_outside_mix())
        .map(|t| {
            mixer
                .iter()
                .find(|(id, _)| *id == t.id)
                .expect("a Mixer row")
                .1
        })
        .collect();
    assert_eq!(strip.len(), 3);
    assert_eq!(pinned.len(), 3);
    for (tracks, mixer) in strip.iter().zip(&pinned) {
        assert_eq!(tracks.height(), mixer.height());
        assert_eq!(
            tracks.top(),
            mixer.top(),
            "level with the Tracks pane's row"
        );
    }
    // The Mixer's main rows are still the scrolling list's.
    for t in app.tracks.iter().filter(|t| !t.kind.is_outside_mix()) {
        let row = mixer.iter().find(|(id, _)| *id == t.id).unwrap().1;
        assert!(row.top() < pinned[0].top());
    }
}

#[test]
fn the_strips_upper_line_is_drawn_over_its_lanes_across_the_whole_pane() {
    let (mut app, ctx, _wav) = song(0);
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let (row, lane) = probe.reference_rows[0];
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 700.0),
        )),
        ..Default::default()
    };
    let out = crate::headless_frame::run_frame(&ctx, input, |ui| app.draw_central_panel(ui));
    let at = egui::pos2(lane.center().x, row.top() + 0.1);
    // What is painted last where the lane meets the line is the line, as wide as the row.
    let mut last = None;
    for clipped in &out.shapes {
        crate::ui::panel_probe::walk(&clipped.shape, &mut |shape| match shape {
            egui::Shape::LineSegment { points, stroke }
                if stroke.width > 0.0
                    && points[0].y == points[1].y
                    && (points[0].y - row.top()).abs() < 1.0 =>
            {
                last = Some(points[1].x - points[0].x)
            }
            egui::Shape::Rect(r) if r.fill.a() == 255 && r.rect.contains(at) => last = None,
            _ => {}
        });
    }
    assert_eq!(last, Some(row.width()), "the line, over the lane's fill");
}

/// The point of beat `beat` on lane `lane`'s middle line.
fn on_lane(app: &SlimphonicApp, lane: egui::Rect, beat: f32) -> egui::Pos2 {
    egui::pos2(view_of(app).beat_to_x(lane, beat), lane.center().y)
}

/// The sample clips of each track, by track index.
fn clip_counts(app: &SlimphonicApp) -> Vec<usize> {
    app.tracks
        .iter()
        .map(|t| t.sample_instances.len())
        .collect()
}

/// Cut tool picked, laid out (the overlay must exist a frame before a press).
fn cutting(extra: usize) -> (SlimphonicApp, egui::Context, Wav, TracksLayoutProbe) {
    let (mut app, ctx, wav) = song(extra);
    app.tracks_view.tool = crate::ui::widgets::EditTool::Cut;
    let probe = layout_at(&mut app, &ctx, 1200.0);
    (app, ctx, wav, probe)
}

#[test]
fn the_cut_tool_cuts_a_clip_on_a_reference_lane() {
    let (mut app, ctx, _wav, probe) = cutting(0);
    assert_eq!(clip_counts(&app), [1, 1, 1]);
    let at = on_lane(&app, probe.reference_rows[0].1, 2.0);
    super::super::cut_tool_tests::press_at(&mut app, &ctx, at, egui::PointerButton::Primary);
    assert_eq!(
        clip_counts(&app),
        [1, 2, 1],
        "only the reference's clip is cut"
    );
}

#[test]
fn a_cut_never_reaches_across_the_two_segments() {
    use super::super::cut_tool_tests::press_drag;
    let (mut app, ctx, _wav, probe) = cutting(0);
    let (main, strip) = (probe.rows[0].1, probe.reference_rows[0].1);
    let (from_main, from_strip) = (on_lane(&app, main, 2.0), on_lane(&app, strip, 2.0));
    let left = egui::PointerButton::Primary;
    // Pressed on a song lane, let go over the strip: the song's rows only.
    press_drag(
        &mut app,
        &ctx,
        (from_main, from_strip),
        left,
        egui::Modifiers::NONE,
    );
    assert_eq!(clip_counts(&app)[1], 1, "the reference is untouched");
    assert!(clip_counts(&app)[0] == 2, "the song row is cut");
    // And the other way round: the reference alone.
    let before = clip_counts(&app);
    press_drag(
        &mut app,
        &ctx,
        (from_strip, from_main),
        left,
        egui::Modifiers::NONE,
    );
    assert_eq!(clip_counts(&app)[1], 2, "the reference is cut");
    assert_eq!(
        (clip_counts(&app)[0], clip_counts(&app)[2]),
        (before[0], before[2]),
        "no song row is"
    );
}

/// A pointer at `at`, then the primary button let go there, with an audio file in the air.
fn drop_file_at(app: &mut SlimphonicApp, ctx: &egui::Context, wav: &Wav, at: egui::Pos2) {
    app.dragging = Some(DragPayload::Wav(wav.0.clone()));
    let release = egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    };
    frame_at(app, ctx, 300.0, vec![egui::Event::PointerMoved(at)]);
    frame_at(app, ctx, 300.1, vec![release]);
    frame_at(app, ctx, 300.2, Vec::new());
}

#[test]
fn a_press_in_the_note_strip_under_an_expanded_lane_takes_the_clip_above_it() {
    for (track, reference) in [(0, false), (1, true)] {
        let (mut app, ctx, wav) = song(0);
        app.tracks[track].height.state = HeightState::Expanded;
        app.refresh_track_layout();
        let probe = layout_at(&mut app, &ctx, 1200.0);
        let rows = [&probe.rows, &probe.reference_rows][usize::from(reference)];
        let (row, lane) = rows[0];
        // The strip is there before anything was found in the sample, and as tall after.
        let strip = crate::ui::widgets::NOTE_STRIP_HEIGHT;
        let standard = app.tracks_view.track_layout_config.standard_height;
        assert_eq!(lane, row.with_min_x(lane.left()).with_max_y(lane.bottom()));
        assert_eq!(
            (lane.height(), row.height()),
            (76.0, 2.0 * standard + strip)
        );
        let found = pitch_detect::Area {
            from: 0.0,
            to: 0.5,
            reading: pitch_detect::Reading::Note(57),
            certainty: 1.0,
        };
        app.sample_files.analyses.set(&wav.0, &[found]);
        let before = app.tracks_view.track_layout.clone();
        app.refresh_track_layout();
        assert_eq!(app.tracks_view.track_layout, before);

        let clip = app.tracks[track].sample_instances[0].id;
        let beat = |b| view_of(&app).beat_to_x(lane, b);
        let [on, beside] = [2.0, 6.0].map(|b| egui::pos2(beat(b), row.bottom() - 2.0));
        // Beside it first: a clicked clip is loaded, and the next click on empty lane stamps it.
        for (at, found) in [(beside, None), (on, Some(clip))] {
            click(&mut app, &ctx, at);
            let selected = app.clip_selection.focus().map(|sel| sel.instance_id);
            assert_eq!(selected, found);
        }
        drop_file_at(&mut app, &ctx, &wav, on);
        let clips = app.tracks[track].sample_instances.len();
        assert_eq!(clips, 1, "dropped onto the clip, not beside it");
        app.eraser_stroke = Some((on, on));
        layout_at(&mut app, &ctx, 1200.0);
        assert!(app.tracks[track].sample_instances.is_empty(), "erased");
    }
}

#[test]
fn dragging_an_audio_file_shows_the_drop_line_when_no_reference_exists() {
    let (mut app, ctx, wav) = song(0);
    app.tracks.retain(|t| !t.kind.is_outside_mix());
    app.refresh_track_layout();
    assert!(
        layout_at(&mut app, &ctx, 1200.0).drop_line.is_none(),
        "nothing is dragged"
    );
    app.dragging = Some(DragPayload::Wav(wav.0.clone()));
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let line = probe.drop_line.expect("an audio file is dragged");
    assert!(
        line.bottom() <= probe.footer.top(),
        "above the scrollbar footer"
    );
    app.dragging = Some(DragPayload::MidiFile(wav.0.clone()));
    assert!(
        layout_at(&mut app, &ctx, 1200.0).drop_line.is_none(),
        "not a MIDI file"
    );
    app.dragging = Some(DragPayload::Wav(wav.0.clone()));
    app.add_track(InstrumentKind::Reference);
    app.refresh_track_layout();
    assert!(
        layout_at(&mut app, &ctx, 1200.0).drop_line.is_none(),
        "the strip is there"
    );
}

#[test]
fn dropping_a_file_on_the_drop_line_adds_a_reference_with_that_clip_in_one_undo_step() {
    let (mut app, ctx, wav) = song(0);
    app.tracks.retain(|t| !t.kind.is_outside_mix());
    app.refresh_track_layout();
    app.dragging = Some(DragPayload::Wav(wav.0.clone()));
    let line = layout_at(&mut app, &ctx, 1200.0).drop_line.unwrap();
    let (tracks, steps) = (app.tracks.len(), app.undo.undo_stack.len());
    drop_file_at(&mut app, &ctx, &wav, line.center());
    assert_eq!(app.tracks.len(), tracks + 1);
    let added = app.tracks.last().unwrap();
    assert!(added.kind.is_outside_mix());
    assert_eq!(added.sample_instances.len(), 1);
    assert_eq!(added.sample_instances[0].start_beat, 0.0);
    assert_eq!(app.undo.undo_stack.len(), steps + 1, "one undo step");
    app.undo();
    assert_eq!(app.tracks.len(), tracks, "one undo takes it all away");
}

#[test]
fn dropping_a_file_on_the_add_row_still_makes_a_sample_track() {
    let (mut app, ctx, wav) = song(0);
    app.tracks.retain(|t| !t.kind.is_outside_mix());
    app.refresh_track_layout();
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let tracks = app.tracks.len();
    let at = egui::pos2(probe.split_x + 200.0, probe.add_slot.center().y);
    drop_file_at(&mut app, &ctx, &wav, at);
    assert_eq!(app.tracks.len(), tracks + 1);
    let added = app.tracks.last().unwrap();
    assert_eq!(added.kind, crate::TrackKind::Sample);
    assert_eq!(added.sample_instances.len(), 1);
}

#[test]
fn a_reference_strip_taller_than_the_window_draws_without_panicking() {
    let (mut app, ctx, _wav) = song(5);
    for track in app.tracks.iter_mut().filter(|t| t.kind.is_outside_mix()) {
        track.height.state = HeightState::Expanded;
    }
    app.refresh_track_layout();
    for _ in 0..3 {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 260.0),
            )),
            ..Default::default()
        };
        let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
            app.draw_mixer(ui);
            app.draw_bottom_panel(ui);
            app.draw_central_panel(ui);
        });
    }
}
