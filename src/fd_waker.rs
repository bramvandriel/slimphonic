//! One process-wide thread that wakes the GUI when a watched fd is ready:
//! a docked plugin GUI's companion X11 connection (the grabbed keys), and
//! every fd a hosted plugin hooks into its run loop (CLAP
//! `posix-fd-support`, VST3 `Linux::IRunLoop`, `plugin_run_loop.rs`).
//!
//! The thread blocks in `epoll_wait` over its own `dup` of each fd, so a
//! number the owner closes and something else reuses is never watched by
//! mistake. A ready fd calls its `notify` (which only sets an atomic, such
//! as `PluginReadouts::request_attention`) and asks for one repaint of the
//! root viewport, where every per-frame plugin service runs. It never holds
//! a plugin pointer and never calls into a plugin: the plugin's handler runs
//! on the GUI thread, in that service.
//!
//! Watches are one-shot (`EPOLLONESHOT`): after a wake, the fd is not
//! watched again until the GUI thread has serviced it and called
//! `FdWatch::rearm`, so a level-triggered fd wakes the app at most once
//! per GUI frame, and wakes as a whole come at most at 60 Hz
//! (`MIN_WAKE_INTERVAL`). An fd still ready at `UNDRAINED_LIMIT` rearms in
//! a row is backed off, not dropped: its owner may never read it (or it
//! hung up), or it may be busy but drained each time and ready again by the
//! rearm, and the two look the same from here. A backed-off fd still wakes
//! the app, at most once per `BACKOFF_INTERVAL`, so it keeps being serviced
//! with no other frames coming; the first rearm that finds it drained ends
//! the backoff.

use crate::platform::fd::RawFd;
use std::sync::Arc;

/// Rearms in a row at which the fd was still ready: from then on its wakes
/// are backed off to one per `BACKOFF_INTERVAL` until it drains.
pub(crate) const UNDRAINED_LIMIT: u32 = 50;

/// The shortest gap between two wakes for a backed-off fd: the GUI's idle
/// service cadence for plugins (`app_plugin_host::PLUGIN_SERVICE_INTERVAL`),
/// so a plugin whose fd never reads as drained still has its handler run
/// ten times a second, and costs no more frames than an idle loaded plugin.
pub(crate) const BACKOFF_INTERVAL: std::time::Duration = std::time::Duration::from_millis(100);

/// The shortest gap between two repaints the waker asks for. Every wake is
/// a whole app frame, and a plugin whose GUI posts to its own fd for every
/// repaint (Firefly Synth 2, about 110 times a second) would otherwise
/// drive the app past the display's rate; 60 Hz is as often as anything a
/// plugin draws can be seen.
const MIN_WAKE_INTERVAL: std::time::Duration = std::time::Duration::from_micros(16_667);

/// What the fd is watched for. Errors and hang-ups always wake.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) struct Interest {
    pub read: bool,
    pub write: bool,
}

/// What `FdWatch::rearm` did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Rearm {
    /// Watched again.
    Armed,
    /// It hadn't fired since the last rearm (still watched), or it couldn't
    /// be watched again (the next rearm tries again): nothing to do.
    Unchanged,
    /// Watched again, but still ready at `UNDRAINED_LIMIT` rearms in a row:
    /// from now on it wakes at most once per `BACKOFF_INTERVAL` until a
    /// rearm finds it drained. Returned once per such episode, for the
    /// caller's log line.
    BackedOff,
}

/// Sets the context whose root viewport a wake repaints. Without one a
/// wake only runs `notify`, and the next frame that comes anyway acts on
/// it. Later calls replace it.
pub(crate) fn set_repaint_context(ctx: &eframe::egui::Context) {
    use crate::lock::LockIgnorePoison;
    *imp::REPAINT.lock_ignore_poison() = Some(ctx.clone());
}

/// Asks for a frame from any thread (a terminate signal needs `update` to run).
pub(crate) fn request_repaint() {
    use crate::lock::LockIgnorePoison;
    if let Some(ctx) = imp::REPAINT.lock_ignore_poison().as_ref() {
        ctx.request_repaint();
    }
}

