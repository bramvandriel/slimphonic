//! The main song transport: play/stop, the audio-callback watchdog,
//! song/loop-length helpers. (`app_clip_preview` is the separate
//! clip-audition transport.)

use crate::time_signature::TimeSignature;
use crate::{audio, timestamp_str, SlimphonicApp, TrackKind};

impl SlimphonicApp {
    /// The project's meter.
    pub(crate) fn time_sig(&self) -> TimeSignature {
        TimeSignature::new(self.time_sig_num, self.time_sig_den)
    }

    /// One bar in engine beats (quarters), `time_signature::quarters_per_bar`.
    pub(crate) fn bar_beats(&self) -> f32 {
        self.time_sig().bar_beats()
    }

    /// Rounds `beat` down to the start of its bar, regardless of the snap
    /// grid; used when placing a new MIDI clip.
    pub(crate) fn floor_to_bar(&self, beat: f32) -> f32 {
        let beats_per_bar = self.bar_beats();
        (beat / beats_per_bar).floor() * beats_per_bar
    }

    /// The furthest beat any placed clip reaches, or 0.0 for an empty
    /// song; sizes both the loop and the Tracks pane's scroll range.
    pub(crate) fn song_length_beats(&self) -> f32 {
        let beats_per_bar = self.bar_beats();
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
        let beats_per_bar = self.bar_beats();
        let bars = (self.song_length_beats() / beats_per_bar).ceil();
        bars.max(audio::TIMELINE_BARS as f32)
    }

    /// Where the transport loops: content length rounded up to a bar,
    /// floored at one bar.
    pub(crate) fn loop_length_bars(&self) -> f32 {
        let beats_per_bar = self.bar_beats();
        let bars = (self.song_length_beats() / beats_per_bar).ceil();
        bars.max(1.0)
    }

    /// `loop_length_bars` in engine beats: where the engine wraps.
    pub(crate) fn loop_length_beats(&self) -> f32 {
        self.loop_length_bars() * self.bar_beats()
    }

