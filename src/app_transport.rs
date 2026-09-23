//! The main song transport: play/stop, the audio-callback watchdog,
//! song/loop-length helpers. (`app_clip_preview` is the separate
//! clip-audition transport.)

use crate::{audio, timestamp_str, SlimphonicApp};

impl SlimphonicApp {
    /// Rounds `beat` down to the start of its bar, regardless of the snap
    /// grid; used when placing a new MIDI clip.
    pub(crate) fn floor_to_bar(&self, beat: f32) -> f32 {
        let beats_per_bar = self.time_sig_num.max(1) as f32;
        (beat / beats_per_bar).floor() * beats_per_bar
    }

    /// The furthest beat any placed clip reaches, or 0.0 for an empty
    /// song; sizes both the loop and the Tracks pane's scroll range.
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
                    .map(|inst| inst.start_beat + inst.length_beats(&self.sample_library));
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

    /// `song_length_beats` rounded up to a bar and floored at
    /// `TIMELINE_BARS`, for the Tracks pane's scroll range. The loop uses
    /// `loop_length_bars` instead.
    pub(crate) fn song_length_bars(&self) -> f32 {
        let beats_per_bar = self.time_sig_num.max(1) as f32;
        let bars = (self.song_length_beats() / beats_per_bar).ceil();
        bars.max(audio::TIMELINE_BARS as f32)
    }

    /// Where the transport loops: content length rounded up to a bar,
    /// floored at one bar.
    pub(crate) fn loop_length_bars(&self) -> f32 {
        let beats_per_bar = self.time_sig_num.max(1) as f32;
        let bars = (self.song_length_beats() / beats_per_bar).ceil();
        bars.max(1.0)
    }

    /// Recomputes every track's `daw_muted` from the current solo set
    /// (solo is additive).
    pub(crate) fn recompute_daw_mutes(&mut self) {
        let any_solo = self.tracks.iter().any(|t| t.solo);
        for t in self.tracks.iter_mut() {
            t.daw_muted = any_solo && !t.solo;
        }
    }

    /// A track's own Solo button: exclusive, not additive -- clicking
    /// `idx` makes it the only soloed track, clearing every other
    /// track's; clicking the (only) already-soloed track's own button
    /// again turns solo off entirely. `recompute_daw_mutes` itself
    /// stays additive (a multi-solo set built some other way is still
    /// honored), only the button click collapses to one.
    pub(crate) fn toggle_solo_exclusive(&mut self, idx: usize) {
        let already_sole_solo =
            self.tracks[idx].solo && self.tracks.iter().filter(|t| t.solo).count() == 1;
        for (j, t) in self.tracks.iter_mut().enumerate() {
            t.solo = j == idx && !already_sole_solo;
        }
        self.recompute_daw_mutes();
    }

    /// The one Play/Stop toggle, shared by the top bar, Space in the main
    /// window and Space in every pop-out window.
    pub(crate) fn toggle_playback(&mut self) {
        // The transport and a clip preview never run at once.
        self.stop_clip_preview();
        if let Some(audio) = &self.audio {
            if self.playing || audio.is_counting_in() {
                // Stop hard-resets every instrument, release tails
                // included, and cancels a count-in in progress too (see
                // `AudioEngine::stop`).
                audio.stop();
                self.playing = false;
                self.playhead_beats = 0.0;
                // Snap every VU meter dark immediately.
                for track in &mut self.tracks {
                    track.vu_peak_hold_l.reset();
                    track.vu_peak_hold_r.reset();
                }
                self.master_vu_peak_hold_l.reset();
                self.master_vu_peak_hold_r.reset();
            } else if self.metronome_enabled {
                // One bar of audible click before the song (and any armed
                // Recording track) actually starts -- see `AudioEngine::
                // start_count_in`; `update()`'s own `take_count_in_
                // finished` poll is what flips `playing` once it's done.
                audio.start_count_in();
            } else {
                audio.set_playing(true);
                self.playing = true;
            }
        }
    }

    /// Rebuilds the stream if the callback's heartbeat hasn't moved for
    /// `WATCHDOG_TIMEOUT_SECS`; nothing else could notice a dead stream.
    /// Only the device connection is recreated.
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
        // Loud on purpose: a recovery from a real failure, not housekeeping.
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
        // Fresh window either way, so a failed rebuild retries after a full
        // timeout, not every frame.
        self.audio_last_heartbeat = audio.heartbeat();
        self.audio_last_heartbeat_seen_at = self.ui_time;
    }
}
