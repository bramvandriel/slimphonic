//! The MIDI clock sender's two OS calls. It must wake within a sub-100 µs
//! error budget on Linux, so it sleeps to an absolute deadline on
//! `platform::clock`'s clock: a relative sleep would add the time spent
//! between reading the clock and sleeping to every tick.

/// Linux's default 50 µs timer slack is most of this thread's error
/// budget; 1 ns asks for the timer as precise as the kernel can make it.
/// Returns whether the request was accepted.
#[cfg(target_os = "linux")]
pub(crate) fn set_timer_slack_ns(ns: u64) -> bool {
    // SAFETY: PR_SET_TIMERSLACK takes a plain integer and only affects
    // the calling thread.
    unsafe { libc::prctl(libc::PR_SET_TIMERSLACK, ns as libc::c_ulong) == 0 }
}

/// Sleeps until `CLOCK_MONOTONIC` (`live_events::now_ns`'s clock) reads
/// `deadline_ns`, retrying if a signal interrupts.
#[cfg(target_os = "linux")]
pub(crate) fn until_monotonic_ns(deadline_ns: u64) {
    let ts = libc::timespec {
        tv_sec: (deadline_ns / 1_000_000_000) as libc::time_t,
        tv_nsec: (deadline_ns % 1_000_000_000) as libc::c_long,
    };
    // SAFETY: a valid timespec; a null remainder is allowed with
    // TIMER_ABSTIME.
    while unsafe {
        libc::clock_nanosleep(
            libc::CLOCK_MONOTONIC,
            libc::TIMER_ABSTIME,
            &ts,
            std::ptr::null_mut(),
        )
    } == libc::EINTR
    {}
}

/// Windows has no per-thread slack. Accepted means `until_monotonic_ns`
/// sleeps finer than the default 15.6 ms tick: `thread::sleep` waits on a
/// high-resolution timer where Windows has one, and an older Windows gets a
/// 1 ms tick for the whole process instead.
#[cfg(windows)]
pub(crate) fn set_timer_slack_ns(_ns: u64) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Media::{timeBeginPeriod, TIMERR_NOERROR};
    use windows_sys::Win32::System::Threading::{
        CreateWaitableTimerExW, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS,
    };
    static PRECISE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    // SAFETY: an unnamed timer with default security, closed right away.
    *PRECISE.get_or_init(|| unsafe {
        let timer = CreateWaitableTimerExW(
            std::ptr::null(),
            std::ptr::null(),
            CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
            TIMER_ALL_ACCESS,
        );
        if timer.is_null() {
            // Never ended: a sender can start again at any time, and Windows
            // drops the request with the process.
            return timeBeginPeriod(1) == TIMERR_NOERROR;
        }
        CloseHandle(timer);
        true
    })
}

/// There is no per-thread slack elsewhere; the request is declined.
#[cfg(not(any(target_os = "linux", windows)))]
pub(crate) fn set_timer_slack_ns(_ns: u64) -> bool {
    false
}

/// Sleeps until `platform::clock` reads `deadline_ns`, again when woken
/// early. On Windows `thread::sleep` is itself a high-resolution waitable
/// timer, so there is none here.
#[cfg(not(target_os = "linux"))]
pub(crate) fn until_monotonic_ns(deadline_ns: u64) {
    loop {
        let wait = deadline_ns.saturating_sub(super::clock::now_ns());
        if wait == 0 {
            return;
        }
        std::thread::sleep(std::time::Duration::from_nanos(wait));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn until_monotonic_returns_no_earlier_than_the_deadline() {
        let deadline = super::super::clock::now_ns() + 2_000_000;
        until_monotonic_ns(deadline);
        assert!(super::super::clock::now_ns() >= deadline);
    }

    #[test]
    fn set_timer_slack_is_accepted_on_linux_and_windows_only() {
        let accepted = cfg!(any(target_os = "linux", windows));
        assert_eq!(set_timer_slack_ns(1), accepted);
    }
}
