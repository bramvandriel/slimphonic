//! Real-time scheduling for the threads that render audio: the cpal
//! callback thread, the `clap.thread-pool` workers and the input capture
//! thread. Also the per-thread FPU denormal mode those same threads set.

/// Raises the audio thread to real-time scheduling, on a helper thread:
/// cpal owns the callback thread (its id arrives via `tid_rx` on the
/// first callback) and the RealtimeKit D-Bus round trip below has no
/// bounded latency, so it must not run inside a callback.
///
/// Three tiers: `SCHED_FIFO` directly (needs `CAP_SYS_NICE` or an
/// `RLIMIT_RTPRIO` grant), then RealtimeKit `MakeThreadRealtime` (the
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

/// The escalation itself, shared with the thread-pool workers (which
/// would otherwise be a priority inversion for the audio thread waiting
/// on them). `label` is for the log line.
#[cfg(target_os = "linux")]
pub(crate) fn raise_thread_priority_sync(tid: i32, label: &str) {
    let param = libc::sched_param { sched_priority: 80 };
    let sched_fifo_ok =
        unsafe { libc::sched_setscheduler(tid as libc::pid_t, libc::SCHED_FIFO, &param) == 0 };
    if sched_fifo_ok {
        eprintln!("{label}: running at SCHED_FIFO real-time priority 80");
        return;
    }

    let Ok(conn) = zbus::blocking::Connection::system() else {
        return;
    };
    let pid = std::process::id() as u64;
    // RealtimeKit caps real-time priority well below the kernel's 99;
    // 10 fits any usual policy.
    const RTKIT_PRIORITY: u32 = 10;
    let realtime = conn.call_method(
        Some("org.freedesktop.RealtimeKit1"),
        "/org/freedesktop/RealtimeKit1",
        Some("org.freedesktop.RealtimeKit1"),
        "MakeThreadRealtime",
        &(pid, tid as u64, RTKIT_PRIORITY),
    );
    if realtime.is_ok() {
        eprintln!("{label}: running at real-time priority {RTKIT_PRIORITY} (via RealtimeKit)");
        return;
    }

    const RTKIT_NICE: i32 = -10;
    let high_priority = conn.call_method(
        Some("org.freedesktop.RealtimeKit1"),
        "/org/freedesktop/RealtimeKit1",
        Some("org.freedesktop.RealtimeKit1"),
        "MakeThreadHighPriority",
        &(pid, tid as u64, RTKIT_NICE),
    );
    if high_priority.is_ok() {
        eprintln!("{label}: raised to niceness {RTKIT_NICE} (via RealtimeKit)");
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
