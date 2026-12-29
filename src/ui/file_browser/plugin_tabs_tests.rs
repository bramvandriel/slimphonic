//! Test-only: the Instruments and Effects tabs through the real Browser: visibility tiers, grouping, From web, selection.

use super::*;
use crate::platform::os::Os;
use crate::plugin_format::PluginFormat;
use crate::settings::with_temp_config_home;
use crate::web_catalog::install::Record;
use std::sync::Arc;

/// Tall enough for every bundled plugin's Browser row, with room for the next ones.
const SCREEN: egui::Vec2 = egui::vec2(1200.0, 1600.0);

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
    let dir = crate::plugin_library::bundled_plugin_dir("slimphonic_delay");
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

/// The effect the Editor hides: a LADSPA one where LADSPA exists, a CLAP one elsewhere (a
/// LADSPA key is not a plugin key there), so the hidden tier is tested on every system.
#[cfg(target_os = "linux")]
const EDITOR_HID_FX: (&str, &str) = ("C* CabinetIII", "ladspa:2601");
#[cfg(not(target_os = "linux"))]
const EDITOR_HID_FX: (&str, &str) = ("Editor Hid Fx", "clap:org.b.editor");

#[cfg(not(target_os = "linux"))]
fn editor_hidden_fx() -> AnyPluginInfo {
    clap(
        EDITOR_HID_FX.0,
        "org.b.editor",
        &["audio-effect", "reverb"],
        "/fx.clap",
    )
}

#[cfg(target_os = "linux")]
fn editor_hidden_fx() -> AnyPluginInfo {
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
        editor_hidden_fx(),
    ];
    let record = Record {
        catalog_id: "plain".into(),
        version: "1".into(),
        files: vec![(PluginFormat::Clap, "/home/u/.clap/plain.clap".into())],
        installed_at: 0,
        data_dirs: Vec::new(),
        data_files: None,
        content: None,
    };
    app.web_catalog = crate::app_web_catalog::WebCatalog::for_tests(
        &["clap:org.a.editor", EDITOR_HID_FX.1],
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
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SCREEN)),
        time: Some(ctx.input(|i| i.time) + 0.1),
        events,
        ..Default::default()
    };
    let output = crate::headless_frame::run_frame(ctx, input, |ui| app.draw_file_browser(ui));
    // The next frame's start, where a click's busy job runs.
    app.run_busy_jobs(ctx);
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
        assert!(native < y_of(&texts, "Test Synth"));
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
        let instrument = crate::HostedKind::Instrument;
        assert!(plugin_row_hover(&plugin, instrument, by).ends_with("\nHidden by you."));
        let editor = app.available_plugins[3].clone();
        let by = app.web_catalog.prefs.hidden_by(&editor);
        assert!(plugin_row_hover(&editor, instrument, by).ends_with("\nHidden by the Editor."));
        assert!(!plugin_row_hover(&editor, instrument, None).contains("Hidden by"));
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
            "Test Delay",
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
        let editor_hid = EDITOR_HID_FX.0;
        assert!(!lists(&texts, "User Hid Fx") && !lists(&texts, editor_hid));
        click_text(&mut app, &ctx, "Hidden");
        let open = frame(&mut app, &ctx, Vec::new());
        assert!(
            lists(&open, "User Hid Fx") && lists(&open, editor_hid),
            "{open:?}"
        );
        assert!(y_of(&open, "User Hid Fx") > hidden && y_of(&open, editor_hid) > hidden);
    });
}

/// `app()` with a third-party CLAP note effect, "Arp Thing".
fn app_with_a_midi_effect() -> SlimphonicApp {
    let mut app = app();
    app.available_plugins.push(clap(
        "Arp Thing",
        "org.c.arp",
        &["note-effect"],
        "/arp.clap",
    ));
    app
}

#[test]
fn a_discovered_midi_effect_is_listed_under_discovered_midi_first() {
    with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = app_with_a_midi_effect();
        app.left_tab = LeftTab::Effects;
        let texts = frame(&mut app, &ctx, Vec::new());
        assert!(
            !lists(&texts, "MIDI effects"),
            "no separate entry: {texts:?}"
        );
        let (discovered, group) = (y_of(&texts, "Discovered"), y_of(&texts, "MIDI"));
        let arp = y_of(&texts, "Arp Thing");
        assert!(y_of(&texts, "Native") < discovered, "{texts:?}");
        assert!(discovered < group && group < arp, "{texts:?}");
        assert!(arp < y_of(&texts, "Plain Fx"), "MIDI is first: {texts:?}");
        // Its hover says where it goes.
        let arp = app.available_plugins.last().unwrap().clone();
        let kind = app.web_catalog.prefs.kind_of(&arp);
        assert_eq!(kind, crate::HostedKind::MidiEffect);
        let hover = plugin_row_hover(&arp, kind, None);
        assert!(
            hover.contains(texts::text("browser.midi_effect_row")),
            "{hover}"
        );

        app.left_tab = LeftTab::Instruments;
        let texts = frame(&mut app, &ctx, Vec::new());
        assert!(!lists(&texts, "Arp Thing") && !lists(&texts, "MIDI"));
    });
}

/// The catalogue's kind beats the scan's: Surge XT scans as an instrument, the catalogue
/// files it as a MIDI effect, so it leaves the Instruments tab for the Effects tab's MIDI group.
#[test]
#[cfg(target_os = "linux")]
fn a_scanned_instrument_the_catalogue_calls_a_midi_effect_is_listed_as_one() {
    with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = app();
        app.web_catalog.prefs = crate::plugin_prefs::PluginPrefs::from_catalog(
            &crate::web_catalog::manifest::Catalog::embedded_with_midi_effect("surge-xt"),
        );
        let surge = clap(
            "Surge Row",
            "org.surge-synth-team.surge-xt",
            &["instrument"],
            "/s.clap",
        );
        assert_eq!(
            surge.kind(),
            crate::HostedKind::Instrument,
            "the scan's answer"
        );
        app.available_plugins.push(surge);
        app.left_tab = LeftTab::Instruments;
        assert!(!lists(&frame(&mut app, &ctx, Vec::new()), "Surge Row"));
        app.left_tab = LeftTab::Effects;
        let texts = frame(&mut app, &ctx, Vec::new());
        assert!(
            y_of(&texts, "MIDI") < y_of(&texts, "Surge Row"),
            "{texts:?}"
        );
    });
}

#[test]
fn a_midi_row_has_no_category_menu_and_a_search_finds_it() {
    with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = app_with_a_midi_effect();
        app.left_tab = LeftTab::Effects;
        let menu = open_menu(&mut app, &ctx, "Arp Thing");
        assert!(
            lists(&menu, "Hide") && !lists(&menu, "Category"),
            "{menu:?}"
        );
        let mut app = app_with_a_midi_effect();
        app.left_tab = LeftTab::Effects;
        app.browser_filters
            .get_mut(LeftTab::Effects)
            .push_str("arp");
        let texts = frame(&mut app, &ctx, Vec::new());
        assert!(lists(&texts, "Arp Thing"), "{texts:?}");
    });
}

/// Double-clicks the row `name` in the current tab.
fn double_click_row(app: &mut SlimphonicApp, ctx: &egui::Context, name: &str) {
    let pos = rect_of(&frame(app, ctx, Vec::new()), name).center();
    let p = egui::PointerButton::Primary;
    frame(app, ctx, vec![egui::Event::PointerMoved(pos)]);
    for _ in 0..2 {
        frame(app, ctx, vec![button(pos, p, true)]);
        frame(app, ctx, vec![button(pos, p, false)]);
    }
    frame(app, ctx, Vec::new());
}

