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
}

/// A `DropoutCounters` reading: each counter's name and value, in a fixed
/// order.
pub type DropoutSnapshot = [(&'static str, u64); 19];

impl DropoutCounters {
    pub(super) fn named(&self) -> [(&'static str, &AtomicU64); 19] {
        [
            ("overrun_blocks", &self.overrun_blocks),
            ("xruns", &self.xruns),
            ("stream_errors", &self.stream_errors),
            ("panicked_blocks", &self.panicked_blocks),
            ("tempo_map_missed", &self.tempo_map_missed),
            ("lost_instrument_lock", &self.lost_instrument_lock),
            ("lost_effect_lock", &self.lost_effect_lock),
            ("take_audio_lost", &self.take_audio_lost),
            ("monitor_overflows", &self.monitor_overflows),
            ("monitor_starved", &self.monitor_starved),
            ("plugin_restarts", &self.plugin_restarts),
            ("midi_capture_dropped", &self.midi_capture_dropped),
            ("midi_events_dropped", &self.midi_events_dropped),
            ("graph_buffer_miss", &self.graph_buffer_miss),
            ("graph_serial_blocks", &self.graph_serial_blocks),
            ("graph_worker_late", &self.graph_worker_late),
            ("graph_backoffs", &self.graph_backoffs),
            ("cost_log_dropped", &self.cost_log_dropped),
            ("input_feed_missed", &self.input_feed_missed),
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
            .map(|(name, c)| (name, c.load(Ordering::Relaxed)))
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

/// The number the Top menu's "⚠ N" shows: every counter except
/// `stream_errors`, which describes the backend rather than a lost block,
/// `plugin_restarts`, which a plugin asked for, the `graph_*` counters,
/// diagnostics of the track graph, and `cost_log_dropped`.
pub fn dropout_total(snapshot: &DropoutSnapshot) -> u64 {
    snapshot
        .iter()
        .filter(|(name, _)| {
            !matches!(
                *name,
                "stream_errors" | "plugin_restarts" | "cost_log_dropped"
            ) && !name.starts_with("graph_")
        })
        .map(|(_, n)| n)
        .sum()
}

/// `name=value` for every non-zero counter, space-separated (test messages).
#[cfg(test)]
pub fn dropout_breakdown(snapshot: &DropoutSnapshot) -> String {
    snapshot
        .iter()
        .filter(|(_, n)| *n > 0)
        .map(|(name, n)| format!("{name}={n}"))
        .collect::<Vec<_>>()
        .join(" ")
}
