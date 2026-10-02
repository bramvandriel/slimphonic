//! Real-time scheduling for the threads that render audio: the cpal
//! callback thread, the `clap.thread-pool` workers and the input capture
//! thread. Also the per-thread FPU denormal mode those same threads set.

use crate::lock::LockIgnorePoison;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Mutex;

/// What a thread actually ended up with, verified against the kernel
/// after the request (see `verify_outcome`), never just the reply.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum RtOutcome {
    /// `SCHED_FIFO` set directly, at this priority.
    Fifo(i32),
    /// Real-time via RealtimeKit, at this priority.
    RtkitRealtime(i32),
    /// Not real-time; RealtimeKit only granted this nice level.
    RtkitNice(i32),
    Normal {
        reason: String,
    },
}

impl RtOutcome {
    pub(crate) fn is_realtime(&self) -> bool {
        matches!(self, RtOutcome::Fifo(_) | RtOutcome::RtkitRealtime(_))
    }

    /// The compact form the Audio popup's "Real-time priority" row shows.
    pub(crate) fn short_label(&self) -> String {
        match self {
            RtOutcome::Fifo(n) => format!("RT {n} (FIFO)"),
            RtOutcome::RtkitRealtime(n) => format!("RT {n} (RealtimeKit)"),
            RtOutcome::RtkitNice(n) => format!("nice {n}"),
            RtOutcome::Normal { .. } => "normal".to_string(),
        }
    }

    /// The log-line wording, after "<role>: ".
    fn describe(&self) -> String {
        match self {
            RtOutcome::Fifo(n) => format!("running at SCHED_FIFO real-time priority {n}"),
            RtOutcome::RtkitRealtime(n) => {
                format!("running at real-time priority {n} (via RealtimeKit)")
            }
            RtOutcome::RtkitNice(n) => {
                format!("raised to niceness {n} (via RealtimeKit), not real-time")
            }
            RtOutcome::Normal { reason } => format!("staying at normal priority ({reason})"),
        }
    }
}

/// Which kind of audio-rendering thread asked, for the status registry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RtRole {
    AudioCallback,
    PoolWorker,
    InputCapture,
    /// The audio backend's own thread inside our process (PipeWire's
    /// client data loop, see `PIPEWIRE_DATA_LOOP_COMM`).
    BackendThread,
}

impl RtRole {
    fn label(self) -> &'static str {
        match self {
            RtRole::AudioCallback => "Audio thread",
            RtRole::PoolWorker => "clap.thread-pool worker",
            RtRole::InputCapture => "audio input capture",
            RtRole::BackendThread => "PipeWire data loop",
        }
    }

    /// The (`SCHED_FIFO`, RealtimeKit) priority to ask for.
    fn requested_priority(self) -> (i32, u32) {
        match self {
            RtRole::BackendThread => (
                PIPEWIRE_DATA_LOOP_PRIORITY as i32,
                PIPEWIRE_DATA_LOOP_PRIORITY,
            ),
            _ => (FIFO_PRIORITY, RTKIT_PRIORITY),
        }
    }
}

/// What every audio-rendering thread got, for the GUI (`rt_status`).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct RtStatus {
    /// The current callback thread's outcome, overwritten on every stream
    /// (re)build.
    pub audio_callback: Option<RtOutcome>,
    /// PipeWire's client data loop in this process, as of the latest
    /// stream (re)build; `None` without one (plain ALSA, JACK). The worst
    /// outcome if there are several.
    pub backend_thread: Option<RtOutcome>,
    /// Live `clap.thread-pool` workers that are real-time, out of all.
    pub pool_workers_ok: u32,
    pub pool_workers_total: u32,
    /// Live input capture threads (one per capture device) that are
    /// real-time, out of all: every one's outcome counts, so one that
    /// RealtimeKit refused (a burst of connects) can't hide behind
    /// another.
    pub input_captures_ok: u32,
    pub input_captures_total: u32,
    /// `RT_TIME_EXCEEDED` at the time of the snapshot.
    pub rt_time_exceeded: u32,
}

