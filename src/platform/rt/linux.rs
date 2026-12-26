//! Linux real-time scheduling: SCHED_FIFO, RealtimeKit over D-Bus, the
//! RLIMIT_RTTIME guard and the PipeWire data-loop raise.

use super::RtOutcome;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// The `comm` name of PipeWire's client data loop, the thread inside our
/// process that drives the output callback when ALSA routes to PipeWire.
///
/// PipeWire's own `module-rt` is supposed to make it real-time, but on
/// PipeWire 1.0.5 with xdg-desktop-portal 1.20 it doesn't: module-rt asks
/// the portal's `Realtime` interface, the portal rejects it ("Realtime
/// error: Could not get pidns: pidns required but no pidfd provided" in
/// the user journal), and module-rt still logs that it acquired real-time
/// priority. The thread stays `SCHED_OTHER`, and under CPU load that
/// alone caused ~100 xruns in 30 s. So we raise it ourselves. A
/// workaround matched by name: if PipeWire renames the thread, this
/// silently does nothing.
const PIPEWIRE_DATA_LOOP_COMM: &str = "pw-data-loop";
/// The thread ids among `(tid, comm)` pairs that are PipeWire data loops
/// (`comm` as read from `/proc`, trailing newline included or not).
fn pipewire_data_loop_tids(tasks: &[(i32, String)]) -> Vec<i32> {
    tasks
        .iter()
        .filter(|(_, comm)| comm.trim_end() == PIPEWIRE_DATA_LOOP_COMM)
        .map(|(tid, _)| *tid)
        .collect()
}

/// This process's PipeWire data-loop threads (`/proc/self/task/*/comm`).
pub(crate) fn pipewire_data_loop_tids_of_process() -> Vec<i32> {
    let Ok(dir) = std::fs::read_dir("/proc/self/task") else {
        return Vec::new();
    };
    let tasks: Vec<(i32, String)> = dir
        .flatten()
        .filter_map(|entry| {
            let tid = entry.file_name().to_str()?.parse().ok()?;
            let comm = std::fs::read_to_string(entry.path().join("comm")).ok()?;
            Some((tid, comm))
        })
        .collect();
    pipewire_data_loop_tids(&tasks)
}

/// `tid`'s current real-time outcome if it already is real-time (`RR` is
/// what RealtimeKit grants, so it reads as `RtVia::Rtkit`).
pub(crate) fn already_realtime(tid: i32) -> Option<RtOutcome> {
    let policy = scheduling_policy(tid);
    if !is_realtime_policy(policy) {
        return None;
    }
    let mut param = libc::sched_param { sched_priority: 0 };
    unsafe { libc::sched_getparam(tid, &mut param) };
    Some(if policy == libc::SCHED_FIFO {
        RtOutcome::fifo(param.sched_priority)
    } else {
        RtOutcome::rtkit(param.sched_priority)
    })
}
/// Requests priority (`SCHED_FIFO` at `fifo_priority`, else RealtimeKit at
/// `rtkit_priority`) and verifies what the kernel actually granted, with
/// no `realtime_disabled` check and without recording it. `label` names
/// the thread in the log. Only `raise_thread_priority_sync` and the
/// manual `#[ignore]` rtkit test (its bypass of the test-build guard)
/// call it.
pub(crate) fn request_and_verify_unguarded(
    tid: i32,
    label: &str,
    fifo_priority: i32,
    rtkit_priority: u32,
) -> RtOutcome {
    let claimed = request_priority(tid, label, fifo_priority, rtkit_priority);
    verify_thread_outcome(tid, claimed)
}

/// RealtimeKit nice level for the last tier, clamped to rtkit's
/// `MinNiceLevel` before asking.
const RTKIT_NICE: i32 = -10;

const RTKIT_DEST: &str = "org.freedesktop.RealtimeKit1";
const RTKIT_PATH: &str = "/org/freedesktop/RealtimeKit1";

/// RealtimeKit's advertised limits (its D-Bus properties). rtkit refuses
/// any request outside them, so requests are clamped to these first.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct RtkitLimits {
    pub max_realtime_priority: i32,
    pub min_nice_level: i32,
    pub rttime_usec_max: i64,
}

impl RtkitLimits {
    /// rtkit's own compiled-in defaults, used for any property that
    /// can't be read.
    pub(crate) const FALLBACK: RtkitLimits = RtkitLimits {
        max_realtime_priority: 20,
        min_nice_level: -15,
        rttime_usec_max: 200_000,
    };
}