    /// Recomputes every track's `daw_muted` from the current solo set
    /// (solo is additive) and Group membership; once per frame, so a
    /// Group's Mute reaches its members at once. Membership-based (plan
    /// 1.6, default 4), wherever a member's audio is routed: a muted
    /// Group silences its members; a soloed Group keeps its members
    /// audible, and a soloed member keeps its Group audible.
    pub(crate) fn recompute_daw_mutes(&mut self) {
        let silenced: Vec<bool> = {
            let tracks = &self.tracks;
            let find = |id: u64| tracks.iter().find(|t| t.id == id);
            let groups_of = |id: u64| {
                crate::track_hierarchy::ancestors(tracks, id)
                    .into_iter()
                    .filter_map(find)
                    .filter(|g| g.kind == TrackKind::Group)
            };
            let any_solo = tracks.iter().any(|t| t.solo);
            tracks
                .iter()
                .map(|t| {
                    let group_muted = groups_of(t.id).any(|g| g.muted);
                    let soloed = t.solo
                        || groups_of(t.id).any(|g| g.solo)
                        || (t.kind == TrackKind::Group
                            && crate::track_hierarchy::subtree(tracks, t.id)
                                .into_iter()
                                .filter_map(find)
                                .any(|m| m.solo));
                    group_muted || (any_solo && !soloed)
                })
                .collect()
        };
        for (t, silenced) in self.tracks.iter_mut().zip(silenced) {
            t.daw_muted = silenced;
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
                self.stop_transport();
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

    /// Stops and rewinds to the song start. Stop hard-resets every
    /// instrument, release tails included, and cancels a count-in in
    /// progress too (see `AudioEngine::stop`).
    fn stop_transport(&mut self) {
        let Some(audio) = &self.audio else { return };
        audio.stop();
        self.playing = false;
        self.playhead_beats = 0.0;
        // Snap every VU meter dark immediately.
        for track in &mut self.tracks {
            track.vu_peak_hold_l.reset();
            track.vu_peak_hold_r.reset();
        }
        self.master_meters.reset_vu();
    }

    /// Plays at once, with no count-in (an external clock's Start or
    /// Continue can't wait a bar): from `from_beat` if given, else on
    /// from the playhead. Already playing, it only seeks.
    pub(crate) fn start_transport_now(&mut self, from_beat: Option<f32>) {
        self.stop_clip_preview();
        let Some(audio) = &self.audio else { return };
        if audio.is_counting_in() {
            let at = from_beat.unwrap_or_else(|| audio.playhead_beats());
            audio.stop();
            audio.seek(at);
            self.playhead_beats = at;
        } else if let Some(at) = from_beat {
            audio.seek(at);
            self.playhead_beats = at;
        }
        audio.set_playing(true);
        self.playing = true;
    }

    /// Stops where the playhead is (an external clock's Stop, which a
    /// Continue then resumes from), instead of rewinding like the Stop
    /// button.
    pub(crate) fn pause_transport(&mut self) {
        let Some(audio) = &self.audio else { return };
        if !(self.playing || audio.is_counting_in()) {
            return;
        }
        let at = audio.playhead_beats();
        self.stop_transport();
        if let Some(audio) = &self.audio {
            // Replaces the rewind `stop` posted: one pending position.
            audio.seek(at);
        }
        self.playhead_beats = at;
    }

    /// Moves the playhead to `beat`, playing or not.
    pub(crate) fn seek_transport(&mut self, beat: f32) {
        let Some(audio) = &self.audio else { return };
        audio.seek(beat);
        self.playhead_beats = beat;
    }

    /// Tells the user, via `status_message`, when the audio thread isn't
    /// real-time and when a real-time thread overran its `RLIMIT_RTTIME`
    /// (see `realtime_status_message`).
    pub(crate) fn check_realtime_status(&mut self) {
        let status = crate::rt_priority::rt_status();
        if let Some(message) = realtime_status_message(&status, &mut self.rt_warnings) {
            self.status_message = Some(message.to_string());
        }
    }

    /// At most once a second, prints the dropout counters to the terminal
    /// when they changed (the developer's main feedback loop while testing
    /// from a terminal). A reset to all-zero is noted silently.
    pub(crate) fn report_dropouts(&mut self) {
        let Some(audio) = &self.audio else { return };
        let snapshot = audio.dropouts().snapshot();
        if snapshot == self.dropouts_last_printed
            || self.ui_time - self.dropouts_last_print_at < 1.0
        {
            return;
        }
        self.dropouts_last_printed = snapshot;
        self.dropouts_last_print_at = self.ui_time;
        if snapshot.iter().any(|(_, n)| *n > 0) {
            eprintln!("[dropouts] {}", crate::audio::dropout_breakdown(&snapshot));
        }
    }

    /// Rebuilds the stream if the callback's heartbeat hasn't moved for
    /// `WATCHDOG_TIMEOUT_SECS`; nothing else could notice a dead stream.
    /// Only the device connection is recreated.
    pub(crate) fn check_audio_watchdog(&mut self) {
        const WATCHDOG_TIMEOUT_SECS: f64 = 2.0;
        let Some(audio) = &mut self.audio else { return };
        // The callback's own request (blocks panicking in a row) is handled
        // like a stall: a rebuild recreates everything the callback owns.
        let internal_error = audio.take_needs_rebuild();
        let hb = audio.heartbeat();
        if !internal_error {
            if hb != self.audio_last_heartbeat {
                self.audio_last_heartbeat = hb;
                self.audio_last_heartbeat_seen_at = self.ui_time;
                return;
            }
            if self.ui_time - self.audio_last_heartbeat_seen_at < WATCHDOG_TIMEOUT_SECS {
                return;
            }
        }
        // Loud on purpose: a recovery from a real failure, not housekeeping.
        let frames = audio.buffer_size_frames;
        let sample_rate = audio.sample_rate;
        let cause = if internal_error {
            "callback kept panicking".to_string()
        } else {
            let stalled_secs = self.ui_time - self.audio_last_heartbeat_seen_at;
            format!("callback stalled for {stalled_secs:.2}s (heartbeat stuck at {hb})")
        };
        eprintln!(
            "[{}] AUDIO WATCHDOG: {cause} — rebuilding stream (buffer={frames:?} frames, {sample_rate}Hz, was_playing={}, playhead_beats={:.3})",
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
                Some(if internal_error {
                    "Audio engine hit an internal error and was restarted (see terminal)."
                        .to_string()
                } else {
                    "Audio stream stalled — reconnected (see terminal).".to_string()
                })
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

/// What `check_realtime_status` has already told the user this run.
#[derive(Default)]
pub(crate) struct RtWarningState {
    audio_warned: bool,
    backend_warned: bool,
    rt_time_exceeded_seen: u32,
}

/// What `check_realtime_status` should say this frame, if anything:
/// - the overrun message each time `rt_time_exceeded` grows;
/// - once per app run each, the first time the outcome is known and isn't
///   `Fifo`/`RtkitRealtime` (nice included; a stream rebuild never
///   repeats it): one warning for our audio thread, one for PipeWire's
///   data loop, which drives it and matters as much.
///
/// At most one message per frame; the rest follow on later frames.
fn realtime_status_message(
    status: &crate::rt_priority::RtStatus,
    state: &mut RtWarningState,
) -> Option<&'static str> {
    if status.rt_time_exceeded > state.rt_time_exceeded_seen {
        state.rt_time_exceeded_seen = status.rt_time_exceeded;
        return Some(
            "A real-time audio thread ran too long without pausing (a plugin may have hung)",
        );
    }
    let not_realtime =
        |o: &Option<crate::rt_priority::RtOutcome>| o.as_ref().is_some_and(|o| !o.is_realtime());
    if !state.audio_warned && not_realtime(&status.audio_callback) {
        state.audio_warned = true;
        return Some(
            "Audio is not running at real-time priority; expect glitches under CPU load. \
             See Audio settings.",
        );
    }
    if !state.backend_warned && not_realtime(&status.backend_thread) {
        state.backend_warned = true;
        return Some(
            "PipeWire's audio thread is not running at real-time priority; expect glitches \
             under CPU load. See Audio settings.",
        );
    }
    None
}

#[cfg(test)]
mod realtime_status_message_tests {
    use super::{realtime_status_message, RtWarningState};
    use crate::rt_priority::{RtOutcome, RtStatus};

    fn normal() -> Option<RtOutcome> {
        Some(RtOutcome::Normal {
            reason: "x".to_string(),
        })
    }

    #[test]
    fn warns_once_per_run_and_once_per_overrun() {
        let mut state = RtWarningState::default();
        let mut status = RtStatus::default();
        let mut next = |s: &RtStatus| realtime_status_message(s, &mut state);

        assert_eq!(next(&status), None, "outcome not known yet");
        status.audio_callback = Some(RtOutcome::RtkitNice(-10));
        assert!(next(&status).unwrap().starts_with("Audio is not running"));
        assert_eq!(next(&status), None, "only once");
        status.audio_callback = normal();
        assert_eq!(next(&status), None, "not again after a stream rebuild");

        status.rt_time_exceeded = 1;
        assert!(next(&status)
            .unwrap()
            .starts_with("A real-time audio thread"));
        assert_eq!(next(&status), None);
        status.rt_time_exceeded = 3;
        assert!(next(&status).is_some());
    }

    #[test]
    fn a_realtime_audio_thread_gets_no_warning_until_a_rebuild_loses_it() {
        let mut state = RtWarningState::default();
        let mut status = RtStatus {
            audio_callback: Some(RtOutcome::RtkitRealtime(10)),
            ..RtStatus::default()
        };
        assert_eq!(realtime_status_message(&status, &mut state), None);
        status.audio_callback = normal();
        assert!(realtime_status_message(&status, &mut state).is_some());
    }

    #[test]
    fn a_non_realtime_pipewire_thread_warns_once_on_its_own() {
        let mut state = RtWarningState::default();
        let mut status = RtStatus {
            audio_callback: Some(RtOutcome::RtkitRealtime(10)),
            backend_thread: Some(RtOutcome::RtkitRealtime(20)),
            ..RtStatus::default()
        };
        assert_eq!(realtime_status_message(&status, &mut state), None);
        status.backend_thread = normal();
        assert!(realtime_status_message(&status, &mut state)
            .unwrap()
            .starts_with("PipeWire's audio thread"));
        assert_eq!(realtime_status_message(&status, &mut state), None);

        // Both at once: two messages on successive frames.
        let mut state = RtWarningState::default();
        status.audio_callback = normal();
        assert!(realtime_status_message(&status, &mut state)
            .unwrap()
            .starts_with("Audio is not running"));
        assert!(realtime_status_message(&status, &mut state)
            .unwrap()
            .starts_with("PipeWire's audio thread"));
    }
}
