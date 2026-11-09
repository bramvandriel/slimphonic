//! The run loop a hosted plugin hooks its main-thread work into, one for
//! both formats: CLAP's `clap.timer-support` and `clap.posix-fd-support`,
//! VST3's `Linux::IRunLoop` (timers and event handlers). Each instance owns
//! one, keyed by whatever the format names a registration by (`T` for a
//! timer, `F` for an fd: a CLAP timer id and nothing, a VST3 handler
//! pointer twice).
//!
//! Servicing runs on the GUI thread and calls back into the plugin, whose
//! handler may register or unregister anything, this registration
//! included. So `service_timers`/`service_fds` collect what is due first,
//! hold no reference into the loop across a call, and check before each
//! call that the registration still exists: a handler a VST3 plugin
//! unregistered (and released) earlier in the same pass is never called.
//!
//! Every fd is also watched by the process-wide `fd_waker`, which sets the
//! instance's attention bit and wakes the GUI when it is ready, so a
//! plugin's fds cost no frames until they have something; serviced, each
//! fired watch is rearmed. Registrations are capped (`MAX_FDS`,
//! `MAX_TIMERS`), so a plugin registering in a loop can't grow them
//! without bound.

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::fd_waker::{FdWatch, Interest, Rearm};
use crate::platform::fd::{poll_ready, RawFd, Ready};
pub(crate) use crate::platform::fd::{FD_ERROR, FD_READ, FD_WRITE};

/// Fds one instance may register; more are refused.
pub(crate) const MAX_FDS: usize = 64;
/// Timers one instance may register; more are refused.
pub(crate) const MAX_TIMERS: usize = 256;
/// Due timers fired per service; any beyond fire on the next one.
const DUE_PER_SERVICE: usize = 16;
/// The shortest timer period, for both formats: timers fire from the GUI's
/// frame, so a shorter one would only ask for a frame more often than the
/// display shows one (CLAP's spec asks that 30 Hz be allowed; this is 60).
pub(crate) const MIN_TIMER_PERIOD: Duration = Duration::from_millis(16);

/// Handler calls one ready fd gets in a single service while it stays ready
/// after each: a plugin whose handler takes one queued item per call
/// (a message queue behind a socket) drains a burst in one frame.
const DRAIN_MAX_CALLS: usize = 256;
/// Wall time after which no fd is called again within a service, so a
/// handler that never drains cannot hold a GUI frame.
#[cfg(not(test))]
const DRAIN_MAX_TIME: Duration = Duration::from_millis(2);
/// Tests count calls against `DRAIN_MAX_CALLS`; a loaded machine must not
/// cut that short.
#[cfg(test)]
const DRAIN_MAX_TIME: Duration = Duration::from_secs(10);

const FD_ALL: u32 = FD_READ | FD_WRITE | FD_ERROR;

/// Why a registration was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refused {
    NegativeFd,
    UnknownFlags,
    AlreadyRegistered,
    Full,
    NotRegistered,
}

struct Timer<T> {
    key: T,
    period: Duration,
    next_due: Instant,
}

struct Fd<F> {
    key: F,
    fd: RawFd,
    interest: u32,
    /// `None` without a waker (the fd is then serviced only on frames
    /// that come anyway).
    watch: Option<FdWatch>,
}

pub(crate) struct RunLoop<T, F> {
    timers: Vec<Timer<T>>,
    fds: Vec<Fd<F>>,
    /// Run by the fd waker when one of this loop's fds is ready; `None`
    /// watches nothing.
    notify: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Names the plugin in the log line for a given-up fd.
    label: String,
}

impl<F> Fd<F> {
    /// The number to poll, and whether the plugin's number was closed and
    /// reused (then none: `poll` skips the negative fd). Our `dup` when
    /// watched, since the plugin's number may now name something else.
    fn poll_target(&self) -> (RawFd, bool) {
        match &self.watch {
            Some(watch) if !watch.still_names(self.fd) => (-1, true),
            Some(watch) => (watch.dup_fd(), false),
            None => (self.fd, false),
        }
    }
}

impl<T: Copy + PartialEq, F: Copy + PartialEq> RunLoop<T, F> {
    pub(crate) fn new() -> Self {
        Self {
            timers: Vec::new(),
            fds: Vec::new(),
            notify: None,
            label: String::new(),
        }
    }

