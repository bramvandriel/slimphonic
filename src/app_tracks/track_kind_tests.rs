use super::*;

#[test]
pub(crate) fn adding_a_bus_track_sets_bus_kind_and_no_instrument() {
    let ctx = egui::Context::default();
    let mut app = SlimphonicApp::new(ctx, None, None);
    let idx = app.add_track(InstrumentKind::Bus);
    assert!(app.tracks[idx].kind == TrackKind::Bus);
    assert!(matches!(app.tracks[idx].slot, InstrumentSlot::Empty));
}

#[test]
pub(crate) fn selecting_any_track_never_changes_the_browser_tab() {
    // Track selection used to jump the Browser to a "relevant" tab;
    // nothing in the Tracks pane may change the Browser tab.
    let ctx = egui::Context::default();
    let mut app = SlimphonicApp::new(ctx, None, None);
    let instrument_idx = app.add_track(InstrumentKind::Sampler);
    let sample_idx = app.add_track(InstrumentKind::Sample);

    app.left_tab = ui::LeftTab::Clips;
    app.select_track(sample_idx);
    assert_eq!(
        app.left_tab,
        ui::LeftTab::Clips,
        "selecting a Sample track must not disturb an unrelated tab choice"
    );

    app.left_tab = ui::LeftTab::Clips;
    app.select_track(instrument_idx);
    assert_eq!(
        app.left_tab,
        ui::LeftTab::Clips,
        "selecting an Instrument track must not disturb an unrelated tab choice"
    );
}

#[test]
pub(crate) fn only_an_empty_click_steers_the_browser_tab() {
    // Selection never moves the tab (above); the empty-space clicks that
    // do are tested through the real panes in `ui/tracks.rs` (lanes and
    // the headers below the last track) and `ui/effect_drop_tests.rs`
    // (the MIDI and audio effects background).
    let ctx = egui::Context::default();
    let mut app = SlimphonicApp::new(ctx, None, None);
    let idx = app.add_track(InstrumentKind::Sampler);
    app.left_tab = ui::LeftTab::Clips;
    app.click_track(idx, crate::track_selection::ClickMods::Plain);
    assert_eq!(app.left_tab, ui::LeftTab::Clips);
}

#[test]
pub(crate) fn undo_after_adding_a_bus_track_restores_its_kind_through_the_snapshot_roundtrip() {
    let ctx = egui::Context::default();
    let mut app = SlimphonicApp::new(ctx, None, None);
    app.add_track(InstrumentKind::Sampler);
    let bus_idx = app.add_track(InstrumentKind::Bus);
    assert!(app.tracks[bus_idx].kind == TrackKind::Bus);

    app.remove_track(bus_idx);
    assert!(
        app.tracks.iter().all(|t| t.kind != TrackKind::Bus),
        "expected the bus track to be gone after removal"
    );

    app.undo();
    assert!(
        app.tracks.iter().any(|t| t.kind == TrackKind::Bus),
        "expected undo to restore the removed bus track, kind included"
    );
}

#[test]
pub(crate) fn clear_incoming_connections_never_reroutes_the_freed_tracks_to_master() {
    let ctx = egui::Context::default();
    let mut app = SlimphonicApp::new(ctx, None, None);
    let bus_idx = app.add_track(InstrumentKind::Bus);
    let synth_idx = app.add_track(InstrumentKind::Sampler);
    let bus_id = app.tracks[bus_idx].id;
    app.tracks[synth_idx].route_targets = vec![RouteEdge {
        target: RouteTarget::Track(bus_id),
        gain: 100.0,
    }];

    app.clear_incoming_connections(bus_id);

    assert!(app.tracks[synth_idx].route_targets.is_empty(), "clearing incoming connections must leave the freed track with no route at all, not silently fall back to Master");
}

#[test]
pub(crate) fn deleting_a_bus_leaves_tracks_that_only_routed_into_it_with_no_route() {
    let ctx = egui::Context::default();
    let mut app = SlimphonicApp::new(ctx, None, None);
    let bus_idx = app.add_track(InstrumentKind::Bus);
    let synth_idx = app.add_track(InstrumentKind::Sampler);
    let bus_id = app.tracks[bus_idx].id;
    app.tracks[synth_idx].route_targets = vec![RouteEdge {
        target: RouteTarget::Track(bus_id),
        gain: 100.0,
    }];

    app.remove_track(bus_idx);

    let synth = app
        .tracks
        .iter()
        .find(|t| t.id != bus_id)
        .expect("the synth track should still be there");
    assert!(synth.route_targets.is_empty(), "deleting a bus must leave tracks that only routed into it with no route at all, not silently fall back to Master");
}

