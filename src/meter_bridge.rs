//! Slim Meter Bridge's host side: what a Bridge slot keeps beside the plugin. Its second input
//! is either a reference the user fixed (the slot's ordinary sidechain pick) or the one the
//! session follows (`app_meter_bridge.rs`), and the frames its `StereoPair` tap carries are
//! drained into the readings here every frame, whether or not its window is open.

use crate::effects::{PairSlice, SpectrumTap, NO_SOURCE};
use crate::lock::LockIgnorePoison;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;

/// The state only a Bridge slot has (`EffectSlot::bridge`).
pub struct MeterBridge {
    /// Saved with the slot: compare with the followed reference, not a fixed pick.
    follows: AtomicBool,
    /// The reference being followed, or `NO_SOURCE`. Runtime only: never saved, never undone,
    /// written by the session's per-frame pass alone.
    followed: AtomicU64,
    readings: Mutex<Readings>,
}

/// What the per-frame drain accumulates from the tap.
#[derive(Default)]
struct Readings {
    /// The tap stamp the next read starts after.
    cursor: u64,
    /// Reused between reads, so a frame allocates nothing once it has grown.
    frames: PairSlice,
    /// Highest absolute sample since Reset, either channel.
    song_peak: f32,
    reference_peak: f32,
}

impl MeterBridge {
    /// A new Bridge follows.
    pub fn new() -> Self {
        Self {
            follows: AtomicBool::new(true),
            followed: AtomicU64::new(NO_SOURCE),
            readings: Mutex::default(),
        }
    }

    pub fn follows(&self) -> bool {
        self.follows.load(Ordering::Relaxed)
    }

    pub fn set_follows(&self, follows: bool) {
        self.follows.store(follows, Ordering::Relaxed);
    }

    pub fn followed(&self) -> Option<u64> {
        let id = self.followed.load(Ordering::Relaxed);
        (id != NO_SOURCE).then_some(id)
    }

    pub fn set_followed(&self, id: Option<u64>) {
        self.followed
            .store(id.unwrap_or(NO_SOURCE), Ordering::Relaxed);
    }

    /// GUI, once per frame: folds the frames the tap gained since the last call into the
    /// readings.
    pub fn drain(&self, tap: &SpectrumTap) {
        let mut readings = self.readings.lock_ignore_poison();
        let Readings {
            cursor,
            frames,
            song_peak,
            reference_peak,
        } = &mut *readings;
        tap.read_pair_since(*cursor, frames);
        *cursor = frames.newest_stamp;
        let peak = |a: &[f32], b: &[f32]| a.iter().chain(b).fold(0.0f32, |m, v| m.max(v.abs()));
        *song_peak = song_peak.max(peak(&frames.main_left, &frames.main_right));
        *reference_peak = reference_peak.max(peak(&frames.second_left, &frames.second_right));
    }

    /// The highest peaks since Reset as linear amplitudes: (song, reference).
    pub fn peaks(&self) -> (f32, f32) {
        let readings = self.readings.lock_ignore_poison();
        (readings.song_peak, readings.reference_peak)
    }

    pub fn reset(&self) {
        let mut readings = self.readings.lock_ignore_poison();
        readings.song_peak = 0.0;
        readings.reference_peak = 0.0;
    }
}
