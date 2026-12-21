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

#[test]
fn every_host_callback_refuses_a_null_host() {
    let null: *const ClapHost = std::ptr::null();
    let ext = |id: &[u8]| host_ext::offered_extension(id);
    unsafe {
        let gui = &*(ext(b"clap.gui") as *const ClapHostGui);
        assert!(!(gui.request_resize)(null, 1, 1));
        (gui.closed)(null, true);
        let params = &*(ext(b"clap.params") as *const ClapHostParams);
        (params.rescan)(null, 0);
        (params.clear)(null, 0, CLAP_PARAM_CLEAR_ALL);
        (params.request_flush)(null);
        let check = &*(ext(b"clap.thread-check") as *const ClapHostThreadCheck);
        assert!(!(check.is_main_thread)(null));
        let pool = &*(ext(b"clap.thread-pool") as *const ClapHostThreadPool);
        assert!(!(pool.request_exec)(null, 1));
        let log = &*(ext(b"clap.log") as *const ClapHostLog);
        (log.log)(null, 0, c"hello".as_ptr());
        let latency = &*(ext(b"clap.latency") as *const ClapHostLatency);
        (latency.changed)(null);
        host_ext::host_request_process(null);
        host_ext::host_request_callback(null);
        host_ext::host_request_restart(null);
    }
}
