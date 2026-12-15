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
    for (idx, heard) in [(2, true), (3, false)] {
        let (lit, row) = (
            track_color(&app.tracks[idx]).gamma_multiply(0.35),
            probe.rows[idx].0,
        );
        let shapes = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| {
            app.draw_central_panel(ui);
        });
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
    step(
        &mut app,
        vec![egui::Event::PointerMoved(start), button(true)],
    );
    for k in 1..=20 {
        let pos = start + (end - start) * (k as f32 / 20.0);
        step(&mut app, vec![egui::Event::PointerMoved(pos)]);
    }
    assert!(
        app.tracks[2].sample_instances[1].start_beat > 1.0,
        "the crop moved the start"
    );
    assert_eq!(
        app.tracks[2].view.layer_rows, held,
        "held while the button is down"
    );
    step(&mut app, vec![button(false)]);
    step(&mut app, Vec::new());
    let first = app.tracks[2].sample_instances[0].id;
    assert!(
        app.tracks[2].view.layer_rows.contains(&(first, 0)),
        "re-packed at the release"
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
        let track = &app.tracks[2];
        assert_eq!(
            (track.folded, track.view.layers_open),
            (open, !open),
            "{folded} {layers_open}"
        );
        assert_eq!(
            depth(&app) - before,
            usize::from(open == !folded),
            "{folded} {layers_open}"
        );
    }
    let _ = std::fs::remove_file(path);
}