/// A double-click on a MIDI effect appends it to the selected track's MIDI effects as one
/// undo step, its audio chain untouched; with Master shown it is refused with a status line.
#[test]
fn a_double_click_on_a_midi_effect_appends_it_to_the_selected_tracks_midi_effects() {
    with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        // A real Delay, filed as a MIDI effect, so the load succeeds.
        let path = crate::plugin_library::bundled_clap("slimphonic_delay", "delay.clap");
        let mut info = crate::clap_host::plugins_in_file(&path)
            .expect("the bundled plugin scans")
            .remove(0);
        info.features.push("note-effect".into());
        let arp = AnyPluginInfo::from_arc(Arc::new(info));
        let name = arp.display_name().to_string();
        app.available_plugins = vec![arp];
        let idx = app.add_empty_instrument_track();
        app.select_track(idx);
        app.left_tab = LeftTab::Effects;
        let track = app.tracks[idx].track.clone();
        let steps = app.undo.undo_stack.len();

        double_click_row(&mut app, &ctx, &name);
        assert_eq!(track.midi_effects.snapshot().len(), 1, "on the MIDI chain");
        assert!(
            track.effects.snapshot().is_empty(),
            "not on the audio chain"
        );
        assert_eq!(app.undo.undo_stack.len(), steps + 1, "one undo step");

        app.selection = crate::Selection::Master;
        double_click_row(&mut app, &ctx, &name);
        assert_eq!(track.midi_effects.snapshot().len(), 1, "nothing added");
        let msg = app.status.text().unwrap_or_default().to_string();
        assert!(msg.contains("Master takes no MIDI effects"), "{msg}");
    });
}

/// A double-click on a MIDI effect adds it to a selected Group's MIDI chain when the Group
/// has an instrument below it; a Group of only audio tracks refuses it and says why.
#[test]
fn a_double_click_on_a_midi_effect_adds_it_to_the_selected_groups_midi_chain() {
    with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        // A real Delay, filed as a MIDI effect, so the load succeeds.
        let path = crate::plugin_library::bundled_clap("slimphonic_delay", "delay.clap");
        let mut info = crate::clap_host::plugins_in_file(&path)
            .expect("the bundled plugin scans")
            .remove(0);
        info.features.push("note-effect".into());
        let arp = AnyPluginInfo::from_arc(Arc::new(info));
        let name = arp.display_name().to_string();
        app.available_plugins = vec![arp];
        app.left_tab = LeftTab::Effects;
        let group_of = |app: &mut SlimphonicApp, kind: Option<crate::InstrumentKind>| {
            let idx = match kind {
                Some(kind) => app.add_track(kind),
                None => app.add_empty_instrument_track(),
            };
            let id = app.tracks[idx].id;
            let group = app.group_tracks(&[id]).expect("grouped");
            app.tracks.iter().position(|t| t.id == group).unwrap()
        };

        let with_instrument = group_of(&mut app, None);
        app.select_track(with_instrument);
        let track = app.tracks[with_instrument].track.clone();
        let steps = app.undo.undo_stack.len();
        double_click_row(&mut app, &ctx, &name);
        assert_eq!(
            track.midi_effects.snapshot().len(),
            1,
            "on the Group's MIDI chain"
        );
        assert!(
            track.effects.snapshot().is_empty(),
            "not on its audio chain"
        );
        assert_eq!(app.undo.undo_stack.len(), steps + 1, "one undo step");

        let audio_only = group_of(&mut app, Some(crate::InstrumentKind::Sample));
        app.select_track(audio_only);
        let track = app.tracks[audio_only].track.clone();
        let group_name = app.tracks[audio_only].name.clone();
        double_click_row(&mut app, &ctx, &name);
        assert!(track.midi_effects.snapshot().is_empty(), "nothing added");
        let msg = app.status.text().unwrap_or_default().to_string();
        assert_eq!(
            msg,
            format!("{group_name} has no instruments below it: it takes no MIDI effects")
        );
    });
}

/// The committed Arpeggiatore as the app's scan reports it.
fn bundled_arpeggiatore() -> AnyPluginInfo {
    let path = crate::plugin_library::bundled_clap("slimphonic_arpeggiatore", "arpeggiatore.clap");
    let info = crate::clap_host::plugins_in_file(&path)
        .expect("the committed Arpeggiatore scans")
        .remove(0);
    AnyPluginInfo::from_arc(Arc::new(info))
}

