//! What the hardware Buses (`app_bus_hardware.rs`) keep running between frames: the
//! extra-output slots of the Audio Output Buses, a note sender per MIDI Output Bus, and the
//! picture of the Buses' hardware last published to the engine.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use crate::app_bus_hardware::BusHardware;
use crate::audio_backend::ExtraOutput;
use crate::midi::note_sender::{NoteOutQueue, NoteSender};
use crate::midi::DeviceId;

/// A MIDI Output Bus's running port.
pub(crate) struct MidiOutRun {
    pub(crate) port: DeviceId,
    pub(crate) queue: Arc<NoteOutQueue>,
    /// Dropping it releases the notes still down and joins the thread.
    pub(crate) _sender: NoteSender,
}

/// The MIDI output ports as last listed.
#[derive(Default)]
pub(crate) struct MidiPortCache {
    /// `ui_time` of the listing.
    pub(crate) at: f64,
    pub(crate) ports: Option<Vec<(DeviceId, String)>>,
}

pub(crate) struct HardwareBuses {
    /// The left and right extra-output slots of each Audio Output Bus, by track id, kept as
    /// long as the Bus stays one so its ports keep their names.
    pub(crate) slots: BTreeMap<u64, [u32; 2]>,
    /// The next slot id to hand out; never reused, so a stale slot never meets a new Bus.
    pub(crate) next_slot: u32,
    /// Every Bus's hardware as last published; a change makes the next frame publish again.
    pub(crate) published: Vec<(u64, BusHardware)>,
    /// Each hardware rope as last published (`app_bus_hardware::returns_picture`).
    pub(crate) returns: Vec<(u64, u64, u32, bool)>,
    /// The extra outputs last asked of the stream.
    pub(crate) outputs: Vec<ExtraOutput>,
    /// One note sender per MIDI Output Bus with a port, by track id.
    pub(crate) midi_runs: BTreeMap<u64, MidiOutRun>,
    /// The MIDI output ports as last listed: listing opens a MIDI client, so
    /// the Bus window asks at most every couple of seconds, not every frame.
    pub(crate) midi_ports: Mutex<MidiPortCache>,
}

impl HardwareBuses {
    pub(crate) fn new() -> Self {
        Self {
            slots: BTreeMap::new(),
            next_slot: 0,
            published: Vec::new(),
            returns: Vec::new(),
            outputs: Vec::new(),
            midi_runs: BTreeMap::new(),
            midi_ports: Mutex::default(),
        }
    }
}
