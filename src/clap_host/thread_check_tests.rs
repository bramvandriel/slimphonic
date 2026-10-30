//! `clap.thread-check`, host side: which threads count as the audio thread, and that the
//! draft `clap.scratch-memory` is not offered. Against `fake_plugin`.

use super::fake_plugin::{FakeFactory, FakeState};
use super::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

fn load() -> (Arc<FakeState>, ClapPluginCore) {
    let state = Arc::new(FakeState::default());
    let core = FakeFactory::new(state.clone()).load("Fake").unwrap();
    (state, core)
}

fn check(host: *const ClapHost) -> &'static ClapHostThreadCheck {
    let ext = unsafe { ((*host).get_extension)(host, c"clap.thread-check".as_ptr()) };
    assert!(!ext.is_null());
    unsafe { &*(ext as *const ClapHostThreadCheck) }
}

fn is_audio(host: *const ClapHost) -> bool {
    unsafe { (check(host).is_audio_thread)(host) }
}

fn is_main(host: *const ClapHost) -> bool {
    unsafe { (check(host).is_main_thread)(host) }
}

#[test]
fn is_audio_thread_is_false_on_a_plain_spawned_thread() {
    let (state, _core) = load();
    let host = state.host() as usize;
    let (audio, main) = std::thread::spawn(move || {
        let host = host as *const ClapHost;
        (is_audio(host), is_main(host))
    })
    .join()
    .unwrap();
    assert!(!audio, "a plugin's own thread is not the audio thread");
    assert!(!main);
    assert!(!is_audio(state.host()), "nor is the main thread");
    assert!(is_main(state.host()));
}

#[test]
fn is_audio_thread_is_true_on_the_callback_and_a_graph_worker() {
    let (state, _core) = load();
    let host = state.host() as usize;
    let (inside, after) = std::thread::spawn(move || {
        let host = host as *const ClapHost;
        let inside = crate::lock::as_audio_thread(|| is_audio(host));
        (inside, is_audio(host))
    })
    .join()
    .unwrap();
    assert!(inside);
    assert!(!after, "leaving the scope ends it");
}

#[test]
fn is_audio_thread_ends_after_a_panic_in_the_scope() {
    let (state, _core) = load();
    let _ = std::panic::catch_unwind(|| crate::lock::as_audio_thread(|| panic!("render")));
    assert!(!is_audio(state.host()));
}

#[test]
fn a_restart_stand_in_is_main_and_audio_thread() {
    let (state, _core) = load();
    crate::lock::as_audio_thread(|| {
        assert!(is_main(state.host()));
        assert!(is_audio(state.host()));
    });
}

static POOL_HOST: AtomicUsize = AtomicUsize::new(0);
static POOL_TASKS: AtomicUsize = AtomicUsize::new(0);
static POOL_NOT_AUDIO: AtomicBool = AtomicBool::new(false);

unsafe extern "C" fn audio_checking_exec(_: *const ClapPlugin, _: u32) {
    if !is_audio(POOL_HOST.load(Ordering::Relaxed) as *const ClapHost) {
        POOL_NOT_AUDIO.store(true, Ordering::Relaxed);
    }
    POOL_TASKS.fetch_add(1, Ordering::Relaxed);
}

#[test]
fn a_thread_pool_task_runs_as_audio_thread() {
    let (state, _core) = load();
    POOL_HOST.store(state.host() as usize, Ordering::Relaxed);
    let pool = crate::thread_pool::ThreadPool::new();
    pool.execute(std::ptr::null(), audio_checking_exec, 32);
    assert_eq!(POOL_TASKS.load(Ordering::Relaxed), 32);
    assert!(!POOL_NOT_AUDIO.load(Ordering::Relaxed));
    assert!(!is_audio(state.host()), "the caller is back outside");
}

#[test]
fn the_host_does_not_offer_scratch_memory() {
    let (state, _core) = load();
    let host = state.host();
    for id in [c"clap.scratch-memory/1", c"clap.scratch-memory"] {
        assert!(unsafe { ((*host).get_extension)(host, id.as_ptr()) }.is_null());
    }
}
