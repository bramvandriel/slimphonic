//! Real-time scheduling primitives: what the OS offers, and nothing about
//! who asks or how the answer is recorded (that is `rt_priority`).

#[cfg(target_os = "linux")]
mod linux;
#[cfg(not(any(target_os = "linux", windows)))]
mod stub;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
pub(crate) use linux::*;
#[cfg(not(any(target_os = "linux", windows)))]
pub(crate) use stub::*;
#[cfg(windows)]
pub(crate) use windows::*;

/// What a thread actually ended up with, verified against the kernel
/// after the request, never just the reply.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum RtOutcome {
    /// Real-time, at this priority, granted the way `via` says.
    Realtime {
        via: RtVia,
        priority: i32,
    },
    /// Not real-time; RealtimeKit only granted this nice level.
    RtkitNice(i32),
    Normal {
        reason: String,
    },
}

/// How a real-time class was obtained.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RtVia {
    /// `SCHED_FIFO` set directly.
    Fifo,
    /// Granted by RealtimeKit.
    Rtkit,
    /// Registered with Windows' MMCSS as "Pro Audio".
    #[cfg_attr(not(windows), allow(dead_code))]
    Mmcss,
}

impl RtOutcome {
    pub(crate) fn fifo(priority: i32) -> Self {
        RtOutcome::Realtime {
            via: RtVia::Fifo,
            priority,
        }
    }

    pub(crate) fn rtkit(priority: i32) -> Self {
        RtOutcome::Realtime {
            via: RtVia::Rtkit,
            priority,
        }
    }

    /// 0 is the level a registration starts at within its MMCSS class
    /// (`AVRT_PRIORITY_NORMAL`); the thread priority itself moves.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn mmcss() -> Self {
        RtOutcome::Realtime {
            via: RtVia::Mmcss,
            priority: 0,
        }
    }

    pub(crate) fn is_realtime(&self) -> bool {
        matches!(self, RtOutcome::Realtime { .. })
    }

    /// The real-time priority, `None` for a thread that is not real-time.
    pub(crate) fn priority(&self) -> Option<i32> {
        match self {
            RtOutcome::Realtime { priority, .. } => Some(*priority),
            _ => None,
        }
    }

    /// The compact form the Audio popup's "Real-time priority" row shows.
    pub(crate) fn short_label(&self) -> String {
        match self {
            RtOutcome::Realtime {
                via: RtVia::Fifo,
                priority,
            } => format!("RT {priority} (FIFO)"),
            RtOutcome::Realtime {
                via: RtVia::Rtkit,
                priority,
            } => format!("RT {priority} (RealtimeKit)"),
            RtOutcome::Realtime {
                via: RtVia::Mmcss, ..
            } => "RT (MMCSS)".to_string(),
            RtOutcome::RtkitNice(n) => format!("nice {n}"),
            RtOutcome::Normal { .. } => "normal".to_string(),
        }
    }

    /// The log-line wording, after "<role>: ".
    pub(crate) fn describe(&self) -> String {
        match self {
            RtOutcome::Realtime {
                via: RtVia::Fifo,
                priority,
            } => format!("running at SCHED_FIFO real-time priority {priority}"),
            RtOutcome::Realtime {
                via: RtVia::Rtkit,
                priority,
            } => format!("running at real-time priority {priority} (via RealtimeKit)"),
            RtOutcome::Realtime {
                via: RtVia::Mmcss, ..
            } => "running at real-time priority (MMCSS Pro Audio)".to_string(),
            RtOutcome::RtkitNice(n) => {
                format!("raised to niceness {n} (via RealtimeKit), not real-time")
            }
            RtOutcome::Normal { reason } => format!("staying at normal priority ({reason})"),
        }
    }
}

/// The calling thread raises itself before handing its id over, where the
/// OS lets no other thread do it (Windows); a no-op elsewhere. Called once,
/// in the audio callback's first block: `register_current_thread` says what
/// it costs there. A refusal shows when the id's receiver looks.
pub(crate) fn raise_self_before_handover() {
    #[cfg(windows)]
    let _ = windows::register_current_thread();
}

/// Whether the calling thread is real-time right now. Test builds never
/// request real real-time, so there a per-thread flag stands in: a
/// `WorkerContext` test join sets it, `force_demote_current_thread`
/// clears it.
pub(crate) fn is_current_thread_realtime() -> bool {
    #[cfg(test)]
    {
        simulated::get()
    }
    #[cfg(not(test))]
    {
        current_thread_is_realtime()
    }
}

#[cfg(test)]
pub(crate) use simulated::set as set_simulated_realtime;

/// A worker the mixer no longer wants leaves real time, on its own thread
/// and outside any run. Test builds never changed the OS class, so there
/// only the per-thread flag drops.
pub(crate) fn demote_current_thread() {
    #[cfg(test)]
    simulated::set(false);
    #[cfg(not(test))]
    demote_current_thread_os();
}

/// Test hook: what a `SIGXCPU` demotion does to the calling thread.
#[cfg(test)]
pub(crate) fn force_demote_current_thread() {
    simulated::set(false);
}

#[cfg(test)]
mod simulated {
    use std::cell::Cell;

    thread_local! {
        static REALTIME: Cell<bool> = const { Cell::new(false) };
    }

    pub(super) fn get() -> bool {
        REALTIME.with(Cell::get)
    }

    pub(crate) fn set(realtime: bool) {
        REALTIME.with(|f| f.set(realtime));
    }
}