/// Bundled, it is listed once, under Native > MIDI, above the audio effects' groups, and not
/// in the Instruments tab; a
/// double-click puts it on the selected track's MIDI chain.
#[test]
fn the_committed_arpeggiatore_is_listed_under_native_midi_only() {
    with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = app();
        app.available_plugins.push(bundled_arpeggiatore());
        app.left_tab = LeftTab::Effects;
        let texts = frame(&mut app, &ctx, Vec::new());
        let name = "Arpeggiatore";
        let rows = texts.iter().filter(|(t, _)| is_text(t, name)).count();
        assert_eq!(rows, 1, "{texts:?}");
        let arp = y_of(&texts, name);
        assert!(!lists(&texts, "MIDI effects"), "{texts:?}");
        let group = y_of(&texts, "MIDI");
        assert!(y_of(&texts, "Native") < group && group < arp, "{texts:?}");
        for after in ["Test Delay", "Plain Fx"] {
            assert!(arp < y_of(&texts, after), "{after} follows: {texts:?}");
        }
        app.left_tab = LeftTab::Instruments;
        let texts = frame(&mut app, &ctx, Vec::new());
        assert!(!lists(&texts, name), "{texts:?}");

        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        app.available_plugins = vec![bundled_arpeggiatore()];
        let idx = app.add_empty_instrument_track();
        app.select_track(idx);
        app.left_tab = LeftTab::Effects;
        let track = app.tracks[idx].track.clone();
        double_click_row(&mut app, &ctx, name);
        assert_eq!(track.midi_effects.snapshot().len(), 1, "on the MIDI chain");
        assert!(
            track.effects.snapshot().is_empty(),
            "not on the audio chain"
        );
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
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SCREEN)),
        time: Some(ctx.input(|i| i.time) + 0.1),
        ..Default::default()
    };
    let output = crate::headless_frame::run_frame(ctx, input, |ui| app.draw_file_browser(ui));
    // The next frame's start, where a click's busy job runs.
    app.run_busy_jobs(ctx);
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
            // (The "Hidden" header clicked above is selected; its rows are what must not be.)
            assert!(
                [
                    &app.browser_selection.instrument.selected,
                    &app.browser_selection.effect.selected
                ]
                .iter()
                .all(|s| matches!(s, None | Some(NavItem::Group(_)))),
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
        content: None,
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
        assert_eq!(menu_of(&mut app, &ctx, "Test Synth"), ["Hide"]);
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
fn the_effects_tab_has_no_browse_for_more() {
    with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = app();
        for tab in [LeftTab::Effects, LeftTab::Instruments] {
            app.left_tab = tab;
            let texts = frame(&mut app, &ctx, Vec::new());
            assert!(!lists(&texts, "Browse for more"), "{tab:?}: {texts:?}");
        }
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

/// Where no catalogue ships: no "From web" section and no Manage plugins button.
#[test]
fn no_from_web_section_and_no_manage_button_without_a_catalogue() {
    with_temp_config_home(|| {
        for tab in [LeftTab::Instruments, LeftTab::Effects] {
            let mut app = app();
            app.left_tab = tab;
            let ctx = crate::fonts::context();
            for os in [Os::Linux, Os::Windows] {
                let _here = crate::web_catalog::PretendOs::new(os);
                let texts = frame(&mut app, &ctx, Vec::new());
                assert!(
                    texts.iter().any(|(t, _)| t == "Manage plugins"),
                    "{tab:?} shows the button on {os:?}"
                );
            }
            let _off = crate::web_catalog::PretendOs::new(Os::MacOs);
            let texts = frame(&mut app, &ctx, Vec::new());
            for gone in ["Manage plugins", "From web"] {
                assert!(
                    !texts.iter().any(|(t, _)| t.contains(gone)),
                    "{tab:?} {gone}"
                );
            }
        }
    });
}

mod effects_grouping {
    use super::super::navigation_tests::{frame, lists};
    use super::*;

    fn surge_pair() -> [AnyPluginInfo; 2] {
        [
            AnyPluginInfo::from_arc(std::sync::Arc::new(crate::vst3_host::Vst3PluginInfo {
                so_path: "/usr/lib/vst3/Surge XT.vst3".into(),
                class_id: [
                    0xab, 0xcd, 0xef, 0x01, 0x91, 0x82, 0xfa, 0xeb, 0x56, 0x6d, 0x62, 0x41, 0x53,
                    0x67, 0x58, 0x54,
                ],
                name: "Surge XT".into(),
                is_instrument: true,
                sub_categories: String::new(),
                replaces: Vec::new(),
            })),
            AnyPluginInfo::from_arc(std::sync::Arc::new(crate::clap_host::ClapPluginInfo {
                plugin_id: "org.surge-synth-team.surge-xt".into(),
                name: "Surge XT".into(),
                features: vec!["instrument".into()],
                ..Default::default()
            })),
        ]
    }

    #[test]
    // Linux only: the categories come from the catalogue, which exists on Linux only (docs/windows-port.md, decision 5).
    #[cfg(target_os = "linux")]
    fn a_plugin_installed_in_both_formats_is_listed_once_but_kept_in_the_scan() {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        app.left_tab = LeftTab::Instruments;
        app.available_plugins = surge_pair().to_vec();
        let texts = frame(&mut app, &ctx, Vec::new());
        let rows = texts
            .iter()
            .filter(|(t, _)| t.ends_with("Surge XT"))
            .count();
        assert_eq!(rows, 1, "{texts:?}");
        assert_eq!(app.available_plugins.len(), 2);
        // Without its CLAP sibling the VST3 shows.
        app.available_plugins.truncate(1);
        let texts = frame(&mut app, &ctx, Vec::new());
        assert_eq!(
            texts
                .iter()
                .filter(|(t, _)| t.ends_with("Surge XT"))
                .count(),
            1
        );
    }

    fn y_of(texts: &[(String, egui::Rect)], needle: &str) -> f32 {
        texts
            .iter()
            // A row, not the group header of the same name: the row has its icon before it.
            .find(|(t, _)| t.ends_with(&format!(" {needle}")))
            .unwrap_or_else(|| panic!("{needle} is not drawn: {texts:?}"))
            .1
            .min
            .y
    }

    #[test]
    fn bundled_effects_sit_under_their_group_and_a_query_flattens_them() {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        app.left_tab = LeftTab::Effects;
        // Only the bundled plugins, so the Native section is the whole list.
        app.available_plugins
            .retain(|p| is_native(p) && p.kind() == crate::HostedKind::Effect);
        let texts = frame(&mut app, &ctx, Vec::new());
        let header_y = |label: &str| {
            texts
                .iter()
                .find(|(t, _)| t == label)
                .unwrap_or_else(|| panic!("no {label} header: {texts:?}"))
                .1
                .min
                .y
        };
        // (group, its bundled effects), in the order the groups are listed.
        let expected: [(&str, &[&str]); 5] = [
            ("Reverb", &["Reverb"]),
            ("Delay", &["Delay"]),
            ("EQ and filters", &["Parametric EQ"]),
            ("Dynamics", &["Compressor", "Gate", "Limiter", "Wummsgeber"]),
            ("Distortion", &["Saturation"]),
        ];
        for (i, (group, names)) in expected.iter().enumerate() {
            let top = header_y(group);
            let bottom = expected.get(i + 1).map_or(f32::MAX, |(g, _)| header_y(g));
            for name in *names {
                let y = y_of(&texts, name);
                assert!(
                    top < y && y < bottom,
                    "{name} is not under {group}: {texts:?}"
                );
            }
        }

        app.browser_filters
            .get_mut(LeftTab::Effects)
            .push_str("slim");
        let texts = frame(&mut app, &ctx, Vec::new());
        assert!(lists(&texts, "Reverb") && lists(&texts, "Gate"));
        assert!(!lists(&texts, "Dynamics"), "flat under a query: {texts:?}");
    }

    #[test]
    fn groups_follow_the_listed_order_and_unnamed_categories_are_other() {
        let clap = |name: &str, features: &[&str]| {
            AnyPluginInfo::from_arc(std::sync::Arc::new(crate::clap_host::ClapPluginInfo {
                name: name.into(),
                features: features.iter().map(|f| f.to_string()).collect(),
                ..Default::default()
            }))
        };
        let effects = Grouping {
            labels: &EffectGroup::LABELS,
            group_of: &|p| p.effect_group().index(),
        };
        let groups = plugins_by_group(
            &[
                clap("plain", &["audio-effect"]),
                clap("verb", &["audio-effect", "reverb"]),
                clap("squash", &["audio-effect", "limiter"]),
                clap("another", &["audio-effect", "compressor"]),
            ],
            &effects,
        );
        let shape: Vec<(&str, Vec<&str>)> = groups
            .iter()
            .map(|(g, ps)| (*g, ps.iter().map(|p| p.name()).collect()))
            .collect();
        assert_eq!(
            shape,
            vec![
                ("Reverb", vec!["verb"]),
                ("Dynamics", vec!["squash", "another"]),
                ("Other", vec!["plain"]),
            ]
        );
    }

    #[test]
    fn the_effect_type_groups_put_midi_first_and_drop_empty_ones() {
        let prefs = crate::plugin_prefs::PluginPrefs::default();
        let plugins = [
            clap("verb", "a.verb", &["audio-effect", "reverb"], "/a.clap"),
            clap("arp", "a.arp", &["note-effect"], "/b.clap"),
            clap("plain", "a.plain", &["audio-effect"], "/c.clap"),
            clap("arp2", "a.arp2", &["note-effect"], "/d.clap"),
        ];
        let groups = effect_type_groups(&plugins, &prefs);
        let shape: Vec<(&str, Vec<&str>)> = groups
            .iter()
            .map(|(g, ps)| (*g, ps.iter().map(|p| p.name()).collect()))
            .collect();
        assert_eq!(
            shape,
            vec![
                ("MIDI", vec!["arp", "arp2"]),
                ("Reverb", vec!["verb"]),
                ("Other", vec!["plain"]),
            ]
        );
        assert!(effect_type_groups(&[], &prefs).is_empty());
    }

    #[test]
    fn the_instruments_tab_never_shows_an_effect_group() {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        app.left_tab = LeftTab::Instruments;
        let texts = frame(&mut app, &ctx, Vec::new());
        // "Other" is a label both tabs have.
        for group in EffectGroup::LABELS.iter().filter(|g| **g != "Other") {
            assert!(!texts.iter().any(|(t, _)| t == group), "{group}: {texts:?}");
        }
    }
}

mod instrument_grouping {
    //! The Instruments tab lists "Discovered" under `PluginCategory` groups (curated rows from
    //! the vendored catalogue, then metadata) and keeps "Native" flat; driven through the real
    //! Browser with the real catalogue and a temporary settings folder.

    use super::*;
    use super::{clap, click_text, frame, lists, open_menu, y_of, Texts};
    use crate::settings::with_temp_config_home;
    use std::sync::Arc;

    /// Surge XT's VST3 class id; the catalogue pairs it with its CLAP id, which is curated.
    const SURGE_VST3: [u8; 16] = [
        0xab, 0xcd, 0xef, 0x01, 0x91, 0x82, 0xfa, 0xeb, 0x56, 0x6d, 0x62, 0x41, 0x53, 0x67, 0x58,
        0x54,
    ];

    /// The bundled instruments plus one Discovered instrument per kind of evidence, and two
    /// effects (one with no category).
    fn app() -> SlimphonicApp {
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        let synth = |name: &str, id: &str, features: &[&str]| {
            let mut all = vec!["instrument"];
            all.extend_from_slice(features);
            clap(name, id, &all, &format!("/x/{id}.clap"))
        };
        let mut plugins: Vec<AnyPluginInfo> = app
            .available_plugins
            .iter()
            .filter(|p| is_native(p))
            .cloned()
            .collect();
        assert!(plugins.iter().any(|p| p.name() == "Slim Luthier"));
        plugins.extend([
            // Curated FM; its own features would say FM too.
            synth("Dexed", "com.digital-suburban.dexed", &["FM"]),
            // Curated Keys although it claims "virtual analog".
            synth("Aeolus", "com.ArthurBenilov.Aeolus", &["virtual analog"]),
            synth("Kick Thing", "org.x.kick", &["drum"]),
            synth("Bare Synth", "org.x.bare", &["synthesizer"]),
            synth("Mystery", "org.x.mystery", &[]),
            // Only the VST3 face: found through its CLAP's curated row.
            AnyPluginInfo::from_arc(Arc::new(crate::vst3_host::Vst3PluginInfo {
                so_path: "/usr/lib/vst3/Surge XT.vst3".into(),
                class_id: SURGE_VST3,
                name: "Surge XT".into(),
                is_instrument: true,
                sub_categories: "Instrument|Synth".into(),
                replaces: Vec::new(),
            })),
            clap(
                "Plain Fx",
                "org.b.plain",
                &["audio-effect", "reverb"],
                "/fx.clap",
            ),
            clap("Odd Fx", "org.b.odd", &["audio-effect"], "/odd.clap"),
        ]);
        app.available_plugins = plugins;
        app.left_tab = LeftTab::Instruments;
        app
    }

    fn header_y(texts: &Texts, label: &str) -> Option<f32> {
        texts.iter().find(|(t, _)| t == label).map(|(_, r)| r.min.y)
    }

    #[test]
    // Linux only: the categories come from the catalogue, which exists on Linux only (docs/windows-port.md, decision 5).
    #[cfg(target_os = "linux")]
    fn discovered_is_grouped_in_category_order_and_native_stays_flat() {
        with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = app();
            let texts = frame(&mut app, &ctx, Vec::new());
            // (group, its members), in the order the groups must be listed.
            let expected: [(&str, &[&str]); 5] = [
                ("Subtractive and Virtual Analog", &["Surge XT"]),
                ("FM", &["Dexed"]),
                ("Keys and organs", &["Aeolus"]),
                ("Drums", &["Kick Thing"]),
                ("Other", &["Bare Synth", "Mystery"]),
            ];
            let discovered = y_of(&texts, "Discovered");
            for (i, (group, names)) in expected.iter().enumerate() {
                let top =
                    header_y(&texts, group).unwrap_or_else(|| panic!("no {group}: {texts:?}"));
                assert!(top > discovered, "{group} sits under Discovered");
                let bottom = expected
                    .get(i + 1)
                    .and_then(|(g, _)| header_y(&texts, g))
                    .unwrap_or(f32::MAX);
                for name in *names {
                    let y = y_of(&texts, name);
                    assert!(
                        top < y && y < bottom,
                        "{name} is not under {group}: {texts:?}"
                    );
                }
            }
            // Empty groups are left out.
            for empty in ["Wavetable", "Additive and spectral", "Samplers", "Modular"] {
                assert_eq!(header_y(&texts, empty), None, "{empty}: {texts:?}");
            }
            // Native: the bundled instruments, flat, above Discovered.
            let native = y_of(&texts, "Native");
            for name in ["Luthier", "Sampler", "Drum Kit"] {
                let y = y_of(&texts, name);
                assert!(native < y && y < discovered, "{name}: {texts:?}");
            }
            // The effects are not on this tab.
            assert!(!lists(&texts, "Plain Fx") && !lists(&texts, "Odd Fx"));
        });
    }

    #[test]
    fn a_query_flattens_the_groups() {
        with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = app();
            app.browser_filters
                .get_mut(LeftTab::Instruments)
                .push_str("de");
            let texts = frame(&mut app, &ctx, Vec::new());
            assert!(lists(&texts, "Dexed"), "{texts:?}");
            assert_eq!(
                header_y(&texts, "FM"),
                None,
                "flat under a query: {texts:?}"
            );
        });
    }

    #[test]
    fn a_hidden_instrument_leaves_its_group_for_the_hidden_section() {
        with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = app();
            let key = crate::plugin_key::PluginKey::new(PluginFormat::Clap, "org.x.kick");
            app.web_catalog.prefs.set_hidden(&key, true).unwrap();
            let texts = frame(&mut app, &ctx, Vec::new());
            assert_eq!(
                header_y(&texts, "Drums"),
                None,
                "its only member left: {texts:?}"
            );
            assert!(lists(&texts, "Hidden"));
            assert!(
                !lists(&texts, "Kick Thing"),
                "Hidden is collapsed: {texts:?}"
            );
            click_text(&mut app, &ctx, "Hidden");
            let texts = frame(&mut app, &ctx, Vec::new());
            assert!(y_of(&texts, "Kick Thing") > y_of(&texts, "Hidden"));
        });
    }

    #[test]
    fn the_tabs_keep_their_own_group_open_state() {
        with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = app();
            let texts = frame(&mut app, &ctx, Vec::new());
            assert!(lists(&texts, "Mystery"));
            click_text(&mut app, &ctx, "Other");
            let texts = frame(&mut app, &ctx, Vec::new());
            assert!(header_y(&texts, "Other").is_some());
            assert!(!lists(&texts, "Mystery"), "collapsed: {texts:?}");

            app.left_tab = LeftTab::Effects;
            let texts = frame(&mut app, &ctx, Vec::new());
            assert!(header_y(&texts, "Other").is_some());
            assert!(
                lists(&texts, "Odd Fx"),
                "the Effects tab's Other is still open: {texts:?}"
            );
        });
    }

    /// Picks `label` in the row `name`'s Category submenu.
    fn pick_category(app: &mut SlimphonicApp, ctx: &egui::Context, name: &str, label: &str) {
        let menu = open_menu(app, ctx, name);
        assert!(lists(&menu, "Category"), "{name}'s menu: {menu:?}");
        click_text(app, ctx, "Category");
        click_text(app, ctx, label);
    }

    /// Whether the row `name` is listed under `group`: below its header, above the next header.
    fn under(texts: &Texts, group: &str, name: &str) -> bool {
        let Some(top) = header_y(texts, group) else {
            return false;
        };
        let bottom = PluginCategory::LABELS
            .iter()
            .chain(["Hidden"].iter())
            .filter_map(|l| header_y(texts, l))
            .filter(|y| *y > top)
            .fold(f32::MAX, f32::min);
        texts
            .iter()
            .any(|(t, r)| t.ends_with(&format!(" {name}")) && r.min.y > top && r.min.y < bottom)
    }

    fn escape() -> egui::Event {
        egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    #[test]
    fn the_category_menu_moves_a_row_and_use_default_brings_it_back() {
        with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = app();
            assert!(under(
                &frame(&mut app, &ctx, Vec::new()),
                "Other",
                "Mystery"
            ));

            pick_category(&mut app, &ctx, "Mystery", "Wavetable");
            let texts = frame(&mut app, &ctx, Vec::new());
            assert!(under(&texts, "Wavetable", "Mystery"), "{texts:?}");
            assert_eq!(
                crate::settings::load_plugin_prefs().categories,
                [("clap:org.x.mystery".to_string(), "wavetable".to_string())].into()
            );

            pick_category(&mut app, &ctx, "Mystery", "Use default (Other)");
            let texts = frame(&mut app, &ctx, Vec::new());
            assert!(under(&texts, "Other", "Mystery"), "{texts:?}");
            assert_eq!(header_y(&texts, "Wavetable"), None);
            assert!(crate::settings::load_plugin_prefs().categories.is_empty());
        });
    }

    #[test]
    fn the_effect_category_menu_moves_a_row_and_use_default_brings_it_back() {
        with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = app();
            app.left_tab = LeftTab::Effects;
            assert!(lists(&frame(&mut app, &ctx, Vec::new()), "Odd Fx"));

            pick_category(&mut app, &ctx, "Odd Fx", "Pitch and time");
            let texts = frame(&mut app, &ctx, Vec::new());
            assert!(under(&texts, "Pitch and time", "Odd Fx"), "{texts:?}");
            let saved = crate::settings::load_plugin_prefs();
            assert_eq!(
                saved.effect_categories,
                [("clap:org.b.odd".to_string(), "pitch-and-time".to_string())].into()
            );
            assert!(
                saved.categories.is_empty(),
                "the instrument rows are untouched"
            );

            pick_category(&mut app, &ctx, "Odd Fx", "Use default (Other)");
            let texts = frame(&mut app, &ctx, Vec::new());
            assert_eq!(header_y(&texts, "Pitch and time"), None, "{texts:?}");
            assert!(crate::settings::load_plugin_prefs()
                .effect_categories
                .is_empty());
        });
    }

    #[test]
    fn a_midi_effect_and_a_native_effect_offer_no_category_menu() {
        with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = app();
            app.available_plugins.push(clap(
                "Arp Thing",
                "org.c.arp",
                &["note-effect"],
                "/arp.clap",
            ));
            app.left_tab = LeftTab::Effects;
            let midi = open_menu(&mut app, &ctx, "Arp Thing");
            assert!(
                lists(&midi, "Hide") && !lists(&midi, "Category"),
                "{midi:?}"
            );
            frame(&mut app, &ctx, vec![escape()]);
            let native = open_menu(&mut app, &ctx, "Gate");
            assert!(
                lists(&native, "Hide") && !lists(&native, "Category"),
                "{native:?}"
            );
        });
    }

    #[test]
    fn the_category_menu_is_offered_on_discovered_and_hidden_rows_not_native_ones() {
        with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = app();
            let native = open_menu(&mut app, &ctx, "Luthier");
            assert!(
                lists(&native, "Hide") && !lists(&native, "Category"),
                "{native:?}"
            );
            frame(&mut app, &ctx, vec![escape()]);

            let key = crate::plugin_key::PluginKey::new(PluginFormat::Clap, "org.x.kick");
            app.web_catalog.prefs.set_hidden(&key, true).unwrap();
            click_text(&mut app, &ctx, "Hidden");
            pick_category(&mut app, &ctx, "Kick Thing", "Samplers");
            let kick = app
                .available_plugins
                .iter()
                .find(|p| p.name() == "Kick Thing")
                .unwrap();
            assert_eq!(
                app.web_catalog.prefs.category_override(kick),
                Some(PluginCategory::Sampler)
            );
        });
    }
}