impl RtStatus {
    /// The Audio popup's "Real-time priority" row: `audio: <outcome> ·
    /// pipewire: <outcome> · plugin workers: <ok>/<total> · inputs:
    /// <ok>/<total>`, the pipewire and inputs parts only while such a
    /// thread exists, `…` for a not-yet-known outcome.
    pub(crate) fn summary(&self) -> String {
        let label =
            |o: &Option<RtOutcome>| o.as_ref().map_or("…".to_string(), |o| o.short_label());
        let mut text = format!("audio: {}", label(&self.audio_callback));
        if self.backend_thread.is_some() {
            text.push_str(&format!(" · pipewire: {}", label(&self.backend_thread)));
        }
        text.push_str(&format!(
            " · plugin workers: {}/{}",
            self.pool_workers_ok, self.pool_workers_total
        ));
        if self.input_captures_total > 0 {
            text.push_str(&format!(
                " · inputs: {}/{}",
                self.input_captures_ok, self.input_captures_total
            ));
        }
        text
    }
}

/// `RtStatus` plus the bookkeeping behind its live counts.
#[derive(Default)]
struct Registry {
    status: RtStatus,
}

impl Registry {
    fn record(&mut self, role: RtRole, outcome: &RtOutcome) {
        match role {
            RtRole::AudioCallback => self.status.audio_callback = Some(outcome.clone()),
            RtRole::PoolWorker => {
                self.status.pool_workers_total += 1;
                self.status.pool_workers_ok += outcome.is_realtime() as u32;
            }
            RtRole::InputCapture => {
                self.status.input_captures_total += 1;
                self.status.input_captures_ok += outcome.is_realtime() as u32;
            }
            // Keep the worst of one scan's threads (`clear_backend_threads`
            // starts each scan).
            RtRole::BackendThread => {
                let keep_current = self
                    .status
                    .backend_thread
                    .as_ref()
                    .is_some_and(|current| !current.is_realtime());
                if !keep_current {
                    self.status.backend_thread = Some(outcome.clone());
                }
            }
        }
    }

    /// Undoes `record` when a pool worker or capture thread ends.
    fn unrecord(&mut self, role: RtRole, was_realtime: bool) {
        match role {
            RtRole::AudioCallback | RtRole::BackendThread => {}
            RtRole::PoolWorker => {
                self.status.pool_workers_total = self.status.pool_workers_total.saturating_sub(1);
                if was_realtime {
                    self.status.pool_workers_ok = self.status.pool_workers_ok.saturating_sub(1);
                }
            }
            RtRole::InputCapture => {
                self.status.input_captures_total =
                    self.status.input_captures_total.saturating_sub(1);
                if was_realtime {
                    self.status.input_captures_ok = self.status.input_captures_ok.saturating_sub(1);
                }
            }
        }
    }
}

/// Written only by the non-real-time helper threads that request
/// priority (and by pool/capture threads as they start and end, before
/// and after their real-time work), read by the GUI. Never touched by
/// the audio callback itself, so a plain `Mutex` is fine.
static RT_STATUS: Mutex<Registry> = Mutex::new(Registry {
    status: RtStatus {
        audio_callback: None,
        backend_thread: None,
        pool_workers_ok: 0,
        pool_workers_total: 0,
        input_captures_ok: 0,
        input_captures_total: 0,
        rt_time_exceeded: 0,
    },
});

/// A snapshot of what every audio-rendering thread got.
pub(crate) fn rt_status() -> RtStatus {
    let mut status = RT_STATUS.lock_ignore_poison().status.clone();
    status.rt_time_exceeded = RT_TIME_EXCEEDED.load(Ordering::Relaxed);
    status
}

/// Held by a pool worker or input capture thread for its lifetime, so
/// `RtStatus` counts only threads that still exist.
#[must_use = "dropping it immediately unregisters the thread"]
pub(crate) struct RtRegistration {
    role: RtRole,
    was_realtime: bool,
}

impl Drop for RtRegistration {
    fn drop(&mut self) {
        RT_STATUS
            .lock_ignore_poison()
            .unrecord(self.role, self.was_realtime);
    }
}

