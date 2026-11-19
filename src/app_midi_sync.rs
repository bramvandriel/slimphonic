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
            self.status.warn(message);
        }
    }

    /// Once a frame: keeps the sync port connected and, while following,
    /// applies the clock's transport commands and tempo.
    pub(crate) fn poll_midi_sync(&mut self, ctx: &egui::Context) {
        if let Some(message) = self
            .midi_sync
            .keep_connected(self.ui_time, ctx, self.audio.as_ref())
        {
            self.status.warn(message);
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
            self.status.warn(format!(
                "External MIDI clock lost; playing on at {:.2} BPM.",
                self.tempo_bpm
            ));
        } else if !lost {
            self.midi_sync.loss_reported = false;
        }
    }

    fn apply_follow_command(&mut self, command: FollowCommand) {
        // The Follow offset moves the anchor: later (+) plays later against the clock.
        let shifted = |at_ns: u64| {
            at_ns.saturating_add_signed(midi_sync::offset_ns(
                self.midi_sync.settings().follow_offset_ms,
            ))
        };
        match command {
            FollowCommand::Start { at_ns } => self.start_transport_now(Some(0.0), shifted(at_ns)),
            FollowCommand::Continue { at_ns } => self.start_transport_now(None, shifted(at_ns)),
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
        let (backend, driver) = FakeBackend::new((48_000, 48_000));
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        let mut app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
        app.begin_loop_range_edit();
        app.apply_loop_range_edit(LoopRange::new(1.0, 2.0).unwrap());
        app.end_loop_range_edit();
        app.seek_transport(3.0);
        app.push_song_loop(app.audio.as_ref().unwrap());

        app.apply_follow_command(FollowCommand::Start { at_ns: 0 });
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

    /// A Start posts a seek anchored at its arrival and plays; the block that applies it is
    /// heard later than that, so the playhead is already ahead of the song start.
    #[test]
    fn a_follow_start_plays_from_0_advanced_by_the_time_since_it_arrived() {
        let (backend, driver) = FakeBackend::new((48_000, 48_000));
        driver.set_output_latency_ns(21_333_333);
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        let mut app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
        assert!(driver.pump(1024));
        // The fake's clock is at 1024 frames (21.33 ms); the Start arrived at 0.
        app.apply_follow_command(FollowCommand::Start { at_ns: 0 });
        assert!(app.playing);
        assert!(driver.pump(1024));
        // Heard at 21.33 + 21.33 ms: 2048 frames in, then the block plays 1024 more.
        let frames = app.audio.as_ref().unwrap().playhead_beats() as f64 * 24_000.0;
        assert!((frames - 3072.0).abs() < 4.0, "{frames}");
    }

    /// A Continue resumes from where a Stop left the playhead, advanced the same way.
    #[test]
    fn a_follow_continue_resumes_from_the_stopped_position_advanced_by_the_lost_time() {
        let (backend, driver) = FakeBackend::new((48_000, 48_000));
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        let mut app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
        app.seek_transport(4.0);
        assert!(driver.pump(1024));
        app.apply_follow_command(FollowCommand::Stop);
        assert!(!app.playing);
        // Zero output latency: the next block is heard at 21.33 ms, that long after the
        // arrival stamp, so it begins 1024 frames past beat 4 and plays 1024 more.
        app.apply_follow_command(FollowCommand::Continue { at_ns: 0 });
        assert!(app.playing);
        assert!(driver.pump(1024));
        let frames = app.audio.as_ref().unwrap().playhead_beats() as f64 * 24_000.0 - 96_000.0;
        assert!((frames - 2048.0).abs() < 4.0, "{frames}");
    }

    /// The Follow offset shifts the anchor: +5 ms is 240 frames less advanced at 48 kHz,
    /// -5 ms 240 more.
    #[test]
    fn a_follow_offset_moves_the_start_by_that_many_frames() {
        let played = |offset_ms: f32| {
            let (backend, driver) = FakeBackend::new((48_000, 48_000));
            driver.set_output_latency_ns(21_333_333);
            let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
            let mut app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
            app.midi_sync = crate::midi_sync::MidiSync::new(crate::midi_sync::MidiSyncSettings {
                mode: crate::midi_sync::SyncMode::FollowClock,
                follow_offset_ms: offset_ms,
                ..Default::default()
            });
            assert!(driver.pump(1024));
            app.apply_follow_command(FollowCommand::Start { at_ns: 10_000_000 });
            assert!(driver.pump(1024));
            app.audio.as_ref().unwrap().playhead_beats() as f64 * 24_000.0
        };
        let plain = played(0.0);
        assert!((played(5.0) - (plain - 240.0)).abs() < 4.0);
        assert!((played(-5.0) - (plain + 240.0)).abs() < 4.0);
    }

    #[test]
    fn a_follow_stop_and_song_position_work_as_before() {
        let (backend, driver) = FakeBackend::new((48_000, 48_000));
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        let mut app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
        app.apply_follow_command(FollowCommand::SongPosition(16));
        assert!(driver.pump(256));
        assert_eq!(app.audio.as_ref().unwrap().playhead_beats(), 4.0);
        app.apply_follow_command(FollowCommand::Start { at_ns: 0 });
        app.apply_follow_command(FollowCommand::Stop);
        assert!(!app.playing);
    }
}
