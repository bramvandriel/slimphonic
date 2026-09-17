use std::sync::atomic::{AtomicU32, Ordering};

/// Lock-free f32 storage for a parameter shared between the GUI thread and
/// the real-time audio callback thread: the GUI writes a new value with
/// `set`, the audio thread reads the latest one with `get`, and neither
/// side ever blocks the other.
pub struct AtomicF32(AtomicU32);

impl Default for AtomicF32 {
    fn default() -> Self {
        Self::new(0.0)
    }
}

impl AtomicF32 {
    pub fn new(value: f32) -> Self {
        Self(AtomicU32::new(value.to_bits()))
    }

    pub fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }

    pub fn set(&self, value: f32) {
        self.0.store(value.to_bits(), Ordering::Relaxed);
    }
}
