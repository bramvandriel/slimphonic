//! The plugin's host callbacks are counted for the wrapper's facts line.

use super::fake_plugin::{FakeFactory, FakeState};
use super::*;
use crate::plugin_readouts::HostCall;

#[test]
fn host_calls_from_the_plugin_increment_their_own_counters() {
    let state = Arc::new(FakeState::default());
    let core = FakeFactory::new(state.clone()).load("Fake").unwrap();
    let host = state.host();
    let calls = &core.host_data.readouts.host_calls;
    unsafe {
        let params =
            ((*host).get_extension)(host, c"clap.params".as_ptr()) as *const ClapHostParams;
        ((*params).request_flush)(host);
        ((*params).request_flush)(host);
        ((*params).rescan)(host, 0);
        ((*host).request_callback)(host);
        ((*host).request_callback)(host);
        ((*host).request_callback)(host);
        ((*host).request_restart)(host);
        ((*host).request_process)(host);
    }
    assert_eq!(calls.count(HostCall::Flush), 2);
    assert_eq!(calls.count(HostCall::Callback), 3);
    assert_eq!(calls.count(HostCall::Rescan), 1);
    assert_eq!(calls.count(HostCall::Restart), 1);
    assert_eq!(calls.count(HostCall::Process), 1);
}
