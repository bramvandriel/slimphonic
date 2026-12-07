//! External MIDI clock sync, the session side: switching modes from the
//! BPM field's menu, and applying what a followed clock says through the
//! same transport paths as the Top menu (see `midi_sync.rs`).

use eframe::egui;

use crate::midi_sync::{self, phase_lock, FollowCommand, SyncChoice, SyncMode};
use crate::tempo_map::TempoMap;
use crate::SlimphonicApp;

/// The trim reaches the tempo map at most this often (every change of the map is published to
/// the engine and rescales its playhead), and only for a change worth that.
const TRIM_APPLY_INTERVAL_SECS: f64 = 0.05;
const TRIM_APPLY_STEP: f64 = 2e-5;
/// A Continue's position heard this close (seconds) to where we already play is the phase
/// lock's to trim: a seek would only be a glitch. Below what the ear takes for a jump and
/// well above the lock's 0.5 ms settled error.
const IN_SYNC_SECS: f64 = 0.003;

impl SlimphonicApp {
    /// The BPM field's sync menu picked `choice`.
    pub(crate) fn choose_midi_sync(&mut self, choice: SyncChoice, ctx: &egui::Context) {
        if matches!(choice, SyncChoice::Follow(_)) {
            self.link_yields_to_follow();
        }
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
            // Link's tempo and its lock's trim, while it is on, are not ours to clear.
            if !self.link.on {
                self.tempo_row.follow_trim = 0.0;
                self.tempo_row.external_bpm = None;
            }
            return;
        }
        // The "EXT" marker and the clock-lost note need a redraw even
        // while nothing else moves.
        ctx.request_repaint_after(std::time::Duration::from_millis(250));
        let Some(shared) = self.midi_sync.follow_shared() else {
            return;
        };
        self.follow_clock_frame(&shared);
        let lost = midi_sync::clock_lost(
            shared
                .last_tick_ns
                .load(std::sync::atomic::Ordering::Relaxed),
            crate::live_events::now_ns(),
        );
        if lost {
            self.release_phase_lock();
        }
        if lost && self.playing && !self.plays_locally() && !self.midi_sync.loss_reported {
            self.midi_sync.loss_reported = true;
            self.status.warn(format!(
                "External MIDI clock lost; playing on at {:.2} BPM.",
                self.played_bpm()
            ));
        } else if !lost {
            self.midi_sync.loss_reported = false;
        }
    }

    /// Once a frame while following: the clock's commands, phase and tempo. A song that plays
    /// locally (a Listen, an export) drops the commands: a missed Start is picked up at the
    /// next one.
    pub(crate) fn follow_clock_frame(&mut self, shared: &midi_sync::FollowShared) {
        let commands = shared.take_commands();
        if self.plays_locally() {
            return;
        }
        for command in commands {
            self.apply_follow_command(command);
        }
        self.steer_phase(shared);
        self.follow_measured_tempo(shared);
    }

    /// Once a frame while following: the tempo measured from the clock, through the gate that
    /// keeps the field from flickering on jitter. It becomes the live override, not the project's tempo.
    fn follow_measured_tempo(&mut self, shared: &midi_sync::FollowShared) {
        if let Some(measured) = shared.measured_bpm() {
            if let Some(bpm) = self
                .midi_sync
                .gate
                .update(self.played_bpm(), measured, self.ui_time)
            {
                self.tempo_row.external_bpm = Some(bpm);
            }
        }
    }

    /// A Start, Continue or Song Position was applied: the clock is at `beats` on its next
    /// tick, and the lock starts over.
    fn note_follow_reference(&mut self, beats: f64) {
        self.release_phase_lock();
        let phase = &mut self.midi_sync.phase;
        phase.reference_beats = beats;
        phase.references_applied += 1;
    }

    /// The lock lets go: no trim on the followed tempo, nothing remembered of the error.
    pub(crate) fn release_phase_lock(&mut self) {
        self.midi_sync.phase.lock.reset();
        self.midi_sync.phase.last_tick_ns = 0;
        self.midi_sync.phase.last_error_beats = None;
        self.tempo_row.follow_trim = 0.0;
    }

    /// Once a frame while following: compares where the clock says the song is, at its latest
    /// tick, with where we play it at that instant, and steers the followed tempo's trim by
    /// the difference (`midi_sync::phase_lock`). A jump is re-anchored once instead: the
    /// transport is put on the clock's position as an anchored start is. Not playing: nothing
    /// to hold.
    fn steer_phase(&mut self, shared: &midi_sync::FollowShared) {
        let Some(audio) = self.audio.as_ref().filter(|_| self.playing) else {
            self.release_phase_lock();
            return;
        };
        let phase = &self.midi_sync.phase;
        // A Song Position waits for its Continue: ticks until then have no position to match.
        // A master that locates while running may send none, so after one beat of clock the
        // position is applied, where the clock is by now, and the lock goes on from there.
        if let Some(position) = phase.pending_position {
            let due = shared.tick_stamp().filter(|s| {
                s.epoch == phase.references_applied && s.ticks >= midi_sync::PPQN as u64
            });
            if let Some(stamp) = due {
                let clock = f64::from(position) + (stamp.ticks - 1) as f64 / midi_sync::PPQN as f64;
                let at_ns = stamp.at_ns.saturating_add_signed(midi_sync::offset_ns(
                    self.midi_sync.settings().follow_offset_ms,
                ));
                self.midi_sync.phase.pending_position = None;
                self.release_phase_lock();
                self.start_transport_now(Some(clock as f32), at_ns);
            }
            return;
        }
        let Some(stamp) = shared
            .tick_stamp()
            .filter(|s| s.epoch == phase.references_applied && s.at_ns != phase.last_tick_ns)
        else {
            return;
        };
        // The Follow offset moves where the clock is read, as it moves the anchor of a start.
        let at_ns = stamp.at_ns.saturating_add_signed(midi_sync::offset_ns(
            self.midi_sync.settings().follow_offset_ms,
        ));
        let map = self.played_map();
        let Some(heard) = audio.song_beat_heard_at(at_ns as i64, &map) else {
            return;
        };
        let clock = phase.reference_beats + (stamp.ticks - 1) as f64 / midi_sync::PPQN as f64;
        // Phase within a beat: a loop wrap or a local seek by whole beats is no error.
        let beats_error = phase_lock::wrap_beat_phase(clock - heard);
        self.steer_to(beats_error, heard, stamp.at_ns, at_ns, &map);
    }

    /// The lock both Follow MIDI clock and Ableton Link hold (they are exclusive, so one state,
    /// `midi_sync.phase`, serves both): `error_beats` is how far the source is ahead of what
    /// we hear at `heard` (a song beat, already wrapped), measured at `tick_ns`; a jump
    /// re-anchors the transport at `anchor_ns` and returns the beats it actually moved by, otherwise
    /// the lock's trim reaches the tempo row.
    pub(crate) fn steer_to(
        &mut self,
        beats_error: f64,
        heard: f64,
        tick_ns: u64,
        anchor_ns: u64,
        map: &TempoMap,
    ) -> Option<f64> {
        let audio = self.audio.as_ref()?;
        let phase = &mut self.midi_sync.phase;
        let dt = match phase.last_tick_ns {
            0 => 0.0,
            last => tick_ns.saturating_sub(last) as f64 / 1e9,
        };
        phase.last_tick_ns = tick_ns;
        // The raw error flipping across the wrap would be averaged into nonsense.
        if phase
            .last_error_beats
            .is_some_and(|previous| (beats_error - previous).abs() > 0.25)
        {
            phase.lock.forget_smoothing();
        }
        phase.last_error_beats = Some(beats_error);
        let error_secs = map.seconds_at(heard + beats_error) - map.seconds_at(heard);
        let beat_secs = map.seconds_at(1.0) - map.seconds_at(0.0);
        if phase
            .lock
            .update(error_secs, dt, phase_lock::reanchor_limit_secs(beat_secs))
        {
            // Our own position moves by the error: the nearest beat-phase match.
            let target = (heard + beats_error).max(0.0);
            audio.seek_anchored(target as f32, anchor_ns);
            phase.last_error_beats = None;
            #[cfg(test)]
            {
                phase.reanchors += 1;
            }
            self.tempo_row.follow_trim = 0.0;
            return Some(target - heard);
        }
        let wanted = phase.lock.trim();
        let due = self.ui_time - phase.trim_applied_at >= TRIM_APPLY_INTERVAL_SECS;
        if due && (wanted - self.tempo_row.follow_trim).abs() > TRIM_APPLY_STEP {
            self.tempo_row.follow_trim = wanted;
            phase.trim_applied_at = self.ui_time;
        }
        None
    }

    fn apply_follow_command(&mut self, command: FollowCommand) {
        // The Follow offset moves the anchor: later (+) plays later against the clock.
        let offset = midi_sync::offset_ns(self.midi_sync.settings().follow_offset_ms);
        let shifted = |at_ns: u64| at_ns.saturating_add_signed(offset);
        match command {
            FollowCommand::Start { at_ns } => {
                self.midi_sync.phase.pending_position = None;
                self.start_transport_now(Some(0.0), shifted(at_ns));
                self.note_follow_reference(0.0);
            }
            FollowCommand::Continue { at_ns } => self.follow_continue(shifted(at_ns)),
            FollowCommand::Stop => {
                self.midi_sync.phase.pending_position = None;
                self.pause_transport();
                self.release_phase_lock();
            }
            FollowCommand::SongPosition(sixteenths) => {
                let beats = midi_sync::spp_to_beats(sixteenths);
                self.midi_sync.phase.pending_position = Some(beats);
                // Playing, the Continue that follows places us in one anchored seek; a seek
                // here too would play from the position un-anchored first. Stopped, the
                // playhead shows it at once.
                if !self.playing {
                    self.seek_transport(beats);
                }
                self.note_follow_reference(f64::from(beats));
            }
        }
    }

    /// MIDI's Continue resumes from the last Song Position, or from where a Stop left the
    /// playhead. Already playing it carries no position of its own: nothing moves.
    fn follow_continue(&mut self, at_ns: u64) {
        let pending = self.midi_sync.phase.pending_position.take();
        let heard = self
            .audio
            .as_ref()
            .filter(|_| self.playing)
            .and_then(|audio| audio.song_beat_heard_at(at_ns as i64, &self.played_map()));
        let Some(position) = pending else {
            let reference = match heard {
                Some(heard) => heard,
                None => self
                    .audio
                    .as_ref()
                    .map_or(0.0, |a| f64::from(a.playhead_beats())),
            };
            if !self.playing {
                self.start_transport_now(None, at_ns);
            }
            self.note_follow_reference(reference);
            return;
        };
        let map = self.played_map();
        let in_sync = heard.is_some_and(|heard| {
            (map.seconds_at(heard) - map.seconds_at(f64::from(position))).abs() < IN_SYNC_SECS
        });
        if !in_sync {
            self.start_transport_now(Some(position), at_ns);
        }
        self.note_follow_reference(f64::from(position));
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
    use crate::audio_backend::fake::FakeDriver;
    use crate::loop_range::LoopRange;
    use crate::midi_sync::{
        handle_clock_message, FollowCommand, FollowShared, MidiSync, MidiSyncSettings, SyncMode,
        TempoEstimator,
    };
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
        // Heard at 21.33 + 21.33 ms plus the master lateness: 2048 frames and that in, then
        // the block plays 1024 more.
        let audio = app.audio.as_ref().unwrap();
        let frames = audio.playhead_beats() as f64 * 24_000.0;
        let expected = 3072.0 + audio.heard_lateness_frames() as f64;
        assert!((frames - expected).abs() < 4.0, "{frames}");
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
        let audio = app.audio.as_ref().unwrap();
        let frames = audio.playhead_beats() as f64 * 24_000.0 - 96_000.0;
        let expected = 2048.0 + audio.heard_lateness_frames() as f64;
        assert!((frames - expected).abs() < 4.0, "{frames}");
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

    /// A clock master at `bpm` for the phase-lock tests, on the fake backend's synthetic
    /// clock: `Start` at `start_ns`, then a tick every 1/24 beat.
    struct Master {
        shared: FollowShared,
        estimator: TempoEstimator,
        bpm: f64,
        start_ns: u64,
        sent: u64,
    }

    impl Master {
        fn new(bpm: f64) -> Self {
            Self {
                shared: FollowShared::default(),
                estimator: TempoEstimator::new(),
                bpm,
                start_ns: 0,
                sent: 0,
            }
        }

        fn send(&mut self, at_ns: u64, message: &[u8]) {
            handle_clock_message(
                &mut self.estimator,
                &self.shared,
                at_ns / 1000,
                at_ns,
                message,
            );
        }

        /// Every tick due by `now_ns`, arriving exactly on time.
        fn deliver_until(&mut self, now_ns: u64) {
            let period_ns = 60e9 / self.bpm / 24.0;
            while self.start_ns as f64 + self.sent as f64 * period_ns <= now_ns as f64 {
                let at = self.start_ns as f64 + self.sent as f64 * period_ns;
                self.send(at as u64, &[0xF8]);
                self.sent += 1;
            }
        }
    }

    const BLOCK: usize = 256;

    /// A follower at 120 BPM on a 48 kHz fake backend, `latency_ms` of output latency, its
    /// first block already pumped.
    fn follower(latency_ms: u64) -> (SlimphonicApp, FakeDriver) {
        let (backend, driver) = FakeBackend::new((48_000, 48_000));
        driver.set_output_latency_ns(latency_ms * 1_000_000);
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        let mut app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
        app.midi_sync = MidiSync::new(MidiSyncSettings {
            mode: SyncMode::FollowClock,
            ..Default::default()
        });
        app.tempo_bpm = 120.0;
        app.tempo_row.from_outside = true;
        assert!(driver.pump(BLOCK));
        (app, driver)
    }

    /// The fake clock after `blocks` blocks.
    fn block_ns(blocks: u64) -> u64 {
        blocks * BLOCK as u64 * 1_000_000_000 / 48_000
    }

    /// The master sends Start now and the app applies it as `poll_midi_sync` would.
    fn start_master(app: &mut SlimphonicApp, master: &mut Master, now_ns: u64) {
        master.start_ns = now_ns;
        master.send(now_ns, &[0xFA]);
        for command in master.shared.take_commands() {
            app.apply_follow_command(command);
        }
    }

    /// Runs `blocks` more blocks from block `from`: the master's ticks arrive, the frame's
    /// steer runs and the map goes to the engine as the frame update does. Returns the
    /// largest phase error seen (seconds, absolute) before a steer.
    fn run_blocks(
        app: &mut SlimphonicApp,
        driver: &FakeDriver,
        master: &mut Master,
        from: u64,
        blocks: u64,
    ) -> f64 {
        let mut worst = 0.0f64;
        for b in from..from + blocks {
            assert!(driver.pump(BLOCK));
            master.deliver_until(block_ns(b + 1));
            app.ui_time += BLOCK as f64 / 48_000.0;
            if let Some(error) = phase_error(app, master) {
                worst = worst.max(error.abs());
            }
            app.steer_phase(&master.shared);
            app.audio.as_ref().unwrap().publish_map(app.played_map());
        }
        worst
    }

    /// The phase error at the master's latest tick, in seconds: the clock minus what is heard,
    /// within a beat.
    fn phase_error(app: &SlimphonicApp, master: &Master) -> Option<f64> {
        let stamp = master.shared.tick_stamp()?;
        let map = app.played_map();
        let heard = app
            .audio
            .as_ref()?
            .song_beat_heard_at(stamp.at_ns as i64, &map)?;
        let clock = app.midi_sync.phase.reference_beats + (stamp.ticks - 1) as f64 / 24.0;
        let wrapped = crate::midi_sync::phase_lock::wrap_beat_phase(clock - heard);
        Some(map.seconds_at(heard + wrapped) - map.seconds_at(heard))
    }

    /// 14 s of a clock 0.033 % faster than the project tempo (the song's default length wraps
    /// at 16 s): the played tempo is trimmed up, the BPM the field shows is not touched, and
    /// the phase stays within a few ms.
    #[test]
    fn a_slightly_faster_clock_is_followed_by_a_trim_the_displayed_tempo_never_shows() {
        let (mut app, driver) = follower(20);
        let mut master = Master::new(120.04);
        start_master(&mut app, &mut master, block_ns(1));
        let worst = run_blocks(&mut app, &driver, &mut master, 1, 2_625);
        assert!(worst < 0.003, "worst phase error {} ms", worst * 1e3);
        assert_eq!(app.tempo_bpm, 120.0);
        let played = app.played_map().start_bpm;
        assert!(played > 120.0 && played < 120.1, "played {played}");
        let error = phase_error(&app, &master).unwrap();
        assert!(error.abs() < 0.003, "phase error {} ms", error * 1e3);
    }

    /// An anchored start whose anchor was lost (the callback took the seek before `playing`)
    /// shows as a large error: one re-anchor pulls it in, and the trim stays calm after it.
    #[test]
    fn a_dropped_start_anchor_is_pulled_in_by_one_re_anchor() {
        let (mut app, driver) = follower(150);
        let mut master = Master::new(120.0);
        start_master(&mut app, &mut master, block_ns(1));
        // What the race leaves: the seek without its anchor.
        app.audio.as_ref().unwrap().seek(0.0);
        let worst = run_blocks(&mut app, &driver, &mut master, 1, 60);
        assert!(
            worst > 0.1,
            "late by the output latency: {} ms",
            worst * 1e3
        );
        assert_eq!(
            app.midi_sync.phase.reanchors, 1,
            "one shift of our position"
        );
        let after = run_blocks(&mut app, &driver, &mut master, 61, 1_000);
        assert!(after < 0.2, "{} ms", after * 1e3);
        let error = phase_error(&app, &master).unwrap();
        assert!(error.abs() < 0.003, "phase error {} ms", error * 1e3);
        assert!(app.tempo_row.follow_trim.abs() < 5e-4);
    }

    /// A follower looping 4 bars while the clock runs on for 20 s (two and a half loops): the
    /// wrap is whole beats, so the lock never re-anchors, the trim stays calm and the phase
    /// holds across every wrap.
    #[test]
    fn a_follower_looping_its_own_four_bars_is_never_re_anchored_by_the_wrap() {
        let (mut app, driver) = follower(20);
        app.begin_loop_range_edit();
        app.apply_loop_range_edit(crate::loop_range::LoopRange::new(0.0, 16.0).unwrap());
        app.end_loop_range_edit();
        app.push_song_loop(app.audio.as_ref().unwrap());
        let mut master = Master::new(120.0);
        start_master(&mut app, &mut master, block_ns(1));
        let worst = run_blocks(&mut app, &driver, &mut master, 1, 3_750);
        let beat = app.audio.as_ref().unwrap().playhead_beats();
        assert!(beat < 16.0, "it looped: {beat}");
        assert!(worst < 0.002, "worst phase error {} ms", worst * 1e3);
        assert_eq!(app.midi_sync.phase.reanchors, 0);
        assert!(app.tempo_row.follow_trim.abs() < 1e-4);
    }

    /// A local seek by whole beats while following changes no phase.
    #[test]
    fn a_follower_seeked_by_eight_beats_keeps_its_phase_and_is_not_re_anchored() {
        let (mut app, driver) = follower(20);
        let mut master = Master::new(120.0);
        start_master(&mut app, &mut master, block_ns(1));
        run_blocks(&mut app, &driver, &mut master, 1, 600);
        let at = app.audio.as_ref().unwrap().playhead_beats();
        app.seek_transport(at + 8.0);
        let worst = run_blocks(&mut app, &driver, &mut master, 601, 600);
        assert!(app.audio.as_ref().unwrap().playhead_beats() > at + 8.0);
        assert!(worst < 0.003, "worst phase error {} ms", worst * 1e3);
        assert_eq!(app.midi_sync.phase.reanchors, 0);
    }

    /// A follower playing in sync, then the master jumps to `sixteenths` (Song Position, then
    /// Continue stamped now). Returns how many frames the follower's playhead is ahead of where
    /// that position, heard at the stamp, has reached after one more block.
    fn frames_ahead_after_a_jump(sixteenths: u16) -> f64 {
        let (mut app, driver) = follower(20);
        let mut master = Master::new(120.0);
        start_master(&mut app, &mut master, block_ns(1));
        run_blocks(&mut app, &driver, &mut master, 1, 100);
        app.apply_follow_command(FollowCommand::SongPosition(sixteenths));
        // The Continue follows its Song Position by a few blocks, as the sender's does.
        run_blocks(&mut app, &driver, &mut master, 101, 4);
        let stamp = block_ns(105);
        app.apply_follow_command(FollowCommand::Continue { at_ns: stamp });
        assert!(driver.pump(BLOCK));
        let audio = app.audio.as_ref().unwrap();
        // The block just pumped is heard one output latency after the clock's reading before it.
        let heard_at = stamp as f64 + 20e6;
        let expected = (heard_at - stamp as f64) * 48_000.0 / 1e9
            + BLOCK as f64
            + audio.heard_lateness_frames() as f64
            + sixteenths as f64 * 6_000.0;
        audio.playhead_beats() as f64 * 24_000.0 - expected
    }

    /// The owner's two-instance case: a follower already playing is placed by the Song
    /// Position and Continue the sender's wrap emits, at the moment that position is heard:
    /// the head start the engine has over the speakers is not counted again.
    #[test]
    fn a_follower_playing_through_a_wrap_is_placed_at_the_sent_position_not_ahead_of_it() {
        let ahead = frames_ahead_after_a_jump(0);
        assert!(ahead.abs() < 8.0, "ahead by {ahead} frames");
    }

    #[test]
    fn a_follower_playing_is_placed_at_a_non_zero_song_position_exactly() {
        let ahead = frames_ahead_after_a_jump(32);
        assert!(ahead.abs() < 8.0, "ahead by {ahead} frames");
    }

    /// A follower whose own loop wraps at the sender's wrap is in sync already: the Song
    /// Position and Continue move it by nothing, the playhead runs on without a seek.
    #[test]
    fn a_follower_already_in_sync_at_the_wrap_passes_through_it_without_a_seek() {
        let (mut app, driver) = follower(20);
        app.begin_loop_range_edit();
        app.apply_loop_range_edit(crate::loop_range::LoopRange::new(0.0, 4.0).unwrap());
        app.end_loop_range_edit();
        app.push_song_loop(app.audio.as_ref().unwrap());
        let mut master = Master::new(120.0);
        start_master(&mut app, &mut master, block_ns(1));
        // 4 beats are 2 s: 375 blocks.
        run_blocks(&mut app, &driver, &mut master, 1, 374);
        let wrap = block_ns(376);
        master.start_ns = wrap;
        master.sent = 0;
        master.send(wrap, &[0xF2, 0, 0]);
        master.send(wrap, &[0xFB]);
        for command in master.shared.take_commands() {
            app.apply_follow_command(command);
        }
        let loop_frames = 96_000.0;
        let mut last = app.audio.as_ref().unwrap().playhead_beats() as f64 * 24_000.0;
        for b in 375..475 {
            run_blocks(&mut app, &driver, &mut master, b, 1);
            let now = app.audio.as_ref().unwrap().playhead_beats() as f64 * 24_000.0;
            let step = (now - last).rem_euclid(loop_frames);
            assert!(
                (step - BLOCK as f64).abs() < 2.0,
                "block {b} moved {step} frames"
            );
            last = now;
        }
        assert_eq!(app.midi_sync.phase.reanchors, 0);
    }

    /// A Continue with no Song Position before it, while already playing, carries no position:
    /// nothing is seeked.
    #[test]
    fn a_bare_continue_while_playing_seeks_nothing() {
        let (mut app, driver) = follower(20);
        let mut master = Master::new(120.0);
        start_master(&mut app, &mut master, block_ns(1));
        run_blocks(&mut app, &driver, &mut master, 1, 100);
        let before = app.audio.as_ref().unwrap().playhead_beats() as f64 * 24_000.0;
        app.apply_follow_command(FollowCommand::Continue {
            at_ns: block_ns(101),
        });
        assert!(driver.pump(BLOCK));
        let after = app.audio.as_ref().unwrap().playhead_beats() as f64 * 24_000.0;
        assert!(
            (after - before - BLOCK as f64).abs() < 2.0,
            "moved {}",
            after - before
        );
    }

    /// A follower playing in sync, then the master sends Song Position 32 (bar 3) at block 101
    /// and its clock runs on from there, with a Continue at block `continue_at` when given.
    /// Returns the app and the master after `blocks` blocks from the Song Position.
    fn jumped_follower(
        continue_at: Option<u64>,
        blocks: u64,
    ) -> (SlimphonicApp, FakeDriver, Master) {
        let (mut app, driver) = follower(20);
        let mut master = Master::new(120.0);
        start_master(&mut app, &mut master, block_ns(1));
        run_blocks(&mut app, &driver, &mut master, 1, 100);
        master.start_ns = block_ns(101);
        master.sent = 0;
        master.send(block_ns(101), &[0xF2, 32, 0]);
        for command in master.shared.take_commands() {
            app.apply_follow_command(command);
        }
        for b in 101..101 + blocks {
            if continue_at == Some(b) {
                master.send(block_ns(b), &[0xFB]);
                for command in master.shared.take_commands() {
                    app.apply_follow_command(command);
                }
            }
            run_blocks(&mut app, &driver, &mut master, b, 1);
        }
        (app, driver, master)
    }

    /// Where the sent position and the clock since it put the song, in beats, at block `end`.
    fn clock_beats_at(end: u64) -> f64 {
        8.0 + (block_ns(end) - block_ns(101)) as f64 / 1e9 * 2.0
    }

    /// A master that locates while running and never sends a Continue: after one beat of clock
    /// the position is applied and the lock steers on from there.
    #[test]
    fn a_song_position_while_playing_with_no_continue_is_applied_after_one_beat_of_clock() {
        let (app, driver, mut master) = jumped_follower(None, 100);
        assert!(app.midi_sync.phase.pending_position.is_none());
        assert!(driver.pump(BLOCK));
        let playhead = f64::from(app.audio.as_ref().unwrap().playhead_beats());
        assert!(
            (playhead - clock_beats_at(202)).abs() < 0.3,
            "at {playhead}, the clock says {}",
            clock_beats_at(202)
        );
        // The lock holds the song on the clock again: a faster clock is trimmed, not ignored.
        let mut app = app;
        master.bpm = 120.04;
        run_blocks(&mut app, &driver, &mut master, 202, 600);
        assert!(
            phase_error(&app, &master).is_some_and(|e| e.abs() < 0.005),
            "{:?}",
            phase_error(&app, &master)
        );
    }

    /// A Continue inside the beat places the song as it always did, with no second seek after
    /// the beat.
    #[test]
    fn a_song_position_with_a_continue_inside_the_beat_is_placed_once_by_the_continue() {
        let (app, _driver, _master) = jumped_follower(Some(104), 130);
        assert!(app.midi_sync.phase.pending_position.is_none());
        assert_eq!(app.midi_sync.phase.reanchors, 0);
        let playhead = f64::from(app.audio.as_ref().unwrap().playhead_beats());
        assert!(
            (playhead - clock_beats_at(231)).abs() < 0.3,
            "at {playhead}"
        );
    }

    /// Start plays from 0 whatever Song Position came before it, and a Stop forgets one.
    #[test]
    fn a_start_ignores_a_pending_song_position_and_a_stop_forgets_it() {
        let (backend, driver) = FakeBackend::new((48_000, 48_000));
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        let mut app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
        app.apply_follow_command(FollowCommand::SongPosition(32));
        app.apply_follow_command(FollowCommand::Start { at_ns: 0 });
        assert!(driver.pump(256));
        assert!(app.audio.as_ref().unwrap().playhead_beats() < 0.1);
        app.apply_follow_command(FollowCommand::SongPosition(32));
        app.apply_follow_command(FollowCommand::Stop);
        assert!(driver.pump(256));
        app.apply_follow_command(FollowCommand::Continue { at_ns: 0 });
        assert!(driver.pump(256));
        let at = app.audio.as_ref().unwrap().playhead_beats();
        assert!(
            at < 1.0,
            "resumed from the stopped position, not bar 3: {at}"
        );
    }

    /// Following a 100 BPM clock in a 120 BPM project plays 100 and shows 100, while the
    /// project keeps its 120: no unsaved work, no undo step, no change of what a frozen track's
    /// digest reads; Internal plays 120 again.
    #[test]
    fn following_a_100_bpm_clock_leaves_the_120_bpm_project_alone() {
        let (mut app, driver) = follower(0);
        app.mark_saved();
        let key = app.change_key();
        let mark = app.undo_mark();
        let mut master = Master::new(100.0);
        start_master(&mut app, &mut master, block_ns(1));
        for chunk in 0..10 {
            run_blocks(&mut app, &driver, &mut master, 1 + chunk * 50, 50);
            app.follow_measured_tempo(&master.shared);
        }
        assert!(
            // The phase lock's trim steers the played tempo a little around the clock's.
            (app.played_map().start_bpm - 100.0).abs() < 0.5,
            "played tempo {} {} {:?}",
            app.played_map().start_bpm,
            app.tempo_bpm,
            master.shared.measured_bpm()
        );
        assert_eq!(
            app.played_bpm(),
            100.0,
            "what the BPM field shows and plays"
        );
        assert_eq!(app.tempo_bpm, 120.0, "the project's tempo");
        assert!(!app.has_unsaved_work());
        assert!(!app.made_step_since(mark));
        assert_eq!(app.change_key(), key, "what a frozen track's digest reads");
        app.midi_sync = MidiSync::new(MidiSyncSettings::default());
        app.poll_midi_sync(&egui::Context::default());
        app.refresh_tempo_row();
        assert_eq!(
            app.played_map().start_bpm,
            120.0,
            "Internal plays the project's tempo"
        );
    }

    /// Without a followed clock nothing steers the tempo.
    #[test]
    fn internal_and_send_modes_never_trim_the_map() {
        for mode in [SyncMode::Internal, SyncMode::SendClock] {
            let (mut app, _driver) = follower(0);
            app.midi_sync = MidiSync::new(MidiSyncSettings {
                mode,
                ..Default::default()
            });
            app.tempo_row.follow_trim = 0.004;
            app.refresh_tempo_row();
            app.poll_midi_sync(&egui::Context::default());
            assert_eq!(app.tempo_row.follow_trim, 0.0, "{mode:?}");
            assert_eq!(app.played_map().start_bpm, 120.0, "{mode:?}");
            assert_eq!(app.played_bpm(), app.tempo_bpm, "{mode:?}");
        }
    }

    /// A lost clock leaves the override in place (the song plays on at it); it ends with
    /// following, and a stop does not end it.
    #[test]
    fn the_outside_tempo_outlives_a_lost_clock_and_a_stop_and_ends_with_following() {
        let (mut app, driver) = follower(0);
        let mut master = Master::new(100.0);
        start_master(&mut app, &mut master, block_ns(1));
        run_blocks(&mut app, &driver, &mut master, 1, 100);
        app.follow_measured_tempo(&master.shared);
        assert_eq!(app.played_bpm(), 100.0);
        app.pause_transport();
        assert_eq!(app.played_bpm(), 100.0, "a stop keeps it");
        assert_eq!(app.tempo_bpm, 120.0);
        app.midi_sync = MidiSync::new(MidiSyncSettings::default());
        app.poll_midi_sync(&egui::Context::default());
        app.refresh_tempo_row();
        assert_eq!(app.tempo_row.external_bpm, None, "ending following ends it");
        assert_eq!(app.played_bpm(), 120.0);
    }
}
