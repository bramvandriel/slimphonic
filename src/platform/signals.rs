//! Terminate requests: a logout (SIGHUP/SIGTERM), `kill` or Ctrl-C reaches the app as a
//! callback on an ordinary thread, so it can save and close instead of dying mid-write.

/// Runs `callback` once per SIGTERM, SIGHUP or SIGINT received from now on, on a thread of
/// its own. The signal handler only writes one byte to a pipe (async-signal-safe); no
/// signal mask is set, so a child spawned later inherits nothing and dies on SIGTERM as
/// before (an exec resets handled signals). Installed once; a second call does nothing.
#[cfg(target_os = "linux")]
pub(crate) fn on_terminate(callback: impl Fn() + Send + 'static) {
    use std::sync::atomic::{AtomicI32, Ordering};
    use std::sync::Once;

    static WRITE_END: AtomicI32 = AtomicI32::new(-1);
    static INSTALLED: Once = Once::new();

    extern "C" fn handler(_signal: libc::c_int) {
        let fd = WRITE_END.load(Ordering::Relaxed);
        if fd >= 0 {
            // errno belongs to the interrupted code; a full pipe just drops the byte.
            // SAFETY: `write` is async-signal-safe and `fd` is the pipe's open write end.
            unsafe {
                let saved = *libc::__errno_location();
                libc::write(fd, [1u8].as_ptr().cast(), 1);
                *libc::__errno_location() = saved;
            }
        }
    }

    INSTALLED.call_once(|| {
        let mut fds = [0 as libc::c_int; 2];
        // SAFETY: `fds` has room for the two descriptors `pipe2` fills.
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } != 0 {
            return;
        }
        let (read_end, write_end) = (fds[0], fds[1]);
        WRITE_END.store(write_end, Ordering::Relaxed);
        let spawned = std::thread::Builder::new()
            .name("terminate-signals".to_string())
            .spawn(move || loop {
                let mut byte = 0u8;
                let mut poll = libc::pollfd {
                    fd: read_end,
                    events: libc::POLLIN,
                    revents: 0,
                };
                // SAFETY: `poll` is one initialised entry; the read fills one byte.
                let got = unsafe {
                    if libc::poll(&mut poll, 1, -1) < 0 {
                        continue;
                    }
                    libc::read(read_end, std::ptr::from_mut(&mut byte).cast(), 1)
                };
                if got == 1 {
                    callback();
                }
            });
        if spawned.is_err() {
            return;
        }
        for signal in [libc::SIGTERM, libc::SIGHUP, libc::SIGINT] {
            // SAFETY: a zeroed `sigaction` with only the handler set; an empty mask and no
            // flags, so nothing else about the process's signal state changes.
            unsafe {
                let mut action: libc::sigaction = std::mem::zeroed();
                action.sa_sigaction = handler as extern "C" fn(libc::c_int) as usize;
                action.sa_flags = libc::SA_RESTART;
                libc::sigemptyset(&mut action.sa_mask);
                libc::sigaction(signal, &action, std::ptr::null_mut());
            }
        }
    });
}

/// No signals to hear on this system yet.
// WINDOWS: `SetConsoleCtrlHandler` (CTRL_C/CLOSE/LOGOFF/SHUTDOWN events) and `WM_ENDSESSION`.
#[cfg(not(target_os = "linux"))]
pub(crate) fn on_terminate(_callback: impl Fn() + Send + 'static) {}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::{Duration, Instant};

    static HEARD: AtomicU32 = AtomicU32::new(0);

    fn install() {
        on_terminate(|| {
            HEARD.fetch_add(1, Ordering::SeqCst);
        });
    }

    #[test]
    fn a_terminate_signal_runs_the_callback_once_per_signal() {
        install();
        let before = HEARD.load(Ordering::SeqCst);
        // SAFETY: raising a signal this process now handles.
        unsafe { libc::raise(libc::SIGTERM) };
        let until = Instant::now() + Duration::from_secs(5);
        while HEARD.load(Ordering::SeqCst) == before && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(HEARD.load(Ordering::SeqCst), before + 1);
    }

    #[test]
    fn a_spawned_child_still_dies_on_sigterm() {
        use std::os::unix::process::ExitStatusExt;
        install();
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("sleep");
        // SAFETY: signalling our own child.
        unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
        let status = child.wait().expect("wait");
        assert_eq!(status.signal(), Some(libc::SIGTERM));
    }
}
