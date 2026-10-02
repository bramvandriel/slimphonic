//! Model glue for a Recording track's external input: connect/disconnect,
//! the auto-rename/color on connect, and the async plumbing that keeps
//! `AudioInputBackend::open`/`list_sources` off the GUI thread (`plans/
//! 20260919.AudioInput.md`). The UI dialog (`ui/tracks.rs`) only ever
//! calls into this file; it never touches a concrete input backend
//! (`audio_backend::cpal_pulse::PulseInputBackend` today), so a backend
//! swap doesn't touch the UI.

use std::sync::mpsc::Receiver;
use std::sync::Arc;

use crate::app_midi::make_unique_name;
use crate::audio_input::{
    self, lost_ms, InputCapture, InputChannels, InputLosses, InputPick, InputSource,
};
#[cfg(test)]
use crate::audio_input::{AudioInputBackend, InputSourceKind};
use crate::take_writer::{self, TakeWriter};
use crate::{ArmState, AudioInputBinding, SampleClipInstance, SlimphonicApp, TrackKind};

/// One track's in-progress take: the writer thread draining `capture`'s
/// take ring into a file, plus enough placement info (frozen at start,
/// same as `TrackHandle::scheduled_off_sample` freezes a note-off) to
/// grow the lane's live placeholder and place the finished clip.
pub(crate) struct ActiveTake {
    pub(crate) writer: Arc<TakeWriter>,
    pub(crate) capture: Arc<dyn InputCapture>,
    pub(crate) start_beat: f32,
    pub(crate) trim_start_beats: f32,
    pub(crate) sample_rate: u32,
    /// Stop requested: the writer is draining the take ring. The take is
    /// placed once the writer is ready (`complete_ready_takes`); a new
    /// take on this track waits until then, so two writers never drain
    /// one ring.
    pub(crate) stopping: bool,
    /// The capture's `InputLosses::take_lost_frames` when the take
    /// started, so only this take's losses are reported.
    pub(crate) lost_frames_at_start: u64,
    /// This take's lost frames as last shown in the status bar.
    pub(crate) lost_frames_reported: u64,
}

/// What a capture lost since `seen` (the reading last folded into the
/// dropout counters, and which capture it was, by address), given
/// `now` from capture `key`. A replaced capture counts from zero.
fn input_loss_delta(
    seen: Option<(usize, InputLosses)>,
    key: usize,
    now: InputLosses,
) -> InputLosses {
    match seen {
        Some((seen_key, earlier)) if seen_key == key => now.since(earlier),
        _ => now,
    }
}

/// A placed take whose writer is still `fsync`ing its file. Kept so a
/// late failure is still reported, and so shutdown can wait for it.
pub(crate) struct SyncingTake {
    writer: Arc<TakeWriter>,
    /// Whether `writer.error()` already reached the status bar.
    error_reported: bool,
}

/// The status-bar text for a take that a failed write ended.
fn take_error_message(track_name: &str, error: &str) -> String {
    format!("Recording on {track_name} stopped: {error}. The audio recorded until then is kept.")
}

/// One in-flight `AudioInputBackend::open` call.
pub(crate) struct PendingInputConnect {
    track_id: u64,
    rx: Receiver<Result<Arc<dyn InputCapture>, String>>,
}

/// A connect held back until the user confirms the feedback warning
/// (`audio_input::feedback_risk_message`).
pub(crate) struct PendingFeedbackConfirm {
    track_id: u64,
    source: InputSource,
    channel_label: String,
    channels: InputChannels,
    message: String,
}

/// Where a "Record now" arm goes once a frame's recording work is done:
/// back to `Off` once the transport is stopped (no count-in either) and
/// no take is running any more, so it records the take it asked for and
/// no other. Every other arm state stays as the user set it.
fn settle_record_now(arm: ArmState, transport_running: bool, take_running: bool) -> ArmState {
    match arm {
        ArmState::RecordNow if !transport_running && !take_running => ArmState::Off,
        other => other,
    }
}

/// The short device name a connected input's binding is displayed/
/// renamed with: the first word of the source's own product name when
/// it has one (`InputSource::product_name`, PulseAudio's standard
/// `device.product.name` -- what the hardware itself reports, e.g. "M4"
/// for a MOTU M4), else the first word of its display description
/// ("MOTU M4 Analog Surround 4.0" -> "MOTU"). A generic onboard audio
/// codec (e.g. "Family 17h/19h HD Audio Controller Analog Stereo") has
/// no separate product name to fall back on -- that's the hardware's own
/// driver-reported name, not something this app can shorten further.
fn short_source_name(source: &InputSource) -> &str {
    if source.mic_port.is_some() {
        return "Mic";
    }
    let name = source
        .product_name
        .as_deref()
        .unwrap_or(&source.display_name);
    name.split_whitespace().next().unwrap_or(name)
}

/// A `channel_picks` label's own short suffix for a track name: "In
/// 1+2" becomes "1+2" (the generic "In " prefix dropped); the
/// two-channel case's "L"/"R"/"L+R" already read fine as-is.
fn channel_name_suffix(channel_label: &str) -> &str {
    channel_label.strip_prefix("In ").unwrap_or(channel_label)
}

impl SlimphonicApp {
    /// Kicks a background source listing for the input dialog; `poll_
    /// input_sources` picks up the result on a later frame. Safe to call
    /// on every dialog open -- a listing already in flight is left
    /// alone rather than doubled up.
    pub(crate) fn refresh_input_sources(&mut self) {
        if self.input_sources_rx.is_some() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let backend = self.input_backend.clone();
        let spawned = std::thread::Builder::new()
            .name("audio-input-list".to_string())
            .spawn(move || {
                let _ = tx.send(backend.list_sources());
            });
        if spawned.is_ok() {
            self.input_sources_rx = Some(rx);
        }
    }

    /// Drains a finished listing into `input_sources`; called once per
    /// frame from `update()`.
    pub(crate) fn poll_input_sources(&mut self) {
        let Some(rx) = &self.input_sources_rx else {
            return;
        };
        if let Ok(sources) = rx.try_recv() {
            self.input_sources = sources;
            self.input_sources_rx = None;
        }
    }