/// The system bus, connected on the calling thread. zbus 6 is async only; the calls here
/// are rare one-shot round trips, so each blocks on its future (`zbus::block_on`).
fn system_bus() -> zbus::Result<zbus::Connection> {
    zbus::block_on(zbus::Connection::system())
}

/// One method call on rtkit's object, blocking until the reply.
fn rtkit_call<B>(
    conn: &zbus::Connection,
    interface: &str,
    member: &str,
    body: &B,
) -> zbus::Result<zbus::Message>
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
{
    zbus::block_on(conn.call_method(Some(RTKIT_DEST), RTKIT_PATH, Some(interface), member, body))
}

/// Reads rtkit's limits once per process, until `reset_rtkit_limits`.
/// Every thread that asks for priority (the audio thread's helper plus
/// each pool worker, possibly at the same time) shares the one result;
/// the mutex makes concurrent first callers wait for the single set of
/// D-Bus reads.
fn rtkit_limits(conn: &zbus::Connection) -> RtkitLimits {
    *RTKIT_LIMITS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(|| read_rtkit_limits(conn))
}

/// Tests: how often the cache was dropped.
#[cfg(test)]
pub(crate) static RTKIT_RESETS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

static RTKIT_LIMITS: std::sync::Mutex<Option<RtkitLimits>> = std::sync::Mutex::new(None);

