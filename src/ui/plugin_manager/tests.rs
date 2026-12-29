//! The Manage plugins dialog: where each plugin and catalogue entry sits in the tree, and the
//! dialog through real frames (the embedded viewport, as in every test).

use super::*;
use crate::app_web_catalog::WebCatalog;
use crate::plugin_format::PluginFormat;
use crate::settings::{with_temp_config_home, Record};
use crate::web_catalog::install::Refusal;
use crate::web_catalog::manifest::{Catalog, Entry};
use std::sync::Arc;

fn clap(name: &str, id: &str, features: &[&str], path: &str) -> AnyPluginInfo {
    AnyPluginInfo::from_arc(Arc::new(crate::clap_host::ClapPluginInfo {
        path: path.into(),
        plugin_id: id.into(),
        name: name.into(),
        features: features.iter().map(|f| f.to_string()).collect(),
        ..Default::default()
    }))
}

fn bundled_path(file: &str) -> String {
    let dir = crate::plugin_library::bundled_plugin_dir("slimphonic_delay");
    dir.join(file).to_string_lossy().into_owned()
}

fn record_of(entry: &Entry, file: &str) -> Record {
    Record {
        catalog_id: entry.catalog_id.clone(),
        version: "1".into(),
        files: vec![(PluginFormat::Clap, file.into())],
        installed_at: 0,
        data_dirs: Vec::new(),
        data_files: None,
        content: None,
    }
}

/// The embedded catalogue's first two entries with a CLAP id that downloads: the first
/// installed by the web catalogue, the second by the system; plus a plugin no entry lists (twice:
/// two files, one id), a bundled one and a LADSPA effect.
struct Fixture {
    app: SlimphonicApp,
    managed: Entry,
    system: Entry,
}

fn first_clap_id(entry: &Entry) -> String {
    entry.formats.clap.as_ref().unwrap().plugin_ids[0].clone()
}

/// The dialog opens with the star toggle off here, so the rows these tests expect are shown;
/// the star's own tests turn it on.
fn fixture() -> Fixture {
    crate::settings::save_plugin_picks_only(false).unwrap();
    let catalog = Catalog::embedded(&mut Default::default());
    let mut downloadable = catalog.plugins.iter().filter(|e| {
        e.formats
            .clap
            .as_ref()
            .is_some_and(|c| !c.plugin_ids.is_empty())
            && e.host_install().is_some_and(|i| i.link_url.is_none())
    });
    let managed = downloadable.next().unwrap().clone();
    let system = downloadable.next().unwrap().clone();
    let managed_file = "/home/u/.clap/managed.clap";
    let plugins = vec![
        clap(
            "Managed",
            &first_clap_id(&managed),
            &["instrument"],
            managed_file,
        ),
        clap(
            "Distro",
            &first_clap_id(&system),
            &[],
            "/usr/lib/clap/d.clap",
        ),
        clap(
            "Loner Synth",
            "org.loner",
            &["instrument"],
            "/usr/lib/clap/l.clap",
        ),
        clap(
            "Loner Synth",
            "org.loner",
            &["instrument"],
            "/home/u/.clap/l.clap",
        ),
        clap(
            "Slim Test",
            "com.slimphonic.t",
            &[],
            &bundled_path("t.clap"),
        ),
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
        })),
    ];
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    app.web_catalog = WebCatalog::with_parts(
        catalog,
        vec![record_of(&managed, managed_file)],
        Vec::new(),
        Vec::new(),
        Box::new(|| Err(Refusal::UnknownEntry)),
    );
    app.web_catalog.set_scanned(&plugins);
    app.available_plugins = plugins;
    Fixture {
        app,
        managed,
        system,
    }
}

fn find<'a>(items: &'a [TreeItem], item: &ManagedItem) -> &'a TreeItem {
    items.iter().find(|i| &i.item == item).expect("listed")
}

