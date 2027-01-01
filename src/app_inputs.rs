//! Model glue for a Recording track's external input: connect/disconnect,
//! the auto-rename/color on connect, the async plumbing that keeps
//! `AudioInputBackend::open`/`list_sources` off the GUI thread (`plans/
//! 20260919.AudioInput.md`), and each take's life: armed, its start and
//! stop resolved to exact device frames (`take_timing`), written, placed. The UI dialog (`ui/tracks.rs`) only ever
//! calls into this file; it never touches a concrete input backend
//! (`audio_backend::pulse_input::PulseInputBackend` today), so a backend
//! swap doesn't touch the UI.

use crate::app_state::new_id;
use crate::one_shot::{JobPoll, OneShot};
use std::sync::Arc;

use crate::app_bus_hardware::PORT_LIST_LIFETIME;
use crate::audio_input::track_feed::TrackFeed;
#[cfg(test)]
use crate::audio_input::InputSourceKind;
use crate::audio_input::{
    self, lost_ms, AudioInputBackend, InputCapture, InputChannels, InputLosses, InputNotice,
    InputPick, InputSource, SourceGain,
};
use crate::clock_drift::{relative_drift, DriftFit, RelativeDrift};
use crate::names::make_unique_name;
use crate::take_drift::{self, DeviceTakeMap, DriftCorrection, TakeStopFrame};
use crate::take_timing::{
    self, PassStamp, PassStamps, StartAnchor, StopAnchor, TransportStamps, MAX_PASS_STAMPS,
};
use crate::take_writer::{self, TakePart, TakeWriter};
use crate::{
    ArmState, AudioInputBinding, InputOrigin, RouteTarget, SampleClipInstance, SlimphonicApp,
    Track, TrackKind,
};

/// What the input dialog offers a Recording track as inputs from other tracks.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct TrackInputOffers {
    /// Tracks with a rope into it: `(id, name)`.
    pub(crate) roped: Vec<(u64, String)>,
    /// Why the track's stored input from another track is not in effect, when it is not.
    pub(crate) unresolved: Option<String>,
}

/// How long a take's stop waits for the transport stop to show in the
/// audio callback's stamps before it stops where the input is (a callback
/// that stopped running).
const STOP_ANCHOR_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(1);
/// The furthest a stop frame may lie ahead of what its device captured:
/// far beyond any real output plus input latency.
const MAX_STOP_AHEAD_SECONDS: u64 = 5;

/// Where a take starts on its capture device's clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TakeStart {
    /// Waiting for its anchor to show in the transport stamps, or for
    /// its device's first block.
    Pending(StartAnchor),
    /// Cut from device frame `frame` on, heard at output frame
    /// `out_frame`. `delta` maps output frames onto the device's
    /// (`take_timing::device_delta`); `None` without an audio engine (no
    /// output clock to map from, and `out_frame` means nothing).
    Begun {
        frame: u64,
        delta: Option<i64>,
        out_frame: u64,
    },
}

/// How far a take's stop has got.
#[derive(Clone, Copy, Debug)]
pub(crate) enum TakeStop {
    /// Asked for, waiting for its anchor (`STOP_ANCHOR_TIMEOUT` at most).
    Pending {
        anchor: StopAnchor,
        since: std::time::Instant,
    },
    /// The capture knows the stop frame; waiting until it has put every
    /// frame of the window into the take ring.
    Sent,
    /// The writer is draining the rest of the ring and finishing.
    Draining,
}

/// One track's in-progress take: the writer thread draining `capture`'s
/// take ring into a file, the take's window on the capture's device
/// clock, and where the clip goes.
pub(crate) struct ActiveTake {
    pub(crate) writer: Arc<TakeWriter>,
    pub(crate) capture: Arc<dyn InputCapture>,
    /// Where the clip starts: the song position its first frame was heard
    /// at, once `start` is `Begun`; the playhead until then.
    pub(crate) start_beat: f32,
    pub(crate) sample_rate: u32,
    /// The binding's source id, for its record offset.
    pub(crate) source_id: String,
    pub(crate) start: TakeStart,
    /// The transport stamps' stop count when the take was armed, so its
    /// stop anchor waits for a stop after it.
    pub(crate) play_stops_at_start: u64,
    /// `Some` once a stop was requested. The take is placed once the
    /// writer is ready (`complete_ready_takes`); a new take on this track
    /// waits until then, so two writers never drain one ring.
    pub(crate) stop: Option<TakeStop>,
    /// The capture's `InputLosses::take_lost_frames` when the take
    /// started, so only this take's losses are reported.
    pub(crate) lost_frames_at_start: u64,
    /// This take's lost frames as last shown in the status bar.
    pub(crate) lost_frames_reported: u64,
    /// The clock drift its writer corrects once stopped, in ppm
    /// (`take_drift`); `None` when there is none to correct.
    pub(crate) drift_ppm: Option<f64>,
    /// The phase lock's trim over the take (`take_drift::TrimTrack`), for the project-time
    /// correction at Stop.
    pub(crate) trim: take_drift::TrimTrack,
    /// Frames at the head of a take from a track's rope that belong before the take's start:
    /// the routed audio arrives that late against the song, so the clip skips them.
    pub(crate) trim_frames: u64,
    /// Whether the status bar already said the routing changed during this take.
    pub(crate) latency_noted: bool,
    /// The tempo the session (a Link peer or a followed MIDI clock) set when the take started;
    /// `None` when no sync owned the tempo.
    pub(crate) session_bpm_at_start: Option<f32>,
    /// While the transport loops over a range: the song beat the latest pass began at and its
    /// first frame in the file, for the growing take box.
    pub(crate) pass: Option<(f64, u64)>,
    /// Once the stop asked the writer to split the file at its passes: the song beat each part
    /// starts at (the first is `start_beat`), and whether the take ended where a pass ended
    /// (the 13th) rather than by hand in the middle of one.
    pub(crate) parts: Option<(Vec<f32>, bool)>,
}

impl ActiveTake {
    /// The take box's start beat, the file frame it starts at and its length in frames, with
    /// `frames_written` in the file so far: the pass being recorded when the take loops.
    pub(crate) fn box_span(&self, frames_written: u64) -> (f32, u64, u64) {
        match self.pass {
            Some((beat, frame)) => (beat as f32, frame, frames_written.saturating_sub(frame)),
            None => (self.start_beat, 0, frames_written),
        }
    }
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
    pub(crate) writer: Arc<TakeWriter>,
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
    /// What was asked for: a landing the binding no longer names is dropped.
    pick: InputPick,
    /// The capture, and a note for the status bar when the source was found by name.
    job: OneShot<ConnectResult>,
}

/// An open's outcome, with the status line to show when the source was found by name and the
/// id of the source the backend opened (the saved one, or the one found by name).
type ConnectResult = (
    Result<Arc<dyn InputCapture>, String>,
    Option<String>,
    String,
);

/// What a gain worker did to a source's system input volume, landing in `poll_pending_input_connects`.
pub(crate) struct GainOutcome {
    source_id: String,
    /// The Status line to show, when the worker changed the volume.
    status: Option<String>,
    /// The gain as the system holds it after the worker's work.
    gain: Result<SourceGain, String>,
}

/// A gain worker's job: the first part of a connect, or a change from the dialog's knob.
enum GainJob {
    /// Set a new source to 0 dB, or a known one back to what the user chose.
    OnConnect,
    Set(f32),
}

/// A gain this close to another is the same volume (the system rounds to its own steps).
const GAIN_TOLERANCE_DB: f32 = 0.5;

/// The worker's body: applies `job` through `backend` for the source described as
/// `description`, and reads the gain back.
fn run_gain_job(
    backend: &dyn AudioInputBackend,
    source_id: &str,
    description: &str,
    name: &str,
    job: GainJob,
) -> GainOutcome {
    let mut status = None;
    let outcome = |status, gain| GainOutcome {
        source_id: source_id.to_string(),
        status,
        gain,
    };
    let current = match backend.gain(source_id) {
        Ok(gain) => gain,
        // No gain on this source (a backend without one): nothing to say.
        Err(e) => return outcome(None, Err(e)),
    };
    match job {
        GainJob::OnConnect => match crate::settings::load_input_gain(description) {
            None => {
                if backend.set_gain(source_id, 0.0).is_ok() {
                    let _ = crate::settings::save_input_gain(description, 0.0);
                    if current.db.abs() >= GAIN_TOLERANCE_DB {
                        status = Some(format!(
                            "Input gain of {name} set to 0 dB (was {:+.0} dB, the system setting)",
                            current.db
                        ));
                    }
                }
            }
            Some(saved) if (saved - current.db).abs() >= GAIN_TOLERANCE_DB => {
                if backend.set_gain(source_id, saved).is_ok() {
                    status = Some(format!("Input gain of {name}: {saved:+.0} dB (remembered)"));
                }
            }
            Some(_) => {}
        },
        GainJob::Set(db) => {
            if backend.set_gain(source_id, db).is_ok() {
                let _ = crate::settings::save_input_gain(description, db);
            }
        }
    }
    outcome(status, backend.gain(source_id))
}

/// The source of `sources` that a binding saved as `saved_id` (and `saved_name`, the source's
/// own name when it was bound) means on another audio backend. A JACK id is
/// `<client>:<port>` and the client part is the description PulseAudio gives as a source's
/// display name; a Pulse id is a node name that says nothing of the description, so the
/// saved name stands for it. `None`: nothing matches, and the usual missing-input path runs.
pub(crate) fn match_source_across_backends<'a>(
    saved_id: &str,
    saved_name: Option<&str>,
    sources: &'a [InputSource],
) -> Option<&'a InputSource> {
    let by_client = saved_id
        .split_once(':')
        .and_then(|(client, _)| sources.iter().find(|s| s.display_name == client));
    by_client.or_else(|| {
        let name = saved_name?;
        sources.iter().find(|s| s.display_name == name)
    })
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

/// Whether a track armed `arm` records while the transport is `playing`
/// with the Record button `recording_button`.
fn wants_take(arm: ArmState, playing: bool, recording_button: bool) -> bool {
    match arm {
        ArmState::Off => false,
        ArmState::WithDaw => playing && recording_button,
        ArmState::ArmedForPlay | ArmState::RecordNow => playing,
    }
}

/// Where a "Record now" arm goes once a frame's recording work is done:
/// back to `Off` once the transport is stopped (no count-in either) and
/// no take is running any more, so it records the take it asked for and
/// no other. Every other arm state stays as the user set it.
fn settle_record_now(arm: ArmState, transport_running: bool, take_running: bool) -> ArmState {
    match arm {
        ArmState::RecordNow if record_now_settles(transport_running, take_running) => ArmState::Off,
        other => other,
    }
}

