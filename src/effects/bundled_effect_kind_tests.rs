use super::*;
use std::path::PathBuf;

#[test]
fn every_kind_round_trips_through_its_own_plugin_id() {
    for kind in BundledEffectKind::ALL {
        assert_eq!(
            BundledEffectKind::from_plugin_id(kind.plugin_id()),
            Some(kind)
        );
    }
    assert_eq!(
        BundledEffectKind::from_plugin_id("com.example.not-ours"),
        None
    );
}

#[test]
fn only_clap_sources_resolve_to_a_bundled_kind() {
    let clap = PluginSource::Clap {
        path: PathBuf::new(),
        plugin_id: crate::BUNDLED_GATE_ID.to_string(),
    };
    assert_eq!(clap.bundled_kind(), Some(BundledEffectKind::Gate));
    let ladspa = PluginSource::Ladspa {
        path: PathBuf::new(),
        index: 0,
    };
    assert_eq!(ladspa.bundled_kind(), None);
}
