//! Slim Meter Bridge's host side: what a Bridge slot keeps beside the plugin. Its second input
//! is either a reference the user fixed (the slot's ordinary sidechain pick) or the one the
//! session follows (`app_meter_bridge.rs`), and the frames its `StereoPair` tap carries are
//! drained into the readings here every frame, whether or not its window is open.

mod dynamics;
#[cfg(test)]
mod readings_tests;
mod stereo;
mod tonal;
#[cfg(test)]
mod tonal_tests;

pub use dynamics::{LoudnessReadings, SideReadings};
pub use stereo::StereoReadings;
pub use tonal::{Curves, Resolution};

use crate::correlation::{mean_square, SILENCE_ENERGY};
use crate::effects::{PairSlice, SpectrumTap, NO_SOURCE};
use crate::lock::LockIgnorePoison;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Mutex;

/// The state only a Bridge slot has (`EffectSlot::bridge`).
pub struct MeterBridge {
    /// Saved with the slot: compare with the followed reference, not a fixed pick.
    follows: AtomicBool,
    /// The reference being followed, or `NO_SOURCE`. Runtime only: never saved, never undone,
    /// written by the session's per-frame pass alone.
    followed: AtomicU64,
    /// The stream's sample rate, set by the panel each frame it is drawn and taken by the next
    /// drain: only a shown panel has its spectra analysed. `0`: not shown.
    viewed_rate: AtomicU32,
    /// The last drain brought audible frames: the shown panel keeps repainting while it is set.
    heard: AtomicBool,
    readings: Mutex<Readings>,
}

/// What the per-frame drain accumulates from the tap.
#[derive(Default)]
struct Readings {
    /// The tap stamp the next read starts after.
    cursor: u64,
    /// Reused between reads, so a frame allocates nothing once it has grown.
    frames: PairSlice,
    /// The first read after a Reset or a start only sets the cursor: it cannot tell a gap.
    settled: bool,
    tonal: tonal::Tonal,
    stereo: stereo::Stereo,
    dynamics: dynamics::Dynamics,
}

impl Readings {
    /// Folds the frames just read into `frames` into every accumulator. `rate` is the stream's
    /// sample rate, `viewed` the same while the panel is shown and `0` while it is not: the
    /// loudness is read either way, the spectra and the stereo readings only when shown.
    /// `playing`: the transport plays, so the frames are the song and enter its integrated
    /// readings; stopped, they only move the live windows. The switch follows the GUI frame, not
    /// the sample: a start or stop may count or miss a few tens of ms.
    fn fold(&mut self, rate: u32, viewed: u32, playing: bool) {
        let Self {
            cursor,
            frames,
            settled,
            tonal,
            stereo,
            dynamics,
        } = self;
        // The tap is fed across a stop, so a stop is no gap; frames the ring lost to a slow
        // drain are (no new frames at all, as in an offline render, is none either).
        let gap =
            *settled && frames.newest_stamp.saturating_sub(*cursor) > frames.main_left.len() as u64;
        *settled = true;
        *cursor = frames.newest_stamp;
        tonal.feed(frames, viewed);
        stereo.feed(frames, viewed);
        dynamics.feed(frames, rate, gap, playing);
    }

    fn reset(&mut self) {
        self.settled = false;
        self.tonal.reset();
        self.stereo.reset();
        self.dynamics.reset();
    }
}

impl MeterBridge {
    /// A new Bridge follows.
    pub fn new() -> Self {
        Self {
            follows: AtomicBool::new(true),
            followed: AtomicU64::new(NO_SOURCE),
            viewed_rate: AtomicU32::new(0),
            heard: AtomicBool::new(false),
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

    /// The panel is on screen at `sample_rate`: the next drain analyses the spectra.
    pub fn mark_viewed(&self, sample_rate: u32) {
        self.viewed_rate.store(sample_rate, Ordering::Relaxed);
    }

    /// GUI, once per frame, at the stream's sample rate: folds the frames the tap gained since
    /// the last call into the readings. Only the new frames are read (at most the tap's ring
    /// after a stall); `playing`: see `Readings::fold`. The spectra cost at most
    /// `MAX_HOPS_PER_FEED` analyses per side per call.
    pub fn drain(&self, tap: &SpectrumTap, rate: u32, playing: bool) {
        let viewed = self.viewed_rate.swap(0, Ordering::Relaxed);
        if rate == 0 {
            return;
        }
        let mut readings = self.readings.lock_ignore_poison();
        let cursor = readings.cursor;
        tap.read_pair_since(cursor, &mut readings.frames);
        let audible = [&readings.frames.main_left, &readings.frames.main_right]
            .iter()
            .any(|lane| mean_square(lane) >= SILENCE_ENERGY);
        self.heard.store(audible, Ordering::Relaxed);
        readings.fold(rate, viewed, playing);
    }

    /// Whether the last drain brought audible frames.
    pub fn heard(&self) -> bool {
        self.heard.load(Ordering::Relaxed)
    }

    /// The averaged spectra at `res`; `None` until the first hop has been analysed.
    pub fn tonal_curves(&self, res: Resolution) -> Option<Curves> {
        self.readings.lock_ignore_poison().tonal.curves(res)
    }

    /// Per side (song, reference), `None` widths and correlation until the panel has been shown.
    pub fn stereo_readings(&self) -> [StereoReadings; 2] {
        self.readings.lock_ignore_poison().stereo.readings()
    }

    pub fn loudness_readings(&self) -> LoudnessReadings {
        self.readings.lock_ignore_poison().dynamics.readings()
    }

    /// The one Reset: the spectrum averages, the stereo readings and both sides' loudness,
    /// true peak and range.
    pub fn reset(&self) {
        self.readings.lock_ignore_poison().reset();
    }
}
