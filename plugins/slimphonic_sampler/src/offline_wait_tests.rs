//! Tests: the offline render's wait for the derive worker's build (`derive_link.rs`,
//! `offline_build`) is bounded once, never runs on a live block, and does not depend on what
//! sits in the result slot.

use super::*;
use crate::derive::{lock, EditToggles, RATIO_ONE};
use crate::handoff_tests::SERIAL;
use crate::repeatability_tests::{go_offline, sampler};
use std::time::Duration;

/// A bound short enough for a test, long enough for a worker to answer a healthy request.
const SHORT_WAIT: Duration = Duration::from_millis(40);

/// An instance owned outright, offline, with a request for the installed sample out that no
/// worker answers (none is started), and the wait shortened.
fn waiting_instance() -> Plugin {
    let mut instance = new_instance(std::ptr::null());
    let (inst, audio) = instance.parts_mut();
    inst.render.set(true);
    audio.offline_wait = SHORT_WAIT;
    audio.requested = Some(request_for(audio, 1_000.0));
    audio.requested_offline = true;
    instance
}

fn request_for(audio: &AudioState, cutoff_hz: f32) -> DeriveRequest {
    DeriveRequest {
        generation: audio.asset_generation,
        toggles: EditToggles::of(&audio.asset.edits),
        cutoff_hz: Some(cutoff_hz),
        ratio_q: RATIO_ONE,
        keep_onsets: false,
        tune_cents: None,
        slicer_mode: false,
    }
}

fn answered(request: DeriveRequest) -> Box<Derived> {
    Box::new(Derived {
        request,
        sample_frames: build_default_tone_asset().frame_count(),
        asset: build_default_tone_asset(),
        band: None,
        map: None,
    })
}

#[test]
fn a_timed_out_wait_is_not_repeated_on_every_block() {
    let mut instance = waiting_instance();
    let (inst, audio) = instance.parts_mut();
    inst.install_derived(audio);
    let first = audio.wait_sleeps;
    assert!(first > 0, "the first block waited for the build");
    for _ in 0..3 {
        inst.install_derived(audio);
    }
    assert_eq!(audio.wait_sleeps, first, "no later block waited again");
}

#[test]
fn a_new_request_is_waited_for_again_after_a_timeout() {
    let mut instance = waiting_instance();
    let (inst, audio) = instance.parts_mut();
    inst.install_derived(audio);
    let first = audio.wait_sleeps;
    audio.requested = Some(request_for(audio, 2_000.0));
    audio.gave_up = None; // what `request_derive` does for a request it leaves
    inst.install_derived(audio);
    assert!(audio.wait_sleeps > first);
}

#[test]
fn a_request_dropped_as_stale_does_not_stall_the_render() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut instance = waiting_instance();
    let (inst, audio) = instance.parts_mut();
    assert!(inst.start_worker());
    // `state_load` publishes the new sample's source before its swap is installed: the worker
    // finds the request older than the source and drops it unanswered.
    let (generation, asset) = (audio.asset_generation, audio.asset.clone());
    *lock(&inst.derive.source) = Some((generation + 1, asset));
    let request = audio.requested.unwrap();
    *lock(&inst.derive.request) = Some(request);
    inst.worker_thread.get().unwrap().unpark();
    inst.install_derived(audio);
    let first = audio.wait_sleeps;
    assert!(first > 0, "the wait ran its bound");
    inst.install_derived(audio);
    assert_eq!(audio.wait_sleeps, first, "the next block did not wait");
    assert!(inst.derive.results.take().is_none(), "nothing was built");
}

#[test]
fn a_live_block_never_waits_even_right_after_an_offline_render() {
    let mut instance = waiting_instance();
    let (inst, audio) = instance.parts_mut();
    // Asked for while live, still in flight when the mode went offline.
    audio.requested_offline = false;
    inst.install_derived(audio);
    assert_eq!(
        audio.wait_sleeps, 0,
        "a build asked for live is not waited for"
    );
    // The mode back to real time with the request out: the live callback never sleeps.
    audio.requested_offline = true;
    inst.render.set(false);
    inst.install_derived(audio);
    assert_eq!(audio.wait_sleeps, 0, "a live block never waits");
    // The control: asked for offline, the mode offline, it waits.
    inst.render.set(true);
    inst.install_derived(audio);
    assert!(audio.wait_sleeps > 0);
}

#[test]
fn reset_forgets_the_build_in_flight() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = sampler(8);
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    let on = [clap_test_host::TimedEvent::On(0, 100, 1.0)];
    plugin.process_events(None, &mut l, &mut r, &clap_test_host::EventList::new(&on));
    go_offline(&plugin);
    plugin.reset();
    // SAFETY: the test thread is the only one processing this instance.
    let audio = unsafe { Plugin::audio_of(plugin.ptr()) };
    assert!(audio.requested.is_none(), "reset left a request out");
    let before = audio.wait_sleeps;
    plugin.process(None, &mut l, &mut r, &[]);
    assert_eq!(
        audio.wait_sleeps, before,
        "no wait for a build asked for live"
    );
}

#[test]
fn a_stale_result_in_the_slot_does_not_skip_the_offline_wait() {
    let mut instance = waiting_instance();
    let (inst, audio) = instance.parts_mut();
    // A build of an older request sits in the slot at block start.
    inst.derive
        .results
        .offer(answered(request_for(audio, 500.0)));
    inst.install_derived(audio);
    assert!(
        audio.wait_sleeps > 0,
        "the block waited for the build it asked for"
    );
    assert!(audio.derived.is_none(), "the stale build was not installed");
}

#[test]
fn the_build_asked_for_is_installed_when_it_arrives_during_the_wait() {
    let mut instance = waiting_instance();
    let (inst, audio) = instance.parts_mut();
    audio.offline_wait = Duration::from_secs(5);
    let wanted = audio.requested.unwrap();
    let results = &inst.derive.results;
    std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(20));
            results.offer(answered(wanted));
        });
        inst.install_derived(audio);
    });
    assert_eq!(audio.derived.as_ref().map(|d| d.request), Some(wanted));
    assert!(audio.requested.is_none());
}

#[test]
fn a_waiting_block_leaves_at_once_when_a_sample_swap_is_pending() {
    let mut instance = waiting_instance();
    let (inst, audio) = instance.parts_mut();
    audio.offline_wait = Duration::from_secs(5);
    inst.offer_asset(build_default_tone_asset());
    let started = std::time::Instant::now();
    inst.install_derived(audio);
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_eq!(audio.wait_sleeps, 0);
    assert_eq!(audio.gave_up, None, "a swap is not a timeout");
}