#[test]
pub(crate) fn a_sample_track_has_no_instrument() {
    let ctx = egui::Context::default();
    let mut app = SlimphonicApp::new(ctx, None, None);
    let idx = app.add_track(InstrumentKind::Sample);
    assert!(app.tracks[idx].kind == TrackKind::Sample);
    // The clip player is its only sound source.
    assert!(matches!(app.tracks[idx].slot, InstrumentSlot::Empty));
    assert!(
        !app.tracks[idx].view.show_editor,
        "nothing to open an editor on"
    );
    assert_eq!(app.tracks[idx].name, "Samples");
}

#[test]
pub(crate) fn adding_a_recording_track_sets_recording_kind_with_no_instrument() {
    let ctx = egui::Context::default();
    let mut app = SlimphonicApp::new(ctx, None, None);
    let idx = app.add_track(InstrumentKind::Recording);
    assert!(app.tracks[idx].kind == TrackKind::Recording);
    // Recording is a Samples track plus the recording workflow: its
    // slot is empty like a plain Samples track's.
    assert!(matches!(app.tracks[idx].slot, InstrumentSlot::Empty));
    assert_eq!(app.tracks[idx].name, "Record");
    assert!(
        app.tracks[idx].audio_input.is_none(),
        "a fresh Recording track starts unconnected"
    );
}

#[test]
pub(crate) fn recording_track_supports_sample_clips_the_same_as_a_samples_track() {
    // The structural guarantee behind the two-kind split: anything
    // gated on `supports_sample_clips` must treat Sample and
    // Recording identically.
    assert!(TrackKind::Sample.supports_sample_clips());
    assert!(TrackKind::Recording.supports_sample_clips());
    assert!(!TrackKind::Instrument.supports_sample_clips());
    assert!(!TrackKind::Bus.supports_sample_clips());
    assert!(!TrackKind::Automation.supports_sample_clips());
}

#[test]
pub(crate) fn bus_and_sample_tracks_get_distinct_names_from_each_other() {
    let ctx = egui::Context::default();
    let mut app = SlimphonicApp::new(ctx, None, None);
    let bus_idx = app.add_track(InstrumentKind::Bus);
    let sample_idx = app.add_track(InstrumentKind::Sample);
    assert_eq!(app.tracks[bus_idx].name, "Bus");
    assert_eq!(app.tracks[sample_idx].name, "Samples");
}

#[test]
pub(crate) fn a_bundled_plugin_is_shown_without_slim_and_any_other_keeps_its_name() {
    use crate::plugin_source::shown_name;
    assert_eq!(shown_name("Slim Parametric EQ", true), "Parametric EQ");
    assert_eq!(shown_name("Slim Delay", true), "Delay");
    assert_eq!(shown_name("Surge XT", true), "Surge XT");
    // A third-party plugin that happens to be named "Slim ..." is not ours.
    assert_eq!(shown_name("Slim Something", false), "Slim Something");
    // Only with the separating space.
    assert_eq!(shown_name("SlimSomething", true), "SlimSomething");
}

#[test]
pub(crate) fn adding_a_bundled_effect_names_its_chain_slot_without_the_slimphonic_prefix() {
    let Some(eq_info) = clap_host::scan_plugins()
        .into_iter()
        .find(|p| p.name == "Slim Parametric EQ")
    else {
        eprintln!("skipping: Slim Parametric EQ not found by scan_plugins (build plugins/slimphonic_parametric_eq first)");
        return;
    };
    let ctx = egui::Context::default();
    let mut app = SlimphonicApp::new(ctx, None, None);
    let idx = app.add_track(InstrumentKind::TriadicSynth);
    let handle = app.tracks[idx].track.clone();
    app.add_effect_to_chain(&handle.effects, &AnyPluginInfo::from_arc(Arc::new(eq_info)));
    let slots = handle.effects.snapshot();
    let slot = slots
        .first()
        .expect("the EQ should have loaded into a slot");
    assert_eq!(
        slot.display_name, "Parametric EQ",
        "the chain slot's own label should have the redundant 'Slim' prefix trimmed off"
    );
}

