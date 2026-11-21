//! Ableton Link, the session side: switching it on and off (exclusive with Follow MIDI clock),
//! the per-frame poll that turns the session's tempo into `external_bpm`, and the tempo the user
//! sets going the other way. The audio half is `link_sync/audio.rs`.

use eframe::egui;

use crate::midi_sync::{SyncChoice, SyncMode};
use crate::SlimphonicApp;

/// While Link is on the GUI draws at least this often, so a peer's tempo shows with the window
/// idle (Follow asks every 250 ms).
const REPAINT_SECS: f64 = 0.1;
/// A block serial that stood still this long means no callback runs.
const CALLBACK_STALL_SECS: f64 = 0.25;
/// Dropped stamps are logged at most this often.
const DROP_LOG_SECS: f64 = 1.0;

impl SlimphonicApp {
    /// The one entry for switching Link: remembered across restarts. A session that cannot be
    /// made leaves Link off with a Status warning.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "the sync menu's entry calls it (U12)")
    )]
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
                .error(format!("Could not save the Link setting: {e}"));
        }
    }

    /// Start-up: Link comes back if it was left on, once the engine exists.
    pub(crate) fn start_up_link(&mut self, ctx: &egui::Context) {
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
        if self.midi_sync.settings().mode == SyncMode::FollowClock {
            self.choose_midi_sync(SyncChoice::Internal, ctx);
            self.status
                .info("Follow MIDI clock is off: Ableton Link sets the tempo.");
        }
        Ok(())
    }

    fn disable_link(&mut self) {
        self.link.on = false;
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
                    .error(format!("Could not save the Link setting: {e}"));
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
        let gone = link.collect();
        if !self.link.on {
            self.link.disabling = !gone;
            return;
        }
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(REPAINT_SECS));
        // An export holds the app: its pass is not announced to peers and the tempo stays put.
        if audio.is_rendering() {
            return;
        }
        let serial = audio.block_serial();
        if serial != self.link.seen_serial {
            self.link.seen_serial = serial;
            self.link.seen_at = self.ui_time;
        }
        if !audio.has_stream() || self.ui_time - self.link.seen_at > CALLBACK_STALL_SECS {
            link.app_tick(crate::live_events::now_ns);
        }
        link.set_quantum(self.time_sig().quarters_per_bar());
        if let Some(reading) = link.reading() {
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
        let peers = self
            .audio
            .as_ref()
            .and_then(|a| a.link().reading())
            .is_some_and(|r| r.stamp.num_peers > 0);
        if !peers {
            self.post_link_tempo();
        }
    }

    fn post_link_tempo(&self) {
        if let Some(audio) = self
            .audio
            .as_ref()
            .filter(|a| self.link.on && !a.is_rendering())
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
