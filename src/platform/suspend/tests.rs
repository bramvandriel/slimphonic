//! The suspend inhibitor with a recording fake lock; one ignored live test on the real bus.

use super::*;
use std::sync::{Arc, Mutex};

/// A lock that records every call; `fails` makes every take fail.
#[derive(Clone, Default)]
pub(crate) struct FakeLock {
    pub(crate) calls: Arc<Mutex<Vec<String>>>,
    pub(crate) fails: bool,
    pub(crate) name: &'static str,
}

impl FakeLock {
    pub(crate) fn failing(name: &'static str) -> Self {
        Self {
            fails: true,
            name,
            ..Self::default()
        }
    }

    pub(crate) fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl SuspendLock for FakeLock {
    fn name(&self) -> &'static str {
        self.name
    }

    fn take(&mut self, reason: &str) -> Result<(), String> {
        self.calls.lock().unwrap().push(format!("take {reason}"));
        if self.fails {
            Err("refused".to_string())
        } else {
            Ok(())
        }
    }

    fn release(&mut self) {
        self.calls.lock().unwrap().push("release".to_string());
    }
}

#[test]
fn nothing_is_asked_until_something_wants_it() {
    let fake = FakeLock::default();
    let mut inhibitor = SuspendInhibitor::new(Box::new(fake.clone()));
    inhibitor.set(false, "Playing");
    assert_eq!(inhibitor.settle(), 0);
    assert!(fake.calls().is_empty());
}

#[test]
fn wanting_takes_the_lock_once_and_letting_go_releases_it_once() {
    let fake = FakeLock::default();
    let mut inhibitor = SuspendInhibitor::new(Box::new(fake.clone()));
    for _ in 0..100 {
        inhibitor.set(true, "Playing");
    }
    inhibitor.settle();
    assert_eq!(fake.calls(), ["take Playing"]);
    for _ in 0..100 {
        inhibitor.set(false, "");
    }
    inhibitor.settle();
    assert_eq!(fake.calls(), ["take Playing", "release"]);
}

#[test]
fn dropping_the_owner_releases_a_held_lock() {
    let fake = FakeLock::default();
    let mut inhibitor = SuspendInhibitor::new(Box::new(fake.clone()));
    inhibitor.set(true, "Recording");
    inhibitor.settle();
    drop(inhibitor);
    assert_eq!(fake.calls(), ["take Recording", "release"]);
}

#[test]
fn a_failing_lock_is_logged_once_and_never_released() {
    let fake = FakeLock::failing("fake");
    let mut inhibitor = SuspendInhibitor::new(Box::new(fake.clone()));
    for _ in 0..3 {
        inhibitor.set(true, "Playing");
        inhibitor.set(false, "");
    }
    assert_eq!(inhibitor.settle(), 1, "one log line for three failures");
    assert_eq!(fake.calls(), ["take Playing"; 3]);
}

#[test]
fn slimphonic_inhibit_zero_asks_nothing() {
    for (value, asks) in [
        (Some("0"), false),
        (Some("off"), false),
        (Some("1"), true),
        (Some("yes"), true),
        (Some(""), true),
        (None, true),
    ] {
        let fake = FakeLock::default();
        let on = crate::env_switch::parse(value.map(std::ffi::OsStr::new)).unwrap();
        let mut inhibitor = SuspendInhibitor::when_on(on, Box::new(fake.clone()));
        inhibitor.set(true, "Playing");
        inhibitor.settle();
        assert_eq!(!fake.calls().is_empty(), asks, "{value:?}");
    }
}

#[test]
fn a_test_build_never_talks_to_the_bus() {
    let mut inhibitor = SuspendInhibitor::for_this_run();
    inhibitor.set(true, "Playing");
    assert!(inhibitor.worker.is_none(), "no worker, so no bus call");
}

#[test]
fn when_the_session_manager_refuses_logind_is_tried() {
    let session = FakeLock::failing("session manager");
    let logind = FakeLock {
        name: "logind",
        ..FakeLock::default()
    };
    let mut both = FirstThatWorks::new(vec![Box::new(session.clone()), Box::new(logind.clone())]);
    assert_eq!(both.take("Exporting"), Ok(()));
    assert_eq!(both.name(), "logind");
    both.release();
    assert_eq!(session.calls(), ["take Exporting"]);
    assert_eq!(logind.calls(), ["take Exporting", "release"]);
}

#[test]
fn when_the_session_manager_takes_it_logind_is_never_asked() {
    let session = FakeLock::default();
    let logind = FakeLock::default();
    let mut both = FirstThatWorks::new(vec![Box::new(session.clone()), Box::new(logind.clone())]);
    assert_eq!(both.take("Playing"), Ok(()));
    both.release();
    assert_eq!(session.calls(), ["take Playing", "release"]);
    assert!(logind.calls().is_empty());
}

#[test]
fn when_every_lock_refuses_the_error_names_each() {
    let mut both = FirstThatWorks::new(vec![
        Box::new(FakeLock::failing("a")),
        Box::new(FakeLock::failing("b")),
    ]);
    assert_eq!(
        both.take("Playing"),
        Err("a: refused; b: refused".to_string())
    );
}

#[cfg(target_os = "linux")]
#[test]
fn the_session_manager_is_asked_before_logind() {
    let names: Vec<_> = system_locks().iter().map(|l| l.name()).collect();
    assert_eq!(
        names,
        ["org.gnome.SessionManager", "org.freedesktop.login1"]
    );
}

/// The real call, on this test's own thread; each call answers with the state before it.
#[cfg(windows)]
#[test]
fn the_windows_lock_holds_the_system_awake_until_release() {
    use windows_sys::Win32::System::Power::*;
    let set = |flags| unsafe { SetThreadExecutionState(flags) };
    let mut lock = system_lock();
    lock.take("Playing").unwrap();
    let held = ES_CONTINUOUS | ES_SYSTEM_REQUIRED;
    assert_eq!(set(held), held);
    lock.release();
    assert_eq!(set(ES_CONTINUOUS), ES_CONTINUOUS);
}

/// Takes and releases the real lock on this session (under a second). Run by hand:
/// `cargo test live_the_system_lock_is_held_and_released -- --ignored --nocapture`.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "talks to the session bus and holds a real suspend inhibitor"]
fn live_the_system_lock_is_held_and_released() {
    let before = linux::session_inhibited();
    let mut lock = system_lock();
    lock.take("Slimphonic live test").expect("a lock is taken");
    let during = linux::session_inhibited();
    let held_by = lock.name();
    lock.release();
    let after = linux::session_inhibited();
    println!("held by {held_by}");
    println!("before: (inhibited, inhibitors) = {before:?}");
    println!("during: {during:?}");
    println!("after:  {after:?}");
    if held_by == "org.gnome.SessionManager" {
        let (inhibited, listed) = during.expect("the session manager answers");
        assert!(inhibited, "IsInhibited(4) while held");
        let (_, listed_after) = after.expect("the session manager answers");
        assert_eq!(
            listed_after + 1,
            listed,
            "our inhibitor is gone after release"
        );
    }
}
