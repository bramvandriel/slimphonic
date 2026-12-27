//! The main song transport: play/pause, stop, the audio-callback watchdog, the output-link
//! check, song/loop-length helpers. (`app_clip_preview` is the separate
//! clip-audition transport.)

use crate::app_state::{Severity, StatusLine};
use crate::audio_backend::{driver_stopped_responding, OutputLinks, Relink, OUTPUT_DEVICE_LOST};
use crate::time_signature::TimeSignature;
use crate::{audio, timestamp_str, SlimphonicApp, TrackKind};

impl SlimphonicApp {
    /// The project's meter.
    pub(crate) fn time_sig(&self) -> TimeSignature {
        TimeSignature::new(self.time_sig_num, self.time_sig_den)
    }

    /// Changes the meter in one undo step that also carries every Groovebox's old Length
    /// (the checkpoint is taken before the refit): a generator bakes the bar length into its
    /// notes, and a Groovebox's Length must be one the new meter offers.
    pub(crate) fn set_time_signature(&mut self, num: u32, den: u32) {
        if (num, den) == (self.time_sig_num, self.time_sig_den)
            || self.refuse_if_held(crate::project::pieces::PieceName::Song)
        {
            return;
        }
        let before = self.song_settings();
        self.push_song_step(crate::edit_history::GestureEdge::Instant, before);
        self.time_sig_num = num;
        self.time_sig_den = den;
        let meter = self.time_sig();
        for groovebox in self.tracks.iter_mut().filter_map(|t| t.groovebox.as_mut()) {
            groovebox.fit_length_to(meter);
        }
        self.rerender_generators();
    }

    /// One bar in engine beats (quarters), `time_signature::quarters_per_bar`.
    pub(crate) fn bar_beats(&self) -> f32 {
        self.time_sig().bar_beats()
    }

    /// What the Tracks pane snaps to: the main grid plus the meter's
    /// bars, in song beats (`span_edit::SnapGrid`).
    pub(crate) fn snap_grid(&self) -> crate::span_edit::SnapGrid {
        crate::span_edit::SnapGrid::new(self.grid_division, self.time_sig())
    }

    /// Rounds `beat` down to the start of its bar, regardless of the snap
    /// grid; used when placing a new MIDI clip.
    pub(crate) fn floor_to_bar(&self, beat: f32) -> f32 {
        let beats_per_bar = self.bar_beats();
        (beat / beats_per_bar).floor() * beats_per_bar
    }

    /// The furthest beat any placed clip reaches, or one pass of the longest Groovebox song
    /// pattern (rounded up to a bar) when that is more, or 0.0 for an empty song; sizes both the loop and the Tracks pane's scroll range.
    ///
    /// Read on the project's map (a sample clip's length in beats depends on the tempo): what
    /// an export and a Freeze render cover and what a frozen track's digest names. The loop
    /// and the End key read the played one (`song_length_beats_on`).
    pub(crate) fn song_length_beats(&self) -> f32 {
        self.song_length_beats_on(&self.project_map())
    }

    /// [`Self::song_length_beats`] with sample clips measured on `map`.
    pub(crate) fn song_length_beats_on(&self, map: &crate::tempo_map::TempoMap) -> f32 {
        let beats_per_bar = self.bar_beats();
        self.tracks
            .iter()
            .flat_map(|track| {
                let midi_ends = track.midi_instances.iter().map(|inst| {
                    inst.start_beat + inst.effective_length(&self.midi_library, beats_per_bar)
                });
                // A silent clip still counts: it is content, shown on its layer row.
                let sample_ends = track
                    .sample_instances
                    .iter()
                    .map(|inst| inst.start_beat + inst.length_beats(&self.sample_library, map));
                let automation_ends = track
                    .automation_instances
                    .iter()
                    .map(|inst| inst.start_beat + inst.effective_length(&self.automation_library));
                midi_ends.chain(sample_ends).chain(automation_ends)
            })
            .fold(self.song_pattern_floor_beats(), f32::max)
    }

    /// `song_length_beats` rounded up to a bar and floored at
    /// `TIMELINE_BARS`, for the Tracks pane's scroll range. The loop uses
    /// `loop_length_bars` instead.
    pub(crate) fn song_length_bars(&self) -> f32 {
        self.content_bars().max(audio::TIMELINE_BARS as f32)
    }

    /// Where the transport loops: content length rounded up to a bar,
    /// floored at one bar.
    pub(crate) fn loop_length_bars(&self) -> f32 {
        self.content_bars().max(1.0)
    }

