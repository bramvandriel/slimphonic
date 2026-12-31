//! A Samples or Recording track with layers (something out of sight, e.g. a silent clip): its
//! row grows by one thin line per layer row, and one triangle folds them
//! (plan `20261215.LayersAndMarks`, M2a).

use super::freeze_links_and_expanded_rows::fold_control;
use super::lane_clicks_and_fades::right_click_with;
use super::layout_drops_and_row_drag::release_drag_at;
use super::*;

/// Lays out again after the layers' ease (`LAYER_ANIMATION_SECS`) has run out.
fn settle(app: &mut SlimphonicApp) {
    app.ui_time += 1.0;
    app.refresh_track_layout();
}

/// `populated_app`'s Samples track (index 2) with a second clip over its first and a silent one
/// far off at beat 20, its Recording track (index 3) with its one clip silent; laid out.
fn layered() -> (SlimphonicApp, egui::Context, std::path::PathBuf) {
    let (mut app, path) = populated_app();
    app.create_sample_instance(2, &path, 0.5);
    app.create_sample_instance(2, &path, 20.0);
    app.tracks[2].sample_instances[2].plays = false;
    app.tracks[3].sample_instances[0].plays = false;
    app.refresh_track_layout();
    (app, crate::fonts::context(), path)
}

#[test]
fn a_track_with_layers_grows_by_its_thin_lines_and_the_mixer_stays_level() {
    let (mut app, ctx, path) = layered();
    let c = &app.tracks_view.track_layout_config;
    let (std, line, gap) = (c.standard_height, c.collapsed_height, c.track_spacing);
    // The two tracks' row heights, once every row of both panes is level with the Mixer's.
    let heights = |app: &mut SlimphonicApp, want: [f32; 2]| {
        let (probe, mixer) = both_panes(app, &ctx);
        for (t, (row, _)) in app.tracks.iter().zip(&probe.rows) {
            let strip = mixer.iter().find(|(id, _)| *id == t.id).unwrap().1;
            assert!((row.top() - strip.top()).abs() + (row.height() - strip.height()).abs() < 0.01);
        }
        let got = [2, 3].map(|i| probe.rows[i].0.height());
        assert!(
            got.iter().zip(want).all(|(g, w)| (g - w).abs() < 0.01),
            "{got:?} {want:?}"
        );
        probe
    };
    let probe = heights(&mut app, [std + 2.0 * (line + gap), std + line + gap]);
    // Folded: a heard clip's line holds a dark box and a lit one, a silent clip's only a dark one.
    let shapes = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| {
        app.draw_central_panel(ui);
    });
    for (idx, heard) in [(2, true), (3, false)] {
        let lit = track_color(&app.tracks[idx]);
        let row = probe.rows[idx].0;
        let fills: Vec<_> = flat_shapes(&shapes.shapes)
            .iter()
            .filter_map(|s| match s {
                egui::Shape::Rect(r)
                    if (row.bottom() - line..=row.bottom()).contains(&r.rect.center().y) =>
                {
                    Some(r.fill)
                }
                _ => None,
            })
            .collect();
        assert!(fills.contains(&lane_draw::dark(lit)), "dark: {fills:?}");
        assert_eq!(fills.contains(&lit), heard, "lit: {fills:?}");
    }
    for idx in [2, 3] {
        app.toggle_layers(app.tracks[idx].id);
    }
    settle(&mut app);
    heights(&mut app, [std + 2.0 * (std + gap), std + std + gap]);
    for track in &mut app.tracks[2..4] {
        track.height.state = HeightState::Collapsed;
    }
    settle(&mut app);
    heights(&mut app, [line, line]);
    let _ = std::fs::remove_file(path);
}

/// What the Tracks pane paints in one frame, flattened, with the track's lit clip fill and its
/// layer row `k`'s rect (`layout_at` first, so the probe is current).
fn unfolded_paint(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    idx: usize,
) -> (
    Vec<egui::Shape>,
    egui::Color32,
    egui::Rect,
    impl Fn(usize) -> egui::Rect,
) {
    let probe = layout_at(app, ctx, 1200.0);
    let shapes = crate::headless_frame::run_frame(ctx, egui::RawInput::default(), |ui| {
        app.draw_central_panel(ui);
    });
    let c = &app.tracks_view.track_layout_config;
    let (std, gap) = (c.standard_height, c.track_spacing);
    let lane = probe.rows[idx].1;
    let lit = track_color(&app.tracks[idx]);
    let row = move |k: usize| {
        let top = lane.bottom() + gap + k as f32 * (std + gap);
        egui::Rect::from_x_y_ranges(lane.x_range(), top..=top + std)
    };
    (flat_shapes(&shapes.shapes), lit, lane, row)
}

/// The dark boxes of the clips: a rect filled with `dark(lit)`, or the bounds of a mesh of it
/// (a box a fade cuts into).
fn dark_boxes(shapes: &[egui::Shape], lit: egui::Color32) -> impl Iterator<Item = egui::Rect> + '_ {
    let dark = lane_draw::dark(lit);
    shapes.iter().filter_map(move |s| match s {
        egui::Shape::Rect(r) if r.fill == dark => Some(r.rect),
        egui::Shape::Mesh(m) => {
            let at: Vec<_> = (m.vertices.iter())
                .filter(|v| v.color == dark)
                .map(|v| v.pos)
                .collect();
            (!at.is_empty()).then(|| egui::Rect::from_points(&at))
        }
        _ => None,
    })
}

