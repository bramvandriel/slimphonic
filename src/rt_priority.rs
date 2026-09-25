//! Real-time scheduling for the threads that render audio: the cpal
//! callback thread, the `clap.thread-pool` workers and the input capture
//! thread. Also the per-thread FPU denormal mode those same threads set.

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
        raise_thread_priority_sync(tid, "Audio thread");
    });
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn raise_audio_thread_priority_async(_tid_rx: std::sync::mpsc::Receiver<i32>) {}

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

/// `requested` capped at rtkit's `MaxRealtimePriority` (and never below
/// 1, the lowest real-time priority).
pub(crate) fn clamp_rtkit_priority(requested: u32, limits: &RtkitLimits) -> u32 {
    requested.min(limits.max_realtime_priority.max(1) as u32)
}

/// `requested` raised to rtkit's `MinNiceLevel` if it asks for more.
pub(crate) fn clamp_rtkit_nice(requested: i32, limits: &RtkitLimits) -> i32 {
    requested.max(limits.min_nice_level)
}

/// The escalation itself, shared with the thread-pool workers (which
/// would otherwise be a priority inversion for the audio thread waiting
/// on them). `label` is for the log line. Runs on a helper thread, never
/// the audio thread, so logging each failed tier's reason is fine.
#[cfg(target_os = "linux")]
pub(crate) fn raise_thread_priority_sync(tid: i32, label: &str) {
    let param = libc::sched_param {
        sched_priority: FIFO_PRIORITY,
    };
    if unsafe { libc::sched_setscheduler(tid as libc::pid_t, libc::SCHED_FIFO, &param) } == 0 {
        eprintln!("{label}: running at SCHED_FIFO real-time priority {FIFO_PRIORITY}");
        return;
    }
    let fifo_error = std::io::Error::last_os_error();

    let conn = match zbus::blocking::Connection::system() {
        Ok(conn) => conn,
        Err(e) => {
            eprintln!(
                "{label}: staying at normal priority (SCHED_FIFO: {fifo_error}; \
                 no D-Bus system bus for RealtimeKit: {e})"
            );
            return;
        }
    };
    let limits = rtkit_limits(&conn);
    let pid = std::process::id() as u64;
    let tid = tid as u64;

    let priority = clamp_rtkit_priority(RTKIT_PRIORITY, &limits);
    let realtime = conn.call_method(
        Some(RTKIT_DEST),
        RTKIT_PATH,
        Some(RTKIT_DEST),
        "MakeThreadRealtimeWithPID",
        &(pid, tid, priority),
    );
    let realtime_error = match realtime {
        Ok(_) => {
            eprintln!("{label}: running at real-time priority {priority} (via RealtimeKit)");
            return;
        }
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
        Ok(_) => eprintln!(
            "{label}: raised to niceness {nice} (via RealtimeKit), not real-time \
             (SCHED_FIFO: {fifo_error}; RealtimeKit real-time: {realtime_error})"
        ),
        Err(nice_error) => eprintln!(
            "{label}: staying at normal priority (SCHED_FIFO: {fifo_error}; \
             RealtimeKit real-time: {realtime_error}; RealtimeKit nice: {nice_error})"
        ),
    }
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn raise_thread_priority_sync(_tid: i32, _label: &str) {}

/// Puts the calling thread's FPU into flush-to-zero / denormals-are-zero
/// mode. Denormal (subnormal) floats are handled in microcode, tens of
/// times slower than normal ones, and a decaying filter/reverb tail
/// reaches them naturally once input stops — the classic "CPU spikes
/// after Stop" glitch. The bundled DSP crates flush their own state, but
/// third-party plugins and the C TriadicSynth don't necessarily; setting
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
