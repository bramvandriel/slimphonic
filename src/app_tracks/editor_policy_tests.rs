//! The editor-window rule: at most one open beside the pinned ones, of any kind, and it stays
//! open until Escape or another editor opening. No click and no focus change closes it.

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
fn an_edited_note_rings_and_closing_the_editor_releases_it() {
    use crate::live_events::LiveEvent;
    let (mut app, ctx) = app_with_layout();
    let idx = app.add_track(InstrumentKind::TriadicSynth);
    let clip = clip_with_a_note(&mut app, idx, 0.0);
    app.midi_library[0].selected_notes = [1].into_iter().collect();
    let handle = app.tracks[idx].track.clone();
    let frame = |app: &mut SlimphonicApp, events| {
        let input = egui::RawInput {
            events,
            ..Default::default()
        };
        let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
            app.draw_piano_roll_windows(&ui.ctx().clone())
        });
    };
    frame(&mut app, Vec::new());
    let up = egui::Event::Key {
        key: egui::Key::ArrowUp,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    frame(&mut app, vec![up]);
    let on = handle.pop_live_event();
    assert!(
        matches!(on, Some(LiveEvent::NoteOn { note: 61, .. })),
        "{on:?}"
    );
    app.close_piano_roll(clip);
    frame(&mut app, Vec::new());
    let off = handle.pop_live_event();
    assert!(
        matches!(off, Some(LiveEvent::NoteOff { note: 61, .. })),
        "{off:?}"
    );
}

#[test]
fn cloning_or_consolidating_midi_clips_opens_no_editor() {
    type Step = fn(&mut SlimphonicApp, usize, u64);
    let steps: [(&str, Step); 3] = [
        ("Clone in the Browser", |app, _, clip| {
            app.clone_midi_clip(clip)
        }),
        ("Clone in the clip menu", |app, idx, _| {
            let id = app.tracks[idx].midi_instances[0].id;
            let owner = crate::lane_owner::LaneOwner::Track(idx);
            app.clone_placed_clip(&owner, crate::ClipKind::Midi, id)
        }),
        ("Ctrl+J", |app, idx, _| {
            let track = app.tracks[idx].id;
            let picked = app.tracks[idx].midi_instances.iter().map(|i| {
                let kind = crate::ClipKind::Midi;
                crate::app_clips::SelectedClipInstance::on_track(track, kind, i.id)
            });
            let picked = picked.collect();
            app.clip_selection.replace(picked);
            assert!(app.consolidate_selected_clips());
        }),
    ];
    for (name, step) in steps {
        let (mut app, _ctx) = app_with_layout();
        let idx = app.add_track(InstrumentKind::TriadicSynth);
        let clip = clip_with_a_note(&mut app, idx, 0.0);
        app.create_midi_instance(idx, clip, 8.0);
        app.close_editor();
        let clips = app.midi_library.len();
        step(&mut app, idx, clip);
        assert_eq!(app.midi_library.len(), clips + 1, "{name}");
        assert_eq!(app.open_editor_windows(), [], "{name}");
    }
}

#[test]
fn a_stray_second_piano_roll_flag_closes_when_the_editor_is_drawn() {
    let (mut app, ctx) = app_with_layout();
    let idx = app.add_track(InstrumentKind::TriadicSynth);
    let first = clip_with_a_note(&mut app, idx, 0.0);
    clip_with_a_note(&mut app, idx, 8.0);
    for clip in &mut app.midi_library {
        clip.show_piano_roll = true;
    }
    let _ = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| {
        app.draw_piano_roll_windows(&ui.ctx().clone())
    });
    assert_eq!(app.open_editor_windows(), [EditorWindow::PianoRoll(first)]);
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

fn pin(app: &mut SlimphonicApp, window: EditorWindow) {
    app.open_editor(window);
    app.editor_pins.set(window, true);
}