    /// The whole bars the content covers. A clip ending a hair past a bar line does not add
    /// a bar: a loop stretched to the song tempo lands up to about half a millisecond long
    /// (the stretch ratio's 1/65536 step, frame rounding, `f32` beats), which would loop
    /// through an empty bar. The allowance is 1 ms at the song tempo, or 1/100 000 of the
    /// content's length when that is more (the ratio step's error grows with the clip).
    pub(crate) fn content_bars(&self) -> f32 {
        let map = self.played_map();
        let beats = self.song_length_beats_on(&map);
        let bpm_there = map.bpm_at(f64::from(beats)) as f32;
        let allowance = crate::time::beat_at_seconds_f32(0.001, bpm_there).max(beats * 1e-5);
        ((beats - allowance).max(0.0) / self.bar_beats()).ceil()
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
    /// audible, and a soloed member keeps its Group audible. A take track follows its
    /// Input Bus.
    pub(crate) fn recompute_daw_mutes(&mut self) {
        let mut silenced: Vec<bool> = {
            let tracks = &self.tracks;
            let find = |id: u64| tracks.iter().find(|t| t.id == id);
            let groups_of = |id: u64| {
                crate::track_hierarchy::ancestors(tracks, id)
                    .into_iter()
                    .filter_map(find)
                    .filter(|g| g.kind == TrackKind::Group)
            };
            // A Reference is outside the mix: never soloed, never silenced by a Solo.
            let any_solo = tracks.iter().any(|t| t.solo && !t.kind.is_outside_mix());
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
                    !t.kind.is_outside_mix() && (group_muted || (any_solo && !soloed))
                })
                .collect()
        };
        // A take track is silent exactly when its Input Bus is: soloing the Bus keeps it,
        // soloing another track silences both.
        for (i, t) in self.tracks.iter().enumerate() {
            if let Some(bus) = t.linked_to.filter(|_| t.is_take_track()) {
                if let Some(bus_at) = self.tracks.iter().position(|b| b.id == bus) {
                    silenced[i] = silenced[bus_at];
                }
            }
            // A take track records silent (its Bus passes the live input through meanwhile)
            // without its own Mute being touched: that stays the user's, saved and undone.
            if t.is_take_track() && self.takes.active_takes.contains_key(&t.id) {
                silenced[i] = true;
            }
        }
        for (t, silenced) in self.tracks.iter_mut().zip(silenced) {
            t.daw_muted = silenced;
        }
    }

    /// Once per frame: the take tracks' flags, every track's silence, and the engine's Mute of
    /// each track (the user's or a solo's or Group's).
    pub(crate) fn push_mutes_to_engine(&mut self) {
        self.sync_take_tracks();
        self.recompute_daw_mutes();
        // The Input Bus of a pair being measured is silent: the click would otherwise be heard.
        let measured = self.measured_input_bus();
        for track in &mut self.tracks {
            track
                .track
                .set_muted(track.effective_muted() || measured == Some(track.id));
        }
        self.release_notes_of_silenced_midi_buses();
    }

    /// A track's own Solo button: exclusive, not additive -- clicking
    /// `idx` makes it the only soloed track, clearing every other
    /// track's; clicking the (only) already-soloed track's own button
    /// again turns solo off entirely. `recompute_daw_mutes` itself
    /// stays additive (a multi-solo set built some other way is still
    /// honored), only the button click collapses to one. Soloing a muted track unmutes it.
    pub(crate) fn toggle_solo_exclusive(&mut self, idx: usize) {
        let already_sole_solo =
            self.tracks[idx].solo && self.tracks.iter().filter(|t| t.solo).count() == 1;
        for (j, t) in self.tracks.iter_mut().enumerate() {
            t.solo = j == idx && !already_sole_solo;
        }
        if self.tracks[idx].solo {
            self.tracks[idx].muted = false;
        }
        self.recompute_daw_mutes();
    }

    /// The Play/Pause button's toggle: playing (or counting in), it pauses
    /// where the playhead is; stopped, it plays on from there. Space goes
    /// through `toggle_playback_by_space` instead.
    pub(crate) fn toggle_playback(&mut self) {
        // The transport and a clip preview never run at once.
        self.stop_clip_preview();
        if self.groovebox_play.is_some() {
            // The transport ends while the play is still local: no Link stop goes out.
            self.pause_transport();
            self.stop_clip_play();
            return;
        }
        self.stop_clip_play();
        let Some(audio) = &self.audio else { return };
        let counting_in = audio.is_counting_in();
        if self.link.launch.is_some() {
            self.cancel_link_launch();
        } else if self.playing || counting_in {
            self.pause_transport();
        } else if self.start_link_launch(true) {
            // Beside peers the song waits for the session's bar: no count-in.
        } else if self.count_in.on_play_press(self.recording) {
            // The project's bars of audible click before the song (and any
            // armed Recording track) actually start -- see `AudioEngine::
            // start_count_in`; `update()`'s own `take_count_in_finished`
            // poll calls `begin_playing` once it's done.
            if let Some(audio) = &self.audio {
                audio.start_count_in(self.count_in.bars);
            }
            self.transport_start.play_or_pause();
        } else {
            self.begin_playing();
        }
    }

    /// Space, everywhere it toggles the song: playing (or counting in) it
    /// is the Stop button (`stop_all`: back to the start position, all
    /// silenced), not a Pause; stopped it plays like Play/Pause does. Space
    /// is never a second Stop.
    pub(crate) fn toggle_playback_by_space(&mut self) {
        let counting_in = self.audio.as_ref().is_some_and(|a| a.is_counting_in());
        if self.playing || counting_in {
            self.stop_all();
        } else {
            self.toggle_playback();
        }
    }

    /// A count-in (`toggle_playback`) just finished its
    /// bars: starts playback for real, the same way either would have without it.
    pub(crate) fn poll_count_in_finished(&mut self) {
        if self
            .audio
            .as_ref()
            .is_some_and(|a| a.take_count_in_finished())
            && !self.playing
        {
            self.begin_playing();
        }
    }

    /// Starts the engine playing from the playhead. A take that starts on
    /// this play raises the engine's recording flag first, so the
    /// first block follows the take's wrap rule (`schedule::wrap_plan`'s no-wrap).
    pub(crate) fn begin_playing(&mut self) {
        // A start of another kind during a launch's wait takes its place: no hold remains.
        if !self.link.own_start && self.link.launch.take().is_some() {
            self.link.refs = None;
            if let Some(audio) = &self.audio {
                audio.cancel_anchor();
            }
        }
        self.raise_recording_if_takes_start(true);
        if !self.start_engine_playing() {
            return;
        }
        self.transport_start.play_or_pause();
        // A launch starts on the session's bar already; any other start is aligned to it.
        if !std::mem::take(&mut self.link.own_start) {
            self.send_link_start_align();
        }
    }

    /// Sets the engine playing from where it is, the part of every start that has nothing to
    /// do with takes, the start position or Link. False without an engine.
    pub(crate) fn start_engine_playing(&mut self) -> bool {
        let Some(audio) = &self.audio else {
            return false;
        };
        audio.set_playing(true);
        self.playing = true;
        true
    }

    /// Pushes the song end and the loop range to the engine; once a frame.
    pub(crate) fn push_song_loop(&self, audio: &audio::AudioEngine) {
        let song_end = self.loop_length_beats();
        audio.set_song_end_beats(song_end);
        // Clip play and Groovebox Play loop their own span instead of the Tracks range.
        let clip_play = self.clip_play.as_ref();
        let (start, end) = self
            .groovebox_play_span()
            .or_else(|| clip_play.and_then(|p| p.engine_span()))
            .or_else(|| self.song_loop.engine_range())
            // No span: an empty range, which the engine reads as the whole song and, by `valid`,
            // tells from a drawn range, so a drawn whole-song range still loops a take.
            .unwrap_or((0.0, 0.0));
        audio.set_loop_range(start, end);
        audio.set_stop_at_loop_end(clip_play.is_some_and(|p| p.stops_at_end()));
    }

    /// The Tracks pane's reach in bars beyond its fixed minimum: the
    /// song's content, the loop range's end and, while a take runs (the
    /// transport can play on past the song end then), the playhead.
    pub(crate) fn timeline_reach_bars(&self) -> f32 {
        let bar = self.bar_beats();
        let mut reach = self.loop_length_bars();
        if let Some(range) = self.song_loop.range {
            reach = reach.max((range.end() / bar).ceil());
        }
        if self.takes.take_running() {
            reach = reach.max((self.playhead_beats / bar).ceil());
        }
        reach
    }

    /// The top bar's Stop, available playing or not: ends a clip preview,
    /// releases every note a MIDI device still holds, stops the song and
    /// silences the engine (`AudioEngine::panic`: every instrument reset
    /// and sent All Sound Off / All Notes Off on all 16 channels, every
    /// effect reset, the Browser's preview stopped). The first Stop returns
    /// the playhead to the start position, a second one (already there)
    /// takes both to the song start (`TransportStart::stop`).
    pub(crate) fn stop_all(&mut self) {
        let at = self.transport_start.stop();
        self.stop_all_at(at);
    }

    /// `stop_all` with the playhead landing on `beat` and the start position left alone: the
    /// Listen tool puts the playhead back where it was.
    pub(crate) fn stop_all_at(&mut self, beat: f32) {
        self.stop_clip_preview();
        // Before a Groovebox Play is forgotten: it is local, so no Link stop goes out.
        self.stop_transport_at(beat);
        let clip_played = self.clip_play.is_some();
        self.stop_clip_play();
        if !clip_played {
            self.stop_clip_play_again();
        }
        self.midi.release_held_notes();
        if let Some(audio) = &self.audio {
            audio.panic();
        }
        // The panic resets the real instruments, so a roped note's off never enters a Bus's
        // log: the Bus lets go of what its port holds.
        self.release_midi_output_buses();
    }

    /// Stops with the playhead on `beat`. Stop hard-resets every
    /// instrument, release tails included, and cancels a count-in in
    /// progress too (see `AudioEngine::stop_at`). Holds no Stop rule of
    /// its own: `stop_all` decides where.
    pub(crate) fn stop_transport_at(&mut self, beat: f32) {
        let was_playing = self.playing;
        let launch = self.link.launch.take();
        if launch.is_some() {
            self.link.refs = None;
        }
        if let Some(audio) = &self.audio {
            audio.stop_at(beat);
        }
        if was_playing || launch.is_some_and(|l| l.announced) {
            self.announce_link_stop();
        }
        self.playing = false;
        self.playhead_beats = beat;
        // Snap every VU meter dark immediately.
        for track in &mut self.tracks {
            track.view.vu_peak_hold_l.reset();
            track.view.vu_peak_hold_r.reset();
        }
        self.master_meters.reset_vu();
        if was_playing {
            self.retry_refused_workers_after_stop();
        }
    }

    /// Stops a playing song for a clip preview: a Stop, so the playhead
    /// returns to the start position.
    pub(crate) fn stop_song_for_preview(&mut self) {
        if self.playing {
            let at = self.transport_start.stop();
            self.stop_transport_at(at);
        }
    }

    /// The transport after New or Open: stopped, the start position the
    /// project's range start, else the song start.
    pub(crate) fn reset_transport_for_project(&mut self) {
        self.stop_clip_preview();
        self.stop_clip_play();
        self.transport_start = crate::loop_range::TransportStart::for_project(self.song_loop.range);
        self.stop_transport_at(self.transport_start.start_beat);
    }

    /// Plays at once, with no count-in (an external clock's Start or
    /// Continue can't wait a bar), for a clock message that arrived at `at_ns`
    /// (`live_events::now_ns`): from `from_beat` if given, else on from the playhead,
    /// the song beginning that much later than the position by the time the block that
    /// applies it is heard (`AudioEngine::seek_anchored`).
    pub(crate) fn start_transport_now(&mut self, from_beat: Option<f32>, at_ns: u64) {
        self.start_transport_now_within(from_beat, at_ns, audio::MAX_ANCHOR_AHEAD_NS);
    }

    /// `start_transport_now` for an anchor up to `max_ahead_ns` in the future (a Link launch).
    pub(crate) fn start_transport_now_within(
        &mut self,
        from_beat: Option<f32>,
        at_ns: u64,
        max_ahead_ns: i64,
    ) {
        self.stop_clip_preview();
        self.stop_clip_play();
        let Some(audio) = &self.audio else { return };
        let at = from_beat.unwrap_or_else(|| audio.playhead_beats());
        if audio.is_counting_in() {
            audio.stop_at(at);
        } else {
            audio.seek_anchored_within(at, at_ns, max_ahead_ns);
        }
        self.playhead_beats = at;
        self.begin_playing();
    }

    /// Stops where the playhead is (Pause, and an external clock's Stop,
    /// which a Continue then resumes from), instead of returning to the
    /// start position like the Stop button. The start position stays.
    pub(crate) fn pause_transport(&mut self) {
        let Some(audio) = &self.audio else { return };
        if !(self.playing || audio.is_counting_in()) {
            return;
        }
        let at = audio.playhead_beats();
        self.stop_transport_at(at);
        self.transport_start.play_or_pause();
    }

    /// Moves the playhead to `beat`, playing or not.
    pub(crate) fn seek_transport(&mut self, beat: f32) {
        if self.link.launch.is_some() {
            self.relaunch_link_at(beat);
            return;
        }
        let beat = self.link_seek_target(beat);
        let Some(audio) = &self.audio else { return };
        audio.seek(beat);
        self.playhead_beats = beat;
        self.link_align_after_seek();
    }

    /// A click on the Tracks pane's ruler at `beat` (already snapped by the caller): the start
    /// position and the playhead go there (`TransportStart::click`).
    pub(crate) fn click_ruler_at(&mut self, beat: f32) {
        let at = self.transport_start.click(beat, self.playing);
        self.seek_transport(at);
    }
}

