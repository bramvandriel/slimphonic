//! Ableton Link, the session side: switching it on and off (exclusive with Follow MIDI clock),
//! the per-frame poll that turns the session's tempo into `external_bpm`, and the tempo the user
//! sets going the other way. The audio half is `link_sync/audio.rs`.

use eframe::egui;

use crate::app_state::{AlignRefs, Launch};
use crate::link_sync::LinkReading;
use crate::midi_sync::{phase_lock, SyncChoice, SyncMode};
use crate::SlimphonicApp;

/// While Link is on the GUI draws at least this often, so a peer's tempo shows with the window
/// idle (Follow asks every 250 ms).
const REPAINT_SECS: f64 = 0.1;
/// A block serial that stood still this long means no callback runs.
const CALLBACK_STALL_SECS: f64 = 0.25;
/// The least a launch instant must lie ahead of now to be heard in time; the engine's own
/// latency and periods (`anchor_safe_lead_ns`) raise it. Closer than that, it moves to the
/// next bar.
const LAUNCH_MIN_LEAD_NS: u64 = 50_000_000;
/// A launch instant that moved by more than a frame at 48 kHz is posted again.
const LAUNCH_REPOST_NS: u64 = 21_000;
/// Dropped stamps are logged at most this often.
const DROP_LOG_SECS: f64 = 1.0;

impl SlimphonicApp {
    /// The one entry for switching Link: remembered across restarts. A session that cannot be
    /// made leaves Link off with a Status warning.
    pub(crate) fn set_link_enabled(&mut self, on: bool, ctx: &egui::Context) {
        if on == self.link.on {
            return;
        }
        if on {
            if let Err(why) = self.enable_link(ctx) {
                self.status.warn(format!("Ableton Link is not on: {why}."));
                return;
            }
        } else {
            self.disable_link();
        }
        if let Err(e) = crate::settings::save_link_enabled(on) {
            self.status
                .error(format!("Could not save the Ableton Link setting: {e}"));
        }
    }

    /// The Start Stop Sync checkbox: remembered across restarts; the poll hands it to the
    /// session.
    pub(crate) fn set_link_start_stop_sync(&mut self, on: bool) {
        self.link.start_stop_sync = on;
        if let Err(e) = crate::settings::save_link_start_stop_sync(on) {
            self.status
                .error(format!("Could not save the Start Stop Sync setting: {e}"));
        }
    }

    /// Start-up: Link comes back if it was left on, once the engine exists.
    pub(crate) fn start_up_link(&mut self, ctx: &egui::Context) {
        self.link.start_stop_sync = crate::settings::load_link_start_stop_sync();
        if crate::settings::load_link_enabled() {
            if let Err(why) = self.enable_link(ctx) {
                self.status.warn(format!("Ableton Link is not on: {why}."));
            }
        }
    }

    fn enable_link(&mut self, ctx: &egui::Context) -> Result<(), String> {
        let audio = self.audio.as_ref().ok_or("there is no audio engine")?;
        let session = (self.link.factory)(f64::from(self.tempo_bpm)).map_err(|e| e.0)?;
        session.enable(true).map_err(|e| e.0)?;
        audio.link().enable(session);
        audio.link().set_quantum(self.time_sig().quarters_per_bar());
        self.link.on = true;
        self.link.disabling = false;
        self.link.forget_play_state(false);
        if self.playing {
            self.send_link_align();
        }
        if self.midi_sync.settings().mode == SyncMode::FollowClock {
            self.choose_midi_sync(SyncChoice::Internal, ctx);
            self.status
                .info("Follow MIDI clock is off: Ableton Link sets the tempo.");
        }
        Ok(())
    }

    fn disable_link(&mut self) {
        self.link.on = false;
        self.link.alone_since = None;
        self.link.refs = None;
        self.link.launch = None;
        self.link.forget_play_state(false);
        self.release_phase_lock();
        self.tempo_row.external_bpm = None;
        if let Some(audio) = &self.audio {
            self.link.disabling = !audio.link().disable(audio.has_stream());
        }
    }