/// What `area` holds of one clip: its dark box (a rect filled with `dark(lit)`) and the x span
/// of what is lit (a rect or the columns of a mesh, filled with `lit`). Dark and lit are told
/// apart by their fill colour alone.
fn clip_paint(
    shapes: &[egui::Shape],
    area: egui::Rect,
    lit: egui::Color32,
) -> (Option<egui::Rect>, Option<(f32, f32)>) {
    let dark = dark_boxes(shapes, lit).find(|r| area.contains(r.center()));
    let lit_xs: Vec<f32> = shapes
        .iter()
        .flat_map(|s| match s {
            egui::Shape::Rect(r) if r.fill == lit && area.contains(r.rect.center()) => {
                vec![r.rect.left(), r.rect.right()]
            }
            egui::Shape::Mesh(m) => m
                .vertices
                .iter()
                .filter(|v| v.color == lit && area.contains(v.pos))
                .map(|v| v.pos.x)
                .collect(),
            _ => Vec::new(),
        })
        .collect();
    let min = lit_xs.iter().copied().reduce(f32::min);
    (dark, min.zip(lit_xs.iter().copied().reduce(f32::max)))
}

#[test]
fn unfolded_the_lane_is_empty_and_each_clip_is_on_its_row() {
    let (mut app, ctx, path) = layered();
    let id = app.tracks[2].id;
    app.toggle_layers(id);
    settle(&mut app);
    let (shapes, lit, lane, row) = unfolded_paint(&mut app, &ctx, 2);
    assert_eq!(
        clip_paint(&shapes, lane, lit),
        (None, None),
        "no clip on the lane"
    );
    for (_, k) in app.tracks[2].view.layer_rows.clone() {
        assert!(clip_paint(&shapes, row(k), lit).0.is_some(), "row {k}");
    }
    // Where a clip used to be: a click selects nothing, a press on its left edge trims nothing.
    let placed = |app: &SlimphonicApp| -> Vec<(f32, f32)> {
        let clips = app.tracks[2].sample_instances.iter();
        clips.map(|c| (c.start_beat, c.trim_start)).collect()
    };
    let before = placed(&app);
    let view = view_of(&app);
    let probe = layout_at(&mut app, &ctx, 1200.0);
    click(&mut app, &ctx, lane_point(&view, &probe, 2, 1.5));
    assert!(
        app.clip_selection.iter().next().is_none(),
        "nothing selected"
    );
    let edge = lane_point(&view, &probe, 2, 0.5) + egui::vec2(1.5, 0.0);
    // Half a beat in: far past the snap, and a rubber band over one track moves nothing.
    let beyond = lane_point(&view, &probe, 2, 1.0);
    drag_with(&mut app, &ctx, edge, beyond, egui::Modifiers::NONE);
    assert_eq!(placed(&app), before, "nothing trimmed");
    // Folded again, the lane draws them.
    app.toggle_layers(id);
    settle(&mut app);
    let (shapes, lit, lane, _) = unfolded_paint(&mut app, &ctx, 2);
    assert!(
        clip_paint(&shapes, lane, lit).1.is_some(),
        "lit on the lane"
    );
    let _ = std::fs::remove_file(path);
}

#[test]
fn the_heard_part_is_lit_and_the_rest_dark() {
    let (mut app, ctx, path) = layered();
    for idx in [2, 3] {
        app.toggle_layers(app.tracks[idx].id);
    }
    settle(&mut app);
    // (track, clip, lit over its whole box, lit anywhere)
    let table = [
        (2, 1, true, true),
        (2, 0, false, true),
        (3, 0, false, false),
    ];
    for (idx, clip, whole, anywhere) in table {
        let (shapes, lit, _, row) = unfolded_paint(&mut app, &ctx, idx);
        let id = app.tracks[idx].sample_instances[clip].id;
        let rows = &app.tracks[idx].view.layer_rows;
        let k = rows.iter().find_map(|&(c, k)| (c == id).then_some(k));
        let k = k.unwrap();
        let (dark, span) = clip_paint(&shapes, row(k), lit);
        let dark = dark.expect("a dark box");
        // The lit columns stop a pixel or two inside the box's border.
        let covers = |(l, r): (f32, f32)| l - dark.left() < 2.5 && dark.right() - r < 2.5;
        assert_eq!(span.is_some_and(covers), whole, "{idx} {clip} whole");
        assert_eq!(span.is_some(), anywhere, "{idx} {clip} lit");
    }
    let _ = std::fs::remove_file(path);
}