/// Loop range edits, one undo step per gesture (the Tracks ruler's).
impl SlimphonicApp {
    /// The start of a range gesture on the ruler (create, either edge,
    /// move): one undo checkpoint, retracted by `end_loop_range_edit` when
    /// the gesture changed nothing (a click).
    pub(crate) fn begin_loop_range_edit(&mut self) {
        self.push_app_undo();
        self.song_loop.edit_before = Some(self.song_loop.range);
    }

    /// The range as the gesture has it this frame. The start position goes
    /// to its start, and the playhead too while the song isn't playing,
    /// seeking only when that moved something (`TransportStart::
    /// range_changed`).
    pub(crate) fn apply_loop_range_edit(&mut self, range: crate::loop_range::LoopRange) {
        let prev_start = self.song_loop.range.map(|r| r.start());
        self.song_loop.range = Some(range);
        if let Some(at) = self
            .transport_start
            .range_changed(prev_start, range, self.playing)
        {
            self.seek_transport(at);
        }
    }

    /// A create drag back under the minimum: the range as it was before
    /// the gesture (the start position stays; a release there is a click,
    /// which sets it).
    pub(crate) fn revert_loop_range_edit(&mut self) {
        if let Some(before) = self.song_loop.edit_before {
            self.song_loop.range = before;
        }
    }

    /// The end of a range gesture: a gesture that left the range as it
    /// was takes its checkpoint back. Returns whether the range changed.
    pub(crate) fn end_loop_range_edit(&mut self) -> bool {
        let Some(before) = self.song_loop.edit_before.take() else {
            return false;
        };
        let changed = before != self.song_loop.range;
        if !changed {
            self.cancel_pending_undo();
        }
        changed
    }

    /// Removes the range (right-click), one undo step. The start position
    /// and the playhead stay where they are.
    pub(crate) fn remove_loop_range(&mut self) {
        if self.song_loop.range.is_none() {
            return;
        }
        self.push_app_undo();
        self.song_loop.range = None;
    }
}

impl SlimphonicApp {
    /// Tells the user, via the Status line, when the audio thread isn't
    /// real-time and when a real-time thread overran its `RLIMIT_RTTIME`
    /// (see `realtime_status_message`).
    pub(crate) fn check_realtime_status(&mut self) {
        let status = crate::rt_priority::rt_status();
        if let Some(message) = realtime_status_message(&status, &mut self.perf.rt_warnings) {
            self.status.warn(message.to_string());
        }
    }

