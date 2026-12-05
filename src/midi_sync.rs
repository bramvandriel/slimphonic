//! External tempo/transport sync over MIDI clock, chosen from the BPM
//! field's right-click menu in the Top menu:
//! - **Internal** (the default): no sync.
//! - **Follow MIDI clock**: the tempo is measured from the incoming
//!   24-ppqn clock (`tempo.rs`) and the transport obeys Start, Continue,
//!   Stop and Song Position Pointer (`follow.rs`).
//! - **Send MIDI clock**: the audio callback works out each tick's exact
//!   frame (`clock_out.rs`) and a sender thread sends it when that frame
//!   is heard (`sender.rs`).
//!
//! The choice and each mode's port are app settings (`settings.rs`), not
//! part of a project. The phase lock (`phase_lock.rs`, driven through
//! `SlimphonicApp::steer_to`) is shared with Ableton Link, whose session side is
//! `app_link_sync.rs` and whose audio half is `link_sync/`; the two syncs exclude each other.

pub(crate) mod clock_out;
mod follow;
pub(crate) mod phase_lock;
pub(crate) mod sender;
mod tempo;

use eframe::egui;

use crate::midi::{DeviceId, Direction};

pub(crate) use clock_out::PPQN;
pub(crate) use follow::{FollowCommand, FollowShared};
pub(crate) use phase_lock::FollowPhase;
pub(crate) use tempo::TempoGate;
#[cfg(test)]
pub(crate) use {follow::handle_clock_message, tempo::TempoEstimator};

/// Which way tempo and transport flow.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SyncMode {
    #[default]
    Internal,
    FollowClock,
    SendClock,
}

impl crate::settings::StoredId for SyncMode {
    const ALL: &'static [Self] = &[Self::Internal, Self::FollowClock, Self::SendClock];

    fn id(self) -> &'static str {
        match self {
            Self::Internal => "internal",
            Self::FollowClock => "follow_clock",
            Self::SendClock => "send_clock",
        }
    }
}

impl SyncMode {
    /// Which of the system's ports the mode uses (Internal uses none; Input is a placeholder).
    fn direction(self) -> Direction {
        match self {
            Self::SendClock => Direction::Output,
            Self::Internal | Self::FollowClock => Direction::Input,
        }
    }
}

/// The persisted choice. Each mode keeps its own port, so switching back
/// and forth doesn't lose the other one.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct MidiSyncSettings {
    pub(crate) mode: SyncMode,
    pub(crate) follow_port: Option<DeviceId>,
    pub(crate) send_port: Option<DeviceId>,
    /// Milliseconds the clock is sent early (-) or late (+), within `OFFSET_RANGE_MS`.
    pub(crate) send_offset_ms: f32,
    /// Milliseconds the song plays early (-) or late (+) against a followed clock.
    pub(crate) follow_offset_ms: f32,
}

/// The Send and Follow offsets' range, in milliseconds.
pub(crate) const OFFSET_RANGE_MS: std::ops::RangeInclusive<f32> = -100.0..=100.0;

/// An offset read from a file or typed: finite and within `OFFSET_RANGE_MS`, else 0 or the
/// nearest end.
pub(crate) fn sanitize_offset_ms(ms: f32) -> f32 {
    if ms.is_finite() {
        ms.clamp(*OFFSET_RANGE_MS.start(), *OFFSET_RANGE_MS.end())
    } else {
        0.0
    }
}

/// `ms` in nanoseconds, signed.
pub(crate) fn offset_ns(ms: f32) -> i64 {
    (f64::from(sanitize_offset_ms(ms)) * 1e6).round() as i64
}

/// `ms` as a percentage of a sixteenth note at `bpm` (negative: early).
pub(crate) fn offset_percent_of_sixteenth(ms: f32, bpm: f32) -> f32 {
    let beats = crate::time::beat_at_seconds_f32(ms / 1000.0, bpm);
    beats * SIXTEENTHS_PER_QUARTER * 100.0
}

/// Sixteenth notes in a quarter note, the beat `time.rs` counts in.
const SIXTEENTHS_PER_QUARTER: f32 = 4.0;