    /// What the fd waker runs when one of this loop's fds is ready, and
    /// the plugin's name for log lines. Fds registered from now on are
    /// watched.
    pub(crate) fn set_waker(&mut self, notify: Arc<dyn Fn() + Send + Sync>, label: &str) {
        self.notify = Some(notify);
        self.label = label.to_owned();
    }

    // ---- timers --------------------------------------------------------

    /// Registers a timer due every `period` (at least `MIN_TIMER_PERIOD`),
    /// first one period from now.
    pub(crate) fn add_timer(&mut self, key: T, period: Duration) -> Result<(), Refused> {
        let period = period.max(MIN_TIMER_PERIOD);
        if self.timers.len() >= MAX_TIMERS {
            return Err(Refused::Full);
        }
        self.timers.push(Timer {
            key,
            period,
            next_due: Instant::now() + period,
        });
        Ok(())
    }

    /// Removes every timer registered under `key`; how many there were.
    pub(crate) fn remove_timers(&mut self, key: T) -> usize {
        let before = self.timers.len();
        self.timers.retain(|t| t.key != key);
        before - self.timers.len()
    }

    /// Removes every timer, returning their keys (VST3 releases each).
    pub(crate) fn take_timers(&mut self) -> Vec<T> {
        self.timers.drain(..).map(|t| t.key).collect()
    }

    #[cfg(test)]
    pub(crate) fn has_timers(&self) -> bool {
        !self.timers.is_empty()
    }

    /// Makes every timer due now, for a test that can't sleep.
    #[cfg(test)]
    pub(crate) fn force_timers_due(&mut self) {
        let now = Instant::now();
        for t in &mut self.timers {
            t.next_due = now;
        }
    }

    /// How long from `now` until the earliest timer is due (zero if one is
    /// overdue); `None` without timers. Fds never ask for a frame: the
    /// waker brings one when they are ready.
    pub(crate) fn next_timer_in(&self, now: Instant) -> Option<Duration> {
        self.timers
            .iter()
            .map(|t| t.next_due.saturating_duration_since(now))
            .min()
    }

    /// Marks up to `DUE_PER_SERVICE` timers due at `now` as fired (each one
    /// next due a period from `now`) and returns their keys.
    fn collect_due(&mut self, now: Instant) -> ([Option<T>; DUE_PER_SERVICE], usize) {
        let mut due = [None; DUE_PER_SERVICE];
        let mut count = 0;
        for t in &mut self.timers {
            if count == DUE_PER_SERVICE {
                break;
            }
            if now >= t.next_due {
                due[count] = Some(t.key);
                count += 1;
                t.next_due = now + t.period;
            }
        }
        (due, count)
    }

    /// Fires every timer due at `now` through `fire`, then returns how
    /// long until the next one is due.
    ///
    /// # Safety
    /// `this` is valid for the whole call and nothing else holds a
    /// reference into it; `fire` may reach it again (a handler
    /// registering or unregistering), each time through its own short
    /// borrow.
    pub(crate) unsafe fn service_timers(
        this: *mut Self,
        now: Instant,
        mut fire: impl FnMut(T),
    ) -> Option<Duration> {
        let (due, count) = (*this).collect_due(now);
        for key in due[..count].iter().flatten() {
            // An earlier handler may have unregistered this one.
            if (*this).timers.iter().any(|t| t.key == *key) {
                fire(*key);
            }
        }
        (*this).next_timer_in(Instant::now())
    }

    // ---- fds -----------------------------------------------------------

    /// Registers `fd` under `key` for `flags` (`FD_*`). Refused: a negative
    /// fd, unknown flag bits, the same key and fd again, or `MAX_FDS`
    /// already registered.
    pub(crate) fn add_fd(&mut self, key: F, fd: RawFd, flags: u32) -> Result<(), Refused> {
        if fd < 0 {
            return Err(Refused::NegativeFd);
        }
        if flags & !FD_ALL != 0 {
            return Err(Refused::UnknownFlags);
        }
        if self.fds.iter().any(|e| e.key == key && e.fd == fd) {
            return Err(Refused::AlreadyRegistered);
        }
        if self.fds.len() >= MAX_FDS {
            return Err(Refused::Full);
        }
        let watch = self.watch(fd, flags);
        self.fds.push(Fd {
            key,
            fd,
            interest: flags,
            watch,
        });
        Ok(())
    }

