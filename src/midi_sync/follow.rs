//! "Follow MIDI clock": a midir input connection of its own (the clock
//! port can differ from the note-input port, and ALSA lets both listen to
//! the same port anyway), whose callback measures the tempo and queues
//! transport commands for the GUI thread. The GUI applies them through
//! the same paths as the Top menu's own transport, never the MIDI thread
//! (`SlimphonicApp::poll_midi_sync`).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use eframe::egui;

use super::tempo::TempoEstimator;
use crate::atomic_value::AtomicF32;
use crate::lock::LockIgnorePoison;
use crate::midi::{DeviceId, Direction};

/// A transport message from the clock master.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FollowCommand {
    /// 0xFA: play from the song start; `at_ns` is when it arrived (`live_events::now_ns`).
    Start { at_ns: u64 },
    /// 0xFB: play on from the current position; `at_ns` as for `Start`.
    Continue { at_ns: u64 },
    /// 0xFC: stop where we are.
    Stop,
    /// 0xF2: move to this many sixteenth notes from the song start.
    SongPosition(u16),
}

/// One parsed system real-time/common message this module cares about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClockInput {
    Tick,
    Command(FollowCommand),
}

/// `None` for anything that isn't clock, transport or song position
/// (notes, CCs, active sensing, ...). `at_ns` stamps Start and Continue.
pub(crate) fn parse_clock_input(message: &[u8], at_ns: u64) -> Option<ClockInput> {
    match *message {
        [0xF8, ..] => Some(ClockInput::Tick),
        [0xFA, ..] => Some(ClockInput::Command(FollowCommand::Start { at_ns })),
        [0xFB, ..] => Some(ClockInput::Command(FollowCommand::Continue { at_ns })),
        [0xFC, ..] => Some(ClockInput::Command(FollowCommand::Stop)),
        [0xF2, lsb, msb, ..] if lsb < 0x80 && msb < 0x80 => Some(ClockInput::Command(
            FollowCommand::SongPosition(((msb as u16) << 7) | lsb as u16),
        )),
        _ => None,
    }
}

/// What the MIDI thread hands the GUI thread.
#[derive(Default)]
pub(crate) struct FollowShared {
    /// The measured tempo, 0 until there is one.
    pub(crate) measured_bpm: AtomicF32,
    /// When the last clock tick arrived (`live_events::now_ns`), 0 for
    /// never.
    pub(crate) last_tick_ns: AtomicU64,
    /// Transport commands in arrival order; the GUI drains them. Only the
    /// MIDI and GUI threads touch this lock.
    pub(crate) commands: Mutex<Vec<FollowCommand>>,
}

impl FollowShared {
    pub(crate) fn take_commands(&self) -> Vec<FollowCommand> {
        std::mem::take(&mut *self.commands.lock_ignore_poison())
    }

    /// The measured tempo, if there is one yet.
    pub(crate) fn measured_bpm(&self) -> Option<f32> {
        let bpm = self.measured_bpm.get();
        (bpm > 0.0).then_some(bpm)
    }
}

/// The MIDI thread's side: feeds the estimator and the shared state.
/// Returns whether the GUI should repaint now (a command arrived, or
/// the measured tempo moved noticeably).
pub(crate) fn handle_clock_message(
    estimator: &mut TempoEstimator,
    shared: &FollowShared,
    stamp_us: u64,
    now_ns: u64,
    message: &[u8],
) -> bool {
    match parse_clock_input(message, now_ns) {
        Some(ClockInput::Tick) => {
            let was_silent = shared.last_tick_ns.swap(now_ns, Ordering::Relaxed) == 0;
            match estimator.push(stamp_us) {
                Some(bpm) => {
                    let previous = shared.measured_bpm.swap(bpm as f32);
                    was_silent || (previous - bpm as f32).abs() > 0.01
                }
                None => was_silent,
            }
        }
        Some(ClockInput::Command(command)) => {
            shared.commands.lock_ignore_poison().push(command);
            true
        }
        None => false,
    }
}

