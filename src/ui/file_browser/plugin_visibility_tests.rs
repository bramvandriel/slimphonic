use super::*;
use crate::plugin_format::PluginFormat;
use crate::settings::with_temp_config_home;
use crate::web_catalog::install::Record;
use std::sync::Arc;

pub(super) type Texts = Vec<(String, egui::Rect)>;

pub(super) fn clap(name: &str, id: &str, features: &[&str], path: &str) -> AnyPluginInfo {
    AnyPluginInfo::from_arc(Arc::new(crate::clap_host::ClapPluginInfo {
        path: path.into(),
        plugin_id: id.into(),
        name: name.into(),
        features: features.iter().map(|f| f.to_string()).collect(),
        ..Default::default()
    }))
}

/// A path inside a bundled plugin's directory: what makes a test plugin "Native".
pub(super) fn bundled_path(file: &str) -> String {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("plugins/slimphonic_delay");
    dir.join(file).to_string_lossy().into_owned()
}

/// "Native" is where a plugin is loaded from: a third-party plugin calling itself
/// "Slim ..." (even with a `com.slimphonic.` id) is not, a bundled binary is.
#[test]
fn a_plugin_named_slim_elsewhere_is_not_native() {
    let spoof = clap(
        "Slim Spoof",
        "com.slimphonic.spoof",
        &["instrument"],
        "/home/u/.clap/spoof.clap",
    );
    assert!(!is_native(&spoof));
    let bundled = clap(
        "Slim Delay",
        "com.slimphonic.delay",
        &[],
        &bundled_path("x.clap"),
    );
    assert!(is_native(&bundled));
}

fn cabinet() -> AnyPluginInfo {
    AnyPluginInfo::from_arc(Arc::new(crate::ladspa::LadspaPluginInfo {
        path: "/usr/lib/ladspa/caps.so".into(),
        index: 0,
        unique_id: 2601,
        label: "CabinetIII".into(),
        name: "C* CabinetIII".into(),
        maker: "Tim Goetze".into(),
        audio_in_count: 1,
        audio_out_count: 1,
        control_count: 0,
    }))
}

/// Four instruments (Native, Discovered, one hidden by the user, one by the Editor) and
/// four effects likewise; "Plain Synth" carries a Web install record.
fn app() -> SlimphonicApp {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    let synth = |n: &str, id: &str, path: &str| clap(n, id, &["instrument"], path);
    let fx = |n: &str, id: &str, f: &str| clap(n, id, &["audio-effect", f], "/fx.clap");
    let (bundled_synth, bundled_fx) = (bundled_path("t.clap"), bundled_path("d.clap"));
    app.available_plugins = vec![
        synth("Slim Test Synth", "com.slimphonic.t", &bundled_synth),
        synth("Plain Synth", "org.a.plain", "/home/u/.clap/plain.clap"),
        synth("User Hid Synth", "org.a.user", "/u.clap"),
        synth("Editor Hid Synth", "org.a.editor", "/e.clap"),
        clap(
            "Slim Test Delay",
            "com.slimphonic.d",
            &["audio-effect", "delay"],
            &bundled_fx,
        ),
        fx("Plain Fx", "org.b.plain", "reverb"),
        fx("User Hid Fx", "org.b.user", "reverb"),
        cabinet(),
    ];
    let record = Record {
        catalog_id: "plain".into(),
        version: "1".into(),
        files: vec![(PluginFormat::Clap, "/home/u/.clap/plain.clap".into())],
        installed_at: 0,
        data_dirs: Vec::new(),
        data_files: None,
    };
    app.web_catalog = crate::app_web_catalog::WebCatalog::for_tests(
        &["clap:org.a.editor", "ladspa:2601"],
        vec![record],
    );
    for id in ["org.a.user", "org.b.user"] {
        let key = crate::plugin_key::PluginKey::new(PluginFormat::Clap, id);
        app.web_catalog.prefs.set_hidden(&key, true).unwrap();
    }
    app
}

