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

#[cfg(test)]
mod tests {
    use crate::audio_backend::fake::FakeBackend;
    use crate::loop_range::LoopRange;
    use crate::midi_sync::FollowCommand;
    use crate::SlimphonicApp;
    use eframe::egui;

    /// A followed clock's Start plays from the song start, as MIDI says,
    /// then loops the range like any play: no special case. The start
    /// position stays.
    #[test]
    fn a_follow_start_with_a_range_plays_from_0_then_loops_the_range() {
        let (backend, driver) = FakeBackend::new((48_000, 48_000), 0);
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        let mut app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
        app.begin_loop_range_edit();
        app.apply_loop_range_edit(LoopRange::new(1.0, 2.0).unwrap());
        app.end_loop_range_edit();
        app.seek_transport(3.0);
        app.push_song_loop(app.audio.as_ref().unwrap());

        app.apply_follow_command(FollowCommand::Start);
        assert!(app.playing);
        assert!(driver.pump(256));
        let audio = app.audio.as_ref().unwrap();
        assert!(audio.playhead_beats() < 0.1, "{}", audio.playhead_beats());
        // 120 BPM: 2 beats are 48 000 frames; 200 blocks are 51 200.
        for _ in 0..200 {
            assert!(driver.pump(256));
        }
        let at = audio.playhead_beats();
        assert!((1.0..2.0).contains(&at), "looped in the range: {at}");
        assert_eq!(app.transport_start.start_beat, 1.0);
    }
}
