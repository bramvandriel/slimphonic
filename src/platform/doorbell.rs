//! The doorbell between two processes (or threads) sharing a word of memory: one side rings
//! after posting work, the other sleeps until it is rung. An eventcount over a futex: the
//! word counts rings, and a waiter sleeps only while the word still equals the value it read
//! before it looked for work, so a ring that lands between "no work found" and "asleep"
//! makes the wait return at once. Nothing is lost, no `SeqCst` is needed.
//!
//! The futex is the non-private kind: the word lives in a shared mapping (`shm.rs`) and the
//! kernel must key it by the page, not by the address space. One waiter at a time.
//!
//! Windows has no such wait between processes (`WaitOnAddress` is in-process only), so there the
//! waiter sleeps on an auto-reset event beside the word, the bell's `Sleeper`. The ringer counts
//! first and then sets the event, which stays set until a wait takes it: a ring between the
//! waiter's look at the count and its sleep ends that sleep at once. A signal left over from a
//! ring already seen costs one more look at the count.

use super::channel::Channel;
use std::process::Child;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
#[cfg(windows)]
use std::{
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    time::Instant,
};
#[cfg(windows)]
use windows_sys::Win32::System::Threading::{CreateEventW, SetEvent, WaitForSingleObject};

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

/// What a bell's waiter sleeps on, one for each bell: on Windows an event, which no child process
/// inherits; elsewhere nothing, the count itself being enough.
#[cfg(windows)]
pub(crate) struct Sleeper(pub(super) OwnedHandle);
#[cfg(not(windows))]
pub(crate) struct Sleeper;

#[cfg(windows)]
impl Sleeper {
    pub(crate) fn new() -> std::io::Result<Self> {
        // SAFETY: a new unnamed auto-reset event, not set and not inheritable; checked below.
        let event = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
        if event.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: the event just made, which nothing else owns.
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(event) }))
    }

    /// Gives `child`, at the other end of `channel`, the same sleeper (its `receive`).
    pub(crate) fn send(&self, channel: &Channel, child: &Child) -> std::io::Result<()> {
        channel.send_fd(b'S', self.0.as_raw_handle(), child)
    }

    pub(crate) fn receive(channel: &Channel) -> std::io::Result<Self> {
        let (_, event) = channel.recv_fd()?;
        // SAFETY: the copy `send` made for this process, which nothing else owns.
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(event) }))
    }
}

#[cfg(not(windows))]
impl Sleeper {
    pub(crate) fn new() -> std::io::Result<Self> {
        Ok(Self)
    }

    pub(crate) fn send(&self, _channel: &Channel, _child: &Child) -> std::io::Result<()> {
        Ok(())
    }

    pub(crate) fn receive(_channel: &Channel) -> std::io::Result<Self> {
        Ok(Self)
    }
}

impl Doorbell {
    #[cfg_attr(not(test), allow(dead_code))] // a bell lives in zeroed shared memory
    pub(crate) const fn new() -> Self {
        Self(AtomicU32::new(0))
    }

    /// The ring count (Acquire). Read it before looking for work, then `wait` on it.
    pub(crate) fn value(&self) -> u32 {
        self.0.load(Ordering::Acquire)
    }
}

#[cfg(target_os = "linux")]
impl Doorbell {
    /// Counts a ring (Release: the work posted before it is visible to whoever sees the new
    /// count) and wakes the sleeper, if any.
    // LINUX-CHECK: run `bench_sandbox` before and after this change: every row within noise.
    pub(crate) fn ring(&self, _sleeper: &Sleeper) {
        self.0.fetch_add(1, Ordering::Release);
        self.futex(libc::FUTEX_WAKE, 1, std::ptr::null());
    }

    /// Sleeps while the count still equals `seen`, for at most `timeout`.
    pub(crate) fn wait(&self, seen: u32, timeout: Duration, _sleeper: &Sleeper) -> Wait {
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

#[cfg(windows)]
impl Doorbell {
    pub(crate) fn ring(&self, sleeper: &Sleeper) {
        self.0.fetch_add(1, Ordering::Release);
        // SAFETY: a live event of ours.
        unsafe { SetEvent(sleeper.0.as_raw_handle()) };
    }

    pub(crate) fn wait(&self, seen: u32, timeout: Duration, sleeper: &Sleeper) -> Wait {
        let until = Instant::now() + timeout;
        while self.value() == seen {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Wait::TimedOut;
            }
            // Rounded up, so the last sleep is not a spin of zero-length ones.
            let ms = left
                .as_nanos()
                .div_ceil(1_000_000)
                .min(u32::MAX as u128 - 1);
            // SAFETY: a live event of ours.
            unsafe { WaitForSingleObject(sleeper.0.as_raw_handle(), ms as u32) };
        }
        Wait::Woken
    }
}

/// A bell that polls: correct, but it spends a core's wake-ups.
#[cfg(not(any(target_os = "linux", windows)))]
impl Doorbell {
    pub(crate) fn ring(&self, _sleeper: &Sleeper) {
        self.0.fetch_add(1, Ordering::Release);
    }

    pub(crate) fn wait(&self, seen: u32, timeout: Duration, _sleeper: &Sleeper) -> Wait {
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
