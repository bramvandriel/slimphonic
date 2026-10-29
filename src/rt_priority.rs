//! Real-time scheduling for the threads that render audio: the cpal
//! callback thread, the `clap.thread-pool` workers and the input capture
//! thread. Also the per-thread FPU denormal mode those same threads set.

use crate::lock::LockIgnorePoison;
use crate::platform::rt::{
    already_realtime, current_thread_id, pipewire_data_loop_tids_of_process,
    request_and_verify_unguarded, RtOutcome, RT_TIME_EXCEEDED,
};
use std::sync::atomic::Ordering;
use std::sync::Mutex;

/// Which kind of audio-rendering thread asked, for the status registry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RtRole {
    AudioCallback,
    AudioWorker,
    InputCapture,
    /// The audio backend's own thread inside our process (PipeWire's
    /// client data loop, see `PIPEWIRE_DATA_LOOP_COMM`).
    BackendThread,
}

impl RtRole {
    pub(crate) fn label(self) -> &'static str {
        match self {
            RtRole::AudioCallback => "Audio thread",
            RtRole::AudioWorker => "audio worker",
            RtRole::InputCapture => "audio input capture",
            RtRole::BackendThread => "PipeWire data loop",
        }
    }

    /// The (`SCHED_FIFO`, RealtimeKit) priority to ask for.
    pub(crate) fn requested_priority(self) -> (i32, u32) {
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
pub(crate) struct Registry {
    pub(crate) status: RtStatus,
}

impl Registry {
    pub(crate) fn record(&mut self, role: RtRole, outcome: &RtOutcome) {
        match role {
            RtRole::AudioCallback => self.status.audio_callback = Some(outcome.clone()),
            RtRole::AudioWorker => {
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
            RtRole::AudioWorker => {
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
pub(crate) static RT_STATUS: Mutex<Registry> = Mutex::new(Registry {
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
    outcome: RtOutcome,
}

impl RtRegistration {
    pub(crate) fn outcome(&self) -> &RtOutcome {
        &self.outcome
    }
}

impl Drop for RtRegistration {
    fn drop(&mut self) {
        RT_STATUS
            .lock_ignore_poison()
            .unrecord(self.role, self.outcome.is_realtime());
    }
}

/// Raises the calling thread (a pool worker or an input capture thread)
/// and registers it until the returned guard drops.
pub(crate) fn raise_current_thread_priority(role: RtRole) -> RtRegistration {
    let outcome = raise_thread_priority_sync(current_thread_id(), role);
    RtRegistration { role, outcome }
}

/// `raise_current_thread_priority`, except that a thread still real-time
/// from an earlier raise is only registered again: a stream rebuild makes
/// every pool worker rejoin, and asking RealtimeKit again each time would
/// spend its 25-actions-per-20-s allowance on threads that already have it.
pub(crate) fn keep_or_raise_current_thread_priority(role: RtRole) -> RtRegistration {
    match already_realtime(current_thread_id()) {
        Some(outcome) => {
            RT_STATUS.lock_ignore_poison().record(role, &outcome);
            RtRegistration { role, outcome }
        }
        None => raise_current_thread_priority(role),
    }
}

/// Raises the audio thread to real-time scheduling, on a helper thread:
/// cpal owns the callback thread (its id arrives via `tid_rx` on the
/// first callback) and the RealtimeKit D-Bus round trip has no bounded
/// latency, so it must not run inside a callback. The tiers are
/// `platform::rt`'s (`SCHED_FIFO`, RealtimeKit real-time, RealtimeKit
/// nice); all failing is fine, `SCHED_OTHER` works with less headroom.
pub(crate) fn raise_audio_thread_priority_async(tid_rx: std::sync::mpsc::Receiver<i32>) {
    std::thread::spawn(move || {
        let Ok(tid) = tid_rx.recv() else { return };
        raise_thread_priority_sync(tid, RtRole::AudioCallback);
        // The stream is running by now, so the backend's threads exist.
        raise_pipewire_data_loops();
    });
}

/// Raises each of this process's PipeWire data-loop threads that isn't
/// real-time yet, recording them as `RtRole::BackendThread`. PipeWire's
/// own `module-rt` is supposed to make them real-time, but on PipeWire
/// 1.0.5 with xdg-desktop-portal 1.20 the portal rejects its request
/// ("Could not get pidns") and the thread stays `SCHED_OTHER`, which
/// alone caused ~100 xruns in 30 s under load. One already real-time is
/// recorded as found, without another RealtimeKit request.
fn raise_pipewire_data_loops() {
    raise_data_loops_with(
        &pipewire_data_loop_tids_of_process(),
        |tid| match already_realtime(tid) {
            Some(outcome) => {
                let priority = match outcome {
                    RtOutcome::Fifo(n) | RtOutcome::RtkitRealtime(n) => n,
                    _ => 0,
                };
                eprintln!(
                    "{}: already real-time (priority {priority})",
                    RtRole::BackendThread.label()
                );
                outcome
            }
            None => raise_thread_priority_unrecorded(tid, RtRole::BackendThread),
        },
    );
}

/// Gets each thread's outcome, then stores the worst once: the mixer's
/// want reads `backend_thread`, and a status written in steps would show it
/// absent, and flip the wanted count, while a stream builds.
fn raise_data_loops_with(tids: &[i32], mut outcome_of: impl FnMut(i32) -> RtOutcome) {
    let mut worst: Option<RtOutcome> = None;
    for &tid in tids {
        let outcome = outcome_of(tid);
        if worst.as_ref().is_none_or(|current| current.is_realtime()) {
            worst = Some(outcome);
        }
    }
    RT_STATUS.lock_ignore_poison().status.backend_thread = worst;
}

/// What PipeWire intends for its data loop: module-rt's default
/// `rt.prio`. Above our own callback, as the loop that drives it should
/// be; RealtimeKit requests are clamped to its `MaxRealtimePriority`.
const PIPEWIRE_DATA_LOOP_PRIORITY: u32 = 83;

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
pub(crate) fn raise_thread_priority_sync(tid: i32, role: RtRole) -> RtOutcome {
    let outcome = raise_thread_priority_unrecorded(tid, role);
    RT_STATUS.lock_ignore_poison().record(role, &outcome);
    outcome
}

/// `raise_thread_priority_sync` without the registry entry, for a caller
/// that records the result itself.
fn raise_thread_priority_unrecorded(tid: i32, role: RtRole) -> RtOutcome {
    let outcome = match realtime_disabled() {
        Some(reason) => RtOutcome::Normal {
            reason: reason.to_string(),
        },
        None => {
            let (fifo_priority, rtkit_priority) = role.requested_priority();
            request_and_verify_unguarded(tid, role.label(), fifo_priority, rtkit_priority)
        }
    };
    eprintln!("{}: {}", role.label(), outcome.describe());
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

/// Direct `SCHED_FIFO` priority. Only reachable with `CAP_SYS_NICE` or an
/// `RLIMIT_RTPRIO` grant, so it can sit well above RealtimeKit's cap.
const FIFO_PRIORITY: i32 = 80;
/// RealtimeKit priority: below PipeWire's own real-time threads, the
/// usual arrangement for a client. Clamped to rtkit's
/// `MaxRealtimePriority` before asking.
const RTKIT_PRIORITY: u32 = 10;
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

#[cfg(test)]
mod tests {
    use super::*;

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

        registry.record(RtRole::AudioWorker, &RtOutcome::RtkitRealtime(10));
        registry.record(RtRole::AudioWorker, &normal);
        assert_eq!(
            (
                registry.status.pool_workers_ok,
                registry.status.pool_workers_total
            ),
            (1, 2)
        );
        registry.unrecord(RtRole::AudioWorker, true);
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
    fn a_test_build_never_asks_for_real_time() {
        let outcome = std::thread::spawn(|| {
            raise_thread_priority_sync(current_thread_id(), RtRole::AudioWorker)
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
    fn flush_denormals_makes_a_subnormal_product_exactly_zero() {
        enable_flush_denormals();
        let tiny = std::hint::black_box(f32::MIN_POSITIVE / 4.0);
        let product = std::hint::black_box(tiny) * std::hint::black_box(0.5);
        assert_eq!(
            product, 0.0,
            "with FTZ/DAZ on, a subnormal result must flush to exactly zero"
        );
    }

    #[test]
    fn a_stream_build_does_not_flip_the_wanted_count() {
        let before = RtOutcome::Fifo(5);
        RT_STATUS.lock_ignore_poison().status.backend_thread = Some(before.clone());
        let mut seen = Vec::new();
        raise_data_loops_with(&[1, 2], |tid| {
            seen.push(RT_STATUS.lock_ignore_poison().status.backend_thread.clone());
            if tid == 1 {
                RtOutcome::RtkitRealtime(7)
            } else {
                RtOutcome::Normal {
                    reason: "refused".to_string(),
                }
            }
        });
        assert_eq!(
            seen,
            vec![Some(before.clone()), Some(before)],
            "the old status stays visible until the new one is stored"
        );
        let stored = RT_STATUS.lock_ignore_poison().status.backend_thread.clone();
        assert!(
            matches!(stored, Some(RtOutcome::Normal { .. })),
            "the worst"
        );
        raise_data_loops_with(&[], |_| unreachable!());
        assert_eq!(RT_STATUS.lock_ignore_poison().status.backend_thread, None);
    }
}
