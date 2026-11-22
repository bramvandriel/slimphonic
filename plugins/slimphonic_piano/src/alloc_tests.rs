//! Tests: `process` never allocates or frees, and survives main-thread state loads.

#[test]
fn process_neither_allocates_nor_frees() {
    clap_test_host::assert_process_never_allocates(&super::clap_entry, super::PLUGIN_ID, true);
}

/// A block of 5000 param events allocates nothing: the event list was built with its capacity
/// and the rest is dropped.
#[test]
fn process_with_5000_param_events_allocates_nothing() {
    clap_test_host::assert_dense_param_events_never_allocate(
        &super::clap_entry,
        super::PLUGIN_ID,
        true,
        5000,
    );
}

#[test]
fn process_runs_safely_while_state_is_loaded_and_read() {
    clap_test_host::process_while_loading_states(
        &super::clap_entry,
        super::PLUGIN_ID,
        true,
        std::time::Duration::from_secs(1),
    );
}