#[test]
fn each_entry_and_plugin_sits_under_its_kind_and_who_installed_it() {
    with_temp_config_home(|| {
        let f = fixture();
        let items = tree_items(&f.app.web_catalog, &f.app.available_plugins);
        let managed = find(&items, &ManagedItem::Entry(f.managed.catalog_id.clone()));
        assert_eq!(managed.place, Place::Managed);
        assert_eq!(managed.kind, entry_kinds(f.managed.kind)[0]);
        let system = find(&items, &ManagedItem::Entry(f.system.catalog_id.clone()));
        assert_eq!(system.place, Place::System);
        // Every other entry is not installed.
        let not_installed = items
            .iter()
            .filter(|i| i.place == Place::NotInstalled)
            .filter_map(|i| match &i.item {
                ManagedItem::Entry(id) => Some(id),
                ManagedItem::Scanned(_) => None,
            })
            .collect::<std::collections::HashSet<_>>()
            .len();
        // An entry of both kinds is one row under Instruments and one under Effects.
        for entry in &f.app.web_catalog.catalog.plugins {
            let item = ManagedItem::Entry(entry.catalog_id.clone());
            let kinds: Vec<Kind> = items
                .iter()
                .filter(|i| i.item == item)
                .map(|i| i.kind)
                .collect();
            match entry.kind {
                PluginKind::Both => {
                    assert_eq!(kinds, [Kind::Instruments, Kind::Effects], "{}", entry.name)
                }
                _ => assert_eq!(kinds.len(), 1, "{}", entry.name),
            }
        }
        let link_only_installed = 0;
        assert_eq!(
            not_installed + 2 + link_only_installed,
            f.app.web_catalog.catalog.plugins.len()
        );

        // A plugin no entry lists: once, though it sits in two files.
        let loner = ManagedItem::Scanned(PluginKey::new(PluginFormat::Clap, "org.loner"));
        assert_eq!(items.iter().filter(|i| i.item == loner).count(), 1);
        let loner = find(&items, &loner);
        assert_eq!(
            (loner.kind, loner.place),
            (Kind::Instruments, Place::System)
        );
        assert_eq!(loner.note, "CLAP");
        let cabinet = items.iter().find(|i| i.name == "C* CabinetIII").unwrap();
        assert_eq!(
            (cabinet.kind, cabinet.place),
            (Kind::Effects, Place::System)
        );
        assert_eq!(cabinet.vendor, "Tim Goetze");

        // A scanned plugin an entry lists is that entry's row; a bundled one is not listed.
        for gone in ["Managed", "Distro", "Slim Test"] {
            assert!(items.iter().all(|i| i.name != gone), "{gone}");
        }
    });
}

/// A scanned CLAP note effect and a catalogue `midi-effect` entry sit under the MIDI effects
/// branch.
#[test]
// Linux only: the catalogue exists on Linux only (docs/windows-port.md, decision 5).
#[cfg(target_os = "linux")]
fn scanned_and_catalogue_midi_effects_sit_under_the_midi_effects_branch() {
    with_temp_config_home(|| {
        let mut f = fixture();
        let arp = clap("Arp Thing", "org.c.arp", &["note-effect"], "/arp.clap");
        f.app.available_plugins.push(arp.clone());
        let items = tree_items(&f.app.web_catalog, &f.app.available_plugins);
        let item = find(&items, &ManagedItem::Scanned(arp.key()));
        assert_eq!(item.kind, Kind::MidiEffects, "{}", item.name);

        let catalog = Catalog::embedded_with_midi_effect(&f.system.catalog_id);
        f.app.web_catalog = WebCatalog::with_parts(
            catalog,
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Box::new(|| Err(Refusal::UnknownEntry)),
        );
        let items = tree_items(&f.app.web_catalog, &f.app.available_plugins);
        let entry = find(&items, &ManagedItem::Entry(f.system.catalog_id.clone()));
        assert_eq!(entry.kind, Kind::MidiEffects);
    });
}