    /// Rebuilds the stream if the callback's heartbeat hasn't moved for
    /// `WATCHDOG_TIMEOUT_SECS`; nothing else could notice a dead stream.
    /// A backend's own request (a lost output device, a server gone) is
    /// rebuilt at once. Only the device connection is recreated.
    pub(crate) fn check_audio_watchdog(&mut self) {
        const WATCHDOG_TIMEOUT_SECS: f64 = 2.0;
        let Some(audio) = &mut self.audio else { return };
        self.perf.audio_last_heartbeat_seen_at += std::mem::take(&mut audio.open_secs);
        let total = audio
            .dropouts()
            .stream_errors
            .load(std::sync::atomic::Ordering::Relaxed);
        if let Some(line) = self
            .perf
            .stream_error_log
            .due(self.ui_time, total, || audio.take_stream_error_message())
        {
            crate::app_state::frame_trace_log(&line);
        }
        // A render's thread may block on the disk; rebuilding would end it. A request
        // stays pending until the render is over.
        if audio.is_rendering() {
            return;
        }
        // The callback's own request (blocks panicking in a row) is handled
        // like a stall: a rebuild recreates everything the callback owns.
        let internal_error = audio.take_needs_rebuild();
        let backend_reason = audio.take_rebuild_reason();
        let hb = audio.heartbeat();
        if !internal_error {
            if hb != self.perf.audio_last_heartbeat {
                self.perf.audio_last_heartbeat = hb;
                self.perf.audio_last_heartbeat_seen_at = self.ui_time;
                self.perf.watchdog_failures = 0;
                // Another path (Reconnect audio, a buffer change) brought a stream back.
                self.perf.output_device_lost = false;
                if self.perf.driver_lost_at.take().is_some() {
                    let name = audio.picked_driver().unwrap_or_default();
                    end_trying_again(&mut self.status, &name);
                }
                return;
            }
            let lost_at = self.perf.driver_lost_at;
            let wait = match lost_at.filter(|_| audio.running_driver().is_some()) {
                Some(lost_at) => DRIVER_RETRY_EVERY_SECS
                    .min(lost_at + DRIVER_RETRY_SECS - self.perf.audio_last_heartbeat_seen_at),
                None => watchdog_wait_secs(WATCHDOG_TIMEOUT_SECS, self.perf.watchdog_failures),
            };
            if self.ui_time - self.perf.audio_last_heartbeat_seen_at < wait {
                return;
            }
        }
        let device_lost =
            self.perf.output_device_lost || backend_reason.as_deref() == Some(OUTPUT_DEVICE_LOST);
        // Loud on purpose: a recovery from a real failure, not housekeeping.
        let frames = audio.buffer_size_frames;
        let sample_rate = audio.sample_rate;
        let cause = if let Some(reason) = &backend_reason {
            reason.clone()
        } else if internal_error {
            "callback kept panicking".to_string()
        } else if device_lost {
            OUTPUT_DEVICE_LOST.to_string()
        } else {
            let stalled_secs = self.ui_time - self.perf.audio_last_heartbeat_seen_at;
            format!("callback stalled for {stalled_secs:.2}s (heartbeat stuck at {hb})")
        };
        eprintln!(
            "[{}] AUDIO WATCHDOG: {cause} — rebuilding stream (buffer={frames:?} frames, {sample_rate}Hz, was_playing={}, playhead_beats={:.3})",
            timestamp_str(),
            self.playing,
            self.playhead_beats,
        );
        let recording_note = self.finish_all_takes(&cause);
        let Some(audio) = &mut self.audio else { return };
        let fallbacks_before = audio.fallback_count();
        let driver = audio.running_driver();
        let retrying = self.perf.driver_lost_at.is_some();
        // A new stall counts with the resets: a driver that plays a block between two stalls
        // would else be tried for ever.
        let resets = &mut self.perf.driver_resets;
        if driver.is_some() && (backend_reason.is_some() || !(internal_error || retrying)) {
            resets.retain(|at| self.ui_time - at <= DRIVER_RESET_WINDOW_SECS);
            resets.push(self.ui_time);
        }
        let too_often = resets.len() > DRIVER_RESETS_ALLOWED;
        if too_often {
            resets.clear();
        }
        let mut rebuilt = match (&driver, &backend_reason) {
            (Some(name), Some(_)) if too_often => {
                audio.give_up_driver(&format!("{name} asked to be restarted too often."))
            }
            (Some(_), Some(_)) => audio.follow_driver(),
            (Some(name), None) if !internal_error => {
                let lost_at = *self.perf.driver_lost_at.get_or_insert(self.ui_time);
                if too_often || self.ui_time - lost_at >= DRIVER_RETRY_SECS {
                    audio.give_up_driver(&driver_stopped_responding(name))
                } else {
                    audio.retry_driver()
                }
            }
            _ => audio.set_buffer_size(frames),
        };
        if let (Some(name), Err(why)) = (audio.running_driver(), &rebuilt) {
            eprintln!("[{}] AUDIO WATCHDOG: {why}", timestamp_str());
            if *why == driver_stopped_responding(&name) {
                // Barred for this run: another try cannot succeed.
                rebuilt = audio.give_up_driver(&driver_stopped_responding(&name));
            } else {
                self.perf.driver_lost_at.get_or_insert(self.ui_time);
            }
        }
        if let Some(name) = audio.running_driver() {
            let now = audio.buffer_size_frames;
            if now != frames {
                let _ = crate::settings::save_driver_buffer(name.clone(), now);
            }
            if self.perf.driver_lost_at.is_some() {
                if !retrying {
                    let line = trying_again(&name);
                    self.status.warn(match recording_note {
                        Some(note) => format!("{note} {line}"),
                        None => line,
                    });
                }
                // The next try counts from here; only a block says the driver is back.
                self.perf.audio_last_heartbeat = audio.heartbeat();
                self.perf.audio_last_heartbeat_seen_at = self.ui_time;
                return;
            }
        }
        self.perf.driver_lost_at = None;
        let recording_note =
            recording_note.or_else(|| end_trying_again(&mut self.status, driver.as_deref()?));
        let mut fell_back = (audio.fallback_count() > fallbacks_before).then(|| {
            let report = audio.backend_report();
            let reason = report.attempts.last().map_or("", |(_, e)| e.as_str());
            format!("Fell back to {}: {reason}", report.backend)
        });
        // A lost device that is still missing is said once; its retries stay quiet.
        let mut said = true;
        let failed = rebuilt.is_err();
        match rebuilt {
            Ok(()) => {
                eprintln!(
                    "[{}] AUDIO WATCHDOG: stream rebuilt successfully",
                    timestamp_str()
                );
                // For a lost driver the fallback's line says it all.
                let driver_lost = fell_back.take_if(|_| driver.is_some());
                self.status.warn(if let Some(line) = driver_lost {
                    line
                } else if device_lost {
                    self.perf.output_device_lost = false;
                    let device = audio
                        .output_device_name()
                        .unwrap_or_else(|| "the default output".to_string());
                    format!("Audio output device was lost; reconnected to {device}.")
                } else if let (Some(_), Some(reason)) = (&driver, &backend_reason) {
                    reason.clone()
                } else if let Some(reason) = &backend_reason {
                    format!("Audio stream was reset: {reason} (see terminal)")
                } else if internal_error {
                    "Audio engine hit an internal error and was restarted (see terminal)."
                        .to_string()
                } else {
                    "Audio stream stalled — reconnected (see terminal).".to_string()
                });
            }
            Err(e) => {
                eprintln!(
                    "[{}] AUDIO WATCHDOG: stream rebuild FAILED: {e}",
                    timestamp_str()
                );
                if !device_lost {
                    if self.perf.watchdog_failures == 0 {
                        self.status
                            .error(format!("Audio stream stalled and could not reconnect: {e}"));
                    } else {
                        said = false;
                    }
                } else if !std::mem::replace(&mut self.perf.output_device_lost, true) {
                    self.status.warn(format!(
                        "Audio output device was lost; no output could be opened: {e}"
                    ));
                } else {
                    said = false;
                }
            }
        }
        if said {
            if let Some(fell_back) = fell_back {
                self.status.amend(|status| format!("{status} {fell_back}"));
            }
            if let Some(note) = recording_note {
                self.status.amend(|status| format!("{note} {status}"));
            }
        }
        // Fresh window either way, so a failed rebuild retries after a full
        // timeout, not every frame.
        self.perf.audio_last_heartbeat = audio.heartbeat();
        self.perf.audio_last_heartbeat_seen_at = self.ui_time;
        if failed {
            // Nothing could be opened: each failed retry doubles the wait before the next.
            self.perf.watchdog_failures = self.perf.watchdog_failures.saturating_add(1);
        } else if device_lost {
            // A device opened again: a stall of the new stream gets the first timeout.
            self.perf.watchdog_failures = 0;
        } else if !internal_error && hb == 0 {
            // A stream that never got going (the device itself stopped clocking: a USB
            // interface that dropped and came back) is retried less and less often, and
            // the Status bar says where to look.
            self.perf.watchdog_failures = self.perf.watchdog_failures.saturating_add(1);
            if self.perf.watchdog_failures >= 2 {
                let next = watchdog_wait_secs(WATCHDOG_TIMEOUT_SECS, self.perf.watchdog_failures);
                self.status.warn(format!(
                    "The audio output device sends no audio (unplugged or stuck?). \
                     Retrying every {next:.0} s; reconnecting the device or picking \
                     another output usually helps."
                ));
            }
        }
    }
}