/// How the sync menu labels the offset field of a mode: the label and the hover. None for
/// Internal, which has no clock to offset.
pub(crate) fn offset_field_text(mode: SyncMode) -> Option<(&'static str, &'static str)> {
    match mode {
        SyncMode::Internal => None,
        SyncMode::SendClock => Some((
            "Send offset",
            "Send the clock earlier (-) or later (+) so the receiving device sounds in time. \
             Earlier reaches only as far as the output latency plus the block: a message is \
             made when the audio callback runs.",
        )),
        SyncMode::FollowClock => Some((
            "Follow offset",
            "Play earlier (-) or later (+) against the incoming clock.",
        )),
    }
}

/// A pick in the BPM field's sync menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SyncChoice {
    Internal,
    Follow(DeviceId),
    Send(DeviceId),
}

impl MidiSyncSettings {
    pub(crate) fn with_choice(&self, choice: SyncChoice) -> Self {
        let mut next = self.clone();
        match choice {
            SyncChoice::Internal => next.mode = SyncMode::Internal,
            SyncChoice::Follow(port) => {
                next.mode = SyncMode::FollowClock;
                next.follow_port = Some(port);
            }
            SyncChoice::Send(port) => {
                next.mode = SyncMode::SendClock;
                next.send_port = Some(port);
            }
        }
        next
    }

    /// The current mode's offset in milliseconds; None in Internal.
    pub(crate) fn offset_ms(&self) -> Option<f32> {
        match self.mode {
            SyncMode::Internal => None,
            SyncMode::FollowClock => Some(self.follow_offset_ms),
            SyncMode::SendClock => Some(self.send_offset_ms),
        }
    }

    /// The port the current mode uses, if it uses one.
    pub(crate) fn active_port(&self) -> Option<&DeviceId> {
        match self.mode {
            SyncMode::Internal => None,
            SyncMode::FollowClock => self.follow_port.as_ref(),
            SyncMode::SendClock => self.send_port.as_ref(),
        }
    }
}

/// How long without a clock tick, while following and playing, before
/// the status bar says the clock was lost.
const CLOCK_LOST_NS: u64 = 500_000_000;

/// Whether the clock counts as lost at `now_ns`, given when the last tick
/// arrived (0: none yet, which is "not receiving", not "lost").
pub(crate) fn clock_lost(last_tick_ns: u64, now_ns: u64) -> bool {
    last_tick_ns != 0 && now_ns.saturating_sub(last_tick_ns) > CLOCK_LOST_NS
}

/// A Song Position Pointer value (sixteenth notes) in beats.
pub(crate) fn spp_to_beats(sixteenths: u16) -> f32 {
    sixteenths as f32 / 4.0
}

/// How the BPM field looks for the current sync state.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct BpmFieldView {
    /// The user can drag/type the tempo (not while following).
    pub(crate) editable: bool,
    /// Show the "EXT" marker (following).
    pub(crate) external: bool,
    /// The clock stopped arriving (the marker turns to a warning).
    pub(crate) clock_missing: bool,
    pub(crate) tooltip: String,
}

/// `connected`: the mode's port is open; `receiving`: following and a
/// clock arrived within the last half second.
pub(crate) fn bpm_field_view(
    settings: &MidiSyncSettings,
    connected: bool,
    receiving: bool,
) -> BpmFieldView {
    let port = settings
        .active_port()
        .map_or("no port", DeviceId::short_label);
    match settings.mode {
        SyncMode::Internal => BpmFieldView {
            editable: true,
            external: false,
            clock_missing: false,
            tooltip: "Tempo. Right-click for MIDI clock sync.".to_string(),
        },
        SyncMode::SendClock => {
            BpmFieldView {
                editable: true,
                external: false,
                clock_missing: false,
                tooltip: if connected {
                    format!("Tempo, sent as MIDI clock to {port}. Right-click to change sync.")
                } else {
                    format!("Tempo. MIDI clock output {port} is not available. Right-click to change sync.")
                },
            }
        }
        SyncMode::FollowClock => BpmFieldView {
            editable: false,
            external: true,
            clock_missing: !(connected && receiving),
            tooltip: if !connected {
                format!("Following MIDI clock from {port}, which is not available. Right-click to change sync.")
            } else if receiving {
                format!("Tempo measured from the MIDI clock on {port}. Right-click to change sync.")
            } else {
                format!("Following MIDI clock from {port}: no clock arriving. Right-click to change sync.")
            },
        },
    }
}

