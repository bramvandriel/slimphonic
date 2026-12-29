//! A plugin GUI hidden for `GUI_DESTROY_AFTER_HIDDEN_SECS` is destroyed
//! (`SlimphonicApp::destroy_long_hidden_editors`): one per call, never one
//! still showing or one the user may still be dropping onto or looking at,
//! and the next open builds a new one. The embedded window itself needs an X
//! server, so these tests stand in for the editor's draw with the
//! `NativeGui` calls it makes and set the hidden clock directly.

use super::*;
use crate::clap_host::fake_plugin::{fake_effect, fake_instrument, FakeState};
use crate::plugin_gui::NativeGui;
use crate::{DragPayload, WrapperTab};

const FAKE_KEY: &str = "clap:com.slimphonic.fake";

fn fake_source() -> PluginSource {
    PluginSource::Clap {
        path: "/nowhere/fake.clap".into(),
        plugin_id: "com.slimphonic.fake".to_string(),
    }
}

/// The fake CLAP plugin with a GUI that docks (or, `embeddable` off, only
/// floats).
fn gui_fake(embeddable: bool) -> Arc<FakeState> {
    let state = Arc::new(FakeState::default());
    state.answers.lock_ignore_poison().push(c"clap.gui");
    state.gui_embeddable.store(embeddable, Ordering::Relaxed);
    state
}

/// A track playing the fake as its instrument.
fn track_with_fake(app: &mut SlimphonicApp, state: &Arc<FakeState>) -> usize {
    let idx = app.add_track(InstrumentKind::Sampler);
    let (instrument, controls) = fake_instrument(state.clone(), "Fake", 256);
    let track = &mut app.tracks[idx];
    track.reset_editor_for_new_instrument();
    track.track.set_instrument(Some(instrument));
    track.slot = InstrumentSlot::Plugin(Arc::new(InstrumentHandle {
        source: fake_source(),
        display_name: "Fake".to_string(),
        controls,
        sample_path: Mutex::new(None),
        bar: Default::default(),
    }));
    idx
}

/// An effect slot around `processor`, on a new Bus track's chain.
fn slot_on_bus(
    app: &mut SlimphonicApp,
    source: PluginSource,
    processor: Box<dyn effects::Effect>,
    controls: Vec<effects::EffectControl>,
) -> Arc<effects::EffectSlot> {
    let slot = effects::EffectSlot::new("Fake".to_string(), source, controls, processor, None);
    let idx = app.add_track(InstrumentKind::Bus);
    app.tracks[idx]
        .track
        .effects
        .edit(|chain| chain.push(slot.clone()));
    slot
}

/// What the editor's Native tab does on its first frame: create, embed.
fn open_gui(gui: &mut dyn NativeGui) {
    assert!(gui.supported());
    assert!(gui.create(1.0).is_some());
    assert!(gui.embed(1));
}

fn gui_calls(state: &FakeState) -> Vec<String> {
    state.take_gui_calls()
}

#[test]
fn destroy_long_hidden_editors_waits_out_the_clock() {
    let mut app = SlimphonicApp::for_test();
    let idx = app.add_track(InstrumentKind::Sampler);
    app.tracks[idx].view.gui_hidden_since = Some(100.0);

    app.destroy_long_hidden_editors(100.0 + GUI_DESTROY_AFTER_HIDDEN_SECS - 1.0);
    assert!(
        app.tracks[idx].view.gui_hidden_since.is_some(),
        "not destroyed yet"
    );
    assert!(app.any_gui_destroyed_at.is_none());

    let now = 100.0 + GUI_DESTROY_AFTER_HIDDEN_SECS;
    app.destroy_long_hidden_editors(now);
    assert!(
        app.tracks[idx].view.gui_hidden_since.is_none(),
        "close_editor clears it"
    );
    assert_eq!(
        app.any_gui_destroyed_at,
        Some(now),
        "the recreate cooldown starts"
    );
}

