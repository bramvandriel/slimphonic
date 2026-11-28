//! Tests: a panic in the derive worker's build is survived and said once
//! (`derive.rs`, `DeriveShared::build_failed`), and an offline render does not wait for it.

use super::*;
use crate::derive::PANIC_BUILDS;
use crate::handoff_tests::SERIAL;
use crate::repeatability_tests::{go_offline, sampler};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

const BLOCK: usize = 256;

/// Blocks of silence-in, `keys` struck on the first, until `done` holds or five seconds pass.
fn process_until(
    plugin: &clap_test_host::TestPlugin,
    keys: &[i16],
    done: impl Fn() -> bool,
) -> bool {
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    plugin.process(None, &mut l, &mut r, keys);
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if done() {
            return true;
        }
        plugin.process(None, &mut l, &mut r, &[]);
        std::thread::sleep(Duration::from_millis(2));
    }
    done()
}

fn shared_of(plugin: &clap_test_host::TestPlugin) -> &'static Shared {
    // SAFETY: the plugin outlives the test body that asks.
    unsafe { Plugin::shared_of(plugin.ptr()) }
}

fn band_cutoff(plugin: &clap_test_host::TestPlugin) -> Option<f32> {
    // SAFETY: the test thread is the only one processing this instance.
    unsafe { Plugin::audio_of(plugin.ptr()) }.current_key().1
}

#[test]
fn a_build_that_panics_does_not_kill_the_worker() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = sampler(4);
    let shared = shared_of(&plugin);
    PANIC_BUILDS.store(1, Ordering::SeqCst);
    // The first request's build panics; a higher note asks for another.
    assert!(process_until(&plugin, &[100], || {
        shared.derive.failure_reports.load(Ordering::Relaxed) == 1
    }));
    assert_eq!(
        band_cutoff(&plugin),
        None,
        "the failed build installed nothing"
    );
    assert!(
        process_until(&plugin, &[120], || band_cutoff(&plugin).is_some()),
        "the worker built the next request"
    );
    PANIC_BUILDS.store(0, Ordering::SeqCst);
}

#[test]
fn a_failed_build_is_reported_once() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = sampler(8);
    let shared = shared_of(&plugin);
    PANIC_BUILDS.store(3, Ordering::SeqCst);
    for key in [90, 100, 110] {
        let before = shared.derive.worker_builds.load(Ordering::Relaxed);
        assert!(process_until(&plugin, &[key], || {
            shared.derive.worker_builds.load(Ordering::Relaxed) > before
                && lock_failed(shared).is_some()
        }));
        // Let the worker finish the failed build before the next request replaces it.
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(shared.derive.failure_reports.load(Ordering::Relaxed), 1);
    // A success ends the burst: the next failure is said again.
    assert!(process_until(&plugin, &[120], || band_cutoff(&plugin).is_some()));
    assert!(!shared.derive.failure_reported.load(Ordering::Relaxed));
    PANIC_BUILDS.store(0, Ordering::SeqCst);
}

fn lock_failed(shared: &Shared) -> Option<DeriveRequest> {
    *crate::derive::lock(&shared.derive.failed)
}

#[test]
fn an_offline_render_does_not_wait_for_a_build_that_failed() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = sampler(4);
    go_offline(&plugin);
    let shared = shared_of(&plugin);
    PANIC_BUILDS.store(1, Ordering::SeqCst);
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    plugin.process(None, &mut l, &mut r, &[100]);
    let started = Instant::now();
    plugin.process(None, &mut l, &mut r, &[]);
    assert!(
        started.elapsed() < crate::derive_link::OFFLINE_BUILD_WAIT / 2,
        "the block did not sit out the bound"
    );
    // SAFETY: the test thread is the only one processing this instance.
    let audio = unsafe { Plugin::audio_of(plugin.ptr()) };
    assert!(audio.gave_up.is_some(), "the request is given up on");
    assert_eq!(shared.derive.failure_reports.load(Ordering::Relaxed), 1);
    PANIC_BUILDS.store(0, Ordering::SeqCst);
}
