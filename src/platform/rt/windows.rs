//! Windows real-time scheduling: MMCSS, the system's multimedia class
//! scheduler, under its "Pro Audio" task. A thread can only register itself.

use super::RtOutcome;
use std::cell::RefCell;
use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};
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

/// MMCSS registers at most this many threads per process.
const MAX_THREADS: usize = 32;

/// The ids of the registered threads, so that another thread can ask about
/// one. Lock-free: the audio callback writes its own entry. 0 is a free
/// slot, never a thread id.
struct ThreadTable([AtomicI32; MAX_THREADS]);

impl ThreadTable {
    const fn new() -> Self {
        Self([const { AtomicI32::new(0) }; MAX_THREADS])
    }

    /// False when every slot is taken.
    fn insert(&self, tid: i32) -> bool {
        self.replace(0, tid)
    }

    fn remove(&self, tid: i32) {
        self.replace(tid, 0);
    }

    fn contains(&self, tid: i32) -> bool {
        self.0
            .iter()
            .any(|slot| slot.load(Ordering::Acquire) == tid)
    }

    fn replace(&self, old: i32, new: i32) -> bool {
        self.0.iter().any(|slot| {
            slot.compare_exchange(old, new, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok()
        })
    }
}

static REGISTERED: ThreadTable = ThreadTable::new();

/// The calling thread's MMCSS registration, undone on drop.
struct Registration {
    /// Null when someone else (an audio driver) registered the thread:
    /// theirs to revert.
    handle: HANDLE,
}

impl Drop for Registration {
    fn drop(&mut self) {
        REGISTERED.remove(current_thread_id());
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
        Ok(()) => return RtOutcome::mmcss(),
        Err(ERROR_TOO_MANY_THREADS) => {
            format!("all {MAX_THREADS} MMCSS threads of this process are in use")
        }
        Err(code) => format!("MMCSS refused, error {code}"),
    };
    RtOutcome::Normal { reason }
}

/// Registers the calling thread, or finds it registered; the error code if
/// refused. Runs once in the audio callback's first block, the one place a
/// system call of 8 to 38 microseconds (measured) is accepted there. No
/// logging and no lock; our own code allocates nothing, though std may grow
/// the thread's list of destructors by the one for `REGISTRATION`.
pub(super) fn register_current_thread() -> Result<(), u32> {
    if current_thread_is_realtime() {
        return Ok(());
    }
    let mut task_index = 0;
    let handle =
        unsafe { AvSetMmThreadCharacteristicsW(windows_sys::w!("Pro Audio"), &mut task_index) };
    registered(handle.is_null(), unsafe { GetLastError() })?;
    let registration = Registration { handle };
    if !REGISTERED.insert(current_thread_id()) {
        return Err(ERROR_TOO_MANY_THREADS);
    }
    REGISTRATION.set(Some(registration));
    Ok(())
}

pub(crate) fn request_and_verify_unguarded(
    tid: i32,
    _label: &str,
    _fifo_priority: i32,
    _rtkit_priority: u32,
) -> RtOutcome {
    if tid != current_thread_id() {
        return RtOutcome::Normal {
            reason: "a Windows thread can only raise itself".to_string(),
        };
    }
    outcome(register_current_thread())
}

/// `tid`'s outcome if that thread registered itself.
pub(crate) fn already_realtime(tid: i32) -> Option<RtOutcome> {
    REGISTERED.contains(tid).then(RtOutcome::mmcss)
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