/// Raises the calling thread (a pool worker or an input capture thread)
/// and registers it until the returned guard drops.
pub(crate) fn raise_current_thread_priority(role: RtRole) -> RtRegistration {
    let outcome = raise_thread_priority_sync(current_thread_id(), role);
    RtRegistration {
        role,
        was_realtime: outcome.is_realtime(),
    }
}

/// Raises the audio thread to real-time scheduling, on a helper thread:
/// cpal owns the callback thread (its id arrives via `tid_rx` on the
/// first callback) and the RealtimeKit D-Bus round trip below has no
/// bounded latency, so it must not run inside a callback.
///
/// Three tiers: `SCHED_FIFO` directly (needs `CAP_SYS_NICE` or an
/// `RLIMIT_RTPRIO` grant), then RealtimeKit `MakeThreadRealtimeWithPID` (the
/// standard unprivileged path PipeWire/PulseAudio/JACK use), then
/// RealtimeKit's nice-level grant. All failing is fine — `SCHED_OTHER`
/// works, just with less headroom.
///
/// `mlockall` was tried and removed: it is process-wide and pinned
/// Mesa's shader mappings for a plugin's GPU GUI (Vital), crashing it.
#[cfg(target_os = "linux")]
pub(crate) fn raise_audio_thread_priority_async(tid_rx: std::sync::mpsc::Receiver<i32>) {
    std::thread::spawn(move || {
        let Ok(tid) = tid_rx.recv() else { return };
        raise_thread_priority_sync(tid, RtRole::AudioCallback);
        // The stream is running by now, so the backend's threads exist.
        raise_pipewire_data_loops();
    });
}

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

/// What PipeWire intends for its data loop: module-rt's default
/// `rt.prio`. Above our own callback, as the loop that drives it should
/// be; RealtimeKit requests are clamped to its `MaxRealtimePriority`.
const PIPEWIRE_DATA_LOOP_PRIORITY: u32 = 83;

/// The thread ids among `(tid, comm)` pairs that are PipeWire data loops
/// (`comm` as read from `/proc`, trailing newline included or not).
fn pipewire_data_loop_tids(tasks: &[(i32, String)]) -> Vec<i32> {
    tasks
        .iter()
        .filter(|(_, comm)| comm.trim_end() == PIPEWIRE_DATA_LOOP_COMM)
        .map(|(tid, _)| *tid)
        .collect()
}

/// Finds this process's PipeWire data-loop threads (`/proc/self/task/*/
/// comm`) and raises each one that isn't real-time yet, recording them as
/// `RtRole::BackendThread`. One already real-time (module-rt did work) is
/// recorded as found, without another RealtimeKit request.
#[cfg(target_os = "linux")]
fn raise_pipewire_data_loops() {
    RT_STATUS.lock_ignore_poison().status.backend_thread = None;
    let Ok(dir) = std::fs::read_dir("/proc/self/task") else {
        return;
    };
    let tasks: Vec<(i32, String)> = dir
        .flatten()
        .filter_map(|entry| {
            let tid = entry.file_name().to_str()?.parse().ok()?;
            let comm = std::fs::read_to_string(entry.path().join("comm")).ok()?;
            Some((tid, comm))
        })
        .collect();
    for tid in pipewire_data_loop_tids(&tasks) {
        match already_realtime(tid) {
            Some(outcome) => {
                let priority = match outcome {
                    RtOutcome::Fifo(n) | RtOutcome::RtkitRealtime(n) => n,
                    _ => 0,
                };
                eprintln!(
                    "{}: already real-time (priority {priority})",
                    RtRole::BackendThread.label()
                );
                RT_STATUS
                    .lock_ignore_poison()
                    .record(RtRole::BackendThread, &outcome);
            }
            None => {
                raise_thread_priority_sync(tid, RtRole::BackendThread);
            }
        }
    }
}

