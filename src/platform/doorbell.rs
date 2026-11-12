//! The doorbell between two processes (or threads) sharing a word of memory: one side rings
//! after posting work, the other sleeps until it is rung. An eventcount over a futex: the
//! word counts rings, and a waiter sleeps only while the word still equals the value it read
//! before it looked for work, so a ring that lands between "no work found" and "asleep"
//! makes the wait return at once. Nothing is lost, no `SeqCst` is needed.
//!
//! The futex is the non-private kind: the word lives in a shared mapping (`shm.rs`) and the
//! kernel must key it by the page, not by the address space. One waiter at a time.

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

/// How a `Doorbell::wait` ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Wait {
    /// Rung since `seen` was read (or interrupted: the caller looks for work either way).
    Woken,
    /// Nobody rang within the timeout.
    TimedOut,
}

/// A ring counter. Zero bytes are a valid one, so a fresh shared mapping holds working bells.
#[repr(transparent)]
pub(crate) struct Doorbell(AtomicU32);

#[cfg(target_os = "linux")]
impl Doorbell {
    #[cfg_attr(not(test), allow(dead_code))] // a bell lives in zeroed shared memory
    pub(crate) const fn new() -> Self {
        Self(AtomicU32::new(0))
    }

    /// Counts a ring (Release: the work posted before it is visible to whoever sees the new
    /// count) and wakes the sleeper, if any.
    #[cfg_attr(not(test), allow(dead_code))] // the parent's proxy rings it (sandbox unit U2a)
    pub(crate) fn ring(&self) {
        self.0.fetch_add(1, Ordering::Release);
        self.futex(libc::FUTEX_WAKE, 1, std::ptr::null());
    }

    /// The ring count (Acquire). Read it before looking for work, then `wait` on it.
    pub(crate) fn value(&self) -> u32 {
        self.0.load(Ordering::Acquire)
    }

    /// Sleeps while the count still equals `seen`, for at most `timeout`.
    pub(crate) fn wait(&self, seen: u32, timeout: Duration) -> Wait {
        let limit = libc::timespec {
            tv_sec: timeout.as_secs().min(i64::MAX as u64) as libc::time_t,
            tv_nsec: timeout.subsec_nanos() as libc::c_long,
        };
        let woken = self.futex(libc::FUTEX_WAIT, seen, &limit);
        // EAGAIN (rung before the sleep) and EINTR also mean "go and look".
        if woken < 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ETIMEDOUT) {
            Wait::TimedOut
        } else {
            Wait::Woken
        }
    }

    /// `futex(2)` without `FUTEX_PRIVATE_FLAG`; `timeout` is relative.
    fn futex(&self, op: libc::c_int, val: u32, timeout: *const libc::timespec) -> libc::c_long {
        // SAFETY: the address is this live word; the timeout is null or a live timespec.
        unsafe {
            libc::syscall(
                libc::SYS_futex,
                self.0.as_ptr(),
                op,
                val,
                timeout,
                std::ptr::null::<u32>(),
                0u32,
            )
        }
    }
}

/// A bell that polls: correct, but it spends a core's wake-ups.
// WINDOWS: an inherited auto-reset Event behind this same API (`WaitOnAddress` is in-process
// only); the word stays for `value`.
#[cfg(not(target_os = "linux"))]
impl Doorbell {
    #[cfg_attr(not(test), allow(dead_code))] // a bell lives in zeroed shared memory
    pub(crate) const fn new() -> Self {
        Self(AtomicU32::new(0))
    }

    pub(crate) fn ring(&self) {
        self.0.fetch_add(1, Ordering::Release);
    }

    pub(crate) fn value(&self) -> u32 {
        self.0.load(Ordering::Acquire)
    }

    pub(crate) fn wait(&self, seen: u32, timeout: Duration) -> Wait {
        let until = std::time::Instant::now() + timeout;
        while self.value() == seen {
            if std::time::Instant::now() >= until {
                return Wait::TimedOut;
            }
            std::thread::sleep(Duration::from_micros(200));
        }
        Wait::Woken
    }
}