#[test]
fn a_pinned_window_survives_opening_another_editor() {
    let (mut app, _ctx) = app_with_layout();
    let a = app.add_track(InstrumentKind::TriadicSynth);
    let b = app.add_track(InstrumentKind::TriadicSynth);
    let (id_a, id_b) = (app.tracks[a].id, app.tracks[b].id);
    pin(&mut app, EditorWindow::Instrument(id_a));
    app.open_editor(EditorWindow::Instrument(id_b));
    assert!(app.tracks[a].view.show_editor && app.tracks[b].view.show_editor);
    let slot = add_effect(&mut app, a);
    app.open_editor(EditorWindow::Effect(slot.id));
    assert!(app.tracks[a].view.show_editor, "still there");
    assert!(
        !app.tracks[b].view.show_editor,
        "an unpinned one is replaced"
    );
}

#[test]
fn a_pinned_window_survives_escape() {
    let (mut app, ctx) = app_with_layout();
    let a = app.add_track(InstrumentKind::TriadicSynth);
    let id = app.tracks[a].id;
    pin(&mut app, EditorWindow::Instrument(id));
    app.apply_editor_close_policy(&ctx, true);
    assert_eq!(app.open_editor_window(), Some(EditorWindow::Instrument(id)));
    assert!(app.editor_pins.is_pinned(EditorWindow::Instrument(id)));
}

#[test]
fn the_close_button_unpins_first_and_closes_second_focusing_the_main_window() {
    let (mut app, ctx) = app_with_layout();
    crate::headless_frame::draw_viewports_in_the_frame(&ctx);
    let a = app.add_track(InstrumentKind::TriadicSynth);
    let slot = add_effect(&mut app, a);
    let mut time = 0.0;
    let mut frame = |app: &mut SlimphonicApp, close: bool| {
        time += 0.05;
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1400.0, 900.0),
            )),
            time: Some(time),
            ..Default::default()
        };
        if close {
            let root = input.viewports.entry(egui::ViewportId::ROOT).or_default();
            root.events.push(egui::ViewportEvent::Close);
        }
        let output = crate::headless_frame::run_frame(&ctx, input, |ui| {
            let ctx = &ui.ctx().clone();
            app.draw_instrument_windows(ctx);
            let _ = app.draw_effect_windows(ctx);
            app.apply_editor_close_policy(ctx, false);
        });
        let focused = |id: &egui::ViewportId| {
            let commands = &output.viewport_output[id].commands;
            commands.contains(&egui::ViewportCommand::Focus)
        };
        let root = egui::ViewportId::ROOT;
        let others = output.viewport_output.keys().filter(|id| **id != root);
        assert_eq!(others.filter(|id| focused(id)).count(), 0);
        focused(&root)
    };
    let escape = || ctx.data_mut(|d| d.insert_temp(EditorEscape::id(), true));
    let instrument = EditorWindow::Instrument(app.tracks[a].id);
    for window in [instrument, EditorWindow::Effect(slot.id)] {
        pin(&mut app, window);
        escape();
        assert!(!frame(&mut app, false), "{window:?}: pinned, it stays");
        assert!(!frame(&mut app, true), "{window:?}: only unpinned");
        assert_eq!(app.open_editor_window(), Some(window), "the window stays");
        assert!(!app.editor_pins.is_pinned(window), "the toggle went dark");
        assert!(frame(&mut app, true), "{window:?}: the main window's focus");
        assert!(app.open_editor_window().is_none());
        app.open_editor(window);
        escape();
        assert!(frame(&mut app, false), "{window:?}: Escape too");
    }
    // Beside a pinned window that stays open the main window gets the focus all the same.
    let effect = EditorWindow::Effect(slot.id);
    for (window, pinned) in [(instrument, effect), (effect, instrument)] {
        for by_escape in [false, true] {
            app.close_all_editors();
            pin(&mut app, pinned);
            app.open_editor(window);
            if by_escape {
                escape();
            }
            assert!(frame(&mut app, !by_escape), "{window:?} {by_escape}");
            assert_eq!(app.open_editor_windows(), [pinned], "{by_escape}");
        }
    }
}

#[test]
fn a_new_project_closes_a_pinned_window() {
    let (mut app, ctx) = app_with_layout();
    let a = app.add_track(InstrumentKind::TriadicSynth);
    let window = EditorWindow::Instrument(app.tracks[a].id);
    pin(&mut app, window);
    app.reset_to_blank_project();
    app.apply_editor_close_policy(&ctx, false);
    assert!(app.open_editor_window().is_none());
    assert!(!app.editor_pins.any());
}