/// Forgets the cached limits, so the next request reads rtkit's again
/// (after its daemon was restarted with other limits).
pub(crate) fn reset_rtkit_limits() {
    #[cfg(test)]
    RTKIT_RESETS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    *RTKIT_LIMITS.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

fn read_rtkit_limits(conn: &zbus::Connection) -> RtkitLimits {
    let fallback = RtkitLimits::FALLBACK;
    RtkitLimits {
        max_realtime_priority: rtkit_property(conn, "MaxRealtimePriority")
            .unwrap_or(fallback.max_realtime_priority),
        min_nice_level: rtkit_property(conn, "MinNiceLevel").unwrap_or(fallback.min_nice_level),
        rttime_usec_max: rtkit_property(conn, "RTTimeUSecMax").unwrap_or(fallback.rttime_usec_max),
    }
}

/// One `org.freedesktop.DBus.Properties.Get` on rtkit, converted to the
/// property's own integer type. Logs why and returns `None` on failure.
fn rtkit_property<T>(conn: &zbus::Connection, name: &str) -> Option<T>
where
    T: TryFrom<zbus::OwnedVariant>,
    T::Error: std::fmt::Display,
{
    let result = rtkit_call(
        conn,
        "org.freedesktop.DBus.Properties",
        "Get",
        &(RTKIT_DEST, name),
    )
    .and_then(|reply| reply.body().deserialize::<zbus::OwnedVariant>())
    .map_err(|e| e.to_string())
    .and_then(|value| T::try_from(value).map_err(|e| e.to_string()));
    match result {
        Ok(v) => Some(v),
        Err(e) => {
            eprintln!("RealtimeKit: couldn't read {name}, assuming rtkit's default ({e})");
            None
        }
    }
}

/// How many times `SIGXCPU` fired because a real-time thread used up its
/// `RLIMIT_RTTIME` soft limit. Written only by the signal handler.
pub(crate) static RT_TIME_EXCEEDED: AtomicU32 = AtomicU32::new(0);

/// rtkit's `RTTimeUSecMax` as `init_process_limits` found it, in µs
/// (0 = not initialized yet), for `reapply_rttime_limit`.
static RTTIME_USEC_MAX: AtomicU64 = AtomicU64::new(0);
/// The `RLIMIT_RTTIME` pair last set, in µs (0 = not set), so the
/// `SIGXCPU` handler can restore the soft limit.
static RTTIME_SOFT_USEC: AtomicU64 = AtomicU64::new(0);
static RTTIME_HARD_USEC: AtomicU64 = AtomicU64::new(0);

/// Bounds how long a real-time thread may run without blocking, and turns
/// hitting that bound into a demotion instead of a dead process. Called
/// once from `AudioEngine::new`, before any thread asks for real-time
/// priority; later calls are no-ops.
///
/// `RLIMIT_RTTIME`: rtkit's documented contract, and some builds and
/// configurations, require its hard limit to be at most rtkit's
/// `RTTimeUSecMax` before granting real-time. The rtkit on the dev
/// machine grants without it, but we set it anyway, the way PipeWire's
/// `module-rt` does: for portability, and because it bounds a hung
/// real-time thread (a plugin stuck in a loop would otherwise starve its
/// core forever). The limit is only ever lowered, never raised: hard =
/// min(current hard, `RTTimeUSecMax`), soft = 3/4 of that.
///
/// A thread only reaches these limits by running ~150 ms at real-time
/// priority without blocking once. At the soft limit the kernel sends
/// `SIGXCPU`, whose default action kills the process; at the hard limit
/// it sends `SIGKILL`, which can't be caught. So `SIGXCPU` gets a handler
/// that counts the event (`RT_TIME_EXCEEDED`, for the GUI to report) and
/// demotes the thread it runs on to `SCHED_OTHER`: the kernel delivers
/// this signal preferably to the thread that exceeded the limit, and a
/// thread that is no longer real-time stops accruing RT time, so the
/// `SIGKILL` never comes. A demoted audio thread gets real-time priority
/// again on the next stream rebuild.
///
/// The kernel also raises the process-wide soft limit by one second each
/// time it sends `SIGXCPU`, which would leave it above the hard limit, so
/// the next runaway thread would get `SIGKILL` with no warning first. The
/// handler therefore puts the soft limit back.
///
/// Opening the output device loads PipeWire's ALSA plugin into this
/// process, and its own `module-rt` then overwrites `RLIMIT_RTTIME` with
/// soft = hard, which leaves no `SIGXCPU` before the `SIGKILL`. So
/// `request_priority` re-applies the limit
/// (`reapply_rttime_limit`) right before each priority request, by which
/// time the device is open.
///
/// Reading rtkit's properties is a blocking D-Bus round trip on the GUI
/// thread, once at startup; that's acceptable here.
pub(crate) fn init_process_limits() {
    static DONE: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    DONE.get_or_init(|| {
        let rttime_max = match system_bus() {
            Ok(conn) => rtkit_limits(&conn).rttime_usec_max,
            Err(e) => {
                eprintln!(
                    "RealtimeKit: no D-Bus system bus ({e}), assuming RTTimeUSecMax {}",
                    RtkitLimits::FALLBACK.rttime_usec_max
                );
                RtkitLimits::FALLBACK.rttime_usec_max
            }
        };
        RTTIME_USEC_MAX.store(rttime_max.max(1) as u64, Ordering::Relaxed);
        reapply_rttime_limit();
        install_sigxcpu_handler();
    });
}

/// The (soft, hard) `RLIMIT_RTTIME` pair, in µs, given the current hard
/// limit and rtkit's `RTTimeUSecMax`. `RLIM_INFINITY` is `u64::MAX`, so
/// the `min` also covers "unlimited".
fn rttime_limits(current_hard: u64, rttime_usec_max: u64) -> (u64, u64) {
    let hard = current_hard.min(rttime_usec_max);
    (hard * 3 / 4, hard)
}

/// Lowers `RLIMIT_RTTIME` to our soft/hard pair; a no-op before
/// `init_process_limits` has run (tests, or no audio engine).
pub(crate) fn reapply_rttime_limit() {
    let rttime_usec_max = RTTIME_USEC_MAX.load(Ordering::Relaxed);
    if rttime_usec_max == 0 {
        return;
    }
    let mut current = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    if unsafe { libc::getrlimit(libc::RLIMIT_RTTIME, &mut current) } != 0 {
        let e = std::io::Error::last_os_error();
        eprintln!("RLIMIT_RTTIME: couldn't read the current limit ({e}), leaving it alone");
        return;
    }
    let (soft, hard) = rttime_limits(current.rlim_max, rttime_usec_max);
    let limit = libc::rlimit {
        rlim_cur: soft,
        rlim_max: hard,
    };
    if unsafe { libc::setrlimit(libc::RLIMIT_RTTIME, &limit) } != 0 {
        let e = std::io::Error::last_os_error();
        eprintln!("RLIMIT_RTTIME: couldn't set soft {soft} µs / hard {hard} µs ({e})");
        return;
    }
    RTTIME_SOFT_USEC.store(soft, Ordering::Relaxed);
    RTTIME_HARD_USEC.store(hard, Ordering::Relaxed);
}

/// The process's current (soft, hard) `RLIMIT_RTTIME` in µs, `None` when unreadable.
#[cfg(test)]
pub(crate) fn rttime_limits_now() -> Option<(u64, u64)> {
    let mut current = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    (unsafe { libc::getrlimit(libc::RLIMIT_RTTIME, &mut current) } == 0)
        .then_some((current.rlim_cur, current.rlim_max))
}

/// `tid`'s scheduling policy (`0` = the calling thread), without the
/// `SCHED_RESET_ON_FORK` flag rtkit sets on the threads it promotes.
/// Async-signal-safe: one syscall.
fn scheduling_policy(tid: libc::pid_t) -> libc::c_int {
    unsafe { libc::sched_getscheduler(tid) & !libc::SCHED_RESET_ON_FORK }
}

fn is_realtime_policy(policy: libc::c_int) -> bool {
    policy == libc::SCHED_FIFO || policy == libc::SCHED_RR
}

fn install_sigxcpu_handler() {
    // Only async-signal-safe work: atomics, plus the scheduler and
    // rlimit syscalls on the calling thread. `SCHED_RESET_ON_FORK` stays set:
    // rtkit sets it on the threads it promotes, and the kernel refuses
    // (EPERM) an unprivileged thread that tries to clear it.
    extern "C" fn on_sigxcpu(_signal: libc::c_int) {
        // The syscalls below may set errno; the interrupted code must not see that.
        let saved_errno = unsafe { *libc::__errno_location() };
        RT_TIME_EXCEEDED.fetch_add(1, Ordering::Relaxed);
        if is_realtime_policy(scheduling_policy(0)) {
            let normal = libc::sched_param { sched_priority: 0 };
            let policy = libc::SCHED_OTHER | libc::SCHED_RESET_ON_FORK;
            unsafe { libc::sched_setscheduler(0, policy, &normal) };
        }
        let hard = RTTIME_HARD_USEC.load(Ordering::Relaxed);
        if hard != 0 {
            let limit = libc::rlimit {
                rlim_cur: RTTIME_SOFT_USEC.load(Ordering::Relaxed),
                rlim_max: hard,
            };
            unsafe { libc::setrlimit(libc::RLIMIT_RTTIME, &limit) };
        }
        unsafe { *libc::__errno_location() = saved_errno };
    }

    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = on_sigxcpu as extern "C" fn(libc::c_int) as libc::sighandler_t;
        action.sa_flags = libc::SA_RESTART;
        libc::sigemptyset(&mut action.sa_mask);
        if libc::sigaction(libc::SIGXCPU, &action, std::ptr::null_mut()) != 0 {
            let e = std::io::Error::last_os_error();
            eprintln!("SIGXCPU: couldn't install the real-time overrun handler ({e})");
        }
    }
}

