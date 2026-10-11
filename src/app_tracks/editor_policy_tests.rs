//! The plugin-editor window rule: at most one open, and it stays open until a click in the
//! Tracks pane, Escape, or another editor opening.

use super::*;

fn rect(x0: f32, y0: f32, x1: f32, y1: f32) -> egui::Rect {
    egui::Rect::from_min_max(egui::pos2(x0, y0), egui::pos2(x1, y1))
}

/// Browser left of x=200, Tracks pane 200..800 x 50..600, Mixer right of 800; the Top menu
/// and Filters & Effects pane are the bands above and below the Tracks pane.
fn app_with_layout() -> (SlimphonicApp, egui::Context) {
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx.clone(), None, None);
    app.tracks_pane_rect = rect(200.0, 50.0, 800.0, 600.0);
    (app, ctx)
}

/// One root-window frame with a primary press at `pos`; what the policy answers.
fn press_at(app: &SlimphonicApp, ctx: &egui::Context, pos: egui::Pos2) -> bool {
    let input = egui::RawInput {
        focused: true,
        events: vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: Default::default(),
            },
        ],
        ..Default::default()
    };
    let mut asked = false;
    let _ = ctx.run(input, |ctx| asked = app.editor_close_requests(ctx));
    asked
}

fn escape(app: &SlimphonicApp, ctx: &egui::Context, focused: bool) -> bool {
    let input = egui::RawInput {
        focused,
        events: vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        }],
        ..Default::default()
    };
    let mut asked = false;
    let _ = ctx.run(input, |ctx| asked = app.editor_close_requests(ctx));
    asked
}

fn add_effect(app: &mut SlimphonicApp, track: usize) -> Arc<crate::effects::EffectSlot> {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("plugins/slimphonic_wummsgeber/wummsgeber.clap");
    let info = crate::clap_host::plugins_in_file(&path)
        .unwrap_or_default()
        .into_iter()
        .next()
        .expect("the bundled Wummsgeber");
    let handle = app.tracks[track].track.clone();
    app.add_effect_to_chain(
        &handle.effects,
        &crate::AnyPluginInfo::Clap(Arc::new(info)),
        None,
    );
    handle.effects.snapshot().last().unwrap().clone()
}

#[test]
fn a_click_outside_the_tracks_pane_keeps_the_editor_open() {
    let (mut app, ctx) = app_with_layout();
    let idx = app.add_track(InstrumentKind::TriadicSynth);
    let id = app.tracks[idx].id;
    assert_eq!(app.open_editors(), vec![EditorWindow::Instrument(id)]);
    for (name, pos) in [
        ("Browser", egui::pos2(100.0, 300.0)),
        ("Mixer", egui::pos2(900.0, 300.0)),
        ("Filters & Effects", egui::pos2(500.0, 650.0)),
        ("Top menu", egui::pos2(500.0, 10.0)),
    ] {
        assert!(
            !press_at(&app, &ctx, pos),
            "a click in the {name} asks nothing"
        );
        app.apply_editor_close_policy(&ctx, false);
        assert_eq!(app.open_editors().len(), 1, "{name}");
    }
}

#[test]
fn a_click_in_the_tracks_pane_closes_the_editor_but_only_hides_it() {
    let (mut app, ctx) = app_with_layout();
    let idx = app.add_track(InstrumentKind::TriadicSynth);
    let handle = app.tracks[idx].track.clone();
    let generation = app.tracks[idx].editor_generation;
    let asked = press_at(&app, &ctx, egui::pos2(500.0, 300.0));
    assert!(asked);
    app.editor_opened_this_frame = false;
    app.apply_editor_close_policy(&ctx, asked);
    assert!(app.open_editors().is_empty());
    // Hidden, never destroyed: the same track and the same editor generation.
    assert!(Arc::ptr_eq(&app.tracks[idx].track, &handle));
    assert_eq!(app.tracks[idx].editor_generation, generation);
}

#[test]
fn the_click_that_opens_an_editor_in_the_tracks_pane_does_not_close_it() {
    let (mut app, ctx) = app_with_layout();
    let idx = app.add_track(InstrumentKind::TriadicSynth);
    app.close_editor();
    let asked = press_at(&app, &ctx, egui::pos2(500.0, 300.0));
    app.editor_opened_this_frame = false;
    app.open_editor(EditorWindow::Instrument(app.tracks[idx].id));
    app.apply_editor_close_policy(&ctx, asked);
    assert_eq!(app.open_editors().len(), 1);
}

#[test]
fn escape_in_the_main_window_closes_it_and_an_unfocused_one_does_not() {
    let (mut app, ctx) = app_with_layout();
    app.add_track(InstrumentKind::TriadicSynth);
    assert!(
        !escape(&app, &ctx, false),
        "another window's Escape is not ours"
    );
    assert!(escape(&app, &ctx, true));
    app.editor_opened_this_frame = false;
    app.apply_editor_close_policy(&ctx, true);
    assert!(app.open_editors().is_empty());
}

#[test]
fn escape_reported_by_the_editor_window_closes_it() {
    let (mut app, ctx) = app_with_layout();
    app.add_track(InstrumentKind::TriadicSynth);
    app.editor_opened_this_frame = false;
    let input = egui::RawInput {
        focused: true,
        events: vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        }],
        ..Default::default()
    };
    let _ = ctx.run(input, EditorEscape::report_if_pressed);
    app.apply_editor_close_policy(&ctx, false);
    assert!(app.open_editors().is_empty());
}

#[test]
fn opening_a_second_editor_replaces_the_first_across_instruments_and_effects() {
    let (mut app, _ctx) = app_with_layout();
    let a = app.add_track(InstrumentKind::TriadicSynth);
    let b = app.add_track(InstrumentKind::TriadicSynth);
    let (id_a, id_b) = (app.tracks[a].id, app.tracks[b].id);
    assert_eq!(app.open_editors(), vec![EditorWindow::Instrument(id_b)]);

    let slot = add_effect(&mut app, a);
    app.open_editor(EditorWindow::Effect(slot.id));
    assert_eq!(app.open_editors(), vec![EditorWindow::Effect(slot.id)]);

    app.open_editor(EditorWindow::Instrument(id_a));
    assert_eq!(app.open_editors(), vec![EditorWindow::Instrument(id_a)]);
    assert!(
        !slot.show_editor.load(Ordering::Relaxed),
        "hidden, not removed"
    );
    assert_eq!(app.tracks[a].track.effects.snapshot().len(), 1);
}

#[test]
fn undo_never_opens_an_editor() {
    let (mut app, _ctx) = app_with_layout();
    let idx = app.add_track(InstrumentKind::TriadicSynth);
    app.push_app_undo();
    app.tracks[idx].name = "Changed".into();
    app.close_editor();
    app.undo();
    assert!(app.open_editors().is_empty());
}