#[test]
fn rows_hold_still_during_a_crop_and_follow_at_the_release() {
    let (mut app, ctx, path) = layered();
    let held = app.tracks[2].view.layer_rows.clone();
    // The upper clip (0.5..2.5) cropped from its free left edge until it starts after the clip
    // under it (1.0..3.0): a re-pack would swap their rows.
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let view = view_of(&app);
    let start = lane_point(&view, &probe, 2, 0.5) + egui::vec2(1.5, 0.0);
    let end = lane_point(&view, &probe, 2, 1.8);
    let step = |app: &mut SlimphonicApp, events| {
        frame(app, &ctx, events);
        app.hold_layer_rows(&ctx);
        settle(app);
    };
    let button = |pressed| egui::Event::PointerButton {
        pos: start,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let press = vec![egui::Event::PointerMoved(start), button(true)];
    step(&mut app, press);
    for k in 1..=20 {
        let pos = start + (end - start) * (k as f32 / 20.0);
        step(&mut app, vec![egui::Event::PointerMoved(pos)]);
    }
    assert!(
        app.tracks[2].sample_instances[1].start_beat > 1.0,
        "cropped"
    );
    assert_eq!(app.tracks[2].view.layer_rows, held, "held");
    step(&mut app, vec![button(false)]);
    step(&mut app, Vec::new());
    let first = app.tracks[2].sample_instances[0].id;
    assert!(
        app.tracks[2].view.layer_rows.contains(&(first, 0)),
        "re-packed"
    );
    let _ = std::fs::remove_file(path);
}

/// Where track `idx`'s layers icon was drawn.
fn layers_control(app: &mut SlimphonicApp, ctx: &egui::Context, idx: usize) -> egui::Rect {
    layout_at(app, ctx, 1200.0);
    let id = egui::Id::new(("layers_control", app.tracks[idx].id));
    ctx.read_response(id).expect("a layers icon").rect
}

#[test]
fn the_layers_icon_and_the_fold_triangle_each_fold_their_own() {
    let (mut app, ctx, path) = layered();
    let depth = |app: &SlimphonicApp| app.undo.undo_stack.len();
    // A Recording track with layers has the icon, and a click is no undo step.
    let before = depth(&app);
    let icon = layers_control(&mut app, &ctx, 3);
    click(&mut app, &ctx, icon.center());
    assert!(app.tracks[3].view.layers_open && depth(&app) == before);

    // A track with member tracks and layers has both, the triangle above.
    let id = app.tracks[2].id;
    app.add_automation_for(id, false).expect("a linked track");
    settle(&mut app);
    let icon = layers_control(&mut app, &ctx, 2);
    let (area, ..) = fold_control(&ctx, id).expect("a triangle");
    assert!(icon.top() >= area.center().y - 0.1, "{icon:?} {area:?}");
    let before = depth(&app);
    click(&mut app, &ctx, icon.center());
    let t = &app.tracks[2];
    assert_eq!(
        (t.folded, t.view.layers_open, depth(&app) - before),
        (false, true, 0)
    );
    settle(&mut app);
    layout_at(&mut app, &ctx, 1200.0);
    let (area, ..) = fold_control(&ctx, id).expect("a triangle");
    click(&mut app, &ctx, area.center_top() + egui::vec2(0.0, 3.0));
    let t = &app.tracks[2];
    assert_eq!(
        (t.folded, t.view.layers_open, depth(&app) - before),
        (true, true, 1)
    );
    let _ = std::fs::remove_file(path);
}

/// The layers icon of track `idx` as one frame paints it: (filled sheets, lone edges).
fn layers_icon(app: &mut SlimphonicApp, ctx: &egui::Context, idx: usize) -> (usize, usize) {
    let area = layers_control(app, ctx, idx).expand(1.0);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 700.0));
    let input = egui::RawInput {
        screen_rect: Some(screen),
        ..Default::default()
    };
    let out = crate::headless_frame::run_frame(ctx, input, |ui| app.draw_central_panel(ui));
    let paths: Vec<_> = (flat_shapes(&out.shapes).into_iter())
        .filter_map(|s| match s {
            egui::Shape::Path(p) if p.points.iter().all(|at| area.contains(*at)) => Some(p),
            _ => None,
        })
        .collect();
    let sheets = paths.iter().filter(|p| p.closed).count();
    (sheets, paths.len() - sheets)
}

#[test]
fn two_clips_overlapping_a_little_offer_layers_with_nothing_under_the_folded_lane() {
    let (mut app, path) = populated_app();
    // Half a beat of the two beats each lasts.
    app.create_sample_instance(2, &path, 2.5);
    app.refresh_track_layout();
    let ctx = crate::fonts::context();
    let c = &app.tracks_view.track_layout_config;
    let (std, gap) = (c.standard_height, c.track_spacing);
    let height = |app: &mut SlimphonicApp| layout_at(app, &ctx, 1200.0).rows[2].0.height();
    let view = &app.tracks[2].view;
    assert_eq!((view.layer_rows.len(), view.layer_lines), (2, false));
    assert!((height(&mut app) - std).abs() < 0.01, "no thin lines");
    assert_eq!(layers_icon(&mut app, &ctx, 2), (1, 2), "folded: a pile");
    let icon = layers_control(&mut app, &ctx, 2);
    click(&mut app, &ctx, icon.center());
    settle(&mut app);
    assert!((height(&mut app) - std - 2.0 * (std + gap)).abs() < 0.01);
    assert_eq!(layers_icon(&mut app, &ctx, 2), (3, 0), "open: apart");
    let _ = std::fs::remove_file(path);
}

/// `layered()` with its Samples track (index 2) unfolded and a third clip at beat 6: the clips
/// are `sample_instances[0]` (1..3, row 1), `[1]` (0.5..2.5, row 0), `[2]` (6.., row 0) and
/// `[3]`, the silent one.
pub(in crate::ui::tracks) fn unfolded() -> (SlimphonicApp, egui::Context, std::path::PathBuf) {
    let (mut app, ctx, path) = layered();
    app.create_sample_instance(2, &path, 6.0);
    app.tracks[2].sample_instances.swap(2, 3);
    app.toggle_layers(app.tracks[2].id);
    settle(&mut app);
    (app, ctx, path)
}