/// Turns `check_output_links`' relink off when set to an off spelling (`env_switch::parse`), for
/// someone who unlinks the outputs on purpose in a patchbay.
pub(crate) const JACK_AUTO_RECONNECT_ENV: &str = "SLIMPHONIC_JACK_AUTO_RECONNECT";

/// `SLIMPHONIC_JACK_AUTO_RECONNECT`, read once at startup. Test builds ignore the environment
/// (a test sets `PerfReadouts::jack_auto_reconnect` itself).
pub(crate) fn jack_auto_reconnect_for_this_run() -> bool {
    cfg!(test) || crate::env_switch::read(JACK_AUTO_RECONNECT_ENV)
}

impl SlimphonicApp {
    /// About once a second: whether the main outputs still reach anything. A stream whose links
    /// were dropped under it (a suspend, an output device switch) keeps rendering, so the
    /// watchdog sees nothing wrong; this relinks it, one attempt per check (never a wait in a
    /// frame), and says so in the Status bar and the log, a lasting loss once. With
    /// `jack_auto_reconnect` off it only says so.
    pub(crate) fn check_output_links(&mut self) {
        const CHECK_EVERY_SECS: f64 = 1.0;
        if self.ui_time - self.perf.output_links_checked_at < CHECK_EVERY_SECS {
            return;
        }
        self.perf.output_links_checked_at = self.ui_time;
        let Some(audio) = &self.audio else { return };
        audio.follow_default_output();
        if audio.output_links() != OutputLinks::Lost {
            if std::mem::take(&mut self.perf.output_loss_reported) {
                eprintln!("[{}] JACK: audio output is linked again", timestamp_str());
                self.status.info("Audio output is connected again.");
            }
            return;
        }
        if !self.perf.jack_auto_reconnect {
            if !std::mem::replace(&mut self.perf.output_loss_reported, true) {
                eprintln!(
                    "[{}] JACK: audio output is disconnected; automatic reconnect is off \
                     ({JACK_AUTO_RECONNECT_ENV})",
                    timestamp_str()
                );
                self.status.warn(
                    "Audio output is disconnected; automatic reconnect is off \
                     (Settings > Audio… > Reconnect audio).",
                );
            }
            return;
        }
        match audio.relink_outputs(std::time::Duration::ZERO) {
            Relink::Linked { to } => {
                self.perf.output_loss_reported = false;
                eprintln!(
                    "[{}] JACK: audio output was disconnected; relinked to {to}",
                    timestamp_str()
                );
                self.status.warn(format!(
                    "Audio output was disconnected; reconnected to {to}."
                ));
            }
            Relink::NotLinked { why } => {
                if !self.perf.output_loss_reported {
                    self.perf.output_loss_reported = true;
                    eprintln!(
                        "[{}] JACK: audio output is disconnected; {why}",
                        timestamp_str()
                    );
                    self.status
                        .warn(format!("Audio output is disconnected; {why}."));
                }
            }
            Relink::Unsupported => {}
        }
    }

    /// Why the system must not suspend now, if it must not: a take records, an export runs or
    /// the transport plays (in that order). A clip preview or audition does not count, and the
    /// smoke run never holds the system awake.
    pub(crate) fn keep_awake_reason(&self) -> Option<&'static str> {
        if self.smoke.is_some() {
            return None;
        }
        keep_awake_reason(
            self.playing,
            self.takes.take_running(),
            self.export_running(),
        )
    }

    /// Whether an export renders now.
    pub(crate) fn export_running(&self) -> bool {
        self.export_dialog
            .as_ref()
            .is_some_and(|dialog| dialog.is_running())
    }

    /// Once a frame: holds the system awake while `keep_awake_reason` says so. The inhibitor's
    /// own thread makes the bus calls; this only tells it when the answer changes.
    pub(crate) fn keep_system_awake(&mut self) {
        let reason = self.keep_awake_reason();
        self.perf
            .keep_awake
            .set(reason.is_some(), reason.unwrap_or_default());
    }

    /// The Audio popup's "Reconnect audio": relinks the outputs (JACK) or recreates the stream
    /// (cpal; the popup refuses that while a take records), and reports the result in the
    /// Status bar and the log.
    pub(crate) fn reconnect_audio(&mut self) {
        let Some(audio) = &mut self.audio else { return };
        match audio.reconnect_outputs() {
            Ok(audio::Reconnected::Relinked { to }) => {
                self.perf.output_loss_reported = false;
                eprintln!("[{}] JACK: audio output relinked to {to}", timestamp_str());
                self.status
                    .info(format!("Audio output reconnected to {to}."));
            }
            Ok(audio::Reconnected::Rebuilt) => {
                eprintln!(
                    "[{}] audio output stream rebuilt on request",
                    timestamp_str()
                );
                self.status.info("Audio output reconnected.");
            }
            Err(e) => {
                eprintln!(
                    "[{}] audio output could not be reconnected: {e}",
                    timestamp_str()
                );
                self.status
                    .error(format!("Could not reconnect the audio output: {e}."));
            }
        }
    }

    /// Once per start: a picked driver that does not play, or an installed one nobody picked.
    pub(crate) fn report_driver_at_start(&mut self) {
        let Some(audio) = &self.audio else { return };
        if let Some(fallback) = audio.driver_fallback() {
            self.status.warn(fallback);
        } else if let (None, Some(name)) = (audio.picked_driver(), audio.drivers().first()) {
            self.status.info(format!(
                "A low-latency driver is installed ({name}). Pick it in Settings > Audio… for \
                 lower latency and recording."
            ));
        }
    }

    /// Plays through `driver` with buffers of `frames` from the next frame on: opening one can
    /// hold the window for seconds, so the line saying so is drawn first.
    pub(crate) fn ask_for_driver(
        &mut self,
        ctx: &eframe::egui::Context,
        driver: Option<String>,
        frames: Option<u32>,
    ) {
        // A refusal just before would hold its place over the lines of this pick.
        self.status.clear();
        if let Some(name) = &driver {
            self.status.info(format!("Opening {name}…"));
        }
        self.dialogs.driver_to_open = Some((driver, frames));
        crate::ui::pace::keep_moving(ctx, crate::ui::pace::Pace::Motion);
    }

    /// Once a frame: opens what `ask_for_driver` was asked for.
    pub(crate) fn open_asked_driver(&mut self) {
        let Some((driver, frames)) = self.dialogs.driver_to_open.take() else {
            return;
        };
        let Some(audio) = &mut self.audio else { return };
        self.dialogs.audio_output_text = None;
        self.perf.driver_lost_at = None;
        if let Err(why) = audio.pick_driver(driver.clone(), frames) {
            self.status.warn(why);
            return;
        }
        let policy = crate::settings::BackendSetting::from_policy(audio.backend_policy());
        let saved = crate::settings::save_audio_driver(driver.clone())
            .and_then(|()| crate::settings::save_backend(policy))
            .and_then(|()| match driver {
                Some(name) => crate::settings::save_driver_buffer(name, audio.buffer_size_frames),
                None => Ok(()),
            });
        let running = audio.backend_name();
        match saved {
            Ok(()) => self.status.info(format!("Audio backend: {running}")),
            Err(e) => self.status.warn(format!(
                "Audio backend switched, but saving the choice failed: {e}"
            )),
        }
    }
}

