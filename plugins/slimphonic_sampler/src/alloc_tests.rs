//! Tests: `process` never allocates or frees, and survives main-thread state loads.

clap_test_host::standard_plugin_tests! {
    entry: &super::clap_entry, id: super::PLUGIN_ID, instrument: true,
    shared: super::Shared,
    tempo: 120.0,
    new: offline,
}

/// Offline, so a rebuild a knob asks for (Reverse, Stretch) is done before the block goes on,
/// not whenever the worker gets there.
fn offline() -> clap_test_host::TestPlugin {
    let plugin = clap_test_host::TestPlugin::new(&super::clap_entry, super::PLUGIN_ID);
    crate::repeatability_tests::go_offline(&plugin);
    plugin
}