/// A live follow connection; dropping it disconnects.
pub(crate) struct FollowConnection {
    _connection: midir::MidiInputConnection<()>,
    pub(crate) shared: Arc<FollowShared>,
}

impl FollowConnection {
    pub(crate) fn connect(id: &DeviceId, ctx: &egui::Context) -> Result<Self, String> {
        let port_name = crate::midi::resolve_port(Direction::Input, id)?;
        let mut input = midir::MidiInput::new(&crate::midi::own_client_name("clock in"))
            .map_err(|e| e.to_string())?;
        // Clock, transport and song position are exactly what's wanted;
        // SysEx and active sensing are not.
        input.ignore(midir::Ignore::SysexAndActiveSense);
        let port = input
            .ports()
            .into_iter()
            .find(|p| input.port_name(p).is_ok_and(|n| n == port_name))
            .ok_or_else(|| format!("MIDI input '{}' not found", id.short_label()))?;
        let shared = Arc::new(FollowShared::default());
        let callback_shared = shared.clone();
        let ctx = ctx.clone();
        let mut estimator = TempoEstimator::new();
        let connection = input
            .connect(
                &port,
                "clock in",
                move |stamp_us, message, _| {
                    let now = crate::live_events::now_ns();
                    if handle_clock_message(
                        &mut estimator,
                        &callback_shared,
                        stamp_us,
                        now,
                        message,
                    ) {
                        ctx.request_repaint();
                    }
                },
                (),
            )
            .map_err(|e| e.to_string())?;
        Ok(Self {
            _connection: connection,
            shared,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_clock_transport_and_song_position_only() {
        assert_eq!(parse_clock_input(&[0xF8], 7), Some(ClockInput::Tick));
        assert_eq!(
            parse_clock_input(&[0xFA], 7),
            Some(ClockInput::Command(FollowCommand::Start { at_ns: 7 }))
        );
        assert_eq!(
            parse_clock_input(&[0xFB], 7),
            Some(ClockInput::Command(FollowCommand::Continue { at_ns: 7 }))
        );
        assert_eq!(
            parse_clock_input(&[0xFC], 7),
            Some(ClockInput::Command(FollowCommand::Stop))
        );
        // 200 sixteenths: LSB 0x48, MSB 0x01.
        assert_eq!(
            parse_clock_input(&[0xF2, 0x48, 0x01], 7),
            Some(ClockInput::Command(FollowCommand::SongPosition(200)))
        );
        assert_eq!(parse_clock_input(&[0xF2, 0x48], 7), None, "truncated");
        assert_eq!(parse_clock_input(&[0x90, 60, 100], 7), None);
        assert_eq!(parse_clock_input(&[0xFE], 7), None, "active sensing");
        assert_eq!(parse_clock_input(&[], 7), None);
    }

    #[test]
    fn the_midi_thread_measures_tempo_and_queues_commands() {
        let mut estimator = TempoEstimator::new();
        let shared = FollowShared::default();
        assert_eq!(shared.measured_bpm(), None);
        assert!(handle_clock_message(&mut estimator, &shared, 0, 5, &[0xFA]));
        // 125 BPM: 20 ms per tick.
        for i in 0..50u64 {
            handle_clock_message(&mut estimator, &shared, i * 20_000, 10 + i, &[0xF8]);
        }
        let bpm = shared.measured_bpm().unwrap();
        assert!((bpm - 125.0).abs() < 0.01, "{bpm}");
        assert_eq!(shared.last_tick_ns.load(Ordering::Relaxed), 59);
        assert!(!handle_clock_message(
            &mut estimator,
            &shared,
            1_000_000,
            100,
            &[0xF8]
        ));
        handle_clock_message(&mut estimator, &shared, 0, 0, &[0xF2, 8, 0]);
        handle_clock_message(&mut estimator, &shared, 0, 9, &[0xFB]);
        assert_eq!(
            shared.take_commands(),
            vec![
                FollowCommand::Start { at_ns: 5 },
                FollowCommand::SongPosition(8),
                FollowCommand::Continue { at_ns: 9 }
            ]
        );
        assert!(shared.take_commands().is_empty());
    }
}
