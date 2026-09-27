//! External MIDI clock sync, the session side: switching modes from the
//! BPM field's menu, and applying what a followed clock says through the
//! same transport paths as the Top menu (see `midi_sync.rs`).

use eframe::egui;

use crate::midi_sync::{self, FollowCommand, SyncChoice, SyncMode};
use crate::SlimphonicApp;

impl SlimphonicApp {
    /// The BPM field's sync menu picked `choice`.
    pub(crate) fn choose_midi_sync(&mut self, choice: SyncChoice, ctx: &egui::Context) {
        if let Some(message) = self
            .midi_sync
            .choose(choice, self.ui_time, ctx, self.audio.as_ref())
        {
            self.status_message = Some(message);
        }
    }

    /// Once a frame: keeps the sync port connected and, while following,
    /// applies the clock's transport commands and tempo.
    pub(crate) fn poll_midi_sync(&mut self, ctx: &egui::Context) {
        if let Some(message) = self
            .midi_sync
            .keep_connected(self.ui_time, ctx, self.audio.as_ref())
        {
            self.status_message = Some(message);
        }
        if self.midi_sync.settings().mode != SyncMode::FollowClock {
            return;
        }
        // The "EXT" marker and the clock-lost note need a redraw even
        // while nothing else moves.
        ctx.request_repaint_after(std::time::Duration::from_millis(250));
        let Some(shared) = self.midi_sync.follow_shared() else {
            return;
        };
        for command in shared.take_commands() {
            self.apply_follow_command(command);
        }
        if let Some(measured) = shared.measured_bpm() {
            if let Some(bpm) = self
                .midi_sync
                .gate
                .update(self.tempo_bpm, measured, self.ui_time)
            {
                self.tempo_bpm = bpm;
            }
        }
        let lost = midi_sync::clock_lost(
            shared
                .last_tick_ns
                .load(std::sync::atomic::Ordering::Relaxed),
            crate::live_events::now_ns(),
        );
        if lost && self.playing && !self.midi_sync.loss_reported {
            self.midi_sync.loss_reported = true;
            self.status_message = Some(format!(
                "External MIDI clock lost; playing on at {:.2} BPM.",
                self.tempo_bpm
            ));
        } else if !lost {
            self.midi_sync.loss_reported = false;
        }
    }

    fn apply_follow_command(&mut self, command: FollowCommand) {
        match command {
            FollowCommand::Start => self.start_transport_now(Some(0.0)),
            FollowCommand::Continue => self.start_transport_now(None),
            FollowCommand::Stop => self.pause_transport(),
            FollowCommand::SongPosition(sixteenths) => {
                self.seek_transport(midi_sync::spp_to_beats(sixteenths))
            }
        }
    }

    /// Whether the follow clock is arriving right now (for the BPM
    /// field's marker).
    pub(crate) fn midi_clock_receiving(&self) -> bool {
        self.midi_sync.follow_shared().is_some_and(|shared| {
            let last = shared
                .last_tick_ns
                .load(std::sync::atomic::Ordering::Relaxed);
            last != 0 && !midi_sync::clock_lost(last, crate::live_events::now_ns())
        })
    }
}