/// Starts watching `fd` (a `dup` of it, so the caller keeps its own);
/// `notify` runs on the waker thread each time it wakes for it. `None` if
/// the fd can't be duplicated or watched (an invalid fd, or no epoll on
/// this platform). Dropping the watch stops it.
pub(crate) fn watch(
    fd: RawFd,
    interest: Interest,
    notify: Arc<dyn Fn() + Send + Sync>,
) -> Option<FdWatch> {
    imp::watch(fd, interest, notify)
}

pub(crate) use imp::FdWatch;

/// How many repaints the waker has asked for so far.
#[cfg(all(test, target_os = "linux"))]
pub(crate) fn repaints_requested() -> u64 {
    imp::REPAINTS.load(std::sync::atomic::Ordering::Relaxed)
}
#[cfg(all(test, not(target_os = "linux")))]
pub(crate) fn repaints_requested() -> u64 {
    0
}

#[cfg(target_os = "linux")]
mod imp {
    use super::*;
    use crate::lock::LockIgnorePoison;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::Mutex;
    use std::time::Instant;

    pub(super) static REPAINT: Mutex<Option<eframe::egui::Context>> = Mutex::new(None);

    /// Repaints the waker has asked for, for a test's count.
    pub(crate) static REPAINTS: AtomicU64 = AtomicU64::new(0);

    struct Entry {
        notify: Arc<dyn Fn() + Send + Sync>,
        armed: Arc<AtomicBool>,
        /// Set by the owner's `rearm` while the fd is backed off.
        backed_off: Arc<AtomicBool>,
        /// When `notify` last ran (waker thread only, under the lock).
        last_notify: Option<Instant>,
    }

    struct Waker {
        epoll: RawFd,
        entries: Mutex<HashMap<u64, Entry>>,
        next_token: AtomicU64,
    }

