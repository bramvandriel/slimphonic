//! The plugin side of letting the host sleep a plugin: what `process`
//! returns once nothing it does is audible any more, and `clap.tail`.
//!
//! CLAP's statuses (`process.h`): `CONTINUE` keeps the plugin processed;
//! `CONTINUE_IF_NOT_QUIET` lets the host stop once the output is quiet;
//! `TAIL` once the input has been quiet for `clap.tail`'s frames; `SLEEP`
//! at once, "until the next event or variation in audio input". A sleeping
//! plugin's `process` isn't called; the host calls `stop_processing` before
//! and `start_processing` after, and keeps `steady_time` counting, so
//! [`SleepGap`] tells the plugin how long it slept when that matters (a
//! free-running LFO). Slimphonic's host rules are in its
//! `src/plugin_sleep.rs`; quiet there is a peak at or under [`QUIET_PEAK`].

use crate::Instance;
use clap_abi::{ffi_guard, ClapHost, ClapPlugin, ClapPluginTail};
use std::sync::atomic::{AtomicU32, Ordering};

/// A block whose peak is at or under this is quiet: -120 dBFS, the same
/// line Slimphonic's host draws.
pub const QUIET_PEAK: f32 = 1.0e-6;

/// `clap.tail`'s infinite tail: this many frames or more (`tail.h`).
pub const INFINITE_TAIL: u32 = i32::MAX as u32;

/// Whether every sample of `samples` is at or under [`QUIET_PEAK`] (a NaN
/// is not).
pub fn is_quiet(samples: &[f32]) -> bool {
    samples.iter().all(|s| s.abs() <= QUIET_PEAK)
}

/// `seconds` at `sample_rate` in frames, rounded up; past
/// [`INFINITE_TAIL`] (or not finite) it is infinite.
pub fn tail_frames(seconds: f64, sample_rate: f64) -> u32 {
    let frames = (seconds.max(0.0) * sample_rate.max(0.0)).ceil();
    if frames.is_finite() && frames < INFINITE_TAIL as f64 {
        frames as u32
    } else {
        INFINITE_TAIL
    }
}

/// How many passes a feedback loop of `loop_gain` per pass takes to fall
/// by `fall_db`; `None` for a loop that never does (a gain of 1 or more, or
/// not finite). From full scale to [`QUIET_PEAK`] is 120 dB.
pub fn passes_to_fall(loop_gain: f64, fall_db: f64) -> Option<u32> {
    let g = loop_gain.abs();
    if !g.is_finite() || g >= 1.0 {
        return None;
    }
    if g == 0.0 {
        return Some(1);
    }
    let per_pass_db = -decibel::gain_to_db_f64(g);
    Some((fall_db.max(0.0) / per_pass_db).ceil().max(1.0) as u32)
}

/// The tail `process` last worked out, for `clap.tail.get` on either
/// thread (`[main-thread,audio-thread]`).
#[derive(Default)]
pub struct TailCell(AtomicU32);

impl TailCell {
    pub fn new(frames: u32) -> Self {
        Self(AtomicU32::new(frames))
    }

    pub fn set(&self, frames: u32) {
        self.0.store(frames, Ordering::Relaxed);
    }

    pub fn get(&self) -> u32 {
        self.0.load(Ordering::Relaxed)
    }
}

/// Shared state with a tail, for [`Instance::tail_ext`].
pub trait PluginTail {
    fn tail(&self) -> &TailCell;
}

impl<S: PluginTail, A> Instance<S, A> {
    /// A whole `clap.tail` answering from the shared [`TailCell`].
    pub const fn tail_ext() -> ClapPluginTail {
        ClapPluginTail {
            get: Self::tail_get,
        }
    }

    unsafe extern "C" fn tail_get(plugin: *const ClapPlugin) -> u32 {
        ffi_guard(0, || Self::shared_of(plugin).tail().get())
    }
}

impl<S, A> Instance<S, A> {
    /// Asks the host to process the plugin again if it sleeps
    /// (`clap_host.request_process`, `[thread-safe]`): after handing
    /// `process` something new it must take, such as a sample through a
    /// mailbox. Nothing without a host.
    ///
    /// # Safety
    /// As for [`Instance::shared_of`].
    pub unsafe fn request_process(plugin: *const ClapPlugin) {
        request_process(Self::host_of(plugin));
    }
}