fn app_with_eq_on_a_synth_track() -> Option<(SlimphonicApp, usize, Arc<effects::EffectSlot>)> {
    let Some(eq_info) = clap_host::scan_plugins()
        .into_iter()
        .find(|p| p.name == "Slim Parametric EQ")
    else {
        eprintln!("skipping: Slim Parametric EQ not found by scan_plugins (build plugins/slimphonic_parametric_eq first)");
        return None;
    };
    let ctx = egui::Context::default();
    let mut app = SlimphonicApp::new(ctx, None, None);
    let idx = app.add_track(InstrumentKind::TriadicSynth);
    let handle = app.tracks[idx].track.clone();
    app.add_effect_to_chain(&handle.effects, &AnyPluginInfo::from_arc(Arc::new(eq_info)));
    let slot = handle.effects.snapshot()[0].clone();
    // Drain the load's own touch so the poll's is the first one seen.
    let _ = parameters::take_pending_touch();
    Some((app, idx, slot))
}

#[test]
pub(crate) fn polling_adopts_a_parameter_the_plugin_changed_itself_and_records_a_touch() {
    let Some((mut app, idx, slot)) = app_with_eq_on_a_synth_track() else {
        return;
    };
    let before = slot.controls[1].value.get();
    assert!(!slot.controls[1].is_automation_overridden());
    let target = if before > 1000.0 { 440.0 } else { 2000.0 };
    slot.with_clap_effect_mut(|e| e.inject_param_value_for_test(1, target));
    // Our own EQ doesn't echo the change back as an output event, so
    // this exercises the plain round-robin path.
    slot.readouts.take_params_dirty();
    for _ in 0..64 {
        app.ui_time += PARAM_POLL_ROUND_ROBIN_INTERVAL_SECS;
        app.poll_plugin_params();
        if (slot.controls[1].value.get() - target).abs() < 1.0 {
            break;
        }
    }
    assert!(
        (slot.controls[1].value.get() - target).abs() < 1.0,
        "the DAW-side control should follow the plugin's own value {target}, got {}",
        slot.controls[1].value.get()
    );
    assert!(
        slot.controls[1].is_automation_overridden(),
        "a change in the plugin's own GUI takes the parameter over from automation"
    );
    let track_id = app.tracks[idx].id;
    match parameters::take_pending_touch() {
        Some(parameters::PendingTouch::Resolved(id, name)) => {
            assert_eq!(
                id,
                parameters::ParameterId::PluginParam(
                    parameters::ParameterOwner::TrackEffect(track_id, slot.id),
                    1
                )
            );
            assert!(
                name.ends_with("— Parametric EQ — Band 1 Freq"),
                "unexpected touch name {name:?}"
            );
        }
        _ => panic!("expected a resolved touch"),
    }
}

#[test]
pub(crate) fn polling_follows_an_instrument_parameter_too() {
    let ctx = egui::Context::default();
    let mut app = SlimphonicApp::new(ctx, None, None);
    let idx = app.add_track(InstrumentKind::TriadicSynth);
    let _ = parameters::take_pending_touch();
    let track = app.tracks[idx].track.clone();
    let InstrumentSlot::Plugin(handle) = &app.tracks[idx].slot else {
        panic!("expected Clap slot")
    };
    let handle = handle.clone();
    let (index, ctl) = handle
        .controls
        .iter()
        .enumerate()
        .find(|(_, c)| c.has_name("Osc 3 Unison Voices"))
        .expect("the synth exposes its unison voice count");
    let target = if ctl.value.get() > 2.5 { 1.0 } else { 4.0 };
    track.with_clap_instrument_mut(|i| i.inject_param_value_for_test(index, target));
    track.instrument_readouts().mark_params_dirty();
    assert!(!ctl.is_automation_overridden());
    app.poll_plugin_params();
    assert!(
        (ctl.value.get() - target).abs() < 1e-3,
        "instrument control should follow the plugin's own value {target}, got {}",
        ctl.value.get()
    );
    assert!(
        ctl.is_automation_overridden(),
        "adoption latches the override"
    );
    let track_id = app.tracks[idx].id;
    match parameters::take_pending_touch() {
        Some(parameters::PendingTouch::Resolved(id, name)) => {
            assert_eq!(
                id,
                parameters::ParameterId::PluginParam(
                    parameters::ParameterOwner::Instrument(track_id),
                    index
                )
            );
            assert!(
                name.ends_with("— Osc 3 Unison Voices"),
                "unexpected touch name {name:?}"
            );
        }
        _ => panic!("expected a resolved touch"),
    }
}