/// A point on layer row `k` of track 2, `y` points from its top, at `beat` plus `nudge` points.
pub(in crate::ui::tracks) fn on_row(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    k: usize,
    beat: f32,
    y: f32,
) -> egui::Pos2 {
    let lane = layout_at(app, ctx, 1200.0).rows[2].1;
    let c = &app.tracks_view.track_layout_config;
    let top = lane.bottom() + c.track_spacing + k as f32 * (c.standard_height + c.track_spacing);
    egui::pos2(view_of(app).beat_to_x(lane, beat), top + y)
}

/// What the gestures change of a clip: start, trim, the fade-in's length and tension.
fn clip_key(app: &SlimphonicApp, i: usize) -> [f32; 4] {
    let c = &app.tracks[2].sample_instances[i];
    let (secs, tension) = (c.fade_in.manual_secs, c.fade_in.tension);
    [
        c.start_beat,
        c.trim_start,
        secs.unwrap_or(-1.0),
        tension.unwrap_or(-1.0),
    ]
}

#[test]
fn a_clip_on_a_layer_row_moves_crops_and_fades_like_a_lone_clip() {
    let (mut app, ctx, path) = unfolded();
    let clips = &mut app.tracks[2].sample_instances;
    clips[1].fade_in.manual_secs = Some(0.5);
    clips[0].fade_in.manual_secs = Some(0.5);
    // The third clip is silent: on its row it still has every handle.
    clips[2].fade_in.manual_secs = Some(0.5);
    clips[2].plays = false;
    let mid = app.tracks_view.track_layout_config.standard_height / 2.0;
    let fade = 0.5 * app.tempo_bpm / 60.0;
    // The clip [0] lies on row 1 under [1], which a folded lane would cover; [1] and [2] are on
    // row 0. (gesture, clip, the field it changes, from beat, nudge and y in points, beats
    // moved, dy)
    let table = [
        ("a body drag moves", 0, 0, 2.5, 0.0, mid, 1.0, 0.0),
        ("an edge drag crops", 0, 1, 1.0, 1.5, mid, 0.5, 0.0),
        ("the lower clip's dot", 0, 2, 1.0 + fade, 2.0, 5.0, 0.8, 0.0),
        ("the length dot", 1, 2, 0.5 + fade, 2.0, 5.0, 0.4, 0.0),
        ("a silent clip's dot", 2, 2, 6.0 + fade, 2.0, 5.0, 0.8, 0.0),
        (
            "the curve circle",
            1,
            3,
            0.5 + fade / 2.0,
            0.0,
            mid,
            0.0,
            20.0,
        ),
    ];
    for (case, clip, field, beat, nudge, y, beats, dy) in table {
        let (row, other) = (usize::from(clip == 0), usize::from(clip == 0));
        let from = on_row(&mut app, &ctx, row, beat, y) + egui::vec2(nudge, 0.0);
        let to = on_row(&mut app, &ctx, row, beat + beats, y) + egui::vec2(nudge, dy);
        let (before, others) = (clip_key(&app, clip), clip_key(&app, other));
        let steps = app.undo.undo_stack.len();
        drag_with(&mut app, &ctx, from, to, egui::Modifiers::NONE);
        assert_ne!(clip_key(&app, clip)[field], before[field], "{case}");
        assert_eq!(clip_key(&app, other), others, "{case}: only that clip");
        assert_eq!(app.undo.undo_stack.len(), steps + 1, "{case}: one step");
        app.undo();
        assert_eq!(clip_key(&app, clip), before, "{case}: undone");
        settle(&mut app);
    }
    let _ = std::fs::remove_file(path);
}

#[test]
fn a_move_on_a_layer_row_keeps_what_is_heard() {
    let (mut app, ctx, path) = unfolded();
    let order = |app: &SlimphonicApp| -> Vec<u64> {
        app.tracks[2]
            .sample_instances
            .iter()
            .map(|c| c.id)
            .collect()
    };
    let before = order(&app);
    let mid = app.tracks_view.track_layout_config.standard_height / 2.0;
    let row_drag = |app: &mut SlimphonicApp, k, beat, by| {
        let (from, to) = (
            on_row(app, &ctx, k, beat, mid),
            on_row(app, &ctx, k, beat + by, mid),
        );
        drag_with(app, &ctx, from, to, egui::Modifiers::NONE);
        settle(app); // the dropped clip has flown to its row
    };
    let start = |app: &SlimphonicApp| {
        let clips = &app.tracks[2].sample_instances;
        clips.iter().find(|c| c.id == before[0]).unwrap().start_beat
    };
    row_drag(&mut app, 1, 2.5, 1.0);
    assert_eq!(start(&app), 2.0, "moved");
    assert_eq!(order(&app), before, "one clip");
    // A set of the first two, dragged by the clip on row 1 (now 2..4); the third is left.
    let spots = [(0, 1.0), (1, 3.0)].map(|(k, beat)| on_row(&mut app, &ctx, k, beat, mid));
    select_placements(&mut app, &ctx, &spots, egui::Modifiers::COMMAND);
    row_drag(&mut app, 1, 3.0, 1.0);
    assert_eq!(start(&app), 3.0, "the set moved");
    assert_eq!(order(&app), before, "a set");
    // Folded, the same move brings the clip to the end.
    app.clip_selection.clear();
    app.toggle_layers(app.tracks[2].id);
    settle(&mut app);
    let (view, probe) = (view_of(&app), layout_at(&mut app, &ctx, 1200.0));
    let (from, to) = (
        lane_point(&view, &probe, 2, 4.5),
        lane_point(&view, &probe, 2, 5.5),
    );
    drag_with(&mut app, &ctx, from, to, egui::Modifiers::NONE);
    assert_eq!(order(&app).last(), Some(&before[0]), "folded");
    let _ = std::fs::remove_file(path);
}

