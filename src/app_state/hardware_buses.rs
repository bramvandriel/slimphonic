//! What the hardware Buses (`app_bus_hardware.rs`) keep running between frames: the
//! extra-output slots of the Audio Output Buses, a note sender per MIDI Output Bus, and the
//! picture of the Buses' hardware last published to the engine.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};

use crate::app_bus_hardware::{BusHardware, PortGroup};
use crate::audio::Ping;
use crate::audio_backend::ExtraOutput;
use crate::audio_input::InputCapture;
use crate::midi::note_sender::{NoteOutQueue, NoteSender};
use crate::midi::DeviceId;

/// A MIDI Output Bus's running port.
pub(crate) struct MidiOutRun {
    pub(crate) port: DeviceId,
    pub(crate) queue: Arc<NoteOutQueue>,
    /// Dropping it releases the notes still down and joins the thread.
    pub(crate) sender: NoteSender,
}

/// The MIDI output ports as last listed.
#[derive(Default)]
pub(crate) struct MidiPortCache {
    /// `ui_time` of the listing.
    pub(crate) at: f64,
    pub(crate) ports: Option<Vec<(DeviceId, String)>>,
}

/// The audio output ports as last listed (`AudioStream::outputs`, which under JACK may open a
/// probe client).
#[derive(Default)]
pub(crate) struct AudioPortCache {
    /// `ui_time` of the listing.
    pub(crate) at: f64,
    pub(crate) ports: Option<Vec<PortGroup>>,
}

/// What a running latency measurement listens with.
pub(crate) enum Listening {
    /// A take on the Input Bus's capture, cut from `start_frame` of the device's clock.
    Audio {
        capture: Arc<dyn InputCapture>,
        start_frame: u64,
        /// Frames of the device's clock the take must cover before it is ended.
        take_frames: u64,
        channels: usize,
        click: Vec<f32>,
        /// How the take's audio is read: by the click's peak or by a note's onset.
        count: crate::hardware_latency::Count,
    },
    /// The MIDI thread's note-on tap, on this device index.
    Midi,
    /// The worker is reading the take; the replies (ms) come back here.
    Reading(Receiver<crate::hardware_latency::Replies>),
}

/// The one latency measurement that may run (`app_bus_hardware::start_latency_measurement`).
pub(crate) struct Measurement {
    pub(crate) input_bus: u64,
    pub(crate) output_bus: u64,
    pub(crate) ping: Arc<Ping>,
    /// Pings still to leave, for the button.
    pub(crate) countdown: u8,
    /// The Input Bus's port, named when nothing comes back.
    pub(crate) port: String,
    /// The input runs on a clock of its own, so the result is only close.
    pub(crate) approximate: bool,
    pub(crate) listening: Listening,
    /// How the reply is counted, for the Status line's wording.
    pub(crate) count: crate::hardware_latency::Count,
    /// The Output Bus's MIDI channel (1-based), for `SLIMPHONIC_LATENCY_DEBUG`.
    pub(crate) midi_channel: Option<u8>,
}

pub(crate) struct HardwareBuses {
    /// The measurement running now, if any.
    pub(crate) measurement: Option<Measurement>,
    /// The left and right extra-output slots of each Audio Output Bus, by track id, kept as
    /// long as the Bus stays one so its ports keep their names.
    pub(crate) slots: BTreeMap<u64, [u32; 2]>,
    /// The next slot id to hand out; never reused, so a stale slot never meets a new Bus.
    pub(crate) next_slot: u32,
    /// Every Bus's hardware as last published; a change makes the next frame publish again.
    pub(crate) published: Vec<(u64, String, BusHardware)>,
    /// Each hardware rope as last published (`app_bus_hardware::returns_picture`).
    pub(crate) returns: Vec<(u64, u64, u32, bool)>,
    /// The extra outputs last asked of the stream.
    pub(crate) outputs: Vec<ExtraOutput>,
    /// The MIDI Output Buses that were silent (themselves or a source roped into them) last
    /// frame: a Bus turning silent releases the notes its port holds.
    pub(crate) silent_midi: BTreeSet<u64>,
    /// One note sender per MIDI Output Bus with a port, by track id.
    pub(crate) midi_runs: BTreeMap<u64, MidiOutRun>,
    /// The MIDI output ports as last listed: listing opens a MIDI client, so
    /// the Bus window asks at most every couple of seconds, not every frame.
    pub(crate) midi_ports: Mutex<MidiPortCache>,
    /// The audio output ports as last listed, on the same terms.
    pub(crate) audio_ports: Mutex<AudioPortCache>,
    /// Whether each hardware Bus's port was there at the last presence check, by track id.
    pub(crate) presence: Vec<(u64, bool)>,
    /// `ui_time` of that check: a device coming back or going is looked for every couple of
    /// seconds, and republishes what the engine was given.
    pub(crate) presence_at: f64,
    /// The Bus whose window was open at the last frame.
    window_open: Option<u64>,
}

impl HardwareBuses {
    /// Given the Bus whose window is open this frame, the Bus whose window was open the frame
    /// before and is not now.
    pub(crate) fn window_closed(&mut self, open: Option<u64>) -> Option<u64> {
        let before = std::mem::replace(&mut self.window_open, open);
        before.filter(|&was| Some(was) != open)
    }

    pub(crate) fn new() -> Self {
        Self {
            measurement: None,
            slots: BTreeMap::new(),
            next_slot: 0,
            published: Vec::new(),
            returns: Vec::new(),
            outputs: Vec::new(),
            silent_midi: BTreeSet::new(),
            midi_runs: BTreeMap::new(),
            midi_ports: Mutex::default(),
            audio_ports: Mutex::default(),
            presence: Vec::new(),
            presence_at: f64::NEG_INFINITY,
            window_open: None,
        }
    }
}
