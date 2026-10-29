//! Real-time scheduling primitives: what the OS offers, and nothing about
//! who asks or how the answer is recorded (that is `rt_priority`).

#[cfg(target_os = "linux")]
mod linux;
#[cfg(not(target_os = "linux"))]
mod stub;

#[cfg(target_os = "linux")]
pub(crate) use linux::*;
#[cfg(not(target_os = "linux"))]
pub(crate) use stub::*;

/// What a thread actually ended up with, verified against the kernel
/// after the request, never just the reply.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum RtOutcome {
    /// `SCHED_FIFO` set directly, at this priority.
    Fifo(i32),
    /// Real-time via RealtimeKit, at this priority.
    RtkitRealtime(i32),
    /// Not real-time; RealtimeKit only granted this nice level.
    RtkitNice(i32),
    Normal {
        reason: String,
    },
}

impl RtOutcome {
    pub(crate) fn is_realtime(&self) -> bool {
        matches!(self, RtOutcome::Fifo(_) | RtOutcome::RtkitRealtime(_))
    }

    /// The compact form the Audio popup's "Real-time priority" row shows.
    pub(crate) fn short_label(&self) -> String {
        match self {
            RtOutcome::Fifo(n) => format!("RT {n} (FIFO)"),
            RtOutcome::RtkitRealtime(n) => format!("RT {n} (RealtimeKit)"),
            RtOutcome::RtkitNice(n) => format!("nice {n}"),
            RtOutcome::Normal { .. } => "normal".to_string(),
        }
    }

    /// The log-line wording, after "<role>: ".
    pub(crate) fn describe(&self) -> String {
        match self {
            RtOutcome::Fifo(n) => format!("running at SCHED_FIFO real-time priority {n}"),
            RtOutcome::RtkitRealtime(n) => {
                format!("running at real-time priority {n} (via RealtimeKit)")
            }
            RtOutcome::RtkitNice(n) => {
                format!("raised to niceness {n} (via RealtimeKit), not real-time")
            }
            RtOutcome::Normal { reason } => format!("staying at normal priority ({reason})"),
        }
    }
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