// The catalogue exists on Linux only (docs/windows-port.md, decision 5).
#[cfg(target_os = "linux")]
mod from_web {
    //! The Instruments and Effects tabs' "From web" section: the catalogue's entries that still
    //! have something to do, inside the same tree as the scanned plugins. Driven through the real
    //! Browser with the embedded catalogue, fake install plumbing and a temporary settings folder.

    use super::*;
    use super::{button, click_text, frame, is_text, lists, y_of, Texts};
    use crate::app_web_catalog::{InstallJob, JobState, WebCatalog};
    use crate::settings::{with_temp_config_home, Record};
    use crate::web_catalog::install::Refusal;
    use crate::web_catalog::manifest::{Catalog, Entry, PluginKind};
    use crate::web_catalog::refresh_tests::{fake, source, Serve};

    fn catalog_app(records: Vec<Record>, quarantined: Vec<PathBuf>) -> SlimphonicApp {
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        app.available_plugins.clear();
        app.web_catalog = WebCatalog::with_parts(
            Catalog::embedded(&mut Default::default()),
            records,
            quarantined,
            Vec::new(),
            Box::new(|| Err(Refusal::UnknownEntry)),
        );
        app.left_tab = LeftTab::Instruments;
        app
    }

    fn entry(app: &SlimphonicApp, keep: impl Fn(&Entry) -> bool) -> &Entry {
        app.web_catalog
            .catalog
            .plugins
            .iter()
            .find(|e| keep(e))
            .expect("the embedded catalogue has such an entry")
    }

