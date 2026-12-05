//! `clap.timer-support` and `clap.posix-fd-support`: the plugin's timers
//! and fds join its run loop (`plugin_run_loop.rs`).

use super::*;
use crate::plugin_run_loop::Refused;

// clap.timer-support (`[main-thread]`): the run loop clamps the period
// (`plugin_run_loop::MIN_TIMER_PERIOD`). Guarded: a panic here must not
// unwind into the plugin.
unsafe extern "C" fn host_register_timer(
    host: *const ClapHost,
    period_ms: u32,
    timer_id_out: *mut u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let Some(state) = main_thread_state(host, "clap_host_timer_support.register_timer") else {
            return false;
        };
        if timer_id_out.is_null() {
            return false;
        }
        let period = std::time::Duration::from_millis(u64::from(period_ms));
        let id = state.next_timer_id;
        if state.run_loop.add_timer(id, period).is_err() {
            return false;
        }
        state.next_timer_id = state.next_timer_id.wrapping_add(1).max(1);
        *timer_id_out = id;
        if crate::embedded_gui::debug_enabled() {
            let name = ClapHostData::try_of(host).map_or("", |d| d.guard.name.as_str());
            stderr_line(format_args!(
                "[gui] {name}: registered timer {id} every {period_ms} ms"
            ));
        }
        true
    })
}
unsafe extern "C" fn host_unregister_timer(host: *const ClapHost, timer_id: u32) -> bool {
    clap_abi::ffi_guard(false, || {
        let Some(state) = main_thread_state(host, "clap_host_timer_support.unregister_timer")
        else {
            return false;
        };
        state.run_loop.remove_timers(timer_id) > 0
    })
}

/// One line to stderr from inside a host callback: unlike `eprintln!`, a
/// closed stderr (EPIPE) is ignored instead of panicking.
pub(super) fn stderr_line(line: std::fmt::Arguments) {
    use std::io::Write;
    let _ = writeln!(std::io::stderr(), "{line}");
}
pub(super) static HOST_TIMER_SUPPORT: ClapHostTimerSupport = ClapHostTimerSupport {
    register_timer: host_register_timer,
    unregister_timer: host_unregister_timer,
};

// clap.posix-fd-support (`[main-thread]`): the fds join the instance's run
// loop (`plugin_run_loop.rs`), which the fd waker watches; the GUI's
// per-frame pass then calls the plugin's `on_fd`
// (`ClapMainThread::service_fds`). Guarded: a panic here must not unwind
// into the plugin.

/// Logs a refused fd registration (main thread: may print).
unsafe fn log_fd_refusal(host: *const ClapHost, call: &str, fd: i32, why: Refused) {
    let Some(data) = ClapHostData::try_of(host) else {
        return;
    };
    stderr_line(format_args!(
        "[clap] {}: posix-fd-support {call}(fd {fd}) refused: {why:?}",
        data.guard.name.as_str()
    ));
}

unsafe extern "C" fn host_register_fd(host: *const ClapHost, fd: i32, flags: u32) -> bool {
    clap_abi::ffi_guard(false, || {
        let Some(state) = main_thread_state(host, "clap_host_posix_fd_support.register_fd") else {
            return false;
        };
        match state.run_loop.add_fd((), fd, flags) {
            Ok(()) => {
                if crate::embedded_gui::debug_enabled() {
                    let name = ClapHostData::try_of(host).map_or("", |d| d.guard.name.as_str());
                    stderr_line(format_args!(
                        "[gui] {name}: registered fd {fd} (flags {flags:#x})"
                    ));
                }
                true
            }
            Err(why) => {
                log_fd_refusal(host, "register_fd", fd, why);
                false
            }
        }
    })
}
unsafe extern "C" fn host_modify_fd(host: *const ClapHost, fd: i32, flags: u32) -> bool {
    clap_abi::ffi_guard(false, || {
        let Some(state) = main_thread_state(host, "clap_host_posix_fd_support.modify_fd") else {
            return false;
        };
        match state.run_loop.modify_fd((), fd, flags) {
            Ok(()) => true,
            Err(why) => {
                log_fd_refusal(host, "modify_fd", fd, why);
                false
            }
        }
    })
}
unsafe extern "C" fn host_unregister_fd(host: *const ClapHost, fd: i32) -> bool {
    clap_abi::ffi_guard(false, || {
        let Some(state) = main_thread_state(host, "clap_host_posix_fd_support.unregister_fd")
        else {
            return false;
        };
        state.run_loop.remove_fd((), fd)
    })
}

pub(super) static HOST_POSIX_FD_SUPPORT: ClapHostPosixFdSupport = ClapHostPosixFdSupport {
    register_fd: host_register_fd,
    modify_fd: host_modify_fd,
    unregister_fd: host_unregister_fd,
};