/// How often a missing port is looked for again.
const RECONNECT_INTERVAL_SECS: f64 = 1.0;

/// The GUI thread's sync state: the settings plus whichever connection
/// the mode needs.
pub(crate) struct MidiSync {
    settings: MidiSyncSettings,
    follow: Option<follow::FollowConnection>,
    sender: Option<sender::ClockSender>,
    pub(crate) gate: TempoGate,
    /// The phase lock and what it knows of the clock's reference position.
    pub(crate) phase: FollowPhase,
    /// The clock-lost note was already shown for the current loss.
    pub(crate) loss_reported: bool,
    last_connect_attempt: f64,
    /// The last connect error, shown once rather than every retry.
    last_error: Option<String>,
}

impl MidiSync {
    pub(crate) fn new(settings: MidiSyncSettings) -> Self {
        Self {
            settings,
            follow: None,
            sender: None,
            gate: TempoGate::default(),
            phase: FollowPhase::default(),
            loss_reported: false,
            last_connect_attempt: f64::NEG_INFINITY,
            last_error: None,
        }
    }

    pub(crate) fn settings(&self) -> &MidiSyncSettings {
        &self.settings
    }

    /// Sets the current mode's offset (a no-op in Internal) and hands a Send offset to the
    /// callback; `save_settings` writes it once the edit rests.
    pub(crate) fn set_offset_ms(&mut self, ms: f32, audio: Option<&crate::audio::AudioEngine>) {
        let ms = sanitize_offset_ms(ms);
        match self.settings.mode {
            SyncMode::Internal => {}
            SyncMode::FollowClock => self.settings.follow_offset_ms = ms,
            SyncMode::SendClock => {
                self.settings.send_offset_ms = ms;
                if let Some(audio) = audio {
                    audio.set_midi_clock_out_offset_ns(offset_ns(ms));
                }
            }
        }
    }

    pub(crate) fn save_settings(&self) {
        let _ = crate::settings::save_midi_sync(&self.settings);
    }

    /// The follow connection's shared state, while following and
    /// connected.
    pub(crate) fn follow_shared(&self) -> Option<std::sync::Arc<FollowShared>> {
        self.follow.as_ref().map(|f| f.shared.clone())
    }

    pub(crate) fn is_connected(&self) -> bool {
        self.follow.is_some() || self.sender.is_some()
    }

    /// Switches to `choice`, saves it and connects; returns a message
    /// for the status bar if the port can't be opened.
    pub(crate) fn choose(
        &mut self,
        choice: SyncChoice,
        now_secs: f64,
        ctx: &egui::Context,
        audio: Option<&crate::audio::AudioEngine>,
    ) -> Option<String> {
        self.disconnect(audio);
        self.settings = self.settings.with_choice(choice);
        self.gate = TempoGate::default();
        self.loss_reported = false;
        let _ = crate::settings::save_midi_sync(&self.settings);
        self.last_connect_attempt = f64::NEG_INFINITY;
        self.last_error = None;
        self.keep_connected(now_secs, ctx, audio)
    }

