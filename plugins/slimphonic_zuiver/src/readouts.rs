//! `com.slimphonic.zuiver.readouts`: what the panel draws from the audio thread, polled by
//! the host after `process`. Defined here until the host's side lands (U5a moves the id and
//! the structs into `crates/clap_abi`).
//!
//! Heard and target pitch are filled from U4a on; the MIDI fields (the held and latched
//! sets, the lingering shares) stay 0 until U4c.

use clap_abi::{AtomicF32, ClapPlugin};
use std::sync::atomic::{AtomicU32, Ordering};

pub const CLAP_EXT_ZUIVER_READOUTS: &[u8] = b"com.slimphonic.zuiver.readouts\0";

/// The caller sets `size` to `size_of::<ClapZuiverReadouts>()` before `get`; a plugin fills
/// only a struct at least as large as its own (the pattern of the Luthier's readouts).
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct ClapZuiverReadouts {
    pub size: u32,
    /// 1 while the detector hears a voice.
    pub voiced: u32,
    /// Pitch classes held on the MIDI input, bit 0 = C (U4c).
    pub held: u32,
    /// Pitch classes latched as the target set (U4c).
    pub latched: u32,
    /// The pitch heard in Hz and the one it is pulled to; 0 while unvoiced.
    pub heard_hz: f32,
    pub target_hz: f32,
    /// How much of each pitch class's linger time is left, 0..=255, bit order of `held` (U4c).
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
}

impl Readouts {
    pub fn new() -> Self {
        Self {
            heard_hz: AtomicF32::new(0.0),
            target_hz: AtomicF32::new(0.0),
            voiced: AtomicU32::new(0),
        }
    }

    pub fn publish(&self, heard_hz: f32, target_hz: f32, voiced: bool) {
        self.heard_hz.set(heard_hz);
        self.target_hz.set(target_hz);
        self.voiced.store(voiced as u32, Ordering::Relaxed);
    }

    pub fn fill(&self, out: &mut ClapZuiverReadouts) {
        out.voiced = self.voiced.load(Ordering::Relaxed);
        out.heard_hz = self.heard_hz.get();
        out.target_hz = self.target_hz.get();
    }
}
