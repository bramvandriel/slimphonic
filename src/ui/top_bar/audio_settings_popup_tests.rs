use crate::SlimphonicApp;
use eframe::egui;

/// With Auto the CPU popup grows three rows; they must not stretch it.
#[test]
fn the_cpu_popup_stays_a_sane_width_with_the_threads_rows() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        app.threads = crate::settings::Threads::Auto;
        let popup_id = egui::Id::new("cpu_test_popup");
        let mut width = 0.0;
        for _ in 0..3 {
            let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
                let ctx = &ui.ctx().clone();
                egui::Area::new(popup_id).show(ctx, |ui| {
                    // The popup's own width: its min width, room to grow a little.
                    ui.set_min_width(280.0);
                    ui.set_max_width(320.0);
                    app.draw_threads_rows(ui);
                    width = ui.min_rect().width();
                });
            });
        }
        assert!((280.0..=320.0).contains(&width), "CPU popup width {width}");
        let (cores, workers, _) = app.threads_readout();
        assert!(cores.starts_with("using 1 of "), "{cores}");
        assert!(
            workers.ends_with(" workers real-time") || workers.starts_with("no workers"),
            "{workers}"
        );
    });
}

/// The popup is a fixed width, about 66 characters of the body font, whatever its rows hold
/// (this summary is short: the wrapping itself is egui's), and the summary's separator glyphs
/// must render.
#[test]
fn the_audio_popup_is_a_fixed_width_and_the_realtime_glyphs_render() {
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx.clone(), None, None);
    app.dialogs.audio_settings_popup_open = true;
    for _ in 0..3 {
        let _ =
            crate::headless_frame::run_frame(&ctx, Default::default(), |ui| app.draw_top_bar(ui));
    }
    for c in ['·', '…'] {
        assert!(
            ctx.fonts_mut(|f| f.has_glyph(&egui::FontId::default(), c)),
            "glyph {c:?} has no covering font"
        );
    }
    let width = ctx
        .memory(|m| m.area_rect(egui::Id::new(super::AUDIO_SETTINGS_POPUP)))
        .expect("popup drawn")
        .width();
    let chars = width / ctx.fonts_mut(|f| f.glyph_width(&egui::FontId::default(), 'n'));
    assert!(
        (60.0..80.0).contains(&chars),
        "Audio popup is {chars} characters wide"
    );
}

/// The popup names where the sound goes: the engine's output text, not just the driver.
#[test]
fn the_audio_popup_shows_the_output_device_text() {
    let (backend, _driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
    let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx.clone(), Some(engine), None);
    app.dialogs.audio_settings_popup_open = true;
    let mut time = 0.0;
    popup_frame(&mut app, &ctx, &mut time, vec![]);
    let out = popup_frame(&mut app, &ctx, &mut time, vec![]);
    assert!(super::cpu_popup_tests::text_rect(&out, "Fake device").is_some());
}

/// Clicks "Reconnect audio" in the open Audio popup of an app on a fake backend set up by
/// `script`; returns the driver.
fn click_reconnect(
    script: impl FnOnce(&crate::audio_backend::fake::FakeDriver),
) -> (SlimphonicApp, crate::audio_backend::fake::FakeDriver) {
    let (backend, driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
    script(&driver);
    let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx.clone(), Some(engine), None);
    app.dialogs.audio_settings_popup_open = true;
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 800.0));
    let mut time = 0.0;
    let mut frame = |app: &mut SlimphonicApp, events: Vec<egui::Event>| {
        time += 0.05;
        let input = egui::RawInput {
            screen_rect: Some(screen),
            time: Some(time),
            events,
            ..Default::default()
        };
        crate::headless_frame::run_frame(&ctx, input, |ui| app.draw_top_bar(ui))
    };
    frame(&mut app, vec![]);
    let open = frame(&mut app, vec![]);
    let pos = super::cpu_popup_tests::text_rect(&open, "Reconnect audio")
        .expect("the Reconnect audio pill")
        .center();
    let pressed = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(&mut app, vec![egui::Event::PointerMoved(pos)]);
    frame(&mut app, vec![pressed(true)]);
    frame(&mut app, vec![pressed(false)]);
    (app, driver)
}