    /// Connects `track_idx` to `source`/`channels`, unless that source
    /// records this app's own output: then the feedback warning
    /// (`draw_feedback_confirm`) asks first, and nothing changes until
    /// the user confirms.
    pub(crate) fn connect_track_input(
        &mut self,
        track_idx: usize,
        source: &InputSource,
        channel_label: &str,
        channels: InputChannels,
    ) {
        let Some(track) = self.tracks.get(track_idx) else {
            return;
        };
        if track.kind != TrackKind::Recording {
            return;
        }
        match audio_input::feedback_risk_message(source) {
            Some(message) => {
                self.pending_feedback_confirm = Some(PendingFeedbackConfirm {
                    track_id: track.id,
                    source: source.clone(),
                    channel_label: channel_label.to_string(),
                    channels,
                    message,
                })
            }
            None => self.connect_track_input_now(track_idx, source, channel_label, channels),
        }
    }

    /// The feedback warning for `pending_feedback_confirm`, a modal:
    /// Connect goes ahead, Cancel (or Escape) leaves the track's input as
    /// it was. Called once per frame.
    pub(crate) fn draw_feedback_confirm(&mut self, ctx: &eframe::egui::Context) {
        let Some(pending) = &self.pending_feedback_confirm else {
            return;
        };
        let Some(confirmed) =
            crate::ui::audio_input_ui::draw_feedback_confirm(ctx, &pending.message)
        else {
            return;
        };
        let Some(pending) = self.pending_feedback_confirm.take() else {
            return;
        };
        if !confirmed {
            return;
        }
        if let Some(idx) = self.tracks.iter().position(|t| t.id == pending.track_id) {
            self.connect_track_input_now(
                idx,
                &pending.source,
                &pending.channel_label,
                pending.channels,
            );
        }
    }

    /// Starts connecting `track_idx` to `source`/`channels`. The track's
    /// name, color (via the name, see `Track::has_own_color`)
    /// and binding update immediately -- the dialog closes onto a track
    /// that already looks connected -- while the actual `Simple::new`
    /// call runs on a worker and `poll_pending_input_connects` picks up
    /// the result once it lands.
    fn connect_track_input_now(
        &mut self,
        track_idx: usize,
        source: &InputSource,
        channel_label: &str,
        channels: InputChannels,
    ) {
        let Some(track) = self.tracks.get(track_idx) else {
            return;
        };
        if track.kind != TrackKind::Recording {
            return;
        }
        let track_id = track.id;
        self.push_app_undo();
        // "M4_1+2"-style: short device name, an underscore, then the
        // channel pick's own short suffix -- `TrackKind::Recording`
        // already gives this track its own distinct look (name-button
        // behavior, input knob, the armed pulse), so the name itself no
        // longer needs a leading icon glyph to read as "this one records".
        let desired = format!(
            "{}_{}",
            short_source_name(source),
            channel_name_suffix(channel_label)
        );
        let unique = make_unique_name(&desired, |n| self.tracks.iter().any(|t| t.name == n))
            .unwrap_or(desired);

        let pick = InputPick {
            source_id: source.id.clone(),
            source_channels: source.channels,
            channels,
        };
        let output_rate = self.input_rate();
        self.status_message = Some(format!("Connecting to {}…", source.display_name));

        if let Some(track) = self.tracks.get_mut(track_idx) {
            track.name = unique;
            track.audio_input = Some(AudioInputBinding {
                source_id: source.id.clone(),
                source_channels: source.channels,
                channels,
                display_name: format!("{} ({channel_label})", source.display_name),
                // "Arm with DAW" by default, not Disarmed: connecting an
                // input is the one moment a user is actively setting a
                // Recording track up, so it should already be ready to
                // record alongside the DAW's own Record button rather
                // than silently doing nothing until a second, separate
                // arm step.
                arm: ArmState::WithDaw,
            });
        }
        self.spawn_connect(track_id, pick, output_rate);
    }

    /// Re-opens an already-known binding (project load, undo/redo): the
    /// name/color/binding are already in place, only the live capture is
    /// missing. A device that's vanished since just leaves the binding
    /// unconnected with a status message -- `poll_pending_input_connects`
    /// doesn't distinguish the two cases.
    pub(crate) fn reconnect_track_input(&mut self, track_idx: usize) {
        let Some(track) = self.tracks.get(track_idx) else {
            return;
        };
        let Some(binding) = track.audio_input.clone() else {
            return;
        };
        let track_id = track.id;
        let pick = InputPick {
            source_id: binding.source_id,
            source_channels: binding.source_channels,
            channels: binding.channels,
        };
        let output_rate = self.input_rate();
        self.spawn_connect(track_id, pick, output_rate);
    }

    /// The rate inputs are opened at: the engine's, so monitoring and
    /// takes run at the song's rate.
    fn input_rate(&self) -> u32 {
        self.audio.as_ref().map(|a| a.sample_rate).unwrap_or(44100)
    }

    /// Reconnects every input whose capture runs at another rate than the
    /// engine now does (a sample-rate change, a stream rebuilt at another
    /// rate, a connect that landed after one): such a capture would
    /// monitor at the wrong speed and record takes with a wrong header.
    /// A take on it finishes first, at its own rate. Called once per
    /// frame from `update_recording`; a track whose connect is still in
    /// flight waits for it.
    fn reconcile_input_rates(&mut self) {
        let rate = self.input_rate();
        let stale: Vec<usize> = self
            .tracks
            .iter()
            .enumerate()
            .filter(|(_, t)| {
                t.audio_input.is_some()
                    && t.track
                        .input_capture()
                        .is_some_and(|c| c.sample_rate() != rate)
                    && !self
                        .pending_input_connects
                        .iter()
                        .any(|p| p.track_id == t.id)
            })
            .map(|(idx, _)| idx)
            .collect();
        if stale.is_empty() {
            return;
        }
        for &idx in &stale {
            let track_id = self.tracks[idx].id;
            self.finish_take(track_id);
            self.tracks[idx].track.set_input(None);
            self.reconnect_track_input(idx);
        }
        self.status_message = Some(format!(
            "Reconnecting {} input(s) at {rate} Hz…",
            stale.len()
        ));
    }

    fn spawn_connect(&mut self, track_id: u64, pick: InputPick, output_rate: u32) {
        let (tx, rx) = std::sync::mpsc::channel();
        let backend = self.input_backend.clone();
        let spawned = std::thread::Builder::new()
            .name("audio-input-connect".to_string())
            .spawn(move || {
                let _ = tx.send(backend.open(&pick, output_rate));
            });
        match spawned {
            Ok(_) => self
                .pending_input_connects
                .push(PendingInputConnect { track_id, rx }),
            Err(_) => {
                self.status_message = Some("Failed to start the input connection.".to_string())
            }
        }
    }

