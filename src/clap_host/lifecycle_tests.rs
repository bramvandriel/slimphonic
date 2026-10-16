//! The plugin lifecycle the spec demands even when a plugin refuses a
//! step, proven with `fake_plugin`.

use super::fake_plugin::{FakeFactory, FakeState};
use super::*;

fn counts(s: &FakeState) -> [usize; 4] {
    [
        s.inits.load(Ordering::Relaxed),
        s.activates.load(Ordering::Relaxed),
        s.deactivates.load(Ordering::Relaxed),
        s.destroys.load(Ordering::Relaxed),
    ]
}

/// `plugin.h`: after a failed `init` "the host must destroy the plugin
/// instance", and the host data it points into must outlive that call.
#[test]
fn a_plugin_that_fails_init_is_destroyed_while_the_host_lives() {
    let state = Arc::new(FakeState::default());
    state.fail_init.store(true, Ordering::Relaxed);
    let factory = FakeFactory::new(state.clone());
    let err = factory.load("Fake").err().expect("init failed");
    assert!(err.contains("failed to init"), "{err}");
    assert_eq!(
        counts(&state),
        [1, 0, 0, 1],
        "init, then destroy, nothing else"
    );
    assert!(state.host_alive_at_destroy.load(Ordering::Relaxed));
}

/// A refused `activate` is destroyed too, never deactivated: it never
/// became active.
#[test]
fn a_plugin_that_fails_activate_is_destroyed_not_deactivated() {
    let state = Arc::new(FakeState::default());
    state.fail_activate.store(true, Ordering::Relaxed);
    let factory = FakeFactory::new(state.clone());
    let err = factory.load("Fake").err().expect("activate failed");
    assert!(err.contains("failed to activate"), "{err}");
    assert_eq!(counts(&state), [1, 1, 0, 1]);
    assert!(state.host_alive_at_destroy.load(Ordering::Relaxed));
}

fn as_clap(effect: &mut Box<dyn Effect>) -> &mut ClapEffect {
    effect
        .as_any_mut()
        .downcast_mut::<ClapEffect>()
        .expect("a CLAP effect")
}

/// After a refused reactivation the plugin is inactive: the audio half
/// must not call `params.flush` on it (on an inactive plugin that is a
/// `[main-thread]` call), yet it still acknowledges a save's delivery
/// request, so the save doesn't wait out its timeout. Dropping it then
/// destroys it without a second `deactivate`.
#[test]
fn a_refused_reactivation_stops_param_flushes_and_skips_deactivate() {
    let state = Arc::new(FakeState::default());
    let factory = FakeFactory::new(state.clone());
    let core = factory.load("Fake").expect("loads");
    let (mut effect, controls) = unsafe { effect_from_core(core, 64) };

    // Processing: a delivery request flushes.
    controls[0].value.set(0.25);
    let request = |e: &mut Box<dyn Effect>| as_clap(e).core.param_delivery.request_delivery();
    let r = request(&mut effect);
    effect.deliver_pending_params();
    assert_eq!(state.flushes.load(Ordering::Relaxed), 1);
    assert_eq!(as_clap(&mut effect).core.param_delivery.acknowledged(), r);

    state.fail_activate.store(true, Ordering::Relaxed);
    assert!(!effect.reactivate(48_000), "the plugin refused");
    assert_eq!(state.deactivates.load(Ordering::Relaxed), 1);

    controls[0].value.set(0.75);
    let r = request(&mut effect);
    effect.deliver_pending_params();
    as_clap(&mut effect).flush_pending_params_offline();
    assert_eq!(
        state.flushes.load(Ordering::Relaxed),
        1,
        "no flush on an inactive plugin"
    );
    assert_eq!(
        as_clap(&mut effect).core.param_delivery.acknowledged(),
        r,
        "the request is still acknowledged"
    );

    // A second refused attempt doesn't deactivate the inactive plugin.
    assert!(!effect.reactivate(48_000));
    drop(effect);
    assert_eq!(
        counts(&state),
        [1, 3, 1, 1],
        "one deactivate (the first reactivation's), one destroy"
    );
}

/// Loads and drops on several threads at once, as the parallel test suite
/// does with real plugins: no fake's `create_plugin` or `destroy` ever runs
/// while another's does (`plugin_library::lock_module_entry`, the JUCE
/// message-thread lesson). Counted across every fake in the process, so
/// any other test's loads are checked too. Each thread drops what it
/// loaded, as CLAP requires.
#[test]
fn creates_and_destroys_on_several_threads_never_overlap() {
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                for _ in 0..25 {
                    let state = Arc::new(FakeState::default());
                    let factory = FakeFactory::new(state.clone());
                    let core = factory.load("Fake").expect("loads");
                    drop(core);
                    assert_eq!(counts(&state)[3], 1, "destroyed");
                }
            });
        }
    });
    assert_eq!(
        super::fake_plugin::LIFECYCLE_OVERLAPS.load(Ordering::SeqCst),
        0
    );
}
