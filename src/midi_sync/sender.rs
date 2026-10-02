//! The sending half of "Send MIDI clock": a dedicated thread that takes
//! the audio callback's time-stamped messages (`ClockOutQueue`) and sends
//! each through midir when it's due.
//!
//! Timing: the audio thread stamps every message with when its frame is
//! heard (smoothed callback time plus the output latency the backend reports).
//! This thread sleeps with an absolute `clock_nanosleep` to each due time,
//! with the thread's timer slack cut to 1 ns, and polls the ring at least
//! every `POLL_NS`. At ordinary (non-real-time) priority on an idle
//! desktop the send lands within roughly 0.05-0.2 ms of its due time;
//! heavy CPU load can add a millisecond or more, and the MIDI transport
//! itself adds its own (USB MIDI works in 1 ms frames, a DIN cable's byte
//! takes 0.32 ms). Ticks are never dropped or reordered for being late.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use super::clock_out::{ClockMessage, ClockOutQueue};

/// Where the messages go; midir's output connection in the app, a
/// recording fake in tests.
pub(crate) trait MidiSink {
    fn send(&mut self, bytes: &[u8]);
}

impl MidiSink for midir::MidiOutputConnection {
    fn send(&mut self, bytes: &[u8]) {
        // A failed send (the device just vanished) is dropped; the
        // hotplug poll notices the port is gone.
        let _ = midir::MidiOutputConnection::send(self, bytes);
    }
}

/// How early a message may go out: less than the sleep's own precision,
/// so waking a hair early doesn't cost a second sleep.
const EARLY_NS: u64 = 20_000;
/// The longest the thread sleeps without looking at the ring. A message
/// is queued about one buffer before it's due, so this only needs to be
/// well under the smallest buffer.
const POLL_NS: u64 = 1_000_000;

/// The pure scheduling: every message queued in order, sent once due.
#[derive(Default)]
pub(crate) struct SenderSchedule {
    pending: VecDeque<(u64, ClockMessage)>,
    /// The receiver was last told to run (Start/Continue, no Stop since).
    running: bool,
}

impl SenderSchedule {
    pub(crate) fn push(&mut self, due_ns: u64, message: ClockMessage) {
        self.pending.push_back((due_ns, message));
    }

    /// Sends everything due by `now_ns`, in order; returns when the next
    /// message is due, if any is left.
    pub(crate) fn send_due(&mut self, now_ns: u64, sink: &mut impl MidiSink) -> Option<u64> {
        while let Some(&(due, message)) = self.pending.front() {
            if due > now_ns + EARLY_NS {
                return Some(due);
            }
            self.pending.pop_front();
            self.send(message, sink);
        }
        None
    }

    /// Sends whatever is still queued right away, then a Stop if the
    /// receiver was left running, so turning sending off never leaves a
    /// slave playing on without a clock.
    pub(crate) fn finish(&mut self, sink: &mut impl MidiSink) {
        while let Some((_, message)) = self.pending.pop_front() {
            self.send(message, sink);
        }
        if self.running {
            self.send(ClockMessage::Stop, sink);
        }
    }

    fn send(&mut self, message: ClockMessage, sink: &mut impl MidiSink) {
        match message {
            ClockMessage::Start | ClockMessage::Continue => self.running = true,
            ClockMessage::Stop => self.running = false,
            _ => {}
        }
        let (bytes, len) = message.bytes();
        sink.send(&bytes[..len]);
    }
}