/// Whether a "Record now" request is spent: the transport is stopped (no
/// count-in either) and no take runs any more.
fn record_now_settles(transport_running: bool, take_running: bool) -> bool {
    !transport_running && !take_running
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

/// Why an input that was open, or opening, gives nothing any more.
pub(crate) const CONNECTION_LOST: &str = "the connection stopped unexpectedly";

pub(crate) fn connect_error(name: &str, why: &str) -> String {
    format!("Couldn't connect {name}: {why}")
}

/// `device` gave exact zeros, which is also what Windows' privacy switch gives.
pub(crate) fn silence_text(device: &str) -> String {
    let check = if cfg!(windows) {
        " If it is not muted, check Settings > Privacy & security > Microphone in Windows."
    } else {
        ""
    };
    format!("{device} gives only silence.{check}")
}

impl SlimphonicApp {
    /// Where inputs are listed and opened: the engine's current backend (it
    /// changes on a fallback), else the platform default.
    pub(crate) fn input_backend(&self) -> Arc<dyn crate::audio_input::AudioInputBackend> {
        #[cfg(test)]
        if let Some(backend) = &self.input_state.backend_override {
            return backend.clone();
        }
        self.audio
            .as_ref()
            .and_then(|a| a.input_backend())
            .unwrap_or_else(crate::audio_backend::default_input_backend)
    }

    /// Kicks a background source listing for the input dialog; `poll_
    /// input_sources` picks up the result on a later frame. Safe to call
    /// on every dialog open -- a listing already in flight is left
    /// alone rather than doubled up.
    pub(crate) fn refresh_input_sources(&mut self) {
        if self.input_sources_rx.is_some() {
            return;
        }
        let backend = self.input_backend();
        self.input_sources_rx =
            OneShot::spawn("audio-input-list", move || backend.list_sources()).ok();
    }

    /// Drains a finished listing into `input_sources`; called once per
    /// frame from `update()`.
    pub(crate) fn poll_input_sources(&mut self) {
        let Some(job) = &self.input_sources_rx else {
            return;
        };
        // A lost listing keeps the old list and frees the slot for the next one.
        match job.poll() {
            JobPoll::Pending => {}
            JobPoll::Done(sources) => {
                self.input_sources = sources;
                self.input_sources_rx = None;
            }
            JobPoll::Lost => self.input_sources_rx = None,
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
        if !track.accepts_audio_input()
            || self.refuse_if_frozen(track_idx)
            || self.refuse_if_rope_input_held(track_idx)
        {
            return;
        }
        let track = &self.tracks[track_idx];
        match audio_input::feedback_risk_message(source) {
            Some(message) => {
                self.dialogs.pending_feedback_confirm = Some(PendingFeedbackConfirm {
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
        let Some(pending) = &self.dialogs.pending_feedback_confirm else {
            return;
        };
        let Some(confirmed) =
            crate::ui::audio_input_ui::draw_feedback_confirm(ctx, &pending.message)
        else {
            return;
        };
        let Some(pending) = self.dialogs.pending_feedback_confirm.take() else {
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
        if !self
            .tracks
            .get(track_idx)
            .is_some_and(crate::Track::accepts_audio_input)
        {
            return;
        }
        self.push_app_undo();
        self.bind_track_device(track_idx, source, channel_label, channels);
    }

    /// `connect_track_input_now` without the undo step, for a caller that took its own. A
    /// Recording track takes the input's name and arms with the DAW; an Input Bus keeps its
    /// name and stays disarmed (its takes belong to the take tracks it feeds).
    pub(crate) fn bind_track_device(
        &mut self,
        track_idx: usize,
        source: &InputSource,
        channel_label: &str,
        channels: InputChannels,
    ) {
        let Some(track) = self.tracks.get(track_idx) else {
            return;
        };
        let (track_id, recording) = (track.id, track.kind == TrackKind::Recording);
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

        // A pick by hand is answered, refused before or not.
        self.input_state.refused.remove(&track_id);
        let pick = InputPick {
            source_id: source.id.clone(),
            source_channels: source.channels,
            channels,
        };
        let output_rate = self.input_rate();
        self.status
            .info(format!("Connecting to {}…", source.display_name));

        if let Some(track) = self.tracks.get_mut(track_idx) {
            if recording {
                track.name = unique;
            }
            track.audio_input = Some(AudioInputBinding {
                origin: InputOrigin::Device {
                    source_id: source.id.clone(),
                    source_channels: source.channels,
                    source_name: Some(source.display_name.clone()),
                },
                channels,
                display_name: format!("{} ({channel_label})", source.display_name),
                // "Arm with DAW" by default, not Disarmed: connecting an
                // input is the one moment a user is actively setting a
                // Recording track up, so it should already be ready to
                // record alongside the DAW's own Record button rather
                // than silently doing nothing until a second, separate
                // arm step.
                arm: if recording {
                    ArmState::WithDaw
                } else {
                    ArmState::Off
                },
            });
        }
        self.spawn_connect(
            track_id,
            pick,
            output_rate,
            Some(source.display_name.clone()),
        );
    }

    /// The tracks a Recording track `track_idx` can take its input from: the ones with a rope
    /// into it. A new one comes from drawing a rope in the Mixer (`adopt_new_rope_as_input`).
    pub(crate) fn track_input_offers(&self, track_idx: usize) -> TrackInputOffers {
        let Some(this) = self.tracks.get(track_idx) else {
            return TrackInputOffers::default();
        };
        let roped = self
            .tracks
            .iter()
            .filter(|t| t.id != this.id && t.kind != TrackKind::Automation)
            // A source the track already records stays listed.
            .filter(|t| {
                t.carries_audio_for_routing()
                    || this
                        .audio_input
                        .as_ref()
                        .and_then(AudioInputBinding::source_track_id)
                        == Some(t.id)
            })
            .filter(|t| self.routes_between(t.id, RouteTarget::Track(this.id)))
            .map(|t| (t.id, t.name.clone()))
            .collect();
        let unresolved = (self
            .routing_view()
            .unresolved_for(RouteTarget::Track(this.id)))
        .find(|(u, _)| u.what == crate::collab::resolve::Reference::RecordingInput)
        .map(|(_, why)| why);
        TrackInputOffers { roped, unresolved }
    }

    /// A rope just drawn into a Recording track that has no input yet becomes its input (Stereo):
    /// the user plainly wants to record that track (Bram, 2026-11-05). Silent, and part of the
    /// rope's own undo step; a frozen track or one with an input is left alone.
    pub(crate) fn adopt_new_rope_as_input(&mut self, source_id: u64, target: RouteTarget) {
        if let Some(track_idx) = self.adopting_track(target) {
            self.bind_track_source(track_idx, source_id, InputChannels::Stereo(0, 1));
        }
    }

    /// The index of the Recording track a new rope into `target` would become the input of.
    pub(crate) fn adopting_track(&self, target: RouteTarget) -> Option<usize> {
        let RouteTarget::Track(to) = target else {
            return None;
        };
        let track_idx = self.tracks.iter().position(|t| t.id == to)?;
        let track = &self.tracks[track_idx];
        let takes = track.accepts_audio_input()
            && track.kind == TrackKind::Recording
            && track.audio_input.is_none()
            && !track.is_frozen();
        takes.then_some(track_idx)
    }

    /// The rope is the route: a Recording track's input from another track is connected while
    /// that track routes into it, and let go (a take in progress finished) while it does not
    /// (the rope erased, the track deleted). The pick stays stored and connects again by itself
    /// when the rope or the track is back (`RoutingView` says why it is not in effect). Once a
    /// frame, before the takes are served.
    pub(crate) fn sync_track_inputs(&mut self) {
        for idx in 0..self.tracks.len() {
            let track = &self.tracks[idx];
            let Some(source) =
                (track.audio_input.as_ref()).and_then(AudioInputBinding::source_track_id)
            else {
                continue;
            };
            let in_effect = self.routes_between(source, RouteTarget::Track(track.id));
            let connected = track.track.input_capture().is_some();
            if in_effect && !connected {
                self.reconnect_track_input(idx);
            } else if !in_effect && connected {
                // Releasing makes `connected` false, so the line comes once, at the transition.
                let name = track.name.clone();
                self.release_track_input(track.id);
                self.status
                    .warn(format!("{name}: input released, its rope is gone"));
            }
        }
    }

    /// The sound-card source `track` records from: its own pick, or its parent Input Bus's
    /// (the registry shares the device with this tap). `None` for a rope or an unbound track.
    fn bound_device(&self, track: &Track) -> Option<(String, u8, Option<String>)> {
        let pick = |origin: &InputOrigin| match origin {
            InputOrigin::Device {
                source_id,
                source_channels,
                source_name,
            } => Some((source_id.clone(), *source_channels, source_name.clone())),
            _ => None,
        };
        let origin = &track.audio_input.as_ref()?.origin;
        match origin {
            InputOrigin::Parent => {
                let bus = self.tracks.iter().find(|t| Some(t.id) == track.linked_to)?;
                pick(&bus.audio_input.as_ref()?.origin)
            }
            origin => pick(origin),
        }
    }

    /// Re-opens an already-known binding (project load, undo/redo): the
    /// name/color/binding are already in place, only the live capture is
    /// missing. A device that has vanished since leaves the binding unconnected with a
    /// status message; `revive_dead_inputs` opens it again once it is listed.
    pub(crate) fn reconnect_track_input(&mut self, track_idx: usize) {
        let Some(track) = self.tracks.get(track_idx) else {
            return;
        };
        let Some(binding) = track.audio_input.clone() else {
            return;
        };
        let track_id = track.id;
        if let InputOrigin::Track { source_track_id } = binding.origin {
            // Nothing to open: the feed is the engine's own, made at once. A source that does
            // not route here has no feed (`sync_track_inputs` connects it when it does).
            if !self.routes_between(source_track_id, RouteTarget::Track(track_id)) {
                return;
            }
            let feed = TrackFeed::new(source_track_id, binding.channels, self.input_rate());
            track.track.set_input(Some(Arc::new(feed)));
            return;
        }
        // A Bus without a port leaves the take track unconnected.
        let Some((source_id, source_channels, source_name)) = self.bound_device(track) else {
            return;
        };
        let pick = InputPick {
            source_id,
            source_channels,
            channels: binding.channels,
        };
        let output_rate = self.input_rate();
        self.spawn_connect(track_id, pick, output_rate, source_name);
    }

    /// Binds Recording track `track_idx` to the rope from `source_track_id` into it (the
    /// caller made sure it exists), recording it as `channels`. One undo step; the audio
    /// thread's feed is made at once.
    pub(crate) fn connect_track_source(
        &mut self,
        track_idx: usize,
        source_track_id: u64,
        channels: InputChannels,
    ) {
        let Some(track) = self.tracks.get(track_idx) else {
            return;
        };
        if track.kind != TrackKind::Recording || track.is_take_track() {
            return;
        }
        let id = track.id;
        if self.refuse_if_held(crate::project::pieces::PieceName::Sound(id)) {
            return;
        }
        self.push_app_undo();
        self.bind_track_source(track_idx, source_track_id, channels);
    }

    /// `connect_track_source` without the undo step, for a caller that took its own snapshot.
    pub(crate) fn bind_track_source(
        &mut self,
        track_idx: usize,
        source_track_id: u64,
        channels: InputChannels,
    ) {
        let source_name = self.track_name_of(source_track_id);
        let label = match channels {
            InputChannels::Mono(_) => "Mono",
            InputChannels::Stereo(..) => "Stereo",
        };
        let Some(track_id) = self.tracks.get(track_idx).map(|t| t.id) else {
            return;
        };
        self.release_track_input(track_id);
        self.tracks[track_idx].audio_input = Some(AudioInputBinding {
            origin: InputOrigin::Track { source_track_id },
            channels,
            display_name: format!("{source_name} ({label})"),
            arm: ArmState::WithDaw,
        });
        self.reconnect_track_input(track_idx);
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
        self.reconnect_inputs(&stale);
        self.status.info(format!(
            "Reconnecting {} input(s) at {rate} Hz…",
            stale.len()
        ));
    }

    /// Every couple of seconds: a bound input without a live capture (a replugged USB mic, a
    /// restarted JACK or Pulse server, a device absent when the song opened) asks for a fresh listing, and is reconnected once that
    /// listing names its source again. Called once per frame from `update_recording`.
    fn revive_dead_inputs(&mut self) {
        // Without an engine there is nothing to open an input for.
        if self.audio.is_none() {
            return;
        }
        if self.input_state.revive_listing {
            if self.input_sources_rx.is_some() {
                return;
            }
            self.input_state.revive_listing = false;
            let back: Vec<usize> = self
                .dead_input_tracks()
                .into_iter()
                .filter(|(_, source)| self.input_sources.iter().any(|s| s.id == *source))
                .map(|(idx, _)| idx)
                .collect();
            let news = back
                .iter()
                .filter(|&&idx| !self.input_state.refused.contains(&self.tracks[idx].id))
                .count();
            self.reconnect_inputs(&back);
            if news > 0 {
                self.status
                    .info(format!("{news} input(s) back: reconnecting…"));
            }
            return;
        }
        if self.ui_time - self.input_state.revive_checked_at < PORT_LIST_LIFETIME {
            return;
        }
        self.input_state.revive_checked_at = self.ui_time;
        if !self.dead_input_tracks().is_empty() {
            self.refresh_input_sources();
            self.input_state.revive_listing = self.input_sources_rx.is_some();
        }
    }

    /// The bound tracks with no live capture and no connect in flight,
    /// with the source each records from.
    fn dead_input_tracks(&self) -> Vec<(usize, String)> {
        self.tracks
            .iter()
            .enumerate()
            .filter(|(_, t)| {
                !t.track.input_capture().is_some_and(|c| c.is_alive())
                    && !self
                        .pending_input_connects
                        .iter()
                        .any(|p| p.track_id == t.id)
            })
            .filter_map(|(idx, t)| Some((idx, self.bound_device(t)?.0)))
            .collect()
    }

    /// Ends the takes on the tracks at `indices`, drops their captures and
    /// opens each input again on the current backend and rate.
    fn reconnect_inputs(&mut self, indices: &[usize]) {
        for &idx in indices {
            let track_id = self.tracks[idx].id;
            self.release_track_input(track_id);
            self.reconnect_track_input(idx);
        }
    }

    /// When the engine's backend is another one than the inputs were last
    /// connected on (a fallback, a retry): ends the running takes, lists the
    /// new backend's sources and reconnects every bound track on it. Called
    /// once per frame from `update_recording`.
    fn reconcile_input_backend(&mut self) {
        let Some(name) = self.audio.as_ref().map(|a| a.backend_name()) else {
            return;
        };
        let earlier_note = self.takes.stopped_note.take();
        if name == self.input_state.last_backend {
            // A device came or went (JACK ports): list again, once the last listing is in.
            if self.input_sources_rx.is_none() && self.input_backend().sources_changed() {
                self.refresh_input_sources();
            }
            return;
        }
        self.input_state.last_backend = name.clone();
        // The watchdog may have ended the takes in an earlier frame.
        let recording_note = self
            .finish_all_takes("the audio backend changed")
            .or(earlier_note);
        // A listing still in flight asked the old backend.
        self.input_sources_rx = None;
        self.refresh_input_sources();
        let bound: Vec<usize> = (0..self.tracks.len())
            .filter(|&i| self.tracks[i].audio_input.is_some())
            .collect();
        self.reconnect_inputs(&bound);
        let reconnecting = format!(
            "Audio backend is now {name}: reconnecting {} input(s)…",
            bound.len()
        );
        match recording_note {
            Some(note) => self.status.warn(format!("{note} {reconnecting}")),
            None => self.status.info(reconnecting),
        }
    }

    /// Opens `pick` on a worker. A source the backend does not list (a project saved on the
    /// other audio backend) is looked for by name on this one (`match_source_across_backends`);
    /// the binding keeps its saved id. An earlier connect still in flight for the track is
    /// let go, so only the latest can land.
    fn spawn_connect(
        &mut self,
        track_id: u64,
        pick: InputPick,
        output_rate: u32,
        source_name: Option<String>,
    ) {
        let backend = self.input_backend();
        let backend_name = self.audio.as_ref().map(|a| a.backend_name());
        self.pending_input_connects
            .retain(|p| p.track_id != track_id);
        let asked = pick.clone();
        let spawned = OneShot::spawn("audio-input-connect", move || {
            let mut result = backend.open(&pick, output_rate);
            let mut note = None;
            let mut opened_id = pick.source_id.clone();
            if result.is_err() {
                let sources = backend.list_sources();
                if !sources.iter().any(|s| s.id == pick.source_id) {
                    if let Some(found) = match_source_across_backends(
                        &pick.source_id,
                        source_name.as_deref(),
                        &sources,
                    ) {
                        let matched = InputPick {
                            source_id: found.id.clone(),
                            source_channels: found.channels,
                            channels: pick.channels,
                        };
                        result = backend.open(&matched, output_rate);
                        opened_id = matched.source_id.clone();
                        note = Some(match backend_name {
                            Some(backend) => {
                                format!("Input {} found on {backend}", found.display_name)
                            }
                            None => format!("Input {} found", found.display_name),
                        });
                    }
                }
            }
            (result, note, opened_id)
        });
        match spawned {
            Ok(job) => self.pending_input_connects.push(PendingInputConnect {
                track_id,
                pick: asked,
                job,
            }),
            Err(_) => self.status.error("Failed to start the input connection."),
        }
    }

    /// Drains any finished connect attempts (success or failure) into
    /// `TrackHandle::input`; called once per frame from `update()`.
    pub(crate) fn poll_pending_input_connects(&mut self) {
        self.poll_gain_work();
        if self.pending_input_connects.is_empty() {
            return;
        }
        let mut landed = Vec::new();
        let mut gain_jobs = Vec::new();
        for (i, pending) in self.pending_input_connects.iter().enumerate() {
            let (result, note, opened_id) = match pending.job.poll() {
                JobPoll::Pending => continue,
                JobPoll::Done(landing) => landing,
                // A connect that died answers like a connect error.
                JobPoll::Lost => (Err(CONNECTION_LOST.to_string()), None, String::new()),
            };
            landed.push(i);
            // Overtaken by another pick, a disconnect or an undo: nobody wants it any more.
            let wanted = self.tracks.iter().any(|t| {
                t.id == pending.track_id
                    && t.audio_input
                        .as_ref()
                        .is_some_and(|b| b.channels == pending.pick.channels)
                    && self
                        .bound_device(t)
                        .is_some_and(|(source, ..)| source == pending.pick.source_id)
            });
            let track = self
                .tracks
                .iter_mut()
                .find(|t| wanted && t.id == pending.track_id);
            match (track, result) {
                (Some(track), Ok(capture)) => {
                    track.track.set_input(Some(capture));
                    self.input_state.refused.remove(&track.id);
                    self.status
                        .info(note.unwrap_or_else(|| format!("{} connected", track.name)));
                    if let Some(InputOrigin::Device { source_name, .. }) =
                        track.audio_input.as_ref().map(|b| &b.origin)
                    {
                        let description = source_name.clone().unwrap_or(opened_id.clone());
                        gain_jobs.push((opened_id, description));
                    }
                }
                (Some(track), Err(e)) => {
                    // Said once: the retries of a device that keeps refusing are silent.
                    if self.input_state.refused.insert(track.id) {
                        self.status.error(connect_error(&track.name, &e));
                    }
                }
                (None, _) => {}
            }
        }
        for i in landed.into_iter().rev() {
            self.pending_input_connects.remove(i);
        }
        for (source_id, description) in gain_jobs {
            self.spawn_gain_work(source_id, description, GainJob::OnConnect);
        }
    }

    /// Runs `job` on a worker (the system round trip blocks); `poll_gain_work` lands it.
    fn spawn_gain_work(&mut self, source_id: String, description: String, job: GainJob) {
        let backend = self.input_backend();
        let name = description.clone();
        let spawned = OneShot::spawn("audio-input-gain", move || {
            run_gain_job(&*backend, &source_id, &description, &name, job)
        });
        if let Ok(work) = spawned {
            self.input_state.gain_work.push(work);
        }
    }

    /// Takes the finished gain workers' results: the dialog's value and the Status line.
    fn poll_gain_work(&mut self) {
        let mut landed = Vec::new();
        self.input_state.gain_work.retain(|work| match work.poll() {
            JobPoll::Pending => true,
            JobPoll::Done(outcome) => {
                landed.push(outcome);
                false
            }
            JobPoll::Lost => false,
        });
        for outcome in landed {
            if let Some(status) = outcome.status {
                self.status.info(status);
            }
            self.input_state
                .gains
                .insert(outcome.source_id, outcome.gain);
        }
    }

    /// The dialog's knob moved: `db` over the neutral point for the source of track `track_idx`.
    pub(crate) fn set_input_gain(&mut self, track_idx: usize, db: f32) {
        let Some(InputOrigin::Device {
            source_id,
            source_name,
            ..
        }) = self
            .tracks
            .get(track_idx)
            .and_then(|t| t.audio_input.as_ref())
            .map(|b| b.origin.clone())
        else {
            return;
        };
        let description = source_name.unwrap_or_else(|| source_id.clone());
        // The knob shows the new value while the worker runs.
        if let Some(Ok(gain)) = self.input_state.gains.get_mut(&source_id) {
            gain.db = db;
        }
        self.spawn_gain_work(source_id, description, GainJob::Set(db));
    }

    /// Whether track `track_idx` has a rope input (part of its Sound) that another installation
    /// holds; a bound hardware input is per machine and never refused.
    fn refuse_if_rope_input_held(&mut self, track_idx: usize) -> bool {
        let track = &self.tracks[track_idx];
        let rope = (track.audio_input.as_ref()).and_then(AudioInputBinding::source_track_id);
        let id = track.id;
        rope.is_some() && self.refuse_if_held(crate::project::pieces::PieceName::Sound(id))
    }

    /// Disconnects `track_idx`'s input: clears both the model binding and
    /// the live capture. The track's name/color stand as they are -- a
    /// later rename by the user, or a later reconnect, both start from
    /// whatever the name already is.
    pub(crate) fn disconnect_track_input(&mut self, track_idx: usize) {
        let Some(track) = self.tracks.get(track_idx) else {
            return;
        };
        if track.audio_input.is_none() || track.is_take_track() {
            return;
        }
        let track_id = track.id;
        if self.refuse_if_rope_input_held(track_idx) {
            return;
        }
        // A take in progress is finished (and its audio kept) rather
        // than silently dropped out from under the user.
        self.push_app_undo();
        self.release_track_input(track_id);
        if let Some(track) = self.tracks.get_mut(track_idx) {
            track.audio_input = None;
        }
    }

    /// Sets `track_idx`'s arm mode (from the name pill's right-click
    /// menu). Not undo-able: arm state is transient, never persisted.
    pub(crate) fn set_track_arm(&mut self, track_idx: usize, arm: ArmState) {
        if arm != ArmState::Off && (self.refuse_lane_edit(track_idx) || self.refuse_if_read_only())
        {
            return;
        }
        if let Some(binding) = self
            .tracks
            .get_mut(track_idx)
            .and_then(|t| t.audio_input.as_mut())
        {
            binding.arm = arm;
        }
        // An Input Bus never records: arming it arms its take track, made on the first arm.
        let bus = self
            .tracks
            .get(track_idx)
            .filter(|t| t.kind == TrackKind::Bus && t.audio_input.is_some())
            .map(|t| t.id);
        if let Some(bus_id) = bus {
            let take = if arm == ArmState::Off {
                self.take_track_idx(bus_id)
            } else {
                self.ensure_child_track(bus_id);
                self.take_track_idx(bus_id)
            };
            if let Some(binding) = take.and_then(|t| self.tracks[t].audio_input.as_mut()) {
                binding.arm = arm;
            }
        }
        // Armed while playing: a punch-in.
        if self.playing {
            self.raise_recording_if_takes_start(true);
        }
    }

    /// "Record now" (Go wild): arms `track_idx` for one take and starts the
    /// transport at once, with no count-in whatever the setting says: stopped it
    /// starts from the playhead, during a count-in it cancels that and starts now,
    /// playing it leaves the transport as it is. The take starts on the next
    /// `update_recording` and runs until Stop (or the end of its 13th loop pass), which also disarms the track
    /// (`settle_record_now`).
    pub(crate) fn record_now(&mut self, track_idx: usize) {
        if self.refuse_lane_edit(track_idx) || self.refuse_if_read_only() {
            return;
        }
        self.set_track_arm(track_idx, ArmState::RecordNow);
        if !self.playing {
            if let Some(audio) = &self.audio {
                audio.cancel_count_in();
            }
            self.begin_playing();
        }
    }

    /// Raises the engine's recording flag when a take will start with the
    /// transport `playing`, before the block that starts it plays, so the
    /// song wraps (or not) by the take's rule from its first block. `update_recording`
    /// lowers it again once the last take stops (or none started after all).
    pub(crate) fn raise_recording_if_takes_start(&self, playing: bool) {
        let Some(audio) = &self.audio else { return };
        if self.take_would_start(playing) {
            audio.set_take_flags(true, self.takes.midi_take_running());
        }
    }

    /// Whether an armed track with a live input would start a take with the transport
    /// `playing`.
    pub(crate) fn take_would_start(&self, playing: bool) -> bool {
        self.tracks
            .iter()
            .filter(|t| t.kind != TrackKind::Bus)
            .any(|track| {
                track
                    .audio_input
                    .as_ref()
                    .is_some_and(|b| wants_take(b.arm, playing, self.recording))
                    && track.track.input_capture().is_some()
                    && !self.takes.takes_held_off.contains(&track.id)
            })
    }

    /// The top bar's Record button. Pressed while playing it is a
    /// punch-in: the flag goes up before the take starts.
    pub(crate) fn toggle_record_button(&mut self) {
        if !self.recording && self.refuse_if_read_only() {
            return;
        }
        self.recording = !self.recording;
        if self.playing {
            self.raise_recording_if_takes_start(true);
        }
    }

    /// Starts/stops each armed track's take as the transport and the
    /// record button demand, grows every running take's `frames_
    /// written` readout, and ends a take whose input has died (a
    /// vanished device). Called once per frame from `update()`. A take
    /// runs on the capture clock, not the song's -- it ends at a
    /// loop wrap only at the 13th and, when it does not loop, may outgrow the song
    /// (`plans/20260919.AudioInput.md`).
    pub(crate) fn update_recording(&mut self) {
        // First: a count-in that ended must have started the transport before the arms
        // are settled, or a Record-now arm would read as spent for one frame.
        self.poll_count_in_finished();
        self.sync_track_inputs();
        self.reconcile_input_backend();
        self.reconcile_input_rates();
        self.revive_dead_inputs();
        let playing = self.playing;
        let recording_button = self.recording;

        // A take armed on the frame playback starts begins where it
        // starts; one armed later (a punch-in) at the latest block.
        let just_started = playing && !self.takes.recording_saw_playing;
        self.takes.recording_saw_playing = playing;
        let start_anchor = match &self.audio {
            Some(audio) if just_started => StartAnchor::PlayStart {
                after: audio.play_request_base(),
            },
            _ => StartAnchor::Now,
        };

        let mut to_start: Vec<usize> = Vec::new();
        let mut to_stop: Vec<u64> = Vec::new();
        for (idx, track) in self.tracks.iter().enumerate() {
            // An Input Bus's binding only monitors; its take track records.
            if track.kind == TrackKind::Bus {
                continue;
            }
            let Some(binding) = &track.audio_input else {
                continue;
            };
            let wants = wants_take(binding.arm, playing, recording_button);
            // A stopping take finishes first: a new one on this track
            // starts on a later frame, once the old writer is done with
            // the ring.
            if !wants {
                self.takes.takes_held_off.remove(&track.id);
            }
            match self.takes.active_takes.get(&track.id) {
                None if wants && !self.takes.takes_held_off.contains(&track.id) => {
                    to_start.push(idx)
                }
                Some(take) if !wants && take.stop.is_none() => to_stop.push(track.id),
                _ => {}
            }
        }
        for idx in to_start {
            self.start_take(idx, start_anchor);
        }
        for track_id in to_stop {
            self.finish_take(track_id);
        }

        // A take that can't go on ends at once, keeping what it has: its
        // file can't be written (disk full, disk removed), or its capture
        // died (a vanished device) and nothing feeds it any more.
        let mut ended: Vec<(u64, Option<String>)> = Vec::new();
        for (id, take) in &self.takes.active_takes {
            if take.stop.is_some() {
                continue;
            }
            if let Some(error) = take.writer.error() {
                ended.push((*id, Some(error)));
            } else if !take.capture.is_alive() {
                ended.push((*id, None));
            }
        }
        for (track_id, error) in ended {
            self.takes.takes_held_off.insert(track_id);
            self.status.error(match error {
                Some(error) => take_error_message(&self.track_name_of(track_id), &error),
                None => "Recording input disconnected — take stopped".to_string(),
            });
            self.finish_take(track_id);
        }
        self.follow_loop_passes();
        self.advance_take_timing();
        self.refresh_marker_takes();
        self.note_routing_changes_in_takes();
        self.collect_input_losses();
        self.collect_midi_queue_drops();
        self.report_take_losses();
        self.report_input_notices();
        self.complete_ready_takes();
        self.reap_synced_takes();

        let transport_running = playing || self.audio.as_ref().is_some_and(|a| a.is_counting_in());
        for track in &mut self.tracks {
            let take_running = self.takes.active_takes.contains_key(&track.id);
            if let Some(binding) = &mut track.audio_input {
                binding.arm = settle_record_now(binding.arm, transport_running, take_running);
            }
        }

        // Every way a take ends (Stop, disarm, a failed writer, a lost
        // device) leaves it stopping or gone, so one pass here covers them.
        if let Some(audio) = &self.audio {
            audio.set_take_flags(self.takes.take_running(), self.takes.midi_take_running());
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
            let delta = input_loss_delta(
                self.takes.input_losses_seen.get(&track.id).copied(),
                key,
                now,
            );
            if let Some(audio) = &self.audio {
                audio.dropouts().add_input_losses(delta);
            }
            seen.insert(track.id, (key, now));
        }
        self.takes.input_losses_seen = seen;
    }

    /// Folds the events the live-event rings, the MIDI clock ring and the note-out rings
    /// refused since the last frame into `midi_events_dropped`.
    fn collect_midi_queue_drops(&self) {
        let Some(audio) = &self.audio else { return };
        let live: u64 = self
            .tracks
            .iter()
            .map(|t| t.track.live_events.take_new_drops())
            .sum();
        let notes: u64 = self
            .hardware_buses
            .midi_runs
            .values()
            .map(|run| run.queue.take_new_drops())
            .sum();
        let clock = audio.midi_clock_out_queue().take_new_drops();
        audio
            .dropouts()
            .midi_events_dropped
            .fetch_add(live + notes + clock, std::sync::atomic::Ordering::Relaxed);
    }

    /// Says in the status bar, as it happens, when a running take lost
    /// audio (its writer fell behind, the gap filled with silence).
    fn report_take_losses(&mut self) {
        let mut grown = None;
        for (id, take) in self.takes.active_takes.iter_mut() {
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
            self.status.warn(format!(
                "Recording: {} ms of audio lost on {} (the disk fell behind; filled with \
                 silence, so the take stays in time)",
                lost_ms(lost, rate),
                self.track_name_of(track_id)
            ));
        }
    }

    /// Says, once per opened device, what an armed track's input has to tell.
    fn report_input_notices(&mut self) {
        let told = self.tracks.iter().find_map(|t| {
            let armed = t.audio_input.as_ref()?.arm != ArmState::Off;
            let capture = t.track.input_capture().filter(|_| armed)?;
            let notice = capture.take_notice()?;
            let (id, _, name) = self.bound_device(t)?;
            Some((notice, name.unwrap_or(id), capture.sample_rate()))
        });
        match told {
            Some((InputNotice::Silent, device, _)) => self.status.warn(silence_text(&device)),
            Some((InputNotice::Converted { device_rate }, device, rate)) => self.status.info(
                format!("{device} runs at {device_rate} Hz; Slimphonic converts it to {rate} Hz."),
            ),
            None => {}
        }
    }

    /// Starts `track_idx`'s take: creates its file and writer at once;
    /// where on the input it begins is resolved by `advance_take_timing`
    /// (this frame or a later one), from `anchor`.
    fn start_take(&mut self, track_idx: usize, anchor: StartAnchor) {
        if self.audio.as_ref().is_some_and(|a| a.freewheeling()) {
            self.status.warn("Recording is off while JACK freewheels.");
            return;
        }
        // Armed before its Lane was held: held off like a failed take, so the text is said
        // once, not every frame.
        if self.refuse_if_lane_held(track_idx) {
            let id = self.tracks.get(track_idx).map(|t| t.id);
            self.takes.takes_held_off.extend(id);
            return;
        }
        let Some(track) = self.tracks.get(track_idx) else {
            return;
        };
        let Some(capture) = track.track.input_capture() else {
            self.status
                .warn(format!("{}: no input connected yet", track.name));
            return;
        };
        // The capture's own rate, not the engine's: the file holds what the
        // capture delivers. The two only differ until
        // `reconcile_input_rates` has reconnected it.
        let sample_rate = capture.sample_rate().max(1);
        let Some(binding) = track.audio_input.as_ref() else {
            return;
        };
        let channels = binding.channels.count();
        let source_id = self.input_device_of(track).unwrap_or_default().to_string();
        let track_id = track.id;
        let track_name = track.name.clone();

        // A growing take file stays out of the song folder until it is finished.
        let dir = crate::project::pieces::machine_folder_or_temp(
            self.save.home.dir(),
            self.save.project_id,
        )
        .join("takes");
        let _ = std::fs::create_dir_all(&dir);
        let samples = crate::project::samples_dir(self.save.home.dir());
        let day = take_writer::take_day(crate::project::pieces::today());
        let take_number = take_writer::next_take_number(
            self.sample_library.iter().map(|c| c.name.as_str()),
            &track_name,
            &day,
        );
        // A second, independent guard against ever overwriting a real
        // earlier take -- see `first_unused_take_number`'s own doc
        // comment for why the sample-library scan above isn't trusted
        // alone.
        let take_number =
            take_writer::first_unused_take_number(take_number, &track_name, &day, |name| {
                dir.join(name).exists() || finished_take_exists(&samples, name)
            });
        let path = dir.join(take_writer::take_file_name(&track_name, take_number, &day));

        // A block the capture had in flight when the previous take
        // stopped can still sit in the ring; it isn't part of this take.
        // No writer drains this ring now (a stopping take holds off a new
        // one until its writer is ready), so clearing it here is safe.
        capture.clear_take();
        let lost_frames_at_start = capture.losses().take_lost_frames;
        let play_stops_at_start = self
            .audio
            .as_ref()
            .map_or(0, |a| a.transport_stamps().play_stops);
        match TakeWriter::start(capture.clone(), path.clone(), channels, sample_rate) {
            Ok(writer) => {
                self.status.info(format!("Recording {track_name}…"));
                self.takes.active_takes.insert(
                    track_id,
                    ActiveTake {
                        writer,
                        capture,
                        start_beat: self.playhead_beats,
                        sample_rate,
                        source_id,
                        start: TakeStart::Pending(anchor),
                        play_stops_at_start,
                        stop: None,
                        lost_frames_at_start,
                        lost_frames_reported: 0,
                        drift_ppm: None,
                        trim: Default::default(),
                        trim_frames: 0,
                        latency_noted: false,
                        session_bpm_at_start: self.tempo_row.external_bpm,
                        pass: None,
                        parts: None,
                    },
                );
                self.track_take_in_marker(crate::app_state::TakeEntry {
                    path,
                    track_id,
                    start_beat: self.playhead_beats,
                    sample_rate,
                    trim_frames: 0,
                });
                self.autosave_hook_take_started(track_id);
            }
            Err(e) => self.status.error(e),
        }
    }

    /// Drops a track's capture and ends its running take first, so no take outlives its
    /// input: the stop loop only visits tracks that still have one.
    pub(crate) fn release_track_input(&mut self, track_id: u64) {
        self.finish_take(track_id);
        if let Some(track) = self.tracks.iter_mut().find(|t| t.id == track_id) {
            track.track.set_input(None);
        }
    }

    /// `release_track_input` for a track already taken out of `self.tracks` (an undo restore).
    pub(crate) fn release_detached_track_input(&mut self, track: &mut Track) {
        self.finish_take(track.id);
        track.track.set_input(None);
    }

    /// Ends a running take: its stop is resolved to a device frame by
    /// `advance_take_timing`, then its writer drains and finishes, without
    /// waiting -- the clip is placed a frame or so later, once the writer
    /// is ready (`complete_ready_takes`), and the `fsync` after that never
    /// blocks the GUI. A take stopped while the transport stops ends where
    /// the stop took effect; otherwise at the latest block. Idempotent.
    pub(crate) fn finish_take(&mut self, track_id: u64) {
        let transport_stopped = !self.playing;
        let Some(take) = self.takes.active_takes.get_mut(&track_id) else {
            return;
        };
        if take.stop.is_some() {
            return;
        }
        let anchor = if transport_stopped {
            StopAnchor::PlayStop {
                after: take.play_stops_at_start,
            }
        } else {
            StopAnchor::Now
        };
        take.stop = Some(TakeStop::Pending {
            anchor,
            since: std::time::Instant::now(),
        });
    }

    /// Ends every running take because the audio stream is about to be rebuilt without the
    /// user's say-so (the watchdog). What was recorded is kept and placed as for any stop.
    /// Returns the Status line it set, when any take was running.
    pub(crate) fn finish_all_takes(&mut self, reason: &str) -> Option<String> {
        let running: Vec<u64> = self
            .takes
            .active_takes
            .iter()
            .filter(|(_, take)| take.stop.is_none())
            .map(|(id, _)| *id)
            .collect();
        for id in &running {
            self.finish_take(*id);
        }
        if running.is_empty() {
            return None;
        }
        let note = format!("Recording stopped: {reason}. The takes are kept.");
        self.status.warn(note.clone());
        self.takes.stopped_note = Some(note.clone());
        Some(note)
    }

    /// A looped audio take's passes, once per frame: each running take's current pass (for
    /// its box), and at the 13th wrap every running take stops there, where pass 14 would begin,
    /// and so does the transport. The takes' stops are set first, so Stop's own `finish_take`
    /// leaves them alone. A wrap that precedes a take's first frame is not one of its passes: it
    /// gets one pass fewer.
    fn follow_loop_passes(&mut self) {
        let Some(audio) = &self.audio else { return };
        if !self.takes.take_running() {
            return;
        }
        let (passes, out_rate) = (audio.pass_stamps(), audio.sample_rate);
        let last = passes.filled().last().copied();
        // Accepted (Bram, 2026-12-13): a wrap before the take's first frame still counts towards
        // the 13, so the take has 12 passes; a fix counts only stamps at or after that frame.
        let thirteenth =
            (passes.wraps as usize >= MAX_PASS_STAMPS).then(|| passes.stamps[MAX_PASS_STAMPS - 1]);
        let mut finished = false;
        for take in self.takes.active_takes.values_mut() {
            if take.stop.is_some() {
                continue;
            }
            take.pass = last.and_then(|s| Some((s.beat, pass_file_frame(take, &s, out_rate)?)));
            if let Some(end) = thirteenth.filter(|s| pass_file_frame(take, s, out_rate).is_some()) {
                take.stop = Some(TakeStop::Pending {
                    anchor: StopAnchor::At {
                        frame: end.frame,
                        lateness: end.lateness,
                    },
                    since: std::time::Instant::now(),
                });
                finished = true;
            }
        }
        if finished {
            self.stop_all();
        }
    }

    /// Moves every take's start and stop on as far as the audio
    /// callback's stamps and the capture devices' clocks allow (see
    /// `take_timing`). One stamps snapshot for all of them, and one map
    /// per device for all its overlapping takes (`take_drift::
    /// DeviceTakeMap`: the delta, moved by clock drift when there is
    /// any), so takes started or stopped together on one device get the
    /// very same frame. Called once per frame from `update_recording`.
    fn advance_take_timing(&mut self) {
        let engine = self.audio.as_ref().map(|audio| {
            (
                audio.transport_stamps(),
                audio.output_frame0_ns(),
                audio.sample_rate,
                audio.output_drift_fit(),
            )
        });
        let playhead = self.playhead_beats;
        let trim = self.tempo_row.follow_trim;
        let out_latency_frames = self
            .audio
            .as_ref()
            .map_or(0, |audio| audio.output_latency_frames() as i64);
        let offsets = &self.takes.record_offsets_us;
        // A device's map lasts while any take mapped through it runs.
        let mapped: std::collections::HashSet<usize> = self
            .takes
            .active_takes
            .values()
            .filter(|take| matches!(take.start, TakeStart::Begun { delta: Some(_), .. }))
            .map(|take| take.capture.clock().device)
            .collect();
        let samples = crate::project::samples_dir(self.save.home.dir());
        let maps = &mut self.takes.take_maps;
        maps.retain(|device, _| mapped.contains(device));
        for take in self.takes.active_takes.values_mut() {
            let TakeStart::Pending(anchor) = take.start else {
                continue;
            };
            if take.stop.is_some() {
                continue;
            }
            let clock = take.capture.clock();
            let in_rate = take.capture.sample_rate();
            let Some((stamps, out_frame0, out_rate, out_fit)) = engine.filter(|e| e.2 == in_rate)
            else {
                // No output clock to map from (no engine, or a capture
                // still at an old rate, about to be reconnected): from
                // what the device captures next, placed at the playhead.
                take.capture.begin_take(clock.frames_captured);
                take.start = TakeStart::Begun {
                    frame: clock.frames_captured,
                    delta: None,
                    out_frame: 0,
                };
                take.start_beat = playhead;
                continue;
            };
            if take.capture.routed_source().is_some() {
                // A rope's audio: on the engine's frame clock, nothing to map or correct.
                let Some((frame, song_beat)) = take_timing::resolve_start_rendered(anchor, &stamps)
                else {
                    continue;
                };
                take.trim_frames = u64::from(take.capture.routed_latency());
                take.capture.begin_take(frame);
                take.start = TakeStart::Begun {
                    frame,
                    delta: None,
                    out_frame: frame,
                };
                take.start_beat = song_beat as f32;
                continue;
            }
            let Some((out_frame, song_beat)) = take_timing::resolve_start(anchor, &stamps) else {
                continue;
            };
            let reading = take_drift::reading(out_fit, take.capture.drift_fit(), out_frame);
            let (frame, delta) = match maps.get(&clock.device) {
                Some(map) => (map.start_frame(out_frame, reading), map.delta()),
                None => {
                    let offset = offsets.get(&take.source_id).copied().unwrap_or(0);
                    let offset_frames = take_timing::record_offset_frames(offset, in_rate);
                    let delta = match clock.output_clock {
                        // On the output's clock: what was heard at output frame R is
                        // captured at R + output latency + input latency.
                        Some(in_latency) => {
                            i64::from(in_latency) + out_latency_frames + offset_frames
                        }
                        None => {
                            let (Some(out0), Some(in0)) = (out_frame0, clock.frame0_ns) else {
                                continue;
                            };
                            take_timing::device_delta(out0, in0, in_rate, offset_frames)
                        }
                    };
                    maps.insert(clock.device, DeviceTakeMap::new(out_frame, delta, reading));
                    let frame = take_timing::input_frame_for(out_frame, out_rate, in_rate, delta);
                    (frame, delta)
                }
            };
            take.capture.begin_take(frame);
            take.start = TakeStart::Begun {
                frame,
                delta: Some(delta),
                out_frame,
            };
            take.trim.note(out_frame, trim);
            take.start_beat = song_beat as f32;
        }

        // A trim set now reaches the engine's next block at the earliest.
        let trim_from = engine.map(|(stamps, ..)| stamps.latest_frame + stamps.latest_frames);
        for take in self.takes.active_takes.values_mut() {
            if let (TakeStart::Begun { delta: Some(_), .. }, None, Some(from)) =
                (take.start, &take.stop, trim_from)
            {
                take.trim.note(from, trim);
            }
            match take.stop {
                Some(TakeStop::Pending { anchor, since }) => {
                    let stop_frame = match take.start {
                        // Never began: nothing to cut, nothing to wait for.
                        TakeStart::Pending(_) => None,
                        TakeStart::Begun { .. } if take.capture.routed_source().is_some() => {
                            let rate = take.capture.sample_rate();
                            let stamps = engine.filter(|e| e.2 == rate).map(|e| e.0);
                            Some(routed_stop_frame(take, anchor, since, stamps))
                        }
                        TakeStart::Begun { .. } => {
                            let map = maps.get_mut(&take.capture.clock().device);
                            Some(stop_frame_for(
                                take,
                                anchor,
                                since,
                                engine.map(|(stamps, _, rate, fit)| (stamps, rate, fit)),
                                map,
                            ))
                        }
                    };
                    match stop_frame {
                        None => {
                            take.writer.request_stop();
                            take.stop = Some(TakeStop::Draining);
                        }
                        Some(Some(resolved)) => {
                            let passes = self.audio.as_ref().map(|a| a.pass_stamps());
                            let split = passes.and_then(|passes| {
                                split_at_passes(take, &passes, engine?.2, &resolved, &samples)
                            });
                            if let Some((parts, beats)) = split {
                                take.writer.set_parts(parts);
                                let at_wrap = matches!(anchor, StopAnchor::At { .. });
                                take.parts = Some((beats, at_wrap));
                            }
                            let ResolvedStop {
                                frame,
                                length,
                                correction,
                            } = resolved;
                            take.capture.end_take(frame);
                            if let Some(length) = length {
                                take.writer.set_frame_limit(length);
                            }
                            if let Some(correction) = correction {
                                if correction.corrects_device_drift() {
                                    take.drift_ppm = Some(correction.ppm());
                                }
                                take.writer.set_correction(correction);
                            }
                            take.stop = Some(TakeStop::Sent);
                        }
                        Some(None) => {}
                    }
                }
                Some(TakeStop::Sent) => {
                    if take.capture.take_complete()
                        || !take.capture.is_alive()
                        || take.writer.error().is_some()
                    {
                        take.writer.request_stop();
                        take.stop = Some(TakeStop::Draining);
                    }
                }
                Some(TakeStop::Draining) | None => {}
            }
        }
    }

    /// Says once, in the status bar, when the routing into a Recording track changed its
    /// delay while a take from a rope runs: the take is kept as it started.
    fn note_routing_changes_in_takes(&mut self) {
        let mut changed = None;
        for (id, take) in self.takes.active_takes.iter_mut() {
            if take.latency_noted
                || take.stop.is_some()
                || take.capture.routed_source().is_none()
                || !matches!(take.start, TakeStart::Begun { .. })
            {
                continue;
            }
            if u64::from(take.capture.routed_latency()) != take.trim_frames {
                take.latency_noted = true;
                changed = Some(*id);
            }
        }
        if let Some(track_id) = changed {
            self.status.warn(format!(
                "Routing into {} changed during the take; its timing may be off by the change.",
                self.track_name_of(track_id)
            ));
        }
    }

    /// Places every stopping take whose writer is ready.
    fn complete_ready_takes(&mut self) {
        let ready: Vec<u64> = self
            .takes
            .active_takes
            .iter()
            .filter(|(_, t)| matches!(t.stop, Some(TakeStop::Draining)) && t.writer.is_ready())
            .map(|(id, _)| *id)
            .collect();
        for track_id in ready {
            self.complete_take(track_id);
        }
    }

    /// Registers a ready take's file through `register_take_sample_clip`
    /// and places it as an ordinary sample clip -- unless the track is
    /// gone (`app_tracks::finish_remove_track`) or does not take sample
    /// clips: the audio is then still kept in the
    /// sample library, just not placed anywhere.
    fn complete_take(&mut self, track_id: u64) {
        let Some(take) = self.takes.active_takes.remove(&track_id) else {
            return;
        };
        let error = take.writer.error();
        self.takes.syncing_takes.push(SyncingTake {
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
            self.status
                .error(take_error_message(&self.track_name_of(track_id), error));
        }
        if frames == 0 || !path.is_file() {
            let _ = std::fs::remove_file(&path);
            self.drop_take_from_marker(&path);
            return;
        }
        self.push_app_undo();
        // A split take (`split_at_passes`) is its parts, written and synced before the take was
        // ready; the original stays on disk, named by nothing (the 30-day cleanup's).
        let finished = take.writer.take_parts();
        let split = !finished.is_empty();
        // The writer already folded this file's overview live, block by block, as it wrote --
        // register it with that overview directly rather than routing through the background
        // worker for a decode it doesn't need.
        let overview = take.writer.take_overview().unwrap_or_else(|| {
            let channels = if take.writer.channels() <= 1 { 1 } else { 2 };
            crate::waveform_overview::WaveformOverview {
                channels,
                buckets_per_second: crate::waveform_overview::OVERVIEW_PAIRS_PER_SECOND as f32,
                buckets: Vec::new(),
            }
        });
        let whole = PlacedPart {
            path: path.clone(),
            overview,
            start_beat: take.start_beat,
            trim_frames: take.trim_frames,
            frames,
        };
        let mut placed: Vec<PlacedPart> = if split {
            // Undo step one leaves the whole recording as one clip; step two is the split
            // into passes, which replaces it.
            let whole_id = self.place_take_part(track_idx, whole, take.sample_rate);
            self.push_app_undo();
            self.remove_sample_clip_everywhere(whole_id);
            let beats = take.parts.iter().flat_map(|(beats, _)| beats);
            finished
                .into_iter()
                .zip(beats)
                .enumerate()
                .map(|(k, (part, &start_beat))| PlacedPart {
                    path: part.path,
                    overview: part.overview,
                    start_beat,
                    trim_frames: if k == 0 { take.trim_frames } else { 0 },
                    frames: part.frames,
                })
                .collect()
        } else {
            vec![whole]
        };
        // The last complete pass lies on top: a pass cut short by Stop goes under the one
        // before it.
        if let (Some((_, false)), [.., under, over]) = (&take.parts, placed.as_mut_slice()) {
            std::mem::swap(under, over);
        }
        if split {
            let entries = placed
                .iter()
                .map(|part| crate::app_state::TakeEntry {
                    path: part.path.clone(),
                    track_id,
                    start_beat: part.start_beat,
                    sample_rate: take.sample_rate,
                    trim_frames: part.trim_frames,
                })
                .collect();
            self.replace_take_in_marker(&path, entries);
        }
        for part in placed {
            self.place_take_part(track_idx, part, take.sample_rate);
        }
        if track_idx.is_none() {
            return;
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
            let lost = match take.drift_ppm {
                Some(ppm) => format!("{lost}; input clock {ppm:+.0} ppm, corrected"),
                None => lost,
            };
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            let what = match &take.parts {
                Some((beats, _)) if split => format!("{} passes of {name}", beats.len()),
                _ => name,
            };
            self.status.info(format!(
                "Recording finished: {what} ({}ch, {frames} frames{lost})",
                take.writer.channels(),
            ));
            if let Some(reason) = take.writer.split_error() {
                let track = self.track_name_of(track_id);
                self.status.warn(format!(
                    "Recording on {track} is fine but could not be split ({reason})"
                ));
            }
            self.offer_session_tempo(take.session_bpm_at_start);
        }
    }

    /// A take recorded at a session tempo other than the project's says so on the Status bar
    /// and offers to adopt it (the take is placed as played, so it stays on the grid).
    fn offer_session_tempo(&mut self, session_bpm: Option<f32>) {
        let rendering = self.audio.as_ref().is_some_and(|a| a.is_rendering());
        let Some(bpm) = session_bpm.filter(|b| {
            (b - self.tempo_bpm).abs() > 0.01 && crate::time::TEMPO_RANGE.contains(b) && !rendering
        }) else {
            return;
        };
        self.status.offer(
            format!(
                "Recorded at {} BPM; the project is at {} BPM.",
                crate::app_tempo_menu::trimmed_bpm(bpm),
                crate::app_tempo_menu::trimmed_bpm(self.tempo_bpm)
            ),
            crate::app_state::StatusAction::AdoptTempo(bpm),
        );
    }

    /// Registers a take part's file and places it on the track (not when the track is gone).
    fn place_take_part(
        &mut self,
        track_idx: Option<usize>,
        part: PlacedPart,
        sample_rate: u32,
    ) -> u64 {
        let sample_id = self.register_take_sample_clip(&part.path, part.overview);
        if let Some(track_idx) = track_idx {
            self.place_take_clip(
                track_idx,
                sample_id,
                part.start_beat,
                sample_rate,
                part.trim_frames,
                part.frames,
            );
        }
        sample_id
    }

    /// Places a take's file as an ordinary sample clip on `track_idx`: from `start_beat`,
    /// `frames` long at `sample_rate`, minus the first `trim_frames` (a rope's audio arrives
    /// late against the song, so its first frames are skipped and the sound sits on the beat
    /// it belongs to). Shared by `complete_take` and the recovery of a crashed session's take.
    pub(crate) fn place_take_clip(
        &mut self,
        track_idx: usize,
        sample_id: u64,
        start_beat: f32,
        sample_rate: u32,
        trim_frames: u64,
        frames: u64,
    ) {
        let trim = trim_frames.min(frames);
        // Project time: a take recorded under the phase lock's trim is stretched to it.
        let map = self.untrimmed_played_map();
        let to_beats = |frames| {
            take_writer::frames_to_local_beats(frames, sample_rate, f64::from(start_beat), &map)
        };
        let trim_beats = to_beats(trim);
        let length_beats = to_beats(frames - trim).max(0.01);
        let Some(track) = self.tracks.get_mut(track_idx) else {
            return;
        };
        let placement = crate::clip_placement::Placement {
            start_beat,
            trim_start: trim_beats,
            length: crate::clip_placement::PlacementLength::Pinned(length_beats),
        };
        let clip = SampleClipInstance::new(new_id(), sample_id, placement);
        track.sample_instances.push(clip);
    }

    /// Drops placed takes whose `fsync` is done, reporting one that failed.
    fn reap_synced_takes(&mut self) {
        let mut message = None;
        self.takes.syncing_takes.retain(|take| {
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
            self.status.set(crate::app_state::Severity::Error, message);
        }
    }

    /// Each connected capture device's clock against the output's, for
    /// the Audio popup: its name and the measured relative drift (`None`
    /// while not measured yet), once per device.
    pub(crate) fn input_clocks(&self) -> Vec<(String, Option<RelativeDrift>)> {
        let output = self.audio.as_ref().and_then(|a| a.output_drift_fit());
        let mut seen = std::collections::HashSet::new();
        let mut clocks = Vec::new();
        for track in &self.tracks {
            let (Some(capture), Some(binding)) = (track.track.input_capture(), &track.audio_input)
            else {
                continue;
            };
            // A rope's audio has the engine's clock: nothing to compare.
            let Some(source_id) = binding.device_source_id() else {
                continue;
            };
            if !seen.insert(capture.clock().device) {
                continue;
            }
            let name = self
                .input_sources
                .iter()
                .find(|s| s.id == source_id)
                .and_then(|s| s.product_name.clone())
                .unwrap_or_else(|| binding.display_name.clone());
            let drift = output
                .zip(capture.drift_fit())
                .and_then(|(output, input)| relative_drift(&output, &input));
            clocks.push((name, drift));
        }
        clocks
    }

    /// The sound-card source `track` records: its own pick, or its Input Bus's for a take track.
    fn input_device_of<'a>(&'a self, track: &'a Track) -> Option<&'a str> {
        let binding = track.audio_input.as_ref()?;
        match binding.origin {
            InputOrigin::Parent => self
                .tracks
                .iter()
                .find(|t| Some(t.id) == track.linked_to)?
                .audio_input
                .as_ref()?
                .device_source_id(),
            _ => binding.device_source_id(),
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

/// One input clock's state in words, for the Audio popup: in sync with
/// the output (what PipeWire's shared graph clock gives), its measured
/// drift (corrected in takes and monitoring), or still being measured.
pub(crate) fn describe_input_clock(drift: Option<RelativeDrift>) -> String {
    match drift {
        None => "measuring".to_string(),
        Some(drift) if !drift.is_significant() => "in sync".to_string(),
        Some(drift) => format!("{:+.0} ppm", drift.ppm),
    }
}

/// A begun take's stop frame on its device clock, and the drift
/// correction its writer applies once complete: `anchor` mapped through
/// the device's map once the stamps show it (`DeviceTakeMap::stop`: the
/// take's delta, moved by the drift measured since when there is clear
/// drift); where the device is now without an output clock to map from
/// (no engine, a rate change since) or once `STOP_ANCHOR_TIMEOUT`
/// passed; `None` while still waiting.
fn stop_frame_for(
    take: &ActiveTake,
    anchor: StopAnchor,
    since: std::time::Instant,
    engine: Option<(TransportStamps, u32, Option<DriftFit>)>,
    map: Option<&mut DeviceTakeMap>,
) -> Option<ResolvedStop> {
    let now = || ResolvedStop {
        frame: take.capture.clock().frames_captured,
        length: None,
        correction: None,
    };
    let in_rate = take.capture.sample_rate();
    let TakeStart::Begun {
        frame: in_start,
        delta: Some(delta),
        out_frame: out_start,
    } = take.start
    else {
        return Some(now());
    };
    let Some((stamps, out_rate, out_fit)) = engine.filter(|e| e.1 == in_rate) else {
        return Some(now());
    };
    match take_timing::resolve_stop(anchor, &stamps) {
        Some(out_frame) => {
            // Never more than a few seconds ahead of the device, whatever
            // the stamps say: a stop must not leave a take recording on.
            let limit = now().frame + MAX_STOP_AHEAD_SECONDS * in_rate as u64;
            let plain =
                take_timing::input_frame_for(out_frame, out_rate, in_rate, delta).min(limit);
            let resolved = |frame: u64, correction| ResolvedStop {
                frame,
                length: Some(frame.saturating_sub(in_start)),
                correction,
            };
            let Some(map) = map else {
                return Some(resolved(plain, None));
            };
            let reading = take_drift::reading(out_fit, take.capture.drift_fit(), out_frame);
            let drifted = match map.stop(out_frame, reading) {
                TakeStopFrame::Corrected(end) if end <= limit && out_frame > out_start => Some(end),
                _ => None,
            };
            // The trim and the device's drift are one resampling pass; the trim alone needs only
            // the kernel's margin past where the take stops.
            let end = drifted.unwrap_or(plain + take_drift::KERNEL_MARGIN);
            let correction = (end <= limit && out_frame > out_start)
                .then(|| {
                    map.correction(out_start, in_start, out_frame)
                        .with_trim(&take.trim)
                })
                .filter(|c| drifted.is_some() || c.corrects_trim());
            match correction {
                Some(correction) => Some(resolved(end, Some(correction))),
                None => Some(resolved(plain, None)),
            }
        }
        None if since.elapsed() >= STOP_ANCHOR_TIMEOUT => Some(now()),
        None => None,
    }
}

/// A begun take from a rope's stop frame (`stop_frame_for`'s twin on the engine's frame clock):
/// the transport's stop as rendered, plus the frames the routed audio is late, so the song's
/// last sound is in the take. `None` while the stamps do not show the stop yet.
fn routed_stop_frame(
    take: &ActiveTake,
    anchor: StopAnchor,
    since: std::time::Instant,
    stamps: Option<TransportStamps>,
) -> Option<ResolvedStop> {
    let captured = take.capture.clock().frames_captured;
    let now = || ResolvedStop {
        frame: captured,
        length: None,
        correction: None,
    };
    let TakeStart::Begun { frame: start, .. } = take.start else {
        return Some(now());
    };
    let Some(stamps) = stamps else {
        return Some(now());
    };
    match take_timing::resolve_stop_rendered(anchor, &stamps) {
        Some(stop) => {
            let limit = captured + MAX_STOP_AHEAD_SECONDS * take.capture.sample_rate() as u64;
            let frame = (stop + u64::from(take.capture.routed_latency()))
                .min(limit)
                .max(start);
            Some(ResolvedStop {
                frame,
                length: Some(frame - start),
                correction: None,
            })
        }
        None if since.elapsed() >= STOP_ANCHOR_TIMEOUT => Some(now()),
        None => None,
    }
}

/// `stamp`'s frame in `take`'s file (its first frame is 0), as the stop maps it but without the
/// drift correction: the file is uncorrected while recording. `None` for a wrap before the take's
/// first frame, or without an output clock to map from.
fn pass_file_frame(take: &ActiveTake, stamp: &PassStamp, out_rate: u32) -> Option<u64> {
    match take.start {
        TakeStart::Begun { frame, .. } if take.capture.routed_source().is_some() => (stamp.frame
            >= frame)
            .then(|| stamp.frame + u64::from(take.capture.routed_latency()) - frame),
        TakeStart::Begun {
            frame,
            delta: Some(delta),
            out_frame,
        } => {
            let heard = stamp.frame + stamp.lateness;
            let in_rate = take.capture.sample_rate();
            (heard >= out_frame).then(|| {
                take_timing::input_frame_for(heard, out_rate, in_rate, delta).saturating_sub(frame)
            })
        }
        _ => None,
    }
}

/// What a looped take stopping at `stop` is split into: each part's file, beside the take's own
/// and lettered by pass, with its start frame in the final file, and each part's start beat.
/// `None` when no pass began inside the take, its length is not known, or a part's file name is
/// taken already (the take then lands whole).
fn split_at_passes(
    take: &ActiveTake,
    passes: &PassStamps,
    out_rate: u32,
    stop: &ResolvedStop,
    samples: &std::path::Path,
) -> Option<(Vec<TakePart>, Vec<f32>)> {
    let length = match &stop.correction {
        Some(correction) => correction.out_frames,
        None => stop.length?,
    };
    let (mut starts, mut beats) = (vec![0u64], vec![take.start_beat]);
    for stamp in passes.filled() {
        let frame = match &stop.correction {
            Some(correction) => correction.frame_of(stamp.frame + stamp.lateness),
            None => pass_file_frame(take, stamp, out_rate),
        };
        if let Some(frame) = frame.filter(|&f| f > starts[starts.len() - 1] && f < length) {
            starts.push(frame);
            beats.push(stamp.beat as f32);
        }
    }
    if starts.len() < 2 {
        return None;
    }
    let original = take.writer.path();
    let dir = original.parent()?;
    let name = original.file_name()?.to_str()?;
    let parts = starts
        .iter()
        .enumerate()
        .map(|(pass, &start_frame)| {
            let part_name = take_writer::part_file_name(name, pass);
            let path = dir.join(&part_name);
            (!path.exists() && !finished_take_exists(samples, &part_name))
                .then_some(TakePart { path, start_frame })
        })
        .collect::<Option<Vec<_>>>()?;
    Some((parts, beats))
}

/// One file of a finished take, as `complete_take` places it.
struct PlacedPart {
    path: std::path::PathBuf,
    overview: crate::waveform_overview::WaveformOverview,
    start_beat: f32,
    trim_frames: u64,
    frames: u64,
}

/// Where a take stops (`stop_frame_for`).
struct ResolvedStop {
    /// One past its last input frame.
    frame: u64,
    /// Its length in input frames, when mapped from where the transport
    /// stopped: the capture may have queued frames past the stop while it
    /// was being resolved, and the writer keeps only this many. `None`
    /// for a stop where the input is now, which nothing went past.
    length: Option<u64>,
    /// The drift correction its writer applies once complete.
    correction: Option<DriftCorrection>,
}

#[cfg(test)]
mod arm_tests {
    use super::*;
    use eframe::egui;

    #[test]
    fn an_input_clock_reads_in_sync_drifting_or_measuring() {
        let drift = |ppm, stderr_ppm| Some(RelativeDrift { ppm, stderr_ppm });
        assert_eq!(describe_input_clock(None), "measuring");
        assert_eq!(describe_input_clock(drift(0.4, 0.1)), "in sync");
        assert_eq!(
            describe_input_clock(drift(6.0, 3.0)),
            "in sync",
            "not clear yet"
        );
        assert_eq!(describe_input_clock(drift(58.3, 0.2)), "+58 ppm");
        assert_eq!(describe_input_clock(drift(-80.0, 0.2)), "-80 ppm");
    }

    #[test]
    fn set_track_arm_only_touches_the_named_track() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(crate::InstrumentKind::Recording);
        app.tracks[idx].audio_input = Some(AudioInputBinding {
            origin: crate::InputOrigin::Device {
                source_id: "s".to_string(),
                source_channels: 2,
                source_name: None,
            },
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
            origin: crate::InputOrigin::Device {
                source_id: "s".to_string(),
                source_channels: 2,
                source_name: None,
            },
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
            card: None,
            port_description: None,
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
            origin: crate::InputOrigin::Device {
                source_id: "s".to_string(),
                source_channels: 2,
                source_name: None,
            },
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
            card: None,
            port_description: None,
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
        assert!(app.dialogs.pending_feedback_confirm.is_some());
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
            card: None,
            port_description: None,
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

/// Whether `samples/` holds a finished take of this file name: the same name with the hash
/// `store_sample` added, so a take number is not used twice in a day.
fn finished_take_exists(samples: &std::path::Path, name: &str) -> bool {
    let wanted = std::path::Path::new(name);
    let (Some(stem), Some(ext)) = (wanted.file_stem(), wanted.extension()) else {
        return false;
    };
    let stem = crate::names::file_stem(&stem.to_string_lossy());
    std::fs::read_dir(samples)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .any(|file| {
            file.extension() == Some(ext)
                && file
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .is_some_and(|s| sample_asset::sample_stem_without_hash(s) == stem)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An app on the fake backend, for the per-frame passes that read the engine.
    fn app_on_fake_backend() -> SlimphonicApp {
        let (backend, _driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        SlimphonicApp::new(egui::Context::default(), Some(engine), None)
    }

    fn lost_midi_events(app: &SlimphonicApp) -> u64 {
        let snapshot = app.audio.as_ref().unwrap().dropouts().snapshot();
        crate::audio::dropout_reading(&snapshot, crate::audio::Reading::Midi)
    }

    #[test]
    fn a_full_clock_out_queue_shows_in_lost_midi_events() {
        let app = app_on_fake_backend();
        let queue = app.audio.as_ref().unwrap().midi_clock_out_queue();
        for i in 0..crate::midi_sync::clock_out::QUEUE_CAPACITY as u64 + 5 {
            queue.push(i, crate::midi_sync::clock_out::ClockMessage::Tick);
        }
        app.collect_midi_queue_drops();
        assert_eq!(lost_midi_events(&app), 5);
        app.collect_midi_queue_drops();
        assert_eq!(lost_midi_events(&app), 5, "a drop is added once");
    }

    #[test]
    fn a_full_live_event_ring_shows_in_lost_midi_events() {
        let mut app = app_on_fake_backend();
        let idx = app.add_track_with_name("Keys".to_string());
        let track = app.tracks[idx].track.clone();
        for i in 0..2000u32 {
            track.note_on((i % 100) as u8, 90);
        }
        let dropped = track.live_events.dropped();
        assert!(dropped > 0, "the ring really overflowed");
        app.collect_midi_queue_drops();
        assert_eq!(lost_midi_events(&app), dropped);
    }

    #[test]
    fn short_source_name_prefers_the_product_name_over_the_description() {
        let source = |product_name: Option<&str>, display_name: &str| InputSource {
            id: "s".to_string(),
            display_name: display_name.to_string(),
            product_name: product_name.map(str::to_string),
            mic_port: None,
            card: None,
            port_description: None,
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
        /// Records what the test pushes from now on: the fake has no
        /// frames of its own.
        fn begin_take(&self, _start_frame: u64) {
            self.recording.store(true, Ordering::Relaxed);
        }
        fn end_take(&self, _stop_frame: u64) {
            self.recording.store(false, Ordering::Relaxed);
        }
        fn take_complete(&self) -> bool {
            !self.recording.load(Ordering::Relaxed)
        }
        fn clock(&self) -> crate::audio_input::InputClock {
            crate::audio_input::InputClock {
                device: self as *const Self as usize,
                frame0_ns: None,
                frames_captured: 0,
                output_clock: None,
            }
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
        let mut app = SlimphonicApp::for_test();
        let idx = app.add_track(crate::InstrumentKind::Recording);
        app.tracks[idx].name = format!("TakeTest {tag} {}", std::process::id());
        app.tracks[idx].audio_input = Some(AudioInputBinding {
            origin: crate::InputOrigin::Device {
                source_id: "fake".to_string(),
                source_channels: 1,
                source_name: None,
            },
            channels: InputChannels::Mono(0),
            display_name: "Fake".to_string(),
            arm: ArmState::ArmedForPlay,
        });
        (app, idx)
    }

    fn marker_take_paths() -> Vec<std::path::PathBuf> {
        let sessions = crate::settings::sessions_dir().expect("inside with_temp_config_home");
        crate::app_state::session_marker::read_all(&sessions)
            .into_iter()
            .flat_map(|(_, _, m)| m.takes.into_iter().map(|t| t.path))
            .collect()
    }

    #[test]
    fn a_running_take_is_in_the_marker() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, idx) = app_with_armed_track("marker_running");
            app.tracks[idx]
                .track
                .set_input(Some(FakeCapture::with_rate(48_000)));
            let track_id = app.tracks[idx].id;
            app.start_take(idx, StartAnchor::Now);
            let path = app.takes.active_takes[&track_id]
                .writer
                .path()
                .to_path_buf();
            assert_eq!(marker_take_paths(), vec![path]);
            app.takes.finish_takes_for_exit();
            app.takes.active_takes.clear();
            app.remove_session_marker();
            app.discard_unsaved_home();
        });
    }

    #[test]
    fn a_write_drops_the_marker_entries_of_takes_that_no_longer_run() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, idx) = app_with_armed_track("marker_finished");
            record_a_short_take(&mut app, idx);
            app.save_project(crate::app_state::SaveTier::Model).unwrap();
            assert_eq!(marker_take_paths().len(), 1, "a running take stays listed");
            app.playing = false;
            update_until_no_take(&mut app);
            assert_eq!(marker_take_paths().len(), 1, "still listed until a write");
            app.save_project(crate::app_state::SaveTier::Model).unwrap();
            assert!(marker_take_paths().is_empty());
            app.remove_session_marker();
            app.discard_unsaved_home();
        });
    }

    /// The marker `app` wrote, as a crashed session of a process that is gone leaves it.
    fn crash(app: &mut SlimphonicApp) {
        let sessions = crate::settings::sessions_dir().expect("inside with_temp_config_home");
        let (_, _, mut marker) = crate::app_state::session_marker::read_all(&sessions)
            .into_iter()
            .next()
            .expect("the session wrote its marker");
        app.remove_session_marker();
        marker.pid = u32::MAX - 1;
        marker.process_start = 1;
        marker.boot_id = crate::platform::os::boot_id();
        marker.write(&sessions).unwrap();
    }

    #[test]
    fn a_crash_right_after_a_take_finishes_recovers_it_once_where_it_lies() {
        crate::settings::with_temp_config_home(|| {
            let song = test_tmp::TestDir::new("take-crash-after-finish");
            let (mut app, idx) = app_with_armed_track("marker_renamed");
            let track_id = app.tracks[idx].id;
            app.save_project_as(song.to_path_buf()).unwrap();
            let temporary = record_a_short_take(&mut app, idx);
            app.playing = false;
            update_until_no_take(&mut app);
            app.takes.finish_takes_for_exit();
            let named = app.sample_library[0].path.clone();
            let audio = std::fs::read(&named).unwrap();
            assert_eq!(
                named, temporary,
                "the clip names the file where it was written"
            );
            // What a crash now leaves: the marker on disk, the project not saved since.
            assert_eq!(marker_take_paths(), vec![temporary]);
            crash(&mut app);

            let recovered = SlimphonicApp::for_test();
            let track = recovered.tracks.iter().find(|t| t.id == track_id).unwrap();
            assert_eq!(track.sample_instances.len(), 1, "exactly one clip");
            assert_eq!(recovered.sample_library.len(), 1);
            assert_eq!(recovered.sample_library[0].path, named);
            assert_eq!(std::fs::read(&named).unwrap(), audio, "the right audio");
        });
    }

    #[test]
    fn an_empty_take_leaves_no_marker_entry_and_no_file() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, idx) = app_with_armed_track("empty_take");
            app.tracks[idx]
                .track
                .set_input(Some(FakeCapture::with_rate(48_000)));
            let track_id = app.tracks[idx].id;
            app.start_take(idx, StartAnchor::Now);
            let path = app.takes.active_takes[&track_id]
                .writer
                .path()
                .to_path_buf();
            assert_eq!(marker_take_paths(), vec![path.clone()]);
            app.takes.active_takes[&track_id].writer.stop_and_join();
            app.complete_take(track_id);
            assert!(marker_take_paths().is_empty());
            assert!(!path.exists());
            app.remove_session_marker();
            app.discard_unsaved_home();
        });
    }

    #[test]
    fn a_take_number_is_not_reused_after_a_finished_take() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, idx) = app_with_armed_track("number_reuse");
            let first = record_a_short_take(&mut app, idx);
            app.playing = false;
            update_until_no_take(&mut app);
            app.takes.finish_takes_for_exit();
            // The library no longer lists it; its file in `samples/` still does.
            app.sample_library.clear();
            app.start_take(idx, StartAnchor::Now);
            let second = app
                .takes
                .active_takes
                .values()
                .next()
                .unwrap()
                .writer
                .path()
                .to_path_buf();
            let number = |p: &std::path::Path| {
                p.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .split(" take ")
                    .nth(1)
                    .unwrap()
                    .split(' ')
                    .nth(1)
                    .unwrap()
                    .trim_end_matches(".wav")
                    .to_string()
            };
            assert_eq!(number(&first), "01");
            assert_eq!(number(&second), "02");
            app.takes.finish_takes_for_exit();
            app.takes.active_takes.clear();
            app.remove_session_marker();
            app.discard_unsaved_home();
        });
    }

    #[test]
    fn no_autosave_while_a_take_records_except_the_start_write() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, idx) = app_with_armed_track("autosave");
            let capture = FakeCapture::with_rate(48_000);
            app.tracks[idx].track.set_input(Some(capture));
            app.start_take(idx, StartAnchor::Now);
            crate::edit_history::note_edit();
            app.ui_time = 100.0;
            let pair = app.change_pair();
            app.autosave_tick(pair);
            app.ui_time = 200.0;
            app.autosave_tick(pair);
            assert!(app.differs_from_saved(), "nothing else while the take runs");
            app.takes.finish_takes_for_exit();
            app.takes.active_takes.clear();
            app.ui_time = 300.0;
            app.autosave_tick(pair);
            assert!(
                !app.differs_from_saved(),
                "the change is written once it is over"
            );
            app.discard_unsaved_home();
        });
    }

    #[test]
    fn an_unsaved_projects_take_records_in_its_machine_folder() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, idx) = app_with_armed_track("unsaved-root");
            let capture = FakeCapture::with_rate(48_000);
            app.tracks[idx].track.set_input(Some(capture));
            app.start_take(idx, StartAnchor::Now);
            let path = app
                .takes
                .active_takes
                .values()
                .next()
                .expect("the take started")
                .writer
                .path()
                .to_path_buf();
            app.takes.finish_takes_for_exit();
            let home = app.save.home.dir().to_path_buf();
            assert!(home.starts_with(crate::settings::unsaved_root().unwrap()));
            let takes = crate::project::pieces::machine_folder(&home, app.save.project_id)
                .unwrap()
                .join("takes");
            assert_eq!(path.parent(), Some(takes.as_path()));
            assert!(path.is_file());
            app.discard_unsaved_home();
        });
    }

    #[test]
    fn arming_and_record_now_are_refused_for_a_frozen_track() {
        let (mut app, idx) = app_with_armed_track("frozen");
        let name = app.tracks[idx].name.clone();
        app.set_track_arm(idx, ArmState::Off);
        app.tracks[idx].frozen = Some(crate::Frozen {
            ..crate::Frozen::stub()
        });
        app.set_track_arm(idx, ArmState::ArmedForPlay);
        app.record_now(idx);
        assert_eq!(
            app.tracks[idx].audio_input.as_ref().unwrap().arm,
            ArmState::Off
        );
        assert!(!app.playing, "Record now did not start the transport");
        assert_eq!(
            app.status.text(),
            Some(format!("Unfreeze {name} to edit it").as_str())
        );
        app.tracks[idx].frozen = None;
        app.set_track_arm(idx, ArmState::ArmedForPlay);
        assert_eq!(
            app.tracks[idx].audio_input.as_ref().unwrap().arm,
            ArmState::ArmedForPlay
        );
    }

    /// Runs `update_recording` until no take is active (at most 5 s).
    pub(crate) fn update_until_no_take(app: &mut SlimphonicApp) {
        for _ in 0..2500 {
            app.update_recording();
            if app.takes.active_takes.is_empty() {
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
        capture.begin_take(0);
        // The scripted sink writes nothing: a stand-in file keeps the take from counting as lost.
        let path = std::env::temp_dir().join(format!("scripted-take-{}.wav", app.tracks[idx].id));
        std::fs::write(&path, b"scripted take").unwrap();
        let writer = TakeWriter::start_with_sink(capture.clone(), path, 1, Box::new(sink)).unwrap();
        app.takes.active_takes.insert(
            app.tracks[idx].id,
            ActiveTake {
                writer,
                capture,
                start_beat: 4.0,
                sample_rate: 48_000,
                source_id: "fake".to_string(),
                start: TakeStart::Begun {
                    frame: 0,
                    delta: None,
                    out_frame: 0,
                },
                play_stops_at_start: 0,
                stop: None,
                lost_frames_at_start: 0,
                lost_frames_reported: 0,
                drift_ppm: None,
                trim: Default::default(),
                trim_frames: 0,
                latency_noted: false,
                session_bpm_at_start: None,
                pass: None,
                parts: None,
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
        let message = app.status.text().unwrap_or_default().to_string();
        assert!(
            message.contains("stopped") && message.contains("No space left"),
            "{message}"
        );
        let placed = &app.tracks[idx].sample_instances;
        assert_eq!(placed.len(), 1, "what was recorded is placed");
        assert_eq!(placed[0].placement.start_beat, 4.0);
        let expected = take_writer::frames_to_local_beats(4096, 48_000, 4.0, &app.played_map());
        assert!((pinned_length(&placed[0]) - expected).abs() < 1e-4);

        // Still playing and armed: no new take until the track stops
        // wanting one, so no stream of empty files and failures.
        app.update_recording();
        assert!(app.takes.active_takes.is_empty());
        app.playing = false;
        app.update_recording();
        assert!(app.takes.takes_held_off.is_empty());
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
        let writer = app
            .takes
            .active_takes
            .values()
            .next()
            .unwrap()
            .writer
            .clone();
        assert!(wait_for(|| writer.frames_written() == 1000));
        app.playing = false;
        update_until_no_take(&mut app);
        assert_eq!(app.tracks[idx].sample_instances.len(), 1);
        assert_eq!(
            app.takes.syncing_takes.len(),
            1,
            "the fsync is still running"
        );
        release.send(()).unwrap();
        assert!(wait_for(|| writer.is_finished()));
        app.update_recording();
        assert!(app.takes.syncing_takes.is_empty());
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
        app.input_state.backend_override = Some(backend.clone());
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
        let writer = app
            .takes
            .active_takes
            .values()
            .next()
            .unwrap()
            .writer
            .clone();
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
        let expected = take_writer::frames_to_local_beats(4800, 48_000, 4.0, &app.played_map());
        assert!((pinned_length(&placed[0]) - expected).abs() < 1e-4);

        // Settled: no reconnect loop.
        for _ in 0..5 {
            app.poll_pending_input_connects();
            app.update_recording();
        }
        assert_eq!(backend.opened_at.lock_ignore_poison().len(), 1);
        let fresh: Vec<_> = app
            .takes
            .active_takes
            .values()
            .map(|t| t.writer.path().to_path_buf())
            .collect();
        app.takes.finish_takes_for_exit();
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
        app.start_take(idx, StartAnchor::Now);
        let take = app
            .takes
            .active_takes
            .values()
            .next()
            .expect("the take started");
        assert_eq!(take.sample_rate, 96_000);
        let path = take.writer.path().to_path_buf();
        app.takes.finish_takes_for_exit();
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
        const BLOCK: usize = 480;
        let (mut app, idx) = app_with_armed_track("loss");
        app.playing = true;
        let (device, mut producer) = crate::audio_input::CaptureDevice::new(48_000, 1, BLOCK);
        // Room for 4 blocks.
        let core = device.test_tap(InputChannels::Mono(0), BLOCK * 4 + 1);
        core.begin_take(0);
        // 6 blocks before the writer drains anything: 2 don't fit.
        for _ in 0..6 {
            producer.produce(&[0.5; BLOCK], 0, 0);
        }
        let written = Arc::new(Mutex::new(Vec::new()));
        let sink = ScriptedSink {
            written: written.clone(),
            capacity: usize::MAX,
            sync_gate: None,
        };
        let loss_path = std::env::temp_dir().join("scripted-take-loss.wav");
        std::fs::write(&loss_path, b"scripted take").unwrap();
        let writer =
            TakeWriter::start_with_sink(core.clone(), loss_path, 1, Box::new(sink)).unwrap();
        app.takes.active_takes.insert(
            app.tracks[idx].id,
            ActiveTake {
                writer: writer.clone(),
                capture: core.clone(),
                start_beat: 0.0,
                sample_rate: 48_000,
                source_id: "fake".to_string(),
                start: TakeStart::Begun {
                    frame: 0,
                    delta: None,
                    out_frame: 0,
                },
                play_stops_at_start: 0,
                stop: None,
                lost_frames_at_start: 0,
                lost_frames_reported: 0,
                drift_ppm: None,
                trim: Default::default(),
                trim_frames: 0,
                latency_noted: false,
                session_bpm_at_start: None,
                pass: None,
                parts: None,
            },
        );
        app.update_recording();
        let message = app.status.text().unwrap_or_default().to_string();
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
            producer.produce(&[0.5; BLOCK], 0, 0);
            assert!(wait_for(
                || writer.frames_written() as usize == BLOCK * after
            ));
        }
        // Stopped where the device is; the next block marks the window
        // complete.
        app.status.tick(10.0);
        app.playing = false;
        app.update_recording();
        producer.produce(&[0.5; BLOCK], 0, 0);
        update_until_no_take(&mut app);
        let message = app.status.text().unwrap_or_default().to_string();
        assert!(
            message.contains("20 ms lost, filled with silence"),
            "{message}"
        );
        let expected =
            take_writer::frames_to_local_beats((BLOCK * 8) as u64, 48_000, 4.0, &app.played_map());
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
        assert_eq!(app.takes.active_takes.len(), 1, "the take started");
        assert!(capture.recording.load(Ordering::Relaxed));
        capture.take.push(&[0.5; 960]);
        let writer = app
            .takes
            .active_takes
            .values()
            .next()
            .unwrap()
            .writer
            .clone();
        assert!(wait_for(|| writer.frames_written() == 960));
        app.playing = false;
        update_until_no_take(&mut app);
        app.takes.finish_takes_for_exit();

        let path = app.sample_library[0].path.clone();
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

    #[test]
    fn a_silent_or_converted_input_is_told_once_and_only_while_its_track_is_armed() {
        let (mut app, idx) = app_with_armed_track("silent");
        // At the rate an app without an engine opens inputs at.
        let (device, _producer) = crate::audio_input::CaptureDevice::new(44_100, 1, 480);
        let capture = device.test_tap(InputChannels::Mono(0), 480);
        app.tracks[idx].track.set_input(Some(capture));
        device.set_silent(true);
        device.set_converted_from(16_000);
        let mut told = |arm| {
            app.tracks[idx].audio_input.as_mut().unwrap().arm = arm;
            app.status.clear();
            app.update_recording();
            app.status.text().map(str::to_string)
        };
        assert_eq!(told(ArmState::Off), None);
        assert_eq!(
            told(ArmState::WithDaw).as_deref(),
            Some("fake runs at 16000 Hz; Slimphonic converts it to 44100 Hz.")
        );
        assert_eq!(
            told(ArmState::WithDaw).as_deref(),
            Some(silence_text("fake").as_str())
        );
        assert_eq!(told(ArmState::WithDaw), None, "said once");
    }

    #[test]
    fn a_finished_take_stays_in_the_machine_folder_and_plays() {
        crate::settings::with_temp_config_home(|| {
            let song = test_tmp::TestDir::new("take-stays");
            let (mut app, idx) = app_with_armed_track("stays");
            app.save_project_as(song.to_path_buf()).unwrap();
            let temporary = record_a_short_take(&mut app, idx);
            app.playing = false;
            update_until_no_take(&mut app);
            app.takes.finish_takes_for_exit();

            let clip = &app.sample_library[0];
            assert_eq!(clip.path, temporary, "the clip names the file as written");
            assert!(temporary.starts_with(
                crate::project::pieces::machine_folder(&song, app.save.project_id).unwrap()
            ));
            assert_eq!(app.tracks[idx].sample_instances.len(), 1);
            let frames = crate::audio::AudioFileDecoder::open(&clip.path)
                .unwrap()
                .frame_count();
            assert_eq!(frames, Some(960), "it plays");
            assert!(!song
                .join("samples")
                .join(temporary.file_name().unwrap())
                .exists());
            app.remove_session_marker();
        });
    }

    #[test]
    fn a_track_armed_before_its_lane_was_held_starts_no_take_and_a_running_take_goes_on() {
        crate::settings::with_temp_config_home(|| {
            let hold = |app: &mut SlimphonicApp, idx: usize| {
                let lane = crate::project::pieces::PieceName::Lane(app.tracks[idx].id);
                app.save.locks.others.insert(lane, "studio-pc".into());
                app.edit_refusal(lane)
            };
            let (mut app, idx) = app_with_armed_track("held_lane");
            app.tracks[idx].track.set_input(Some(FakeCapture::new()));
            let refusal = hold(&mut app, idx);
            app.playing = true;
            app.update_recording();
            assert!(app.takes.active_takes.is_empty());
            assert_eq!(app.status.text(), refusal.as_deref());
            app.status.clear();
            app.update_recording();
            assert_eq!(app.status.text(), None, "said once, not every frame");

            let (mut app, idx) = app_with_armed_track("held_lane_running");
            record_a_short_take(&mut app, idx);
            hold(&mut app, idx);
            app.update_recording();
            assert_eq!(app.takes.active_takes.len(), 1, "the running take goes on");
            app.takes.active_takes.clear();
            app.remove_session_marker();
            app.discard_unsaved_home();
        });
    }

    /// Records 960 frames of a take on a fresh Recording track of `app` and stops it, leaving it
    /// to `update_until_no_take`; returns the take's file while it is still being written.
    fn record_a_short_take(app: &mut SlimphonicApp, idx: usize) -> std::path::PathBuf {
        let capture = FakeCapture::new();
        app.tracks[idx].track.set_input(Some(capture.clone()));
        app.playing = true;
        app.update_recording();
        capture.take.push(&[0.25; 960]);
        let writer = app
            .takes
            .active_takes
            .values()
            .next()
            .unwrap()
            .writer
            .clone();
        assert!(wait_for(|| writer.frames_written() == 960));
        writer.path().to_path_buf()
    }

    #[test]
    fn a_take_that_is_recording_writes_nothing_into_the_song_folder() {
        crate::settings::with_temp_config_home(|| {
            let song = test_tmp::TestDir::new("take-nothing-shared");
            let (mut app, idx) = app_with_armed_track("nothing_shared");
            app.save_project_as(song.to_path_buf()).unwrap();
            let before = test_tmp::snapshot(&song);
            let temporary = record_a_short_take(&mut app, idx);
            assert!(temporary.is_file());
            assert!(!temporary.starts_with(&*song), "{}", temporary.display());
            assert!(temporary.starts_with(
                crate::project::pieces::machine_folder(&song, app.save.project_id).unwrap()
            ));
            assert_eq!(
                test_tmp::snapshot(&song),
                before,
                "bytes and modified times"
            );
            app.playing = false;
            update_until_no_take(&mut app);
            app.takes.finish_takes_for_exit();
            assert_eq!(
                app.sample_library[0].path, temporary,
                "it stays until a Save"
            );
            app.remove_session_marker();
        });
    }

    #[test]
    fn a_take_recorded_before_the_first_save_survives_save_as() {
        crate::settings::with_temp_config_home(|| {
            let song = test_tmp::TestDir::new("take-before-save-as");
            let (mut app, idx) = app_with_armed_track("before_save_as");
            record_a_short_take(&mut app, idx);
            app.playing = false;
            update_until_no_take(&mut app);
            app.takes.finish_takes_for_exit();
            let hidden = app.sample_library[0].path.clone();
            let bytes = std::fs::read(&hidden).unwrap();
            app.save_project_as(song.to_path_buf()).unwrap();
            let kept = app.sample_library[0].path.clone();
            assert_eq!(kept.parent(), Some(song.join("samples").as_path()));
            assert_eq!(std::fs::read(&kept).unwrap(), bytes);
            assert_eq!(app.tracks[idx].sample_instances.len(), 1);
            app.remove_session_marker();
        });
    }

    /// Records a short take on `idx` and lets it finish; returns its file in the machine folder.
    fn finished_take(app: &mut SlimphonicApp, idx: usize) -> std::path::PathBuf {
        let temporary = record_a_short_take(app, idx);
        app.playing = false;
        update_until_no_take(app);
        app.takes.finish_takes_for_exit();
        temporary
    }

    #[test]
    fn save_copies_a_take_into_samples_and_leaves_the_original_for_the_cleanup() {
        crate::settings::with_temp_config_home(|| {
            let song = test_tmp::TestDir::new("take-save-brings");
            let (mut app, idx) = app_with_armed_track("save_brings");
            app.save_project_as(song.to_path_buf()).unwrap();
            let temporary = finished_take(&mut app, idx);
            let bytes = std::fs::read(&temporary).unwrap();

            app.save_project(crate::app_state::SaveTier::Manual)
                .unwrap();
            let kept = app.sample_library[0].path.clone();
            assert_eq!(kept.parent(), Some(song.join("samples").as_path()));
            assert_eq!(std::fs::read(&kept).unwrap(), bytes);
            assert!(temporary.exists(), "an older version may still name it");
            assert!(marker_take_paths().is_empty());
            app.remove_session_marker();
        });
    }

    #[test]
    fn reverting_to_a_version_made_before_the_save_still_finds_the_take() {
        crate::settings::with_temp_config_home(|| {
            let song = test_tmp::TestDir::new("take-save-revert");
            let (mut app, idx) = app_with_armed_track("save_revert");
            app.save_project_as(song.to_path_buf()).unwrap();
            finished_take(&mut app, idx);
            app.save_project(crate::app_state::SaveTier::Full).unwrap();
            app.write_version(crate::app_versions::VersionWhy::Timed)
                .unwrap();
            app.save_project(crate::app_state::SaveTier::Manual)
                .unwrap();
            let before_save = app
                .list_versions()
                .into_iter()
                .find(|v| v.why == crate::app_versions::VersionWhy::Timed)
                .unwrap();
            app.revert_to(&before_save).unwrap();
            assert!(app.sample_library[0].path.is_file());
            app.remove_session_marker();
        });
    }

    #[test]
    fn a_save_that_brings_a_take_in_keeps_undo_and_redo() {
        crate::settings::with_temp_config_home(|| {
            let song = test_tmp::TestDir::new("take-save-undo");
            let (mut app, idx) = app_with_armed_track("save_undo");
            app.save_project_as(song.to_path_buf()).unwrap();
            let temporary = finished_take(&mut app, idx);
            app.push_app_undo();
            app.add_track(crate::InstrumentKind::Bus);
            let issues = app
                .save_project(crate::app_state::SaveTier::Manual)
                .unwrap();
            app.post_save_result(issues, None);
            assert!(temporary.exists());
            let clip = &app.sample_library[0];
            assert!(clip.path.starts_with(song.join("samples")));
            let frames = crate::audio::AudioFileDecoder::open(&clip.path)
                .unwrap()
                .frame_count();
            assert_eq!(frames, Some(960));

            // Undo past the save names the original again; it is still there, and the next
            // save copies it under the same content name.
            assert!(!app.undo.undo_stack.is_empty());
            app.undo();
            assert_eq!(app.sample_library[0].path, temporary);
            app.save_project(crate::app_state::SaveTier::Manual)
                .unwrap();
            let copies = std::fs::read_dir(song.join("samples")).unwrap().count();
            assert_eq!(copies, 1, "one copy, however often it was saved");
            app.redo();
            assert!(app.sample_library[0].path.is_file());
            app.remove_session_marker();
        });
    }

    #[test]
    fn a_packages_dont_save_leaves_a_take_finished_since_the_last_save_on_disk() {
        crate::settings::with_temp_config_home(|| {
            let place = test_tmp::TestDir::new("take-package-dont-save");
            let (mut app, idx) = app_with_armed_track("package_dont_save");
            app.save_project_as_package(place.join("Song.slimphonic"), None)
                .unwrap();
            let working = app.save.home.dir().to_path_buf();
            let temporary = finished_take(&mut app, idx);
            app.save_project(crate::app_state::SaveTier::Full).unwrap();

            app.answer_quit_question(&egui::Context::default(), 1);
            app.release_working_folder();
            assert!(!working.exists(), "Don't save removes the working folder");
            assert!(temporary.is_file(), "the take was never in it");
            app.remove_session_marker();
        });
    }

    /// Lists once with a panic, then normally.
    struct PanicsOnceBackend {
        listed: AtomicBool,
    }
    impl AudioInputBackend for PanicsOnceBackend {
        fn list_sources(&self) -> Vec<InputSource> {
            assert!(self.listed.swap(true, Ordering::Relaxed), "a listing bug");
            vec![InputSource {
                id: "mic".to_string(),
                display_name: "Mic".to_string(),
                product_name: None,
                mic_port: None,
                card: None,
                port_description: None,
                channels: 1,
                kind: crate::audio_input::InputSourceKind::Interface,
                monitors_default_output: false,
            }]
        }
        fn open(&self, _: &InputPick, _: u32) -> Result<Arc<dyn InputCapture>, String> {
            Err("not under test".to_string())
        }
    }

    #[test]
    fn another_song_forgets_which_inputs_refused() {
        let mut app = SlimphonicApp::for_test();
        app.input_state.refused.insert(7);
        app.reset_to_blank_project();
        assert!(app.input_state.refused.is_empty());
    }

    #[test]
    fn a_panicking_input_listing_frees_the_slot_so_the_next_open_lists_again() {
        let mut app = SlimphonicApp::for_test();
        app.input_state.backend_override = Some(Arc::new(PanicsOnceBackend {
            listed: AtomicBool::new(false),
        }));
        let settle = |app: &mut SlimphonicApp| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while app.input_sources_rx.is_some() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "the listing never ended"
                );
                app.poll_input_sources();
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        };
        app.refresh_input_sources();
        settle(&mut app);
        assert!(
            app.input_sources.is_empty(),
            "the lost listing kept the old list"
        );
        app.refresh_input_sources();
        assert!(app.input_sources_rx.is_some(), "the slot was free again");
        settle(&mut app);
        assert_eq!(app.input_sources.len(), 1);
    }
}

#[cfg(test)]
mod alignment_tests;
#[cfg(test)]
mod go_wild_tests;
#[cfg(test)]
mod release_input_tests;
#[cfg(test)]
mod take_name_tests;
#[cfg(test)]
mod take_tempo_offer_tests;
#[cfg(test)]
mod track_input_tests;