/// A driver may ask for a restart or stall this often within `DRIVER_RESET_WINDOW_SECS`; one more
/// and it is given up.
const DRIVER_RESETS_ALLOWED: usize = 3;
const DRIVER_RESET_WINDOW_SECS: f64 = 10.0;
/// A lost driver is opened again this often, for `DRIVER_RETRY_SECS`, before the fallback.
const DRIVER_RETRY_EVERY_SECS: f64 = 1.0;
const DRIVER_RETRY_SECS: f64 = 4.0;

/// The Status line while the lost driver called `name` is tried again.
fn trying_again(name: &str) -> String {
    format!("{} Trying again…", driver_stopped_responding(name))
}

/// Takes that line off the Status bar; a stopped take's note before it stays, and is returned.
fn end_trying_again(status: &mut StatusLine, name: &str) -> Option<String> {
    let note = status.text()?.strip_suffix(&trying_again(name))?.trim_end();
    let note = (!note.is_empty()).then(|| note.to_string());
    status.set(Severity::Warn, note.clone());
    note
}

/// The reason the desktop is given for holding off suspend; recording wins over exporting
/// (an export's real-time pass records) and both over playing.
pub(crate) fn keep_awake_reason(
    playing: bool,
    recording: bool,
    exporting: bool,
) -> Option<&'static str> {
    if recording {
        Some("Recording")
    } else if exporting {
        Some("Exporting")
    } else if playing {
        Some("Playing")
    } else {
        None
    }
}

/// How long the watchdog waits for a heartbeat before the next rebuild, after
/// `failures` rebuilds in a row that never processed a block: the timeout, doubled per
/// failure, at most 30 s.
pub(crate) fn watchdog_wait_secs(timeout: f64, failures: u32) -> f64 {
    (timeout * 2f64.powi(failures.min(8) as i32)).min(30.0)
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
///   real-time (nice included; a stream rebuild never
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
        |o: &Option<crate::platform::rt::RtOutcome>| o.as_ref().is_some_and(|o| !o.is_realtime());
    if !state.audio_warned && not_realtime(&status.audio_callback) {
        state.audio_warned = true;
        return Some(
            "Audio is not running at real-time priority; expect glitches under CPU load. \
             See Settings > Audio….",
        );
    }
    if !state.backend_warned && not_realtime(&status.backend_thread) {
        state.backend_warned = true;
        return Some(
            "PipeWire's audio thread is not running at real-time priority; expect glitches \
             under CPU load. See Settings > Audio….",
        );
    }
    None
}

#[cfg(test)]
mod realtime_status_message_tests {
    use super::{realtime_status_message, RtWarningState};
    use crate::platform::rt::RtOutcome;
    use crate::rt_priority::RtStatus;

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
            audio_callback: Some(RtOutcome::rtkit(10)),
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
            audio_callback: Some(RtOutcome::rtkit(10)),
            backend_thread: Some(RtOutcome::rtkit(20)),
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

#[cfg(test)]
mod output_links_tests;

#[cfg(test)]
mod device_lost_tests;

#[cfg(test)]
pub(crate) mod keep_awake_tests;

#[cfg(test)]
mod watchdog_wait_tests {
    #[test]
    fn a_stream_that_never_starts_is_retried_less_and_less_often() {
        let wait = |n| super::watchdog_wait_secs(2.0, n);
        assert_eq!(wait(0), 2.0);
        assert_eq!(wait(1), 4.0);
        assert_eq!(wait(3), 16.0);
        assert_eq!(wait(4), 30.0);
        assert_eq!(wait(u32::MAX), 30.0);
    }
}

#[cfg(test)]
mod stop_tests {
    use crate::audio_backend::fake::FakeBackend;
    use crate::effects::{Effect, EffectSlot};
    use crate::instrument::{Instrument, TransportInfo};
    use crate::plugin_source::PluginSource;
    use crate::{InstrumentKind, SlimphonicApp};
    use eframe::egui;
    use std::sync::{Arc, Mutex};

    /// What the fakes below were sent, in order.
    type Log = Arc<Mutex<Vec<String>>>;

    struct LoggingInstrument(Log);

    impl Instrument for LoggingInstrument {
        fn note_on(&mut self, note: u8, _velocity: u8) {
            self.0.lock().unwrap().push(format!("on {note}"));
        }
        fn note_off(&mut self, note: u8) {
            self.0.lock().unwrap().push(format!("off {note}"));
        }
        fn control_change_at(&mut self, cc: u8, value: u8, channel: u8, _offset: u32, _live: bool) {
            self.0
                .lock()
                .unwrap()
                .push(format!("cc {cc}={value} ch{channel}"));
        }
        fn render(&mut self, _: &mut [f32], _: usize, _: u32, _: f32, _: f32, _: &TransportInfo) {}
        fn reset(&mut self) {
            self.0.lock().unwrap().push("reset".to_string());
        }
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }

