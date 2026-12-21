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
        let click = |app: &mut SlimphonicApp, time: &mut f64, pos: egui::Pos2| {
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            popup_frame(app, &ctx, time, vec![egui::Event::PointerMoved(pos)]);
            popup_frame(app, &ctx, time, vec![button(true)]);
            popup_frame(app, &ctx, time, vec![button(false)])
        };
        click(
            &mut app,
            &mut time,
            find(&bar, "Settings").expect("Settings").center(),
        );
        let menu = popup_frame(&mut app, &ctx, &mut time, vec![]);
        let audio = find(&menu, "Audio…").expect("the Audio… entry");
        assert!(audio.top() < find(&menu, "Control scheme…").unwrap().top());
        click(&mut app, &mut time, audio.center());
        let dialog = popup_frame(&mut app, &ctx, &mut time, vec![]);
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
        let click = |app: &mut SlimphonicApp, time: &mut f64, pos: egui::Pos2| {
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            popup_frame(app, &ctx, time, vec![egui::Event::PointerMoved(pos)]);
            popup_frame(app, &ctx, time, vec![button(true)]);
            popup_frame(app, &ctx, time, vec![button(false)])
        };
        let combo = super::cpu_popup_tests::text_rect(&open, "Auto")
            .unwrap()
            .center();
        click(&mut app, &mut time, combo);
        let listed = popup_frame(&mut app, &ctx, &mut time, vec![]);
        let option =
            crate::settings::BackendSetting::Only(crate::audio_backend::BackendId::Cpal).label();
        let at = super::cpu_popup_tests::text_rect(&listed, option)
            .expect("the options list")
            .center();
        click(&mut app, &mut time, at);
        assert_eq!(
            crate::settings::load_backend(),
            crate::settings::BackendSetting::Only(crate::audio_backend::BackendId::Cpal)
        );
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