#[test]
pub(crate) fn a_dirty_instance_is_polled_in_full_within_one_frame() {
    let Some((mut app, _idx, slot)) = app_with_eq_on_a_synth_track() else {
        return;
    };
    let last = slot.controls.len() - 1;
    let before = slot.controls[last].value.get();
    let target = if before > 0.5 { 0.0 } else { 1.0 };
    slot.with_clap_effect_mut(|e| e.inject_param_value_for_test(last, target));
    slot.readouts.mark_params_dirty();
    let polled = app.poll_plugin_params();
    assert!(
        polled >= slot.controls.len(),
        "a dirty instance should have every control read, polled {polled}"
    );
    assert!(
        (slot.controls[last].value.get() - target).abs() < 1e-3,
        "the last control should be adopted in the same frame, got {}",
        slot.controls[last].value.get()
    );
}

#[test]
pub(crate) fn an_idle_poll_stays_within_its_budget_and_wraps() {
    let Some((mut app, _idx, _slot)) = app_with_eq_on_a_synth_track() else {
        return;
    };
    app.playing = false;
    for _ in 0..20 {
        app.ui_time += PARAM_POLL_ROUND_ROBIN_INTERVAL_SECS;
        assert!(app.poll_plugin_params() <= PARAM_POLL_BUDGET_IDLE);
    }
    app.playing = true;
    app.ui_time += PARAM_POLL_ROUND_ROBIN_INTERVAL_SECS;
    assert!(app.poll_plugin_params() <= PARAM_POLL_BUDGET_PLAYING);
}

/// Frames faster than the round-robin clock read nothing from a plugin
/// that reported no change of its own, however many frames there are.
#[test]
pub(crate) fn the_round_robin_share_runs_on_a_clock_not_per_frame() {
    let Some((mut app, idx, slot)) = app_with_eq_on_a_synth_track() else {
        return;
    };
    slot.readouts.take_params_dirty();
    app.tracks[idx]
        .track
        .instrument_readouts()
        .take_params_dirty();
    app.playing = false;
    app.ui_time = 10.0;
    assert_eq!(app.poll_plugin_params(), PARAM_POLL_BUDGET_IDLE);
    // A 240 Hz display's frames within one interval.
    for _ in 0..10 {
        app.ui_time += 1.0 / 240.0;
        assert_eq!(app.poll_plugin_params(), 0, "an idle plugin isn't asked");
    }
    app.ui_time = 11.0;
    assert_eq!(app.poll_plugin_params(), PARAM_POLL_BUDGET_IDLE);
}

/// The round-robin sweep passes hidden controls over (VST3 MIDI
/// proxies) without spending its budget on them.
#[test]
pub(crate) fn the_round_robin_sweep_skips_hidden_controls() {
    let Some((mut app, idx, slot)) = app_with_eq_on_a_synth_track() else {
        return;
    };
    slot.readouts.take_params_dirty();
    let track = &app.tracks[idx];
    track.track.instrument_readouts().take_params_dirty();
    let instrument_controls = match &track.slot {
        InstrumentSlot::Plugin(handle) => handle.controls.clone(),
        _ => panic!("a CLAP synth"),
    };
    for control in instrument_controls.iter().chain(&slot.controls[1..]) {
        let meta = control.meta();
        control.set_meta(effects::ControlMeta {
            flags: meta.flags.with_hidden(),
            ..meta
        });
    }
    app.playing = false;
    app.ui_time = 10.0;
    assert_eq!(app.poll_plugin_params(), 1, "the one visible control");
}

#[test]
pub(crate) fn a_pending_host_write_is_not_clobbered_by_the_poll() {
    let Some((mut app, _idx, slot)) = app_with_eq_on_a_synth_track() else {
        return;
    };
    // A knob drag the audio thread hasn't processed yet.
    slot.controls[1].value.set(3000.0);
    slot.readouts.mark_params_dirty();
    app.poll_plugin_params();
    assert_eq!(slot.controls[1].value.get(), 3000.0);
}

#[test]
pub(crate) fn adding_a_bundled_instrument_track_by_discovery_names_it_without_the_slimphonic_prefix(
) {
    let Some(info) = clap_host::scan_plugins()
        .into_iter()
        .find(|p| p.kind() == crate::HostedKind::Instrument && p.name == "Slim Drum Kit")
    else {
        eprintln!("skipping: Slim Drum Kit not found by scan_plugins (build plugins/slimphonic_drumkit first)");
        return;
    };
    let ctx = egui::Context::default();
    let mut app = SlimphonicApp::new(ctx, None, None);
    let idx = app.add_track_with_clap_plugin(&info.path, &info.plugin_id, &info.name);
    assert_eq!(app.tracks[idx].name, "Drum Kit", "a track named after a discovered bundled instrument should have the redundant 'Slim' prefix trimmed off");
}