#[test]
fn an_entry_with_a_record_stays_managed_whatever_its_job() {
    use crate::app_web_catalog::JobState;
    let busy = JobState::Uninstalling;
    assert_eq!(entry_place(&EntryStatus::Busy(&busy), true), Place::Managed);
    assert_eq!(
        entry_place(&EntryStatus::Busy(&JobState::Queued), false),
        Place::NotInstalled
    );
    assert_eq!(
        entry_place(&EntryStatus::InstalledBySystem("/x".into()), true),
        Place::System
    );
    assert_eq!(
        entry_place(&EntryStatus::Quarantined(None), true),
        Place::Managed
    );
}

#[test]
fn the_filter_matches_name_or_vendor_from_two_characters() {
    let item = TreeItem {
        item: ManagedItem::Entry("x".into()),
        name: "Surge XT".into(),
        note: String::new(),
        vendor: "Surge Synth Team".into(),
        kind: Kind::Instruments,
        place: Place::System,
        pick: false,
    };
    assert!(matches(&item, "xt"));
    assert!(matches(&item, "team"));
    assert!(matches(&item, "q"), "one character does not filter yet");
    assert!(!matches(&item, "vital"));
}

type Texts = Vec<(String, egui::Rect)>;

fn frame(app: &mut SlimphonicApp, ctx: &egui::Context, events: Vec<egui::Event>) -> Texts {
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
            egui::vec2(1000.0, 2400.0),
        )),
        time: Some(ctx.input(|i| i.time) + 0.1),
        events,
        ..Default::default()
    };
    let output = crate::headless_frame::run_frame(ctx, input, |ui| {
        app.draw_plugin_manager(&ui.ctx().clone())
    });
    let mut out = Vec::new();
    output.shapes.iter().for_each(|c| walk(&c.shape, &mut out));
    out
}

fn click(app: &mut SlimphonicApp, ctx: &egui::Context, needle: &str) {
    let drawn = frame(app, ctx, Vec::new());
    let pos = drawn
        .iter()
        .find(|(t, _)| t.starts_with(needle))
        .unwrap_or_else(|| panic!("{needle} is drawn: {drawn:?}"))
        .1
        .center();
    let button = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(app, ctx, vec![egui::Event::PointerMoved(pos), button(true)]);
    frame(app, ctx, vec![button(false)]);
}

fn has(drawn: &Texts, needle: &str) -> bool {
    drawn.iter().any(|(t, _)| t.contains(needle))
}

#[test]
fn a_click_on_a_row_shows_its_details_and_close_closes() {
    with_temp_config_home(|| {
        let mut f = fixture();
        let ctx = crate::fonts::context();
        f.app.open_plugin_manager();
        // An embedded window draws nothing on its first (sizing) frame.
        for _ in 0..2 {
            frame(&mut f.app, &ctx, Vec::new());
        }
        let drawn = frame(&mut f.app, &ctx, Vec::new());
        assert!(has(&drawn, "Pick a plugin on the left."));
        assert!(has(&drawn, "Pick a plugin on the left."));
        // System-installed starts collapsed.
        assert!(!has(&drawn, "Loner Synth"));

        click(&mut f.app, &ctx, "System-installed");
        click(&mut f.app, &ctx, "Loner Synth");
        let selected = f.app.web_tab.manager.as_ref().unwrap().nav.selected.clone();
        let loner = PluginKey::new(PluginFormat::Clap, "org.loner");
        assert!(selected == Some(NavItem::Item(ManagedItem::Scanned(loner))));
        let drawn = frame(&mut f.app, &ctx, Vec::new());
        assert!(has(&drawn, "Installed outside Slimphonic"));
        assert!(has(&drawn, "/usr/lib/clap/l.clap"));

        // The embedded window is shorter than the screen: the filter keeps the row in view.
        f.app.web_tab.manager.as_mut().unwrap().filter = f.managed.name.to_lowercase();
        click(&mut f.app, &ctx, &f.managed.name.clone());
        let drawn = frame(&mut f.app, &ctx, Vec::new());
        assert!(has(&drawn, "Uninstall"), "the entry's own buttons show");
        assert!(drawn.iter().filter(|(t, _)| t == "Close").count() == 1);

        click(&mut f.app, &ctx, "Close");
        assert!(f.app.web_tab.manager.is_none());
    });
}