/// Where two clips overlap in time, a press on a row finds only that row's clips.
#[test]
fn a_press_on_a_row_never_takes_another_rows_clip() {
    let (mut app, ctx, path) = unfolded();
    let mid = app.tracks_view.track_layout_config.standard_height / 2.0;
    let (low, high) = (
        app.tracks[2].sample_instances[0].id,
        app.tracks[2].sample_instances[1].id,
    );
    let selected = |app: &SlimphonicApp| -> Vec<u64> {
        app.clip_selection.iter().map(|s| s.instance_id).collect()
    };
    // Row 0's clip is drawn at beat 0.7, row 1's is not there yet.
    let pos = on_row(&mut app, &ctx, 0, 0.7, mid);
    click(&mut app, &ctx, pos);
    assert_eq!(selected(&app), [high]);
    // Both are in time at beat 1.8: each row takes its own.
    for (k, id) in [(1, low), (0, high)] {
        let pos = on_row(&mut app, &ctx, k, 1.8, mid);
        click(&mut app, &ctx, pos);
        assert_eq!(selected(&app), [id], "row {k}");
    }
    // A file dropped there replaces that row's clip and leaves the other row's alone.
    let sample_of = |app: &SlimphonicApp, id: u64| {
        let clips = &app.tracks[2].sample_instances;
        clips.iter().find(|c| c.id == id).unwrap().sample_id
    };
    let (low_was, high_was) = (sample_of(&app, low), sample_of(&app, high));
    let dropped = temp_wav("layers_drop", 44100, 22050);
    let pos = on_row(&mut app, &ctx, 1, 1.8, mid);
    release_drag_at(&mut app, &ctx, DragPayload::Wav(dropped.clone()), pos);
    assert_ne!(sample_of(&app, low), low_was, "row 1's clip replaced");
    assert_eq!(sample_of(&app, high), high_was, "row 0's clip left alone");
    let _ = std::fs::remove_file(dropped);
    let _ = std::fs::remove_file(path);
}

#[test]
fn the_unfolded_lane_and_a_rows_empty_space_take_no_clip_and_no_stamp() {
    let (mut app, ctx, path) = unfolded();
    let mid = app.tracks_view.track_layout_config.standard_height / 2.0;
    // Pick a clip up on the cursor: a click on it loads it.
    let pos = on_row(&mut app, &ctx, 0, 2.0, mid);
    click(&mut app, &ctx, pos);
    assert!(app.loaded_clip.is_some() && app.clip_selection.iter().next().is_some());
    let count = |app: &SlimphonicApp| app.tracks[2].sample_instances.len();
    let before = count(&app);
    let pos = on_row(&mut app, &ctx, 1, 0.7, mid);
    click(&mut app, &ctx, pos);
    assert_eq!(count(&app), before, "no stamp on a row");
    assert!(
        app.clip_selection.iter().next().is_none(),
        "selection cleared"
    );
    // A drag from a row's empty space is the rubber band's: no track drag starts (lesson 19).
    let start = on_row(&mut app, &ctx, 1, 0.1, mid);
    let button = |at, pressed| egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(
        &mut app,
        &ctx,
        vec![egui::Event::PointerMoved(start), button(start, true)],
    );
    for _ in 0..2 {
        frame(&mut app, &ctx, vec![egui::Event::PointerMoved(pos)]);
    }
    assert!(app.dragging.is_none(), "no track drag");
    frame(&mut app, &ctx, vec![button(pos, false)]);
    app.tracks_view.tool = crate::ui::widgets::EditTool::Paint;
    drag_with(&mut app, &ctx, start, pos, egui::Modifiers::NONE);
    assert_eq!(count(&app), before, "no Paint stamp on a row");
    // The same click on the empty lane above the rows stamps.
    app.tracks_view.tool = crate::ui::widgets::EditTool::Edit;
    let (view, probe) = (view_of(&app), layout_at(&mut app, &ctx, 1200.0));
    click(&mut app, &ctx, lane_point(&view, &probe, 2, 10.0));
    assert_eq!(count(&app), before + 1, "stamped on the lane");
    // A stamp plays, though the clip picked up is silent.
    app.tracks[2].sample_instances[2].plays = false;
    let pos = on_row(&mut app, &ctx, 0, 7.0, mid);
    click(&mut app, &ctx, pos);
    click(&mut app, &ctx, lane_point(&view, &probe, 2, 14.0));
    assert_eq!(count(&app), before + 2);
    assert!(
        app.tracks[2].sample_instances.last().unwrap().plays,
        "plays"
    );
    let _ = std::fs::remove_file(path);
}

fn ids(app: &SlimphonicApp) -> Vec<u64> {
    app.tracks[2]
        .sample_instances
        .iter()
        .map(|c| c.id)
        .collect()
}

