//! `run_as_audio_role`: runs a plugin's `[audio-thread]` call (CLAP
//! `start_processing`/`stop_processing`/`reset`/`params.flush` while
//! active, VST3 `setProcessing`) off the main thread when no audio thread
//! is processing that plugin, such as at load, at teardown, with no stream,
//! or in tests.
//!
//! CLAP's `clap.thread-check` answers "audio thread" for every thread but
//! the one that loaded the plugin, so the call runs on a short-lived
//! helper thread and the main thread waits for it. That keeps the host's
//! answer truthful without any per-instance "pretend" flag.

/// Runs `f` on a scoped helper thread and returns its result, re-raising
/// a panic from it. The caller guarantees that nothing else calls into
/// the plugin `f` touches meanwhile.
pub(crate) fn run_as_audio_role<R: Send>(f: impl FnOnce() -> R + Send) -> R {
    std::thread::scope(
        // no settings on this thread: runs audio-role code only
        |scope| match scope.spawn(|| crate::lock::as_audio_thread(f)).join() {
            Ok(result) => result,
            Err(panic) => std::panic::resume_unwind(panic),
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_on_another_thread_and_returns_its_result() {
        let caller = std::thread::current().id();
        let (thread, value) = run_as_audio_role(|| (std::thread::current().id(), 42));
        assert_ne!(thread, caller);
        assert_eq!(value, 42);
    }
}