#[test]
fn opening_it_again_brings_its_window_forward() {
    with_temp_config_home(|| {
        let mut app = SlimphonicApp::for_test();
        let ctx = crate::fonts::context();
        crate::headless_frame::draw_viewports_in_the_frame(&ctx);
        let mut focuses = || {
            app.open_plugin_manager();
            let output = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
                app.draw_plugin_manager(&ui.ctx().clone())
            });
            let mut commands = output.viewport_output.values().flat_map(|v| &v.commands);
            commands.any(|c| *c == egui::ViewportCommand::Focus)
        };
        focuses();
        assert!(focuses());
    });
}

#[test]
fn the_filter_lists_every_match_without_collapsing() {
    with_temp_config_home(|| {
        let mut f = fixture();
        let ctx = crate::fonts::context();
        f.app.open_plugin_manager();
        f.app.web_tab.manager.as_mut().unwrap().filter = "loner".into();
        // An embedded window draws nothing on its first (sizing) frame.
        frame(&mut f.app, &ctx, Vec::new());
        let drawn = frame(&mut f.app, &ctx, Vec::new());
        assert!(has(&drawn, "Loner Synth"));
        assert!(!has(&drawn, &f.managed.name));
    });
}

#[test]
fn the_arrow_keys_fold_the_tree_and_enter_installs_the_selected_entry() {
    with_temp_config_home(|| {
        let mut f = fixture();
        let ctx = crate::fonts::context();
        f.app.open_plugin_manager();
        let press = |f: &mut Fixture, key: egui::Key| {
            frame(
                &mut f.app,
                &ctx,
                vec![crate::ui::panel_probe::key_press(key)],
            );
            settle(f, &ctx)
        };
        let drawn = settle(&mut f, &ctx);
        assert!(has(&drawn, &f.managed.name));
        let group = |f: &Fixture| match f.app.web_tab.manager.as_ref().unwrap().nav.selected {
            Some(NavItem::Group(id)) => Some(id),
            _ => None,
        };
        assert!(group(&f).is_none());
        // Down rests on the first header; Left closes it and Right opens it, staying on it.
        press(&mut f, egui::Key::ArrowDown);
        let header = group(&f);
        let is_open = |id: Option<egui::Id>| {
            egui::collapsing_header::CollapsingState::load(&ctx, id.unwrap())
                .is_some_and(|s| s.is_open())
        };
        assert!(is_open(header));
        press(&mut f, egui::Key::ArrowLeft);
        assert!(!is_open(header));
        press(&mut f, egui::Key::ArrowRight);
        assert!(is_open(header));
        assert_eq!(group(&f), header, "the cursor stays on the opened header");

        let free = |e: &&Entry| {
            matches!(
                row_status(&f.app.web_catalog, &e.catalog_id),
                EntryStatus::NotInstalled
            ) && e.host_install().is_some_and(|i| i.link_url.is_none())
        };
        let id = f
            .app
            .web_catalog
            .catalog
            .plugins
            .iter()
            .find(free)
            .unwrap()
            .catalog_id
            .clone();
        let manager = f.app.web_tab.manager.as_mut().unwrap();
        manager.nav.selected = Some(NavItem::Item(ManagedItem::Entry(id.clone())));
        press(&mut f, egui::Key::Enter);
        let job = matches!(row_status(&f.app.web_catalog, &id), EntryStatus::Busy(_));
        assert!(job || f.app.web_tab.pending_download.is_some());
    });
}

#[test]
fn escape_closes_the_dialog() {
    with_temp_config_home(|| {
        let mut f = fixture();
        let ctx = crate::fonts::context();
        f.app.open_plugin_manager();
        frame(&mut f.app, &ctx, Vec::new());
        let escape = crate::ui::panel_probe::key_press(egui::Key::Escape);
        frame(&mut f.app, &ctx, vec![escape]);
        assert!(f.app.web_tab.manager.is_none());
    });
}

