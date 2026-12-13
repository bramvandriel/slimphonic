//! A Samples lane holding a stack of takes shows take rows under it, opened and closed by the
//! track's fold triangle (plan `20261207.Comping`, K4b).

use super::clip_selection_and_rename::shapes_of;
use super::freeze_links_and_expanded_rows::fold_control;
use super::*;
use crate::app_samples::sample_clip_instance_tests::write_test_wav;
use crate::ui::tracks::cut_tool_tests::{press_at, press_drag, LEFT};
use crate::ui::tracks::header::fold_control_shown;

/// A Samples track with two overlapping clips of different files, laid out until the lane has
/// found its two take rows (one frame finds them, the next lays them out).
fn two_takes() -> (SlimphonicApp, egui::Context, test_tmp::TestDir) {
    let dir = test_tmp::TestDir::new("take_rows");
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    let idx = app.add_track(InstrumentKind::Sample);
    for (name, beat) in [("a.wav", 1.0), ("b.wav", 1.25)] {
        write_test_wav(&dir.join(name), 44100, 44100);
        app.create_sample_instance(idx, &dir.join(name), beat);
    }
    app.selection = crate::Selection::None;
    let ctx = crate::fonts::context();
    layout_at(&mut app, &ctx, 1200.0);
    app.refresh_track_layout();
    (app, ctx, dir)
}

