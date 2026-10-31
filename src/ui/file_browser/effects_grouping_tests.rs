use super::search_skips_collapsing_header_tests::{frame, lists};
use super::*;

fn surge_pair() -> [AnyPluginInfo; 2] {
    [
        AnyPluginInfo::from_arc(std::sync::Arc::new(crate::vst3_host::Vst3PluginInfo {
            so_path: "/usr/lib/vst3/Surge XT.vst3".into(),
            class_id: [
                0xab, 0xcd, 0xef, 0x01, 0x91, 0x82, 0xfa, 0xeb, 0x56, 0x6d, 0x62, 0x41, 0x53, 0x67,
                0x58, 0x54,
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
        .find(|(t, _)| t.contains(needle))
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
        .retain(|p| is_native(p) && !p.is_instrument());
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
    let expected: [(&str, &[&str]); 6] = [
        ("Reverb", &["Slim Reverb"]),
        ("Delay", &["Slim Delay"]),
        ("EQ and filters", &["Slim Parametric EQ"]),
        (
            "Dynamics",
            &[
                "Slim Compressor",
                "Slim Gate",
                "Slim Limiter",
                "Slim Wummsgeber",
            ],
        ),
        ("Distortion", &["Slim Saturation"]),
        ("Utility and mixing", &["Slim Recorder"]),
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
    assert!(lists(&texts, "Slim Reverb") && lists(&texts, "Slim Gate"));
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
        labels: crate::clap_host::CATEGORY_GROUPS,
        group_of: &effect_group_of,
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
fn the_instruments_tab_never_shows_an_effect_group() {
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx.clone(), None, None);
    app.left_tab = LeftTab::Instruments;
    let texts = frame(&mut app, &ctx, Vec::new());
    // "Other" is a label both tabs have.
    for group in crate::clap_host::CATEGORY_GROUPS
        .iter()
        .filter(|g| **g != "Other")
    {
        assert!(!texts.iter().any(|(t, _)| t == group), "{group}: {texts:?}");
    }
}