/// The footer keeps one row's height frame after frame: a centred layout in it once took
/// the whole height each frame, so the footer grew until it covered the dialog.
#[test]
fn the_footer_keeps_its_height_frame_after_frame() {
    with_temp_config_home(|| {
        let mut f = fixture();
        let ctx = crate::fonts::context();
        f.app.open_plugin_manager();
        let close_y = |drawn: &Texts| drawn.iter().find(|(t, _)| t == "Close").unwrap().1.top();
        // The first frame lays the panel out before it knows its height.
        frame(&mut f.app, &ctx, Vec::new());
        let first = close_y(&frame(&mut f.app, &ctx, Vec::new()));
        for _ in 0..20 {
            frame(&mut f.app, &ctx, Vec::new());
        }
        let drawn = frame(&mut f.app, &ctx, Vec::new());
        assert_eq!(close_y(&drawn), first);
        assert!(has(&drawn, "Pick a plugin on the left."), "{drawn:?}");
    });
}

#[test]
fn the_star_toggle_shows_only_editors_picks_and_combines_with_the_filter() {
    let item = |name: &str, pick| TreeItem {
        item: ManagedItem::Entry(name.into()),
        name: name.into(),
        note: String::new(),
        vendor: String::new(),
        kind: Kind::Instruments,
        place: Place::NotInstalled,
        pick,
    };
    let (picked, plain) = (item("Surge XT", true), item("Vital", false));
    assert!(shown(&picked, "", false) && shown(&plain, "", false));
    assert!(shown(&picked, "", true) && !shown(&plain, "", true));
    assert!(shown(&picked, "su", true), "a pick that matches the text");
    assert!(!shown(&picked, "vital", true), "a pick the text rules out");
    assert!(!shown(&plain, "vital", true), "a match that is no pick");

    with_temp_config_home(|| {
        let f = fixture();
        let items = tree_items(&f.app.web_catalog, &f.app.available_plugins);
        let loner = ManagedItem::Scanned(PluginKey::new(PluginFormat::Clap, "org.loner"));
        assert!(!find(&items, &loner).pick, "no catalogue entry, no pick");
        let picks = items.iter().filter(|i| shown(i, "", true)).count();
        assert_eq!(picks, items.iter().filter(|i| i.pick).count());
        assert!(picks < items.len());
    });
}

#[test]
fn the_star_toggle_is_on_at_first_start_and_its_change_is_saved() {
    with_temp_config_home(|| {
        let mut f = fixture();
        crate::settings::save_plugin_picks_only(true).unwrap();
        // Forget the saved choice, as a first start has none.
        let file = crate::settings::settings_dir()
            .unwrap()
            .join("settings.json");
        std::fs::remove_file(file).unwrap();
        assert!(PluginManager::default().picks_only);

        let ctx = crate::fonts::context();
        f.app.web_tab.manager = Some(PluginManager::default());
        for _ in 0..2 {
            frame(&mut f.app, &ctx, Vec::new());
        }
        click(&mut f.app, &ctx, crate::ui::icons::STAR);
        assert!(!f.app.web_tab.manager.as_ref().unwrap().picks_only);
        assert!(!crate::settings::load_plugin_picks_only());
        assert!(!PluginManager::default().picks_only);
    });
}

#[test]
fn charlatan_3_is_an_editors_pick() {
    let catalog = Catalog::embedded(&mut Default::default());
    let entry = catalog
        .plugins
        .iter()
        .find(|e| e.catalog_id == "charlatan3")
        .expect("listed");
    assert!(entry.score.editors_pick);
}

#[test]
fn the_star_pill_sits_right_of_the_filter_field_on_one_line() {
    with_temp_config_home(|| {
        let mut f = fixture();
        let ctx = crate::fonts::context();
        f.app.open_plugin_manager();
        for _ in 0..2 {
            frame(&mut f.app, &ctx, Vec::new());
        }
        let drawn = frame(&mut f.app, &ctx, Vec::new());
        let rect_of = |needle: &str| {
            drawn
                .iter()
                .find(|(t, _)| t.contains(needle))
                .unwrap_or_else(|| panic!("{needle} is drawn"))
                .1
        };
        let (hint, star) = (rect_of("Filter…"), rect_of(crate::ui::icons::STAR));
        assert!(star.min.x > hint.max.x, "{star:?} right of {hint:?}");
        assert!((star.center().y - hint.center().y).abs() < 4.0, "one line");
    });
}