    /// Started on first use; lives for the process.
    fn waker() -> Option<&'static Waker> {
        static WAKER: std::sync::OnceLock<Option<&'static Waker>> = std::sync::OnceLock::new();
        *WAKER.get_or_init(|| {
            let epoll = unsafe { libc::epoll_create1(libc::EPOLL_CLOEXEC) };
            if epoll < 0 {
                eprintln!("fd waker: epoll_create1 failed; plugin fds wake no frames");
                return None;
            }
            let waker: &'static Waker = Box::leak(Box::new(Waker {
                epoll,
                entries: Mutex::new(HashMap::new()),
                next_token: AtomicU64::new(1),
            }));
            // no settings on this thread: polls plugin fds
            let spawned = std::thread::Builder::new()
                .name("fd-waker".into())
                .spawn(move || run(waker));
            if spawned.is_err() {
                eprintln!("fd waker: no thread; plugin fds wake no frames");
                return None;
            }
            Some(waker)
        })
    }

    fn run(waker: &'static Waker) {
        let mut events = [libc::epoll_event { events: 0, u64: 0 }; 32];
        let mut last_repaint: Option<Instant> = None;
        // Backed-off fds that fired too soon after their last wake: their
        // token and when to notify. Only this thread touches it.
        let mut deferred: Vec<(u64, Instant)> = Vec::new();
        loop {
            let timeout_ms = deferred
                .iter()
                .map(|&(_, due)| due)
                .min()
                .map_or(-1, |due| {
                    // Rounded up: waking a millisecond early would only loop
                    // back here.
                    let wait = due.saturating_duration_since(Instant::now());
                    wait.as_micros().div_ceil(1000).min(i32::MAX as u128) as i32
                });
            let n = unsafe {
                libc::epoll_wait(
                    waker.epoll,
                    events.as_mut_ptr(),
                    events.len() as i32,
                    timeout_ms,
                )
            };
            if n < 0 {
                if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                eprintln!("fd waker: epoll_wait failed; plugin fds wake no more frames");
                return;
            }
            let mut woke = false;
            {
                let mut entries = waker.entries.lock_ignore_poison();
                let now = Instant::now();
                for event in &events[..n as usize] {
                    let token = event.u64;
                    // Gone: it was dropped after this event was queued.
                    let Some(entry) = entries.get_mut(&token) else {
                        continue;
                    };
                    entry.armed.store(false, Ordering::Release);
                    let held_until = entry
                        .last_notify
                        .filter(|_| entry.backed_off.load(Ordering::Acquire))
                        .map(|at| at + BACKOFF_INTERVAL)
                        .filter(|&due| due > now);
                    match held_until {
                        Some(due) => deferred.push((token, due)),
                        None => {
                            entry.last_notify = Some(now);
                            (entry.notify)();
                            woke = true;
                        }
                    }
                }
                deferred.retain(|&(token, due)| {
                    if due > now {
                        return true;
                    }
                    // A watch dropped meanwhile is simply forgotten.
                    if let Some(entry) = entries.get_mut(&token) {
                        entry.last_notify = Some(now);
                        (entry.notify)();
                        woke = true;
                    }
                    false
                });
            }
            if woke {
                // At most one wake per `MIN_WAKE_INTERVAL`: waiting here
                // (not `request_repaint_after`, which egui brings forward
                // by a frame) holds back only the repaint; the owners
                // were flagged above.
                if let Some(since) = last_repaint.map(|at| at.elapsed()) {
                    if since < MIN_WAKE_INTERVAL {
                        std::thread::sleep(MIN_WAKE_INTERVAL - since);
                    }
                }
                last_repaint = Some(Instant::now());
                REPAINTS.fetch_add(1, Ordering::Relaxed);
                if let Some(ctx) = REPAINT.lock_ignore_poison().as_ref() {
                    // Not `request_repaint_of`: egui answers a zero-delay
                    // request with two frames ("to let things settle"),
                    // which doubled every wake. A nanosecond is due at once.
                    ctx.request_repaint_after_for(
                        std::time::Duration::from_nanos(1),
                        eframe::egui::ViewportId::ROOT,
                    );
                }
            }
        }
    }

    fn epoll_events(interest: Interest) -> u32 {
        let mut events = (libc::EPOLLONESHOT | libc::EPOLLERR | libc::EPOLLHUP) as u32;
        if interest.read {
            events |= libc::EPOLLIN as u32;
        }
        if interest.write {
            events |= libc::EPOLLOUT as u32;
        }
        events
    }

    fn poll_events(interest: Interest) -> i16 {
        let mut events = 0;
        if interest.read {
            events |= libc::POLLIN;
        }
        if interest.write {
            events |= libc::POLLOUT;
        }
        events
    }

    /// One watched fd; see the module doc. Owned by whoever registered it.
    pub(crate) struct FdWatch {
        token: u64,
        /// Our `dup` of the watched fd.
        fd: RawFd,
        interest: Interest,
        /// Cleared by the waker thread when it fires (it is then not
        /// watched until `rearm`).
        armed: Arc<AtomicBool>,
        /// Shared with the waker thread: at most one wake per
        /// `BACKOFF_INTERVAL` while set.
        backed_off: Arc<AtomicBool>,
        undrained: u32,
    }

    pub(super) fn watch(
        fd: RawFd,
        interest: Interest,
        notify: Arc<dyn Fn() + Send + Sync>,
    ) -> Option<FdWatch> {
        if fd < 0 {
            return None;
        }
        let waker = waker()?;
        let dup = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 0) };
        if dup < 0 {
            return None;
        }
        let token = waker.next_token.fetch_add(1, Ordering::Relaxed);
        let armed = Arc::new(AtomicBool::new(true));
        let backed_off = Arc::new(AtomicBool::new(false));
        waker.entries.lock_ignore_poison().insert(
            token,
            Entry {
                notify,
                armed: armed.clone(),
                backed_off: backed_off.clone(),
                last_notify: None,
            },
        );
        let mut event = libc::epoll_event {
            events: epoll_events(interest),
            u64: token,
        };
        if unsafe { libc::epoll_ctl(waker.epoll, libc::EPOLL_CTL_ADD, dup, &mut event) } != 0 {
            waker.entries.lock_ignore_poison().remove(&token);
            unsafe { libc::close(dup) };
            return None;
        }
        Some(FdWatch {
            token,
            fd: dup,
            interest,
            armed,
            backed_off,
            undrained: 0,
        })
    }

    impl FdWatch {
        /// Watches the fd again after a wake, once its owner has serviced
        /// it (GUI thread). Cheap when it hasn't fired: one atomic load.
        pub(crate) fn rearm(&mut self) -> Rearm {
            if self.armed.load(Ordering::Acquire) {
                return Rearm::Unchanged;
            }
            let mut pfd = libc::pollfd {
                fd: self.fd,
                events: poll_events(self.interest),
                revents: 0,
            };
            let still_ready = unsafe { libc::poll(&mut pfd, 1, 0) } > 0 && pfd.revents != 0;
            self.undrained = if still_ready {
                self.undrained.saturating_add(1)
            } else {
                0
            };
            let backing_off = self.undrained >= UNDRAINED_LIMIT;
            let was_backed_off = self.backed_off.swap(backing_off, Ordering::AcqRel);
            let Some(waker) = waker() else {
                return Rearm::Unchanged;
            };
            self.armed.store(true, Ordering::Release);
            let mut event = libc::epoll_event {
                events: epoll_events(self.interest),
                u64: self.token,
            };
            if unsafe { libc::epoll_ctl(waker.epoll, libc::EPOLL_CTL_MOD, self.fd, &mut event) }
                != 0
            {
                // Not watched: the next rearm tries again.
                self.armed.store(false, Ordering::Release);
                return Rearm::Unchanged;
            }
            if backing_off && !was_backed_off {
                Rearm::BackedOff
            } else {
                Rearm::Armed
            }
        }

        /// Whether wakes for this fd are backed off (`Rearm::BackedOff`).
        #[cfg(test)]
        pub(crate) fn backed_off(&self) -> bool {
            self.backed_off.load(Ordering::Acquire)
        }

        /// Our `dup` of the watched fd: what `plugin_run_loop` polls, so a
        /// number the owner closed and something else reused is never
        /// polled in its place.
        pub(crate) fn dup_fd(&self) -> RawFd {
            self.fd
        }

        /// Whether `fd` (the owner's number) still names the open file this
        /// watch duplicated: `false` once the owner closed it, or closed it
        /// and the number was reused. `kcmp` compares the open file
        /// descriptions themselves (an eventfd reusing an eventfd's number
        /// shares its inode, which `fstat` would miss); without `kcmp`
        /// (seccomp, a kernel built without it) device and inode decide.
        pub(crate) fn still_names(&self, fd: RawFd) -> bool {
            const KCMP_FILE: libc::c_long = 0;
            let pid = libc::c_long::from(unsafe { libc::getpid() });
            let order = unsafe {
                libc::syscall(
                    libc::SYS_kcmp,
                    pid,
                    pid,
                    KCMP_FILE,
                    libc::c_long::from(fd),
                    libc::c_long::from(self.fd),
                )
            };
            if order >= 0 {
                return order == 0;
            }
            if std::io::Error::last_os_error().raw_os_error() == Some(libc::EBADF) {
                return false;
            }
            let identity = |fd: RawFd| {
                let mut st = std::mem::MaybeUninit::<libc::stat>::uninit();
                (unsafe { libc::fstat(fd, st.as_mut_ptr()) } == 0).then(|| {
                    let st = unsafe { st.assume_init() };
                    (st.st_dev, st.st_ino)
                })
            };
            matches!((identity(fd), identity(self.fd)), (Some(a), Some(b)) if a == b)
        }
    }

    impl Drop for FdWatch {
        fn drop(&mut self) {
            if let Some(waker) = waker() {
                unsafe {
                    libc::epoll_ctl(
                        waker.epoll,
                        libc::EPOLL_CTL_DEL,
                        self.fd,
                        std::ptr::null_mut(),
                    )
                };
                waker.entries.lock_ignore_poison().remove(&self.token);
            }
            unsafe { libc::close(self.fd) };
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod imp {
    use super::*;

    pub(super) static REPAINT: std::sync::Mutex<Option<eframe::egui::Context>> =
        std::sync::Mutex::new(None);

    /// No epoll: nothing is watched, and fds are serviced on frames that
    /// come anyway.
    pub(crate) struct FdWatch;

    pub(super) fn watch(
        _fd: RawFd,
        _interest: Interest,
        _notify: Arc<dyn Fn() + Send + Sync>,
    ) -> Option<FdWatch> {
        None
    }

    impl FdWatch {
        pub(crate) fn rearm(&mut self) -> Rearm {
            Rearm::Unchanged
        }
        #[cfg(test)]
        pub(crate) fn backed_off(&self) -> bool {
            false
        }
        pub(crate) fn dup_fd(&self) -> RawFd {
            -1
        }
        pub(crate) fn still_names(&self, _fd: RawFd) -> bool {
            true
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    fn pipe() -> (RawFd, RawFd) {
        let mut fds = [0; 2];
        assert_eq!(
            unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) },
            0
        );
        (fds[0], fds[1])
    }

    fn write_byte(fd: RawFd) {
        assert_eq!(unsafe { libc::write(fd, b"x".as_ptr().cast(), 1) }, 1);
    }

    fn drain(fd: RawFd) {
        let mut buf = [0u8; 64];
        while unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) } > 0 {}
    }

    fn counter() -> (Arc<AtomicUsize>, Arc<dyn Fn() + Send + Sync>) {
        let count = Arc::new(AtomicUsize::new(0));
        let c = count.clone();
        let notify: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            c.fetch_add(1, Ordering::SeqCst);
        });
        (count, notify)
    }

    /// Waits up to a second for `count` to reach `want`.
    fn reaches(count: &AtomicUsize, want: usize) -> bool {
        let deadline = Instant::now() + Duration::from_secs(1);
        while Instant::now() < deadline {
            if count.load(Ordering::SeqCst) >= want {
                return true;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        false
    }

    /// A readable fd wakes once, not again until it is rearmed, and again
    /// after a drain and a rearm once new data comes; a dropped watch
    /// never wakes.
    #[test]
    fn a_ready_fd_wakes_once_per_rearm() {
        let (read, write) = pipe();
        let (count, notify) = counter();
        let mut watch = watch(
            read,
            Interest {
                read: true,
                write: false,
            },
            notify,
        )
        .expect("watched");
        assert_eq!(watch.rearm(), Rearm::Unchanged, "nothing fired yet");
        write_byte(write);
        assert!(reaches(&count, 1));
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(count.load(Ordering::SeqCst), 1, "one-shot: still unread");
        drain(read);
        assert_eq!(watch.rearm(), Rearm::Armed);
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(count.load(Ordering::SeqCst), 1, "drained: quiet");
        write_byte(write);
        assert!(reaches(&count, 2));
        drop(watch);
        drain(read);
        write_byte(write);
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(count.load(Ordering::SeqCst), 2, "dropped: never again");
        unsafe {
            libc::close(read);
            libc::close(write);
        }
    }

    /// Wakes `watch` up to `UNDRAINED_LIMIT` times, `service` running before
    /// each rearm the way the GUI's service would, until the rearm reports
    /// the backoff.
    fn back_off(watch: &mut FdWatch, count: &AtomicUsize, mut service: impl FnMut()) {
        for wake in 1..UNDRAINED_LIMIT as usize {
            assert!(reaches(count, wake), "wake {wake}");
            service();
            assert_eq!(watch.rearm(), Rearm::Armed, "wake {wake}");
        }
        assert!(reaches(count, UNDRAINED_LIMIT as usize));
        service();
        assert_eq!(watch.rearm(), Rearm::BackedOff);
        assert!(watch.backed_off());
    }

    /// Services `watch` (`service`, then a rearm) on every wake for
    /// `window`; returns the times the wakes were seen, and the wake count
    /// it serviced last.
    fn serve_for(
        watch: &mut FdWatch,
        count: &AtomicUsize,
        window: Duration,
        mut service: impl FnMut(),
    ) -> (Vec<Instant>, usize) {
        let mut seen = count.load(Ordering::SeqCst);
        let mut wakes = Vec::new();
        let end = Instant::now() + window;
        while Instant::now() < end {
            let now = count.load(Ordering::SeqCst);
            if now > seen {
                seen = now;
                wakes.push(Instant::now());
                service();
                assert_ne!(watch.rearm(), Rearm::BackedOff, "reported once per episode");
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        (wakes, seen)
    }

    /// The shortest gap between two of `wakes`.
    fn shortest_gap(wakes: &[Instant]) -> Duration {
        wakes
            .windows(2)
            .map(|w| w[1] - w[0])
            .min()
            .unwrap_or(Duration::MAX)
    }

    /// An fd its owner never drains wakes once per rearm until
    /// `UNDRAINED_LIMIT` rearms in a row found it still ready; from then on
    /// it is not dropped but wakes at most once per `BACKOFF_INTERVAL`.
    #[test]
    fn an_undrained_fd_backs_off_to_the_capped_rate() {
        let (read, write) = pipe();
        let (count, notify) = counter();
        let mut watch = watch(
            read,
            Interest {
                read: true,
                write: false,
            },
            notify,
        )
        .expect("watched");
        write_byte(write);
        back_off(&mut watch, &count, || {});
        let (wakes, _) = serve_for(&mut watch, &count, Duration::from_millis(650), || {});
        assert!(
            (3..=7).contains(&wakes.len()),
            "{} wakes in 650 ms",
            wakes.len()
        );
        assert!(
            shortest_gap(&wakes) >= BACKOFF_INTERVAL - Duration::from_millis(5),
            "{:?}",
            shortest_gap(&wakes)
        );
        drop(watch);
        unsafe {
            libc::close(read);
            libc::close(write);
        }
    }

    /// An fd that is busy but drained by every service, and ready again by
    /// the rearm, looks undrained: it backs off, and keeps being woken at
    /// the backed-off rate (each wake drains what came). Once a rearm finds
    /// it drained, the backoff ends and new data wakes it at once.
    #[test]
    fn a_busy_but_drained_fd_keeps_being_serviced_then_recovers() {
        let (read, write) = pipe();
        let (count, notify) = counter();
        let mut watch = watch(
            read,
            Interest {
                read: true,
                write: false,
            },
            notify,
        )
        .expect("watched");
        // Each service drains, and more data lands before the rearm.
        let busy = || {
            drain(read);
            write_byte(write);
        };
        write_byte(write);
        back_off(&mut watch, &count, busy);
        let (wakes, serviced) = serve_for(&mut watch, &count, Duration::from_millis(650), busy);
        assert!(wakes.len() >= 3, "still serviced: {} wakes", wakes.len());
        assert!(
            shortest_gap(&wakes) >= BACKOFF_INTERVAL - Duration::from_millis(5),
            "{:?}",
            shortest_gap(&wakes)
        );

        // Quiet: the next service drains it and nothing more comes.
        assert!(reaches(&count, serviced + 1));
        drain(read);
        assert_eq!(watch.rearm(), Rearm::Armed);
        assert!(!watch.backed_off(), "drained: back to normal");
        // Not held back: the back-off state decides that; a wall-clock bound is at the
        // mercy of a loaded machine.
        write_byte(write);
        assert!(reaches(&count, serviced + 2));
        assert!(
            !watch.backed_off(),
            "a fresh wake after a drain is not backed off"
        );
        drop(watch);
        unsafe {
            libc::close(read);
            libc::close(write);
        }
    }

    /// `still_names`: the owner's number names the watched file until it is
    /// closed, or replaced by another file under the same number.
    #[test]
    fn still_names_follows_the_owners_number() {
        let (read, write) = pipe();
        let (other_read, other_write) = pipe();
        let (_, notify) = counter();
        let watch = watch(read, Interest::default(), notify).expect("watched");
        assert!(watch.still_names(read));
        assert!(!watch.still_names(other_read), "another file");
        // The number now names the other pipe.
        assert_eq!(unsafe { libc::dup2(other_read, read) }, read);
        assert!(!watch.still_names(read), "reused number");
        drop(watch);
        unsafe {
            libc::close(read);
            libc::close(write);
            libc::close(other_read);
            libc::close(other_write);
        }
    }

    /// The watch holds its own descriptor: the owner closing its fd doesn't
    /// break it, and a negative fd isn't watched at all.
    #[test]
    fn the_watch_survives_the_owner_closing_its_fd() {
        let (read, write) = pipe();
        let (count, notify) = counter();
        let watch = watch(
            read,
            Interest {
                read: true,
                write: false,
            },
            notify.clone(),
        )
        .expect("watched");
        unsafe { libc::close(read) };
        write_byte(write);
        assert!(reaches(&count, 1), "still watched through the dup");
        drop(watch);
        assert!(super::watch(-1, Interest::default(), notify).is_none());
        unsafe { libc::close(write) };
    }
}
