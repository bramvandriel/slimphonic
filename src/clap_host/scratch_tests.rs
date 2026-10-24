//! `clap.scratch-memory/1`, host side, as the fake plugin sees it.

use super::super::fake_plugin::{FakeFactory, FakeState};
use super::*;

fn load() -> (Arc<FakeState>, ClapPluginCore) {
    let state = Arc::new(FakeState::default());
    let core = FakeFactory::new(state.clone()).load("Fake").unwrap();
    (state, core)
}

fn scratch_ext(state: &FakeState) -> &'static ClapHostScratchMemory {
    let host = state.host();
    let ext = unsafe { ((*host).get_extension)(host, c"clap.scratch-memory/1".as_ptr()) };
    assert!(!ext.is_null(), "the host offers clap.scratch-memory/1");
    unsafe { &*(ext as *const ClapHostScratchMemory) }
}

/// Reserved while the plugin is stopped, `access` hands out a cache-line aligned buffer
/// of at least the size asked for, the same one every call; a later reserve replaces it.
#[test]
fn scratch_memory_reserved_while_stopped_is_accessible_aligned_and_writable() {
    let (state, core) = load();
    let ext = scratch_ext(&state);
    let host = state.host();
    core.stop_processing();
    assert!(unsafe { (ext.reserve)(host, 4096, 0) });
    let ptr = unsafe { (ext.access)(host) } as *mut u8;
    assert!(!ptr.is_null());
    assert_eq!(ptr as usize % 64, 0);
    unsafe { std::ptr::write_bytes(ptr, 0xA5, 4096) };
    assert_eq!(unsafe { (ext.access)(host) } as *mut u8, ptr);
    assert!(unsafe { (ext.reserve)(host, 100, 1) });
    assert!(!unsafe { (ext.access)(host) }.is_null());
    // Deactivation releases it.
    core.host_data.scratch.release();
    assert!(unsafe { (ext.access)(host) }.is_null());
}

#[test]
fn scratch_memory_access_without_a_reserve_is_null() {
    let (state, _core) = load();
    assert!(unsafe { (scratch_ext(&state).access)(state.host()) }.is_null());
}

#[test]
fn scratch_memory_reserve_while_processing_or_for_many_threads_is_refused() {
    let (state, core) = load();
    let ext = scratch_ext(&state);
    let host = state.host();
    assert!(core.is_processing());
    assert!(!unsafe { (ext.reserve)(host, 4096, 0) });
    assert!(unsafe { (ext.access)(host) }.is_null());
    core.stop_processing();
    assert!(!unsafe { (ext.reserve)(host, 4096, 4) }, "one buffer only");
    assert!(!unsafe { (ext.reserve)(host, u32::MAX, 0) }, "absurd size");
    assert!(unsafe { (ext.access)(host) }.is_null());
}

/// A reactivation (a restart's deactivate and activate) frees the buffer.
#[test]
fn scratch_memory_is_released_by_a_reactivation() {
    let (state, core) = load();
    let ext = scratch_ext(&state);
    let host = state.host();
    core.stop_processing();
    assert!(unsafe { (ext.reserve)(host, 256, 0) });
    assert!(core.activate_and_start(48_000, 64));
    assert!(unsafe { (ext.access)(host) }.is_null());
}
