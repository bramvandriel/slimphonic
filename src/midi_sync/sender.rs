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

use super::clock_out::{ClockOutQueue, Held, OutMessage, OutQueue};
use crate::midi::{DeviceId, Direction};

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
/// One schedule for every message type (`OutMessage`): the clock's and
/// the note sender's.
pub(crate) struct SenderSchedule<M: OutMessage> {
    pending: VecDeque<(u64, M)>,
    /// What the receiver was left holding (running, notes down).
    held: M::Held,
}

impl<M: OutMessage> Default for SenderSchedule<M> {
    fn default() -> Self {
        Self {
            pending: VecDeque::new(),
            held: M::Held::default(),
        }
    }
}

impl<M: OutMessage> SenderSchedule<M> {
    /// Queues `message`; one due earlier than a message already waiting
    /// goes in front of it, so the callback's push order never matters.
    pub(crate) fn push(&mut self, due_ns: u64, message: M) {
        let at = self.pending.partition_point(|&(due, _)| due <= due_ns);
        self.pending.insert(at, (due_ns, message));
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

    /// Sends whatever is still queued right away, then whatever puts the
    /// receiver back to rest (a Stop for a running clock, a note-off for
    /// every note still down), so turning sending off never leaves a slave
    /// playing on or a note hanging.
    pub(crate) fn finish(&mut self, sink: &mut impl MidiSink) {
        while let Some((_, message)) = self.pending.pop_front() {
            self.send(message, sink);
        }
        self.release_held(sink);
    }

    /// Sends what puts the receiver back to rest (a note-off for every note still down),
    /// leaving the queue alone.
    pub(crate) fn release_held(&mut self, sink: &mut impl MidiSink) {
        let mut rest = Vec::new();
        self.held.release(&mut |m| rest.push(m));
        for message in rest {
            self.send(message, sink);
        }
    }

    fn send(&mut self, message: M, sink: &mut impl MidiSink) {
        self.held.observe(message);
        let (bytes, len) = message.bytes();
        sink.send(&bytes[..len]);
    }
}

/// A running sender thread: its connection lives on the thread. Dropping
/// it stops the thread (after `SenderSchedule::finish`).
pub(crate) struct SenderThread {
    stop: Arc<AtomicBool>,
    /// Asks the thread to release what the receiver holds, once.
    release: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl SenderThread {
    /// Starts thread `name` draining `queue` into `sink`. Whatever an
    /// earlier sender left in `queue` is thrown away first.
    pub(crate) fn spawn<M: OutMessage + Send + 'static>(
        name: &str,
        mut sink: impl MidiSink + Send + 'static,
        queue: Arc<OutQueue<M>>,
    ) -> Result<Self, String> {
        while queue.pop().is_some() {}
        let stop = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let (thread_stop, thread_release) = (stop.clone(), release.clone());
        // no settings on this thread: sends MIDI clock
        let thread = std::thread::Builder::new()
            .name(name.to_string())
            .spawn(move || run(&mut sink, &queue, &thread_stop, &thread_release))
            .map_err(|e| e.to_string())?;
        Ok(Self {
            stop,
            release,
            thread: Some(thread),
        })
    }

    /// Whether the thread ended without being stopped: it panicked, and nothing is sent any more.
    pub(crate) fn has_stopped(&self) -> bool {
        !self.stop.load(Ordering::Relaxed) && self.thread.as_ref().is_some_and(|t| t.is_finished())
    }

    /// Releases the notes the receiver holds; the thread does it within a millisecond.
    pub(crate) fn release_held(&self) {
        self.release.store(true, Ordering::Relaxed);
    }
}

impl Drop for SenderThread {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Opens the output port of device `id` as a connection named `role`.
pub(crate) fn connect_output(
    id: &DeviceId,
    role: &str,
) -> Result<midir::MidiOutputConnection, String> {
    let port_name = crate::midi::resolve_port(Direction::Output, id)?;
    let output =
        midir::MidiOutput::new(&crate::midi::own_client_name(role)).map_err(|e| e.to_string())?;
    let port = output
        .ports()
        .into_iter()
        .find(|p| output.port_name(p).is_ok_and(|n| n == port_name))
        .ok_or_else(|| format!("MIDI output '{}' not found", id.short_label()))?;
    output.connect(&port, role).map_err(|e| e.to_string())
}

/// The clock's sender: `SenderThread` on a connection to the chosen port.
pub(crate) struct ClockSender {
    _thread: SenderThread,
}

impl ClockSender {
    pub(crate) fn has_stopped(&self) -> bool {
        self._thread.has_stopped()
    }

    /// Connects to the output port of device `id` and starts the thread.
    pub(crate) fn start(id: &DeviceId, queue: Arc<ClockOutQueue>) -> Result<Self, String> {
        let connection = connect_output(id, "clock out")?;
        Ok(Self {
            _thread: SenderThread::spawn("midi-clock-out", connection, queue)?,
        })
    }
}

fn run<M: OutMessage>(
    sink: &mut impl MidiSink,
    queue: &OutQueue<M>,
    stop: &AtomicBool,
    release: &AtomicBool,
) {
    crate::platform::sleep::set_timer_slack_ns(1);
    let mut schedule = SenderSchedule::default();
    while !stop.load(Ordering::Relaxed) {
        while let Some((due, message)) = queue.pop() {
            schedule.push(due, message);
        }
        if release.swap(false, Ordering::Relaxed) {
            schedule.release_held(sink);
        }
        let now = crate::live_events::now_ns();
        let next = schedule.send_due(now, sink);
        let wake = next.map_or(now + POLL_NS, |due| due.min(now + POLL_NS));
        crate::platform::sleep::until_monotonic_ns(wake);
    }
    while let Some((due, message)) = queue.pop() {
        schedule.push(due, message);
    }
    schedule.finish(sink);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::midi_sync::clock_out::ClockMessage::*;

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
    fn a_sender_thread_that_panicked_says_it_has_stopped() {
        struct PanickingSink;
        impl MidiSink for PanickingSink {
            fn send(&mut self, _: &[u8]) {
                panic!("the port is gone");
            }
        }
        let queue = Arc::new(ClockOutQueue::new());
        let thread = SenderThread::spawn("midi-test-out", PanickingSink, queue.clone()).unwrap();
        assert!(!thread.has_stopped(), "running");
        queue.push(0, Start);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !thread.has_stopped() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(thread.has_stopped());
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
        crate::platform::sleep::set_timer_slack_ns(1);
        let start = crate::live_events::now_ns();
        crate::platform::sleep::until_monotonic_ns(start + 5_000_000);
        let woke = crate::live_events::now_ns();
        assert!(woke >= start + 5_000_000);
        assert!(woke < start + 50_000_000);
    }
}
