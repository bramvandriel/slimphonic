//! Real-time scheduling on systems without an implementation: every
//! thread stays at normal priority and says why.

use super::RtOutcome;
use std::sync::atomic::AtomicU32;

/// Never incremented here; the Linux build counts `SIGXCPU` overruns.
pub(crate) static RT_TIME_EXCEEDED: AtomicU32 = AtomicU32::new(0);

pub(crate) fn init_process_limits() {}

pub(crate) fn reset_rtkit_limits() {}

pub(crate) fn reapply_rttime_limit() {}

#[cfg(test)]
pub(crate) fn rttime_limits_now() -> Option<(u64, u64)> {
    None
}

pub(crate) fn request_and_verify_unguarded(
    _tid: i32,
    _label: &str,
    _fifo_priority: i32,
    _rtkit_priority: u32,
) -> RtOutcome {
    RtOutcome::Normal {
        reason: "real-time scheduling is not implemented on this system".to_string(),
    }
}

pub(crate) fn pipewire_data_loop_tids_of_process() -> Vec<i32> {
    Vec::new()
}

pub(crate) fn already_realtime(_tid: i32) -> Option<RtOutcome> {
    None
}

// In a test build only the plugin host child calls this one, and nothing the next.
#[cfg_attr(test, allow(dead_code))]
pub(crate) fn current_thread_is_realtime() -> bool {
    false
}

#[cfg_attr(test, allow(dead_code))]
pub(crate) fn demote_current_thread_os() {}

pub(crate) fn current_thread_id() -> i32 {
    0
}

#[cfg(test)]
pub(crate) fn pin_current_thread_to(_cpu: usize) {}

#[cfg(test)]
pub(crate) fn current_cpu() -> usize {
    0
}