/// An open rename stays on its own track when an earlier track is
/// removed (the deferred `pending_track_removal` path), and closes
/// when its own track goes.
#[test]
fn an_open_track_rename_follows_its_track_across_a_removal() {
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    let first = app.add_track(InstrumentKind::TriadicSynth);
    let second = app.add_track(InstrumentKind::TriadicSynth);
    let second_id = app.tracks[second].id;
    app.renames.track_rename.start(second_id, "x".to_string());
    app.finish_remove_track(first);
    assert_eq!(app.renames.track_rename.target(), Some(&second_id));
    app.finish_remove_track(0);
    assert_eq!(app.renames.track_rename.target(), None);
}

/// Renaming a track into another track's name used to leave two
/// identical names (reported as "renaming spawned an extra track").
/// Drives the real UI across two frames, since a `TextEdit` surrenders
/// focus the frame after it's requested.
#[test]
pub(crate) fn renaming_a_track_to_a_colliding_name_is_uniquified_not_left_duplicated() {
    let ctx = egui::Context::default();
    let mut app = SlimphonicApp::new(ctx.clone(), None, None);
    let idx_a = app.add_track(InstrumentKind::TriadicSynth);
    let idx_b = app.add_track(InstrumentKind::TriadicSynth);
    assert_eq!(app.tracks[idx_a].name, "Triadic Synth");
    assert_eq!(app.tracks[idx_b].name, "Triadic Synth 1");

    // Frame 1: start renaming; focus lands next frame.
    app.renames
        .track_rename
        .start(app.tracks[idx_a].id, "Triadic Synth".to_string());
    let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
        app.draw_central_panel(ui);
    });

    // Frame 2: set a colliding name and press Enter for real.
    *app.renames.track_rename.buffer_mut() = "Triadic Synth 1".to_string();
    let mut raw = egui::RawInput::default();
    raw.events.push(egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    });
    let _ = crate::headless_frame::run_frame(&ctx, raw, |ui| {
        app.draw_central_panel(ui);
    });

    assert_eq!(
        app.tracks.len(),
        2,
        "renaming a track must never change the track count"
    );
    assert_eq!(
        app.tracks[idx_b].name, "Triadic Synth 1",
        "the other track's own name must stay untouched"
    );
    assert_ne!(app.tracks[idx_a].name, "Triadic Synth 1", "renaming into a name that collides with another track must not leave two tracks reading the same name");
    assert!(
        app.renames.track_rename.target().is_none(),
        "committing the rename should exit rename mode"
    );
}

/// A track name with spaces and digits used to fail the (letters and
/// digits only) validator and the rename was silently dropped.
#[test]
pub(crate) fn renaming_a_track_accepts_spaces_and_digits() {
    let ctx = egui::Context::default();
    let mut app = SlimphonicApp::new(ctx.clone(), None, None);
    let idx = app.add_track(InstrumentKind::TriadicSynth);

    app.renames
        .track_rename
        .start(app.tracks[idx].id, "Triadic Synth".to_string());
    let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
        app.draw_central_panel(ui);
    });

    *app.renames.track_rename.buffer_mut() = "  Lead Synth 2 (DI)  ".to_string();
    let mut raw = egui::RawInput::default();
    raw.events.push(egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    });
    let _ = crate::headless_frame::run_frame(&ctx, raw, |ui| {
        app.draw_central_panel(ui);
    });

    assert_eq!(app.tracks[idx].name, "Lead Synth 2 (DI)");
    assert!(app.renames.track_rename.target().is_none());
}

/// Confirming a rename with Enter also activated the Browser's stale
/// sample selection ("pressing Enter sometimes generates a new
/// track"); `browser_active` gates that now.
#[test]
pub(crate) fn confirming_a_track_rename_does_not_also_add_a_track_from_a_stale_browser_selection() {
    let ctx = egui::Context::default();
    let mut app = SlimphonicApp::new(ctx.clone(), None, None);
    let idx_a = app.add_track(InstrumentKind::TriadicSynth);
    assert_eq!(app.tracks.len(), 1);

    // A stale sample selection with the Browser inactive.
    app.sample_libraries.push(ui::SampleLibrary::new(
        "Test".to_string(),
        std::path::PathBuf::from("/nonexistent-test-library"),
    ));
    app.browser_selection.sample = Some(std::path::PathBuf::from(
        "/nonexistent-test-library/kick.wav",
    ));
    app.browser_active = false;

    // Frame 1: start renaming.
    app.renames
        .track_rename
        .start(app.tracks[idx_a].id, "Triadic Synth".to_string());
    let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
        app.draw_file_browser(ui);
        app.draw_central_panel(ui);
    });

    // Frame 2: confirm with Enter, drawing the Browser too.
    *app.renames.track_rename.buffer_mut() = "Lead".to_string();
    let mut raw = egui::RawInput::default();
    raw.events.push(egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    });
    let _ = crate::headless_frame::run_frame(&ctx, raw, |ui| {
        app.draw_file_browser(ui);
        app.draw_central_panel(ui);
    });

    assert_eq!(
        app.tracks.len(),
        1,
        "confirming a rename must never also add a track from a stale Browser selection"
    );
    assert_eq!(
        app.tracks[idx_a].name, "Lead",
        "the rename itself must still go through normally"
    );
    assert_eq!(
        app.browser_selection.sample,
        Some(std::path::PathBuf::from("/nonexistent-test-library/kick.wav")),
        "the Browser's own selection must be left exactly where it was, ready to resume once the user clicks back into it"
    );
}

