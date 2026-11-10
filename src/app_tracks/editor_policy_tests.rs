//! The editor-window rule: at most one open, of any kind, and it stays open until Escape or
//! another editor opening. No click and no focus change closes it.

use super::*;

fn app_with_layout() -> (SlimphonicApp, egui::Context) {
    let ctx = crate::fonts::context();
    let app = SlimphonicApp::new(ctx.clone(), None, None);
    (app, ctx)
}

/// One root-window frame with a primary press at `pos` (and the focus), then the policy.
fn click_at(app: &mut SlimphonicApp, ctx: &egui::Context, pos: egui::Pos2) {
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
    let _ = crate::headless_frame::run_frame(ctx, input, |ui| {
        let ctx = &ui.ctx().clone();
        asked = app.editor_close_requests(ctx)
    });
    app.apply_editor_close_policy(ctx, asked);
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
    let _ = crate::headless_frame::run_frame(ctx, input, |ui| {
        let ctx = &ui.ctx().clone();
        asked = app.editor_close_requests(ctx)
    });
    asked
}

fn add_effect(app: &mut SlimphonicApp, track: usize) -> Arc<crate::effects::EffectSlot> {
    let path = crate::plugin_library::bundled_clap("slimphonic_wummsgeber", "wummsgeber.clap");
    let info = crate::clap_host::plugins_in_file(&path)
        .unwrap_or_default()
        .into_iter()
        .next()
        .expect("the bundled Wummsgeber");
    let handle = app.tracks[track].track.clone();
    app.add_effect_to_chain(
        &handle.effects,
        &crate::AnyPluginInfo::from_arc(Arc::new(info)),
    );
    handle.effects.snapshot().last().unwrap().clone()
}

#[test]
fn a_click_anywhere_keeps_the_editor_open_and_does_not_destroy_it() {
    let (mut app, ctx) = app_with_layout();
    let idx = app.add_track(InstrumentKind::TriadicSynth);
    let id = app.tracks[idx].id;
    let handle = app.tracks[idx].track.clone();
    let generation = app.tracks[idx].view.editor_generation;
    assert_eq!(app.open_editor_window(), Some(EditorWindow::Instrument(id)));
    for pos in [
        egui::pos2(100.0, 300.0),
        egui::pos2(500.0, 300.0),
        egui::pos2(900.0, 300.0),
        egui::pos2(500.0, 10.0),
    ] {
        click_at(&mut app, &ctx, pos);
        assert_eq!(app.open_editor_window(), Some(EditorWindow::Instrument(id)));
    }
    assert!(Arc::ptr_eq(&app.tracks[idx].track, &handle));
    assert_eq!(app.tracks[idx].view.editor_generation, generation);
}

#[test]
fn a_click_in_the_tracks_pane_keeps_the_editor_open() {
    let (mut app, ctx) = app_with_layout();
    app.add_track(InstrumentKind::TriadicSynth);
    click_at(&mut app, &ctx, egui::pos2(500.0, 300.0));
    assert!(app.open_editor_window().is_some());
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
    app.apply_editor_close_policy(&ctx, true);
    assert!(app.open_editor_window().is_none());
}

#[test]
fn escape_reported_by_the_editor_window_closes_it() {
    let (mut app, ctx) = app_with_layout();
    app.add_track(InstrumentKind::TriadicSynth);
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
    let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
        let ctx = &ui.ctx().clone();
        EditorEscape::report_if_pressed(ctx);
    });
    app.apply_editor_close_policy(&ctx, false);
    assert!(app.open_editor_window().is_none());
}

#[test]
fn opening_a_second_editor_replaces_the_first_across_instruments_and_effects() {
    let (mut app, _ctx) = app_with_layout();
    let a = app.add_track(InstrumentKind::TriadicSynth);
    let b = app.add_track(InstrumentKind::TriadicSynth);
    let (id_a, id_b) = (app.tracks[a].id, app.tracks[b].id);
    assert_eq!(
        app.open_editor_window(),
        Some(EditorWindow::Instrument(id_b))
    );

    let slot = add_effect(&mut app, a);
    app.open_editor(EditorWindow::Effect(slot.id));
    assert_eq!(
        app.open_editor_window(),
        Some(EditorWindow::Effect(slot.id))
    );

    app.open_editor(EditorWindow::Instrument(id_a));
    assert_eq!(
        app.open_editor_window(),
        Some(EditorWindow::Instrument(id_a))
    );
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
    assert!(app.open_editor_window().is_none());
}

