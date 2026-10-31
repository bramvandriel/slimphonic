use super::*;

/// An app on the fake backend, so Master has a chain.
fn app_on_fake() -> SlimphonicApp {
    let (backend, _driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
    let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
    SlimphonicApp::new(crate::fonts::context(), Some(engine), None)
}

fn bundled_gate() -> crate::AnyPluginInfo {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("plugins/slimphonic_gate/gate.clap");
    let info = crate::clap_host::plugins_in_file(&path)
        .unwrap_or_default()
        .into_iter()
        .next()
        .expect("the bundled Gate");
    crate::AnyPluginInfo::from_arc(Arc::new(info))
}

/// The colour of the open tab's label (`tab`) in the effect windows the
/// app draws: the window's accent.
fn open_tab_colour(app: &mut SlimphonicApp, tab: &str) -> egui::Color32 {
    let ctx = crate::fonts::context();
    let mut out = None;
    for _ in 0..2 {
        out = Some(ctx.run(Default::default(), |ctx| {
            let _ = app.draw_effect_windows(ctx);
        }));
    }
    let mut colour = None;
    for s in &out.unwrap().shapes {
        crate::ui::panel_probe::walk(&s.shape, &mut |shape| {
            if let egui::Shape::Text(t) = shape {
                if t.galley.text() == tab {
                    colour = Some(t.galley.job.sections[0].format.color);
                }
            }
        });
    }
    colour.expect("the open tab's label")
}

#[test]
fn reloading_an_effect_keeps_its_slot_id_its_editor_and_every_parameter_value() {
    crate::settings::with_temp_config_home(|| {
        // No engine: the parameter values reach the plugin by the offline flush, as a project
        // save does.
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let bass = app.add_track_with_name("Bass".into());
        let handle = app.tracks[bass].track.clone();
        app.add_effect_to_chain(&handle.effects, &bundled_gate());
        let old = handle.effects.snapshot()[0].clone();
        old.show_editor.store(true, Ordering::Relaxed);
        for (i, control) in old.controls.iter().enumerate() {
            let range = control.range.clone();
            let (lo, hi) = (range.min(), range.max());
            control
                .value
                .set(lo + (hi - lo) * (0.3 + 0.1 * (i % 5) as f32));
        }
        // The host owns the follow-the-source param; it is not the user's value.
        let user_values = |slot: &Arc<crate::effects::EffectSlot>| -> Vec<(String, f32)> {
            slot.controls
                .iter()
                .filter(|c| &*c.name() != crate::effects::SIDECHAIN_FOLLOWS_SOURCE_PARAM)
                .map(|c| (c.name().to_string(), c.value.get()))
                .collect()
        };
        let before = user_values(&old);
        app.reload_effect(crate::EffectChainId::Track(app.tracks[bass].id), old.id);
        let slots = handle.effects.snapshot();
        assert_eq!(slots.len(), 1);
        let new = &slots[0];
        assert!(!Arc::ptr_eq(new, &old), "a new instance");
        assert_eq!(new.id, old.id, "the same slot id");
        assert!(
            new.show_editor.load(Ordering::Relaxed),
            "the editor stays open"
        );
        let after = user_values(new);
        assert_eq!(after.len(), before.len());
        for ((name, was), (_, now)) in before.iter().zip(&after) {
            assert!((was - now).abs() < 1e-4, "{name}: {was} became {now}");
        }
        assert_eq!(app.status_message.as_deref(), Some("Reloaded Gate"));
    });
}

#[test]
fn a_plugin_the_user_keeps_awake_loads_with_the_sleep_flag_off() {
    crate::settings::with_temp_config_home(|| {
        let mut app = app_on_fake();
        let gate = bundled_gate();
        app.web_catalog
            .prefs
            .set_may_sleep(&gate.key(), false)
            .unwrap();
        let bass = app.add_track_with_name("Bass".into());
        let handle = app.tracks[bass].track.clone();
        app.add_effect_to_chain(&handle.effects, &gate);
        assert!(handle.effects.snapshot()[0].readouts.keep_awake());
    });
}

#[test]
fn a_track_effects_window_takes_the_tracks_colour_and_follows_a_change() {
    crate::settings::with_temp_config_home(|| {
        let mut app = app_on_fake();
        let bass = app.add_track_with_name("Bass".into());
        let handle = app.tracks[bass].track.clone();
        app.add_effect_to_chain(&handle.effects, &bundled_gate());
        let slot = handle.effects.snapshot()[0].clone();
        slot.show_editor.store(true, Ordering::Relaxed);
        let colour = track_color(&app.tracks[bass]);
        assert_eq!(open_tab_colour(&mut app, "Slimphonic"), colour);
        let picked = egui::Color32::from_rgb(20, 200, 90);
        assert_ne!(picked, colour);
        app.tracks[bass].color_override = Some(picked);
        assert_eq!(open_tab_colour(&mut app, "Slimphonic"), picked);
    });
}

#[test]
fn a_master_effects_window_takes_the_master_slots_accent() {
    crate::settings::with_temp_config_home(|| {
        let mut app = app_on_fake();
        let master = app.audio.as_ref().unwrap().master_effects.clone();
        app.add_effect_to_chain(&master, &bundled_gate());
        master.snapshot()[0]
            .show_editor
            .store(true, Ordering::Relaxed);
        let visuals = crate::fonts::context().style().visuals.clone();
        let accent = visuals.selection.bg_fill;
        assert_eq!(effect_owner_accent(None, &visuals), accent);
        assert_eq!(open_tab_colour(&mut app, "Slimphonic"), accent);
    });
}

#[test]
fn a_third_party_effects_window_takes_the_tracks_colour_too() {
    crate::settings::with_temp_config_home(|| {
        let mut app = app_on_fake();
        let pad = app.add_track_with_name("Pad".into());
        let slot = crate::ui::panel_probe::probe_effect_slot(
            "Some LADSPA Echo",
            crate::ui::panel_probe::probe_controls_from([("Delay", 0.0, 1.0, 0.5)]),
        );
        assert!(slot.source.bundled_kind().is_none());
        slot.show_editor.store(true, Ordering::Relaxed);
        app.tracks[pad].track.effects.edit(|slots| slots.push(slot));
        assert_eq!(
            open_tab_colour(&mut app, "Generic"),
            track_color(&app.tracks[pad])
        );
    });
}