    /// Choosing Follow MIDI clock while Link is on turns Link off.
    pub(crate) fn link_yields_to_follow(&mut self) {
        if self.link.on {
            self.disable_link();
            if let Err(e) = crate::settings::save_link_enabled(false) {
                self.status
                    .error(format!("Could not save the Ableton Link setting: {e}"));
            }
            self.status
                .info("Ableton Link is off: Follow MIDI clock sets the tempo.");
        }
    }

    /// Once a frame, beside `poll_midi_sync`: the session's tempo with peers, our own alone.
    pub(crate) fn poll_link_sync(&mut self, ctx: &egui::Context) {
        let Some(audio) = &self.audio else { return };
        if !self.link.on && !self.link.disabling {
            return;
        }
        let link = audio.link();
        let serial = audio.block_serial();
        if serial != self.link.seen_serial {
            self.link.seen_serial = serial;
            self.link.seen_at = self.ui_time;
        }
        let no_callback =
            !audio.has_stream() || self.ui_time - self.link.seen_at > CALLBACK_STALL_SECS;
        let gone = link.collect(no_callback);
        if !self.link.on {
            self.link.disabling = !gone;
            return;
        }
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(REPAINT_SECS));
        // An export, a Listen or a Groovebox Play plays locally: not announced to peers, the tempo stays put.
        if self.plays_locally() {
            self.link.launch = None;
            self.release_phase_lock();
            return;
        }
        let want = self.link.start_stop_sync;
        if self.link.sync_applied != want && link.set_start_stop_sync(want) {
            self.link.forget_play_state(want);
        }
        if no_callback {
            link.app_tick(crate::live_events::now_ns);
        }
        link.set_quantum(self.time_sig().quarters_per_bar());
        let reading = link.reading();
        let alone = reading.as_ref().is_none_or(|r| r.stamp.num_peers == 0);
        match (alone, self.link.alone_since) {
            (true, None) => self.link.alone_since = Some(self.ui_time),
            (false, Some(_)) => self.link.alone_since = None,
            _ => {}
        }
        if let Some(reading) = &reading {
            let stamp = reading.stamp;
            self.tempo_row.external_bpm = (stamp.num_peers > 0).then_some(stamp.tempo_bpm as f32);
        }
        let dropped = link.dropped_stamps();
        if dropped > self.link.logged_dropped && self.ui_time - self.link.logged_at >= DROP_LOG_SECS
        {
            eprintln!("[link] {dropped} stamps dropped (clock reads too far apart)");
            self.link.logged_dropped = dropped;
            self.link.logged_at = self.ui_time;
        }
        if let Some(reading) = &reading {
            self.poll_link_launch(reading);
            self.poll_link_start_stop(reading);
        }
        // The answer is waited for at frame speed (a late read costs a bar); then the instant
        // is re-read about every frame.
        match self.link.launch {
            Some(l) if l.at_ns.is_none() => {
                crate::ui::pace::keep_moving(ctx, crate::ui::pace::Pace::Motion)
            }
            Some(_) => ctx.request_repaint_after(std::time::Duration::from_millis(16)),
            None => {}
        }
        if !self.playing {
            self.release_phase_lock();
        } else if let Some(reading) = reading {
            self.steer_link(&reading);
        }
    }

    /// Once a frame while Link is on and the transport plays: where Link's timeline says the
    /// song is, at the stamp's instant, compared with where we play it, as the shared lock
    /// (`steer_to`) holds it. Link's beat is measured from the applied align's reference pair
    /// against the beats played, so a loop wrap or a local seek is no error.
    pub(crate) fn steer_link(&mut self, reading: &LinkReading) {
        let align = reading.align;
        // Only a stamp that carries the latest align says anything about it.
        if align.seq == 0 || align.seq != self.link.align_seq {
            return;
        }
        if self.link.refs.is_none_or(|r| r.applied != align) {
            self.link.refs = Some(AlignRefs {
                applied: align,
                link_beat: align.link_beat,
                played_beats: align.beats_played,
            });
            self.release_phase_lock();
        }
        let (Some(refs), Some(audio)) = (self.link.refs, self.audio.as_ref()) else {
            return;
        };
        // Each stamp steers once.
        if reading.our_ns == self.midi_sync.phase.last_tick_ns {
            return;
        }
        let at_ns = reading.our_ns;
        let map = self.played_map();
        let Some(crate::audio::HeardBeats {
            song: heard,
            played,
        }) = audio.heard_beats_at(at_ns as i64, &map)
        else {
            return;
        };
        let s = reading.stamp;
        // Link's beat at the clock reading's own instant (the stamp's is the heard one).
        // not song time: Link's beat clock, its tempo in beats per minute over microseconds
        let link_beat = s.beat - (s.at_us - s.link_now_us) as f64 * s.tempo_bpm / 60e6;
        let raw = (link_beat - refs.link_beat) - (played - refs.played_beats);
        let wide = std::mem::take(&mut self.link.wide_next) && s.num_peers > 0;
        let error = if wide {
            phase_lock::wrap_phase(raw, self.time_sig().quarters_per_bar())
        } else {
            phase_lock::wrap_beat_phase(raw)
        };
        if let Some(moved) = self.steer_to(error, heard, at_ns, at_ns, &map) {
            // Our song moved by `moved`, and the whole quantum the first comparison wrapped
            // away is not an error either: the raw difference is about 0 again.
            if let Some(refs) = &mut self.link.refs {
                refs.link_beat += raw - error + moved;
            }
        }
    }

    /// Asks Link to put our song beat on its timeline at the next playing block. Not during an
    /// export: its pass is not announced to peers.
    pub(crate) fn send_link_align(&mut self) {
        self.post_link_align(false);
    }

    /// The align of a start: with Start Stop Sync on it tells the session the song plays in
    /// the same commit.
    pub(crate) fn send_link_start_align(&mut self) {
        self.post_link_align(true);
    }

    fn post_link_align(&mut self, announce: bool) {
        let Some(audio) = self
            .audio
            .as_ref()
            .filter(|_| self.link.on && !self.plays_locally())
        else {
            return;
        };
        if announce && self.link.sync_applied {
            let (seq, epoch) = audio.link().request_align_playing();
            self.link.align_seq = seq;
            self.link.announced = Some((epoch, true));
        } else {
            self.link.align_seq = audio.link().request_align();
        }
        self.link.wide_next = true;
    }

    /// Tells the session our song stopped (Start Stop Sync on, not during an export). Nothing
    /// is sent when the session already shows a stop, as after a peer's.
    pub(crate) fn announce_link_stop(&mut self) {
        let Some(audio) = self
            .audio
            .as_ref()
            .filter(|_| self.link.on && self.link.sync_applied && !self.plays_locally())
        else {
            return;
        };
        if self.link.announced.is_none() && self.link.seen_playing == Some(false) {
            return;
        }
        let epoch = audio.link().request_playing(false);
        self.link.announced = Some((epoch, false));
    }

    /// Once a frame with Start Stop Sync applied: a play state that changed without our
    /// announcing it is a peer's. Our own announcement is answered by the reading that carries
    /// its epoch, and the first reading after the option was applied is only the baseline, so
    /// a session that already plays does not start us.
    fn poll_link_start_stop(&mut self, reading: &LinkReading) {
        if !self.link.sync_applied {
            return;
        }
        let playing = reading.stamp.playing != 0;
        if let Some((epoch, on)) = self.link.announced {
            if reading.epoch < epoch {
                return;
            }
            self.link.announced = None;
            self.link.seen_playing = Some(on);
        }
        match self.link.seen_playing {
            None if reading.our_ns > self.link.baseline_after_ns => {
                self.link.seen_playing = Some(playing);
            }
            Some(seen) if seen != playing => {
                self.link.seen_playing = Some(playing);
                self.follow_peer_play_state(playing);
            }
            _ => {}
        }
    }

    /// A peer's start launches us from the start position the way Play does (quantized, no
    /// announcement: the session already plays); its stop pauses. A launch of ours that
    /// waits is not started twice.
    fn follow_peer_play_state(&mut self, playing: bool) {
        let counting_in = self.audio.as_ref().is_some_and(|a| a.is_counting_in());
        if playing {
            if self.playing || counting_in || self.link.launch.is_some() {
                return;
            }
            self.stop_clip_preview();
            self.stop_clip_play();
            self.start_link_launch(false);
        } else if self.link.launch.is_some() {
            self.cancel_link_launch();
        } else {
            self.pause_transport();
        }
    }

    /// The playhead was moved: alone Link follows it (an align); with peers the session's bars
    /// stay (`link_seek_target` kept the phase).
    pub(crate) fn link_align_after_seek(&mut self) {
        if self.playing && !self.link_has_peers() {
            self.send_link_align();
        }
    }

    pub(crate) fn link_has_peers(&self) -> bool {
        self.link_peers() > 0
    }

    /// The peers in the newest reading (0 without one).
    fn link_peers(&self) -> usize {
        self.audio
            .as_ref()
            .and_then(|a| a.link().reading())
            .map_or(0, |r| r.stamp.num_peers as usize)
    }

    /// What the Top menu shows of Ableton Link this frame.
    pub(crate) fn link_view(&self) -> crate::ui::link_ui::LinkView {
        let alone = self.link.alone_since.map_or(0.0, |t| self.ui_time - t);
        crate::ui::link_ui::link_view(self.link.on, self.link_peers(), alone)
    }

    /// How far the wait for a launch has come, for the Play button's fill.
    pub(crate) fn link_launch_progress(&self) -> Option<f32> {
        self.link.launch_progress(crate::live_events::now_ns())
    }

    /// Where a seek to `beat` lands: while the song plays beside peers, in the same place of
    /// the bar the playhead is in now (fractions kept), so the session's bars stay ours.
    pub(crate) fn link_seek_target(&self, beat: f32) -> f32 {
        let (Some(audio), true) = (&self.audio, self.playing && self.link_has_peers()) else {
            return beat;
        };
        let quantum = self.time_sig().quarters_per_bar();
        let bar_start = (f64::from(beat) / quantum).floor() * quantum;
        (bar_start + f64::from(audio.playhead_beats()).rem_euclid(quantum)) as f32
    }

    /// Play with peers: asks Link for a launch of the song at the playhead; the song starts when
    /// the reading with its answer arrives (`poll_link_launch`). False when the play is not one
    /// to launch (Link off, alone, an export running): the caller starts as usual.
    /// `announce`: with Start Stop Sync on, the launch also tells the session the song plays.
    pub(crate) fn start_link_launch(&mut self, announce: bool) -> bool {
        let beat = self.audio.as_ref().map(|a| a.playhead_beats());
        match beat {
            Some(beat) if self.link_has_peers() => self.post_link_launch(beat, announce),
            _ => false,
        }
    }

    fn post_link_launch(&mut self, beat: f32, announce: bool) -> bool {
        let Some(audio) = self
            .audio
            .as_ref()
            .filter(|_| self.link.on && !self.plays_locally())
        else {
            return false;
        };
        let announce = announce && self.link.sync_applied;
        let seq = if announce {
            let (seq, epoch) = audio.link().request_launch_playing(f64::from(beat));
            self.link.announced = Some((epoch, true));
            seq
        } else {
            audio.link().request_launch(f64::from(beat))
        };
        self.link.launch = Some(Launch {
            seq,
            announced: announce,
            beat,
            posted_ns: crate::live_events::now_ns(),
            starts_base: audio.transport_stamps().play_starts,
            bars_late: 0,
            at_ns: None,
        });
        true
    }

    /// A seek while a launch waits: the launch starts over from the new position, the same way
    /// Play makes one (a plain seek would drop the hold and start the song at once).
    pub(crate) fn relaunch_link_at(&mut self, beat: f32) {
        let announce = self.link.launch.is_some_and(|l| l.announced);
        self.stop_transport_at(beat);
        self.post_link_launch(beat, announce);
    }

    /// Escape or a second Play while a launch waits: a plain Stop, nothing plays.
    pub(crate) fn cancel_link_launch(&mut self) {
        if let Some(launch) = self.link.launch {
            self.stop_transport_at(launch.beat);
        }
    }

    /// A launch's lifecycle, once a frame. The reading that answers it gives the instant Link's
    /// beat is the start position, on our clock, and the song starts anchored there; every later
    /// reading while it waits gives that instant again, so a tempo change moves the anchor with
    /// it. The lock then holds the song from the first frame: the refs are the start's own pair.
    fn poll_link_launch(&mut self, reading: &LinkReading) {
        let Some(launch) = self.link.launch else {
            return;
        };
        let Some(audio) = &self.audio else { return };
        let started = audio.transport_stamps().play_starts > launch.starts_base;
        let now = crate::live_events::now_ns();
        let lead_ns = audio.anchor_safe_lead_ns().max(LAUNCH_MIN_LEAD_NS);
        // Over once the engine plays it; an instant already this close is not moved any more.
        if started {
            self.link.launch = None;
            return;
        }
        if launch.at_ns.is_some_and(|at| at < now + lead_ns) {
            return;
        }
        let align = reading.align;
        if align.seq > launch.seq {
            // A newer align replaced it: it never reaches Link.
            self.link.launch = None;
            return;
        }
        if align.seq != launch.seq || align.link_beat != f64::from(launch.beat) {
            return;
        }
        let s = reading.stamp;
        let quantum = self.time_sig().quarters_per_bar();
        // Link's microseconds to the beat `bars` quanta after the start position, from the beat
        // it reads at `at_us`, on its clock, then across to ours through the pair read together
        // (`link_now_us`, `our_ns`).
        let instant_ns = |bars: u32| {
            // not song time: Link's beat clock, its tempo in beats per minute over microseconds
            let wait_us =
                (f64::from(launch.beat) + f64::from(bars) * quantum - s.beat) * 60e6 / s.tempo_bpm;
            reading.our_ns as f64 + (s.at_us as f64 + wait_us - s.link_now_us as f64) * 1e3
        };
        // not song time: a bar of Link's beats at its tempo, in nanoseconds
        let bar_ns = quantum * 60e9 / s.tempo_bpm;
        // An instant the engine could no longer hear in time would start the song late and
        // off the bar: it waits for the same beat of the next bar instead.
        let short = (now + lead_ns) as f64 - instant_ns(launch.bars_late);
        let bars = launch.bars_late
            + if short > 0.0 {
                (short / bar_ns).ceil() as u32
            } else {
                0
            };
        let at_ns = instant_ns(bars) as u64;
        let first = launch.at_ns.is_none();
        if !first && at_ns.abs_diff(launch.at_ns.unwrap_or(0)) <= LAUNCH_REPOST_NS {
            return;
        }
        self.link.launch = Some(Launch {
            at_ns: Some(at_ns),
            bars_late: bars,
            ..launch
        });
        let refs = AlignRefs {
            applied: align,
            link_beat: f64::from(launch.beat) + f64::from(bars) * quantum,
            played_beats: 0.0,
        };
        // The hold is as long as a bar and a second beyond the one it waits for.
        let max_ahead_ns = (2.0 * bar_ns) as i64 + 1_000_000_000;
        if first {
            self.link.align_seq = launch.seq;
            self.link.wide_next = false;
            self.release_phase_lock();
            self.link.refs = Some(refs);
            self.link.own_start = true;
            self.start_transport_now_within(Some(launch.beat), at_ns, max_ahead_ns);
            self.link.own_start = false;
        } else {
            self.link.refs = Some(refs);
            if let Some(audio) = &self.audio {
                audio.seek_anchored_within(launch.beat, at_ns, max_ahead_ns);
            }
        }
    }

    /// The one write of the user's own tempo (field, Tap, undo and redo): the project's tempo,
    /// and with Link on the session's too.
    pub(crate) fn write_own_tempo(&mut self, bpm: f32) {
        self.tempo_bpm = bpm;
        self.post_link_tempo();
    }

    /// A loaded or blank project's tempo: with peers the session's stays and the project's sits
    /// underneath; alone the session takes it.
    pub(crate) fn offer_project_tempo_to_link(&mut self) {
        if !self.link_has_peers() {
            self.post_link_tempo();
        }
    }

    fn post_link_tempo(&self) {
        if let Some(audio) = self
            .audio
            .as_ref()
            .filter(|_| self.link.on && !self.plays_locally())
        {
            audio.link().request_tempo(f64::from(self.tempo_bpm));
        }
    }

    /// Quit: the callback has stopped, so the session is destroyed here, on the GUI thread.
    pub(crate) fn shut_down_link(&mut self) {
        if let Some(audio) = &mut self.audio {
            audio.stop_stream();
            audio.link().disable(false);
        }
        self.link.on = false;
    }
}
