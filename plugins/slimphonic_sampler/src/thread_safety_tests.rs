//! Tests: `process` beside state loads and reads on other threads.

/// The shared baseline: params, state and latency from the main thread
/// while `process` runs. The plugin's own handoff test below also
/// loads samples.
#[test]
fn process_runs_safely_while_state_is_loaded_and_read() {
    clap_test_host::process_while_loading_states(
        &super::clap_entry,
        super::PLUGIN_ID,
        true,
        std::time::Duration::from_secs(1),
    );
}
