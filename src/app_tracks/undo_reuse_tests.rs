use super::*;
use crate::app_samples::sample_clip_instance_tests::temp_wav;

fn triadic_path() -> std::path::PathBuf {
    crate::bundled_triadic_synth_path()
}

fn add_triadic(app: &mut SlimphonicApp) -> usize {
    app.add_track_with_clap_plugin(
        &triadic_path(),
        crate::BUNDLED_TRIADIC_SYNTH_ID,
        "Slim Triadic Synth",
    )
}

fn clap_handle(app: &SlimphonicApp, idx: usize) -> Arc<InstrumentHandle> {
    match &app.tracks[idx].slot {
        InstrumentSlot::Plugin(handle) => handle.clone(),
        _ => panic!("track {idx} has no CLAP instrument"),
    }
}

#[test]
fn undoing_a_clip_move_keeps_every_instrument_and_its_editor_state() {
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    let clip = app.create_kept_midi_clip(None);
    let a = add_triadic(&mut app);
    let b = add_triadic(&mut app);
    // Picking B opened its editor and hid A's.
    assert!(!app.tracks[a].view.show_editor && app.tracks[b].view.show_editor);
    app.create_midi_instance(a, clip, 0.0);
    let inst = app.tracks[a].midi_instances[0].id;
    let control = clap_handle(&app, a).controls[0].clone();
    control.value.set(0.25);
    let handles: Vec<_> = app.tracks.iter().map(|t| t.track.clone()).collect();
    let slots: Vec<_> = (0..2).map(|i| clap_handle(&app, i)).collect();

    app.move_midi_instance(a, inst, a, 8.0, false);
    control.value.set(0.75);
    app.undo();

    assert_eq!(app.tracks[a].midi_instances[0].start_beat, 0.0);
    for i in 0..2 {
        assert!(
            Arc::ptr_eq(&app.tracks[i].track, &handles[i]),
            "track {i} kept"
        );
        assert!(
            Arc::ptr_eq(&clap_handle(&app, i), &slots[i]),
            "instrument {i} kept"
        );
    }
    assert!(
        !app.tracks[a].view.show_editor,
        "a hidden editor stays hidden"
    );
    assert!(app.tracks[b].view.show_editor, "an open editor stays open");
    assert_eq!(
        control.value.get(),
        0.75,
        "a knob changed since belongs to its editor's undo, not the app's"
    );

    app.redo();
    assert_eq!(app.tracks[a].midi_instances[0].start_beat, 8.0);
    for i in 0..2 {
        assert!(Arc::ptr_eq(&app.tracks[i].track, &handles[i]));
        assert!(Arc::ptr_eq(&clap_handle(&app, i), &slots[i]));
    }
    assert!(!app.tracks[a].view.show_editor && app.tracks[b].view.show_editor);
    assert_eq!(control.value.get(), 0.75);
}

/// Each instrument editor window has its own parameter undo: undoing
/// in one synth's window leaves another synth, and the app's own
/// undo stack, alone; and an app undo leaves the knob alone.
#[test]
fn a_synth_windows_undo_touches_only_its_own_instrument() {
    use crate::param_undo::{GestureInput, ParamUndo};
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    let a = add_triadic(&mut app);
    let b = add_triadic(&mut app);
    let (ha, hb) = (clap_handle(&app, a), clap_handle(&app, b));
    let app_undo_depth = app.app_undo_stack.len();
    let up = GestureInput::default();
    for (idx, handle, value) in [(a, &ha, 0.3), (b, &hb, 0.6)] {
        let track = &mut app.tracks[idx];
        track.view.param_undo.bind(&handle.controls);
        let before = ParamUndo::snapshot(&handle.controls);
        crate::parameters::apply_user_edit(&handle.controls[0], value);
        track.view.param_undo.observe(&before, &handle.controls, up);
    }
    let start_b = ParamUndo::snapshot(&hb.controls);

    assert!(app.tracks[a].view.param_undo.undo(&ha.controls, None));
    assert_ne!(ha.controls[0].value.get(), 0.3, "A's knob went back");
    assert_eq!(ParamUndo::snapshot(&hb.controls), start_b, "B untouched");
    assert_eq!(app.app_undo_stack.len(), app_undo_depth);

    // A structural edit and its app undo leave both knobs as they are.
    let a_now = ha.controls[0].value.get();
    app.add_track(InstrumentKind::Sampler);
    app.undo();
    assert_eq!(ha.controls[0].value.get(), a_now);
    assert_eq!(hb.controls[0].value.get(), 0.6);
    assert!(app.tracks[b].view.param_undo.can_undo(), "B's history kept");
}