    /// Changes what `fd` (registered under `key`) is watched for.
    pub(crate) fn modify_fd(&mut self, key: F, fd: RawFd, flags: u32) -> Result<(), Refused> {
        if flags & !FD_ALL != 0 {
            return Err(Refused::UnknownFlags);
        }
        let Some(index) = self.fds.iter().position(|e| e.key == key && e.fd == fd) else {
            return Err(Refused::NotRegistered);
        };
        // A fresh watch: new interest, and the undrained count starts over.
        let watch = self.watch(fd, flags);
        let entry = &mut self.fds[index];
        entry.interest = flags;
        entry.watch = watch;
        Ok(())
    }

    /// Removes `fd` registered under `key`; whether it was.
    pub(crate) fn remove_fd(&mut self, key: F, fd: RawFd) -> bool {
        let before = self.fds.len();
        self.fds.retain(|e| !(e.key == key && e.fd == fd));
        self.fds.len() != before
    }

    /// Removes every fd registered under `key`; how many there were (VST3
    /// releases its handler once per registration).
    pub(crate) fn remove_fds_of(&mut self, key: F) -> usize {
        let before = self.fds.len();
        self.fds.retain(|e| e.key != key);
        before - self.fds.len()
    }

    /// Removes every fd, returning their keys.
    pub(crate) fn take_fds(&mut self) -> Vec<F> {
        self.fds.drain(..).map(|e| e.key).collect()
    }

    #[cfg(test)]
    pub(crate) fn has_fds(&self) -> bool {
        !self.fds.is_empty()
    }

    fn watch(&self, fd: RawFd, flags: u32) -> Option<FdWatch> {
        let notify = self.notify.clone()?;
        let interest = Interest {
            read: flags & FD_READ != 0,
            write: flags & FD_WRITE != 0,
        };
        crate::fd_waker::watch(fd, interest, notify)
    }

    /// Polls every registered fd once (no wait) and calls `fire(key, fd,
    /// flags)` for each that is ready, `flags` being what happened (`FD_*`;
    /// an error or hang-up is always reported as `FD_ERROR`). An fd with
    /// more to read after its call is called again, up to `DRAIN_MAX_CALLS` and
    /// `DRAIN_MAX_TIME` for the service. An fd that
    /// was closed behind the loop's back (or closed, and its number reused:
    /// a watched fd is polled through the waker's `dup`, and its number
    /// checked against it) is reported once as an error and
    /// dropped, then handed to `dropped(key)` (VST3 releases the handler
    /// the registration held). Afterwards every watch the waker fired is
    /// rearmed. Returns how many handlers were called.
    ///
    /// # Safety
    /// As `service_timers`.
    pub(crate) unsafe fn service_fds(
        this: *mut Self,
        mut fire: impl FnMut(F, RawFd, u32),
        mut dropped: impl FnMut(F),
    ) -> usize {
        if (*this).fds.is_empty() {
            return 0;
        }
        let mut keys: [Option<(F, RawFd)>; MAX_FDS] = [None; MAX_FDS];
        let mut asked = [(-1, 0); MAX_FDS];
        // Numbers the plugin closed (and maybe reused) behind our back.
        let mut stale = [false; MAX_FDS];
        let mut count = 0;
        for entry in (*this).fds.iter().take(MAX_FDS) {
            keys[count] = Some((entry.key, entry.fd));
            let (fd, is_stale) = entry.poll_target();
            stale[count] = is_stale;
            asked[count] = (fd, entry.interest);
            count += 1;
        }
        let started = Instant::now();
        let mut called = 0;
        let mut polled = [Ready::default(); MAX_FDS];
        let ready = poll_ready(&asked[..count], &mut polled[..count]);
        for (pfd, _) in polled.iter_mut().zip(stale).filter(|(_, stale)| *stale) {
            *pfd = Ready {
                flags: FD_ERROR,
                closed: true,
            };
        }
        if ready || stale.contains(&true) {
            for (key, pfd) in keys[..count].iter().zip(&polled[..count]) {
                let Some((key, fd)) = *key else { continue };
                if pfd.flags == 0 && !pfd.closed {
                    continue;
                }
                // An earlier handler may have unregistered it.
                let Some(interest) = (*this)
                    .fds
                    .iter()
                    .find(|e| e.key == key && e.fd == fd)
                    .map(|e| e.interest)
                else {
                    continue;
                };
                let closed = pfd.closed;
                let flags = pfd.flags & (interest | FD_ERROR);
                if closed {
                    eprintln!(
                        "[plugin] {}: fd {} was closed while registered; dropped",
                        (*this).label,
                        fd
                    );
                    (*this).remove_fd(key, fd);
                }
                if flags != 0 {
                    fire(key, fd, flags);
                    called += 1;
                    if !closed {
                        let mut calls = 1;
                        while calls < DRAIN_MAX_CALLS && started.elapsed() < DRAIN_MAX_TIME {
                            let Some(again) = (*this).ready_again(key, fd) else {
                                break;
                            };
                            fire(key, fd, again);
                            called += 1;
                            calls += 1;
                        }
                    }
                }
                // After its last call: the handler stays alive for it.
                if closed {
                    dropped(key);
                }
            }
        }
        (*this).rearm_watches();
        called
    }

