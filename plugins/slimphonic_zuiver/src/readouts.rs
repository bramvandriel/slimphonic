//! `com.slimphonic.zuiver.readouts`: what the panel draws from the audio thread, polled by
//! the host after `process`. The id and the structs are `clap_abi`'s.
//!
//! The pitch heard and the one it is moved to (both for the audio heard now), and the MIDI
//! fields (the held and latched sets, the lingering shares), are filled once per block.

use crate::midi_targets::MidiReadout;
use clap_abi::{AtomicF32, ClapZuiverReadouts};
use std::sync::atomic::{AtomicU32, AtomicU8, Ordering};

/// The audio thread's side: plain atomics, the newest values.
pub struct Readouts {
    heard_hz: AtomicF32,
    output_hz: AtomicF32,
    voiced: AtomicU32,
    held: AtomicU32,
    latched: AtomicU32,
    lingering: [AtomicU8; 12],
}

impl Readouts {
    pub fn new() -> Self {
        Self {
            heard_hz: AtomicF32::new(0.0),
            output_hz: AtomicF32::new(0.0),
            voiced: AtomicU32::new(0),
            held: AtomicU32::new(0),
            latched: AtomicU32::new(0),
            lingering: std::array::from_fn(|_| AtomicU8::new(0)),
        }
    }

    pub fn publish(&self, heard_hz: f32, output_hz: f32, voiced: bool) {
        self.heard_hz.set(heard_hz);
        self.output_hz.set(output_hz);
        self.voiced.store(voiced as u32, Ordering::Relaxed);
    }

    /// The MIDI sets and linger shares (a share is 0..=255 of the Linger time left).
    pub fn publish_midi(&self, midi: &MidiReadout) {
        self.held.store(u32::from(midi.held), Ordering::Relaxed);
        self.latched
            .store(u32::from(midi.latched), Ordering::Relaxed);
        for (cell, share) in self.lingering.iter().zip(midi.lingering) {
            cell.store(
                (share * 255.0).ceil().clamp(0.0, 255.0) as u8,
                Ordering::Relaxed,
            );
        }
    }

    pub fn fill(&self, out: &mut ClapZuiverReadouts) {
        out.voiced = self.voiced.load(Ordering::Relaxed);
        out.heard_hz = self.heard_hz.get();
        out.output_hz = self.output_hz.get();
        out.held = self.held.load(Ordering::Relaxed);
        out.latched = self.latched.load(Ordering::Relaxed);
        for (o, cell) in out.lingering.iter_mut().zip(&self.lingering) {
            *o = cell.load(Ordering::Relaxed);
        }
    }
}
