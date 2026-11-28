//! `com.slimphonic.zuiver.readouts`: what the panel draws from the audio thread, polled by
//! the host after `process`. Defined here until the host's side lands (U5a moves the id and
//! the structs into `crates/clap_abi`).
//!
//! Heard and target pitch, and the MIDI fields (the held and latched sets, the lingering
//! shares), are filled once per block.

use crate::midi_targets::MidiReadout;
use clap_abi::{AtomicF32, ClapPlugin};
use std::sync::atomic::{AtomicU32, AtomicU8, Ordering};

pub const CLAP_EXT_ZUIVER_READOUTS: &[u8] = b"com.slimphonic.zuiver.readouts\0";

/// The caller sets `size` to `size_of::<ClapZuiverReadouts>()` before `get`; a plugin fills
/// only a struct at least as large as its own (the pattern of the Luthier's readouts).
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct ClapZuiverReadouts {
    pub size: u32,
    /// 1 while the detector hears a voice.
    pub voiced: u32,
    /// Pitch classes held on the MIDI input, bit 0 = C.
    pub held: u32,
    /// Pitch classes latched as the target set.
    pub latched: u32,
    /// The pitch heard in Hz and the one it is pulled to; 0 while unvoiced.
    pub heard_hz: f32,
    pub target_hz: f32,
    /// How much of each pitch class's linger time is left, 0..=255, bit order of `held`.
    pub lingering: [u8; 12],
}

impl ClapZuiverReadouts {
    #[cfg(test)]
    pub fn for_get() -> Self {
        Self {
            size: std::mem::size_of::<Self>() as u32,
            ..Self::default()
        }
    }
}

#[repr(C)]
pub struct ClapPluginZuiverReadouts {
    /// Writes the readings after the last `process` into `*out`; `false` when `(*out).size`
    /// is smaller than the plugin's struct. `[thread-safe]`: atomics only.
    pub get: unsafe extern "C" fn(*const ClapPlugin, *mut ClapZuiverReadouts) -> bool,
}

/// The audio thread's side: plain atomics, the newest values.
pub struct Readouts {
    heard_hz: AtomicF32,
    target_hz: AtomicF32,
    voiced: AtomicU32,
    held: AtomicU32,
    latched: AtomicU32,
    lingering: [AtomicU8; 12],
}

impl Readouts {
    pub fn new() -> Self {
        Self {
            heard_hz: AtomicF32::new(0.0),
            target_hz: AtomicF32::new(0.0),
            voiced: AtomicU32::new(0),
            held: AtomicU32::new(0),
            latched: AtomicU32::new(0),
            lingering: std::array::from_fn(|_| AtomicU8::new(0)),
        }
    }

    pub fn publish(&self, heard_hz: f32, target_hz: f32, voiced: bool) {
        self.heard_hz.set(heard_hz);
        self.target_hz.set(target_hz);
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
        out.target_hz = self.target_hz.get();
        out.held = self.held.load(Ordering::Relaxed);
        out.latched = self.latched.load(Ordering::Relaxed);
        for (o, cell) in out.lingering.iter_mut().zip(&self.lingering) {
            *o = cell.load(Ordering::Relaxed);
        }
    }
}