    /// Drains any finished connect attempts (success or failure) into
    /// `TrackHandle::input`; called once per frame from `update()`.
    pub(crate) fn poll_pending_input_connects(&mut self) {
        if self.pending_input_connects.is_empty() {
            return;
        }
        let mut landed = Vec::new();
        for (i, pending) in self.pending_input_connects.iter().enumerate() {
            if let Ok(result) = pending.rx.try_recv() {
                landed.push((i, pending.track_id));
                let track = self.tracks.iter_mut().find(|t| t.id == pending.track_id);
                match (track, result) {
                    (Some(track), Ok(capture)) => {
                        track.track.set_input(Some(capture));
                        self.status_message = Some(format!("{} connected", track.name));
                    }
                    (Some(track), Err(e)) => {
                        self.status_message = Some(format!("Couldn't connect {}: {e}", track.name));
                    }
                    (None, _) => {}
                }
            }
        }
        for (i, _) in landed.into_iter().rev() {
            self.pending_input_connects.remove(i);
        }
    }

    /// Disconnects `track_idx`'s input: clears both the model binding and
    /// the live capture. The track's name/color stand as they are -- a
    /// later rename by the user, or a later reconnect, both start from
    /// whatever the name already is.
    pub(crate) fn disconnect_track_input(&mut self, track_idx: usize) {
        let Some(track) = self.tracks.get(track_idx) else {
            return;
        };
        if track.audio_input.is_none() {
            return;
        }
        let track_id = track.id;
        // A take in progress is finished (and its audio kept) rather
        // than silently dropped out from under the user.
        if self.active_takes.contains_key(&track_id) {
            self.finish_take(track_id);
        }
        self.push_app_undo();
        if let Some(track) = self.tracks.get_mut(track_idx) {
            track.audio_input = None;
            track.track.set_input(None);
        }
    }

    /// Sets `track_idx`'s arm mode (from the name pill's right-click
    /// menu). Not undo-able: arm state is transient, never persisted.
    pub(crate) fn set_track_arm(&mut self, track_idx: usize, arm: ArmState) {
        if let Some(binding) = self
            .tracks
            .get_mut(track_idx)
            .and_then(|t| t.audio_input.as_mut())
        {
            binding.arm = arm;
        }
    }

    /// "Record now": arms `track_idx` for one take and always starts the
    /// transport, playing or not (`plans/20260919.AudioInput.md`'s
    /// Decided section). The take itself starts the moment
    /// `update_recording` next sees this track playing and armed, on the
    /// very next frame; Stop ends it and disarms the track
    /// (`settle_record_now`).
    pub(crate) fn record_now(&mut self, track_idx: usize) {
        self.set_track_arm(track_idx, ArmState::RecordNow);
        self.start_transport_for_recording();
    }

    /// Starts the transport unconditionally, without `toggle_playback`'s
    /// stop-side reset-to-zero: "Record now"/an Arm-with-DAW take starts
    /// wherever the playhead already is, playing or not. A metronome-on
    /// count-in gates this exactly like `toggle_playback`'s own start
    /// branch -- the take itself only actually starts once `playing`
    /// flips true after the count-in finishes, via the arm state already
    /// set before this call and `update_recording`'s own per-frame check.
    pub(crate) fn start_transport_for_recording(&mut self) {
        if let Some(audio) = &self.audio {
            if self.playing || audio.is_counting_in() {
                return;
            }
            if self.metronome_enabled {
                audio.start_count_in();
            } else {
                audio.set_playing(true);
                self.playing = true;
            }
        }
    }

    /// Starts/stops each armed track's take as the transport and the
    /// record button demand, grows every running take's `frames_
    /// written` readout, and ends a take whose input has died (a
    /// vanished device). Called once per frame from `update()`. A take
    /// runs on the capture clock, not the song's -- it never stops on a
    /// song loop and may outgrow the song (`plans/20260919.AudioInput.md`).
    pub(crate) fn update_recording(&mut self) {
        self.reconcile_input_rates();
        let playing = self.playing;
        let recording_button = self.recording;

        let mut to_start: Vec<usize> = Vec::new();
        let mut to_stop: Vec<u64> = Vec::new();
        for (idx, track) in self.tracks.iter().enumerate() {
            let Some(binding) = &track.audio_input else {
                continue;
            };
            let wants = match binding.arm {
                ArmState::Off => false,
                ArmState::WithDaw => playing && recording_button,
                ArmState::ArmedForPlay | ArmState::RecordNow => playing,
            };
            // A stopping take finishes first: a new one on this track
            // starts on a later frame, once the old writer is done with
            // the ring.
            if !wants {
                self.takes_held_off.remove(&track.id);
            }
            match self.active_takes.get(&track.id) {
                None if wants && !self.takes_held_off.contains(&track.id) => to_start.push(idx),
                Some(take) if !wants && !take.stopping => to_stop.push(track.id),
                _ => {}
            }
        }
        for idx in to_start {
            self.start_take(idx);
        }
        for track_id in to_stop {
            self.finish_take(track_id);
        }

        // A take that can't go on ends at once, keeping what it has: its
        // file can't be written (disk full, disk removed), or its capture
        // died (a vanished device) and nothing feeds it any more.
        let mut ended: Vec<(u64, Option<String>)> = Vec::new();
        for (id, take) in &self.active_takes {
            if take.stopping {
                continue;
            }
            if let Some(error) = take.writer.error() {
                ended.push((*id, Some(error)));
            } else if !take.capture.is_alive() {
                ended.push((*id, None));
            }
        }
        for (track_id, error) in ended {
            self.takes_held_off.insert(track_id);
            self.status_message = Some(match error {
                Some(error) => take_error_message(&self.track_name_of(track_id), &error),
                None => "Recording input disconnected — take stopped".to_string(),
            });
            self.finish_take(track_id);
        }
        self.collect_input_losses();
        self.report_take_losses();
        self.complete_ready_takes();
        self.reap_synced_takes();

        let transport_running = playing || self.audio.as_ref().is_some_and(|a| a.is_counting_in());
        for track in &mut self.tracks {
            let take_running = self.active_takes.contains_key(&track.id);
            if let Some(binding) = &mut track.audio_input {
                binding.arm = settle_record_now(binding.arm, transport_running, take_running);
            }
        }
    }

    /// Folds what every connected input lost since the last frame into
    /// the engine's dropout counters (CPU popup, smoke line).
    fn collect_input_losses(&mut self) {
        let mut seen = std::collections::HashMap::new();
        for track in &self.tracks {
            let Some(capture) = track.track.input_capture() else {
                continue;
            };
            let key = Arc::as_ptr(&capture) as *const () as usize;
            let now = capture.losses();
            let delta = input_loss_delta(self.input_losses_seen.get(&track.id).copied(), key, now);
            if let Some(audio) = &self.audio {
                audio.dropouts().add_input_losses(delta);
            }
            seen.insert(track.id, (key, now));
        }
        self.input_losses_seen = seen;
    }