/// A popup frame runner for an app with no engine and `error` as its start failure.
fn engineless_app(error: &str) -> (SlimphonicApp, egui::Context) {
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx.clone(), None, Some(error.to_string()));
    app.dialogs.audio_settings_popup_open = true;
    (app, ctx)
}

fn popup_frame(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    time: &mut f64,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    *time += 0.05;
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 800.0),
        )),
        time: Some(*time),
        events,
        ..Default::default()
    };
    crate::headless_frame::run_frame(ctx, input, |ui| app.draw_top_bar(ui))
}

/// Clicks `text` where `shown` drew it; the frame after.
fn click_text(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    time: &mut f64,
    shown: &egui::FullOutput,
    text: &str,
) -> egui::FullOutput {
    let pos = super::cpu_popup_tests::text_rect(shown, text)
        .unwrap_or_else(|| panic!("{text} is not shown"))
        .center();
    let button = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    popup_frame(app, ctx, time, vec![egui::Event::PointerMoved(pos)]);
    popup_frame(app, ctx, time, vec![button(true)]);
    popup_frame(app, ctx, time, vec![button(false)]);
    popup_frame(app, ctx, time, vec![])
}

/// The Top menu has no Audio button; Settings lists "Audio…" first and it opens the dialog.
#[test]
fn settings_lists_audio_first_and_it_opens_the_dialog() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, ctx) = engineless_app("failed");
        app.dialogs.audio_settings_popup_open = false;
        let mut time = 0.0;
        popup_frame(&mut app, &ctx, &mut time, vec![]);
        let bar = popup_frame(&mut app, &ctx, &mut time, vec![]);
        let find = |o: &egui::FullOutput, t: &str| super::cpu_popup_tests::text_rect(o, t);
        assert!(
            find(&bar, "Audio").is_none(),
            "no Audio button in the Top menu"
        );
        let menu = click_text(&mut app, &ctx, &mut time, &bar, "Settings");
        let audio = find(&menu, "Audio…").expect("the Audio… entry");
        assert!(audio.top() < find(&menu, "Control scheme…").unwrap().top());
        let dialog = click_text(&mut app, &ctx, &mut time, &menu, "Audio…");
        assert!(
            find(&dialog, "Backend").is_some(),
            "the dialog shows its rows"
        );
    });
}

#[test]
fn with_no_engine_the_audio_popup_still_offers_the_backend_row_and_the_failure() {
    crate::settings::with_temp_config_home(|| {
        let error = "JACK: the server refused client";
        let (mut app, ctx) = engineless_app(error);
        let mut time = 0.0;
        popup_frame(&mut app, &ctx, &mut time, vec![]);
        let open = popup_frame(&mut app, &ctx, &mut time, vec![]);
        let find = |t: &str| super::cpu_popup_tests::text_rect(&open, t);
        assert!(find("Backend").is_some(), "the Backend row");
        assert!(find(error).is_some(), "the failure line");
        assert!(
            find("Auto").is_some(),
            "the dropdown shows the saved choice"
        );
    });
}

#[test]
fn choosing_a_backend_with_no_engine_saves_the_setting() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, ctx) = engineless_app("failed");
        let mut time = 0.0;
        popup_frame(&mut app, &ctx, &mut time, vec![]);
        let open = popup_frame(&mut app, &ctx, &mut time, vec![]);
        let listed = click_text(&mut app, &ctx, &mut time, &open, "Auto");
        let option =
            crate::settings::BackendSetting::Only(crate::audio_backend::BackendId::Cpal).label();
        click_text(&mut app, &ctx, &mut time, &listed, option);
        assert_eq!(
            crate::settings::load_backend(),
            crate::settings::BackendSetting::Only(crate::audio_backend::BackendId::Cpal)
        );
    });
}

/// The open Audio popup of an app on `FakeBackend::windows` with nothing picked, its device
/// under the drivers, and its second frame.
fn driver_popup(
    installed: &[&str],
    time: &mut f64,
) -> (
    SlimphonicApp,
    egui::Context,
    crate::audio_backend::fake::FakeDriver,
    egui::FullOutput,
) {
    let (backend, driver, _) = crate::audio_backend::fake::FakeBackend::windows(installed, None);
    let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx.clone(), Some(engine), None);
    app.dialogs.audio_settings_popup_open = true;
    popup_frame(&mut app, &ctx, time, vec![]);
    let open = popup_frame(&mut app, &ctx, time, vec![]);
    (app, ctx, driver, open)
}

