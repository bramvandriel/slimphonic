//! A Samples or Recording track with layers (two clips overlapping, or a silent one): its
//! row grows by one thin line per layer row, and one triangle folds them
//! (plan `20261215.LayersAndMarks`, M2a).

use super::freeze_links_and_expanded_rows::fold_control;
use super::*;

/// `populated_app`'s Samples track (index 2) with a second clip over its first, its Recording
/// track (index 3) with its one clip silent; laid out.
fn layered() -> (SlimphonicApp, egui::Context, std::path::PathBuf) {
    let (mut app, path) = populated_app();
    app.create_sample_instance(2, &path, 0.5);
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
        let lit = track_color(&app.tracks[idx]).gamma_multiply(0.35);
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
    heights(&mut app, [std + 2.0 * (std + gap), std + std + gap]);
    for track in &mut app.tracks[2..4] {
        track.height.state = HeightState::Collapsed;
    }
    app.refresh_track_layout();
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
    let lit = track_color(&app.tracks[idx]).gamma_multiply(0.35);
    let row = move |k: usize| {
        let top = lane.bottom() + gap + k as f32 * (std + gap);
        egui::Rect::from_x_y_ranges(lane.x_range(), top..=top + std)
    };
    (flat_shapes(&shapes.shapes), lit, lane, row)
}

/// What `area` holds of one clip: its dark box (a rect filled with `dark(lit)`) and the x span
/// of what is lit (a rect or the columns of a mesh, filled with `lit`). Dark and lit are told
/// apart by their fill colour alone.
fn clip_paint(
    shapes: &[egui::Shape],
    area: egui::Rect,
    lit: egui::Color32,
) -> (Option<egui::Rect>, Option<(f32, f32)>) {
    let dark = shapes.iter().find_map(|s| match s {
        egui::Shape::Rect(r)
            if r.fill == lane_draw::dark(lit) && area.contains(r.rect.center()) =>
        {
            Some(r.rect)
        }
        _ => None,
    });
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
    app.refresh_track_layout();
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
    app.refresh_track_layout();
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
    app.refresh_track_layout();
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
        app.refresh_track_layout();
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

#[test]
fn the_triangle_folds_layers_without_an_undo_step() {
    let (mut app, ctx, path) = layered();
    let depth = |app: &SlimphonicApp| app.undo.undo_stack.len();
    let press = |app: &mut SlimphonicApp, idx: usize| {
        layout_at(app, &ctx, 1200.0);
        let (area, ..) = fold_control(&ctx, app.tracks[idx].id).expect("a triangle");
        click(app, &ctx, area.center());
    };
    // A Recording track with layers has the triangle, and a click is no undo step.
    let before = depth(&app);
    press(&mut app, 3);
    assert!(app.tracks[3].view.layers_open && depth(&app) == before);

    // A track with member tracks and layers: one triangle, open while either is open; a click
    // closes both or opens both, and only the members' fold is an undo step.
    let id = app.tracks[2].id;
    app.add_automation_for(id, false).expect("a linked track");
    for (folded, layers_open) in [(false, false), (true, false), (false, true), (true, true)] {
        app.tracks[2].folded = folded;
        app.tracks[2].view.layers_open = layers_open;
        app.refresh_track_layout();
        let before = depth(&app);
        press(&mut app, 2);
        let open = !folded || layers_open;
        let (t, steps) = (&app.tracks[2], depth(&app) - before);
        assert_eq!(
            (t.folded, t.view.layers_open, steps),
            (open, !open, usize::from(open == !folded)),
            "{folded} {layers_open}"
        );
    }
    let _ = std::fs::remove_file(path);
}
