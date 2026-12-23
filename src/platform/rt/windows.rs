//! Windows real-time scheduling: MMCSS, the system's multimedia class
//! scheduler, under its "Pro Audio" task. A thread can only register itself.

use super::{RtOutcome, RtVia};
use std::cell::RefCell;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use windows_sys::Win32::Foundation::{
    GetLastError, ERROR_THREAD_ALREADY_IN_TASK, ERROR_TOO_MANY_THREADS, HANDLE,
};
use windows_sys::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, GetCurrentThreadId,
};

#[cfg(test)]
mod tests;

/// Never incremented here; the Linux build counts `SIGXCPU` overruns.
pub(crate) static RT_TIME_EXCEEDED: AtomicU32 = AtomicU32::new(0);

// Windows has no runaway guard: MMCSS itself holds a busy thread back for
// moments, so there is no limit to set or put back.
pub(crate) fn init_process_limits() {}

pub(crate) fn reset_rtkit_limits() {}

pub(crate) fn reapply_rttime_limit() {}

#[cfg(test)]
pub(crate) fn rttime_limits_now() -> Option<(u64, u64)> {
    None
}

pub(crate) fn pipewire_data_loop_tids_of_process() -> Vec<i32> {
    Vec::new()
}

/// The newest callback thread and what its registration gave (`pack`), for
/// the helper thread that asks about it. Never cleared: only the next
/// callback thread overwrites it.
static CALLBACK: AtomicU64 = AtomicU64::new(0);

/// The thread id above the error code. "Already registered" stands for
/// registered: `registered` never gives it as a refusal.
fn pack(tid: i32, result: Result<(), u32>) -> u64 {
    let code = result.err().unwrap_or(ERROR_THREAD_ALREADY_IN_TASK);
    u64::from(tid as u32) << 32 | u64::from(code)
}

/// `pack`'s result, if the word is about `tid`.
fn unpack(word: u64, tid: i32) -> Option<Result<(), u32>> {
    ((word >> 32) as i32 == tid).then(|| registered(true, word as u32))
}

/// The calling thread's MMCSS registration, undone on drop.
struct Registration {
    /// Null when someone else (an audio driver) registered the thread:
    /// theirs to revert.
    handle: HANDLE,
}

impl Drop for Registration {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe { AvRevertMmThreadCharacteristics(self.handle) };
        }
    }
}

thread_local! {
    /// Dropped with the thread, which gives its MMCSS slot back.
    static REGISTRATION: RefCell<Option<Registration>> = const { RefCell::new(None) };
}

/// What the register call's answer means: registered, or the error code.
fn registered(handle_is_null: bool, last_error: u32) -> Result<(), u32> {
    if handle_is_null && last_error != ERROR_THREAD_ALREADY_IN_TASK {
        Err(last_error)
    } else {
        Ok(())
    }
}

fn outcome(result: Result<(), u32>) -> RtOutcome {
    let reason = match result {
        // 0 is the level a registration starts at within its MMCSS class
        // (`AVRT_PRIORITY_NORMAL`); the thread priority itself moves.
        Ok(()) => {
            return RtOutcome::Realtime {
                via: RtVia::Mmcss,
                priority: 0,
            }
        }
        Err(ERROR_TOO_MANY_THREADS) => {
            "all 32 MMCSS threads of this process are in use".to_string()
        }
        Err(code) => format!("MMCSS refused, error {code}"),
    };
    RtOutcome::Normal { reason }
}

/// Registers the calling thread, or finds it registered; the error code if
/// refused.
fn register_current_thread() -> Result<(), u32> {
    if current_thread_is_realtime() {
        return Ok(());
    }
    let mut task_index = 0;
    let handle =
        unsafe { AvSetMmThreadCharacteristicsW(windows_sys::w!("Pro Audio"), &mut task_index) };
    registered(handle.is_null(), unsafe { GetLastError() })?;
    REGISTRATION.set(Some(Registration { handle }));
    Ok(())
}

/// Runs once in the audio callback's first block, the one place a system
/// call of 8 to 38 microseconds (measured) is accepted there. No logging and
/// no lock; our own code allocates nothing, though std may grow the thread's
/// list of destructors by the one for `REGISTRATION`.
pub(super) fn register_callback_thread() {
    let result = register_current_thread();
    CALLBACK.store(pack(current_thread_id(), result), Ordering::Release);
}

pub(crate) fn request_and_verify_unguarded(
    tid: i32,
    _label: &str,
    _fifo_priority: i32,
    _rtkit_priority: u32,
) -> RtOutcome {
    if tid == current_thread_id() {
        return outcome(register_current_thread());
    }
    match unpack(CALLBACK.load(Ordering::Acquire), tid) {
        Some(result) => outcome(result),
        None => RtOutcome::Normal {
            reason: "a Windows thread can only raise itself".to_string(),
        },
    }
}

/// The outcome of the calling thread or the callback's, if registered.
pub(crate) fn already_realtime(tid: i32) -> Option<RtOutcome> {
    let realtime = if tid == current_thread_id() {
        current_thread_is_realtime()
    } else {
        unpack(CALLBACK.load(Ordering::Acquire), tid) == Some(Ok(()))
    };
    realtime.then(|| outcome(Ok(())))
}

/// Answers from the registration, never from the thread's priority: MMCSS
/// lowers a busy thread for moments, which is no demotion.
pub(crate) fn current_thread_is_realtime() -> bool {
    REGISTRATION.with_borrow(Option::is_some)
}

/// Gives the calling thread's MMCSS slot back.
// Tests never request real time, so only the product calls it.
#[cfg_attr(test, allow(dead_code))]
pub(crate) fn demote_current_thread_os() {
    REGISTRATION.take();
}

pub(crate) fn current_thread_id() -> i32 {
    unsafe { GetCurrentThreadId() as i32 }
}

#[cfg(test)]
pub(crate) fn pin_current_thread_to(_cpu: usize) {}

#[cfg(test)]
pub(crate) fn current_cpu() -> usize {
    0
}