    struct LoggingEffect(Log, &'static str);

    impl Effect for LoggingEffect {
        fn process(&mut self, _: &mut [f32], _: usize, _: u32) {}
        fn reset(&mut self) {
            self.0.lock().unwrap().push(format!("reset {}", self.1));
        }
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }

    fn slot(log: &Log, name: &'static str) -> Arc<EffectSlot> {
        EffectSlot::new(
            name.to_string(),
            PluginSource::Clap {
                path: "/nowhere/logging.clap".into(),
                plugin_id: "com.slimphonic.logging".to_string(),
            },
            Vec::new(),
            Box::new(LoggingEffect(log.clone(), name)),
            None,
        )
    }

    fn count(log: &Log, entry: &str) -> usize {
        log.lock().unwrap().iter().filter(|e| *e == entry).count()
    }

    /// Stop with the song already stopped still silences everything: the
    /// instrument is reset, a held note ends and every channel gets All
    /// Sound Off and All Notes Off; the track's effects (a bypassed one
    /// too) and Master's are reset. Once: the next block sends nothing.
    #[test]
    fn stop_while_stopped_resets_and_ends_every_note() {
        let (backend, driver) = FakeBackend::new((48_000, 48_000));
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        let master = engine.master_effects.clone();
        let mut app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
        let idx = app.add_track(InstrumentKind::Bus);
        let log = Log::default();
        let handle = app.tracks[idx].track.clone();
        handle.set_instrument(Some(Box::new(LoggingInstrument(log.clone()))));
        let bypassed = slot(&log, "bypassed");
        bypassed.set_bypassed(true);
        handle
            .effects
            .edit(|slots| slots.extend([slot(&log, "insert"), bypassed]));
        master.edit(|slots| slots.push(slot(&log, "master")));
        handle.note_on(60, 100);
        assert!(driver.pump(256));
        assert!(!app.playing);
        assert_eq!(count(&log, "on 60"), 1);
        log.lock().unwrap().clear();

        app.stop_all();
        assert!(driver.pump(256));
        let entries = log.lock().unwrap().clone();
        assert!(count(&log, "reset") >= 1, "{entries:?}");
        assert_eq!(count(&log, "off 60"), 1, "{entries:?}");
        for channel in 0..16 {
            for cc in [120, 123] {
                let entry = format!("cc {cc}=0 ch{channel}");
                assert_eq!(count(&log, &entry), 1, "{entries:?}");
            }
        }
        for effect in ["insert", "bypassed", "master"] {
            let entry = format!("reset {effect}");
            assert_eq!(count(&log, &entry), 1, "{entries:?}");
        }
        log.lock().unwrap().clear();
        assert!(driver.pump(256));
        let after = log.lock().unwrap().clone();
        assert!(after.is_empty(), "{after:?}");
    }

    /// Space while playing is the Stop button: playhead back at the start
    /// position, everything silenced (the same All Sound Off, instrument
    /// reset). Space while stopped plays, and is not a second Stop.
    #[test]
    fn space_stops_while_playing_and_plays_while_stopped() {
        let (backend, driver) = FakeBackend::new((48_000, 48_000));
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        let mut app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
        let idx = app.add_track(InstrumentKind::Bus);
        let log = Log::default();
        app.tracks[idx]
            .track
            .set_instrument(Some(Box::new(LoggingInstrument(log.clone()))));
        app.click_ruler_at(2.0);
        let start = app.transport_start.start_beat;
        assert_eq!(start, 2.0);

        app.toggle_playback_by_space();
        assert!(app.playing, "Space while stopped plays");
        for _ in 0..20 {
            assert!(driver.pump(512));
        }
        assert!(engine_playhead(&app) > start);
        log.lock().unwrap().clear();

        app.toggle_playback_by_space();
        assert!(!app.playing, "Space while playing stops");
        assert!(driver.pump(512));
        assert_eq!(engine_playhead(&app), start, "back at the start position");
        assert_eq!(app.transport_start.start_beat, start);
        let entries = log.lock().unwrap().clone();
        assert!(count(&log, "reset") >= 1, "{entries:?}");
        assert_eq!(count(&log, "cc 120=0 ch0"), 1, "{entries:?}");

        // Space again plays (it is not a second Stop).
        app.toggle_playback_by_space();
        assert!(app.playing);
        assert_eq!(app.transport_start.start_beat, start);
    }

    /// Pause keeps the playhead (Play resumes from it); Stop rewinds.
    #[test]
    fn pause_keeps_the_playhead_and_stop_rewinds() {
        let (backend, driver) = FakeBackend::new((48_000, 48_000));
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        let mut app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
        app.toggle_playback();
        assert!(app.playing);
        for _ in 0..20 {
            assert!(driver.pump(512));
        }
        app.toggle_playback();
        assert!(!app.playing);
        assert!(driver.pump(512));
        let paused_at = app.audio.as_ref().unwrap().playhead_beats();
        assert!(paused_at > 0.0, "{paused_at}");
        app.toggle_playback();
        assert!(driver.pump(512));
        let resumed = app.audio.as_ref().unwrap().playhead_beats();
        assert!(resumed > paused_at, "{resumed} after {paused_at}");
        app.stop_all();
        assert!(!app.playing);
        assert!(driver.pump(512));
        assert_eq!(app.audio.as_ref().unwrap().playhead_beats(), 0.0);
    }

    fn app_on_fake() -> (SlimphonicApp, crate::audio_backend::fake::FakeDriver) {
        let (backend, driver) = FakeBackend::new((48_000, 48_000));
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        (
            SlimphonicApp::new(egui::Context::default(), Some(engine), None),
            driver,
        )
    }

    fn engine_playhead(app: &SlimphonicApp) -> f32 {
        app.audio.as_ref().unwrap().playhead_beats()
    }

    /// Pause keeps the playhead and the start position; the first Stop
    /// returns to the start position, the second to the song start.
    #[test]
    fn pause_then_stop_then_stop() {
        let (mut app, driver) = app_on_fake();
        app.click_ruler_at(2.0);
        assert!(driver.pump(512));
        assert_eq!(engine_playhead(&app), 2.0);
        app.toggle_playback();
        for _ in 0..10 {
            assert!(driver.pump(512));
        }
        app.toggle_playback();
        assert!(driver.pump(512));
        let paused_at = engine_playhead(&app);
        assert!(paused_at > 2.0, "{paused_at}");
        assert_eq!(app.transport_start.start_beat, 2.0);
        app.stop_all();
        assert!(driver.pump(512));
        assert_eq!(engine_playhead(&app), 2.0, "first Stop: the start position");
        assert_eq!(app.playhead_beats, 2.0);
        app.stop_all();
        assert!(driver.pump(512));
        assert_eq!(engine_playhead(&app), 0.0, "second Stop: the song start");
        assert_eq!(app.transport_start.start_beat, 0.0);
    }

    /// Stop during a count-in cancels it at the start position; a second
    /// Stop goes to the song start.
    #[test]
    fn stop_during_a_count_in() {
        let (mut app, driver) = app_on_fake();
        app.metronome_enabled = true;
        app.count_in.on_play = true;
        app.click_ruler_at(3.0);
        app.toggle_playback();
        assert!(app.audio.as_ref().unwrap().is_counting_in());
        for _ in 0..4 {
            assert!(driver.pump(512));
        }
        app.stop_all();
        assert!(!app.audio.as_ref().unwrap().is_counting_in());
        assert!(!app.playing);
        assert!(driver.pump(512));
        assert_eq!(engine_playhead(&app), 3.0);
        app.stop_all();
        assert!(driver.pump(512));
        assert_eq!(engine_playhead(&app), 0.0);
    }

    /// Play counts in when its row is on (or Record is on with the Record row),
    /// whether or not the metronome is on.
    #[test]
    fn count_in_on_play_follows_the_rows_whatever_the_metronome_does() {
        for (metronome, on_play, on_record, recording, expected) in [
            (true, false, true, false, false),
            (true, true, false, false, true),
            (true, false, true, true, true),
            (true, false, false, true, false),
            (false, true, false, false, true),
            (false, false, true, true, true),
            (false, false, false, true, false),
        ] {
            let (mut app, _driver) = app_on_fake();
            app.metronome_enabled = metronome;
            app.count_in.on_play = on_play;
            app.count_in.on_record = on_record;
            app.recording = recording;
            app.toggle_playback();
            let counting = app.audio.as_ref().unwrap().is_counting_in();
            assert_eq!(
                counting, expected,
                "metronome {metronome}, on_play {on_play}, on_record {on_record}, recording {recording}"
            );
        }
    }

    /// A clip preview started while the song plays stops it like Stop
    /// does: back to the start position, so the next Stop goes to 0.
    #[test]
    fn a_clip_preview_started_while_playing_stops_at_the_start_position() {
        let (mut app, driver) = app_on_fake();
        app.click_ruler_at(1.5);
        app.toggle_playback();
        for _ in 0..10 {
            assert!(driver.pump(512));
        }
        // No such clip: the song stops all the same, no preview starts.
        app.start_clip_preview(u64::MAX);
        assert!(!app.playing);
        assert!(app.clip_preview.is_none());
        assert!(driver.pump(512));
        assert_eq!(engine_playhead(&app), 1.5);
        assert_eq!(app.playhead_beats, 1.5);
        app.stop_all();
        assert!(driver.pump(512));
        assert_eq!(engine_playhead(&app), 0.0);
    }

    /// A range edit while stopped moves the start position and the
    /// playhead to its start; removing it leaves both.
    #[test]
    fn a_range_edit_moves_the_start_position_and_removal_keeps_it() {
        let (mut app, driver) = app_on_fake();
        let range = |s, e| crate::loop_range::LoopRange::new(s, e).unwrap();
        app.begin_loop_range_edit();
        app.apply_loop_range_edit(range(4.0, 8.0));
        assert!(app.end_loop_range_edit());
        assert!(driver.pump(512));
        assert_eq!(engine_playhead(&app), 4.0);
        assert_eq!(app.transport_start.start_beat, 4.0);
        app.remove_loop_range();
        assert_eq!(app.song_loop.range, None);
        assert_eq!(app.transport_start.start_beat, 4.0);
        assert!(driver.pump(512));
        assert_eq!(engine_playhead(&app), 4.0);
    }

    /// The Tracks pane reaches the range end, and the playhead only while
    /// a take runs.
    #[test]
    fn the_timeline_reaches_the_range_end() {
        let mut app = SlimphonicApp::for_test();
        assert_eq!(app.timeline_reach_bars(), 1.0);
        app.song_loop.range = crate::loop_range::LoopRange::new(8.0, 21.0);
        assert_eq!(app.timeline_reach_bars(), 6.0);
        app.playhead_beats = 100.0;
        assert_eq!(app.timeline_reach_bars(), 6.0, "no take running");
    }
}

#[cfg(test)]
mod song_end_tests {
    use crate::clip_placement::{Placement, PlacementLength};
    use crate::{InstrumentKind, SampleClipInstance, SampleLibraryClip, SlimphonicApp};