/// `tid`'s current real-time outcome if it already is real-time (`RR` is
/// what RealtimeKit grants, so it reads as `RtkitRealtime`).
#[cfg(target_os = "linux")]
fn already_realtime(tid: i32) -> Option<RtOutcome> {
    let policy = scheduling_policy(tid);
    if !is_realtime_policy(policy) {
        return None;
    }
    let mut param = libc::sched_param { sched_priority: 0 };
    unsafe { libc::sched_getparam(tid, &mut param) };
    Some(if policy == libc::SCHED_FIFO {
        RtOutcome::Fifo(param.sched_priority)
    } else {
        RtOutcome::RtkitRealtime(param.sched_priority)
    })
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn raise_audio_thread_priority_async(_tid_rx: std::sync::mpsc::Receiver<i32>) {}

/// The escalation itself, shared with the thread-pool workers (which
/// would otherwise be a priority inversion for the audio thread waiting
/// on them) and the input capture threads. Requests, then verifies the
/// result against the kernel, logs it and records it in `RT_STATUS`.
/// Runs on a helper thread (or the pool/capture thread before its
/// real-time work starts), never the audio callback, so the D-Bus round
/// trips and logging are fine.
///
/// The single entry point, so the only place requests are skipped (see
/// `realtime_disabled`): the thread is then recorded as `Normal` with
/// the reason, exactly like a refused request.
fn raise_thread_priority_sync(tid: i32, role: RtRole) -> RtOutcome {
    let outcome = match realtime_disabled() {
        Some(reason) => RtOutcome::Normal {
            reason: reason.to_string(),
        },
        None => request_and_verify_unguarded(tid, role),
    };
    eprintln!("{}: {}", role.label(), outcome.describe());
    RT_STATUS.lock_ignore_poison().record(role, &outcome);
    outcome
}

/// Why priority requests are skipped entirely, if they are:
/// - in a test build: the `thread_pool` tests (and any test loading a
///   plugin that uses `clap.thread-pool`) spawn many workers, and one
///   `cargo test` run would otherwise use up the user's whole RealtimeKit
///   allowance (25 actions per 20 s per user by default), leaving their
///   other audio apps, PipeWire clients included, without real-time
///   priority for a while;
/// - with `SLIMPHONIC_NO_REALTIME` set to anything but empty or `0`
///   (read once), so the "not real-time" warning path can be tried on a
///   machine where real-time works.
fn realtime_disabled() -> Option<&'static str> {
    if cfg!(test) {
        return Some("test build");
    }
    static DISABLED_BY_ENV: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let disabled = *DISABLED_BY_ENV.get_or_init(|| {
        std::env::var_os("SLIMPHONIC_NO_REALTIME").is_some_and(|v| !v.is_empty() && v != "0")
    });
    disabled.then_some("disabled by SLIMPHONIC_NO_REALTIME")
}

/// Requests priority and verifies what the kernel actually granted, with
/// no `realtime_disabled` check and without recording it. Only
/// `raise_thread_priority_sync` and the manual `#[ignore]` rtkit test
/// (its bypass of the test-build guard) call it.
fn request_and_verify_unguarded(tid: i32, role: RtRole) -> RtOutcome {
    let claimed = request_priority(tid, role);
    verify_thread_outcome(tid, claimed)
}

/// Direct `SCHED_FIFO` priority. Only reachable with `CAP_SYS_NICE` or an
/// `RLIMIT_RTPRIO` grant, so it can sit well above RealtimeKit's cap.
const FIFO_PRIORITY: i32 = 80;
/// RealtimeKit priority: below PipeWire's own real-time threads, the
/// usual arrangement for a client. Clamped to rtkit's
/// `MaxRealtimePriority` before asking.
const RTKIT_PRIORITY: u32 = 10;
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

/// Reads rtkit's limits once per process. Every thread that asks for
/// priority (the audio thread's helper plus each pool worker, possibly
/// at the same time) shares the one result; concurrent first callers
/// just wait on the `OnceLock` for the single set of D-Bus reads.
#[cfg(target_os = "linux")]
fn rtkit_limits(conn: &zbus::blocking::Connection) -> RtkitLimits {
    static LIMITS: std::sync::OnceLock<RtkitLimits> = std::sync::OnceLock::new();
    *LIMITS.get_or_init(|| read_rtkit_limits(conn))
}