/// `requested` capped at rtkit's `MaxRealtimePriority` (and never below
/// 1, the lowest real-time priority).
pub(crate) fn clamp_rtkit_priority(requested: u32, limits: &RtkitLimits) -> u32 {
    requested.min(limits.max_realtime_priority.max(1) as u32)
}

/// `requested` raised to rtkit's `MinNiceLevel` if it asks for more.
pub(crate) fn clamp_rtkit_nice(requested: i32, limits: &RtkitLimits) -> i32 {
    requested.max(limits.min_nice_level)
}

/// The three tiers, as the kernel/RealtimeKit replied, at the given
/// priorities. When real-time is refused and only the nice tier succeeds,
/// logs why real-time failed (the returned `RtkitNice` has no room for it).
fn request_priority(tid: i32, label: &str, fifo_priority: i32, rtkit_priority: u32) -> RtOutcome {
    reapply_rttime_limit();
    let param = libc::sched_param {
        sched_priority: fifo_priority,
    };
    if unsafe { libc::sched_setscheduler(tid as libc::pid_t, libc::SCHED_FIFO, &param) } == 0 {
        return RtOutcome::fifo(fifo_priority);
    }
    let fifo_error = std::io::Error::last_os_error();

    let conn = match system_bus() {
        Ok(conn) => conn,
        Err(e) => {
            return RtOutcome::Normal {
                reason: format!(
                    "SCHED_FIFO: {fifo_error}; no D-Bus system bus for RealtimeKit: {e}"
                ),
            }
        }
    };
    let limits = rtkit_limits(&conn);
    let pid = std::process::id() as u64;
    let tid = tid as u64;

    let priority = clamp_rtkit_priority(rtkit_priority, &limits);
    let realtime = rtkit_call(
        &conn,
        RTKIT_DEST,
        "MakeThreadRealtimeWithPID",
        &(pid, tid, priority),
    );
    let realtime_error = match realtime {
        Ok(_) => return RtOutcome::rtkit(priority as i32),
        Err(e) => e,
    };

    let nice = clamp_rtkit_nice(RTKIT_NICE, &limits);
    let high_priority = rtkit_call(
        &conn,
        RTKIT_DEST,
        "MakeThreadHighPriorityWithPID",
        &(pid, tid, nice),
    );
    match high_priority {
        Ok(_) => {
            eprintln!(
                "{label}: real-time refused (SCHED_FIFO: {fifo_error}; \
                 RealtimeKit: {realtime_error})"
            );
            RtOutcome::RtkitNice(nice)
        }
        Err(nice_error) => RtOutcome::Normal {
            reason: format!(
                "SCHED_FIFO: {fifo_error}; RealtimeKit real-time: {realtime_error}; \
                 RealtimeKit nice: {nice_error}"
            ),
        },
    }
}