/// An editor-window undo and redo reach the plugin itself, the way a
/// knob turn does.
#[test]
fn a_synth_window_undo_and_redo_reach_the_plugin() {
    use crate::param_undo::{GestureInput, ParamUndo};
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    let idx = add_triadic(&mut app);
    let handle = clap_handle(&app, idx);
    let control = &handle.controls[0];
    let original = control.value.get();
    let edited = control.min() + (control.max() - control.min()) * 0.37;
    assert!((edited - original).abs() > 1e-3, "a real change");
    let plugin_value = |app: &SlimphonicApp| {
        let track = &app.tracks[idx].track;
        track
            .save_instrument_state(None)
            .and_then(crate::plugin_source::SavedPluginState::into_clap);
        track
            .with_clap_main_thread(|m| m.live_param_value(0))
            .flatten()
            .expect("the plugin reads its param")
    };

    let undo = &mut app.tracks[idx].view.param_undo;
    undo.bind(&handle.controls);
    let before = ParamUndo::snapshot(&handle.controls);
    crate::parameters::apply_user_edit(control, edited);
    undo.observe(&before, &handle.controls, GestureInput::default());
    assert!((plugin_value(&app) - edited).abs() < 1e-4);

    assert!(app.tracks[idx].view.param_undo.undo(&handle.controls, None));
    assert!(
        (plugin_value(&app) - original).abs() < 1e-4,
        "undo reached it"
    );
    assert!(app.tracks[idx].view.param_undo.redo(&handle.controls, None));
    assert!(
        (plugin_value(&app) - edited).abs() < 1e-4,
        "redo reached it"
    );
}

/// Replacing the instrument starts its window's undo history afresh.
#[test]
fn a_replaced_instrument_starts_an_empty_param_history() {
    use crate::param_undo::{GestureInput, ParamUndo};
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    let idx = add_triadic(&mut app);
    let handle = clap_handle(&app, idx);
    let undo = &mut app.tracks[idx].view.param_undo;
    undo.bind(&handle.controls);
    let before = ParamUndo::snapshot(&handle.controls);
    crate::parameters::apply_user_edit(&handle.controls[0], 0.4);
    undo.observe(&before, &handle.controls, GestureInput::default());
    assert!(undo.can_undo());

    app.change_instrument_to_clap_plugin(
        idx,
        &triadic_path(),
        crate::BUNDLED_TRIADIC_SYNTH_ID,
        "Slim Triadic Synth",
    );
    let fresh = clap_handle(&app, idx);
    let undo = &mut app.tracks[idx].view.param_undo;
    undo.bind(&fresh.controls);
    assert!(!undo.can_undo());
}