    /// Once a frame: while the chosen port is missing (not there at
    /// start-up, unplugged), looks for it again once a second; drops a
    /// connection whose port vanished. Returns a message the first time
    /// a connect fails.
    pub(crate) fn keep_connected(
        &mut self,
        now_secs: f64,
        ctx: &egui::Context,
        audio: Option<&crate::audio::AudioEngine>,
    ) -> Option<String> {
        if self.settings.mode == SyncMode::Internal
            || now_secs - self.last_connect_attempt < RECONNECT_INTERVAL_SECS
        {
            return None;
        }
        self.last_connect_attempt = now_secs;
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(RECONNECT_INTERVAL_SECS));
        let port = self.settings.active_port()?.clone();
        let present = crate::midi::resolve_port(self.settings.mode.direction(), &port).is_ok();
        let label = port.short_label();
        if self.is_connected() {
            if !present {
                self.disconnect(audio);
                return self.report_once(format!("MIDI clock port {label} disappeared."));
            }
            // The next pass connects again; the message shows once while it keeps failing.
            if self
                .sender
                .as_ref()
                .is_some_and(sender::ClockSender::has_stopped)
            {
                self.disconnect(audio);
                return self.report_once("MIDI clock output stopped.".to_string());
            }
            return None;
        }
        if !present {
            return self.report_once(format!(
                "MIDI clock port {label} not found; it connects once it appears."
            ));
        }
        match self.connect(ctx, audio) {
            Ok(()) => {
                self.last_error = None;
                None
            }
            Err(e) => self.report_once(e),
        }
    }

    /// `message`, unless it is the one reported last (a retry failing the
    /// same way again stays quiet).
    fn report_once(&mut self, message: String) -> Option<String> {
        if self.last_error.as_ref() == Some(&message) {
            return None;
        }
        self.last_error = Some(message.clone());
        Some(message)
    }

    fn connect(
        &mut self,
        ctx: &egui::Context,
        audio: Option<&crate::audio::AudioEngine>,
    ) -> Result<(), String> {
        let Some(port) = self.settings.active_port().cloned() else {
            return Ok(());
        };
        match self.settings.mode {
            SyncMode::Internal => Ok(()),
            SyncMode::FollowClock => {
                self.follow = Some(
                    follow::FollowConnection::connect(&port, ctx)
                        .map_err(|e| format!("Follow MIDI clock: {e}"))?,
                );
                Ok(())
            }
            SyncMode::SendClock => {
                let audio = audio.ok_or("Send MIDI clock: no audio device.")?;
                self.sender = Some(
                    sender::ClockSender::start(&port, audio.midi_clock_out_queue())
                        .map_err(|e| format!("Send MIDI clock: {e}"))?,
                );
                // Only once the sender drains the queue, so nothing piles
                // up in it meanwhile.
                audio.set_midi_clock_out_offset_ns(offset_ns(self.settings.send_offset_ms));
                audio.set_midi_clock_out_enabled(true);
                Ok(())
            }
        }
    }

    fn disconnect(&mut self, audio: Option<&crate::audio::AudioEngine>) {
        // The callback stops queueing before the sender goes (which sends
        // a final Stop if the receiver was running).
        if let Some(audio) = audio {
            audio.set_midi_clock_out_enabled(false);
        }
        self.sender = None;
        self.follow = None;
        // A new connection counts its references from 0 again.
        self.phase = FollowPhase::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::StoredId;

    fn s(mode: SyncMode, follow: Option<&str>, send: Option<&str>) -> MidiSyncSettings {
        MidiSyncSettings {
            mode,
            follow_port: follow.map(DeviceId::new),
            send_port: send.map(DeviceId::new),
            ..Default::default()
        }
    }

    #[test]
    fn the_offset_field_is_labelled_per_mode_and_absent_in_internal() {
        assert_eq!(offset_field_text(SyncMode::Internal), None);
        assert_eq!(
            offset_field_text(SyncMode::SendClock).unwrap().0,
            "Send offset"
        );
        assert_eq!(
            offset_field_text(SyncMode::FollowClock).unwrap().0,
            "Follow offset"
        );
        let mut both = MidiSyncSettings {
            send_offset_ms: 3.0,
            follow_offset_ms: -4.0,
            ..Default::default()
        };
        assert_eq!(both.offset_ms(), None);
        both.mode = SyncMode::SendClock;
        assert_eq!(both.offset_ms(), Some(3.0));
        both.mode = SyncMode::FollowClock;
        assert_eq!(both.offset_ms(), Some(-4.0));
    }

    #[test]
    fn an_offset_is_clamped_and_read_as_a_percent_of_a_sixteenth() {
        assert_eq!(sanitize_offset_ms(500.0), 100.0);
        assert_eq!(sanitize_offset_ms(f32::NAN), 0.0);
        assert_eq!(offset_ns(-5.0), -5_000_000);
        // 120 BPM: a sixteenth is 125 ms.
        assert!((offset_percent_of_sixteenth(12.5, 120.0) - 10.0).abs() < 1e-3);
        assert!((offset_percent_of_sixteenth(-25.0, 120.0) + 20.0).abs() < 1e-3);
    }

    #[test]
    fn menu_choices_switch_mode_and_remember_each_port() {
        let start = MidiSyncSettings::default();
        assert_eq!(start.mode, SyncMode::Internal);
        let following = start.with_choice(SyncChoice::Follow(DeviceId::new("Through")));
        assert_eq!(following, s(SyncMode::FollowClock, Some("Through"), None));
        assert_eq!(following.active_port(), Some(&DeviceId::new("Through")));
        let sending = following.with_choice(SyncChoice::Send(DeviceId::new("M4")));
        assert_eq!(sending, s(SyncMode::SendClock, Some("Through"), Some("M4")));
        assert_eq!(sending.active_port(), Some(&DeviceId::new("M4")));
        let internal = sending.with_choice(SyncChoice::Internal);
        assert_eq!(internal, s(SyncMode::Internal, Some("Through"), Some("M4")));
        assert_eq!(internal.active_port(), None);
    }

    #[test]
    fn mode_ids_round_trip_and_an_unknown_one_names_nothing() {
        for &mode in SyncMode::ALL {
            assert_eq!(SyncMode::from_id(mode.id()), Some(mode));
        }
        assert_eq!(SyncMode::from_id("link"), None);
    }

    #[test]
    fn the_bpm_field_is_read_only_and_marked_only_while_following() {
        let internal = bpm_field_view(&MidiSyncSettings::default(), false, false);
        assert!(internal.editable && !internal.external);

        let sending = bpm_field_view(&s(SyncMode::SendClock, None, Some("M4")), true, false);
        assert!(sending.editable && !sending.external);
        assert!(sending.tooltip.contains("M4"));

        let following = s(SyncMode::FollowClock, Some("Through"), None);
        let live = bpm_field_view(&following, true, true);
        assert!(!live.editable && live.external && !live.clock_missing);
        assert!(live.tooltip.contains("measured"));
        let silent = bpm_field_view(&following, true, false);
        assert!(silent.clock_missing);
        assert!(silent.tooltip.contains("no clock"));
        let unplugged = bpm_field_view(&following, false, false);
        assert!(unplugged.clock_missing);
        assert!(unplugged.tooltip.contains("not available"));
    }

    #[test]
    fn the_clock_counts_as_lost_after_half_a_second() {
        let t = 10_000_000_000;
        assert!(!clock_lost(0, t), "never received: not lost");
        assert!(!clock_lost(t - 400_000_000, t));
        assert!(clock_lost(t - 600_000_000, t));
    }

    #[test]
    fn song_position_converts_to_beats() {
        assert_eq!(spp_to_beats(0), 0.0);
        assert_eq!(spp_to_beats(4), 1.0);
        assert_eq!(spp_to_beats(130), 32.5);
        assert_eq!(
            clock_out::sixteenths_at_or_before(spp_to_beats(130) as f64),
            130
        );
    }
}