/// One Browser frame a second after the last, with the pointer parked in the Browser so
/// its keys are live; every text drawn, with where.
pub(super) fn frame(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    events: Vec<egui::Event>,
) -> Texts {
    fn walk(shape: &egui::Shape, out: &mut Texts) {
        match shape {
            egui::Shape::Text(t) => out.push((
                t.galley.text().to_string(),
                t.galley.rect.translate(t.pos.to_vec2()),
            )),
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
            _ => {}
        }
    }
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 700.0),
        )),
        time: Some(ctx.input(|i| i.time) + 0.1),
        events,
        ..Default::default()
    };
    let output = ctx.run(input, |ctx| app.draw_file_browser(ctx));
    let mut out = Vec::new();
    output.shapes.iter().for_each(|c| walk(&c.shape, &mut out));
    out
}

pub(super) fn is_text(drawn: &str, needle: &str) -> bool {
    drawn == needle || drawn.ends_with(&format!(" {needle}"))
}

pub(super) fn lists(texts: &Texts, needle: &str) -> bool {
    texts.iter().any(|(t, _)| is_text(t, needle))
}

pub(super) fn rect_of(texts: &Texts, needle: &str) -> egui::Rect {
    texts
        .iter()
        .find(|(t, _)| is_text(t, needle))
        .unwrap_or_else(|| panic!("{needle} is not drawn: {texts:?}"))
        .1
}

pub(super) fn y_of(texts: &Texts, needle: &str) -> f32 {
    rect_of(texts, needle).min.y
}

pub(super) fn button(pos: egui::Pos2, button: egui::PointerButton, pressed: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}

fn key(key: egui::Key) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}

/// Clicks the text `needle` with the left button.
pub(super) fn click_text(app: &mut SlimphonicApp, ctx: &egui::Context, needle: &str) {
    let pos = rect_of(&frame(app, ctx, Vec::new()), needle).center();
    let p = egui::PointerButton::Primary;
    frame(
        app,
        ctx,
        vec![egui::Event::PointerMoved(pos), button(pos, p, true)],
    );
    frame(app, ctx, vec![button(pos, p, false)]);
    frame(app, ctx, Vec::new());
}

/// Opens the right-click menu of the row `name`; the frame that draws it.
pub(super) fn open_menu(app: &mut SlimphonicApp, ctx: &egui::Context, name: &str) -> Texts {
    let pos = rect_of(&frame(app, ctx, Vec::new()), name).center();
    let s = egui::PointerButton::Secondary;
    frame(
        app,
        ctx,
        vec![egui::Event::PointerMoved(pos), button(pos, s, true)],
    );
    frame(app, ctx, vec![button(pos, s, false)]);
    frame(app, ctx, Vec::new());
    frame(app, ctx, Vec::new())
}

/// The row menu's entries (everything it can offer, by exact text).
fn menu_of(app: &mut SlimphonicApp, ctx: &egui::Context, name: &str) -> Vec<String> {
    let open = open_menu(app, ctx, name);
    let entries = [
        "Hide",
        "Unhide",
        "Uninstall",
        "Manual…",
        "Website…",
        "Support…",
    ];
    let shown = entries
        .iter()
        .filter(|e| open.iter().any(|(t, _)| t == *e))
        .map(|e| e.to_string())
        .collect();
    // Close it so the next row's menu starts clean.
    frame(
        app,
        ctx,
        vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    shown
}

#[test]
fn the_instruments_tab_draws_native_discovered_then_a_collapsed_hidden() {
    with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = app();
        app.left_tab = LeftTab::Instruments;
        let texts = frame(&mut app, &ctx, Vec::new());
        let (native, discovered, hidden) = (
            y_of(&texts, "Native"),
            y_of(&texts, "Discovered"),
            y_of(&texts, "Hidden"),
        );
        assert!(native < y_of(&texts, "Slim Test Synth"));
        assert!(native < discovered && discovered < y_of(&texts, "Plain Synth"));
        assert!(
            y_of(&texts, "Plain Synth") < hidden,
            "Hidden follows Discovered"
        );
        assert!(
            !lists(&texts, "User Hid Synth") && !lists(&texts, "Editor Hid Synth"),
            "collapsed by default: {texts:?}"
        );

        click_text(&mut app, &ctx, "Hidden");
        let open = frame(&mut app, &ctx, Vec::new());
        assert!(
            lists(&open, "User Hid Synth") && lists(&open, "Editor Hid Synth"),
            "{open:?}"
        );
        // A hidden row's hover (egui shows no tooltip to a test's pointer) says who hid it.
        let plugin = app.available_plugins[2].clone();
        let by = app.web_catalog.prefs.hidden_by(&plugin);
        assert!(plugin_row_hover(&plugin, by).ends_with("\nHidden by you."));
        let editor = app.available_plugins[3].clone();
        let by = app.web_catalog.prefs.hidden_by(&editor);
        assert!(plugin_row_hover(&editor, by).ends_with("\nHidden by the Editor."));
        assert!(!plugin_row_hover(&editor, None).contains("Hidden by"));
    });
}