#[test]
fn a_click_lights_a_piece_as_one_undo_step() {
    // (clip, silent, its row, a beat on it, a step is pushed, it ends last)
    let cases = [
        (0, true, 1, 1.8, true, true),
        (0, false, 1, 1.8, true, true),
        (2, false, 0, 7.0, false, false),
        // Not last, yet nothing later overlaps it: already heard, so no step and no reorder.
        (1, false, 0, 0.7, false, false),
    ];
    for (clip, silent, row, beat, step, last) in cases {
        let (mut app, ctx, path) = unfolded();
        let mid = app.tracks_view.track_layout_config.standard_height / 2.0;
        let (order, id) = (ids(&app), app.tracks[2].sample_instances[clip].id);
        app.tracks[2].sample_instances[clip].plays = !silent;
        let depth = app.undo.undo_stack.len();
        let pos = on_row(&mut app, &ctx, row, beat, mid);
        click(&mut app, &ctx, pos);
        assert!(app.clip_selection.iter().next().is_some(), "hit a clip");
        assert_eq!(app.undo.undo_stack.len(), depth + usize::from(step));
        assert!(app.tracks[2]
            .sample_instances
            .iter()
            .any(|c| c.id == id && c.plays));
        assert_eq!(ids(&app).last() == Some(&id), last, "case {clip} {silent}");
        if step {
            app.undo();
            assert_eq!(ids(&app), order, "undo restores the order");
            assert_eq!(!app.tracks[2].sample_instances[clip].plays, silent);
        }
        let _ = std::fs::remove_file(path);
    }
    // A click that selects, or the rename click (Shift), lights nothing.
    for mods in [
        egui::Modifiers::SHIFT,
        egui::Modifiers::COMMAND,
        egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
    ] {
        let (mut app, ctx, path) = unfolded();
        app.tracks[2].sample_instances[0].plays = false;
        let mid = app.tracks_view.track_layout_config.standard_height / 2.0;
        let pos = on_row(&mut app, &ctx, 1, 1.8, mid);
        click_with(&mut app, &ctx, pos, egui::PointerButton::Primary, mods);
        assert!(!app.tracks[2].sample_instances[0].plays, "{mods:?}");
        let _ = std::fs::remove_file(path);
    }
}

#[test]
fn a_right_press_darkens_a_heard_piece_and_is_todays_on_a_dark_one() {
    use crate::controls::{Controls, RmbAction};
    let secondary = egui::PointerButton::Secondary;
    for (rmb, shift) in [
        (RmbAction::Menu, false),
        (RmbAction::Menu, true),
        (RmbAction::Delete, false),
        (RmbAction::Delete, true),
    ] {
        let mut scheme = Controls::default();
        scheme.set_rmb(rmb);
        let mods = egui::Modifiers {
            shift,
            ..Default::default()
        };
        crate::controls::with_scheme(scheme, || {
            let (mut app, ctx, path) = unfolded();
            let mid = app.tracks_view.track_layout_config.standard_height / 2.0;
            let (count, depth) = (ids(&app).len(), app.undo.undo_stack.len());
            // A heard clip goes dark: one step, still there, no menu.
            let pos = on_row(&mut app, &ctx, 0, 7.0, mid);
            right_click_with(&mut app, &ctx, pos, mods);
            assert!(!app.tracks[2].sample_instances[2].plays, "{rmb:?} {shift}");
            assert_eq!(app.undo.undo_stack.len(), depth + 1);
            assert_eq!(
                (ids(&app).len(), app.dialogs.clip_menu.is_some()),
                (count, false)
            );
            // Now dark, the same press does what a right-click does.
            right_click_with(&mut app, &ctx, pos, mods);
            if scheme.rmb_deletes(&mods) {
                assert_eq!(ids(&app).len(), count - 1, "{rmb:?} {shift}");
            } else {
                assert!(app.dialogs.clip_menu.is_some(), "{rmb:?} {shift}");
            }
            let _ = std::fs::remove_file(path);
            // A clip that plays but lies wholly under another is dark too.
            let (mut app, ctx, path) = unfolded();
            let start = app.tracks[2].sample_instances[1].start_beat;
            app.tracks[2].sample_instances[0].placement.start_beat = start;
            settle(&mut app);
            let (id, count) = (app.tracks[2].sample_instances[0].id, ids(&app).len());
            let rows = app.tracks[2].view.layer_rows.clone();
            let k = rows.iter().find(|r| r.0 == id).expect("a row").1;
            let pos = on_row(&mut app, &ctx, k, start + 1.0, mid);
            right_click_with(&mut app, &ctx, pos, mods);
            let kept = app.tracks[2].sample_instances.iter().find(|c| c.id == id);
            if scheme.rmb_deletes(&mods) {
                assert_eq!((ids(&app).len(), kept.is_none()), (count - 1, true));
            } else {
                assert!(app.dialogs.clip_menu.is_some() && kept.is_some_and(|c| c.plays));
            }
            let _ = std::fs::remove_file(path);
        });
    }
    // A right-drag from a heard clip darkens it and erases nothing it crosses.
    let (mut app, ctx, path) = unfolded();
    let mid = app.tracks_view.track_layout_config.standard_height / 2.0;
    let (start, end) = (
        on_row(&mut app, &ctx, 0, 7.0, mid),
        on_row(&mut app, &ctx, 0, 1.5, mid),
    );
    let press = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: secondary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(
        &mut app,
        &ctx,
        vec![egui::Event::PointerMoved(start), press(start, true)],
    );
    for k in 1..=4 {
        let at = start + (end - start) * (k as f32 / 4.0);
        frame(&mut app, &ctx, vec![egui::Event::PointerMoved(at)]);
    }
    frame(&mut app, &ctx, vec![press(end, false)]);
    assert_eq!(ids(&app).len(), 4, "nothing erased");
    assert!(!app.tracks[2].sample_instances[2].plays);
    let _ = std::fs::remove_file(path);
}

