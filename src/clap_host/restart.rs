//! A real `request_restart`: CLAP's cycle on the shared suspend handshake
//! (`plugin_restart.rs`, which documents the handshake itself).
//!
//! `request_restart` (and a port rescan that needs the plugin inactive)
//! only sets `ATTENTION_RESTART`; the GUI's per-frame pass then calls
//! `ClapMainThread::service_restart`, which runs `ClapPluginCore::restart`:
//! the audio half calls `stop_processing` itself at its next visit
//! (`ClapPluginCore::stop_processing_here`), then the main thread runs
//! `deactivate`, `activate` at the same rate and block size,
//! `start_processing` and the warm-up block (both on an audio-role thread),
//! re-reads the audio ports and the note dialect, and hands the new port
//! buffers back through the handshake's `Mailbox`.

use super::*;
use crate::plugin_gui::{RestartContext, RestartReport};
pub(crate) use crate::plugin_restart::RestartLimiter;
#[cfg(test)]
use crate::plugin_restart::{
    IDLE, MAX_RESTARTS, QUIET_TO_RECOVER, RESUME, SUSPENDED, SUSPEND_REQUESTED,
};

/// What a restart hands the audio half: buffers for the ports the plugin
/// declares after `activate`, and the dialect for notes.
pub(super) struct RestartHandoff {
    pub(super) ports: PortBuffers,
    pub(super) note_dialect: u32,
    pub(super) has_note_port: bool,
    pub(super) has_note_output: bool,
    /// An effect's list for the notes it sends, built here when the restart
    /// may have turned a note output on; the audio half swaps it in.
    pub(super) notes_out: Option<crate::note_log::NoteList>,
    /// An effect's event list sized for its (new) note port, built here on
    /// the main thread so the audio half only swaps it in. An instrument's
    /// own list is always note-sized and ignores it.
    pub(super) events: Option<EventList>,
}

/// The handshake's shared state, in `ClapPluginCore::restart`.
pub(crate) type RestartHandshake = crate::plugin_restart::RestartHandshake<RestartHandoff>;

/// How a restart went, for `ClapMainThread::service_restart`.
pub(super) struct RestartResult {
    /// Activated and processing again; `false` if the plugin refused, when
    /// it stays inactive (or stopped) and the audio half leaves it alone.
    pub(super) started: bool,
    /// Whether the new ports include a sidechain input.
    pub(super) has_sidechain: bool,
}

impl ClapPluginCore {
    /// The whole restart (`plugin_restart::RestartHandshake::run`) with
    /// CLAP's cycle. Main thread. `None` if it couldn't start (the audio
    /// lock was busy while no audio thread answered): nothing changed, try
    /// again later.
    pub(super) fn restart(&self, ctx: &RestartContext) -> Option<RestartResult> {
        self.restart.run(
            ctx,
            || self.stop_processing(),
            || {
                let started = self.activate_and_start(self.sample_rate(), self.max_block);
                let mut ports = self.query_ports();
                let note_dialect = self.note_dialect();
                let has_note_port = self.has_note_input();
                let has_note_output = self.has_note_output();
                if started {
                    self.warm_up(&mut ports, self.max_block);
                }
                let has_sidechain = ports.has_sidechain();
                let events =
                    has_note_port.then(|| effect_event_list(self.param_ids.len(), has_note_port));
                (
                    RestartHandoff {
                        ports,
                        note_dialect,
                        has_note_port,
                        has_note_output,
                        notes_out: has_note_output.then(crate::note_log::NoteList::preallocated),
                        events,
                    },
                    RestartResult {
                        started,
                        has_sidechain,
                    },
                )
            },
        )
    }
}

impl ClapMainThread {
    /// `NativeGui::service_restart` for CLAP. Requests the plugin makes
    /// during the cycle (from `activate`, the warm-up block, a port rescan
    /// it sends while inactive) answer that same cycle, so they are
    /// dropped once it is done; the ports and latency are re-read anyway.
    pub(super) fn restart(&mut self, ctx: &RestartContext) -> Option<RestartReport> {
        let readouts = &self.core.host_data.readouts;
        let name = self.core.host_data.guard.name.as_str();
        if let Err(report) = self.restart_limiter.admit_or_report("clap", name) {
            return report;
        }
        let Some(result) = self.core.restart(ctx) else {
            // The audio lock was busy and no audio thread answered: the
            // request stays, for the next frame.
            readouts.request_attention(crate::plugin_readouts::ATTENTION_RESTART);
            return None;
        };
        self.restart_limiter.record(std::time::Instant::now());
        readouts.take_attention_bit(crate::plugin_readouts::ATTENTION_RESTART);
        // The ports' names, the voice count and the latency may all have
        // changed with the new activation.
        // SAFETY: main thread; the reference ends here.
        unsafe { self.core.gui_host() }.audio_port_names = None;
        self.voice_info = self.core.read_voice_info();
        readouts.take_attention_bit(crate::plugin_readouts::ATTENTION_LATENCY);
        let latency = crate::plugin_gui::NativeGui::query_latency(self);
        if result.started {
            Some(RestartReport::Restarted {
                latency,
                has_sidechain: result.has_sidechain,
            })
        } else {
            eprintln!(
                "[clap] {}: refused to activate or start processing after a restart",
                self.core.host_data.guard.name.as_str()
            );
            Some(RestartReport::Refused {
                has_sidechain: result.has_sidechain,
            })
        }
    }
}

#[cfg(test)]
#[path = "restart_tests.rs"]
mod tests;