#[test]
fn the_effects_tab_puts_hidden_below_its_groups() {
    with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = app();
        app.left_tab = LeftTab::Effects;
        let texts = frame(&mut app, &ctx, Vec::new());
        let hidden = y_of(&texts, "Hidden");
        for shown in [
            "Slim Test Delay",
            "Plain Fx",
            "Native",
            "Discovered",
            "Reverb",
            "Delay",
        ] {
            assert!(
                y_of(&texts, shown) < hidden,
                "{shown} sits above Hidden: {texts:?}"
            );
        }
        assert!(!lists(&texts, "User Hid Fx") && !lists(&texts, "C* CabinetIII"));
        click_text(&mut app, &ctx, "Hidden");
        let open = frame(&mut app, &ctx, Vec::new());
        assert!(
            lists(&open, "User Hid Fx") && lists(&open, "C* CabinetIII"),
            "{open:?}"
        );
        assert!(y_of(&open, "User Hid Fx") > hidden && y_of(&open, "C* CabinetIII") > hidden);
    });
}

/// The colour every text `needle` is painted in this frame.
fn colors_of(app: &mut SlimphonicApp, ctx: &egui::Context, needle: &str) -> Vec<egui::Color32> {
    fn walk(shape: &egui::Shape, needle: &str, out: &mut Vec<egui::Color32>) {
        match shape {
            egui::Shape::Text(t) if is_text(t.galley.text(), needle) => {
                out.push(t.override_text_color.unwrap_or(t.fallback_color))
            }
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, needle, out)),
            _ => {}
        }
    }
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 700.0),
        )),
        time: Some(ctx.input(|i| i.time) + 0.1),
        ..Default::default()
    };
    let output = ctx.run(input, |ctx| app.draw_file_browser(ctx));
    let mut out = Vec::new();
    output
        .shapes
        .iter()
        .for_each(|c| walk(&c.shape, needle, &mut out));
    out
}

/// Presses on `needle`, drags it 40 pt right and lets go.
fn drag_text(app: &mut SlimphonicApp, ctx: &egui::Context, needle: &str) {
    let at = rect_of(&frame(app, ctx, Vec::new()), needle).center();
    let p = egui::PointerButton::Primary;
    frame(app, ctx, vec![egui::Event::PointerMoved(at)]);
    frame(app, ctx, vec![button(at, p, true)]);
    for step in 1..=4 {
        let to = at + egui::vec2(10.0 * step as f32, 0.0);
        frame(app, ctx, vec![egui::Event::PointerMoved(to)]);
    }
}