/// Reads back what `tid` really runs at and checks it against `claimed`.
fn verify_thread_outcome(tid: i32, claimed: RtOutcome) -> RtOutcome {
    let policy = scheduling_policy(tid as libc::pid_t);
    // `getpriority` can legitimately return -1, so errno tells failure apart.
    let nice = unsafe {
        *libc::__errno_location() = 0;
        let nice = libc::getpriority(libc::PRIO_PROCESS, tid as libc::id_t);
        (nice != -1 || *libc::__errno_location() == 0).then_some(nice)
    };
    verify_outcome(claimed, policy, nice)
}

/// `claimed` if the thread's actual scheduling `policy` (without
/// `SCHED_RESET_ON_FORK`) and `nice` level (`None` = unreadable) bear it
/// out, otherwise `Normal` saying what the kernel reports instead. A
/// reply is not proof: a grant can be undone, or refer to another thread.
fn verify_outcome(claimed: RtOutcome, policy: i32, nice: Option<i32>) -> RtOutcome {
    let confirmed = match &claimed {
        RtOutcome::Realtime { .. } => is_realtime_policy(policy),
        RtOutcome::RtkitNice(n) => nice == Some(*n),
        RtOutcome::Normal { .. } => return claimed,
    };
    if confirmed {
        return claimed;
    }
    let actual = match nice {
        Some(nice) => format!("policy {policy}, nice {nice}"),
        None => format!("policy {policy}"),
    };
    RtOutcome::Normal {
        reason: format!("granted {claimed:?}, but the kernel reports {actual}"),
    }
}

/// The OS thread id as a plain `i32`, so callers outside `cfg(linux)`
/// code never name a `libc` type.
pub(crate) fn current_thread_id() -> i32 {
    unsafe { libc::syscall(libc::SYS_gettid) as i32 }
}

/// Whether the calling thread is `SCHED_FIFO` or `SCHED_RR` right now
/// (a `SIGXCPU` demotion turns it into `SCHED_OTHER`).
// In a test build only the plugin host child calls this one, and nothing the next.
#[cfg_attr(test, allow(dead_code))]
pub(crate) fn current_thread_is_realtime() -> bool {
    is_realtime_policy(scheduling_policy(0))
}

/// Puts the calling thread back to `SCHED_OTHER`; always allowed, as it
/// only lowers the priority.
#[cfg_attr(test, allow(dead_code))]
pub(crate) fn demote_current_thread_os() {
    let param = libc::sched_param { sched_priority: 0 };
    unsafe { libc::sched_setscheduler(0, libc::SCHED_OTHER, &param) };
}

/// Pins the calling thread to one CPU, for tests that need two threads
/// to share a core.
#[cfg(test)]
pub(crate) fn pin_current_thread_to(cpu: usize) {
    unsafe {
        let mut set: libc::cpu_set_t = std::mem::zeroed();
        libc::CPU_SET(cpu, &mut set);
        let rc = libc::sched_setaffinity(0, std::mem::size_of::<libc::cpu_set_t>(), &set);
        assert_eq!(
            rc,
            0,
            "sched_setaffinity: {}",
            std::io::Error::last_os_error()
        );
    }
}