    /// Says in the status bar, as it happens, when a running take lost
    /// audio (its writer fell behind, the gap filled with silence).
    fn report_take_losses(&mut self) {
        let mut grown = None;
        for (id, take) in self.active_takes.iter_mut() {
            let lost = take
                .capture
                .losses()
                .take_lost_frames
                .saturating_sub(take.lost_frames_at_start);
            if lost > take.lost_frames_reported {
                take.lost_frames_reported = lost;
                grown = Some((*id, lost, take.sample_rate));
            }
        }
        if let Some((track_id, lost, rate)) = grown {
            self.status_message = Some(format!(
                "Recording: {} ms of audio lost on {} (the disk fell behind; filled with \
                 silence, so the take stays in time)",
                lost_ms(lost, rate),
                self.track_name_of(track_id)
            ));
        }
    }

    fn start_take(&mut self, track_idx: usize) {
        let engine_rate = self.input_rate();
        let Some(track) = self.tracks.get(track_idx) else {
            return;
        };
        let Some(capture) = track.track.input_capture() else {
            self.status_message = Some(format!("{}: no input connected yet", track.name));
            return;
        };
        // The capture's own rate, not the engine's: the file holds what the
        // capture delivers. The two only differ until
        // `reconcile_input_rates` has reconnected it.
        let sample_rate = capture.sample_rate().max(1);
        let Some(channels) = track.audio_input.as_ref().map(|b| b.channels.count()) else {
            return;
        };
        let track_id = track.id;
        let track_name = track.name.clone();
        // What the performer heard ran one output buffer behind the
        // playhead, and what the mic heard reaches us one capture latency
        // later: the take sits both behind its transport position.
        let output_latency = self
            .audio
            .as_ref()
            .and_then(|a| a.buffer_size_frames)
            .unwrap_or(0) as u64
            * sample_rate as u64
            / engine_rate.max(1) as u64;
        let output_latency = output_latency.min(u32::MAX as u64) as u32;
        let latency = capture.latency_frames().saturating_add(output_latency);
        let (start_beat, trim_start_beats) = take_writer::take_start_placement(
            self.playhead_beats,
            latency,
            sample_rate,
            self.tempo_bpm,
        );

        let dir = match &self.project_dir {
            Some(p) => p.join("samples"),
            None => std::env::temp_dir(),
        };
        let _ = std::fs::create_dir_all(&dir);
        let take_number = take_writer::next_take_number(
            self.sample_library.iter().map(|c| c.name.as_str()),
            &track_name,
        );
        let date = take_writer::format_date(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
        );
        // A second, independent guard against ever overwriting a real
        // earlier take -- see `first_unused_take_number`'s own doc
        // comment for why the sample-library count above isn't trusted
        // alone.
        let take_number =
            take_writer::first_unused_take_number(take_number, &track_name, &date, |name| {
                dir.join(name).exists()
            });
        let path = dir.join(take_writer::take_file_name(&track_name, take_number, &date));

        // A block the capture had in flight when the previous take
        // stopped can still sit in the ring; it isn't part of this take.
        // No writer drains this ring now (a stopping take holds off a new
        // one until its writer is ready), so clearing it here is safe.
        capture.clear_take();
        let lost_frames_at_start = capture.losses().take_lost_frames;
        capture.set_recording(true);
        match TakeWriter::start(capture.clone(), path, channels, sample_rate) {
            Ok(writer) => {
                self.status_message = Some(format!("Recording {track_name}…"));
                self.active_takes.insert(
                    track_id,
                    ActiveTake {
                        writer,
                        capture,
                        start_beat,
                        trim_start_beats,
                        sample_rate,
                        stopping: false,
                        lost_frames_at_start,
                        lost_frames_reported: 0,
                    },
                );
            }
            Err(e) => {
                capture.set_recording(false);
                self.status_message = Some(e);
            }
        }
    }

    /// Ends a running take: stops feeding its ring and asks its writer to
    /// drain and finish, without waiting -- the clip is placed a frame or
    /// so later, once the writer is ready (`complete_ready_takes`), and
    /// the `fsync` after that never blocks the GUI. Idempotent.
    pub(crate) fn finish_take(&mut self, track_id: u64) {
        let Some(take) = self.active_takes.get_mut(&track_id) else {
            return;
        };
        if take.stopping {
            return;
        }
        take.stopping = true;
        take.capture.set_recording(false);
        take.writer.request_stop();
    }

    /// Places every stopping take whose writer is ready.
    fn complete_ready_takes(&mut self) {
        let ready: Vec<u64> = self
            .active_takes
            .iter()
            .filter(|(_, t)| t.stopping && t.writer.is_ready())
            .map(|(id, _)| *id)
            .collect();
        for track_id in ready {
            self.complete_take(track_id);
        }
    }

    /// Registers a ready take's file through `register_take_sample_clip`
    /// and places it as an ordinary sample clip -- unless the track is
    /// gone (`app_tracks::finish_remove_track`) or no longer takes sample
    /// clips (`change_instrument`): the audio is then still kept in the
    /// sample library, just not placed anywhere.
    fn complete_take(&mut self, track_id: u64) {
        let Some(take) = self.active_takes.remove(&track_id) else {
            return;
        };
        let error = take.writer.error();
        self.syncing_takes.push(SyncingTake {
            writer: take.writer.clone(),
            error_reported: error.is_some(),
        });
        let frames = take.writer.frames_written();
        let path = take.writer.path().to_path_buf();
        let track_idx = self
            .tracks
            .iter()
            .position(|t| t.id == track_id && t.kind.supports_sample_clips());
        if let Some(error) = &error {
            self.status_message = Some(take_error_message(&self.track_name_of(track_id), error));
        }
        if frames == 0 {
            let _ = std::fs::remove_file(&path);
            return;
        }
        self.push_app_undo();
        // The writer already folded this file's overview live, block by
        // block, as it wrote -- register it with that overview directly
        // rather than routing through the background worker for a
        // decode it doesn't need (`plans/20260919.
        // WaveformLodAndInlineAutomation.md` Part A).
        let overview = take.writer.take_overview().unwrap_or_else(|| {
            let channels = if take.writer.channels() <= 1 { 1 } else { 2 };
            crate::waveform_overview::WaveformOverview {
                channels,
                buckets_per_second: crate::waveform_overview::OVERVIEW_PAIRS_PER_SECOND as f32,
                buckets: Vec::new(),
            }
        });
        let sample_id = self.register_take_sample_clip(&path, overview);
        let Some(track_idx) = track_idx else {
            return;
        };
        let total_length_beats =
            take_writer::frames_to_beats(frames, take.sample_rate, self.tempo_bpm);
        let visible_length_beats = (total_length_beats - take.trim_start_beats).max(0.01);
        let id = self.next_sample_instance_id;
        self.next_sample_instance_id += 1;
        if let Some(track) = self.tracks.get_mut(track_idx) {
            track.sample_instances.push(SampleClipInstance {
                id,
                sample_id,
                placement: crate::clip_placement::Placement {
                    start_beat: take.start_beat,
                    trim_start: take.trim_start_beats,
                    length: crate::clip_placement::PlacementLength::Pinned(visible_length_beats),
                },
            });
        }
        if error.is_none() {
            let lost = if take.lost_frames_reported > 0 {
                format!(
                    "; {} ms lost, filled with silence",
                    lost_ms(take.lost_frames_reported, take.sample_rate)
                )
            } else {
                String::new()
            };
            self.status_message = Some(format!(
                "Recording finished: {} ({}ch, {frames} frames{lost})",
                path.file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default(),
                take.writer.channels(),
            ));
        }
    }