/// A library file the scan could not load is listed under "Hidden" in both tabs, greyed,
/// neither selectable nor draggable, its reason on hover.
#[test]
fn an_unloadable_file_is_listed_greyed_under_hidden_in_both_tabs() {
    with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = app();
        app.unloadable_plugins = vec![UnloadablePlugin::new(
            PluginFormat::Clap,
            "/home/u/.clap/Broken.clap".into(),
            "no clap_entry symbol".into(),
        )];
        for tab in [LeftTab::Instruments, LeftTab::Effects] {
            app.left_tab = tab;
            let closed = frame(&mut app, &ctx, Vec::new());
            assert!(!lists(&closed, "Broken.clap"), "collapsed: {closed:?}");
            if !lists(&closed, "User Hid Synth") && !lists(&closed, "User Hid Fx") {
                click_text(&mut app, &ctx, "Hidden");
            }
            let open = frame(&mut app, &ctx, Vec::new());
            assert!(
                y_of(&open, "Broken.clap") > y_of(&open, "Hidden"),
                "{tab:?}: {open:?}"
            );
            let hidden_plugin = if tab == LeftTab::Instruments {
                "User Hid Synth"
            } else {
                "User Hid Fx"
            };
            assert_ne!(
                colors_of(&mut app, &ctx, "Broken.clap"),
                colors_of(&mut app, &ctx, hidden_plugin),
                "{tab:?}: greyed"
            );

            click_text(&mut app, &ctx, "Broken.clap");
            assert!(
                app.browser_selection.instrument.is_none()
                    && app.browser_selection.effect.is_none(),
                "{tab:?}: not selectable"
            );
            drag_text(&mut app, &ctx, "Broken.clap");
            assert!(app.dragging.is_none(), "{tab:?}: not draggable");
            frame(
                &mut app,
                &ctx,
                vec![button(
                    egui::pos2(0.0, 0.0),
                    egui::PointerButton::Primary,
                    false,
                )],
            );
            // The same gesture on a hidden plugin does drag: the check above is real.
            drag_text(&mut app, &ctx, hidden_plugin);
            assert!(app.dragging.is_some(), "{tab:?}: {hidden_plugin} drags");
            app.dragging = None;
            frame(
                &mut app,
                &ctx,
                vec![button(
                    egui::pos2(0.0, 0.0),
                    egui::PointerButton::Primary,
                    false,
                )],
            );
        }
        let hover = app.unloadable_plugins[0].hover_text();
        assert!(
            hover.contains("CLAP")
                && hover.contains("no clap_entry symbol")
                && hover.contains("/home/u/.clap/Broken.clap"),
            "{hover}"
        );
        // A query reaches it too.
        app.browser_filters
            .get_mut(LeftTab::Effects)
            .push_str("broken");
        assert!(lists(&frame(&mut app, &ctx, Vec::new()), "Broken.clap"));
    });
}

#[test]
fn a_query_lists_hidden_matches_and_leaves_the_header_collapsed_afterwards() {
    with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = app();
        app.left_tab = LeftTab::Instruments;
        app.browser_filters
            .get_mut(LeftTab::Instruments)
            .push_str("hid");
        let texts = frame(&mut app, &ctx, Vec::new());
        assert!(
            lists(&texts, "User Hid Synth") && lists(&texts, "Editor Hid Synth"),
            "{texts:?}"
        );
        assert!(!lists(&texts, "Plain Synth"));
        app.browser_filters.get_mut(LeftTab::Instruments).clear();
        let texts = frame(&mut app, &ctx, Vec::new());
        assert!(
            !lists(&texts, "User Hid Synth"),
            "collapsed again: {texts:?}"
        );
    });
}

#[test]
fn a_record_whose_file_the_project_holds_counts_as_in_use() {
    let record = crate::settings::Record {
        catalog_id: "x".into(),
        version: "1".into(),
        files: vec![(
            crate::plugin_format::PluginFormat::Vst3,
            PathBuf::from("/home/u/.vst3/X.vst3"),
        )],
        installed_at: 0,
        data_dirs: Vec::new(),
        data_files: None,
    };
    let inside = PathBuf::from("/home/u/.vst3/X.vst3/Contents/x86_64-linux/X.so");
    assert!(record_in_use(&record, &[inside]));
    assert!(!record_in_use(
        &record,
        &[PathBuf::from("/home/u/.clap/Y.clap")]
    ));
    assert!(!record_in_use(&record, &[]));
}

#[test]
fn the_row_menu_offers_hide_unhide_and_uninstall_and_no_links() {
    with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = app();
        app.left_tab = LeftTab::Instruments;
        assert_eq!(menu_of(&mut app, &ctx, "Slim Test Synth"), ["Hide"]);
        assert_eq!(
            menu_of(&mut app, &ctx, "Plain Synth"),
            ["Hide", "Uninstall"]
        );
        click_text(&mut app, &ctx, "Hidden");
        assert_eq!(menu_of(&mut app, &ctx, "User Hid Synth"), ["Unhide"]);
        assert_eq!(menu_of(&mut app, &ctx, "Editor Hid Synth"), ["Unhide"]);
        // The Effects tab's rows too (a CLAP descriptor's links are no longer offered).
        app.left_tab = LeftTab::Effects;
        assert_eq!(menu_of(&mut app, &ctx, "Plain Fx"), ["Hide"]);
    });
}