#[test]
fn destroy_long_hidden_editors_only_destroys_one_per_call() {
    let mut app = SlimphonicApp::for_test();
    let a = app.add_track(InstrumentKind::Sampler);
    let b = app.add_track(InstrumentKind::TriadicSynth);
    app.tracks[a].view.show_editor = false;
    app.tracks[b].view.show_editor = false;
    app.tracks[a].view.gui_hidden_since = Some(100.0);
    app.tracks[b].view.gui_hidden_since = Some(100.0);

    let now = 100.0 + GUI_DESTROY_AFTER_HIDDEN_SECS;
    app.destroy_long_hidden_editors(now);
    let waiting = [a, b]
        .iter()
        .filter(|&&i| app.tracks[i].view.gui_hidden_since.is_some())
        .count();
    assert_eq!(waiting, 1, "one destroyed, the other waits its turn");
    app.destroy_long_hidden_editors(now + 0.016);
    assert!([a, b]
        .iter()
        .all(|&i| app.tracks[i].view.gui_hidden_since.is_none()));
}

#[test]
fn destroy_long_hidden_editors_leaves_a_never_hidden_editor_alone() {
    let mut app = SlimphonicApp::for_test();
    let idx = app.add_track(InstrumentKind::Sampler);
    assert!(app.tracks[idx].view.gui_hidden_since.is_none());
    app.destroy_long_hidden_editors(1000.0);
    assert!(app.any_gui_destroyed_at.is_none());
}

/// A CLAP instrument's hidden GUI is destroyed through the real teardown,
/// while the editor's choices stay (the Native tab, the same viewport), the
/// project stays saved, and reopening creates a new GUI.
#[test]
fn a_destroyed_clap_instrument_gui_is_created_anew_on_reopen() {
    let state = gui_fake(true);
    let mut app = SlimphonicApp::for_test();
    let idx = track_with_fake(&mut app, &state);
    app.save.home = crate::app_state::ProjectHome::Saved(std::env::temp_dir());
    let id = app.tracks[idx].id;
    app.open_editor(EditorWindow::Instrument(id));
    app.tracks[idx].view.wrapper_tab = Some(WrapperTab::Native);
    app.tracks[idx].track.with_native_gui_mut(open_gui);
    assert_eq!(
        gui_calls(&state),
        ["create embedded", "scale", "set_parent", "show"]
    );
    app.mark_saved();

    app.ui_time = 10.0;
    app.close_editor();
    // The editor's own hide stamps this with an embedded window open.
    app.tracks[idx].view.gui_hidden_since = Some(10.0);
    assert_eq!(gui_calls(&state), ["hide"]);
    let viewport = app.tracks[idx].editor_viewport_id();

    app.destroy_long_hidden_editors(10.0 + GUI_DESTROY_AFTER_HIDDEN_SECS);
    assert_eq!(gui_calls(&state), ["destroy"]);
    let track = &app.tracks[idx];
    assert!(track.view.embedded_gui.is_none() && track.view.gui_hidden_since.is_none());
    assert!(!track.view.show_editor);
    assert_eq!(track.view.wrapper_tab, Some(WrapperTab::Native), "tab kept");
    assert_eq!(track.editor_viewport_id(), viewport, "same window id");
    assert!(app.any_gui_destroyed_at.is_some());
    assert!(!app.has_unsaved_work(), "a destroy is no edit");

    app.open_editor(EditorWindow::Instrument(id));
    app.tracks[idx].track.with_native_gui_mut(open_gui);
    assert_eq!(
        gui_calls(&state),
        ["create embedded", "scale", "set_parent", "show"],
        "a new GUI, not a re-show"
    );
}