    fn record_of(entry: &Entry, version: &str, file: &str) -> Record {
        Record {
            catalog_id: entry.catalog_id.clone(),
            version: version.into(),
            files: vec![(crate::plugin_format::PluginFormat::Clap, file.into())],
            installed_at: 0,
            data_dirs: Vec::new(),
            data_files: None,
            content: None,
        }
    }

    fn in_section(app: &SlimphonicApp, instruments: bool) -> Vec<String> {
        let (picks, others) = crate::ui::web_tab::from_web_rows(app, instruments, "");
        picks.into_iter().chain(others).map(|r| r.id).collect()
    }

    fn double_click(app: &mut SlimphonicApp, ctx: &egui::Context, name: &str) {
        // The filter box shows the same text: the row is the lowest match.
        let drawn = frame(app, ctx, Vec::new());
        let pos = drawn
            .iter()
            .filter(|(t, _)| t.starts_with(name))
            .map(|(_, r)| r.center())
            .max_by(|a, b| a.y.total_cmp(&b.y))
            .expect("the row is drawn");
        let p = egui::PointerButton::Primary;
        frame(app, ctx, vec![egui::Event::PointerMoved(pos)]);
        for _ in 0..2 {
            frame(app, ctx, vec![button(pos, p, true)]);
            frame(app, ctx, vec![button(pos, p, false)]);
        }
        frame(app, ctx, Vec::new());
    }