    /// What `fd` under `key` is ready for right now, if it is still
    /// registered and has more to read. Only reading is drained: a
    /// writable fd is always ready, and an error alone (a hang-up) is told
    /// once per service.
    fn ready_again(&self, key: F, fd: RawFd) -> Option<u32> {
        let entry = self.fds.iter().find(|e| e.key == key && e.fd == fd)?;
        let (target, _) = entry.poll_target();
        let mut polled = [Ready::default()];
        poll_ready(&[(target, entry.interest)], &mut polled);
        let ready = polled[0].flags;
        (ready & entry.interest & FD_READ != 0 && !polled[0].closed)
            .then_some(ready & (entry.interest | FD_ERROR))
    }

    /// Rearms every watch the waker fired since the last service; logs an
    /// fd whose wakes it backs off.
    fn rearm_watches(&mut self) {
        for entry in &mut self.fds {
            let Some(watch) = entry.watch.as_mut() else {
                continue;
            };
            if watch.rearm() == Rearm::BackedOff {
                eprintln!(
                    "[plugin] {}: fd {} stays ready after {} handler calls in each of {} services \
                     in a row; woken for it at most every {} ms until it drains",
                    self.label,
                    entry.fd,
                    DRAIN_MAX_CALLS,
                    crate::fd_waker::UNDRAINED_LIMIT,
                    crate::fd_waker::BACKOFF_INTERVAL.as_millis()
                );
            }
        }
    }
}

#[cfg(test)]
#[cfg(target_os = "linux")]
mod tests {
    use super::*;
    use std::cell::RefCell;

    type Loop = RunLoop<u32, u32>;

