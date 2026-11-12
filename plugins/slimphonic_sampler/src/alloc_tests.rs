//! Tests: `process` never allocates or frees.

/// Once warmed up, `process` neither allocates nor frees, with notes
/// and every param moving mid-block.
#[test]
fn process_neither_allocates_nor_frees() {
    clap_test_host::assert_process_never_allocates_with_tempo(
        &super::clap_entry,
        super::PLUGIN_ID,
        true,
        Some(120.0),
    );
}

/// A block of 5000 param events allocates nothing: the event list was
/// built with its capacity and the rest is dropped.
#[test]
fn process_with_5000_param_events_allocates_nothing() {
    clap_test_host::assert_dense_param_events_never_allocate(
        &super::clap_entry,
        super::PLUGIN_ID,
        true,
        5000,
    );
}