/// The collision test for a Bus track (suspected of still spawning an
/// extra track).
#[test]
pub(crate) fn renaming_a_bus_track_to_a_colliding_name_is_uniquified_not_duplicated() {
    let ctx = egui::Context::default();
    let mut app = SlimphonicApp::new(ctx.clone(), None, None);
    let idx_a = app.add_track(InstrumentKind::Bus);
    let idx_b = app.add_track(InstrumentKind::Bus);
    assert_eq!(app.tracks[idx_a].name, "Bus");
    assert_eq!(app.tracks[idx_b].name, "Bus 1");
    let total_before = app.tracks.len();

    app.renames
        .track_rename
        .start(app.tracks[idx_a].id, "Bus".to_string());
    let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
        app.draw_central_panel(ui);
    });

    *app.renames.track_rename.buffer_mut() = "Bus 1".to_string();
    let mut raw = egui::RawInput::default();
    raw.events.push(egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    });
    let _ = crate::headless_frame::run_frame(&ctx, raw, |ui| {
        app.draw_central_panel(ui);
    });

    assert_eq!(
        app.tracks.len(),
        total_before,
        "renaming a Bus track must never change the track count"
    );
    assert!(
        app.tracks.iter().all(|t| t.kind != TrackKind::Instrument),
        "renaming a Bus track must never create a new Instrument track"
    );
    assert_eq!(
        app.tracks[idx_b].name, "Bus 1",
        "the other track's own name must stay untouched"
    );
    assert_ne!(app.tracks[idx_a].name, "Bus 1", "renaming into a name that collides with another track must not leave two tracks reading the same name");
    assert!(
        app.renames.track_rename.target().is_none(),
        "committing the rename should exit rename mode"
    );
}

/// Same as the Bus test above, for an Automation track.
#[test]
pub(crate) fn renaming_an_automation_track_to_a_colliding_name_is_uniquified_not_duplicated() {
    let ctx = egui::Context::default();
    let mut app = SlimphonicApp::new(ctx.clone(), None, None);
    let idx_a = app.add_automation_track();
    let idx_b = app.add_automation_track();
    assert_eq!(app.tracks[idx_a].name, "Automation");
    assert_eq!(app.tracks[idx_b].name, "Automation 1");
    let total_before = app.tracks.len();

    app.renames
        .track_rename
        .start(app.tracks[idx_a].id, "Automation".to_string());
    let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
        app.draw_central_panel(ui);
    });

    *app.renames.track_rename.buffer_mut() = "Automation 1".to_string();
    let mut raw = egui::RawInput::default();
    raw.events.push(egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    });
    let _ = crate::headless_frame::run_frame(&ctx, raw, |ui| {
        app.draw_central_panel(ui);
    });

    assert_eq!(
        app.tracks.len(),
        total_before,
        "renaming an Automation track must never change the track count"
    );
    assert!(
        app.tracks.iter().all(|t| t.kind != TrackKind::Instrument),
        "renaming an Automation track must never create a new Instrument track"
    );
    assert_eq!(
        app.tracks[idx_b].name, "Automation 1",
        "the other track's own name must stay untouched"
    );
    assert_ne!(app.tracks[idx_a].name, "Automation 1", "renaming into a name that collides with another track must not leave two tracks reading the same name");
    assert!(
        app.renames.track_rename.target().is_none(),
        "committing the rename should exit rename mode"
    );
}

