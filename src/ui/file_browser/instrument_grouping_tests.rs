//! The Instruments tab lists "Discovered" under `PluginCategory` groups (curated rows from
//! the vendored catalogue, then metadata) and keeps "Native" flat; driven through the real
//! Browser with the real catalogue and a temporary settings folder.

use super::plugin_visibility_tests::{clap, click_text, frame, lists, open_menu, y_of, Texts};
use super::*;
use crate::settings::with_temp_config_home;
use std::sync::Arc;

/// Surge XT's VST3 class id; the catalogue pairs it with its CLAP id, which is curated.
const SURGE_VST3: [u8; 16] = [
    0xab, 0xcd, 0xef, 0x01, 0x91, 0x82, 0xfa, 0xeb, 0x56, 0x6d, 0x62, 0x41, 0x53, 0x67, 0x58, 0x54,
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
            let top = header_y(&texts, group).unwrap_or_else(|| panic!("no {group}: {texts:?}"));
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
        for name in ["Slim Luthier", "Slim Sampler", "Slim Drum Kit"] {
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
fn the_category_menu_is_offered_on_discovered_and_hidden_rows_not_native_ones() {
    with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = app();
        let native = open_menu(&mut app, &ctx, "Slim Luthier");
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