/// The CPU the calling thread runs on right now.
#[cfg(test)]
pub(crate) fn current_cpu() -> usize {
    unsafe { libc::sched_getcpu().max(0) as usize }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reported_grant_counts_only_if_the_kernel_confirms_it() {
        let rr = libc::SCHED_RR;
        let other = libc::SCHED_OTHER;
        assert_eq!(
            verify_outcome(RtOutcome::rtkit(10), rr, Some(0)),
            RtOutcome::rtkit(10)
        );
        assert_eq!(
            verify_outcome(RtOutcome::fifo(80), libc::SCHED_FIFO, Some(0)),
            RtOutcome::fifo(80)
        );
        assert!(matches!(
            verify_outcome(RtOutcome::rtkit(10), other, Some(0)),
            RtOutcome::Normal { .. }
        ));
        assert_eq!(
            verify_outcome(RtOutcome::RtkitNice(-10), other, Some(-10)),
            RtOutcome::RtkitNice(-10)
        );
        assert!(matches!(
            verify_outcome(RtOutcome::RtkitNice(-10), other, Some(0)),
            RtOutcome::Normal { .. }
        ));
        assert!(matches!(
            verify_outcome(RtOutcome::RtkitNice(-10), other, None),
            RtOutcome::Normal { .. }
        ));
        let refused = RtOutcome::Normal {
            reason: "refused".to_string(),
        };
        assert_eq!(verify_outcome(refused.clone(), other, Some(0)), refused);
    }

    #[test]
    fn only_pipewire_data_loop_threads_are_picked() {
        let tasks = [
            (10, "slimphonic\n"),
            (11, "pw-data-loop\n"),
            (12, "alsa-pipewire\n"),
            (13, "cpal_alsa_out\n"),
            (14, "pw-data-loop"),
            (15, "pw-data-loop-2\n"),
        ];
        let tasks = tasks.map(|(tid, comm)| (tid, comm.to_string()));
        assert_eq!(pipewire_data_loop_tids(&tasks), vec![11, 14]);
    }

    #[test]
    fn rttime_limit_is_only_ever_lowered() {
        assert_eq!(rttime_limits(u64::MAX, 200_000), (150_000, 200_000));
        assert_eq!(rttime_limits(100_000, 200_000), (75_000, 100_000));
    }

    /// Manual: needs a working rtkit (or rtprio). A real-time thread that
    /// spins past the soft limit must be demoted, not kill the process;
    /// a second one afterwards too (the handler restores the soft limit
    /// the kernel raised).
    #[test]
    #[ignore]
    fn a_runaway_realtime_thread_is_demoted_not_killed() {
        init_process_limits();
        for round in 0..2 {
            let before = RT_TIME_EXCEEDED.load(Ordering::Relaxed);
            let policy = std::thread::spawn(|| {
                request_and_verify_unguarded(current_thread_id(), "audio worker", 80, 10);
                assert!(
                    is_realtime_policy(scheduling_policy(0)),
                    "the test thread must get real-time priority for this test to mean anything"
                );
                let start = std::time::Instant::now();
                while start.elapsed() < std::time::Duration::from_millis(300) {
                    std::hint::spin_loop();
                }
                scheduling_policy(0)
            })
            .join()
            .unwrap();
            assert!(
                RT_TIME_EXCEEDED.load(Ordering::Relaxed) > before,
                "round {round}"
            );
            assert_eq!(policy, libc::SCHED_OTHER, "round {round}");
        }
    }

    #[test]
    fn rtkit_requests_are_clamped_to_its_advertised_limits() {
        let limits = RtkitLimits::FALLBACK;
        assert_eq!(clamp_rtkit_priority(10, &limits), 10);
        assert_eq!(clamp_rtkit_priority(50, &limits), 20);
        assert_eq!(clamp_rtkit_nice(-10, &limits), -10);
        assert_eq!(clamp_rtkit_nice(-20, &limits), -15);

        let strict = RtkitLimits {
            max_realtime_priority: 5,
            min_nice_level: -5,
            ..limits
        };
        assert_eq!(clamp_rtkit_priority(10, &strict), 5);
        assert_eq!(clamp_rtkit_nice(-10, &strict), -5);

        let broken = RtkitLimits {
            max_realtime_priority: 0,
            ..limits
        };
        assert_eq!(clamp_rtkit_priority(10, &broken), 1);
    }
}