/// The running sender: its midir connection lives on the thread. Dropping
/// it stops the thread (after a final Stop, see `SenderSchedule::finish`).
pub(crate) struct ClockSender {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl ClockSender {
    /// Connects to output port `port_name` and starts the thread. Whatever
    /// an earlier sender left in `queue` is thrown away first.
    pub(crate) fn start(port_name: &str, queue: Arc<ClockOutQueue>) -> Result<Self, String> {
        let output = midir::MidiOutput::new(&crate::midi::own_client_name("clock out"))
            .map_err(|e| e.to_string())?;
        let port = output
            .ports()
            .into_iter()
            .find(|p| output.port_name(p).is_ok_and(|n| n == port_name))
            .ok_or_else(|| format!("MIDI output '{port_name}' not found"))?;
        let connection = output
            .connect(&port, "clock out")
            .map_err(|e| e.to_string())?;
        while queue.pop().is_some() {}
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = stop.clone();
        let thread = std::thread::Builder::new()
            .name("midi-clock-out".to_string())
            .spawn(move || run(connection, &queue, &thread_stop))
            .map_err(|e| e.to_string())?;
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for ClockSender {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run(mut connection: midir::MidiOutputConnection, queue: &ClockOutQueue, stop: &AtomicBool) {
    reduce_timer_slack();
    let mut schedule = SenderSchedule::default();
    while !stop.load(Ordering::Relaxed) {
        while let Some((due, message)) = queue.pop() {
            schedule.push(due, message);
        }
        let now = crate::live_events::now_ns();
        let next = schedule.send_due(now, &mut connection);
        let wake = next.map_or(now + POLL_NS, |due| due.min(now + POLL_NS));
        sleep_until_ns(wake);
    }
    while let Some((due, message)) = queue.pop() {
        schedule.push(due, message);
    }
    schedule.finish(&mut connection);
}

/// Linux's default 50 µs timer slack is most of this thread's error
/// budget; 1 ns asks for the timer as precise as the kernel can make it.
fn reduce_timer_slack() {
    // SAFETY: PR_SET_TIMERSLACK takes a plain integer and only affects
    // the calling thread.
    unsafe {
        libc::prctl(libc::PR_SET_TIMERSLACK, 1 as libc::c_ulong);
    }
}

/// Sleeps until `CLOCK_MONOTONIC` (`live_events::now_ns`'s clock) reads
/// `deadline_ns`, retrying if a signal interrupts.
fn sleep_until_ns(deadline_ns: u64) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use ClockMessage::*;

    #[derive(Default)]
    struct RecordingSink(Vec<Vec<u8>>);
    impl MidiSink for RecordingSink {
        fn send(&mut self, bytes: &[u8]) {
            self.0.push(bytes.to_vec());
        }
    }

    #[test]
    fn messages_go_out_in_order_once_due() {
        let mut schedule = SenderSchedule::default();
        let mut sink = RecordingSink::default();
        schedule.push(1_000_000, Start);
        schedule.push(1_000_000, Tick);
        schedule.push(21_000_000, Tick);
        schedule.push(41_000_000, SongPosition(130));

        assert_eq!(schedule.send_due(0, &mut sink), Some(1_000_000));
        assert!(sink.0.is_empty(), "nothing before its time");
        // A hair early (within EARLY_NS) counts as due.
        assert_eq!(schedule.send_due(990_000, &mut sink), Some(21_000_000));
        assert_eq!(sink.0, vec![vec![0xFA], vec![0xF8]]);
        // Late: everything overdue goes out, in order, nothing skipped.
        assert_eq!(schedule.send_due(50_000_000, &mut sink), None);
        assert_eq!(sink.0[2..], [vec![0xF8], vec![0xF2, 130 & 0x7F, 1]]);
    }

    #[test]
    fn finishing_flushes_and_stops_a_running_receiver() {
        let mut schedule = SenderSchedule::default();
        let mut sink = RecordingSink::default();
        schedule.push(0, Continue);
        schedule.send_due(0, &mut sink);
        schedule.push(10_000_000_000, Tick);
        schedule.finish(&mut sink);
        assert_eq!(sink.0, vec![vec![0xFB], vec![0xF8], vec![0xFC]]);

        // Already stopped: no second Stop.
        let mut schedule = SenderSchedule::default();
        let mut sink = RecordingSink::default();
        schedule.push(0, Start);
        schedule.push(0, Stop);
        schedule.finish(&mut sink);
        assert_eq!(sink.0, vec![vec![0xFA], vec![0xFC]]);
    }

    /// The real sleep: a message due 5 ms out isn't sent before then, and
    /// is sent within a few ms after (generous: CI machines are noisy).
    #[test]
    fn sleep_until_waits_for_the_deadline() {
        reduce_timer_slack();
        let start = crate::live_events::now_ns();
        sleep_until_ns(start + 5_000_000);
        let woke = crate::live_events::now_ns();
        assert!(woke >= start + 5_000_000);
        assert!(woke < start + 50_000_000);
    }
}
