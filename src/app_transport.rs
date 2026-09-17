//! `SlimphonyApp`'s main song transport: play/stop, the audio-callback
//! watchdog, and song/loop-length helpers. Not to be confused with
//! `app_clip_preview`'s own separate, standalone audition transport.
//! Split out of `main.rs` (`plans/S.MainRsRefactor.md`) -- purely a
//! file move, no behavior changed.

use crate::{audio, timestamp_str, SlimphonyApp};

impl SlimphonyApp {
    /// Rounds `beat` *down* to the start of whichever bar it falls in —
    /// unlike `snap_beat`, always applied regardless of the fine
    /// snap-grid setting. Used for placing a brand-new MIDI clip (see
    /// `place_new_midi_at`'s handling): a bar boundary is coarse enough
    /// that an accidental click still lands somewhere sane, and "which
    /// bar was I roughly clicking in" is a easier target to hit than any
    /// fine grid line.
    pub(crate) fn floor_to_bar(&self, beat: f32) -> f32 {
        let beats_per_bar = self.time_sig_num.max(1) as f32;
        (beat / beats_per_bar).floor() * beats_per_bar
    }

    /// The furthest beat any placed MIDI or sample clip instance
    /// reaches, across every track — `0.0` if the song is completely
    /// empty. Tracks themselves no longer have any fixed length cap;
    /// this is what both the playback loop (`song_length_bars`, via
    /// `AudioEngine::set_loop_length_beats`) and the Tracks pane's own
    /// scrollable range (`ui/tracks.rs`) size themselves off instead —
    /// the actual content, not a guessed-at constant.
    pub(crate) fn song_length_beats(&self) -> f32 {
        let beats_per_bar = self.time_sig_num.max(1) as f32;
        self.tracks
            .iter()
            .flat_map(|track| {
                let midi_ends = track.midi_instances.iter().map(|inst| {
                    inst.start_beat + inst.effective_length(&self.midi_library, beats_per_bar)
                });
                let sample_ends = track
                    .sample_instances
                    .iter()
                    .map(|inst| inst.start_beat + inst.length_beats);
                let automation_ends = track.automation_instances.iter().filter_map(|inst| {
                    self.automation_library
                        .iter()
                        .find(|c| c.id == inst.clip_id)
                        .map(|c| inst.start_beat + c.length_beats)
                });
                midi_ends.chain(sample_ends).chain(automation_ends)
            })
            .fold(0.0_f32, f32::max)
    }

    /// `song_length_beats`, rounded up to the next full bar and floored
    /// at `audio::TIMELINE_BARS` — a bar count, not a raw beat count,
    /// since the ruler/grid always wants to end exactly on a bar line,
    /// never mid-bar. Sizes the Tracks pane's scrollable range (which
    /// adds a few bars of overscroll room on top — see `ui/tracks.rs`,
    /// `ui/timeline.rs`'s `OVERSCROLL_BARS`), so there's still room to
    /// place something past the song's current end even when it's short.
    /// The playback loop point deliberately does *not* use this — see
    /// `loop_length_bars` — a floor that makes sense for "how much empty
    /// grid to show" would otherwise force even a 2-bar clip to sit
    /// through several bars of silence before looping back.
    pub(crate) fn song_length_bars(&self) -> f32 {
        let beats_per_bar = self.time_sig_num.max(1) as f32;
        let bars = (self.song_length_beats() / beats_per_bar).ceil();
        bars.max(audio::TIMELINE_BARS as f32)
    }

    /// Where the transport actually loops back to `0` — the real content
    /// length, rounded up to the end of the last bar anything is placed
    /// in, floored only at one bar (not `song_length_bars`'s
    /// `audio::TIMELINE_BARS`) so an entirely empty song still loops
    /// something rather than the sub-beat sliver `set_loop_length_beats`
    /// would otherwise clamp a literal `0.0` down to.
    pub(crate) fn loop_length_bars(&self) -> f32 {
        let beats_per_bar = self.time_sig_num.max(1) as f32;
        let bars = (self.song_length_beats() / beats_per_bar).ceil();
        bars.max(1.0)
    }

    /// Recomputes every track's `Track::daw_muted` from scratch off the
    /// current set of soloed tracks (Master, not itself a `Track`, is
    /// never affected either way) — called after *any* track's own
    /// `solo` flag changes, rather than trying to patch just the
    /// affected tracks in place, since toggling solo off the last-soloed
    /// track needs every other track un-daw-muted again and there's no
    /// cheaper way to know "was that the last one" than just recounting.
    /// Soloing isn't exclusive: with two tracks soloed, both play and
    /// every other track is daw-muted, same as most DAWs' own Solo.
    pub(crate) fn recompute_daw_mutes(&mut self) {
        let any_solo = self.tracks.iter().any(|t| t.solo);
        for t in self.tracks.iter_mut() {
            t.daw_muted = any_solo && !t.solo;
        }
    }

