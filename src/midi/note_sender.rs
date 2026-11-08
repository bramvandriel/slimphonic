//! MIDI out: notes, controllers and program changes leave through a chosen
//! output port, named by its stable `DeviceId` (it survives a replug on
//! another ALSA client number). The shape is the clock's: the audio
//! callback pushes `(due_ns, NoteMessage)` into a fixed ring (`NoteOutQueue`,
//! wait-free, drops counted) and a thread, `midi-note-out`, sends each when
//! due (`midi_sync::sender`). Stopping the sender releases every note still
//! down, so nothing hangs on the instrument at the far end.

use std::sync::Arc;

use super::DeviceId;
use crate::midi_sync::clock_out::{Held, OutMessage, OutQueue};
use crate::midi_sync::sender::{connect_output, MidiSink, SenderThread};

/// What the audio callback hands the sender; one to three wire bytes.
/// Channels are 0-based (0..=15), keys, velocities and values 0..=127.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NoteMessage {
    NoteOn {
        channel: u8,
        key: u8,
        velocity: u8,
    },
    NoteOff {
        channel: u8,
        key: u8,
        velocity: u8,
    },
    ControlChange {
        channel: u8,
        controller: u8,
        value: u8,
    },
    #[cfg_attr(not(test), allow(dead_code))] // nothing sends a program change yet
    ProgramChange {
        channel: u8,
        program: u8,
    },
    /// 14-bit, 8192 is the centre.
    PitchBend {
        channel: u8,
        value: u16,
    },
}

impl OutMessage for NoteMessage {
    const FILLER: Self = Self::NoteOff {
        channel: 0,
        key: 0,
        velocity: 0,
    };
    type Held = HeldNotes;

    fn bytes(self) -> ([u8; 3], usize) {
        match self {
            Self::NoteOn {
                channel,
                key,
                velocity,
            } => ([0x90 | (channel & 0x0F), key & 0x7F, velocity & 0x7F], 3),
            Self::NoteOff {
                channel,
                key,
                velocity,
            } => ([0x80 | (channel & 0x0F), key & 0x7F, velocity & 0x7F], 3),
            Self::ControlChange {
                channel,
                controller,
                value,
            } => (
                [0xB0 | (channel & 0x0F), controller & 0x7F, value & 0x7F],
                3,
            ),
            Self::ProgramChange { channel, program } => {
                ([0xC0 | (channel & 0x0F), program & 0x7F, 0], 2)
            }
            Self::PitchBend { channel, value } => (
                [
                    0xE0 | (channel & 0x0F),
                    (value & 0x7F) as u8,
                    ((value >> 7) & 0x7F) as u8,
                ],
                3,
            ),
        }
    }
}

/// The ring from the audio callback to the sender thread.
pub(crate) type NoteOutQueue = OutQueue<NoteMessage>;

/// The notes the far end is sounding, one bit per key per channel.
#[derive(Default)]
pub(crate) struct HeldNotes([u128; 16]);

impl Held<NoteMessage> for HeldNotes {
    fn observe(&mut self, message: NoteMessage) {
        match message {
            // A note-on with velocity 0 is a note-off on the wire.
            NoteMessage::NoteOn {
                channel,
                key,
                velocity,
            } if velocity > 0 => {
                self.0[usize::from(channel & 0x0F)] |= 1u128 << (key & 0x7F);
            }
            NoteMessage::NoteOn { channel, key, .. }
            | NoteMessage::NoteOff { channel, key, .. } => {
                self.0[usize::from(channel & 0x0F)] &= !(1u128 << (key & 0x7F));
            }
            _ => {}
        }
    }

    fn release(&mut self, emit: &mut dyn FnMut(NoteMessage)) {
        for (channel, keys) in self.0.iter_mut().enumerate() {
            for key in 0..128u8 {
                if *keys & (1u128 << key) != 0 {
                    emit(NoteMessage::NoteOff {
                        channel: channel as u8,
                        key,
                        velocity: 0,
                    });
                }
            }
            *keys = 0;
        }
    }
}

/// The running note sender; dropping it releases held notes and joins.
pub(crate) struct NoteSender {
    _thread: SenderThread,
}

impl NoteSender {
    /// Resolves `id` to its port now, connects and starts the thread.
    pub(crate) fn start(id: &DeviceId, queue: Arc<NoteOutQueue>) -> Result<Self, String> {
        let port_name = resolve_output(&super::output_ports(), id)?;
        let connection = connect_output(&port_name, "note out")?;
        Self::with_sink(connection, queue)
    }

    /// Ends the notes the far end is sounding, without stopping the sender.
    pub(crate) fn release_held(&self) {
        self._thread.release_held();
    }

    /// A sender that connects to nothing, for a test that needs a MIDI Output Bus running.
    #[cfg(test)]
    pub(crate) fn idle_for_test(queue: Arc<NoteOutQueue>) -> Self {
        Self::recording_for_test(queue).0
    }

    /// `idle_for_test`'s sender with the bytes it sends kept.
    #[cfg(test)]
    pub(crate) fn recording_for_test(
        queue: Arc<NoteOutQueue>,
    ) -> (Self, Arc<std::sync::Mutex<Vec<Vec<u8>>>>) {
        struct Recording(Arc<std::sync::Mutex<Vec<Vec<u8>>>>);
        impl MidiSink for Recording {
            fn send(&mut self, bytes: &[u8]) {
                self.0.lock().unwrap().push(bytes.to_vec());
            }
        }
        let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sender = Self::with_sink(Recording(sent.clone()), queue).expect("a thread");
        (sender, sent)
    }