#[test]
pub(crate) fn loading_the_same_instrument_twice_postfixes_rather_than_prefixes() {
    let ctx = egui::Context::default();
    let mut app = SlimphonicApp::new(ctx, None, None);
    let idx_a = app.add_track(InstrumentKind::Sampler);
    let idx_b = app.add_track(InstrumentKind::Sampler);
    assert_ne!(app.tracks[idx_a].name, app.tracks[idx_b].name);
    assert!(
        !app.tracks[idx_b].name.starts_with("0. "),
        "expected postfixed naming like MIDI clips, not the old '0. Name' prefix scheme"
    );
    assert!(
        app.tracks[idx_b].name.starts_with(&app.tracks[idx_a].name),
        "expected the second instance's name to extend the first's, e.g. 'Sampler 2'"
    );
}

#[test]
fn a_bundled_plugin_loads_under_its_shown_name_as_effect_and_as_instrument() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let path = crate::plugin_library::bundled_clap("slimphonic_delay", "delay.clap");
        let delay = crate::clap_host::plugins_in_file(&path)
            .expect("the bundled plugin scans")
            .remove(0);
        let declared = delay.name.clone();
        assert_eq!(
            declared, "Slim Delay",
            "the declared name stays for finding it"
        );
        let idx = app.add_empty_instrument_track();
        app.select_track(idx);
        let info = AnyPluginInfo::from_arc(Arc::new(delay));
        app.add_effect_to_current_chain(&info);
        let chain = app.tracks[idx].track.effects.snapshot();
        assert_eq!(chain[0].display_name, "Delay");
        let (at, loaded) = app.add_plugin_track(&info.source(), "Slim Delay");
        assert!(loaded);
        let InstrumentSlot::Plugin(handle) = &app.tracks[at].slot else {
            panic!("an instrument slot");
        };
        assert_eq!(handle.display_name, "Delay");
        assert_eq!(app.tracks[at].name, "Delay");
    });
}

fn app_with_reference() -> (SlimphonicApp, usize, usize) {
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    let song = app.add_track(InstrumentKind::Sampler);
    let reference = app.add_track(InstrumentKind::Reference);
    (app, song, reference)
}

#[test]
fn a_reference_plays_sample_clips() {
    let (mut app, _, reference) = app_with_reference();
    assert!(app.tracks[reference].kind.supports_sample_clips());
    let path =
        crate::app_samples::sample_clip_instance_tests::temp_wav("reference_clip", 44100, 4410);
    app.create_sample_instance(reference, &path, 0.0);
    std::fs::remove_file(&path).ok();
    assert_eq!(app.tracks[reference].sample_instances.len(), 1);
}

#[test]
fn a_reference_is_not_a_route_target() {
    let (mut app, song, reference) = app_with_reference();
    let (song_id, reference_id) = (app.tracks[song].id, app.tracks[reference].id);
    assert!(!TrackKind::Reference.is_target());
    assert!(!app.connect_route(song_id, RouteTarget::Track(reference_id), 100.0));
    assert!(!app.connect_route(song_id, RouteTarget::Track(reference_id), 0.0));
    // A hand-edited cable into one is not in effect.
    app.tracks[song].route_targets.push(RouteEdge {
        target: RouteTarget::Track(reference_id),
        gain: 100.0,
    });
    assert!(app
        .routing_view()
        .routes_of(song_id)
        .iter()
        .all(|e| e.target != RouteTarget::Track(reference_id)));
}

#[test]
fn a_reference_is_not_groupable() {
    let (mut app, _, reference) = app_with_reference();
    assert!(!TrackKind::Group.accepts_child(TrackKind::Reference));
    for parent in [
        TrackKind::Instrument,
        TrackKind::Sample,
        TrackKind::Bus,
        TrackKind::Reference,
    ] {
        assert!(!parent.accepts_child(TrackKind::Reference));
        assert!(!TrackKind::Reference.accepts_child(parent));
    }
    let id = app.tracks[reference].id;
    assert_eq!(app.group_tracks(&[id]), None);
    assert!(app.tracks.iter().all(|t| t.kind != TrackKind::Group));
}

#[test]
fn a_reference_cannot_be_frozen_or_baked() {
    let (mut app, _, reference) = app_with_reference();
    let id = app.tracks[reference].id;
    assert!(!crate::app_freeze::can_freeze(TrackKind::Reference));
    app.begin_freeze(&[id], crate::audio::TapPoint::Dry);
    assert!(!app.freeze.is_running());
    app.begin_bake(&[id], crate::audio::TapPoint::Wet);
    assert!(!app.freeze.is_running());
    assert!(app
        .status
        .text()
        .unwrap_or_default()
        .contains("can't be baked"));
}