    fn pipe() -> (RawFd, RawFd) {
        let mut fds = [0; 2];
        assert_eq!(
            unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) },
            0
        );
        (fds[0], fds[1])
    }

    fn close(fds: &[RawFd]) {
        for &fd in fds {
            unsafe { libc::close(fd) };
        }
    }

    /// Two timers of different periods fire the right number of times
    /// over a second of 100 ms services; the next service is the earliest
    /// timer, and nothing without timers.
    #[test]
    fn timers_fire_at_their_own_periods() {
        let mut run_loop = Loop::new();
        let now = Instant::now();
        assert_eq!(run_loop.next_timer_in(now), None);
        run_loop.add_timer(1, Duration::from_millis(100)).unwrap();
        run_loop.add_timer(2, Duration::from_millis(300)).unwrap();
        let start = run_loop.timers[0].next_due - Duration::from_millis(100);
        let mut fired = [0; 3];
        for tick in 1..=10 {
            let at = start + Duration::from_millis(tick * 100);
            let (due, count) = run_loop.collect_due(at);
            for key in due[..count].iter().flatten() {
                fired[*key as usize] += 1;
            }
        }
        assert_eq!(fired, [0, 10, 3]);
        let last = start + Duration::from_millis(1000);
        assert_eq!(
            run_loop.next_timer_in(last),
            Some(Duration::from_millis(100))
        );
        assert_eq!(
            run_loop.next_timer_in(last + Duration::from_millis(150)),
            Some(Duration::ZERO),
            "an overdue timer is due now"
        );
        assert_eq!(run_loop.remove_timers(1), 1);
        assert_eq!(run_loop.remove_timers(1), 0);
    }

    /// A timer handler that unregisters another due timer in the same
    /// pass: the other one is not called.
    #[test]
    fn a_timer_unregistered_mid_pass_is_not_fired() {
        let run_loop = RefCell::new(Loop::new());
        for key in [1, 2] {
            run_loop
                .borrow_mut()
                .add_timer(key, Duration::from_millis(1))
                .unwrap();
        }
        let ptr = run_loop.as_ptr();
        let later = Instant::now() + MIN_TIMER_PERIOD + Duration::from_millis(5);
        let mut fired = Vec::new();
        unsafe {
            Loop::service_timers(ptr, later, |key| {
                fired.push(key);
                (*ptr).remove_timers(2);
            })
        };
        assert_eq!(fired, [1]);
    }

    /// Registration rules: negative fds, unknown flags, a duplicate and a
    /// 65th fd are refused; modify and remove need a registered fd.
    #[test]
    fn fd_registration_is_checked_and_capped() {
        let mut run_loop = Loop::new();
        let (read, write) = pipe();
        assert_eq!(run_loop.add_fd(0, -1, FD_READ), Err(Refused::NegativeFd));
        assert_eq!(run_loop.add_fd(0, read, 1 << 3), Err(Refused::UnknownFlags));
        assert_eq!(run_loop.add_fd(0, read, FD_READ), Ok(()));
        assert_eq!(
            run_loop.add_fd(0, read, FD_WRITE),
            Err(Refused::AlreadyRegistered)
        );
        assert_eq!(run_loop.modify_fd(0, read, FD_READ | FD_ERROR), Ok(()));
        assert_eq!(
            run_loop.modify_fd(0, write, FD_READ),
            Err(Refused::NotRegistered)
        );
        assert_eq!(
            run_loop.modify_fd(0, read, 1 << 9),
            Err(Refused::UnknownFlags)
        );
        for fd in 1000..1000 + MAX_FDS as RawFd - 1 {
            assert_eq!(run_loop.add_fd(0, fd, FD_READ), Ok(()));
        }
        assert_eq!(run_loop.add_fd(0, 5000, FD_READ), Err(Refused::Full));
        assert!(run_loop.remove_fd(0, read));
        assert!(!run_loop.remove_fd(0, read));
        assert_eq!(run_loop.remove_fds_of(0), MAX_FDS - 1);
        assert!(!run_loop.has_fds());
        for key in 0..MAX_TIMERS as u32 {
            run_loop.add_timer(key, Duration::from_secs(1)).unwrap();
        }
        assert_eq!(
            run_loop.add_timer(9999, Duration::from_secs(1)),
            Err(Refused::Full)
        );
        close(&[read, write]);
    }

    /// A readable fd's handler runs with `FD_READ`; an fd with nothing to
    /// read is skipped; a write-only interest isn't told about reads.
    #[test]
    fn a_ready_fd_calls_its_handler_with_what_happened() {
        let run_loop = RefCell::new(Loop::new());
        let (read, write) = pipe();
        let (other_read, other_write) = pipe();
        run_loop.borrow_mut().add_fd(7, read, FD_READ).unwrap();
        run_loop
            .borrow_mut()
            .add_fd(8, other_read, FD_WRITE)
            .unwrap();
        let ptr = run_loop.as_ptr();
        let mut calls = Vec::new();
        assert_eq!(
            unsafe { Loop::service_fds(ptr, |k, fd, f| calls.push((k, fd, f)), |_| {}) },
            0
        );
        unsafe {
            libc::write(write, b"x".as_ptr().cast(), 1);
            libc::write(other_write, b"x".as_ptr().cast(), 1);
        }
        // Reads its byte, as a handler that serviced the fd would.
        let drain = |k, fd, f| {
            calls.push((k, fd, f));
            read_byte(fd);
        };
        unsafe { Loop::service_fds(ptr, drain, |_| {}) };
        assert_eq!(calls, [(7, read, FD_READ)]);
        close(&[read, write, other_read, other_write]);
    }

    /// A handler that unregisters itself and the next ready fd: neither is
    /// called again, and the other is never called with a stale entry.
    #[test]
    fn unregistering_inside_a_handler_is_safe() {
        let run_loop = RefCell::new(Loop::new());
        let (a_read, a_write) = pipe();
        let (b_read, b_write) = pipe();
        run_loop.borrow_mut().add_fd(1, a_read, FD_READ).unwrap();
        run_loop.borrow_mut().add_fd(2, b_read, FD_READ).unwrap();
        unsafe {
            libc::write(a_write, b"x".as_ptr().cast(), 1);
            libc::write(b_write, b"x".as_ptr().cast(), 1);
        }
        let ptr = run_loop.as_ptr();
        let mut calls = Vec::new();
        unsafe {
            Loop::service_fds(
                ptr,
                |key, _, _| {
                    calls.push(key);
                    (*ptr).remove_fds_of(1);
                    (*ptr).remove_fds_of(2);
                },
                |_| {},
            )
        };
        assert_eq!(calls, [1]);
        assert!(!run_loop.borrow().has_fds());
        close(&[a_read, a_write, b_read, b_write]);
    }

    /// A period below `MIN_TIMER_PERIOD` (VST3 asks for as little as 1 ms,
    /// CLAP for anything) is clamped to it, the same for both formats.
    #[test]
    fn timer_periods_are_clamped_once_for_both_formats() {
        let mut run_loop = Loop::new();
        run_loop.add_timer(1, Duration::from_millis(1)).unwrap();
        run_loop.add_timer(2, Duration::ZERO).unwrap();
        run_loop.add_timer(3, Duration::from_millis(40)).unwrap();
        let periods: Vec<_> = run_loop.timers.iter().map(|t| t.period).collect();
        assert_eq!(
            periods,
            [
                MIN_TIMER_PERIOD,
                MIN_TIMER_PERIOD,
                Duration::from_millis(40)
            ]
        );
    }

    /// A watched fd is polled through the waker's `dup`. When the plugin
    /// closes its number and the number comes back as another file
    /// (without unregistering), the handler is told once that the fd is
    /// gone, never about the new file's readiness, and the number can be
    /// registered again.
    #[test]
    fn a_reused_fd_number_is_reported_closed_not_polled() {
        let run_loop = RefCell::new(Loop::new());
        run_loop
            .borrow_mut()
            .set_waker(Arc::new(|| {}), "test plugin");
        let (read, write) = pipe();
        let (other_read, other_write) = pipe();
        run_loop.borrow_mut().add_fd(4, read, FD_READ).unwrap();
        assert!(run_loop.borrow().fds[0].watch.is_some(), "watched");
        let ptr = run_loop.as_ptr();
        let mut calls = Vec::new();

        unsafe { libc::write(write, b"x".as_ptr().cast(), 1) };
        unsafe {
            Loop::service_fds(
                ptr,
                |k, fd, f| {
                    calls.push((k, fd, f));
                    read_byte(fd);
                },
                |_| {},
            )
        };
        assert_eq!(calls, [(4, read, FD_READ)], "polled through the dup");
        calls.clear();

        // `read` now names the other pipe, which is readable; the first
        // pipe is drained, so only a stale poll could report a read.
        let mut buf = [0u8; 8];
        unsafe { libc::read(read, buf.as_mut_ptr().cast(), buf.len()) };
        assert_eq!(unsafe { libc::dup2(other_read, read) }, read);
        unsafe { libc::write(other_write, b"x".as_ptr().cast(), 1) };
        let mut dropped = Vec::new();
        unsafe { Loop::service_fds(ptr, |k, fd, f| calls.push((k, fd, f)), |k| dropped.push(k)) };
        unsafe { Loop::service_fds(ptr, |k, fd, f| calls.push((k, fd, f)), |_| {}) };
        assert_eq!(calls, [(4, read, FD_ERROR)]);
        assert_eq!(dropped, [4]);
        assert!(!run_loop.borrow().has_fds());
        assert_eq!(run_loop.borrow_mut().add_fd(4, read, FD_READ), Ok(()));
        close(&[read, write, other_read, other_write]);
    }

    /// An fd that is no longer open is reported once as an error and
    /// dropped. A number past any descriptor table stands in for one the
    /// plugin closed: closing a real one here could close another test's
    /// fd that reused the number.
    #[test]
    fn a_closed_fd_reports_an_error_once_and_is_dropped() {
        let run_loop = RefCell::new(Loop::new());
        let read = 999_999;
        run_loop.borrow_mut().add_fd(3, read, FD_READ).unwrap();
        let ptr = run_loop.as_ptr();
        let mut calls = Vec::new();
        unsafe { Loop::service_fds(ptr, |k, fd, f| calls.push((k, fd, f)), |_| {}) };
        unsafe { Loop::service_fds(ptr, |k, fd, f| calls.push((k, fd, f)), |_| {}) };
        assert_eq!(calls, [(3, read, FD_ERROR)]);
        assert!(!run_loop.borrow().has_fds());
    }

    fn write_bytes(fd: RawFd, count: usize) {
        let bytes = vec![b'x'; count];
        assert_eq!(
            unsafe { libc::write(fd, bytes.as_ptr().cast(), count) },
            count as isize
        );
    }

    fn read_byte(fd: RawFd) {
        let mut byte = 0u8;
        unsafe { libc::read(fd, (&mut byte as *mut u8).cast(), 1) };
    }

    /// A handler that takes one queued item per call (a message queue
    /// behind a socket) still empties a burst in the one service.
    #[test]
    fn a_handler_that_reads_one_byte_per_call_drains_a_burst_in_one_service() {
        let run_loop = RefCell::new(Loop::new());
        let (read, write) = pipe();
        run_loop.borrow_mut().add_fd(1, read, FD_READ).unwrap();
        write_bytes(write, 200);
        let mut handled = 0;
        let called = unsafe {
            Loop::service_fds(
                run_loop.as_ptr(),
                |_, fd, _| {
                    handled += 1;
                    read_byte(fd);
                },
                |_| {},
            )
        };
        assert_eq!((handled, called), (200, 200));
        let mut out = [Ready::default()];
        assert!(!poll_ready(&[(read, FD_READ)], &mut out), "emptied");
        close(&[read, write]);
    }

    /// A handler that never reads is called `DRAIN_MAX_CALLS` times in a
    /// service, not without end.
    #[test]
    fn the_drain_stops_at_its_budget() {
        let run_loop = RefCell::new(Loop::new());
        let (read, write) = pipe();
        run_loop.borrow_mut().add_fd(1, read, FD_READ).unwrap();
        write_bytes(write, 1);
        let mut handled = 0;
        unsafe { Loop::service_fds(run_loop.as_ptr(), |_, _, _| handled += 1, |_| {}) };
        assert_eq!(handled, DRAIN_MAX_CALLS);
        close(&[read, write]);
    }

    /// The fd waker still backs off an fd whose handler never drains it,
    /// after the whole drain budget in each of `UNDRAINED_LIMIT` services.
    #[test]
    fn an_fd_that_never_drains_still_backs_off() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let run_loop = RefCell::new(Loop::new());
        let woken = Arc::new(AtomicUsize::new(0));
        let counter = woken.clone();
        run_loop.borrow_mut().set_waker(
            Arc::new(move || {
                counter.fetch_add(1, Ordering::SeqCst);
            }),
            "test plugin",
        );
        let (read, write) = pipe();
        run_loop.borrow_mut().add_fd(1, read, FD_READ).unwrap();
        write_bytes(write, 1);
        let ptr = run_loop.as_ptr();
        for service in 1..=crate::fd_waker::UNDRAINED_LIMIT as usize {
            let deadline = Instant::now() + Duration::from_secs(2);
            while woken.load(Ordering::SeqCst) < service {
                assert!(Instant::now() < deadline, "no wake for service {service}");
                std::thread::sleep(Duration::from_millis(1));
            }
            let mut handled = 0;
            unsafe { Loop::service_fds(ptr, |_, _, _| handled += 1, |_| {}) };
            assert_eq!(handled, DRAIN_MAX_CALLS, "service {service}");
        }
        let watch = run_loop.borrow().fds[0]
            .watch
            .as_ref()
            .unwrap()
            .backed_off();
        assert!(watch, "backed off");
        run_loop.borrow_mut().take_fds();
        close(&[read, write]);
    }

    /// A handler that unregisters its own fd is not called for it again,
    /// though the fd is still ready.
    #[test]
    fn a_handler_that_unregisters_itself_mid_drain_is_not_called_again() {
        let run_loop = RefCell::new(Loop::new());
        let (read, write) = pipe();
        run_loop.borrow_mut().add_fd(1, read, FD_READ).unwrap();
        write_bytes(write, 10);
        let ptr = run_loop.as_ptr();
        let mut handled = 0;
        unsafe {
            Loop::service_fds(
                ptr,
                |key, _, _| {
                    handled += 1;
                    (*ptr).remove_fds_of(key);
                },
                |_| {},
            )
        };
        assert_eq!(handled, 1);
        close(&[read, write]);
    }
}
