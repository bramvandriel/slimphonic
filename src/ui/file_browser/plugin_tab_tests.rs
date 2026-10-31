use super::*;

fn frame(app: &mut SlimphonicApp, ctx: &egui::Context, events: Vec<egui::Event>) {
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 700.0));
    let mut all = vec![egui::Event::PointerMoved(egui::pos2(40.0, 300.0))];
    all.extend(events);
    let input = egui::RawInput {
        screen_rect: Some(screen),
        events: all,
        ..Default::default()
    };
    let _ = ctx.run(input, |ctx| app.draw_file_browser(ctx));
}

fn enter() -> egui::Event {
    egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}

fn native(app: &SlimphonicApp, name: &str) -> Option<AnyPluginInfo> {
    app.available_plugins
        .iter()
        .find(|p| p.name() == name)
        .cloned()
}

#[test]
fn a_plugin_link_opens_only_as_http_or_https() {
    let ctx = crate::fonts::context();
    for bad in ["file:///etc/passwd", "javascript:alert(1)", "xdg-open", ""] {
        assert!(open_url(&ctx, bad).is_err(), "{bad}");
    }
    assert!(open_url(&ctx, "https://example.org/manual").is_ok());
}

#[test]
fn enter_on_a_selected_instrument_adds_a_track_and_clears_the_selection() {
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx.clone(), None, None);
    let Some(synth) = native(&app, "Slim Triadic Synth") else {
        eprintln!("skipping: Slim Triadic Synth not scanned");
        return;
    };
    app.left_tab = LeftTab::Instruments;
    frame(&mut app, &ctx, Vec::new()); // the pointer makes the Browser active
    assert!(app.browser_active);
    let before = app.tracks.len();
    app.browser_selection.instrument = Some(NavItem::Item(synth));
    frame(&mut app, &ctx, vec![enter()]);
    assert_eq!(app.tracks.len(), before + 1);
    assert!(app.browser_selection.instrument.is_none());
}

#[test]
fn the_effects_tab_keeps_its_own_selection_and_moves_it_with_the_arrows() {
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx.clone(), None, None);
    app.left_tab = LeftTab::Effects;
    frame(&mut app, &ctx, Vec::new());
    let down = egui::Event::Key {
        key: egui::Key::ArrowDown,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    frame(&mut app, &ctx, vec![down]);
    match &app.browser_selection.effect {
        Some(NavItem::Item(p)) => assert!(!p.is_instrument(), "{} is an instrument", p.name()),
        Some(NavItem::Dir(_) | NavItem::Web(_)) => {}
        None => panic!("ArrowDown selects the first row"),
    }
    assert!(
        app.browser_selection.instrument.is_none(),
        "the Instruments tab is untouched"
    );
}