    /// A 4-bar loop at 161 BPM (44.1 kHz, cut to the nearest frame) on a Samples track at
    /// 134 BPM, its tempo estimated from its length as the import does, placed with
    /// `length`.
    fn app_with_loop(
        stretch: crate::clip_mix::ClipStretch,
        length: PlacementLength,
    ) -> SlimphonicApp {
        let mut app = SlimphonicApp::for_test();
        app.tempo_bpm = 134.0;
        let idx = app.add_track(InstrumentKind::Sample);
        let (rate, frames) = (44_100_u32, 262_957_usize);
        let secs = frames as f32 / rate as f32;
        app.sample_library.push(SampleLibraryClip {
            id: 1,
            name: "loop".into(),
            path: "loop.wav".into(),
            natural_length_secs: secs,
            tempo_bpm: Some((16.0 * 60.0 / f64::from(secs)) as f32),
            overview: None,
            original_frames: Some((rate, frames)),
        });
        app.tracks[idx].sample_instances.push(SampleClipInstance {
            id: 2,
            sample_id: 1,
            placement: Placement {
                length,
                ..Placement::at(0.0)
            },
            fade_in: Default::default(),
            fade_out: Default::default(),
            gain_db: 0.0,
            stretch,
            plays: true,
            reversed: false,
            edits: Default::default(),
            normalize: None,
        });
        app
    }

    /// A sample clip left at its own speed is as many beats as the tempo makes it: the song's
    /// length for an export and a digest is the project's, a followed clock does not move it;
    /// the loop and the End key, which meet the engine, read the played tempo.
    #[test]
    fn the_song_length_is_the_projects_while_the_loop_follows_the_played_tempo() {
        let mut app = app_with_loop(
            crate::clip_mix::ClipStretch::default(),
            PlacementLength::FollowsClip,
        );
        app.tempo_bpm = 120.0;
        let internal = app.song_length_beats();
        app.tempo_row.from_outside = true;
        app.tempo_row.external_bpm = Some(100.0);
        assert_eq!(app.song_length_beats(), internal);
        let played = app.song_length_beats_on(&app.played_map());
        assert!(
            played < internal,
            "{played} beats at 100, {internal} at 120"
        );
    }

    /// The stretch's rounding leaves the loop a hair over four bars; the song still loops
    /// at four.
    #[test]
    fn a_loop_stretched_to_tempo_a_hair_long_loops_at_its_own_bars() {
        let app = app_with_loop(
            crate::clip_mix::ClipStretch::ToTempo,
            PlacementLength::FollowsClip,
        );
        let beats = app.song_length_beats();
        assert!(beats > 16.0 && beats < 16.001, "{beats}");
        assert_eq!(app.loop_length_bars(), 4.0);
    }

    /// Content 2 ms past the bar line is real content: it gets its bar. Half a millisecond
    /// is not.
    #[test]
    fn content_well_past_a_bar_line_still_adds_the_bar() {
        let beats_per_ms = 134.0 / 60_000.0;
        for (ms, bars) in [(2.0, 5.0), (0.5, 4.0)] {
            let length = PlacementLength::Pinned(16.0 + ms * beats_per_ms);
            let app = app_with_loop(crate::clip_mix::ClipStretch::Off, length);
            assert_eq!(app.loop_length_bars(), bars, "{ms} ms");
        }
    }
}
