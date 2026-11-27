//! The dropout counters.

use super::*;

/// Every way the audio thread can lose (part of) a block, counted so a
/// glitch is visible instead of silent, plus what a live input lost.
/// Owned by `AudioEngine`, survives stream rebuilds. The audio thread
/// only ever `fetch_add`s (Relaxed); the GUI reads a `snapshot`, may
/// `reset`, and adds each input's losses as it sees them grow
/// (`add_input_losses`: a capture counts its own, since its thread has
/// no engine to reach). Printing happens on the GUI side, never from the
/// audio thread.
#[derive(Default)]
pub struct DropoutCounters {
    /// The callback took longer than its block's real-time budget.
    pub overrun_blocks: AtomicU64,
    /// A gap in the output timeline, as the backend detects it
    /// (`StreamEvents::xrun`).
    pub xruns: AtomicU64,
    /// An error the audio backend reported for the stream, or the stream
    /// ending (`StreamEvents`).
    pub stream_errors: AtomicU64,
    /// The callback panicked; that block was silent.
    pub panicked_blocks: AtomicU64,
    /// The tempo map could not be read (cannot happen: only the callback locks it); the
    /// block was silent and the playhead did not move.
    pub tempo_map_missed: AtomicU64,
    /// A track's instrument was busy: that track lost a block.
    pub lost_instrument_lock: AtomicU64,
    /// An effect chain or slot was busy: that effect was bypassed (dry)
    /// for a block.
    pub lost_effect_lock: AtomicU64,
    /// Input capture blocks whose take audio didn't fit the take ring (a
    /// slow disk); the take got silence there (`InputLosses`).
    pub take_audio_lost: AtomicU64,
    /// Monitor input dropped: its ring was full or too far behind.
    pub monitor_overflows: AtomicU64,
    /// Blocks that found too little monitor input queued (a gap).
    pub monitor_starved: AtomicU64,
    /// Plugin restarts the host ran (CLAP `request_restart`): that plugin's
    /// track was silent, or its effect dry, for the few blocks of the
    /// cycle. Not a lost block (no lock was missed), so not in
    /// `dropout_total`; counted by the GUI thread.
    pub plugin_restarts: AtomicU64,
    /// A live MIDI event the recorder never got: the capture queue was
    /// full (the GUI stopped draining it). The sound was unaffected.
    pub midi_capture_dropped: AtomicU64,
    /// A note event for an effect that takes a track's MIDI that did not
    /// fit a full note log or delay queue: the receiving effect missed it.
    pub midi_events_dropped: AtomicU64,
    /// A per-track buffer (output, sidechain tap, note log) was busy when
    /// the graph wanted it. The graph guarantees no overlap, so this
    /// stays 0; a count means a scheduling bug (or a GUI edit mid-block).
    /// Not in `dropout_total`.
    pub graph_buffer_miss: AtomicU64,
    /// An Audio Output Bus's sum that reached no hardware port: the backend's extra-output
    /// buffer was not the block's length, or the callback was split into chunks (which
    /// the extra outputs cannot follow). That port heard silence for the block.
    pub hardware_out_lost: AtomicU64,
    /// Blocks the mixer rendered on the callback thread alone (the graph is
    /// off, a light song needs no helper, 9+ output channels, or a render).
    /// Not a loss, so not in `dropout_total`.
    pub graph_serial_blocks: AtomicU64,
    /// Graph runs in which an invited worker woke later than the wake p99
    /// plus a quarter block: another program held its core. Not in
    /// `dropout_total`.
    pub graph_worker_late: AtomicU64,
    /// Times the graph gave a worker back to other programs (late wakes or
    /// CPU pressure). Not in `dropout_total`.
    pub graph_backoffs: AtomicU64,
    /// Cause-log entries (`cost_log.rs`) that did not fit a full ring and
    /// were dropped; only ever nonzero with `SLIMPHONIC_COST_LOG` set. Not in
    /// `dropout_total`.
    pub cost_log_dropped: AtomicU64,
    /// A JACK capture device's feed was busy for a cycle: that input has a gap of silence
    /// in its takes and its monitor (`jack/input.rs`).
    pub input_feed_missed: AtomicU64,
    /// Frames a sandboxed plugin's slot played as its input because the live host child was
    /// late (`plugin_sandbox`); added by the GUI (`NativeGui::take_child_news`). The
    /// pipeline's priming, a reset, the delay growing to a longer call and a dead child's slot
    /// (reported once, in the Status bar and the slot) are not counted.
    pub sandbox_late_frames: AtomicU64,
    /// Calls a sandboxed plugin's slot did not send its host child, which was a whole ring
    /// behind; their frames play as input. Added by the GUI, as above.
    pub sandbox_skipped_calls: AtomicU64,
    /// Blocks in which a plugin (an instrument or an effect, whatever its format) wrote a
    /// NaN, an infinity or an absurd magnitude: that plugin's whole block was silenced
    /// (`plugin_readouts::AudioGuard`). Not a gap that rendering again would close: an
    /// offline render reports it apart from the lost blocks (`RenderEnd::bad_audio_blocks`).
    pub plugin_bad_audio: AtomicU64,
}

