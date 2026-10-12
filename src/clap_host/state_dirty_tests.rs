//! `clap.state`'s host side (`clap_host_state.mark_dirty`), proven with
//! `fake_plugin`: what the plugin reports counts in its dirty epoch, but
//! not while the host itself loads its state, and not off the main thread.

use super::fake_plugin::{fake_effect, FakeState};
use super::*;

fn stateful_fake() -> Arc<FakeState> {
    let state = Arc::new(FakeState::default());
    state.answers.lock_ignore_poison().push(c"clap.state");
    state
}

fn as_clap(effect: &mut Box<dyn Effect>) -> &mut ClapEffect {
    effect
        .as_any_mut()
        .downcast_mut::<ClapEffect>()
        .expect("a CLAP effect")
}

fn main_thread(effect: &mut Box<dyn Effect>) -> &mut ClapMainThread {
    as_clap(effect)
        .main_thread_mut()
        .expect("the main-thread half")
}

/// The host offers `clap.state`, and each `mark_dirty` from the main
/// thread is one more change in the instance's epoch.
#[test]
fn mark_dirty_bumps_the_dirty_epoch() {
    let state = stateful_fake();
    let (mut effect, _) = fake_effect(state.clone(), "Fake");
    let readouts = as_clap(&mut effect).readouts();
    assert_eq!(readouts.state_dirty_epoch(), 0);
    state.mark_dirty();
    state.mark_dirty();
    assert_eq!(readouts.state_dirty_epoch(), 2);
}

/// A plugin reporting its own state load as a change (JUCE does) is
/// ignored while the host loads it, through `load_state` (project open,
/// undo restore, presets) and `load_sample` alike; a user's preset load
/// is counted by the host instead (`note_user_state_load`).
#[test]
fn mark_dirty_during_a_host_state_load_is_ignored() {
    let state = stateful_fake();
    state.mark_dirty_in_load.store(true, Ordering::Relaxed);
    let (mut effect, _) = fake_effect(state.clone(), "Fake");
    let readouts = as_clap(&mut effect).readouts();
    let main = main_thread(&mut effect);
    let bytes = main.save_state().expect("the fake saves");
    assert!(main.load_state(&bytes));
    let buffer = audio::AudioBuffer {
        samples: vec![0.0; 4],
        frames: 2,
    };
    main.load_sample(&buffer);
    assert_eq!(state.state_loads.load(Ordering::Relaxed), 2);
    assert_eq!(
        readouts.state_dirty_epoch(),
        0,
        "both loads were the host's"
    );
    main.note_user_state_load();
    assert_eq!(readouts.state_dirty_epoch(), 1);
    state.mark_dirty();
    assert_eq!(
        readouts.state_dirty_epoch(),
        2,
        "suppression ends with the load"
    );
}

/// `mark_dirty` is `[main-thread]`: from another thread it changes nothing
/// and queues one warning (assembled without allocating).
#[test]
fn mark_dirty_off_the_main_thread_is_refused_with_a_warning() {
    let queue: &'static crate::plugin_log::LogQueue =
        Box::leak(Box::new(crate::plugin_log::LogQueue::new()));
    let state = stateful_fake();
    let mut core = super::fake_plugin::FakeFactory::new(state.clone())
        .load("Fake")
        .expect("the fake loads");
    core.host_data.log_queue = queue;
    let readouts = core.host_data.readouts.clone();
    let worker = state.clone();
    std::thread::spawn(move || worker.mark_dirty())
        .join()
        .expect("no panic");
    assert_eq!(readouts.state_dirty_epoch(), 0);
    let message = queue.pop().expect("a warning");
    assert_eq!(message.severity, CLAP_LOG_WARNING);
    assert_eq!(
        message.text,
        "clap_host_state.mark_dirty is [main-thread] but was called from another thread"
    );
    drop(core);
}
