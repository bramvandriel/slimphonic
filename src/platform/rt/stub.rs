//! Real-time scheduling on systems without an implementation: every
//! thread stays at normal priority and says why.

use crate::rt_priority::{RtOutcome, RtRole};
use std::sync::atomic::AtomicU32;

/// Never incremented here; the Linux build counts `SIGXCPU` overruns.
pub(crate) static RT_TIME_EXCEEDED: AtomicU32 = AtomicU32::new(0);

pub(crate) fn raise_audio_thread_priority_async(_tid_rx: std::sync::mpsc::Receiver<i32>) {}

pub(crate) fn init_process_limits() {}

pub(crate) fn request_and_verify_unguarded(_tid: i32, _role: RtRole) -> RtOutcome {
    RtOutcome::Normal {
        reason: "real-time scheduling is only implemented on Linux".to_string(),
    }
}

pub(crate) fn current_thread_id() -> i32 {
    0
}