/// Escape pressed in one editor viewport, run through `report`, then the policy.
fn escape_in_a_viewport(app: &mut SlimphonicApp, ctx: &egui::Context) {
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
    let _ = crate::headless_frame::run_frame(ctx, input, |ui| {
        let ctx = &ui.ctx().clone();
        EditorEscape::report_if_pressed(ctx);
    });
    app.apply_editor_close_policy(ctx, false);
}

/// A note in a fresh clip, so closing its piano roll does not discard it.
fn clip_with_a_note(app: &mut SlimphonicApp, track: usize, beat: f32) -> u64 {
    let id = app.add_midi_clip_at(track, beat);
    app.midi_library
        .iter_mut()
        .find(|c| c.id == id)
        .unwrap()
        .notes
        .push(crate::midi_clip::MidiNote {
            id: 1,
            note: 60,
            start_beat: 0.0,
            length_beats: 1.0,
            velocity: 100,
            release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
            expressions: Vec::new(),
        });
    id
}

#[test]
fn opening_a_piano_roll_closes_the_instrument_editor_and_the_reverse() {
    let (mut app, _ctx) = app_with_layout();
    let idx = app.add_track(InstrumentKind::TriadicSynth);
    let track_id = app.tracks[idx].id;
    let clip = clip_with_a_note(&mut app, idx, 0.0);
    assert_eq!(
        app.open_editor_window(),
        Some(EditorWindow::PianoRoll(clip))
    );
    assert!(
        !app.tracks[idx].view.show_editor,
        "the instrument editor was hidden"
    );

    app.open_editor(EditorWindow::Instrument(track_id));
    assert_eq!(
        app.open_editor_window(),
        Some(EditorWindow::Instrument(track_id))
    );
    assert!(
        !app.midi_library[0].show_piano_roll,
        "the piano roll closed"
    );
}

#[test]
fn opening_an_automation_editor_closes_a_piano_roll() {
    let (mut app, _ctx) = app_with_layout();
    let idx = app.add_track(InstrumentKind::TriadicSynth);
    let clip = clip_with_a_note(&mut app, idx, 0.0);
    let auto = app.create_automation_clip(4.0);
    assert_eq!(
        app.open_editor_window(),
        Some(EditorWindow::Automation(auto))
    );
    assert!(!app
        .midi_library
        .iter()
        .any(|c| c.id == clip && c.show_piano_roll));

    app.open_editor(EditorWindow::PianoRoll(clip));
    assert_eq!(
        app.open_editor_window(),
        Some(EditorWindow::PianoRoll(clip))
    );
    assert!(!app.automation_library.iter().any(|c| c.show_editor));
}

#[test]
fn a_main_window_focus_change_keeps_a_piano_roll_open() {
    let (mut app, ctx) = app_with_layout();
    let idx = app.add_track(InstrumentKind::TriadicSynth);
    let clip = clip_with_a_note(&mut app, idx, 0.0);
    for focused in [false, true, false, true] {
        let input = egui::RawInput {
            focused,
            ..Default::default()
        };
        let mut asked = false;
        let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
            let ctx = &ui.ctx().clone();
            asked = app.editor_close_requests(ctx)
        });
        app.apply_editor_close_policy(&ctx, asked);
        assert_eq!(
            app.open_editor_window(),
            Some(EditorWindow::PianoRoll(clip))
        );
    }
}

#[test]
fn escape_reported_by_the_piano_roll_closes_it() {
    let (mut app, ctx) = app_with_layout();
    let idx = app.add_track(InstrumentKind::TriadicSynth);
    clip_with_a_note(&mut app, idx, 0.0);
    escape_in_a_viewport(&mut app, &ctx);
    assert!(app.open_editor_window().is_none());
}

#[test]
fn escape_reported_by_the_automation_editor_closes_it() {
    let (mut app, ctx) = app_with_layout();
    let auto = app.create_automation_clip(4.0);
    assert_eq!(
        app.open_editor_window(),
        Some(EditorWindow::Automation(auto))
    );
    escape_in_a_viewport(&mut app, &ctx);
    assert!(app.open_editor_window().is_none());
}

#[test]
fn creating_a_clip_opens_its_piano_roll_through_the_policy() {
    let (mut app, _ctx) = app_with_layout();
    let idx = app.add_track(InstrumentKind::TriadicSynth);
    let slot = add_effect(&mut app, idx);
    app.open_editor(EditorWindow::Effect(slot.id));
    let clip = app.create_midi_clip(Some(idx));
    assert_eq!(
        app.open_editor_window(),
        Some(EditorWindow::PianoRoll(clip))
    );
    assert!(
        !slot.show_editor.load(Ordering::Relaxed),
        "the effect editor was hidden"
    );
}