#[cfg(target_os = "linux")]
fn read_rtkit_limits(conn: &zbus::blocking::Connection) -> RtkitLimits {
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
#[cfg(target_os = "linux")]
fn rtkit_property<T>(conn: &zbus::blocking::Connection, name: &str) -> Option<T>
where
    T: TryFrom<zbus::zvariant::OwnedValue>,
    T::Error: std::fmt::Display,
{
    let result = conn
        .call_method(
            Some(RTKIT_DEST),
            RTKIT_PATH,
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &(RTKIT_DEST, name),
        )
        .and_then(|reply| reply.body().deserialize::<zbus::zvariant::OwnedValue>())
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
#[cfg(target_os = "linux")]
pub(crate) fn init_process_limits() {
    static DONE: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    DONE.get_or_init(|| {
        let rttime_max = match zbus::blocking::Connection::system() {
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

#[cfg(not(target_os = "linux"))]
pub(crate) fn init_process_limits() {}

/// The (soft, hard) `RLIMIT_RTTIME` pair, in µs, given the current hard
/// limit and rtkit's `RTTimeUSecMax`. `RLIM_INFINITY` is `u64::MAX`, so
/// the `min` also covers "unlimited".
fn rttime_limits(current_hard: u64, rttime_usec_max: u64) -> (u64, u64) {
    let hard = current_hard.min(rttime_usec_max);
    (hard * 3 / 4, hard)
}

/// Lowers `RLIMIT_RTTIME` to our soft/hard pair; a no-op before
/// `init_process_limits` has run (tests, or no audio engine).
#[cfg(target_os = "linux")]
fn reapply_rttime_limit() {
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

/// `tid`'s scheduling policy (`0` = the calling thread), without the
/// `SCHED_RESET_ON_FORK` flag rtkit sets on the threads it promotes.
/// Async-signal-safe: one syscall.
#[cfg(target_os = "linux")]
fn scheduling_policy(tid: libc::pid_t) -> libc::c_int {
    unsafe { libc::sched_getscheduler(tid) & !libc::SCHED_RESET_ON_FORK }
}

#[cfg(target_os = "linux")]
fn is_realtime_policy(policy: libc::c_int) -> bool {
    policy == libc::SCHED_FIFO || policy == libc::SCHED_RR
}

#[cfg(target_os = "linux")]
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

/// The three tiers, as the kernel/RealtimeKit replied, at `role`'s
/// priority. When real-time is refused and only the nice tier succeeds,
/// logs why real-time failed (the returned `RtkitNice` has no room for it).
#[cfg(target_os = "linux")]
fn request_priority(tid: i32, role: RtRole) -> RtOutcome {
    reapply_rttime_limit();
    let label = role.label();
    let (fifo_priority, rtkit_priority) = role.requested_priority();
    let param = libc::sched_param {
        sched_priority: fifo_priority,
    };
    if unsafe { libc::sched_setscheduler(tid as libc::pid_t, libc::SCHED_FIFO, &param) } == 0 {
        return RtOutcome::Fifo(fifo_priority);
    }
    let fifo_error = std::io::Error::last_os_error();

    let conn = match zbus::blocking::Connection::system() {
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
    let realtime = conn.call_method(
        Some(RTKIT_DEST),
        RTKIT_PATH,
        Some(RTKIT_DEST),
        "MakeThreadRealtimeWithPID",
        &(pid, tid, priority),
    );
    let realtime_error = match realtime {
        Ok(_) => return RtOutcome::RtkitRealtime(priority as i32),
        Err(e) => e,
    };

    let nice = clamp_rtkit_nice(RTKIT_NICE, &limits);
    let high_priority = conn.call_method(
        Some(RTKIT_DEST),
        RTKIT_PATH,
        Some(RTKIT_DEST),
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

#[cfg(not(target_os = "linux"))]
fn request_priority(_tid: i32, _role: RtRole) -> RtOutcome {
    RtOutcome::Normal {
        reason: "real-time scheduling is only implemented on Linux".to_string(),
    }
}

/// Reads back what `tid` really runs at and checks it against `claimed`.
#[cfg(target_os = "linux")]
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

#[cfg(not(target_os = "linux"))]
fn verify_thread_outcome(_tid: i32, claimed: RtOutcome) -> RtOutcome {
    claimed
}

/// `claimed` if the thread's actual scheduling `policy` (without
/// `SCHED_RESET_ON_FORK`) and `nice` level (`None` = unreadable) bear it
/// out, otherwise `Normal` saying what the kernel reports instead. A
/// reply is not proof: a grant can be undone, or refer to another thread.
#[cfg(target_os = "linux")]
fn verify_outcome(claimed: RtOutcome, policy: i32, nice: Option<i32>) -> RtOutcome {
    let confirmed = match &claimed {
        RtOutcome::Fifo(_) | RtOutcome::RtkitRealtime(_) => is_realtime_policy(policy),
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

/// Puts the calling thread's FPU into flush-to-zero / denormals-are-zero
/// mode. Denormal (subnormal) floats are handled in microcode, tens of
/// times slower than normal ones, and a decaying filter/reverb tail
/// reaches them naturally once input stops — the classic "CPU spikes
/// after Stop" glitch. The bundled DSP crates flush their own state, but
/// third-party plugins and the TriadicSynth don't necessarily; setting
/// the mode on the audio thread (and every thread-pool worker) covers
/// everything, the same way JUCE's `ScopedNoDenormals` and most hosts do.
/// A no-op on architectures without the flag.
pub(crate) fn enable_flush_denormals() {
    #[cfg(target_arch = "x86_64")]
    unsafe {
        // MXCSR bit 15 = FTZ, bit 6 = DAZ.
        let mut csr: u32 = 0;
        std::arch::asm!("stmxcsr [{0}]", in(reg) &mut csr, options(nostack, preserves_flags));
        csr |= 0x8040;
        std::arch::asm!("ldmxcsr [{0}]", in(reg) &csr, options(nostack, preserves_flags));
    }
    #[cfg(target_arch = "aarch64")]
    unsafe {
        // FPCR bit 24 = FZ (flush-to-zero, covers both directions).
        let mut fpcr: u64;
        std::arch::asm!("mrs {0}, fpcr", out(reg) fpcr, options(nomem, nostack, preserves_flags));
        fpcr |= 1 << 24;
        std::arch::asm!("msr fpcr, {0}", in(reg) fpcr, options(nomem, nostack, preserves_flags));
    }
}

/// The OS thread id as a plain `i32`, so callers outside `cfg(linux)`
/// code never name a `libc` type.
#[cfg(target_os = "linux")]
pub(crate) fn current_thread_id() -> i32 {
    unsafe { libc::syscall(libc::SYS_gettid) as i32 }
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn current_thread_id() -> i32 {
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reported_grant_counts_only_if_the_kernel_confirms_it() {
        let rr = libc::SCHED_RR;
        let other = libc::SCHED_OTHER;
        assert_eq!(
            verify_outcome(RtOutcome::RtkitRealtime(10), rr, Some(0)),
            RtOutcome::RtkitRealtime(10)
        );
        assert_eq!(
            verify_outcome(RtOutcome::Fifo(80), libc::SCHED_FIFO, Some(0)),
            RtOutcome::Fifo(80)
        );
        assert!(matches!(
            verify_outcome(RtOutcome::RtkitRealtime(10), other, Some(0)),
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
    fn status_row_formats_each_outcome_and_omits_a_missing_input() {
        let mut status = RtStatus {
            pool_workers_ok: 3,
            pool_workers_total: 4,
            ..RtStatus::default()
        };
        assert_eq!(status.summary(), "audio: … · plugin workers: 3/4");
        status.audio_callback = Some(RtOutcome::RtkitRealtime(10));
        assert_eq!(
            status.summary(),
            "audio: RT 10 (RealtimeKit) · plugin workers: 3/4"
        );
        status.audio_callback = Some(RtOutcome::Fifo(80));
        status.input_captures_ok = 1;
        status.input_captures_total = 2;
        assert_eq!(
            status.summary(),
            "audio: RT 80 (FIFO) · plugin workers: 3/4 · inputs: 1/2"
        );
        status.audio_callback = Some(RtOutcome::Normal {
            reason: "x".to_string(),
        });
        assert!(status.summary().starts_with("audio: normal ·"));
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
    fn backend_status_keeps_the_worst_thread_of_a_scan() {
        let mut registry = Registry::default();
        let normal = RtOutcome::Normal {
            reason: "x".to_string(),
        };
        registry.record(RtRole::BackendThread, &RtOutcome::RtkitRealtime(20));
        registry.record(RtRole::BackendThread, &normal);
        registry.record(RtRole::BackendThread, &RtOutcome::RtkitRealtime(20));
        assert_eq!(registry.status.backend_thread, Some(normal));
        assert_eq!(
            RtStatus {
                audio_callback: Some(RtOutcome::RtkitRealtime(10)),
                backend_thread: Some(RtOutcome::RtkitRealtime(20)),
                ..RtStatus::default()
            }
            .summary(),
            "audio: RT 10 (RealtimeKit) · pipewire: RT 20 (RealtimeKit) · plugin workers: 0/0"
        );
    }

    #[test]
    fn registry_counts_only_live_workers_and_capture_threads() {
        let mut registry = Registry::default();
        let normal = RtOutcome::Normal {
            reason: "x".to_string(),
        };

        registry.record(RtRole::AudioCallback, &normal);
        registry.record(RtRole::AudioCallback, &RtOutcome::RtkitRealtime(10));
        assert_eq!(
            registry.status.audio_callback,
            Some(RtOutcome::RtkitRealtime(10)),
            "a stream rebuild overwrites the callback's outcome"
        );

        registry.record(RtRole::PoolWorker, &RtOutcome::RtkitRealtime(10));
        registry.record(RtRole::PoolWorker, &normal);
        assert_eq!(
            (
                registry.status.pool_workers_ok,
                registry.status.pool_workers_total
            ),
            (1, 2)
        );
        registry.unrecord(RtRole::PoolWorker, true);
        assert_eq!(
            (
                registry.status.pool_workers_ok,
                registry.status.pool_workers_total
            ),
            (0, 1)
        );

        // Every capture thread counts, not just the latest.
        registry.record(RtRole::InputCapture, &RtOutcome::Fifo(80));
        registry.record(RtRole::InputCapture, &normal);
        let inputs = |r: &Registry| (r.status.input_captures_ok, r.status.input_captures_total);
        assert_eq!(inputs(&registry), (1, 2));
        registry.unrecord(RtRole::InputCapture, true);
        assert_eq!(inputs(&registry), (0, 1));
        registry.unrecord(RtRole::InputCapture, false);
        assert_eq!(inputs(&registry), (0, 0));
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
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore]
    fn a_runaway_realtime_thread_is_demoted_not_killed() {
        init_process_limits();
        for round in 0..2 {
            let before = RT_TIME_EXCEEDED.load(Ordering::Relaxed);
            let policy = std::thread::spawn(|| {
                request_and_verify_unguarded(current_thread_id(), RtRole::PoolWorker);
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
    fn a_test_build_never_asks_for_real_time() {
        let outcome = std::thread::spawn(|| {
            raise_thread_priority_sync(current_thread_id(), RtRole::PoolWorker)
        })
        .join()
        .unwrap();
        assert_eq!(
            outcome,
            RtOutcome::Normal {
                reason: "test build".to_string()
            }
        );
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

    #[test]
    fn flush_denormals_makes_a_subnormal_product_exactly_zero() {
        enable_flush_denormals();
        let tiny = std::hint::black_box(f32::MIN_POSITIVE / 4.0);
        let product = std::hint::black_box(tiny) * std::hint::black_box(0.5);
        assert_eq!(
            product, 0.0,
            "with FTZ/DAZ on, a subnormal result must flush to exactly zero"
        );
    }
}