#[test]
fn the_dot_sits_on_the_line_at_the_playhead_while_playing() {
    let (mut app, ctx, path) = unfolded();
    app.playhead_beats = 1.7;
    let accent = theme::palette().playhead;
    let solid = egui::epaint::ColorMode::Solid(accent);
    // (playing, folded): the line's 2 px paths and the dots' centres.
    for (playing, folded, lines, dot) in [
        (true, false, true, true),
        (false, false, true, false),
        (true, true, false, false),
    ] {
        app.playing = playing;
        if folded {
            app.toggle_layers(app.tracks[2].id);
            settle(&mut app);
        }
        let (shapes, _, lane, row) = unfolded_paint(&mut app, &ctx, 2);
        let paths = shapes.iter().filter(
            |s| matches!(s, egui::Shape::Path(p) if p.stroke.width == 2.0 && p.stroke.color == solid),
        );
        assert_eq!(paths.count() > 0, lines, "{playing} {folded}: line");
        let dots: Vec<egui::Pos2> = shapes
            .iter()
            .filter_map(|s| match s {
                egui::Shape::Circle(c) if c.radius == 4.0 && c.fill == accent => Some(c.center),
                _ => None,
            })
            .collect();
        let want = egui::pos2(view_of(&app).beat_to_x(lane, 1.7), row(0).center().y);
        assert_eq!(dots.len(), usize::from(dot), "{playing} {folded}: dot");
        assert!(dots.iter().all(|d| (*d - want).length() < 0.5), "{dots:?}");
    }
    let _ = std::fs::remove_file(path);
}

#[test]
fn the_layers_ease_to_their_height() {
    let secs = crate::app_follow::LAYER_ANIMATION_SECS;
    let (mut app, ctx, path) = layered();
    // A track new to the layout shows its height at once.
    let c = &app.tracks_view.track_layout_config;
    let (std, line, gap) = (c.standard_height, c.collapsed_height, c.track_spacing);
    let heights = |app: &mut SlimphonicApp, time: f64| {
        app.ui_time = time;
        app.refresh_track_layout();
        let (probe, mixer) = both_panes(app, &ctx);
        for (t, (row, _)) in app.tracks.iter().zip(&probe.rows) {
            let strip = mixer.iter().find(|(id, _)| *id == t.id).unwrap().1;
            assert!((row.top() - strip.top()).abs() + (row.height() - strip.height()).abs() < 0.01);
        }
        let (row, below) = (probe.rows[2].0, probe.rows[3].0);
        assert!(
            (below.top() - row.bottom() - gap).abs() < 0.01,
            "the next row follows"
        );
        row.height()
    };
    let folded = std + 2.0 * (line + gap);
    assert!((heights(&mut app, 0.0) - folded).abs() < 0.01, "at once");
    app.toggle_layers(app.tracks[2].id);
    let open = std + 2.0 * (std + gap);
    let [start, half, end] = [0.0, secs / 2.0, secs].map(|after| heights(&mut app, after));
    assert!(
        (start - folded).abs() < 0.01 && (end - open).abs() < 0.01,
        "{start} {end}"
    );
    assert!(half > folded + 1.0 && half < open - 1.0, "{half}");
    let _ = std::fs::remove_file(path);
}