#[test]
fn undoing_an_added_track_removes_only_it_and_redo_never_opens_its_editor() {
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    let a = add_triadic(&mut app);
    let kept = app.tracks[a].track.clone();
    let kept_slot = clap_handle(&app, a);
    add_triadic(&mut app);
    assert_eq!(app.tracks.len(), 2);

    app.undo();
    assert_eq!(app.tracks.len(), 1);
    assert!(Arc::ptr_eq(&app.tracks[0].track, &kept));
    assert!(Arc::ptr_eq(&clap_handle(&app, 0), &kept_slot));
    assert_eq!(app.retired_tracks.len(), 1, "dropped a frame later");
    assert!(
        !app.retired_tracks[0].view.show_editor,
        "its editor closed first"
    );

    app.redo();
    assert_eq!(app.tracks.len(), 2);
    assert!(Arc::ptr_eq(&app.tracks[0].track, &kept));
    assert!(Arc::ptr_eq(&clap_handle(&app, 0), &kept_slot));
    assert_eq!(
        clap_handle(&app, 1).plugin_id(),
        crate::BUNDLED_TRIADIC_SYNTH_ID
    );
    assert!(
        app.tracks.iter().all(|t| !t.view.show_editor),
        "redo must not open an editor"
    );
}

/// The committed `drumkit.clap` also plays as the Groovebox, under its own id, with its
/// own panel, and the Browser lists both.
#[test]
fn the_drum_kit_clap_loads_as_the_groovebox_and_both_are_listed() {
    let drumkit = crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap");
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    let idx = app.add_track_with_clap_plugin(&drumkit, crate::BUNDLED_GROOVEBOX_ID, "Groovebox");
    assert_eq!(
        clap_handle(&app, idx).plugin_id(),
        crate::BUNDLED_GROOVEBOX_ID
    );
    let view = crate::ui::instrument_editor_view(&app.tracks[idx]);
    assert_eq!(
        view.bundled_kind,
        Some(crate::ui::effects_ui::BundledInstrumentKind::Groovebox)
    );

    let scanned = crate::clap_host::plugins_in_file(&drumkit).expect("scan");
    let ids: Vec<&str> = scanned.iter().map(|p| p.plugin_id.as_str()).collect();
    assert_eq!(
        ids,
        [crate::BUNDLED_DRUMKIT_ID, crate::BUNDLED_GROOVEBOX_ID]
    );
    let available: Vec<crate::AnyPluginInfo> =
        scanned.into_iter().map(crate::AnyPluginInfo::new).collect();
    let mut warnings = crate::load_safety::LoadWarnings::default();
    let prefs = crate::plugin_prefs::PluginPrefs::from_catalog(
        &crate::web_catalog::manifest::Catalog::embedded(&mut warnings),
    );
    let shown: Vec<String> = prefs
        .displayed_plugins(&available)
        .iter()
        .map(|p| p.key_id().to_string())
        .collect();
    assert!(
        shown.iter().any(|id| id == crate::BUNDLED_DRUMKIT_ID),
        "{shown:?}"
    );
    assert!(
        shown.iter().any(|id| id == crate::BUNDLED_GROOVEBOX_ID),
        "{shown:?}"
    );
}

#[test]
fn undoing_an_instrument_swap_brings_back_the_old_plugin_with_its_state() {
    let drumkit = crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap");
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    let idx = app.add_track_with_clap_plugin(&drumkit, crate::BUNDLED_DRUMKIT_ID, "Drum Kit");
    let track_handle = app.tracks[idx].track.clone();
    let wav = temp_wav("undo_swap_drum_pad", 48_000, 4800);
    let stem = wav.file_stem().unwrap().to_string_lossy().to_string();
    let loaded = app.tracks[idx]
        .track
        .with_clap_main_thread(|main| main.load_drum_pad(2, &wav.display().to_string()));
    assert_eq!(loaded, Some(true));
    app.close_editor();

    app.change_instrument_to_clap_plugin(
        idx,
        &triadic_path(),
        crate::BUNDLED_TRIADIC_SYNTH_ID,
        "Slim Triadic Synth",
    );
    assert_eq!(
        clap_handle(&app, idx).plugin_id(),
        crate::BUNDLED_TRIADIC_SYNTH_ID
    );

    for round in 0..2 {
        app.undo();
        assert_eq!(
            clap_handle(&app, idx).plugin_id(),
            crate::BUNDLED_DRUMKIT_ID
        );
        assert!(Arc::ptr_eq(&app.tracks[idx].track, &track_handle));
        let names = app.tracks[idx].track.note_names_cached();
        assert_eq!(
            crate::midi_clip::note_name_override(38, &names),
            Some(stem.as_str()),
            "round {round}: pad 3 keeps its sample"
        );
        assert!(
            !app.tracks[idx].view.show_editor,
            "undo never opens an editor"
        );

        app.redo();
        assert_eq!(
            clap_handle(&app, idx).plugin_id(),
            crate::BUNDLED_TRIADIC_SYNTH_ID
        );
        assert!(Arc::ptr_eq(&app.tracks[idx].track, &track_handle));
        assert!(
            !app.tracks[idx].view.show_editor,
            "redo never opens an editor"
        );
    }
    std::fs::remove_file(&wav).ok();
}