#[test]
fn a_second_new_clip_closes_and_discards_the_first_empty_one() {
    let (mut app, _ctx) = app_with_layout();
    let idx = app.add_track(InstrumentKind::TriadicSynth);
    let first = app.add_midi_clip_at(idx, 0.0);
    let second = app.add_midi_clip_at(idx, 8.0);
    assert!(app.midi_library.iter().all(|c| c.id != first));
    assert_eq!(
        app.open_editor_window(),
        Some(EditorWindow::PianoRoll(second))
    );
}

/// One frame of the focus retry at `ui_time`; whether it sent Focus to `viewport`.
fn focus_sent(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    ui_time: f64,
    viewport: egui::ViewportId,
) -> bool {
    app.ui_time = ui_time;
    // Real windows, so a command to one is reported (embedded ones have no output).
    ctx.set_embed_viewports(false);
    let output = crate::headless_frame::run_frame(ctx, egui::RawInput::default(), |ui| {
        let ctx = &ui.ctx().clone();
        // The window is drawn before the retry runs, as in `update`.
        ctx.show_viewport_deferred(viewport, egui::ViewportBuilder::default(), |_, _| {});
        app.send_editor_focus(ctx);
    });
    output
        .viewport_output
        .get(&viewport)
        .is_some_and(|v| v.commands.contains(&egui::ViewportCommand::Focus))
}

fn assert_focus_retry_runs_then_stops(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    window: EditorWindow,
) {
    app.ui_time = 10.0;
    app.open_editor(window);
    let viewport = app.editor_viewport(window).expect("the window is open");
    assert!(
        focus_sent(app, ctx, 10.0, viewport),
        "{window:?}: opening frame"
    );
    assert!(
        focus_sent(app, ctx, 10.2, viewport),
        "{window:?}: still retrying"
    );
    let past = 10.0 + crate::VIEWPORT_FOCUS_RETRY_SECS;
    assert!(!focus_sent(app, ctx, past, viewport), "{window:?}: stops");
    assert!(app.editor_focus.is_none(), "{window:?}: the retry is spent");
    assert!(
        !focus_sent(app, ctx, past + 0.1, viewport),
        "{window:?}: stays stopped"
    );
}

#[test]
fn opening_any_editor_sends_focus_for_the_retry_window_and_then_stops() {
    let (mut app, ctx) = app_with_layout();
    let idx = app.add_track(InstrumentKind::TriadicSynth);
    let track_id = app.tracks[idx].id;
    let slot = add_effect(&mut app, idx);
    let clip = clip_with_a_note(&mut app, idx, 0.0);
    let auto = app.create_automation_clip(4.0);
    let bus = app.add_track(InstrumentKind::Bus);
    let bus_id = app.tracks[bus].id;
    for window in [
        EditorWindow::Instrument(track_id),
        EditorWindow::Effect(slot.id),
        EditorWindow::PianoRoll(clip),
        EditorWindow::Automation(auto),
        EditorWindow::Bus(bus_id),
    ] {
        assert_focus_retry_runs_then_stops(&mut app, &ctx, window);
    }
}

#[test]
fn opening_another_editor_moves_the_focus_retry_to_it() {
    let (mut app, ctx) = app_with_layout();
    let a = app.add_track(InstrumentKind::TriadicSynth);
    let slot = add_effect(&mut app, a);
    let track_id = app.tracks[a].id;
    app.ui_time = 5.0;
    app.open_editor(EditorWindow::Instrument(track_id));
    let instrument = app
        .editor_viewport(EditorWindow::Instrument(track_id))
        .unwrap();
    app.open_editor(EditorWindow::Effect(slot.id));
    let effect = app.editor_viewport(EditorWindow::Effect(slot.id)).unwrap();
    assert!(focus_sent(&mut app, &ctx, 5.1, effect));
    assert!(
        !focus_sent(&mut app, &ctx, 5.2, instrument),
        "the closed one is not asked"
    );
}

#[test]
fn a_closed_editor_ends_its_focus_retry() {
    let (mut app, ctx) = app_with_layout();
    let a = app.add_track(InstrumentKind::TriadicSynth);
    let track_id = app.tracks[a].id;
    app.open_editor(EditorWindow::Instrument(track_id));
    let viewport = app
        .editor_viewport(EditorWindow::Instrument(track_id))
        .unwrap();
    app.close_editor();
    assert!(!focus_sent(&mut app, &ctx, 0.1, viewport));
    assert!(app.editor_focus.is_none());
}
