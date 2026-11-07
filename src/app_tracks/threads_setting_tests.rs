use super::*;

#[test]
fn a_keep_on_one_core_check_keeps_the_track_on_the_caller_and_unchecking_lets_it_go() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let idx = app.add_track(InstrumentKind::TriadicSynth);
        let source = app.tracks[idx].slot.handle().unwrap().source.clone();
        let key = source.key().unwrap();
        app.push_keep_on_one_core();
        assert!(
            !app.tracks[idx].track.process_on_caller(),
            "may share cores"
        );
        app.apply_keep_on_one_core_pick(Some(key.clone()), true);
        app.push_keep_on_one_core();
        assert!(
            app.tracks[idx].track.process_on_caller(),
            "the check keeps it"
        );
        assert_eq!(
            one_core_of(&source, KEEP_ON_ONE_CORE, &app.web_catalog.prefs),
            Some(OneCore {
                kept: true,
                listed: false
            })
        );
        app.apply_keep_on_one_core_pick(Some(key), false);
        app.push_keep_on_one_core();
        assert!(
            !app.tracks[idx].track.process_on_caller(),
            "unchecked: back to the list"
        );
    });
}

#[test]
fn a_listed_plugin_stays_kept_when_the_user_unchecks_it() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let idx = app.add_track(InstrumentKind::TriadicSynth);
        let source = app.tracks[idx].slot.handle().unwrap().source.clone();
        let key = source.key().unwrap();
        let listed = key.to_string();
        let kept = [listed.as_str()];
        app.apply_keep_on_one_core_pick(Some(key), false);
        let one_core = one_core_of(&source, &kept, &app.web_catalog.prefs);
        assert_eq!(
            one_core,
            Some(OneCore {
                kept: true,
                listed: true
            })
        );
        assert!(holds_kept_plugin(
            &app.tracks[idx],
            &kept,
            &app.web_catalog.prefs
        ));
        assert!(!holds_kept_plugin(
            &app.tracks[idx],
            &[],
            &app.web_catalog.prefs
        ));
    });
}

#[test]
fn a_plugin_pool_keeps_one_realtime_worker_with_threads_off() {
    assert_eq!(wanted_realtime_for(0, 0), 0, "no plugin pool, Threads Off");
    assert_eq!(wanted_realtime_for(0, 1), 1, "a plugin pool, Threads Off");
    assert_eq!(wanted_realtime_for(3, 2), 3, "the mixer's need is larger");
    assert_eq!(wanted_realtime_for(3, 0), 3);
}

#[test]
fn auto_sets_the_cap_and_off_sets_zero() {
    crate::settings::with_temp_config_home(|| {
        let (backend, _driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
        let engine = audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        let mut app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
        assert_eq!(app.threads, crate::settings::Threads::Auto, "the default");
        app.threads = crate::settings::Threads::Off;
        let audio = app.audio.as_ref().unwrap();
        audio.set_graph_cap(3);
        app.push_graph_settings(audio);
        assert_eq!(audio.graph_cap(), 0, "Off");
        app.threads = crate::settings::Threads::Auto;
        app.push_graph_settings(audio);
        assert!(
            crate::clap_host::global_thread_pool_if_built().is_some(),
            "Auto builds the pool"
        );
        let pool = crate::clap_host::global_thread_pool_if_built().unwrap();
        // The wanted count just changed, so the workers are rejoining.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while pool.real_time_workers() < pool.wanted_realtime()
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        app.push_graph_settings(audio);
        assert_eq!(audio.graph_cap(), app.graph_cap_now());
        let cores = crate::platform::cpu::performance_cores();
        assert!(audio.graph_cap() <= pool.real_time_workers().min(cores.saturating_sub(2)));
    });
}

#[test]
fn the_app_keeps_the_graph_serial_while_the_callback_priority_is_pending_or_not_real_time() {
    crate::settings::with_temp_config_home(|| {
        let (backend, driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
        driver.wait_for_callback_priority();
        let engine = audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        let app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
        let audio = app.audio.as_ref().unwrap();
        audio.set_graph_cap(3);
        app.push_graph_settings(audio);
        assert_eq!(audio.graph_cap(), 0, "pending");
        driver.settle_callback_priority(0);
        audio.set_graph_cap(3);
        app.push_graph_settings(audio);
        assert_eq!(audio.graph_cap(), 0, "not real-time");
    });
}