/// The name of `DropoutCounters::plugin_bad_audio`.
pub const PLUGIN_BAD_AUDIO: &str = "plugin_bad_audio";

/// How many counters there are; `named` returns exactly this many.
const COUNTER_COUNT: usize = 23;

/// What the CPU popup's four default readings are called and mean.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Reading {
    Gaps,
    Late,
    OtherAudio,
    Midi,
}

impl Reading {
    /// The popup's four readings, in the order it shows them.
    pub const ALL: [Reading; 4] = [
        Reading::Gaps,
        Reading::Late,
        Reading::OtherAudio,
        Reading::Midi,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Reading::Gaps => "Gaps in the sound",
            Reading::Late => "Blocks rendered too late",
            Reading::OtherAudio => "Other lost audio",
            Reading::Midi => "Lost MIDI events",
        }
    }

    pub fn hover(self) -> &'static str {
        match self {
            Reading::Gaps => "The audio device ran dry (xruns): you heard a click or a gap.",
            Reading::Late => {
                "A block took longer than its time to render (overrun_blocks); often heard as a gap."
            }
            Reading::OtherAudio => {
                "A block or a plugin's output was lost another way: a crash caught in a block, a \
                 busy plugin, a stream error, or recorded or monitored input that was lost."
            }
            Reading::Midi => {
                "Notes or controller events that were dropped on the way to a plugin, a recording \
                 or a MIDI port."
            }
        }
    }
}

/// What a counter counts, which decides where it shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CounterKind {
    /// Lost sound or MIDI: in the popup's total and in one reading.
    Loss(Reading),
    /// A plugin asked for a restart: not a loss live, a gap in an offline render
    /// (`lost_offline`).
    Requested,
    /// Describes the track graph or the cause log, not a loss.
    Diagnostic,
}

/// One counter's identity: its name, kind and the line the popup's Details list shows.
#[derive(Clone, Copy, Debug)]
pub struct Counter {
    pub name: &'static str,
    pub kind: CounterKind,
    pub label: &'static str,
    /// An offline render that counted any of these has a gap in its file
    /// (`RenderEnd::lost_blocks`).
    pub gap_when_offline: bool,
}

impl Counter {
    const fn new(name: &'static str, kind: CounterKind) -> Self {
        Self {
            name,
            kind,
            label: name,
            gap_when_offline: false,
        }
    }

    /// Marks a counter whose every count is a gap in an offline render.
    const fn gap_offline(mut self) -> Self {
        self.gap_when_offline = true;
        self
    }

    /// A diagnostic, which the Details list marks as not counted.
    const fn diagnostic(name: &'static str, label: &'static str) -> Self {
        Self {
            name,
            kind: CounterKind::Diagnostic,
            label,
            gap_when_offline: false,
        }
    }

    /// Counted in the popup's total and one of its readings.
    pub fn is_loss(&self) -> bool {
        matches!(self.kind, CounterKind::Loss(_))
    }
}

/// A `DropoutCounters` reading: each counter and its value, in a fixed order.
pub type DropoutSnapshot = [(Counter, u64); COUNTER_COUNT];