#[test]
fn a_ui_scale_pick_closes_every_window_destroys_every_gui_and_forgets_the_places() {
    let (instrument, effect) = (gui_fake(true), gui_fake(true));
    let mut app = SlimphonicApp::for_test();
    let idx = track_with_fake(&mut app, &instrument);
    let (processor, controls) = fake_effect(effect.clone(), "Fake");
    let slot = slot_on_bus(&mut app, fake_source(), processor, controls);
    let window = EditorWindow::Instrument(app.tracks[idx].id);
    app.open_editor(window);
    app.editor_pins.set(window, true);
    app.open_plugin_manager();
    app.tracks[idx].track.with_native_gui_mut(open_gui);
    slot.with_native_gui_mut(open_gui);
    let places = app.window_placements.remembered_mut();
    places.insert(window, egui::Pos2::ZERO);
    gui_calls(&instrument);
    gui_calls(&effect);

    let ctx = egui::Context::default();
    app.set_ui_scale(&ctx, 150);
    // egui applies a zoom at the next pass.
    let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |_| {});
    assert_eq!(ctx.zoom_factor(), 1.5);

    assert!(app.open_editor_windows().is_empty());
    assert!(app.web_tab.manager.is_none());
    assert!(app.window_placements.remembered_mut().is_empty());
    for state in [instrument, effect] {
        assert_eq!(gui_calls(&state).pop().as_deref(), Some("destroy"));
    }
}

/// The same for a CLAP effect slot.
#[test]
fn a_destroyed_clap_effect_gui_is_created_anew_on_reopen() {
    let state = gui_fake(true);
    let mut app = SlimphonicApp::for_test();
    let (processor, controls) = fake_effect(state.clone(), "Fake");
    let slot = slot_on_bus(&mut app, fake_source(), processor, controls);
    app.open_editor(EditorWindow::Effect(slot.id));
    slot.with_native_gui_mut(open_gui);
    gui_calls(&state);
    app.ui_time = 5.0;
    app.close_editor();
    *slot.gui_hidden_since.lock_ignore_poison() = Some(5.0);
    assert_eq!(gui_calls(&state), ["hide"]);

    app.destroy_long_hidden_editors(5.0 + GUI_DESTROY_AFTER_HIDDEN_SECS);
    assert_eq!(gui_calls(&state), ["destroy"]);
    assert!(slot.gui_hidden_since.lock_ignore_poison().is_none());
    assert!(slot.embedded_gui.lock_ignore_poison().is_none());

    app.open_editor(EditorWindow::Effect(slot.id));
    slot.with_native_gui_mut(open_gui);
    assert_eq!(
        gui_calls(&state),
        ["create embedded", "scale", "set_parent", "show"]
    );
}

/// A VST3 effect's hidden view is released (`removed`, then a new
/// `createView` on reopen).
#[test]
fn a_destroyed_vst3_view_is_created_anew_on_reopen() {
    let (processor, controls, log) =
        crate::vst3_host::fake_plugin::fake_effect_with_view((400, 300));
    let mut app = SlimphonicApp::for_test();
    let source = PluginSource::Vst3 {
        so_path: "/nowhere/fake.vst3".into(),
        class_id: [1; 16],
    };
    let slot = slot_on_bus(&mut app, source, processor, controls);
    app.open_editor(EditorWindow::Effect(slot.id));
    slot.with_native_gui_mut(open_gui);
    let created = |log: &crate::vst3_host::fake_plugin::FakeVst3Log| {
        log.view_calls()
            .iter()
            .filter(|c| *c == "controller.createView")
            .count()
    };
    assert_eq!(created(&log), 1);
    app.ui_time = 5.0;
    app.close_editor();
    *slot.gui_hidden_since.lock_ignore_poison() = Some(5.0);

    app.destroy_long_hidden_editors(5.0 + GUI_DESTROY_AFTER_HIDDEN_SECS);
    let calls = log.view_calls();
    assert!(calls.contains(&"view.removed".to_string()), "{calls:?}");
    assert!(slot.gui_hidden_since.lock_ignore_poison().is_none());

    app.open_editor(EditorWindow::Effect(slot.id));
    slot.with_native_gui_mut(open_gui);
    assert_eq!(created(&log), 2, "{:?}", log.view_calls());
    let calls = log.view_calls();
    let removed = calls.iter().position(|c| c == "view.removed").unwrap();
    let reattached = calls.iter().rposition(|c| c == "view.attached").unwrap();
    assert!(removed < reattached, "{calls:?}");
}