    #[test]
    fn from_web_sits_between_discovered_and_hidden_and_opens_and_closes() {
        with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = catalog_app(Vec::new(), Vec::new());
            let plugin = |name: &str, id: &str| super::clap(name, id, &["instrument"], "/x.clap");
            app.available_plugins = vec![
                plugin("Slim Native One", "com.slimphonic.one"),
                plugin("Plain Synth", "org.a.plain"),
                plugin("Hidden Synth", "org.a.hidden"),
            ];
            let hide = crate::plugin_key::PluginKey::new(PluginFormat::Clap, "org.a.hidden");
            app.web_catalog.prefs.set_hidden(&hide, true).unwrap();
            let pick = entry(&app, |e| {
                e.kind == PluginKind::Instrument && e.score.editors_pick
            });
            let other = entry(&app, |e| {
                e.kind == PluginKind::Instrument && !e.score.editors_pick
            });
            let (pick, other) = (pick.name.clone(), other.name.clone());

            let texts = frame(&mut app, &ctx, Vec::new());
            let ys: Vec<f32> = ["Discovered", "From web", "Hidden"]
                .iter()
                .map(|h| y_of(&texts, h))
                .collect();
            assert!(ys[0] < ys[1] && ys[1] < ys[2], "{texts:?}");
            assert!(
                !lists(&texts, &pick),
                "From web is closed by default: {texts:?}"
            );

            click_text(&mut app, &ctx, "From web");
            let texts = frame(&mut app, &ctx, Vec::new());
            let (picks_y, other_y) = (y_of(&texts, "Editor's picks"), y_of(&texts, "All other"));
            assert!(y_of(&texts, "From web") < picks_y && picks_y < other_y);
            assert!(
                picks_y < y_of(&texts, &pick) && y_of(&texts, &pick) < other_y,
                "{texts:?}"
            );
            assert!(
                !lists(&texts, &other),
                "All other is closed by default: {texts:?}"
            );
            assert!(other_y < y_of(&texts, "Hidden"));

            click_text(&mut app, &ctx, "All other");
            assert!(lists(&frame(&mut app, &ctx, Vec::new()), &other));

            click_text(&mut app, &ctx, "From web");
            for _ in 0..30 {
                frame(&mut app, &ctx, Vec::new());
            }
            let texts = frame(&mut app, &ctx, Vec::new());
            assert!(
                !lists(&texts, &pick) && !lists(&texts, "Editor's picks"),
                "{texts:?}"
            );

            // Native and Discovered start open and collapse too.
            assert!(lists(&texts, "Plain Synth") && lists(&texts, "Slim Native One"));
            click_text(&mut app, &ctx, "Discovered");
            for _ in 0..30 {
                frame(&mut app, &ctx, Vec::new());
            }
            assert!(!lists(&frame(&mut app, &ctx, Vec::new()), "Plain Synth"));
        });
    }

    #[test]
    fn from_web_lists_only_this_tabs_kind_and_both() {
        with_temp_config_home(|| {
            let app = catalog_app(Vec::new(), Vec::new());
            let ids = |instruments| in_section(&app, instruments);
            let (instruments, effects) = (ids(true), ids(false));
            for e in &app.web_catalog.catalog.plugins {
                let (in_i, in_e) = (
                    instruments.contains(&e.catalog_id),
                    effects.contains(&e.catalog_id),
                );
                match e.kind {
                    PluginKind::Instrument => assert!(in_i && !in_e, "{}", e.name),
                    PluginKind::Effect => assert!(!in_i && in_e, "{}", e.name),
                    PluginKind::Both => assert!(in_i && in_e, "{}", e.name),
                    PluginKind::MidiEffect => assert!(!in_i && in_e, "{}", e.name),
                }
            }
            // Picks and the rest are split on the editor's pick.
            let (picks, others) = crate::ui::web_tab::from_web_rows(&app, true, "");
            let by_id = |id: &str| {
                app.web_catalog
                    .catalog
                    .entry(id)
                    .unwrap()
                    .score
                    .editors_pick
            };
            assert!(!picks.is_empty() && !others.is_empty());
            assert!(picks.iter().all(|r| by_id(&r.id)) && others.iter().all(|r| !by_id(&r.id)));
        });
    }

    /// A catalogue `midi-effect` entry is listed with the effects, never the instruments.
    #[test]
    fn a_catalogue_midi_effect_entry_is_in_the_effects_tabs_from_web_list() {
        with_temp_config_home(|| {
            let mut doc: serde_json::Value =
                serde_json::from_str(include_str!("../../../catalog/linux.json")).unwrap();
            let listed = |doc: &serde_json::Value| {
                let catalog = crate::web_catalog::manifest::validate(&doc.to_string()).unwrap();
                let mut app = catalog_app(Vec::new(), Vec::new());
                app.web_catalog = WebCatalog::with_parts(
                    catalog,
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                    Box::new(|| Err(Refusal::UnknownEntry)),
                );
                (in_section(&app, true), in_section(&app, false))
            };
            let (instruments, effects) = listed(&doc);
            let id = instruments
                .iter()
                .find(|id| effects.contains(id))
                .expect("an entry of kind both is listed in both tabs")
                .clone();
            let entry = doc["plugins"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|e| e["catalog_id"] == id.as_str())
                .unwrap();
            entry["kind"] = serde_json::json!("midi-effect");
            let (instruments, effects) = listed(&doc);
            assert!(!instruments.contains(&id), "{id} is under Instruments");
            assert!(effects.contains(&id), "{id} is not under Effects");
        });
    }

    /// TeAr, the catalogue's own MIDI effect: an editor's pick under Effects only, and filed as
    /// a MIDI effect whatever its scan says, so never in the Instruments or audio effect lists.
    #[test]
    fn tear_is_an_editors_pick_in_the_effects_tabs_from_web_list_and_a_midi_effect() {
        with_temp_config_home(|| {
            let app = catalog_app(Vec::new(), Vec::new());
            let tear = app
                .web_catalog
                .catalog
                .entry("tear")
                .expect("the catalogue lists TeAr");
            assert_eq!(tear.kind, PluginKind::MidiEffect);
            assert!(tear.score.editors_pick);
            let (picks, _) = crate::ui::web_tab::from_web_rows(&app, false, "");
            assert!(picks.iter().any(|r| r.id == "tear"), "an editor's pick");
            assert!(!in_section(&app, true).contains(&"tear".to_string()));
            for features in [&["instrument"][..], &["audio-effect"], &["note-effect"]] {
                let info = clap("TeAr", "com.fx-mechanics.TeAr", features, "/t.clap");
                assert_eq!(
                    app.web_catalog.prefs.kind_of(&info),
                    crate::HostedKind::MidiEffect,
                    "{features:?}"
                );
            }
        });
    }

    /// The released TeAr CLAP, copied into a temporary plugin folder and scanned there: a MIDI
    /// effect by its own features, listed in the Effects tab's Discovered > "MIDI" group once its
    /// install record is there, and not under Instruments. Run with the file's path:
    /// `SLIMPHONIC_TEAR_CLAP=<path to TeAr.clap> cargo test the_released_tear -- --ignored
    /// --nocapture`.
    #[test]
    #[ignore]
    fn the_released_tear_scans_as_a_midi_effect_and_is_listed_under_midi_effects() {
        let source = std::env::var_os("SLIMPHONIC_TEAR_CLAP")
            .expect("set SLIMPHONIC_TEAR_CLAP to the path of TeAr.clap");
        with_temp_config_home(|| {
            let root = test_tmp::TestDir::new("slim-tools");
            let file = root.path().join("TeAr.clap");
            std::fs::copy(&source, &file).unwrap();
            let found = crate::clap_host::scan_dirs(
                &[root.path().to_path_buf()],
                &crate::plugin_library::ScanSafety::NONE,
            );
            let info = found
                .into_iter()
                .find(|p| p.plugin_id == "com.fx-mechanics.TeAr")
                .expect("the scan finds TeAr");
            eprintln!("TeAr scanned: features {:?}", info.features);
            assert_eq!(
                info.kind(),
                crate::HostedKind::MidiEffect,
                "by its features"
            );

            let ctx = crate::fonts::context();
            let tear = tear_record(&file);
            let mut app = catalog_app(vec![tear], Vec::new());
            app.available_plugins = vec![AnyPluginInfo::from_arc(Arc::new(info))];
            app.left_tab = LeftTab::Effects;
            let texts = frame(&mut app, &ctx, Vec::new());
            let group = y_of(&texts, "MIDI");
            assert!(group < y_of(&texts, "TeAr"), "{texts:?}");
            assert!(
                y_of(&texts, "Discovered") < group && !lists(&texts, "Native"),
                "{texts:?}"
            );
            eprintln!("Effects tab: Discovered > \"MIDI\" at {group}, TeAr below it");

            app.left_tab = LeftTab::Instruments;
            let texts = frame(&mut app, &ctx, Vec::new());
            assert!(!lists(&texts, "TeAr"), "{texts:?}");
        });
    }

    /// LibreArp's VST3 class id, as the catalogue spells it.
    const LIBREARP_CLASS_ID: &str = "abcdef019182faeb4c6172784c617278";

    /// LibreArp's VST3 class as its scan reports it: an instrument by its own categories.
    fn librearp_vst3(so_path: &str) -> AnyPluginInfo {
        let mut canonical = [0u8; 16];
        for (i, byte) in canonical.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&LIBREARP_CLASS_ID[2 * i..2 * i + 2], 16).unwrap();
        }
        AnyPluginInfo::from_arc(Arc::new(crate::vst3_host::Vst3PluginInfo {
            so_path: so_path.into(),
            class_id: vst3_abi::from_canonical(canonical),
            name: "LibreArp".into(),
            is_instrument: true,
            sub_categories: "Instrument|Fx Instrument Tools".into(),
            replaces: Vec::new(),
        }))
    }

    /// LibreArp, the catalogue's GitLab-hosted MIDI effect: an editor's pick under Effects
    /// only, and filed as a MIDI effect by its class id although it calls itself an instrument.
    #[test]
    fn librearp_is_an_editors_pick_in_the_effects_tabs_from_web_list_and_a_midi_effect() {
        with_temp_config_home(|| {
            let app = catalog_app(Vec::new(), Vec::new());
            let librearp = app
                .web_catalog
                .catalog
                .entry("librearp")
                .expect("the catalogue lists LibreArp");
            assert_eq!(librearp.kind, PluginKind::MidiEffect);
            assert!(librearp.score.editors_pick);
            assert_eq!(librearp.download_host(), Some("gitlab.com"));
            let (picks, _) = crate::ui::web_tab::from_web_rows(&app, false, "");
            assert!(picks.iter().any(|r| r.id == "librearp"), "an editor's pick");
            assert!(!in_section(&app, true).contains(&"librearp".to_string()));
            let info = librearp_vst3("/l/LibreArp.vst3/Contents/x86_64-linux/LibreArp.so");
            assert_eq!(
                info.kind(),
                crate::HostedKind::Instrument,
                "by its own categories"
            );
            assert_eq!(
                app.web_catalog.prefs.kind_of(&info),
                crate::HostedKind::MidiEffect
            );
        });
    }

    /// The released LibreArp VST3 bundle, copied into a temporary plugin folder and scanned
    /// there: an instrument by its own categories, listed in the Effects tab's "MIDI effects"
    /// group by the catalogue's kind once its install record is there, and not under
    /// Instruments. Run with the bundle's path:
    /// `SLIMPHONIC_LIBREARP_VST3=<path to LibreArp.vst3> cargo test the_released_librearp --
    /// --ignored --nocapture`.
    #[test]
    #[ignore]
    fn the_released_librearp_scans_as_an_instrument_and_is_listed_under_midi_effects() {
        let source = PathBuf::from(
            std::env::var_os("SLIMPHONIC_LIBREARP_VST3")
                .expect("set SLIMPHONIC_LIBREARP_VST3 to the path of LibreArp.vst3"),
        );
        with_temp_config_home(|| {
            let root = test_tmp::TestDir::new("slim-tools");
            let bundle = root.path().join("LibreArp.vst3");
            copy_tree(&source, &bundle);
            let found = crate::vst3_host::scan_dirs(
                &[root.path().to_path_buf()],
                &crate::plugin_library::ScanSafety::NONE,
            );
            let info = found
                .into_iter()
                .find(|p| crate::plugin_key::vst3_class_id_hex(&p.class_id) == LIBREARP_CLASS_ID)
                .expect("the scan finds LibreArp");
            eprintln!(
                "LibreArp scanned: \"{}\", sub-categories {:?}, instrument {}",
                info.name, info.sub_categories, info.is_instrument
            );
            let info = AnyPluginInfo::from_arc(Arc::new(info));
            assert_eq!(info.kind(), crate::HostedKind::Instrument, "by itself");

            let ctx = crate::fonts::context();
            let record = Record {
                catalog_id: "librearp".into(),
                version: "2.5".into(),
                files: vec![(PluginFormat::Vst3, bundle.clone())],
                installed_at: 0,
                data_dirs: Vec::new(),
                data_files: None,
                content: None,
            };
            let mut app = catalog_app(vec![record], Vec::new());
            assert_eq!(
                app.web_catalog.prefs.kind_of(&info),
                crate::HostedKind::MidiEffect
            );
            app.available_plugins = vec![info];
            app.left_tab = LeftTab::Effects;
            let texts = frame(&mut app, &ctx, Vec::new());
            let group = y_of(&texts, "MIDI");
            assert!(group < y_of(&texts, "LibreArp"), "{texts:?}");
            eprintln!("Effects tab: \"MIDI\" at {group}, LibreArp below it");

            app.left_tab = LeftTab::Instruments;
            let texts = frame(&mut app, &ctx, Vec::new());
            assert!(!lists(&texts, "LibreArp"), "{texts:?}");
        });
    }

    /// Copies the folder `from` to `to`, files and subfolders.
    fn copy_tree(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let target = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy_tree(&entry.path(), &target);
            } else {
                std::fs::copy(entry.path(), &target).unwrap();
            }
        }
    }

    /// TeAr's install record, with the file at `file`: nothing left to do, no From web row.
    fn tear_record(file: &Path) -> Record {
        Record {
            catalog_id: "tear".into(),
            version: "0.5.0".into(),
            files: vec![(crate::plugin_format::PluginFormat::Clap, file.into())],
            installed_at: 0,
            data_dirs: Vec::new(),
            data_files: None,
            content: None,
        }
    }

    #[test]
    fn an_entry_leaves_from_web_only_when_nothing_is_left_to_do() {
        with_temp_config_home(|| {
            let mut app = catalog_app(Vec::new(), Vec::new());
            let ids: Vec<(String, Option<String>)> = app
                .web_catalog
                .catalog
                .plugins
                .iter()
                .filter(|e| e.kind != PluginKind::Effect)
                .map(|e| {
                    (
                        e.catalog_id.clone(),
                        e.host_install().and_then(|i| i.version.clone()),
                    )
                })
                .collect();
            let plain = |id: &str| id != "vital" && id != "dexed";
            let mut free = ids.iter().filter(|(id, _)| plain(id));
            let (current, _) = free.next().unwrap().clone();
            let (installing, _) = free.next().unwrap().clone();
            let (failed, _) = free.next().unwrap().clone();
            let (stale, stale_latest) = free
                .find(|(_, v)| v.is_some())
                .map(|(i, v)| (i.clone(), v.clone()))
                .expect("an entry with a version");
            let (quarantined, _) = free.next().unwrap().clone();
            let by_system = "dexed".to_string();
            assert!(![&current, &installing, &failed, &stale, &quarantined].contains(&&by_system));
            let by_user = "vital".to_string();

            let version_of = |app: &SlimphonicApp, id: &str| {
                let e = app.web_catalog.catalog.entry(id).unwrap();
                (e.clone(), e.host_install().and_then(|i| i.version.clone()))
            };
            let (cur_entry, cur_version) = version_of(&app, &current);
            let (stale_entry, _) = version_of(&app, &stale);
            let (q_entry, _) = version_of(&app, &quarantined);
            assert!(stale_latest.is_some());
            let records = vec![
                record_of(
                    &cur_entry,
                    cur_version.as_deref().unwrap_or("1"),
                    "/no/current.clap",
                ),
                record_of(&stale_entry, "0.0.1-old", "/no/stale.clap"),
                record_of(&q_entry, "1", "/no/quarantined.clap"),
            ];
            let q_path = PathBuf::from("/no/quarantined.clap");
            app = catalog_app(records, vec![q_path]);
            for (id, state) in [
                (&installing, JobState::Downloading { bytes: 1, total: 4 }),
                (&failed, JobState::Failed("disk full".into())),
            ] {
                app.web_catalog.jobs.push(InstallJob {
                    catalog_id: id.clone(),
                    state,
                    notes: Vec::new(),
                });
            }
            // Installed by the system: the scan finds the entry's own plugin id.
            let sys_entry = app.web_catalog.catalog.entry(&by_system).unwrap().clone();
            let sys_id = sys_entry
                .formats
                .clap
                .as_ref()
                .and_then(|c| c.plugin_ids.first().cloned());
            let listed = in_section(&app, true);
            // (stale needs an update only when its latest differs from the record: it does)
            if cur_version.is_some() {
                assert!(
                    !listed.contains(&current),
                    "{current} is installed and current"
                );
            }
            for present in [&installing, &failed, &stale, &quarantined, &by_user] {
                assert!(
                    listed.contains(present),
                    "{present} still has work: {listed:?}"
                );
            }
            {
                let id = sys_id.expect("Dexed has a CLAP id");
                let plugin = super::clap(&sys_entry.name, &id, &[], "/sys.clap");
                app.available_plugins = vec![plugin];
                app.web_catalog.set_scanned(&app.available_plugins);
                assert!(
                    !in_section(&app, true).contains(&by_system),
                    "installed by the system"
                );
            }
        });
    }

    #[test]
    fn the_filter_finds_a_from_web_entry_by_vendor_and_by_description_and_opens_its_section() {
        with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = catalog_app(Vec::new(), Vec::new());
            let sample = entry(&app, |e| e.catalog_id == "dexed").clone();
            let word = sample
                .description
                .split_whitespace()
                .find(|w| w.len() > 6 && w.chars().all(char::is_alphabetic))
                .expect("a long word")
                .to_string();
            assert!(!lists(&frame(&mut app, &ctx, Vec::new()), &sample.name));
            for query in [sample.vendor.clone(), word] {
                *app.browser_filters.get_mut(LeftTab::Instruments) = query.clone();
                let texts = frame(&mut app, &ctx, Vec::new());
                assert!(
                    texts.iter().any(|(t, _)| is_text(t, &sample.name)),
                    "{query} finds {}: {texts:?}",
                    sample.name
                );
            }
            // A vendor matching nothing here lists nothing of the section.
            *app.browser_filters.get_mut(LeftTab::Instruments) = "zzzzqq".into();
            let texts: Texts = frame(&mut app, &ctx, Vec::new());
            assert!(
                !lists(&texts, "From web") && lists(&texts, "No matches."),
                "{texts:?}"
            );
        });
    }

    #[test]
    fn a_double_click_on_a_from_web_row_installs_or_asks_before_a_big_download() {
        with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = catalog_app(Vec::new(), Vec::new());
            let small = entry(&app, |e| {
                e.kind == PluginKind::Instrument
                    && e.host_install()
                        .is_some_and(|i| i.size_bytes.unwrap_or(0) < 1_000_000)
                    && e.host_install().is_some_and(|i| {
                        i.kind != crate::web_catalog::manifest::InstallKind::ManualLink
                    })
                    && !e.is_closed_source()
            })
            .clone();
            let big = entry(&app, |e| e.catalog_id == "cardinal").clone();
            for target in [&small, &big] {
                *app.browser_filters.get_mut(LeftTab::Instruments) = target.name.clone();
                double_click(&mut app, &ctx, &target.name);
            }
            // The fake plumbing refuses the small one: a failed job proves the install started.
            assert!(
                matches!(
                    app.web_catalog.job_of(&small.catalog_id).map(|j| &j.state),
                    Some(JobState::Failed(_))
                ),
                "the small entry's install was started"
            );
            // The big one waits for the user's yes.
            assert_eq!(
                app.web_tab
                    .pending_download
                    .as_ref()
                    .map(|(id, _)| id.as_str()),
                Some("cardinal")
            );
            assert!(app.web_catalog.job_of("cardinal").is_none());
        });
    }

    #[test]
    fn the_plugin_tab_triggers_the_daily_catalogue_refresh() {
        with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = catalog_app(Vec::new(), Vec::new());
            let dir = test_tmp::TestDir::new("slim-tools");
            let fakes = fake(Serve::Status(404), Serve::Status(404));
            app.web_catalog
                .set_refresh_source(source(dir.path(), &fakes));
            assert!(!app.web_catalog.refresh_running());
            frame(&mut app, &ctx, Vec::new());
            assert!(app.web_catalog.refresh_running());
        });
    }
}