    /// Drops placed takes whose `fsync` is done, reporting one that failed.
    fn reap_synced_takes(&mut self) {
        let mut message = None;
        self.syncing_takes.retain(|take| {
            if !take.writer.is_finished() {
                return true;
            }
            take.writer.join();
            if !take.error_reported {
                if let Some(error) = take.writer.error() {
                    message = Some(format!("Recording: {error}"));
                }
            }
            false
        });
        if message.is_some() {
            self.status_message = message;
        }
    }

    /// Shutdown: ends every take and waits until its file is on disk, the
    /// one place a GUI-side caller waits on a writer. Nothing is placed:
    /// the app is closing.
    pub(crate) fn finish_takes_for_exit(&mut self) {
        for take in self.active_takes.values() {
            take.capture.set_recording(false);
            take.writer.request_stop();
        }
        for (_, take) in self.active_takes.drain() {
            take.writer.join();
        }
        for take in self.syncing_takes.drain(..) {
            take.writer.join();
        }
    }

    fn track_name_of(&self, track_id: u64) -> String {
        self.tracks
            .iter()
            .find(|t| t.id == track_id)
            .map(|t| t.name.clone())
            .unwrap_or_else(|| "a removed track".to_string())
    }
}

#[cfg(test)]
mod arm_tests {
    use super::*;
    use eframe::egui;

    #[test]
    fn set_track_arm_only_touches_the_named_track() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(crate::InstrumentKind::Recording);
        app.tracks[idx].audio_input = Some(AudioInputBinding {
            source_id: "s".to_string(),
            source_channels: 2,
            channels: InputChannels::Stereo(0, 1),
            display_name: "Test".to_string(),
            arm: ArmState::Off,
        });
        app.set_track_arm(idx, ArmState::WithDaw);
        assert_eq!(
            app.tracks[idx].audio_input.as_ref().unwrap().arm,
            ArmState::WithDaw
        );
    }

    /// Disconnecting clears the whole binding, not just the source id --
    /// this is what the input dialog's Arm column relies on to fall back
    /// to Disarm and disable itself (no binding left to read an `arm`
    /// off), and what the Tracks pane's armed-row pulse relies on to stop
    /// (`ui/tracks.rs`'s own `.is_some_and(|b| b.arm != ArmState::Off)`
    /// is `false` on `None` regardless of what `arm` last held).
    #[test]
    fn disconnecting_an_armed_track_clears_the_whole_binding() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(crate::InstrumentKind::Recording);
        app.tracks[idx].audio_input = Some(AudioInputBinding {
            source_id: "s".to_string(),
            source_channels: 2,
            channels: InputChannels::Stereo(0, 1),
            display_name: "Test".to_string(),
            arm: ArmState::ArmedForPlay,
        });

        app.disconnect_track_input(idx);

        assert!(
            app.tracks[idx].audio_input.is_none(),
            "no binding left at all -- not one reset to ArmState::Off"
        );
    }

    #[test]
    fn connect_track_input_is_a_no_op_on_a_plain_samples_track() {
        // A Samples track structurally never gets an input -- only the UI
        // wiring (Recording's own name-button dialog) can offer this
        // action, but the model-level guard is what actually enforces it.
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(crate::InstrumentKind::Sample);
        let source = crate::audio_input::InputSource {
            id: "s".to_string(),
            display_name: "Test Interface".to_string(),
            product_name: None,
            mic_port: None,
            channels: 2,
            kind: crate::audio_input::InputSourceKind::Interface,
            monitors_default_output: false,
        };

        app.connect_track_input(idx, &source, "1+2", InputChannels::Stereo(0, 1));

        assert!(
            app.tracks[idx].audio_input.is_none(),
            "a Samples track must never accept an input binding"
        );
    }

    #[test]
    fn a_record_now_arm_falls_back_to_off_once_stopped_and_no_take_runs() {
        use ArmState::*;
        // Still recording, or still counting in: stays armed.
        assert_eq!(settle_record_now(RecordNow, true, true), RecordNow);
        assert_eq!(settle_record_now(RecordNow, true, false), RecordNow);
        // The frame Stop is seen, the take is still being finished.
        assert_eq!(settle_record_now(RecordNow, false, true), RecordNow);
        assert_eq!(settle_record_now(RecordNow, false, false), Off);
        // A deliberate arm is never touched.
        for arm in [Off, WithDaw, ArmedForPlay] {
            assert_eq!(settle_record_now(arm, false, false), arm);
        }
    }

    /// The whole Record-now cycle through the app: armed while playing,
    /// disarmed (not left on "Go rogue") after Stop.
    #[test]
    fn record_now_disarms_the_track_after_stop() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(crate::InstrumentKind::Recording);
        app.tracks[idx].audio_input = Some(AudioInputBinding {
            source_id: "s".to_string(),
            source_channels: 2,
            channels: InputChannels::Stereo(0, 1),
            display_name: "Test".to_string(),
            arm: ArmState::WithDaw,
        });
        app.set_track_arm(idx, ArmState::RecordNow);
        app.playing = true;
        app.update_recording();
        assert_eq!(
            app.tracks[idx].audio_input.as_ref().unwrap().arm,
            ArmState::RecordNow
        );

        app.playing = false;
        app.update_recording();
        assert_eq!(
            app.tracks[idx].audio_input.as_ref().unwrap().arm,
            ArmState::Off
        );
    }

    #[test]
    fn a_source_recording_our_own_output_waits_for_confirmation() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(crate::InstrumentKind::Recording);
        let source = crate::audio_input::InputSource {
            id: "alsa_output.usb-M4.monitor".to_string(),
            display_name: "Monitor of M4".to_string(),
            product_name: Some("M4".to_string()),
            mic_port: None,
            channels: 2,
            kind: crate::audio_input::InputSourceKind::DesktopMonitor,
            monitors_default_output: true,
        };
        let name_before = app.tracks[idx].name.clone();

        app.connect_track_input(idx, &source, "L+R", InputChannels::Stereo(0, 1));

        assert!(
            app.tracks[idx].audio_input.is_none(),
            "nothing connected yet"
        );
        assert_eq!(app.tracks[idx].name, name_before);
        assert!(app.pending_feedback_confirm.is_some());
    }

    #[test]
    fn connecting_an_input_defaults_to_armed_with_daw() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(crate::InstrumentKind::Recording);
        let source = crate::audio_input::InputSource {
            id: "s".to_string(),
            display_name: "Test Interface".to_string(),
            product_name: None,
            mic_port: None,
            channels: 2,
            kind: crate::audio_input::InputSourceKind::Interface,
            monitors_default_output: false,
        };

        app.connect_track_input(idx, &source, "1+2", InputChannels::Stereo(0, 1));

        assert_eq!(
            app.tracks[idx].audio_input.as_ref().unwrap().arm,
            ArmState::WithDaw,
            "a freshly connected Recording track should already be armed with the DAW, not need a separate arm step"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_source_name_prefers_the_product_name_over_the_description() {
        let source = |product_name: Option<&str>, display_name: &str| InputSource {
            id: "s".to_string(),
            display_name: display_name.to_string(),
            product_name: product_name.map(str::to_string),
            mic_port: None,
            channels: 2,
            kind: InputSourceKind::Interface,
            monitors_default_output: false,
        };
        // Product name present (a real external interface): just its
        // first word, ignoring the fuller description entirely.
        assert_eq!(
            short_source_name(&source(Some("M4"), "MOTU M4 Analog Surround 4.0")),
            "M4"
        );
        assert_eq!(
            short_source_name(&source(
                Some("Scarlett 2i2 USB"),
                "Focusrite Scarlett 2i2 Analog Stereo"
            )),
            "Scarlett"
        );
        // No product name (a generic onboard codec): first word of the
        // description instead.
        assert_eq!(
            short_source_name(&source(
                None,
                "Family 17h/19h HD Audio Controller Analog Stereo"
            )),
            "Family"
        );
        // A microphone is renamed as one, whatever chip it sits on.
        let mut mic = source(Some("Realtek ALC285"), "Family 17h/19h HD Audio Controller");
        mic.mic_port = Some("Internal Microphone".to_string());
        assert_eq!(short_source_name(&mic), "Mic");
    }

    #[test]
    fn channel_name_suffix_drops_the_generic_in_prefix_but_not_l_r_labels() {
        assert_eq!(channel_name_suffix("In 1+2"), "1+2");
        assert_eq!(channel_name_suffix("In 3"), "3");
        assert_eq!(channel_name_suffix("L"), "L");
        assert_eq!(channel_name_suffix("L+R"), "L+R");
    }
}

