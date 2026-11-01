use super::central_panel_smoke_tests::{flat_shapes, frame};
use super::*;

/// How many rects the frame filled with the frozen lane's inactive tint.
fn dimmed_rects(app: &mut SlimphonicApp, ctx: &egui::Context) -> usize {
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 700.0));
    let output = ctx.run(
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
        .filter(|s| matches!(s, egui::Shape::Rect(r) if r.fill == tint))
        .count()
}

#[test]
fn a_groovebox_tracks_clips_draw_dimmed_only_while_its_play_runs() {
    let ctx = crate::fonts::context();
    let drumkit = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("plugins/slimphonic_drumkit/drumkit.clap");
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