#[test]
fn opening_a_project_closes_a_pinned_window() {
    let (mut app, ctx) = app_with_layout();
    let dir = test_tmp::TestDir::new("slim_pin_open");
    app.save_project_as(dir.join("song")).unwrap();
    let a = app.add_track(InstrumentKind::TriadicSynth);
    let window = EditorWindow::Instrument(app.tracks[a].id);
    pin(&mut app, window);
    app.open_project(dir.join("song")).unwrap();
    app.apply_editor_close_policy(&ctx, false);
    assert!(app.open_editor_window().is_none());
    assert!(!app.editor_pins.any());
}

#[test]
fn a_render_closes_a_pinned_window_and_forgets_its_pin() {
    let (mut app, ctx) = app_with_layout();
    let a = app.add_track(InstrumentKind::TriadicSynth);
    let window = EditorWindow::Instrument(app.tracks[a].id);
    pin(&mut app, window);
    app.close_editors_for_render();
    app.apply_editor_close_policy(&ctx, false);
    assert!(
        app.open_editor_window().is_none(),
        "closed, and it stays closed"
    );
    assert!(!app.editor_pins.is_pinned(window), "no longer pinned");
}

#[test]
fn the_piano_roll_leaves_a_pinned_window_open() {
    let (mut app, _ctx) = app_with_layout();
    let a = app.add_track(InstrumentKind::TriadicSynth);
    let window = EditorWindow::Instrument(app.tracks[a].id);
    pin(&mut app, window);
    let clip = clip_with_a_note(&mut app, a, 0.0);
    assert!(app.tracks[a].view.show_editor, "the pinned window");
    assert!(app
        .midi_library
        .iter()
        .any(|c| c.id == clip && c.show_piano_roll));
}

#[test]
fn two_windows_can_be_pinned() {
    let (mut app, _ctx) = app_with_layout();
    let a = app.add_track(InstrumentKind::TriadicSynth);
    let b = app.add_track(InstrumentKind::TriadicSynth);
    let (id_a, id_b) = (app.tracks[a].id, app.tracks[b].id);
    pin(&mut app, EditorWindow::Instrument(id_a));
    pin(&mut app, EditorWindow::Instrument(id_b));
    assert_eq!(app.open_editor_windows().len(), 2);
}

#[test]
fn deleting_the_slot_closes_its_pinned_window() {
    let (mut app, ctx) = app_with_layout();
    let a = app.add_track(InstrumentKind::TriadicSynth);
    let slot = add_effect(&mut app, a);
    pin(&mut app, EditorWindow::Effect(slot.id));
    let chain = crate::EffectChainId::track(app.tracks[a].id, crate::effects::EffectRole::Audio);
    app.remove_effect(chain, slot.id);
    app.apply_editor_close_policy(&ctx, false);
    assert!(!slot.show_editor.load(Ordering::Relaxed));
    assert!(!app.editor_pins.any());
}

#[test]
fn deleting_the_track_closes_its_pinned_window() {
    let (mut app, ctx) = app_with_layout();
    let a = app.add_track(InstrumentKind::TriadicSynth);
    let window = EditorWindow::Instrument(app.tracks[a].id);
    pin(&mut app, window);
    app.remove_track(a);
    app.apply_editor_close_policy(&ctx, false);
    assert!(app.open_editor_window().is_none());
    assert!(!app.editor_pins.any());
}

#[test]
fn a_pin_is_not_saved() {
    let (mut app, ctx) = app_with_layout();
    let dir = test_tmp::TestDir::new("slim_pin_saved");
    let a = app.add_track(InstrumentKind::TriadicSynth);
    let window = EditorWindow::Instrument(app.tracks[a].id);
    pin(&mut app, window);
    app.save_project_as(dir.join("song")).unwrap();
    let text = std::fs::read_to_string(dir.join("song/song.json")).unwrap();
    assert!(!text.to_lowercase().contains("pin"), "nothing in the file");
    app.open_project(dir.join("song")).unwrap();
    app.apply_editor_close_policy(&ctx, false);
    assert!(!app.editor_pins.any());
    assert!(app.open_editor_window().is_none());
}
