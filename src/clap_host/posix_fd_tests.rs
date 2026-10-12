//! `clap.posix-fd-support`, host side, proven with `fake_plugin`: the
//! plugin's fds join its run loop, the fd waker flags the instance when one
//! is ready, and the main-thread half calls `on_fd` with what happened.

use super::fake_plugin::{FakeFactory, FakeState};
use super::*;
use crate::plugin_gui::NativeGui;
use crate::plugin_readouts::ATTENTION_FD;
use std::time::{Duration, Instant};

fn pipe() -> (i32, i32) {
    let mut fds = [0; 2];
    assert_eq!(
        unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) },
        0
    );
    (fds[0], fds[1])
}

fn close(fds: &[i32]) {
    for &fd in fds {
        unsafe { libc::close(fd) };
    }
}

fn write_byte(fd: i32) {
    assert_eq!(unsafe { libc::write(fd, b"x".as_ptr().cast(), 1) }, 1);
}

/// A fake that answers `clap.posix-fd-support`, loaded as an effect: its
/// main-thread half and its readouts.
fn load(state: &Arc<FakeState>) -> (Box<dyn Effect>, Arc<crate::plugin_readouts::PluginReadouts>) {
    state
        .answers
        .lock_ignore_poison()
        .push(c"clap.posix-fd-support");
    let core = FakeFactory::new(state.clone()).load("Fake").expect("loads");
    let readouts = core.host_data.readouts.clone();
    let (effect, _) = unsafe { effect_from_core(core, 64) };
    (effect, readouts)
}

fn main_half(effect: &mut Box<dyn Effect>) -> &mut ClapMainThread {
    effect
        .as_any_mut()
        .downcast_mut::<ClapEffect>()
        .expect("a CLAP effect")
        .main_thread_mut()
        .expect("main-thread half")
}