    /// The one Play/Stop toggle, shared by the top-bar button, the main
    /// window's Space-bar shortcut, and every pop-out window's own
    /// Space-bar shortcut (each is a separate OS window, so each gets its
    /// own key events — see `draw_instrument_windows` and friends).
    pub(crate) fn toggle_playback(&mut self) {
        // The real transport and a standalone clip preview must never
        // run at once on the same track — see `step_clip_preview`.
        self.stop_clip_preview();
        if let Some(audio) = &self.audio {
            if self.playing {
                // Stop hard-resets every instrument (release tails
                // included) so nothing keeps ringing, then they're
                // immediately ready for live MIDI/test-note input again.
                audio.stop();
                self.playing = false;
                self.playhead_beats = 0.0;
                // Snap every VU meter dark immediately rather than
                // waiting out its own decay ballistics — nothing's
                // sounding anymore, so there's nothing left to animate
                // (see `ui/mixer.rs`'s own repaint-request logic, which
                // stops asking for continuous repaints once every meter
                // reads fully dark).
                for track in &mut self.tracks {
                    track.vu_peak_hold.reset();
                }
                self.master_vu_peak_hold.reset();
            } else {
                audio.set_playing(true);
                self.playing = true;
            }
        }
    }

    /// Notices when the audio callback has stopped running at all (its
    /// own heartbeat counter hasn't moved in over `WATCHDOG_TIMEOUT_SECS`)
    /// and rebuilds the stream — see `AudioEngine::heartbeat`'s own doc
    /// comment for why nothing else in this app would otherwise ever
    /// detect that: the play/stop flag and playhead position the rest of
    /// the UI reads every frame are plain atomics with no idea whether
    /// anything is still alive to act on them. Rebuilding reuses
    /// `set_buffer_size` at the size already in use — every track,
    /// effect, and transport state is `Arc`-shared and untouched by that
    /// call, only the actual device connection is torn down and
    /// recreated, so nothing about the session itself is lost.
    pub(crate) fn check_audio_watchdog(&mut self) {
        const WATCHDOG_TIMEOUT_SECS: f64 = 2.0;
        let Some(audio) = &mut self.audio else { return };
        let hb = audio.heartbeat();
        if hb != self.audio_last_heartbeat {
            self.audio_last_heartbeat = hb;
            self.audio_last_heartbeat_seen_at = self.ui_time;
            return;
        }
        if self.ui_time - self.audio_last_heartbeat_seen_at < WATCHDOG_TIMEOUT_SECS {
            return;
        }
        // Deliberately loud and impossible to miss — this is a recovery
        // from a real failure the rest of the app can't otherwise show,
        // not routine housekeeping. See this method's own doc comment:
        // masking that failure entirely (a silent, "successful" auto-fix)
        // is exactly what the user asked this *not* to do, since it
        // would hide whatever actually stalled the callback instead of
        // surfacing it.
        let stalled_secs = self.ui_time - self.audio_last_heartbeat_seen_at;
        let frames = audio.buffer_size_frames;
        let sample_rate = audio.sample_rate;
        eprintln!(
            "[{}] AUDIO WATCHDOG: callback stalled for {stalled_secs:.2}s (heartbeat stuck at {hb}) — rebuilding stream (buffer={frames:?} frames, {sample_rate}Hz, was_playing={}, playhead_beats={:.3})",
            timestamp_str(),
            self.playing,
            self.playhead_beats,
        );
        self.status_message = match audio.set_buffer_size(frames) {
            Ok(()) => {
                eprintln!(
                    "[{}] AUDIO WATCHDOG: stream rebuilt successfully",
                    timestamp_str()
                );
                Some("Audio stream stalled — reconnected (see terminal).".to_string())
            }
            Err(e) => {
                eprintln!(
                    "[{}] AUDIO WATCHDOG: stream rebuild FAILED: {e}",
                    timestamp_str()
                );
                Some(format!("Audio stream stalled and could not reconnect: {e}"))
            }
        };
        // Fresh window regardless of outcome — a failed rebuild attempt
        // shouldn't retry every single frame; it'll try again after
        // another full timeout instead.
        self.audio_last_heartbeat = audio.heartbeat();
        self.audio_last_heartbeat_seen_at = self.ui_time;
    }
}