/// Against real ALSA MIDI ports, so `#[ignore]`d; run by hand with
/// `cargo test --release live_midi_clock -- --ignored --nocapture`.
#[cfg(test)]
mod live_midi_clock_tests {
    use super::clock_out::{ClockMessage, ClockOutQueue};
    use super::*;
    use crate::lock::LockIgnorePoison;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    fn port_containing(direction: Direction, needle: &str) -> (DeviceId, String) {
        crate::midi::ports(direction)
            .into_iter()
            .find(|(_, name)| name.contains(needle))
            .unwrap_or_else(|| panic!("no MIDI port containing {needle:?}"))
    }

    /// Queues Start and `ticks` clock ticks at `bpm`, the first due
    /// `lead_ns` from now; returns each tick's due time.
    fn queue_clock(queue: &ClockOutQueue, bpm: f64, ticks: usize, lead_ns: u64) -> Vec<u64> {
        let start = crate::live_events::now_ns() + lead_ns;
        let period = 60e9 / bpm / 24.0;
        queue.push(start, ClockMessage::Start);
        (0..ticks)
            .map(|k| {
                let due = start + (k as f64 * period) as u64;
                queue.push(due, ClockMessage::Tick);
                due
            })
            .collect()
    }

    /// Sender -> "Midi Through" -> follow connection: the measured tempo
    /// and Start arrive, and the send jitter (arrival on a plain midir
    /// input against each tick's due time) is printed.
    #[test]
    #[ignore]
    fn live_midi_clock_round_trip_through_midi_through() {
        let (out_id, _) = port_containing(Direction::Output, "Midi Through");
        let (in_id, in_name) = port_containing(Direction::Input, "Midi Through");
        let ctx = egui::Context::default();
        let follow = follow::FollowConnection::connect(&in_id, &ctx).unwrap();

        let arrivals = Arc::new(Mutex::new(Vec::new()));
        let recorder = midir::MidiInput::new(&crate::midi::own_client_name("probe")).unwrap();
        let port = recorder
            .ports()
            .into_iter()
            .find(|p| recorder.port_name(p).is_ok_and(|n| n == in_name))
            .unwrap();
        let sink = arrivals.clone();
        let _probe = recorder
            .connect(
                &port,
                "probe",
                move |_, message, _| {
                    if message == [0xF8] {
                        sink.lock_ignore_poison().push(crate::live_events::now_ns());
                    }
                },
                (),
            )
            .unwrap();

        let queue = Arc::new(ClockOutQueue::new());
        let sender = sender::ClockSender::start(&out_id, queue.clone()).unwrap();
        let dues = queue_clock(&queue, 125.0, 24 * 8, 50_000_000);
        std::thread::sleep(Duration::from_millis(50 + 8 * 480 + 200));
        drop(sender);
        std::thread::sleep(Duration::from_millis(50));

        let bpm = follow.shared.measured_bpm().unwrap();
        println!("measured {bpm:.3} BPM (sent 125)");
        assert!((bpm - 125.0).abs() < 0.05, "{bpm}");
        let commands = follow.shared.take_commands();
        assert!(matches!(
            commands.first(),
            Some(FollowCommand::Start { .. })
        ));
        assert_eq!(commands.last(), Some(&FollowCommand::Stop), "Stop on drop");

        let arrivals = arrivals.lock_ignore_poison().clone();
        assert_eq!(arrivals.len(), dues.len());
        let mut late_us: Vec<f64> = arrivals
            .iter()
            .zip(&dues)
            .map(|(a, d)| (*a as f64 - *d as f64) / 1000.0)
            .collect();
        late_us.sort_by(f64::total_cmp);
        let pick = |q: f64| late_us[((late_us.len() - 1) as f64 * q) as usize];
        println!(
            "arrival minus due (µs, sender + ALSA + probe thread): \
             min {:.0}, median {:.0}, p99 {:.0}, max {:.0}",
            late_us[0],
            pick(0.5),
            pick(0.99),
            late_us[late_us.len() - 1]
        );
        assert!(late_us[0] > -100.0, "nothing goes out early");
    }