/// A knob moved, the instrument re-picked, the knob moved again: undo keeps the live
/// instance and puts the earlier state back into it (`NativeGui::load_state`).
fn undo_after_repicking_restores_the_state(
    source: &crate::plugin_source::PluginSource,
    name: &str,
    knob: usize,
) {
    use crate::plugin_source::SavedPluginState;
    let encoded =
        |app: &SlimphonicApp, idx: usize| match app.tracks[idx].track.save_instrument_state(None) {
            Some(SavedPluginState::Vst3(state)) => state.encode(),
            Some(SavedPluginState::Clap(bytes)) => bytes,
            None => panic!("the plugin keeps a state"),
        };
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let idx = app.add_track_with_plugin(source, name);
        let handle = clap_handle(&app, idx);
        let control = &handle.controls[knob];
        let middle = (control.min() + control.max()) / 2.0;
        crate::parameters::apply_user_edit(control, middle);
        let first = encoded(&app, idx);

        app.change_instrument_to_plugin(idx, source, name);
        let repicked = clap_handle(&app, idx);
        crate::parameters::apply_user_edit(&repicked.controls[knob], repicked.controls[knob].max());
        assert_ne!(
            encoded(&app, idx),
            first,
            "the second edit changed the state"
        );
        app.undo();
        // Some plugins (Surge XT) apply a loaded patch on their audio thread, once played.
        app.tracks[idx].track.note_on(60, 100);
        let mut block = vec![0.0f32; 1024];
        for _ in 0..40 {
            app.tracks[idx]
                .track
                .render_for_test(&mut block, 2, 48_000, 1.0, 1.0);
        }

        assert!(
            Arc::ptr_eq(&clap_handle(&app, idx), &repicked),
            "instance kept"
        );
        assert!(app
            .status_message
            .as_deref()
            .is_none_or(|m| !m.contains("refused")));
        assert_eq!(encoded(&app, idx), first, "the first state is back");
        app.graceful_shutdown_plugins();
    });
}

#[test]
fn a_clap_instrument_still_loads_its_state_through_native_gui() {
    undo_after_repicking_restores_the_state(
        &crate::plugin_source::PluginSource::clap(
            &crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap"),
            crate::BUNDLED_DRUMKIT_ID,
        ),
        "Drum Kit",
        0,
    );
}

#[test]
#[ignore = "needs Surge XT VST3 installed"]
fn undo_after_repicking_the_same_vst3_instrument_restores_its_state() {
    let Some(surge) = crate::vst3_host::scan_plugins()
        .into_iter()
        .find(|p| p.is_instrument && p.name == "Surge XT")
    else {
        eprintln!("skipping: Surge XT VST3 not installed");
        return;
    };
    let info = crate::AnyPluginInfo::from_arc(Arc::new(surge));
    // Global Volume: a knob that is in the patch (the macros and FX parameters are not all).
    undo_after_repicking_restores_the_state(&info.source(), info.name(), 12);
}