/// Kept alive, the clock still running: while its window is open (the
/// Generic tab hides the GUI, but the open wrapper still asks it for its
/// size), while an app drag is in flight, while the plugin's own window is
/// open, and for a plugin on the opt-out list.
#[test]
fn a_hidden_gui_waits_while_shown_dragged_onto_external_or_opted_out() {
    let state = gui_fake(true);
    let mut app = SlimphonicApp::for_test();
    let idx = track_with_fake(&mut app, &state);
    let id = app.tracks[idx].id;
    app.tracks[idx].track.with_native_gui_mut(open_gui);
    gui_calls(&state);
    let late = 1.0 + GUI_DESTROY_AFTER_HIDDEN_SECS;

    // Its window open on the Generic tab.
    app.open_editor(EditorWindow::Instrument(id));
    app.tracks[idx].view.wrapper_tab = Some(WrapperTab::Generic);
    app.tracks[idx].view.gui_hidden_since = Some(1.0);
    app.destroy_long_hidden_editors(late);
    assert!(
        app.tracks[idx].view.gui_hidden_since.is_some(),
        "window open"
    );

    // Closed, but a drag is in flight.
    app.close_editor();
    app.dragging = Some(DragPayload::Wav("/nowhere/a.wav".into()));
    app.destroy_long_hidden_editors(late);
    assert!(app.tracks[idx].view.gui_hidden_since.is_some(), "dragging");
    app.dragging = None;

    // On the opt-out list.
    app.destroy_long_hidden_editors_except(late, &[FAKE_KEY]);
    assert!(app.tracks[idx].view.gui_hidden_since.is_some(), "opted out");
    assert!(
        !gui_calls(&state).contains(&"destroy".to_string()),
        "nothing destroyed while waiting"
    );
    assert!(app.any_gui_destroyed_at.is_none());

    // Then nothing in the way.
    app.destroy_long_hidden_editors(late);
    assert_eq!(gui_calls(&state), ["destroy"]);
}

/// A floating-only GUI the user opened stays: the wrapper closing hides
/// its window but the user still has it open.
#[test]
fn an_open_external_window_is_never_destroyed() {
    let state = gui_fake(false);
    let mut app = SlimphonicApp::for_test();
    let (processor, controls) = fake_effect(state.clone(), "Fake");
    let slot = slot_on_bus(&mut app, fake_source(), processor, controls);
    app.open_editor(EditorWindow::Effect(slot.id));
    assert!(slot
        .with_native_gui_mut(|gui| gui.set_external_window_visible(true, "Fake", 1.0))
        .unwrap());
    app.close_editor();
    *slot.gui_hidden_since.lock_ignore_poison() = Some(1.0);
    gui_calls(&state);

    app.destroy_long_hidden_editors(1.0 + GUI_DESTROY_AFTER_HIDDEN_SECS);
    assert!(gui_calls(&state).is_empty());
    assert!(slot.gui_hidden_since.lock_ignore_poison().is_some());
}

#[test]
fn the_opt_out_list_matches_by_plugin_key() {
    let clap = fake_source();
    assert!(keeps_hidden_editor_alive(Some(&clap), &[FAKE_KEY]));
    assert!(!keeps_hidden_editor_alive(Some(&clap), &["clap:other"]));
    assert!(!keeps_hidden_editor_alive(None, &[FAKE_KEY]));
    assert!(!keeps_hidden_editor_alive(
        Some(&clap),
        KEEP_HIDDEN_EDITORS_ALIVE
    ));
}

#[test]
pub(crate) fn hide_editor_is_a_no_op_when_there_was_never_a_native_gui_to_hide() {
    // The Sampler has no `clap.gui`: hiding must not panic or start the
    // destroy clock.
    let ctx = egui::Context::default();
    let mut app = SlimphonicApp::new(ctx, None, None);
    let idx = app.add_track(InstrumentKind::Sampler);
    app.tracks[idx].hide_editor(42.0);
    assert!(app.tracks[idx].view.embedded_gui.is_none());
    assert!(!app.tracks[idx].view.show_editor);
    assert!(
        app.tracks[idx].view.gui_hidden_since.is_none(),
        "nothing hidden, no clock"
    );
}