#[cfg(test)]
pub(crate) mod take_tests {
    use super::*;
    use crate::lock::LockIgnorePoison;
    use crate::take_writer::tests::{wait_for, ScriptedSink};
    use eframe::egui;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Mutex;

    /// A capture with a real take ring and nothing behind it: the test
    /// pushes what the input "hears".
    pub(crate) struct FakeCapture {
        pub(crate) take: rt_handoff::SpscRing,
        pub(crate) recording: AtomicBool,
        pub(crate) alive: AtomicBool,
        pub(crate) rate: u32,
    }
    impl FakeCapture {
        /// At 44.1 kHz, the rate an app without an audio engine opens
        /// inputs at, so it isn't reconnected.
        pub(crate) fn new() -> Arc<Self> {
            Self::with_rate(44_100)
        }
        pub(crate) fn with_rate(rate: u32) -> Arc<Self> {
            Arc::new(Self {
                take: rt_handoff::SpscRing::new(1 << 16),
                recording: AtomicBool::new(false),
                alive: AtomicBool::new(true),
                rate,
            })
        }
    }

    /// Opens a `FakeCapture` at whatever rate it's asked for, and
    /// remembers each rate.
    #[derive(Default)]
    pub(crate) struct FakeBackend {
        pub(crate) opened_at: Mutex<Vec<u32>>,
    }
    impl AudioInputBackend for FakeBackend {
        fn list_sources(&self) -> Vec<InputSource> {
            Vec::new()
        }
        fn open(
            &self,
            _pick: &InputPick,
            output_rate: u32,
        ) -> Result<Arc<dyn InputCapture>, String> {
            self.opened_at.lock_ignore_poison().push(output_rate);
            Ok(FakeCapture::with_rate(output_rate))
        }
    }
    impl InputCapture for FakeCapture {
        fn pop_monitor_stereo(&self, _out: &mut [f32]) -> usize {
            0
        }
        fn pop_take(&self, out: &mut [f32]) -> usize {
            self.take.pop(out)
        }
        fn clear_take(&self) {
            self.take.discard(self.take.queued());
        }
        fn set_recording(&self, recording: bool) {
            self.recording.store(recording, Ordering::Relaxed);
        }
        fn peak(&self) -> f32 {
            0.0
        }
        fn latency_frames(&self) -> u32 {
            0
        }
        fn sample_rate(&self) -> u32 {
            self.rate
        }
        fn discard_monitor(&self) {}
        fn losses(&self) -> crate::audio_input::InputLosses {
            Default::default()
        }
        fn is_alive(&self) -> bool {
            self.alive.load(Ordering::Relaxed)
        }
    }

    /// An app with one armed (Armed-for-play) mono Recording track named
    /// after `tag`, so parallel tests' take files never meet.
    pub(crate) fn app_with_armed_track(tag: &str) -> (SlimphonicApp, usize) {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let idx = app.add_track(crate::InstrumentKind::Recording);
        app.tracks[idx].name = format!("TakeTest {tag} {}", std::process::id());
        app.tracks[idx].audio_input = Some(AudioInputBinding {
            source_id: "fake".to_string(),
            source_channels: 1,
            channels: InputChannels::Mono(0),
            display_name: "Fake".to_string(),
            arm: ArmState::ArmedForPlay,
        });
        (app, idx)
    }

