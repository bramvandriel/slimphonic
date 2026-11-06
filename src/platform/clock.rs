//! The monotonic clock every live event and every block is stamped with.
//! Both stamps must come from this one clock, or an event would land at a
//! different point inside the block that delivers it (`live_events::LiveTiming`).

/// Nanoseconds on `CLOCK_MONOTONIC`, the clock `Instant` uses on Linux.
#[cfg(target_os = "linux")]
pub(crate) fn now_ns() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: a valid out-pointer; CLOCK_MONOTONIC always exists on Linux.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
}

/// Nanoseconds since the first call in this process, on `Instant`'s
/// monotonic clock.
#[cfg(not(target_os = "linux"))]
pub(crate) fn now_ns() -> u64 {
    use std::sync::OnceLock;
    use std::time::Instant;
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_nanos() as u64
}