#[test]
fn take_rows_open_under_the_lane_and_the_fold_triangle_closes_them() {
    let (mut app, ctx, _dir) = two_takes();
    let id = app.tracks[0].id;
    let standard = app.tracks_view.track_layout_config.standard_height;
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let (row, lane) = probe.rows[0];
    assert_eq!((lane.height(), row.height()), (standard, 3.0 * standard));
    let (_, members, folded) = fold_control(&ctx, id).unwrap();
    assert!(fold_control_shown(members) && !folded);
    // The clip boxes of take row `k` (1 and 2 under the lane): rects inside its band.
    let boxes = |app: &mut SlimphonicApp, k: f32| -> Vec<egui::Rect> {
        let top = lane.top() + k * standard;
        shapes_of(app, &ctx)
            .iter()
            .filter_map(|s| match s {
                egui::Shape::Rect(r)
                    if r.rect.top() >= top
                        && r.rect.bottom() <= top + standard
                        && r.rect.height() < standard
                        && r.rect.left() > lane.left() + 20.0 =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .collect()
    };
    let open = [boxes(&mut app, 1.0), boxes(&mut app, 2.0)];
    assert!(
        open.iter().all(|row| !row.is_empty()),
        "a clip box per take row"
    );

    assert!(app.toggle_fold(id));
    let probe = layout_at(&mut app, &ctx, 1200.0);
    assert_eq!(probe.rows[0].0.height(), standard, "folded: the lane alone");
    let (first, second) = (boxes(&mut app, 1.0), boxes(&mut app, 2.0));
    assert!(
        first
            .iter()
            .chain(&second)
            .all(|r| !open[0].contains(r) && !open[1].contains(r)),
        "folded: no take row clip box"
    );
}

#[test]
fn the_take_band_takes_no_track_drag_cut_or_box_and_a_click_on_it_selects() {
    let (mut app, ctx, _dir) = two_takes();
    let probe = TracksLayoutProbe::last(&ctx);
    let lane = probe.rows[0].1;
    let x = lane_point(&view_of(&app), &probe, 0, 2.0).x;
    let band = egui::pos2(x, lane.bottom() + lane.height() / 2.0);
    let clips = app.tracks[0].sample_instances.len();

    // The lane overlay never reaches the band: a drag across it cuts nothing.
    app.tracks_view.tool = crate::ui::widgets::EditTool::Cut;
    layout_at(&mut app, &ctx, 1200.0); // the overlay must exist before the press
    let drag = (band, band - egui::vec2(0.0, 30.0));
    press_drag(&mut app, &ctx, drag, LEFT, egui::Modifiers::NONE);
    assert_eq!(
        app.tracks[0].sample_instances.len(),
        clips,
        "no cut by drag"
    );
    app.tracks_view.tool = crate::ui::widgets::EditTool::Edit;

    let (press, drag_to) = (band, band - egui::vec2(0.0, 30.0));
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame_at(
        &mut app,
        &ctx,
        300.0,
        vec![egui::Event::PointerMoved(press), button(press, true)],
    );
    frame_at(
        &mut app,
        &ctx,
        300.1,
        vec![egui::Event::PointerMoved(drag_to)],
    );
    assert!(
        !matches!(app.dragging, Some(DragPayload::TrackReorder { .. })),
        "no track reorder from the band"
    );
    frame_at(&mut app, &ctx, 300.2, vec![button(drag_to, false)]);

    app.selection = crate::Selection::None;
    click(&mut app, &ctx, band);
    assert_eq!(
        app.selection.track_ids(),
        &[app.tracks[0].id],
        "a click selects the track"
    );
}

#[test]
fn a_take_row_selects_trims_and_shapes_its_own_clip_and_refuses_the_rest() {
    for k in 0..2 {
        let (mut app, ctx, _dir) = two_takes();
        let standard = app.tracks_view.track_layout_config.standard_height;
        let clip = app.tracks[0].sample_instances[k].clone();
        let start = |app: &SlimphonicApp| app.tracks[0].sample_instances[k].start_beat;
        let (view, lane) = (view_of(&app), layout_at(&mut app, &ctx, 1200.0).rows[0].1);
        // A point in take row `k` at `beat`, `dy` below the row's top.
        let at = |beat: f32, dy: f32| {
            egui::pos2(
                view.beat_to_x(lane, beat),
                lane.bottom() + k as f32 * standard + dy,
            )
        };

        // A click selects this row's clip, where the lane's top clip at that beat is the other.
        click(&mut app, &ctx, at(2.0, standard / 2.0));
        assert_eq!(app.selected_clip_instance().unwrap().1.instance_id, clip.id);

        // A body drag moves nothing; a drag from empty row space starts no selection box.
        drag(
            &mut app,
            &ctx,
            at(2.0, standard / 2.0),
            at(2.0, standard / 2.0) + egui::vec2(60.0, -standard),
            0.5,
        );
        assert_eq!(start(&app), clip.start_beat, "row {k}: not moved");
        app.clip_selection = Default::default();
        drag(
            &mut app,
            &ctx,
            at(0.2, standard / 2.0),
            at(6.0, -standard),
            0.5,
        );
        assert!(app.clip_selection.is_empty(), "row {k}: no box");

        // An edge drag trims it, in one undo step.
        let steps = app.undo.undo_stack.len();
        let edge = at(clip.start_beat, standard / 2.0) + egui::vec2(2.0, 0.0);
        drag(&mut app, &ctx, edge, edge + egui::vec2(40.0, 0.0), 0.5);
        assert!(start(&app) > clip.start_beat, "row {k}: trimmed");
        assert_eq!(app.undo.undo_stack.len(), steps + 1, "row {k}: one step");

        // The gain semicircle of the selected clip.
        click(&mut app, &ctx, at(clip.start_beat + 1.0, standard / 2.0));
        let (x0, x1) = (at(start(&app), 0.0).x, at(clip.start_beat + 2.0, 0.0).x);
        let grip = egui::pos2((x0 + x1) / 2.0, at(0.0, standard - 4.0).y);
        drag(&mut app, &ctx, grip, grip - egui::vec2(0.0, 16.0), 0.5);
        assert!(
            app.tracks[0].sample_instances[k].gain_db > 1.0,
            "row {k}: gain"
        );
    }
}

#[test]
fn a_trim_that_dissolves_the_stack_ends_with_the_drag_and_the_rows_follow_after() {
    let (mut app, ctx, _dir) = two_takes();
    let standard = app.tracks_view.track_layout_config.standard_height;
    // Moved to 1.75 the second clip overlaps the first by 1.25 of its 2 beats; the first,
    // trimmed to one beat, overlaps it by a quarter.
    app.tracks[0].sample_instances[1].start_beat = 1.75;
    layout_at(&mut app, &ctx, 1200.0);
    app.refresh_track_layout();
    let (view, lane) = (view_of(&app), layout_at(&mut app, &ctx, 1200.0).rows[0].1);
    let at = |beat: f32| egui::pos2(view.beat_to_x(lane, beat), lane.bottom() + standard * 0.5);
    let length = |app: &SlimphonicApp| {
        app.tracks[0].sample_instances[0].length_beats(&app.sample_library, &app.played_map())
    };
    let end = 1.0 + length(&app);
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    // The first clip's right edge pulled to beat 2: the stack, and with it the take rows,
    // dissolve before the drag ends.
    let start = at(end) - egui::vec2(2.0, 0.0);
    frame_at(
        &mut app,
        &ctx,
        200.0,
        vec![egui::Event::PointerMoved(start), button(start, true)],
    );
    for step in 1..=10 {
        let pos = start + (at(2.0) - start) * (step as f32 / 10.0);
        frame_at(
            &mut app,
            &ctx,
            200.0 + step as f64 * 0.05,
            vec![egui::Event::PointerMoved(pos)],
        );
    }
    assert_eq!(
        app.tracks[0].view.take_rows, 2,
        "the rows stay while the drag runs"
    );
    frame_at(&mut app, &ctx, 201.0, vec![button(at(2.0), false)]);
    frame_at(&mut app, &ctx, 201.1, Vec::new());
    assert!(
        (length(&app) - 1.0).abs() < 0.05,
        "the trim followed to the release: {}",
        length(&app)
    );
    assert_eq!(
        app.tracks[0].view.take_rows, 0,
        "the rows go after the release"
    );
}

#[test]
fn the_menu_on_a_take_row_clip_offers_bring_to_front_and_remove_only() {
    let (mut app, ctx, _dir) = two_takes();
    let standard = app.tracks_view.track_layout_config.standard_height;
    let (view, lane) = (view_of(&app), layout_at(&mut app, &ctx, 1200.0).rows[0].1);
    let on_row = egui::pos2(view.beat_to_x(lane, 2.0), lane.bottom() + standard / 2.0);
    super::lane_clicks_and_fades::right_click_with(&mut app, &ctx, on_row, egui::Modifiers::SHIFT);
    let texts: Vec<String> = shapes_of(&mut app, &ctx)
        .iter()
        .filter_map(|s| match s {
            egui::Shape::Text(t) => Some(t.galley.text().to_string()),
            _ => None,
        })
        .filter(|t| {
            ["Open", "Bring to front", "Remove"].contains(&t.as_str()) || t.starts_with("Rename")
        })
        .collect();
    assert_eq!(texts, ["Bring to front", "Remove"]);
}

#[test]
fn a_folded_track_with_clips_stays_folded_before_its_lane_has_found_its_take_rows() {
    let (mut app, _ctx, _dir) = two_takes();
    app.tracks[0].view.take_rows = 0;
    app.tracks[0].folded = true;
    app.sync_fold_heights();
    assert!(app.tracks[0].folded);
}

#[test]
fn a_folded_track_unfolds_when_its_last_take_row_goes() {
    let (mut app, ctx, _dir) = two_takes();
    let standard = app.tracks_view.track_layout_config.standard_height;
    let (id, clip) = (app.tracks[0].id, app.tracks[0].sample_instances[1].id);
    assert!(app.toggle_fold(id));
    app.remove_clip_instance(
        &crate::lane_owner::LaneOwner::Track(0),
        crate::ClipKind::Sample,
        clip,
    );
    for time in [300.0, 300.1] {
        frame_at(&mut app, &ctx, time, Vec::new());
    }
    assert!(!app.tracks[0].folded);
    assert_eq!(
        layout_at(&mut app, &ctx, 1200.0).rows[0].0.height(),
        standard
    );
}

/// The middle of `two_takes`' take row `k` at `beat`.
fn row_point(app: &mut SlimphonicApp, ctx: &egui::Context, k: usize, beat: f32) -> egui::Pos2 {
    let standard = app.tracks_view.track_layout_config.standard_height;
    let (view, lane) = (view_of(app), layout_at(app, ctx, 1200.0).rows[0].1);
    egui::pos2(
        view.beat_to_x(lane, beat),
        lane.bottom() + k as f32 * standard + standard / 2.0,
    )
}

/// How many clips each take row of the first track holds.
fn row_sizes(app: &SlimphonicApp) -> Vec<usize> {
    let rows = crate::app_clips::cut_tests::take_rows_of(app, 0);
    rows.iter().map(Vec::len).collect()
}

#[test]
fn the_cut_tool_splits_the_clicked_rows_clip_only_and_its_pieces_stay_on_the_row() {
    use crate::ui::tracks::cut_tool_tests::RIGHT;
    let none = egui::Modifiers::NONE;
    for (button, kept) in [(LEFT, 2), (RIGHT, 1)] {
        let (mut app, ctx, _dir) = two_takes();
        app.add_track(InstrumentKind::Sample);
        app.tracks_view.tool = crate::ui::widgets::EditTool::Cut;
        let other = app.tracks[0].sample_instances[1].clone();
        // Empty space on the row, and a drag across the row, cut nothing.
        let empty = row_point(&mut app, &ctx, 0, 6.0);
        press_at(&mut app, &ctx, empty, button);
        let (from, to) = (
            row_point(&mut app, &ctx, 0, 1.5),
            row_point(&mut app, &ctx, 0, 2.5),
        );
        press_drag(&mut app, &ctx, (from, to), button, none);
        assert_eq!(row_sizes(&app), [1, 1]);

        let at = row_point(&mut app, &ctx, 0, 2.0);
        press_at(&mut app, &ctx, at, button);
        let list = &app.tracks[0].sample_instances;
        assert_eq!(
            list.iter()
                .filter(|c| c.sample_id == other.sample_id)
                .count(),
            1
        );
        assert_eq!(
            list.iter()
                .find(|c| c.id == other.id)
                .unwrap()
                .placement
                .start_beat,
            1.25
        );
        assert_eq!(row_sizes(&app), [kept, 1], "both pieces stay on row 0");
        app.undo();
        assert_eq!(row_sizes(&app), [1, 1], "one undo step");
    }
}

#[test]
fn a_take_row_is_named_by_its_postfix_or_its_clip_at_or_nearest_the_playhead() {
    use crate::ui::tracks::take_row_header::take_row_name;
    let (a, b) = ("Vox take 261207 02a", "Vox take 261207 02b");
    type Clips<'a> = &'a [(&'a str, f64, f64)];
    let cases: [(Clips, f64, &str); 8] = [
        (
            &[("Vox take 261207 a€", 0.0, 4.0)],
            0.0,
            "Vox take 261207 a€",
        ),
        (&[("Vox take 261207 02", 0.0, 4.0)], 0.0, "02"),
        (&[("Bass line", 0.0, 4.0)], 0.0, "Bass line"),
        (&[("Vox take 2612 02b", 0.0, 4.0)], 0.0, "Vox take 2612 02b"),
        (
            &[("Vox take 261207 02B", 0.0, 4.0)],
            0.0,
            "Vox take 261207 02B",
        ),
        (&[(a, 0.0, 4.0), (a, 8.0, 12.0)], 6.0, "02a"),
        (&[(a, 0.0, 4.0), (b, 8.0, 12.0)], 3.0, "02a"),
        (&[(a, 0.0, 4.0), (b, 8.0, 12.0)], 6.5, "02b"),
    ];
    for (clips, playhead, expected) in cases {
        assert_eq!(
            take_row_name(clips, playhead),
            expected,
            "{clips:?} at {playhead}"
        );
    }
}

#[test]
fn each_take_row_names_its_clip_and_its_speaker_hears_that_take_on_top() {
    let (mut app, ctx, _dir) = two_takes();
    let lane = layout_at(&mut app, &ctx, 1200.0).rows[0].1;
    let clips = app.tracks[0].sample_instances.clone();
    let name = |k: usize| {
        let lib = app
            .sample_library
            .iter()
            .find(|c| c.id == clips[k].sample_id);
        lib.unwrap().name.clone()
    };
    let names = [name(0), name(1)];
    // The pill's text left of the lanes (the clip boxes name themselves inside them), and the
    // speaker's face: the mute-sized rect on the same line, right of it.
    let pill_and_speaker = |app: &mut SlimphonicApp, k: usize| -> (egui::Pos2, egui::Pos2) {
        let shapes = shapes_of(app, &ctx);
        let pill = shapes
            .iter()
            .find_map(|s| match s {
                egui::Shape::Text(t) if t.galley.text() == names[k] && t.pos.x < lane.left() => {
                    Some(t.galley.rect.translate(t.pos.to_vec2()).center())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("a name pill for take row {k}"));
        let face = egui::vec2(crate::MUTE_COL_WIDTH, crate::KNOB_SIZE);
        let speaker = shapes.iter().find_map(|s| match s {
            egui::Shape::Rect(r)
                if (r.rect.size() - face).abs().max_elem() < 1.0
                    && (r.rect.center().y - pill.y).abs() < 1.0
                    && r.rect.left() > pill.x =>
            {
                Some(r.rect.center())
            }
            _ => None,
        });
        (
            pill,
            speaker.unwrap_or_else(|| panic!("a speaker for take row {k}")),
        )
    };
    let pill = |app: &mut SlimphonicApp, k: usize| pill_and_speaker(app, k).0;
    let track_id = app.tracks[0].id;
    let heard = |ids: &[u64]| {
        Some(crate::app_state::HeardTake {
            track_id,
            instance_ids: ids.to_vec(),
        })
    };
    let mark = app.undo_mark();
    let mut on = Vec::new();
    for (k, pressed) in [(1, true), (0, true), (0, false)] {
        let at = pill_and_speaker(&mut app, k).1;
        click(&mut app, &ctx, at);
        on.push(app.tracks_view.heard_take.clone());
        assert_eq!(on.last().unwrap().is_some(), pressed);
    }
    assert_eq!(on[..2], [heard(&[clips[1].id]), heard(&[clips[0].id])]);
    assert!(!app.made_step_since(mark), "no undo step");
    app.selection = crate::Selection::None;
    let at = pill(&mut app, 0);
    click(&mut app, &ctx, at);
    assert_eq!(app.selection.track_ids(), &[app.tracks[0].id]);
}

#[test]
fn the_heard_take_survives_a_clip_drag_on_the_lane_and_a_fold_clears_it() {
    let (mut app, ctx, _dir) = two_takes();
    let heard = crate::app_state::HeardTake {
        track_id: app.tracks[0].id,
        instance_ids: vec![app.tracks[0].sample_instances[0].id],
    };
    app.tracks_view.heard_take = Some(heard.clone());
    // A clip dragged off the lane is hidden from it and from the take rows.
    app.dragging = Some(DragPayload::Instance {
        kind: crate::ClipKind::Sample,
        source: crate::lane_owner::LaneOwner::Track(0),
        instance_id: heard.instance_ids[0],
        grab_offset_beats: 0.0,
    });
    layout_at(&mut app, &ctx, 1200.0);
    layout_at(&mut app, &ctx, 1200.0);
    assert_eq!(app.tracks_view.heard_take, Some(heard));
    app.dragging = None;

    app.tracks_view.heard_take = Some(crate::app_state::HeardTake {
        track_id: app.tracks[0].id,
        instance_ids: vec![app.tracks[0].sample_instances[0].id],
    });
    assert!(app.toggle_fold(app.tracks[0].id));
    layout_at(&mut app, &ctx, 1200.0);
    assert_eq!(
        app.tracks_view.heard_take, None,
        "a folded track has no lit row"
    );
}

#[test]
fn under_listen_a_press_on_a_take_row_auditions_that_rows_clip_not_the_lanes_top_one() {
    let (mut app, ctx, _dir) = two_takes();
    let (backend, driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
    app.audio = Some(crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap());
    for lib in &app.sample_library {
        let key = crate::app_clip_audio::ClipAudioKey::of(lib.id, 1.0);
        let buffer = std::sync::Arc::new(crate::audio::AudioBuffer {
            samples: vec![0.1; 96_000],
            frames: 48_000,
        });
        app.clip_audio.cache.insert(key, 48_000, buffer);
    }
    app.tracks_view.tool = crate::ui::widgets::EditTool::Listen;
    // Beat 2 lies in both clips, whose lane stacks the later, `b`, on top.
    let mut starts = Vec::new();
    for (k, t) in [(0, 400.0), (1, 410.0)] {
        let pos = row_point(&mut app, &ctx, k, 2.0);
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let press = vec![egui::Event::PointerMoved(pos), button(true)];
        frame_at(&mut app, &ctx, t, press);
        driver.pump(256);
        frame_at(&mut app, &ctx, t + 0.1, Vec::new());
        driver.pump(256);
        starts.push(app.audio.as_ref().unwrap().preview_span().map(|s| s.0));
        frame_at(&mut app, &ctx, t + 0.2, vec![button(false)]);
        app.update_listening(&ctx); // the app's update ends a listen once the button is up
    }
    // The span starts where the press is in the clip: 1 beat (24 000 frames) into `a`, which
    // starts at beat 1, and 0.75 beat (18 000) into `b`, which starts at 1.25.
    assert_eq!(
        starts,
        [Some(24_000), Some(18_000)],
        "each row plays its own clip"
    );
}

#[test]
fn a_sideways_drag_on_a_take_row_clip_selects_a_snapped_range_inside_the_clip() {
    // The first clip spans beats 1..3.
    // The grid is whole beats: 1.6 snaps to 2 and 2.6 to 3.
    let cases = [
        (1.6, 2.6, 2.0, 3.0),
        (2.6, 1.6, 2.0, 3.0),
        (1.4, 9.0, 1.0, 3.0),
    ];
    for (from, to, lo, hi) in cases {
        let (mut app, ctx, _dir) = two_takes();
        let id = app.tracks[0].sample_instances[0].id;
        let mark = app.undo_mark();
        let (from, end) = (
            row_point(&mut app, &ctx, 0, from),
            row_point(&mut app, &ctx, 0, to),
        );
        drag(&mut app, &ctx, from, end, 0.5);
        let (got_id, got_lo, got_hi) = app.tracks_view.take_range.unwrap();
        assert_eq!(got_id, id);
        assert!(
            (got_lo - lo).abs() < 0.01 && (got_hi - hi).abs() < 0.01,
            "{from} {to}: {got_lo} {got_hi}"
        );
        assert!(!app.made_step_since(mark), "no undo step");
        assert_eq!(
            app.tracks[0].sample_instances[0].start_beat, 1.0,
            "not moved"
        );
    }
}

#[test]
fn a_range_ends_with_a_plain_click_and_is_cleared_by_another_range() {
    let (mut app, ctx, _dir) = two_takes();
    let view = view_of(&app);
    for k in 0..2 {
        let (from, end) = (
            row_point(&mut app, &ctx, k, 1.6),
            row_point(&mut app, &ctx, k, 2.6),
        );
        drag(&mut app, &ctx, from, end, 0.5);
    }
    let (id, ..) = app.tracks_view.take_range.unwrap();
    assert_eq!(
        id, app.tracks[0].sample_instances[1].id,
        "one range for the app"
    );
    click(
        &mut app,
        &ctx,
        lane_point(&view, &TracksLayoutProbe::last(&ctx), 0, 8.0),
    );
    assert_eq!(app.tracks_view.take_range, None);
}

#[test]
fn a_vertical_drag_from_a_take_row_copies_the_range_or_the_whole_clip_to_the_lane_released_on() {
    // (range set first, the press beat on the clip (the range is 2..3), release on: 0 own lane,
    // 1 another Samples lane, 2 an Instrument lane, 3 a take row; the copy's start on the
    // target, or none)
    let cases = [
        (true, 2.5, 0, Some((0, 1.98))),
        (true, 1.3, 0, Some((0, 1.0))),
        (false, 2.5, 0, Some((0, 1.0))),
        (true, 2.5, 1, Some((1, 1.98))),
        (true, 2.5, 2, None),
        (true, 2.5, 3, None),
    ];
    for (ranged, press, target, landed) in cases {
        let (mut app, ctx, _dir) = two_takes();
        app.add_track(InstrumentKind::Sample);
        app.add_track(InstrumentKind::TriadicSynth);
        layout_at(&mut app, &ctx, 1200.0);
        let probe = layout_at(&mut app, &ctx, 1200.0);
        let view = view_of(&app);
        if ranged {
            let (from, end) = (
                row_point(&mut app, &ctx, 0, 1.6),
                row_point(&mut app, &ctx, 0, 2.6),
            );
            drag(&mut app, &ctx, from, end, 0.5);
        }
        // Half a beat from the press, so the drag is the more vertical one.
        let to = match target {
            3 => row_point(&mut app, &ctx, 1, press + 0.5),
            t => lane_point(&view, &probe, t, press + 0.5),
        };
        let mark = app.undo_mark();
        let from = row_point(&mut app, &ctx, 0, press);
        drag(&mut app, &ctx, from, to, 0.5);
        let counts: Vec<usize> = app
            .tracks
            .iter()
            .map(|t| t.sample_instances.len())
            .collect();
        match landed {
            Some((track, start)) => {
                let mut expected = vec![2, 0, 0];
                expected[track] += 1;
                assert_eq!(counts, expected, "{ranged} {target}");
                let copy = app.tracks[track].sample_instances.last().unwrap();
                assert!(
                    (copy.start_beat - start).abs() < 0.01,
                    "same position: {}",
                    copy.start_beat
                );
                let sel = crate::app_clips::SelectedClipInstance::on_track(
                    app.tracks[track].id,
                    crate::ClipKind::Sample,
                    copy.id,
                );
                assert!(app.clip_selection.contains(&sel), "the copy is selected");
                assert!(app.made_step_since(mark));
            }
            None => {
                assert_eq!(counts, vec![2, 0, 0], "{ranged} {target}");
                assert!(!app.made_step_since(mark));
            }
        }
    }
}

/// `two_takes` with a pick of each take (a.wav 1.5..2, b.wav 2..3) and a track below.
fn two_takes_with_picks(both: bool) -> (SlimphonicApp, egui::Context, test_tmp::TestDir, [u64; 3]) {
    let (mut app, ctx, dir) = two_takes();
    app.add_track(InstrumentKind::Sample);
    app.grid_division = 4;
    let take = app.tracks[0].sample_instances[0].id;
    let other = app.tracks[0].sample_instances[1].id;
    let first = app.copy_take_span(0, take, 1.5, 2.0, 0).unwrap();
    let second = if both {
        app.copy_take_span(0, other, 2.0, 3.0, 0).unwrap()
    } else {
        0
    };
    layout_at(&mut app, &ctx, 1200.0);
    layout_at(&mut app, &ctx, 1200.0);
    (app, ctx, dir, [take, first, second])
}

/// Every clip of the first track as `(start, end)`, by id.
fn spans_of(app: &SlimphonicApp) -> Vec<(u64, f32, f32)> {
    let libs = app.clip_libraries();
    let track = &app.tracks[0];
    (track.sample_instances.iter())
        .map(|c| {
            let (start, len) = libs.span(track, crate::ClipKind::Sample, c.id).unwrap();
            (c.id, start, start + len)
        })
        .collect()
}

#[test]
fn a_press_on_a_take_row_inside_a_pick_reaches_the_take_under_it() {
    use crate::ui::widgets::EditTool;
    for tool in [EditTool::Edit, EditTool::Cut] {
        let (mut app, ctx, _dir, [take, pick, _]) = two_takes_with_picks(false);
        app.tracks_view.tool = tool;
        let before = spans_of(&app);
        let at = row_point(&mut app, &ctx, 0, 1.75);
        press_at(&mut app, &ctx, at, LEFT);
        match tool {
            EditTool::Edit => {
                let picked = crate::app_clips::SelectedClipInstance::on_track(
                    app.tracks[0].id,
                    crate::ClipKind::Sample,
                    take,
                );
                assert!(app.clip_selection.contains(&picked) && app.clip_selection.len() == 1);
            }
            _ => {
                let after = spans_of(&app);
                assert_eq!(after.len(), before.len() + 1, "the take was cut");
                assert!(after.contains(before.iter().find(|c| c.0 == pick).unwrap()));
            }
        }
    }
}

#[test]
fn dragging_a_picks_edge_line_moves_the_join_and_the_clip_that_meets_it() {
    // (the second take has a pick too, the beat dragged to, where the first pick then ends:
    // the take's end stops the far drag)
    let cases = [
        (true, 2.5, 2.5),
        (false, 2.5, 2.5),
        (true, 3.5, 3.0),
        (false, 3.5, 3.0),
    ];
    for (both, to, end) in cases {
        let (mut app, ctx, _dir, [_, first, second]) = two_takes_with_picks(both);
        let before = spans_of(&app);
        let mark = app.undo_mark();
        let (from, to_pos) = (
            row_point(&mut app, &ctx, 0, 2.0),
            row_point(&mut app, &ctx, 0, to),
        );
        drag(&mut app, &ctx, from, to_pos, 0.5);
        // The pick's end goes to `end`, the neighbour's start (its lead before the join, 1.98)
        // by the same amount; nothing else moves.
        let mut expected = before.clone();
        for (id, start, stop) in &mut expected {
            if *id == first {
                *stop = end;
            } else if *id == second {
                *start += end - 2.0;
            }
        }
        let after = spans_of(&app);
        let near = |a: &[(u64, f32, f32)], b: &[(u64, f32, f32)]| {
            a.iter()
                .zip(b)
                .all(|(a, b)| a.0 == b.0 && (a.1 - b.1).abs() < 0.001 && (a.2 - b.2).abs() < 0.001)
        };
        assert!(near(&after, &expected), "{both} {to}: {after:?}");
        assert!(app.made_step_since(mark));
        app.undo();
        assert_eq!(spans_of(&app), before, "one undo step restores both");
    }
}

#[test]
fn remove_covered_takes_deletes_what_nothing_of_is_heard_as_one_undo_step() {
    let dir = test_tmp::TestDir::new("covered_takes");
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    let idx = app.add_track(InstrumentKind::Sample);
    let covered = |app: &SlimphonicApp| {
        let t = &app.tracks[0];
        let lane = crate::clip_mix::resolve_track(
            &t.sample_instances,
            &app.sample_library,
            &app.played_map(),
            48_000,
            false,
        );
        crate::clip_mix::removable_ids(&lane)
    };
    // Three passes of one span: the two under the last are removable.
    write_test_wav(&dir.join("a.wav"), 44100, 44100);
    for _ in 0..3 {
        app.create_sample_instance(idx, &dir.join("a.wav"), 1.0);
    }
    let ids = covered(&app);
    let all: Vec<u64> = app.tracks[idx]
        .sample_instances
        .iter()
        .map(|i| i.id)
        .collect();
    assert_eq!(ids, all[..2]);
    app.remove_covered_takes(idx, &[]);
    assert!(app.status.text().is_none());
    app.remove_covered_takes(idx, &ids);
    assert_eq!(app.tracks[idx].sample_instances.len(), 1);
    assert_eq!(app.status.text(), Some("Removed 2 covered takes"));
    app.undo();
    assert_eq!(app.tracks[idx].sample_instances.len(), 3);
    app.remove_covered_takes(idx, &ids[..1]);
    assert_eq!(app.status.text(), Some("Removed 1 covered take"));
}

#[test]
fn a_join_drag_lands_on_the_grid_and_never_moves_a_full_take() {
    // (the pick of a.wav, the edge line dragged from and to, the pick's span after: a left join
    // is the start plus its 0.02 lead; b.wav, a full take, starts where the second pick ends)
    let cases = [
        ((1.5, 2.0), 1.48, 1.25, (1.23, 2.0)),
        ((1.0, 1.25), 1.25, 1.75, (1.0, 1.75)),
    ];
    for ((lo, hi), from, to, want) in cases {
        let (mut app, ctx, _dir) = two_takes();
        app.add_track(InstrumentKind::Sample);
        app.grid_division = 4;
        let take = app.tracks[0].sample_instances[0].id;
        let pick = app.copy_take_span(0, take, lo, hi, 0).unwrap();
        layout_at(&mut app, &ctx, 1200.0);
        let before = spans_of(&app);
        let (from, to) = (
            row_point(&mut app, &ctx, 0, from),
            row_point(&mut app, &ctx, 0, to),
        );
        drag(&mut app, &ctx, from, to, 0.5);
        for (b, a) in before.iter().zip(spans_of(&app)) {
            let (s, e) = if a.0 == pick { want } else { (b.1, b.2) };
            assert!(
                (a.1 - s).abs() < 0.001 && (a.2 - e).abs() < 0.001,
                "{lo} {a:?} not {s} {e}"
            );
        }
    }
}
