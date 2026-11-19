//! "Follow MIDI clock": a midir input connection of its own (the clock
//! port can differ from the note-input port, and ALSA lets both listen to
//! the same port anyway), whose callback measures the tempo and queues
//! transport commands for the GUI thread. The GUI applies them through
//! the same paths as the Top menu's own transport, never the MIDI thread
//! (`SlimphonicApp::poll_midi_sync`).

use std::sync::atomic::{fence, AtomicU64, Ordering};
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

/// Which tick the clock is at, as one consistent reading: how many ticks arrived since the
/// latest Start, Continue or Song Position (`epoch` counts those), and when the latest one
/// did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TickStamp {
    pub(crate) epoch: u64,
    pub(crate) ticks: u64,
    pub(crate) at_ns: u64,
}

/// A [`TickStamp`] behind a seqlock: the MIDI thread is the only writer, the GUI reads without
/// a lock and retries (or gives up for this frame) while a write is in flight.
#[derive(Default)]
struct TickCell {
    seq: AtomicU64,
    epoch: AtomicU64,
    ticks: AtomicU64,
    at_ns: AtomicU64,
}

impl TickCell {
    /// Writer only.
    fn write(&self, stamp: TickStamp) {
        let seq = self.seq.load(Ordering::Relaxed);
        self.seq.store(seq + 1, Ordering::Relaxed);
        fence(Ordering::Release);
        self.epoch.store(stamp.epoch, Ordering::Relaxed);
        self.ticks.store(stamp.ticks, Ordering::Relaxed);
        self.at_ns.store(stamp.at_ns, Ordering::Relaxed);
        self.seq.store(seq + 2, Ordering::Release);
    }

    /// What the writer wrote last; the writer's own read, never in flight.
    fn written(&self) -> TickStamp {
        TickStamp {
            epoch: self.epoch.load(Ordering::Relaxed),
            ticks: self.ticks.load(Ordering::Relaxed),
            at_ns: self.at_ns.load(Ordering::Relaxed),
        }
    }

    /// The latest stamp as it was written, `None` if a write kept it from settling.
    fn read(&self) -> Option<TickStamp> {
        for _ in 0..8 {
            let before = self.seq.load(Ordering::Acquire);
            if before & 1 == 1 {
                continue;
            }
            let stamp = self.written();
            fence(Ordering::Acquire);
            if self.seq.load(Ordering::Relaxed) == before {
                return Some(stamp);
            }
        }
        None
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
    /// The tick count since the latest reference, with the arrival time of the latest tick.
    ticks: TickCell,
    /// Transport commands in arrival order; the GUI drains them. Only the
    /// MIDI and GUI threads touch this lock.
    pub(crate) commands: Mutex<Vec<FollowCommand>>,
}

impl FollowShared {
    pub(crate) fn take_commands(&self) -> Vec<FollowCommand> {
        std::mem::take(&mut *self.commands.lock_ignore_poison())
    }

    /// Where the clock is: `None` until a tick arrived after the latest reference command.
    /// The GUI knows each reference's position (Start 0, Song Position its own, Continue the
    /// playhead it resumed from) and trusts the stamp only when `epoch` is the number of
    /// references it applied: the MIDI thread's count and the command queue are not read
    /// at one instant.
    pub(crate) fn tick_stamp(&self) -> Option<TickStamp> {
        self.ticks.read().filter(|stamp| stamp.ticks > 0)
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
            let previous = shared.ticks.written();
            shared.ticks.write(TickStamp {
                ticks: previous.ticks + 1,
                at_ns: now_ns,
                ..previous
            });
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
            if !matches!(command, FollowCommand::Stop) {
                shared.ticks.write(TickStamp {
                    epoch: shared.ticks.written().epoch + 1,
                    ticks: 0,
                    at_ns: 0,
                });
            }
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

    #[test]
    fn ticks_count_from_the_latest_reference_and_each_reference_bumps_the_epoch() {
        let mut estimator = TempoEstimator::new();
        let shared = FollowShared::default();
        let mut tick = |at: u64| handle_clock_message(&mut estimator, &shared, at, at, &[0xF8]);
        tick(1_000);
        let first = shared.tick_stamp().unwrap();
        assert_eq!((first.epoch, first.ticks, first.at_ns), (0, 1, 1_000));
        tick(2_000);
        assert_eq!(shared.tick_stamp().unwrap().ticks, 2);
        for message in [&[0xFA][..], &[0xF2, 8, 0], &[0xFB]] {
            handle_clock_message(&mut estimator, &shared, 0, 0, message);
        }
        assert_eq!(shared.tick_stamp(), None, "no tick since the reference yet");
        let mut tick = |at: u64| handle_clock_message(&mut estimator, &shared, at, at, &[0xF8]);
        tick(3_000);
        let after = shared.tick_stamp().unwrap();
        assert_eq!((after.epoch, after.ticks, after.at_ns), (3, 1, 3_000));
        handle_clock_message(&mut estimator, &shared, 0, 0, &[0xFC]);
        assert_eq!(
            shared.tick_stamp().unwrap().epoch,
            3,
            "a Stop is no reference"
        );
    }

    /// A reader racing the writer never sees the count of one tick with the time of another.
    #[test]
    fn the_tick_pair_is_read_consistently_while_the_writer_runs() {
        let shared = Arc::new(FollowShared::default());
        let writer = {
            let shared = shared.clone();
            std::thread::spawn(move || {
                let mut estimator = TempoEstimator::new();
                for i in 1..=200_000u64 {
                    // The arrival time is always 10 x the count.
                    handle_clock_message(&mut estimator, &shared, i, i * 10, &[0xF8]);
                }
            })
        };
        let mut reads = 0;
        while !writer.is_finished() {
            if let Some(stamp) = shared.tick_stamp() {
                assert_eq!(stamp.at_ns, stamp.ticks * 10);
                reads += 1;
            }
        }
        writer.join().unwrap();
        assert!(reads > 0);
    }
}