impl DropoutCounters {
    pub(super) fn named(&self) -> [(Counter, &AtomicU64); COUNTER_COUNT] {
        use CounterKind::Loss;
        use Reading::*;
        [
            (
                Counter::new("overrun_blocks", Loss(Late)),
                &self.overrun_blocks,
            ),
            (Counter::new("xruns", Loss(Gaps)), &self.xruns),
            (
                Counter::new("stream_errors", Loss(OtherAudio)),
                &self.stream_errors,
            ),
            (
                Counter::new("panicked_blocks", Loss(OtherAudio)).gap_offline(),
                &self.panicked_blocks,
            ),
            (
                Counter::new("tempo_map_missed", Loss(OtherAudio)).gap_offline(),
                &self.tempo_map_missed,
            ),
            (
                Counter::new("lost_instrument_lock", Loss(OtherAudio)).gap_offline(),
                &self.lost_instrument_lock,
            ),
            (
                Counter::new("lost_effect_lock", Loss(OtherAudio)).gap_offline(),
                &self.lost_effect_lock,
            ),
            (
                Counter::new("take_audio_lost", Loss(OtherAudio)),
                &self.take_audio_lost,
            ),
            (
                Counter::new("monitor_overflows", Loss(OtherAudio)),
                &self.monitor_overflows,
            ),
            (
                Counter::new("monitor_starved", Loss(OtherAudio)),
                &self.monitor_starved,
            ),
            (
                Counter::new("plugin_restarts", CounterKind::Requested).gap_offline(),
                &self.plugin_restarts,
            ),
            (
                Counter::new("midi_capture_dropped", Loss(Midi)),
                &self.midi_capture_dropped,
            ),
            (
                Counter::new("midi_events_dropped", Loss(Midi)),
                &self.midi_events_dropped,
            ),
            (
                Counter::diagnostic("graph_buffer_miss", "graph buffer misses (not counted)"),
                &self.graph_buffer_miss,
            ),
            (
                Counter::new("hardware_out_lost", Loss(OtherAudio)),
                &self.hardware_out_lost,
            ),
            (
                Counter::diagnostic(
                    "graph_serial_blocks",
                    "blocks the graph ran serially (not counted)",
                ),
                &self.graph_serial_blocks,
            ),
            (
                Counter::diagnostic(
                    "graph_worker_late",
                    "graph runs with a late worker (not counted)",
                ),
                &self.graph_worker_late,
            ),
            (
                Counter::diagnostic(
                    "graph_backoffs",
                    "workers given back to other programs (not counted)",
                ),
                &self.graph_backoffs,
            ),
            (
                Counter::diagnostic(
                    "cost_log_dropped",
                    "cause-log entries dropped (not counted)",
                ),
                &self.cost_log_dropped,
            ),
            (
                Counter::new("input_feed_missed", Loss(OtherAudio)),
                &self.input_feed_missed,
            ),
            (
                Counter::new("sandbox_late_frames", Loss(OtherAudio)),
                &self.sandbox_late_frames,
            ),
            (
                Counter::new("sandbox_skipped_calls", Loss(OtherAudio)),
                &self.sandbox_skipped_calls,
            ),
            (
                Counter::new(PLUGIN_BAD_AUDIO, Loss(OtherAudio)),
                &self.plugin_bad_audio,
            ),
        ]
    }

    /// GUI thread: adds what an input lost since it was last looked at.
    pub fn add_input_losses(&self, delta: crate::audio_input::InputLosses) {
        self.take_audio_lost
            .fetch_add(delta.take_loss_blocks, Ordering::Relaxed);
        self.monitor_overflows
            .fetch_add(delta.monitor_overflows, Ordering::Relaxed);
        self.monitor_starved
            .fetch_add(delta.monitor_starved, Ordering::Relaxed);
    }

    pub fn snapshot(&self) -> DropoutSnapshot {
        self.named()
            .map(|(counter, c)| (counter, c.load(Ordering::Relaxed)))
    }

    pub fn reset(&self) {
        for (_, c) in self.named() {
            c.store(0, Ordering::Relaxed);
        }
    }

    /// Audio-thread increment; a no-op for 0 so callers can pass a
    /// "misses this block" count without a branch of their own.
    pub(super) fn add(counter: &AtomicU64, n: u32) {
        if n > 0 {
            counter.fetch_add(n as u64, Ordering::Relaxed);
        }
    }
}

/// The number the Top menu's "⚠ N" shows: the sum of the counters that are losses.
pub fn dropout_total(snapshot: &DropoutSnapshot) -> u64 {
    snapshot
        .iter()
        .filter(|(counter, _)| counter.is_loss())
        .map(|(_, n)| n)
        .sum()
}

/// What one of the popup's four readings sums.
pub fn dropout_reading(snapshot: &DropoutSnapshot, reading: Reading) -> u64 {
    snapshot
        .iter()
        .filter(|(counter, _)| counter.kind == CounterKind::Loss(reading))
        .map(|(_, n)| n)
        .sum()
}

/// What a GUI-side reader has already added to the counters from a queue whose
/// drops only the queue knows (`DropsSeen::new_drops`).
#[derive(Default)]
pub struct DropsSeen(AtomicU64);

impl DropsSeen {
    /// GUI thread: how many drops `total` holds beyond the last call's.
    pub fn new_drops(&self, total: u64) -> u64 {
        total.saturating_sub(self.0.swap(total, Ordering::Relaxed))
    }
}

/// `name=value` for every non-zero counter, space-separated (test messages).
#[cfg(test)]
pub fn dropout_breakdown(snapshot: &DropoutSnapshot) -> String {
    snapshot
        .iter()
        .filter(|(_, n)| *n > 0)
        .map(|(counter, n)| format!("{}={n}", counter.name))
        .collect::<Vec<_>>()
        .join(" ")
}