    /// Runs `update_recording` until no take is active (at most 5 s).
    pub(crate) fn update_until_no_take(app: &mut SlimphonicApp) {
        for _ in 0..2500 {
            app.update_recording();
            if app.active_takes.is_empty() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        panic!("the take never completed");
    }

    fn insert_take(
        app: &mut SlimphonicApp,
        idx: usize,
        capture: Arc<FakeCapture>,
        sink: ScriptedSink,
    ) {
        capture.set_recording(true);
        let writer = TakeWriter::start_with_sink(
            capture.clone(),
            std::env::temp_dir().join(format!("never-created-{}.wav", app.tracks[idx].id)),
            1,
            Box::new(sink),
        )
        .unwrap();
        app.active_takes.insert(
            app.tracks[idx].id,
            ActiveTake {
                writer,
                capture,
                start_beat: 4.0,
                trim_start_beats: 0.0,
                sample_rate: 48_000,
                stopping: false,
                lost_frames_at_start: 0,
                lost_frames_reported: 0,
            },
        );
    }

    fn pinned_length(instance: &SampleClipInstance) -> f32 {
        match instance.placement.length {
            crate::clip_placement::PlacementLength::Pinned(v) => v,
            crate::clip_placement::PlacementLength::FollowsClip => panic!("a take is pinned"),
        }
    }

    /// A full disk mid-take: the take stops at once while the transport
    /// keeps playing, what was written is placed, the status bar says
    /// why, and the track doesn't retry every frame.
    #[test]
    fn a_failed_write_stops_the_take_places_what_was_recorded_and_says_why() {
        let (mut app, idx) = app_with_armed_track("fail");
        app.playing = true;
        let capture = FakeCapture::new();
        capture.take.push(&[0.5; 6000]);
        let sink = ScriptedSink {
            written: Arc::new(Mutex::new(Vec::new())),
            capacity: 4096,
            sync_gate: None,
        };
        insert_take(&mut app, idx, capture.clone(), sink);
        update_until_no_take(&mut app);

        assert!(
            !capture.recording.load(Ordering::Relaxed),
            "the capture stopped feeding the take"
        );
        let message = app.status_message.clone().unwrap_or_default();
        assert!(
            message.contains("stopped") && message.contains("No space left"),
            "{message}"
        );
        let placed = &app.tracks[idx].sample_instances;
        assert_eq!(placed.len(), 1, "what was recorded is placed");
        assert_eq!(placed[0].placement.start_beat, 4.0);
        let expected = take_writer::frames_to_beats(4096, 48_000, app.tempo_bpm);
        assert!((pinned_length(&placed[0]) - expected).abs() < 1e-4);

        // Still playing and armed: no new take until the track stops
        // wanting one, so no stream of empty files and failures.
        app.update_recording();
        assert!(app.active_takes.is_empty());
        app.playing = false;
        app.update_recording();
        assert!(app.takes_held_off.is_empty());
    }

    /// Stopping places the take as soon as its data is written; a slow
    /// `fsync` runs on after that without holding the GUI.
    #[test]
    fn a_stopped_take_is_placed_while_its_fsync_still_runs() {
        let (mut app, idx) = app_with_armed_track("sync");
        app.playing = true;
        let capture = FakeCapture::new();
        capture.take.push(&[0.5; 1000]);
        let (release, gate) = std::sync::mpsc::channel();
        let sink = ScriptedSink {
            written: Arc::new(Mutex::new(Vec::new())),
            capacity: usize::MAX,
            sync_gate: Some(gate),
        };
        insert_take(&mut app, idx, capture, sink);
        let writer = app.active_takes.values().next().unwrap().writer.clone();
        assert!(wait_for(|| writer.frames_written() == 1000));
        app.playing = false;
        update_until_no_take(&mut app);
        assert_eq!(app.tracks[idx].sample_instances.len(), 1);
        assert_eq!(app.syncing_takes.len(), 1, "the fsync is still running");
        release.send(()).unwrap();
        assert!(wait_for(|| writer.is_finished()));
        app.update_recording();
        assert!(app.syncing_takes.is_empty());
    }

    /// Runs `update_recording` and `poll_pending_input_connects` until
    /// `done` holds (at most 5 s).
    fn update_until(app: &mut SlimphonicApp, done: impl Fn(&SlimphonicApp) -> bool) {
        for _ in 0..2500 {
            app.poll_pending_input_connects();
            app.update_recording();
            if done(app) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        panic!("never got there");
    }

    fn capture_rate(app: &SlimphonicApp, idx: usize) -> Option<u32> {
        app.tracks[idx]
            .track
            .input_capture()
            .map(|c| c.sample_rate())
    }

    /// After a sample-rate change, an input still capturing at the old
    /// rate is reconnected at the new one, once; a take running on it
    /// finishes first and is placed at the rate it was recorded at.
    #[test]
    fn an_input_at_another_rate_is_reconnected_at_the_engine_rate() {
        let (mut app, idx) = app_with_armed_track("rate");
        let backend = Arc::new(FakeBackend::default());
        app.input_backend = backend.clone();
        // Captured at 48 kHz; the engine (none here) runs at 44.1 kHz.
        let old = FakeCapture::with_rate(48_000);
        app.tracks[idx].track.set_input(Some(old.clone()));
        old.take.push(&[0.5; 4800]);
        let sink = ScriptedSink {
            written: Arc::new(Mutex::new(Vec::new())),
            capacity: usize::MAX,
            sync_gate: None,
        };
        insert_take(&mut app, idx, old.clone(), sink);
        let writer = app.active_takes.values().next().unwrap().writer.clone();
        assert!(wait_for(|| writer.frames_written() == 4800));
        app.playing = true;

        // Still playing and armed, so a fresh take may start on the new
        // capture once it lands; that's fine.
        update_until(&mut app, |app| {
            !app.tracks[idx].sample_instances.is_empty() && capture_rate(app, idx) == Some(44_100)
        });
        assert!(
            !old.recording.load(Ordering::Relaxed),
            "the old take stopped"
        );
        assert_eq!(*backend.opened_at.lock_ignore_poison(), vec![44_100]);
        let placed = &app.tracks[idx].sample_instances;
        assert_eq!(placed.len(), 1, "the take on the old capture is placed");
        // 4800 frames at the rate it was captured at: 0.1 s.
        let expected = take_writer::frames_to_beats(4800, 48_000, app.tempo_bpm);
        assert!((pinned_length(&placed[0]) - expected).abs() < 1e-4);

        // Settled: no reconnect loop.
        for _ in 0..5 {
            app.poll_pending_input_connects();
            app.update_recording();
        }
        assert_eq!(backend.opened_at.lock_ignore_poison().len(), 1);
        let fresh: Vec<_> = app
            .active_takes
            .values()
            .map(|t| t.writer.path().to_path_buf())
            .collect();
        app.finish_takes_for_exit();
        for path in fresh {
            let _ = std::fs::remove_file(path);
        }
        for instance in &app.tracks[idx].sample_instances {
            if let Some(clip) = app
                .sample_library
                .iter()
                .find(|c| c.id == instance.sample_id)
            {
                let _ = std::fs::remove_file(&clip.path);
            }
        }
    }

    /// A take's WAV header carries the rate its capture delivers.
    #[test]
    fn a_take_header_uses_the_capture_rate() {
        let (mut app, idx) = app_with_armed_track("header");
        let capture = FakeCapture::with_rate(96_000);
        app.tracks[idx].track.set_input(Some(capture.clone()));
        app.start_take(idx);
        let take = app.active_takes.values().next().expect("the take started");
        assert_eq!(take.sample_rate, 96_000);
        let path = take.writer.path().to_path_buf();
        app.finish_takes_for_exit();
        let bytes = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(
            u32::from_le_bytes(bytes[24..28].try_into().unwrap()),
            96_000
        );
    }

    /// A writer that falls behind until the take ring overflows: the
    /// status bar says how much was lost on which track while the take
    /// runs, the take keeps its full length with silence where the audio
    /// was lost, and the finish message repeats the loss.
    #[test]
    fn audio_lost_mid_take_is_reported_and_the_take_keeps_its_length() {
        use crate::audio_input::{CaptureCore, ProducerState};
        const BLOCK: usize = 480;
        let (mut app, idx) = app_with_armed_track("loss");
        app.playing = true;
        let pick = InputChannels::Mono(0);
        // Room for 4 blocks.
        let core = Arc::new(CaptureCore::with_ring_samples(
            pick,
            48_000,
            1 << 14,
            BLOCK * 4 + 1,
        ));
        let mut state = ProducerState::new(pick, BLOCK);
        core.set_recording(true);
        // 6 blocks before the writer drains anything: 2 don't fit.
        for _ in 0..6 {
            core.produce(&[0.5; BLOCK], 1, &mut state);
        }
        let written = Arc::new(Mutex::new(Vec::new()));
        let sink = ScriptedSink {
            written: written.clone(),
            capacity: usize::MAX,
            sync_gate: None,
        };
        let writer = TakeWriter::start_with_sink(
            core.clone(),
            std::env::temp_dir().join("never-created-loss.wav"),
            1,
            Box::new(sink),
        )
        .unwrap();
        app.active_takes.insert(
            app.tracks[idx].id,
            ActiveTake {
                writer: writer.clone(),
                capture: core.clone(),
                start_beat: 0.0,
                trim_start_beats: 0.0,
                sample_rate: 48_000,
                stopping: false,
                lost_frames_at_start: 0,
                lost_frames_reported: 0,
            },
        );
        app.update_recording();
        let message = app.status_message.clone().unwrap_or_default();
        let name = app.tracks[idx].name.clone();
        assert!(
            message.contains("20 ms of audio lost on") && message.contains(&name),
            "{message}"
        );

        // The writer catches up on the 4 blocks that fit; the next block
        // brings the owed silence along, then one more arrives normally.
        for (before, after) in [(4, 7), (7, 8)] {
            assert!(wait_for(
                || writer.frames_written() as usize == BLOCK * before
            ));
            core.produce(&[0.5; BLOCK], 1, &mut state);
            assert!(wait_for(
                || writer.frames_written() as usize == BLOCK * after
            ));
        }
        app.playing = false;
        update_until_no_take(&mut app);
        let message = app.status_message.clone().unwrap_or_default();
        assert!(
            message.contains("20 ms lost, filled with silence"),
            "{message}"
        );
        let expected = take_writer::frames_to_beats((BLOCK * 8) as u64, 48_000, app.tempo_bpm);
        assert!((pinned_length(&app.tracks[idx].sample_instances[0]) - expected).abs() < 1e-4);
        let written = written.lock().unwrap();
        assert!(written[..BLOCK * 4].iter().all(|&s| s == 0.5));
        assert!(written[BLOCK * 4..BLOCK * 6].iter().all(|&s| s == 0.0));
        assert!(written[BLOCK * 6..].iter().all(|&s| s == 0.5));
    }

    /// The dropout counters get each capture's growth once; a replaced
    /// capture counts from zero.
    #[test]
    fn input_loss_delta_counts_growth_and_restarts_for_a_new_capture() {
        let reading = |starved| InputLosses {
            monitor_starved: starved,
            ..Default::default()
        };
        assert_eq!(input_loss_delta(None, 1, reading(3)), reading(3));
        assert_eq!(
            input_loss_delta(Some((1, reading(3))), 1, reading(5)),
            reading(2)
        );
        assert_eq!(
            input_loss_delta(Some((1, reading(3))), 2, reading(1)),
            reading(1)
        );
    }

    /// Audio left in the take ring from before (a block in flight when
    /// the last take stopped) never lands at the front of the next take.
    #[test]
    fn a_new_take_starts_without_leftover_audio() {
        let (mut app, idx) = app_with_armed_track("leftover");
        let capture = FakeCapture::new();
        app.tracks[idx].track.set_input(Some(capture.clone()));
        capture.take.push(&[9.0; 480]);
        app.playing = true;
        app.update_recording();
        assert_eq!(app.active_takes.len(), 1, "the take started");
        assert!(capture.recording.load(Ordering::Relaxed));
        capture.take.push(&[0.5; 960]);
        let writer = app.active_takes.values().next().unwrap().writer.clone();
        assert!(wait_for(|| writer.frames_written() == 960));
        app.playing = false;
        update_until_no_take(&mut app);
        app.finish_takes_for_exit();

        let path = writer.path().to_path_buf();
        let bytes = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        let samples: Vec<f32> = bytes[wav_writer::WAV_HEADER_LEN as usize..]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b))
            .collect();
        assert_eq!(samples.len(), 960);
        assert!(
            samples.iter().all(|&s| s == 0.5),
            "no leftover audio in the take"
        );
    }
}
