use super::central_panel_smoke_tests::{flat_shapes, frame, layout_at};
use super::*;

/// How many rects the frame filled with the frozen lane's inactive tint.
fn dimmed_rects(app: &mut SlimphonicApp, ctx: &egui::Context) -> usize {
    dimmed_rects_where(app, ctx, |_| true)
}

/// The same, only those whose centre `keep` accepts.
fn dimmed_rects_where(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    keep: impl Fn(egui::Pos2) -> bool,
) -> usize {
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 700.0));
    let output = crate::headless_frame::run_frame(
        ctx,
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ctx| {
            app.draw_central_panel(ctx);
        },
    );
    let tint = crate::ui::widgets::inactive_look(&ctx.style().visuals)
        .pill
        .gamma_multiply(0.6);
    flat_shapes(&output.shapes)
        .iter()
        .filter(|s| matches!(s, egui::Shape::Rect(r) if r.fill == tint && keep(r.rect.center())))
        .count()
}

#[test]
fn a_groovebox_tracks_clips_draw_dimmed_only_while_its_play_runs() {
    let ctx = crate::fonts::context();
    let drumkit = crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap");
    let mut app = SlimphonicApp::new(ctx.clone(), None, None);
    let idx = app.add_track_with_clap_plugin(&drumkit, crate::BUNDLED_GROOVEBOX_ID, "Beat");
    let id = app.tracks[idx].id;
    app.tracks[idx].view.show_editor = true;
    let clip = app.create_kept_midi_clip(Some(idx));
    app.create_midi_instance(idx, clip, 0.0);
    frame(&mut app, &ctx, Vec::new());
    let normal = dimmed_rects(&mut app, &ctx);
    app.toggle_groovebox_play(id);
    let playing = dimmed_rects(&mut app, &ctx);
    assert!(
        playing > normal,
        "dimmed while Play runs: {normal} -> {playing}"
    );
    app.toggle_groovebox_play(id);
    assert_eq!(dimmed_rects(&mut app, &ctx), normal, "normal after Stop");
}

/// A Group over a Groovebox and `extra_instruments` Instrument tracks, a clip on the Group's
/// lane; the Groovebox's track id.
fn group_lane_with_clip(app: &mut SlimphonicApp, extra_instruments: usize) -> (u64, usize) {
    let drumkit = crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap");
    let idx = app.add_track_with_clap_plugin(&drumkit, crate::BUNDLED_GROOVEBOX_ID, "Beat");
    let id = app.tracks[idx].id;
    let mut members = vec![id];
    for _ in 0..extra_instruments {
        let other = app.add_empty_instrument_track();
        members.push(app.tracks[other].id);
    }
    let group = app.group_tracks(&members).expect("grouped");
    let group_idx = app.tracks.iter().position(|t| t.id == group).unwrap();
    let clip = app.create_kept_midi_clip(Some(group_idx));
    app.create_midi_instance(group_idx, clip, 0.0);
    (id, group_idx)
}

/// Dimmed rects inside row `row`'s lane.
fn dimmed_in_row(app: &mut SlimphonicApp, ctx: &egui::Context, row: usize) -> usize {
    let lane = layout_at(app, ctx, 1200.0).rows[row].1;
    dimmed_rects_where(app, ctx, |p| lane.contains(p))
}

#[test]
fn a_groups_lane_dims_while_its_only_instruments_play_runs() {
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx.clone(), None, None);
    let (id, row) = group_lane_with_clip(&mut app, 0);
    frame(&mut app, &ctx, Vec::new());
    let normal = dimmed_in_row(&mut app, &ctx, row);
    app.toggle_groovebox_play(id);
    let playing = dimmed_in_row(&mut app, &ctx, row);
    assert!(
        playing > normal,
        "the Group's lane dims: {normal} -> {playing}"
    );
    app.toggle_groovebox_play(id);
    assert_eq!(
        dimmed_in_row(&mut app, &ctx, row),
        normal,
        "normal after Stop"
    );
}

#[test]
fn a_groups_lane_with_another_instrument_stays_lit() {
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx.clone(), None, None);
    let (id, row) = group_lane_with_clip(&mut app, 1);
    frame(&mut app, &ctx, Vec::new());
    let normal = dimmed_in_row(&mut app, &ctx, row);
    app.toggle_groovebox_play(id);
    assert!(app.groovebox_play.is_some());
    assert_eq!(
        dimmed_in_row(&mut app, &ctx, row),
        normal,
        "its clips still play on the other instrument"
    );
}

#[test]
fn the_lane_draws_the_song_pattern_with_its_loop_points() {
    let ctx = crate::fonts::context();
    let drumkit = crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap");
    let mut app = SlimphonicApp::new(ctx.clone(), None, None);
    let idx = app.add_track_with_clap_plugin(&drumkit, crate::BUNDLED_GROOVEBOX_ID, "Beat");
    let other = app.add_empty_instrument_track();
    let clip = app.create_kept_midi_clip(Some(other));
    app.create_midi_instance(other, clip, 0.0);
    app.tracks[other].midi_instances[0].length =
        crate::clip_placement::PlacementLength::Pinned(8.0);
    let lane = layout_at(&mut app, &ctx, 1200.0).rows[idx].1;
    let loop_color = crate::theme::palette().loop_point;
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 700.0));
    let output = crate::headless_frame::run_frame(
        &ctx,
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ctx| {
            app.draw_central_panel(ctx);
        },
    );
    let shapes = flat_shapes(&output.shapes);
    let fill = crate::ui::tracks::track_color(&app.tracks[idx]).gamma_multiply(0.35);
    let boxes = shapes
        .iter()
        .filter(|s| matches!(s, egui::Shape::Rect(r) if r.fill == fill && lane.contains(r.rect.center())))
        .count();
    let marks = shapes
        .iter()
        .filter(|s| matches!(s, egui::Shape::LineSegment { stroke, points } if stroke.color == egui::epaint::ColorMode::Solid(loop_color) && lane.contains(points[0])))
        .count();
    assert_eq!(boxes, 1, "one faint box over the song");
    assert_eq!(marks, 1, "a loop point where the second pass begins");
    assert!(
        app.tracks[idx].midi_instances.is_empty(),
        "never a model clip"
    );
}