/// Frames until the embedded window has drawn its tree.
fn settle(f: &mut Fixture, ctx: &egui::Context) -> Texts {
    for _ in 0..3 {
        frame(&mut f.app, ctx, Vec::new());
    }
    frame(&mut f.app, ctx, Vec::new())
}

#[test]
fn the_plugin_manager_builds_its_tree_once_while_nothing_changes() {
    with_temp_config_home(|| {
        let mut f = fixture();
        let ctx = crate::fonts::context();
        let mut plugins = std::mem::take(&mut f.app.available_plugins);
        plugins.extend((0..500).map(|i| {
            clap(
                &format!("Bulk {i}"),
                &format!("org.bulk.{i}"),
                &[],
                &format!("/usr/lib/clap/bulk{i}.clap"),
            )
        }));
        f.app.web_catalog.set_scanned(&plugins);
        f.app.available_plugins = plugins;
        f.app.open_plugin_manager();
        TREE_BUILDS.with(|n| n.set(0));
        settle(&mut f, &ctx);
        for _ in 0..20 {
            frame(&mut f.app, &ctx, Vec::new());
        }
        assert_eq!(TREE_BUILDS.with(|n| n.get()), 1);
        let memo = &f.app.web_tab.manager.as_ref().unwrap().tree;
        assert!(memo.items.len() > 500);
        // Typing in the filter narrows the rows without rebuilding them.
        f.app.web_tab.manager.as_mut().unwrap().filter = "bulk 4".into();
        frame(&mut f.app, &ctx, Vec::new());
        let memo = &f.app.web_tab.manager.as_ref().unwrap().tree;
        assert_eq!(memo.shown.len(), 111, "Bulk 4, 40..49 and 400..499");
        assert_eq!(TREE_BUILDS.with(|n| n.get()), 1);
    });
}

#[test]
fn an_install_updates_the_tree() {
    with_temp_config_home(|| {
        let mut f = fixture();
        let ctx = crate::fonts::context();
        f.app.open_plugin_manager();
        f.app.web_tab.manager.as_mut().unwrap().filter = "fresh".into();
        let drawn = settle(&mut f, &ctx);
        assert!(!has(&drawn, "Fresh Synth"));
        // An install ends with a rescan that finds the new file.
        let mut plugins = std::mem::take(&mut f.app.available_plugins);
        plugins.push(clap(
            "Fresh Synth",
            "org.fresh",
            &[],
            "/usr/lib/clap/fresh.clap",
        ));
        f.app.web_catalog.set_scanned(&plugins);
        f.app.available_plugins = plugins;
        let drawn = frame(&mut f.app, &ctx, Vec::new());
        assert!(has(&drawn, "Fresh Synth"));
    });
}

#[test]
fn the_rescan_pill_loads_a_skipped_library_again() {
    with_temp_config_home(|| {
        let delay = crate::plugin_library::bundled_clap("slimphonic_delay", "delay.clap");
        // The marker of a load that never returned: the guard's drop never ran.
        std::mem::forget(
            crate::web_catalog::probe::Quarantine::in_settings()
                .unwrap()
                .arm(&delay)
                .unwrap(),
        );
        let mut app = SlimphonicApp::for_test();
        let listed = |app: &SlimphonicApp| {
            app.available_plugins
                .iter()
                .any(|p| p.path() == delay.as_path())
        };
        assert!(!listed(&app), "the quarantined library was loaded");
        let ctx = crate::fonts::context();
        app.open_plugin_manager();
        for _ in 0..2 {
            frame(&mut app, &ctx, Vec::new());
        }
        click(&mut app, &ctx, "Rescan");
        assert!(!listed(&app), "the rescan waits for the next frame");
        app.run_busy_jobs(&ctx);
        assert!(listed(&app), "Rescan did not load it again");
    });
}