/// `clap_host.request_process` (`[thread-safe]`), null-safe; see
/// [`Instance::request_process`].
///
/// # Safety
/// `host` is null or the host the plugin was created with.
pub unsafe fn request_process(host: *const ClapHost) {
    if !host.is_null() {
        ((*host).request_process)(host);
    }
}

/// How many frames the host let the plugin sleep before this block, from
/// `steady_time`: each block should start where the last one ended. Kept in
/// the audio state; [`SleepGap::forget`] on `reset` and `activate` (the
/// time may jump back after a reset).
#[derive(Default)]
pub struct SleepGap {
    next: Option<i64>,
}

impl SleepGap {
    /// The frames skipped before a block starting at `steady_time` of
    /// `frames` frames: 0 for the first block, a block without a steady
    /// time (`-1`) or one that went back.
    pub fn skipped(&mut self, steady_time: i64, frames: u32) -> u64 {
        if steady_time < 0 {
            self.next = None;
            return 0;
        }
        let gap = match self.next {
            Some(next) if steady_time > next => (steady_time - next) as u64,
            _ => 0,
        };
        self.next = Some(steady_time + frames as i64);
        gap
    }

    pub fn forget(&mut self) {
        self.next = None;
    }
}

/// A phase in cycles (0..1) moved on by `frames` at `hz`: a
/// free-running LFO catching up the time it slept.
pub fn advance_phase(phase: f64, hz: f64, sample_rate: f64, frames: u64) -> f64 {
    if sample_rate <= 0.0 || !hz.is_finite() {
        return phase;
    }
    (phase + hz * frames as f64 / sample_rate).rem_euclid(1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quiet_is_minus_120_dbfs_and_nan_is_not() {
        assert!(is_quiet(&[0.0, 1.0e-6, -1.0e-6]));
        assert!(!is_quiet(&[2.0e-6]));
        assert!(!is_quiet(&[f32::NAN]));
    }

    #[test]
    fn tails_round_up_and_saturate_to_infinite() {
        assert_eq!(tail_frames(0.5, 48_000.0), 24_000);
        assert_eq!(tail_frames(1.0e-9, 48_000.0), 1);
        assert_eq!(tail_frames(1.0e9, 48_000.0), INFINITE_TAIL);
        assert_eq!(tail_frames(f64::INFINITY, 48_000.0), INFINITE_TAIL);
    }

    #[test]
    fn a_feedback_loop_falls_in_a_known_number_of_passes() {
        // 0.5 per pass: 2^-20 is about 0.95e-6, 120 dB down.
        assert_eq!(passes_to_fall(0.5, 120.0), Some(20));
        assert_eq!(passes_to_fall(0.0, 120.0), Some(1));
        assert_eq!(passes_to_fall(1.0, 120.0), None);
        assert_eq!(passes_to_fall(f64::NAN, 120.0), None);
        let n = passes_to_fall(0.98, 120.0).unwrap();
        assert!(0.98f64.powi(n as i32) <= QUIET_PEAK as f64);
        assert!(0.98f64.powi(n as i32 - 1) > QUIET_PEAK as f64);
    }

    #[test]
    fn the_gap_is_the_time_the_host_skipped() {
        let mut gap = SleepGap::default();
        assert_eq!(gap.skipped(0, 64), 0, "first block");
        assert_eq!(gap.skipped(64, 64), 0, "back to back");
        assert_eq!(gap.skipped(1128, 64), 1000, "slept 1000 frames");
        assert_eq!(gap.skipped(-1, 64), 0, "no steady time");
        assert_eq!(gap.skipped(5000, 64), 0, "after no time, a fresh start");
        assert_eq!(gap.skipped(100, 64), 0, "went back");
        gap.forget();
        assert_eq!(gap.skipped(9000, 64), 0, "forgotten on reset");
    }

    #[test]
    fn a_phase_catches_up_as_if_it_had_run() {
        let mut stepped = 0.25f64;
        for _ in 0..48_123 {
            stepped = (stepped + 3.0 / 48_000.0).rem_euclid(1.0);
        }
        let jumped = advance_phase(0.25, 3.0, 48_000.0, 48_123);
        assert!((stepped - jumped).abs() < 1e-9, "{stepped} {jumped}");
    }
}
