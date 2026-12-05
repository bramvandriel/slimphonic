//! Tests: `process` never allocates or frees, and survives main-thread state loads.

clap_test_host::standard_plugin_tests! {
    entry: &super::clap_entry, id: super::PLUGIN_ID, instrument: true,
    shared: super::Shared,
    tempo: 120.0,
}