/// Waits up to a second for the fd waker to flag the instance.
fn flagged(readouts: &crate::plugin_readouts::PluginReadouts) -> bool {
    let deadline = Instant::now() + Duration::from_secs(1);
    while Instant::now() < deadline {
        if readouts.attention_pending() & ATTENTION_FD != 0 {
            return true;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    false
}

fn calls(state: &FakeState) -> Vec<(i32, u32)> {
    std::mem::take(&mut *state.on_fd_calls.lock_ignore_poison())
}

/// An fd registered during `init`: nothing happens while it is quiet;
/// once readable, the waker flags the instance, and the per-frame service
/// calls `on_fd` with READ (on the main thread), which drains it. A
/// second service with nothing ready calls nothing. A closed editor never
/// mattered: no GUI was ever created.
#[test]
fn a_readable_fd_wakes_the_instance_and_calls_on_fd() {
    let (read, write) = pipe();
    let state = Arc::new(FakeState::default());
    *state.fd_in_init.lock_ignore_poison() = Some((read, CLAP_POSIX_FD_READ));
    let (mut effect, readouts) = load(&state);
    let main = main_half(&mut effect);
    assert_eq!(main.service_fds(), 0, "quiet");
    assert_eq!(readouts.attention_pending(), 0);

    write_byte(write);
    assert!(flagged(&readouts), "the waker flags the instance");
    let bits = readouts.take_attention();
    main.service_attention(bits);
    assert_eq!(calls(&state), [(read, CLAP_POSIX_FD_READ)]);
    assert_eq!(main.service_fds(), 0, "drained by on_fd");

    // Rearmed by the service: the next byte wakes it again.
    write_byte(write);
    assert!(flagged(&readouts));
    main.service_attention(readouts.take_attention());
    assert_eq!(calls(&state), [(read, CLAP_POSIX_FD_READ)]);
    drop(effect);
    close(&[read, write]);
}

/// `modify_fd` changes what an fd is watched for, `unregister_fd` stops it
/// (a second unregister fails), and closing the GUI leaves fds alone.
#[test]
fn modify_and_unregister_change_what_is_serviced() {
    let (read, write) = pipe();
    let state = Arc::new(FakeState::default());
    let (mut effect, _readouts) = load(&state);
    let host = state.host();
    let fds = state.host_fd_support();
    unsafe {
        assert!((fds.register_fd)(host, write, CLAP_POSIX_FD_READ));
    }
    let main = main_half(&mut effect);
    assert_eq!(
        main.service_fds(),
        0,
        "a pipe's write end is never readable"
    );
    unsafe { assert!((fds.modify_fd)(host, write, CLAP_POSIX_FD_WRITE)) };
    main.gui_destroy();
    assert_eq!(main.service_fds(), 1, "writable, and still registered");
    assert_eq!(calls(&state), [(write, CLAP_POSIX_FD_WRITE)]);
    unsafe {
        assert!((fds.unregister_fd)(host, write));
        assert!(!(fds.unregister_fd)(host, write), "already gone");
        assert!(!(fds.modify_fd)(host, write, CLAP_POSIX_FD_READ));
    }
    assert_eq!(main.service_fds(), 0);
    drop(effect);
    close(&[read, write]);
}

/// `on_fd` unregistering its own fd: the call completes, the fd is gone,
/// and nothing is called again.
#[test]
fn unregistering_inside_on_fd_is_safe() {
    let (read, write) = pipe();
    let state = Arc::new(FakeState::default());
    state.unregister_in_on_fd.store(true, Ordering::Relaxed);
    *state.fd_in_init.lock_ignore_poison() = Some((read, CLAP_POSIX_FD_READ));
    let (mut effect, _readouts) = load(&state);
    let main = main_half(&mut effect);
    write_byte(write);
    assert_eq!(main.service_fds(), 1);
    write_byte(write);
    assert_eq!(main.service_fds(), 0, "unregistered by its own handler");
    assert_eq!(calls(&state).len(), 1);
    drop(effect);
    close(&[read, write]);
}

/// A negative fd, unknown flag bits, a second registration of the same fd
/// and a 65th fd are refused; so is a call from another thread, which
/// queues a warning instead of touching the main-thread state.
#[test]
fn bad_registrations_are_refused() {
    let (read, write) = pipe();
    let state = Arc::new(FakeState::default());
    let (effect, _readouts) = load(&state);
    let host = state.host();
    let fds = state.host_fd_support();
    unsafe {
        assert!(!(fds.register_fd)(host, -1, CLAP_POSIX_FD_READ));
        assert!(!(fds.register_fd)(host, read, 1 << 5));
        assert!((fds.register_fd)(host, read, CLAP_POSIX_FD_READ));
        assert!(!(fds.register_fd)(host, read, CLAP_POSIX_FD_READ), "twice");
        // Distinct descriptors of the same pipe, up to the cap.
        let mut extra = Vec::new();
        for _ in 1..crate::plugin_run_loop::MAX_FDS {
            let dup = libc::dup(read);
            assert!((fds.register_fd)(host, dup, CLAP_POSIX_FD_READ));
            extra.push(dup);
        }
        let one_more = libc::dup(read);
        assert!(
            !(fds.register_fd)(host, one_more, CLAP_POSIX_FD_READ),
            "65th"
        );
        extra.push(one_more);

        struct HostPtr(*const ClapHost);
        unsafe impl Send for HostPtr {}
        let off_main = HostPtr(host);
        let unregistered = std::thread::spawn(move || {
            let host = off_main;
            (fds.unregister_fd)(host.0, read)
        })
        .join()
        .unwrap();
        assert!(!unregistered, "refused off the main thread");
        assert!((fds.unregister_fd)(host, read), "still registered");
        drop(effect);
        close(&extra);
    }
    close(&[read, write]);
}

/// Dropping the plugin takes its fds out of the waker: the readouts it
/// flagged are never flagged again.
#[test]
fn a_destroyed_plugin_is_no_longer_woken() {
    let (read, write) = pipe();
    let state = Arc::new(FakeState::default());
    *state.fd_in_init.lock_ignore_poison() = Some((read, CLAP_POSIX_FD_READ));
    let (effect, readouts) = load(&state);
    drop(effect);
    assert_eq!(state.destroys.load(Ordering::Relaxed), 1);
    write_byte(write);
    std::thread::sleep(Duration::from_millis(30));
    assert_eq!(readouts.attention_pending(), 0);
    close(&[read, write]);
}