#[test]
fn a_driver_picked_in_the_audio_popup_opens_a_frame_after_its_line() {
    crate::settings::with_temp_config_home(|| {
        let mut time = 0.0;
        let names = ["Alpha", "Beta", "Gamma"];
        let (mut app, ctx, driver, open) = driver_popup(&names, &mut time);
        let find = |o: &egui::FullOutput, t: &str| super::cpu_popup_tests::text_rect(o, t);
        let level = |t| find(&open, t).unwrap().center().y;
        assert!((level("Driver:") - level("None")).abs() < 0.5, "one line");
        let refused = "Beta never started playing and cannot be used.";
        let current = crate::audio_backend::BackendId::Cpal.name();
        for (refusal, said, saved) in [
            (
                Some(refused),
                format!("{refused} Still playing through {current}."),
                None,
            ),
            (
                None,
                "Audio backend: Low-latency driver".to_string(),
                Some("Beta"),
            ),
        ] {
            let list = click_text(&mut app, &ctx, &mut time, &open, "None");
            assert!(names.iter().all(|name| find(&list, name).is_some()));
            let opens = driver.requests().len();
            click_text(&mut app, &ctx, &mut time, &list, "Beta");
            assert_eq!(app.status.text(), Some("Opening Beta…"));
            assert_eq!(driver.requests().len(), opens, "not yet");
            if let Some(why) = refusal {
                driver.fail_next_open(why);
            }
            app.open_asked_driver();
            assert_eq!(app.status.text(), Some(said.as_str()));
            assert_eq!(crate::settings::load_audio_driver().as_deref(), saved);
        }
        // A size picked now is the driver's, and kept for it.
        app.ask_for_driver(&ctx, Some("Beta".to_string()), Some(2_048));
        app.open_asked_driver();
        assert_eq!(driver.requests().last().unwrap().buffer_frames, Some(2_048));
        assert_eq!(crate::settings::load_driver_buffer("Beta"), Some(2_048));
    });
}

/// Only Windows shows the row without a driver.
#[cfg(windows)]
#[test]
fn with_no_driver_installed_the_driver_row_is_grey_and_says_why() {
    crate::settings::with_temp_config_home(|| {
        let mut time = 0.0;
        let (mut app, ctx, _, open) = driver_popup(&[], &mut time);
        let row = super::cpu_popup_tests::text_rect(&open, "None").unwrap();
        let onto = egui::Event::PointerMoved(row.center());
        popup_frame(&mut app, &ctx, &mut time, vec![onto]);
        // Long enough for the hover text, which only a grey row has.
        time += 2.0;
        popup_frame(&mut app, &ctx, &mut time, vec![]);
        let hover = popup_frame(&mut app, &ctx, &mut time, vec![]);
        let why = crate::texts::text("audio.no_driver");
        assert!(super::cpu_popup_tests::text_rect(&hover, why).is_some());
    });
}

#[test]
fn the_audio_popups_reconnect_audio_relinks_under_a_linking_backend() {
    use crate::audio_backend::{OutputLinks, Relink};
    crate::settings::with_temp_config_home(|| {
        let (app, driver) = click_reconnect(|driver| {
            driver.set_output_links(OutputLinks::Linked);
            driver.set_relink_result(Relink::Linked {
                to: "system".to_string(),
            });
        });
        assert_eq!(driver.relinks(), vec![std::time::Duration::from_secs(2)]);
        assert_eq!(
            app.status.text(),
            Some("Audio output reconnected to system.")
        );
    });
}

#[test]
fn the_audio_popups_reconnect_audio_rebuilds_the_stream_elsewhere() {
    crate::settings::with_temp_config_home(|| {
        let (app, driver) = click_reconnect(|_| {});
        assert_eq!(
            driver.requests().len(),
            2,
            "the first stream and its rebuild"
        );
        assert_eq!(app.status.text(), Some("Audio output reconnected."));
    });
}