mod plugin_tab {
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
        let _ = crate::headless_frame::run_frame(ctx, input, |ui| app.draw_file_browser(ui));
        app.run_busy_jobs(ctx);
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
        let bad = [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "xdg-open",
            "",
            r"C:\Windows\notepad.exe",
            "https://example.org/\" --flag",
            "https://example.org/\nmanual",
            "https://example.org/\0manual",
        ];
        let good = ["https://example.org/manual", "http://example.org/?b=%22"];
        let mut opened = [&bad[..], &good].concat();
        opened.retain(|url| open_url(&ctx, url).is_ok());
        assert_eq!(opened, good);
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
        app.browser_selection.instrument.selected = Some(NavItem::Item(synth));
        frame(&mut app, &ctx, vec![enter()]);
        assert_eq!(app.tracks.len(), before + 1);
        assert!(app.browser_selection.instrument.selected.is_none());
    }

    #[test]
    fn right_and_left_fold_a_plugin_tabs_header_and_the_cursor_stays_on_it() {
        let ctx = crate::fonts::context();
        let mut app = super::app();
        app.left_tab = LeftTab::Instruments;
        let press = |app: &mut SlimphonicApp, key| {
            let pointer = egui::Event::PointerMoved(egui::pos2(40.0, 300.0));
            let key = egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            };
            super::frame(app, &ctx, vec![pointer, key]);
            // Past the fold animation.
            (0..10).for_each(|_| drop(super::frame(app, &ctx, Vec::new())));
            lists(&super::frame(app, &ctx, Vec::new()), "Test Synth")
        };
        // The first row is the "Native" header, open at first.
        assert!(
            press(&mut app, egui::Key::ArrowDown),
            "the Native rows are listed"
        );
        let group = matches!(
            app.browser_selection.instrument.selected,
            Some(NavItem::Group(_))
        );
        assert!(group, "the first row is a header");
        for (arrow, listed) in [(egui::Key::ArrowLeft, false), (egui::Key::ArrowRight, true)] {
            assert_eq!(press(&mut app, arrow), listed, "{arrow:?}");
            assert!(
                matches!(
                    app.browser_selection.instrument.selected,
                    Some(NavItem::Group(_))
                ),
                "the cursor stays on the header"
            );
        }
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
        match &app.browser_selection.effect.selected {
            Some(NavItem::Item(p)) => assert_ne!(
                app.web_catalog.prefs.kind_of(p),
                crate::HostedKind::Instrument,
                "{} is an instrument",
                p.name()
            ),
            Some(NavItem::Web(_) | NavItem::Group(_)) => {}
            None => panic!("ArrowDown selects the first row"),
        }
        assert!(
            app.browser_selection.instrument.selected.is_none(),
            "the Instruments tab is untouched"
        );
    }
}

/// The Native group names our plugins without the "Slim " they declare; a third-party plugin
/// that calls itself "Slim ..." keeps its whole name, and a search finds both spellings.
#[test]
fn the_native_group_shows_bundled_names_without_slim_and_search_finds_either_name() {
    with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = app();
        app.available_plugins.push(clap(
            "Slim Spoof",
            "org.c.spoof",
            &["instrument"],
            "/home/u/.clap/spoof.clap",
        ));
        app.left_tab = LeftTab::Instruments;
        let texts = frame(&mut app, &ctx, Vec::new());
        assert!(lists(&texts, "Test Synth") && !lists(&texts, "Slim Test Synth"));
        assert!(lists(&texts, "Slim Spoof"), "{texts:?}");
        for query in ["slim", "Test Synth", "slim test"] {
            *app.browser_filters.get_mut(LeftTab::Instruments) = query.to_string();
            let texts = frame(&mut app, &ctx, Vec::new());
            assert!(lists(&texts, "Test Synth"), "{query}: {texts:?}");
        }
    });
}