#[test]
fn a_reference_has_gain_and_pan_as_its_input_stage() {
    let (app, song, reference) = app_with_reference();
    assert!(app.tracks[reference].shows_input_knobs());
    assert!(app.tracks[reference].has_input_knobs());
    assert!(app.tracks[song].shows_input_knobs());
    assert!(!app.tracks[reference].kind.links_children());
}

#[test]
fn a_new_reference_has_no_stored_cable_and_a_computed_one_to_master_at_gain_zero() {
    let (app, song, reference) = app_with_reference();
    let reference = &app.tracks[reference];
    assert!(reference.route_targets.is_empty(), "nothing stored");
    let edge = reference.reference_edge().expect("a computed cable");
    assert_eq!((edge.target, edge.gain), (RouteTarget::Master, 0.0));
    assert!(app.tracks[song].reference_edge().is_none());
    app.stage_routes();
    let (to, master, gain) = reference.track.staged_edges();
    assert_eq!(
        (to.len(), master, gain),
        (0, true, 0.0),
        "the engine is staged with it"
    );
}

#[test]
fn adding_deleting_and_renaming_a_reference_are_undone_and_redone() {
    let (mut app, _, reference) = app_with_reference();
    let id = app.tracks[reference].id;
    assert_eq!(app.tracks[reference].name, "Reference");
    app.rename_tracks(&[reference], "Their master");
    assert_eq!(app.tracks[reference].name, "Their master");
    app.undo();
    assert_eq!(app.tracks[reference].name, "Reference");
    app.redo();
    assert_eq!(app.tracks[reference].name, "Their master");

    app.remove_track(reference);
    assert!(app.tracks.iter().all(|t| t.id != id));
    app.undo();
    let back = app.tracks.iter().find(|t| t.id == id).expect("restored");
    assert_eq!(back.kind, TrackKind::Reference);
    assert!(back.route_targets.is_empty(), "still no stored cable");
    app.redo();
    assert!(app.tracks.iter().all(|t| t.id != id));
    // The deletion, the rename, then the add.
    for _ in 0..3 {
        app.undo();
    }
    assert!(
        app.tracks.iter().all(|t| t.kind != TrackKind::Reference),
        "the add is undone"
    );
    app.redo();
    assert!(app.tracks.iter().any(|t| t.kind == TrackKind::Reference));
}

#[test]
fn clip_edits_on_a_reference_are_undone_and_redone() {
    let (mut app, _, reference) = app_with_reference();
    let path =
        crate::app_samples::sample_clip_instance_tests::temp_wav("reference_undo", 44100, 4410);
    app.create_sample_instance(reference, &path, 0.0);
    std::fs::remove_file(&path).ok();
    assert_eq!(app.tracks[reference].sample_instances.len(), 1);
    app.undo();
    assert!(app.tracks[reference].sample_instances.is_empty());
    app.redo();
    assert_eq!(app.tracks[reference].sample_instances.len(), 1);
}

#[test]
fn solo_elsewhere_does_not_silence_a_reference_and_a_reference_is_never_soloed() {
    let (mut app, song, reference) = app_with_reference();
    let other = app.add_track(InstrumentKind::Sampler);
    app.tracks[song].solo = true;
    app.recompute_daw_mutes();
    assert!(
        !app.tracks[reference].effective_muted(),
        "a Solo elsewhere leaves it audible"
    );
    assert!(
        app.tracks[other].daw_muted,
        "regular tracks behave as before"
    );

    // A reference never counts as soloed, even if a file says so.
    app.tracks[song].solo = false;
    app.tracks[reference].solo = true;
    app.recompute_daw_mutes();
    assert!(!app.tracks[other].daw_muted && !app.tracks[song].daw_muted);
}

#[test]
fn the_reference_cable_cannot_be_erased_repointed_or_given_a_gain_and_no_second_cable_or_send_can_be_added(
) {
    let (mut app, song, reference) = app_with_reference();
    let (song_id, id) = (app.tracks[song].id, app.tracks[reference].id);
    app.erase_route(id, RouteTarget::Master);
    assert!(!app.remove_route(id, RouteTarget::Master));
    assert!(
        !app.connect_route(id, RouteTarget::Master, 100.0),
        "no second cable"
    );
    assert!(
        !app.connect_route(id, RouteTarget::Track(song_id), 0.0),
        "no send"
    );
    assert!(!app.connect_route(id, RouteTarget::Track(song_id), 100.0));
    app.draw_rope(id, RouteTarget::Track(song_id), 100.0);
    assert!(app.tracks[reference].route_targets.is_empty());
    assert_eq!(
        app.tracks[reference].reference_edge().map(|e| e.gain),
        Some(0.0)
    );
}