    /// A clock source for trying "Follow MIDI clock" by hand: Start, then
    /// `SLIMPHONIC_CLOCK_BPM` (default 120) for `SLIMPHONIC_CLOCK_SECS`
    /// (default 20) seconds, then Stop, to the output port whose name
    /// contains `SLIMPHONIC_CLOCK_PORT` (default "Midi Through").
    #[test]
    #[ignore]
    fn live_midi_clock_source_for_manual_testing() {
        let env = |name: &str, default: &str| std::env::var(name).unwrap_or(default.to_string());
        let needle = env("SLIMPHONIC_CLOCK_PORT", "Midi Through");
        let bpm: f64 = env("SLIMPHONIC_CLOCK_BPM", "120").parse().unwrap();
        let secs: f64 = env("SLIMPHONIC_CLOCK_SECS", "20").parse().unwrap();
        let (port, _) = port_containing(Direction::Output, &needle);
        let queue = Arc::new(ClockOutQueue::new());
        let sender = sender::ClockSender::start(&port, queue.clone()).unwrap();
        println!(
            "sending {bpm} BPM clock to {} for {secs} s",
            port.short_label()
        );
        // Queued a second ahead at a time: the ring holds 1024 messages.
        let period_ns = 60e9 / bpm / 24.0;
        let start = crate::live_events::now_ns() + 100_000_000;
        queue.push(start, ClockMessage::Start);
        let total = (secs * 1e9 / period_ns) as u64;
        let mut k = 0;
        while k < total {
            let horizon = crate::live_events::now_ns() + 1_000_000_000;
            while k < total && start + (k as f64 * period_ns) as u64 <= horizon {
                queue.push(start + (k as f64 * period_ns) as u64, ClockMessage::Tick);
                k += 1;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        std::thread::sleep(Duration::from_millis(1_200));
        drop(sender); // sends Stop
    }
}