#[test]
fn clicking_hide_and_unhide_moves_the_row_and_saves() {
    with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = app();
        app.left_tab = LeftTab::Instruments;
        let plain = app.available_plugins[1].clone();
        let open = open_menu(&mut app, &ctx, "Plain Synth");
        let pos = rect_of(&open, "Hide").center();
        let p = egui::PointerButton::Primary;
        frame(
            &mut app,
            &ctx,
            vec![egui::Event::PointerMoved(pos), button(pos, p, true)],
        );
        frame(&mut app, &ctx, vec![button(pos, p, false)]);
        let texts = frame(&mut app, &ctx, Vec::new());
        assert!(
            !lists(&texts, "Plain Synth"),
            "moved under the collapsed Hidden: {texts:?}"
        );
        assert_eq!(
            app.web_catalog.prefs.hidden_by(&plain),
            Some(crate::plugin_prefs::HiddenBy::User)
        );
        assert!(crate::settings::load_plugin_prefs()
            .hidden
            .contains(&"clap:org.a.plain".to_string()));

        // Unhide an Editor-hidden one: it joins Discovered and an override is saved.
        click_text(&mut app, &ctx, "Hidden");
        let open = open_menu(&mut app, &ctx, "Editor Hid Synth");
        let pos = rect_of(&open, "Unhide").center();
        frame(
            &mut app,
            &ctx,
            vec![egui::Event::PointerMoved(pos), button(pos, p, true)],
        );
        frame(&mut app, &ctx, vec![button(pos, p, false)]);
        let texts = frame(&mut app, &ctx, Vec::new());
        assert!(
            y_of(&texts, "Editor Hid Synth") < y_of(&texts, "Hidden"),
            "{texts:?}"
        );
        assert_eq!(
            crate::settings::load_plugin_prefs().unhidden,
            ["clap:org.a.editor".to_string()]
        );
    });
}

#[test]
fn browse_for_more_is_the_effects_tabs_alone() {
    with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = app();
        app.left_tab = LeftTab::Effects;
        let texts = frame(&mut app, &ctx, Vec::new());
        assert!(lists(&texts, "Browse for more"), "{texts:?}");
        // Control: Left on the Effects tab steps the folder browser up.
        let start = app.plugin_browser.current_dir.clone();
        assert!(start.parent().is_some());
        frame(
            &mut app,
            &ctx,
            vec![egui::Event::PointerMoved(egui::pos2(40.0, 300.0))],
        );
        frame(&mut app, &ctx, vec![key(egui::Key::ArrowLeft)]);
        assert_ne!(app.plugin_browser.current_dir, start);

        app.plugin_browser.current_dir = start.clone();
        app.left_tab = LeftTab::Instruments;
        let texts = frame(&mut app, &ctx, Vec::new());
        assert!(!lists(&texts, "Browse for more"), "{texts:?}");
        frame(
            &mut app,
            &ctx,
            vec![egui::Event::PointerMoved(egui::pos2(40.0, 300.0))],
        );
        for k in [
            egui::Key::ArrowLeft,
            egui::Key::ArrowRight,
            egui::Key::Enter,
        ] {
            frame(&mut app, &ctx, vec![key(k)]);
        }
        assert_eq!(app.plugin_browser.current_dir, start);
    });
}

/// Both plugin tabs end in the "Manage plugins" button, which opens the dialog.
#[test]
fn the_manage_plugins_button_opens_the_dialog_from_either_tab() {
    with_temp_config_home(|| {
        for tab in [LeftTab::Instruments, LeftTab::Effects] {
            let mut app = app();
            app.left_tab = tab;
            let ctx = crate::fonts::context();
            click_text(&mut app, &ctx, "Manage plugins");
            assert!(app.web_tab.manager.is_some(), "{tab:?}");
        }
    });
}