    fn with_sink(
        sink: impl MidiSink + Send + 'static,
        queue: Arc<NoteOutQueue>,
    ) -> Result<Self, String> {
        Ok(Self {
            _thread: SenderThread::spawn("midi-note-out", sink, queue)?,
        })
    }
}

/// The current port name of output `id`, or an error naming its label.
fn resolve_output(ports: &[(DeviceId, String)], id: &DeviceId) -> Result<String, String> {
    ports
        .iter()
        .find(|(port_id, _)| port_id == id)
        .map(|(_, name)| name.clone())
        .ok_or_else(|| format!("MIDI output '{}' not found", id.short_label()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::midi_sync::sender::SenderSchedule;
    use std::sync::Mutex;

    #[derive(Default)]
    struct RecordingSink(Vec<Vec<u8>>);
    impl MidiSink for RecordingSink {
        fn send(&mut self, bytes: &[u8]) {
            self.0.push(bytes.to_vec());
        }
    }

    /// A sink the test can read after the thread took it.
    #[derive(Clone, Default)]
    struct SharedSink(Arc<Mutex<Vec<Vec<u8>>>>);
    impl MidiSink for SharedSink {
        fn send(&mut self, bytes: &[u8]) {
            self.0.lock().unwrap().push(bytes.to_vec());
        }
    }

    fn note_on(key: u8) -> NoteMessage {
        NoteMessage::NoteOn {
            channel: 2,
            key,
            velocity: 100,
        }
    }

    #[test]
    fn a_pitch_bend_is_three_bytes_least_significant_first() {
        let (bytes, len) = NoteMessage::PitchBend {
            channel: 5,
            value: 8192,
        }
        .bytes();
        assert_eq!((bytes, len), ([0xE5, 0x00, 0x40], 3));
        let (bytes, _) = NoteMessage::PitchBend {
            channel: 0,
            value: 16383,
        }
        .bytes();
        assert_eq!(bytes, [0xE0, 0x7F, 0x7F]);
    }

    #[test]
    fn notes_cc_and_program_change_reach_a_fake_port_in_order() {
        let queue = NoteOutQueue::new();
        // Pushed out of due order.
        queue.push(
            3_000_000,
            NoteMessage::ProgramChange {
                channel: 2,
                program: 5,
            },
        );
        queue.push(1_000_000, note_on(60));
        queue.push(
            2_000_000,
            NoteMessage::ControlChange {
                channel: 2,
                controller: 7,
                value: 90,
            },
        );
        let mut schedule = SenderSchedule::default();
        while let Some((due, message)) = queue.pop() {
            schedule.push(due, message);
        }
        let mut sink = RecordingSink::default();
        assert_eq!(schedule.send_due(0, &mut sink), Some(1_000_000));
        assert_eq!(schedule.send_due(10_000_000, &mut sink), None);
        assert_eq!(
            sink.0,
            vec![vec![0x92, 60, 100], vec![0xB2, 7, 90], vec![0xC2, 5]]
        );
    }

    #[test]
    fn the_sender_never_blocks_the_callback() {
        let queue = NoteOutQueue::new();
        let started = std::time::Instant::now();
        for i in 0..10_000u64 {
            queue.push(i, note_on((i % 128) as u8));
        }
        assert!(started.elapsed() < std::time::Duration::from_millis(500));
        assert_eq!(
            queue.dropped() as usize,
            10_000 - crate::midi_sync::clock_out::QUEUE_CAPACITY
        );
    }

    #[test]
    fn dropping_the_sender_releases_held_notes() {
        let sink = SharedSink::default();
        let queue = Arc::new(NoteOutQueue::new());
        let sender = NoteSender::with_sink(sink.clone(), queue.clone()).unwrap();
        queue.push(0, note_on(64));
        queue.push(0, note_on(67));
        queue.push(
            0,
            NoteMessage::NoteOff {
                channel: 2,
                key: 67,
                velocity: 40,
            },
        );
        drop(sender);
        let sent = sink.0.lock().unwrap().clone();
        assert_eq!(
            sent,
            vec![
                vec![0x92, 64, 100],
                vec![0x92, 67, 100],
                vec![0x82, 67, 40],
                vec![0x82, 64, 0],
            ],
            "the sounding note is released, the finished one is not repeated"
        );
    }

    #[test]
    fn muting_a_midi_output_bus_releases_held_notes() {
        let sink = SharedSink::default();
        let queue = Arc::new(NoteOutQueue::new());
        let sender = NoteSender::with_sink(sink.clone(), queue.clone()).unwrap();
        queue.push(0, note_on(64));
        let wait_for = |count: usize| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            while sink.0.lock().unwrap().len() < count && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            sink.0.lock().unwrap().clone()
        };
        assert_eq!(wait_for(1), vec![vec![0x92, 64, 100]]);
        sender.release_held();
        assert_eq!(
            wait_for(2),
            vec![vec![0x92, 64, 100], vec![0x82, 64, 0]],
            "the sounding note is ended while the sender keeps running"
        );
        // Nothing is held now: a second release sends nothing, and the sender still sends.
        sender.release_held();
        queue.push(0, note_on(67));
        assert_eq!(wait_for(3).len(), 3);
    }

    #[test]
    fn a_missing_output_is_an_error_naming_the_port() {
        let ports = vec![(
            DeviceId::new("Synth:Synth MIDI 1"),
            "Synth:Synth MIDI 1 24:0".to_string(),
        )];
        assert_eq!(
            resolve_output(&ports, &DeviceId::new("Synth:Synth MIDI 1")).unwrap(),
            "Synth:Synth MIDI 1 24:0"
        );
        let err = resolve_output(&ports, &DeviceId::new("Gone:Gone Port-0")).unwrap_err();
        assert!(err.contains("Gone Port-0"));
    }
}