#[test]
fn a_dropped_clip_waits_for_the_rows_then_eases_to_its_row() {
    let secs = crate::app_follow::LAYER_ANIMATION_SECS;
    // (case, Ctrl+drag, the clip's new start, whether a row appears)
    let table = [
        ("a move", false, 2.0, true),
        ("a copy", true, 2.0, true),
        ("a drop that changes no row", false, 8.0, false),
    ];
    for (case, copy, start, appears) in table {
        let (mut app, ctx, path) = unfolded();
        app.ui_time = 10.0;
        let mid = app.tracks_view.track_layout_config.standard_height / 2.0;
        let from = on_row(&mut app, &ctx, 0, 6.5, mid);
        let to = on_row(&mut app, &ctx, 0, start + 0.5, mid);
        let mods = if copy {
            egui::Modifiers::COMMAND
        } else {
            egui::Modifiers::NONE
        };
        drag_with(&mut app, &ctx, from, to, mods);
        let id = app.tracks_view.in_flight.as_ref().expect(case).ids[0];
        // The next frame: the rows follow the release.
        app.refresh_track_layout();
        // The y of every dark box over the clip's beat, the lane's and the clip's row's middle.
        let boxes = |app: &mut SlimphonicApp, time: f64| {
            app.ui_time = time;
            app.refresh_track_layout();
            let k = app.tracks[2]
                .view
                .layer_rows
                .iter()
                .find(|r| r.0 == id)
                .unwrap()
                .1;
            let (shapes, lit, lane, row) = unfolded_paint(app, &ctx, 2);
            let x = view_of(app).beat_to_x(lane, start + 0.1);
            let ys: Vec<f32> = dark_boxes(&shapes, lit)
                .filter(|r| r.x_range().contains(x) && r.center().y < row(k).bottom())
                .map(|r| r.center().y)
                .collect();
            (
                ys,
                lane.center().y,
                row(k).center().y,
                app.tracks_view.in_flight.is_some(),
            )
        };
        // Held while the rows ease (when a row appears), half way down, and landed.
        let lands = if appears { 10.0 + secs } else { 10.0 };
        let [held, half, (end, _, row_y, flying)] =
            [lands - secs / 2.0, lands + secs / 2.0, lands + secs]
                .map(|time| boxes(&mut app, time.max(10.0)));
        assert!(
            !flying && end.iter().any(|y| (y - row_y).abs() < 2.0),
            "{case}: landed"
        );
        // The clip's own box: the one that is not where it ends up.
        let flown = |(ys, ..): &(Vec<f32>, f32, f32, bool)| {
            let own: Vec<f32> = (ys.iter())
                .copied()
                .filter(|y| !end.iter().any(|e| (e - y).abs() < 0.5))
                .collect();
            let drawn = (own.len(), ys.len());
            assert_eq!(drawn, (1, end.len()), "{case}: once: {ys:?} {end:?}");
            own[0]
        };
        assert!(held.3 && half.3, "{case}: in flight");
        assert!(
            (flown(&held) - held.1).abs() < 2.0,
            "{case}: held at the lane"
        );
        let y = flown(&half);
        assert!(held.1 + 1.0 < y && y < row_y - 1.0, "{case}: half way, {y}");
        let _ = std::fs::remove_file(path);
    }
}

#[test]
fn a_silent_clip_on_its_row_gets_its_fade_curve_painted_dark() {
    let (mut app, ctx, path) = layered();
    app.tracks[3].sample_instances[0].fade_in.manual_secs = Some(0.5);
    app.toggle_layers(app.tracks[3].id);
    settle(&mut app);
    let (shapes, lit, _, row) = unfolded_paint(&mut app, &ctx, 3);
    let dark = egui::epaint::ColorMode::Solid(lane_draw::dark(lit));
    let curve = shapes.iter().any(|s| {
        matches!(s, egui::Shape::Path(p) if p.stroke.color == dark
            && p.points.iter().all(|pt| row(0).contains(*pt)))
    });
    assert!(curve, "a dark fade curve on the clip's row");
    let _ = std::fs::remove_file(path);
}

#[test]
fn a_selected_covered_clip_is_outlined_on_its_thin_strip_not_on_the_lane() {
    let stroke = crate::theme::palette().selection_stroke;
    // (the selected clip, outlines on the lane, outlines on the strips)
    for (clip, on_lane, on_strips) in [(0, 0, 1), (1, 1, 1)] {
        let (mut app, ctx, path) = layered();
        let top_start = app.tracks[2].sample_instances[1].start_beat;
        app.tracks[2].sample_instances[0].start_beat = top_start;
        settle(&mut app);
        let id = app.tracks[2].sample_instances[clip].id;
        let sel = crate::app_clips::SelectedClipInstance::on_track(
            app.tracks[2].id,
            ClipKind::Sample,
            id,
        );
        app.clip_selection.replace(vec![sel]);
        let (shapes, _, lane, _) = unfolded_paint(&mut app, &ctx, 2);
        let outlines = |strips: bool| {
            shapes
                .iter()
                .filter(|s| {
                    matches!(s, egui::Shape::Rect(r) if r.stroke.color == stroke
                    && (r.rect.center().y > lane.bottom()) == strips)
                })
                .count()
        };
        assert_eq!(outlines(false), on_lane, "clip {clip} on the lane");
        assert_eq!(outlines(true), on_strips, "clip {clip} on its strip");
        let _ = std::fs::remove_file(path);
    }
}

#[test]
fn dragging_one_samples_clip_past_anothers_start_swaps_no_rows() {
    let (mut app, ctx, path) = layered();
    let other =
        crate::app_samples::sample_clip_instance_tests::temp_wav("layers_other", 44100, 44100);
    app.create_sample_instance(2, &other, 0.5);
    app.toggle_layers(app.tracks[2].id);
    settle(&mut app);
    let rows = |app: &SlimphonicApp| {
        let mut rows = app.tracks[2].view.layer_rows.clone();
        rows.sort();
        rows
    };
    let before = rows(&app);
    // The other sample's clip starts first; drag it to start after the first sample's.
    let moved = app.tracks[2].sample_instances.last().unwrap().id;
    let row = before.iter().find(|r| r.0 == moved).unwrap().1;
    let mid = app.tracks_view.track_layout_config.standard_height / 2.0;
    let (from, to) = (
        on_row(&mut app, &ctx, row, 0.8, mid),
        on_row(&mut app, &ctx, row, 2.0, mid),
    );
    drag_with(&mut app, &ctx, from, to, egui::Modifiers::NONE);
    settle(&mut app);
    let clips = &app.tracks[2].sample_instances;
    assert!(
        clips.last().unwrap().start_beat > clips[0].start_beat,
        "moved past"
    );
    assert_eq!(rows(&app), before, "no clip changes its row");
    let _ = std::fs::remove_file(path);
    let _ = std::fs::remove_file(other);
}
