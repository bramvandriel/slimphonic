//! Tempo from an incoming 24-ppqn MIDI clock, and the hysteresis that
//! decides when the project tempo follows it.

use crate::time::TEMPO_RANGE;
use std::collections::VecDeque;

/// Clock ticks the fit looks back over: four beats. Long enough that
/// ±1 ms of per-tick jitter (USB MIDI) averages out to a few hundredths
/// of a BPM, short enough to settle within a bar after a tempo change.
const WINDOW: usize = 96;
/// Intervals needed before any estimate is reported (half a beat).
const MIN_INTERVALS: usize = 12;
/// A longer silence than this is a dropout: the fit starts over.
const DROPOUT_US: u64 = 500_000;
/// The recent stretch compared against the fit to spot a tempo change.
const SHORT: usize = 12;
/// How far (as a ratio) that stretch must differ, on how many ticks in a
/// row, before the old history is thrown away. Jitter averaged over 12
/// intervals stays far below 2 %.
const CHANGE_RATIO: f64 = 0.02;
const CHANGE_CONFIRM_TICKS: u32 = 6;

/// A least-squares fit of tick arrival time against tick index over the
/// last `WINDOW` ticks: the slope is the tick period. Robust to jitter
/// (every tick counts, not just the window's two ends), to a dropped
/// tick (a gap of about two periods counts as two), and to a dropout
/// (starts over).
pub(crate) struct TempoEstimator {
    /// (tick index, arrival time in µs).
    points: VecDeque<(i64, u64)>,
    period_us: Option<f64>,
    change_streak: u32,
}

impl Default for TempoEstimator {
    fn default() -> Self {
        Self::new()
    }
}

impl TempoEstimator {
    pub(crate) fn new() -> Self {
        Self {
            points: VecDeque::with_capacity(WINDOW + 1),
            period_us: None,
            change_streak: 0,
        }
    }

    /// Adds one clock tick (0xF8) that arrived at `t_us`; returns the
    /// current estimate in BPM once there's enough history.
    pub(crate) fn push(&mut self, t_us: u64) -> Option<f64> {
        let mut index = 0;
        if let Some(&(last_index, last_t)) = self.points.back() {
            if t_us == last_t {
                // A duplicate stamp (a backlog burst): skipping it lets the
                // next tick's gap count the ticks it stood for.
                return self.estimate();
            }
            if t_us < last_t || t_us - last_t > DROPOUT_US {
                self.reset();
            } else {
                let dt = (t_us - last_t) as f64;
                let step = match self.period_us {
                    Some(p) if dt > 1.5 * p => (dt / p).round().max(1.0) as i64,
                    _ => 1,
                };
                index = last_index + step;
            }
        }
        self.points.push_back((index, t_us));
        while self.points.len() > WINDOW {
            self.points.pop_front();
        }
        self.detect_tempo_change();
        if self.points.len() >= 3 {
            self.period_us = self.fit_period();
        }
        self.estimate()
    }

    fn estimate(&self) -> Option<f64> {
        let period = self.period_us?;
        (self.points.len() > MIN_INTERVALS).then(|| bpm_from_tick_period_us(period))
    }

    pub(crate) fn reset(&mut self) {
        self.points.clear();
        self.period_us = None;
        self.change_streak = 0;
    }

    /// Drops everything but the last `SHORT` intervals once they have
    /// disagreed with the fit for several ticks: a real tempo change, not
    /// jitter. Without this the fit would take the whole window to let go
    /// of the old tempo.
    fn detect_tempo_change(&mut self) {
        let (Some(period), n) = (self.period_us, self.points.len()) else {
            return;
        };
        if n <= SHORT {
            return;
        }
        let (i1, t1) = self.points[n - 1];
        let (i0, t0) = self.points[n - 1 - SHORT];
        let recent = (t1 - t0) as f64 / (i1 - i0).max(1) as f64;
        if (recent / period - 1.0).abs() > CHANGE_RATIO {
            self.change_streak += 1;
            if self.change_streak >= CHANGE_CONFIRM_TICKS {
                self.points.drain(..n - 1 - SHORT);
                self.change_streak = 0;
            }
        } else {
            self.change_streak = 0;
        }
    }

    /// The fitted tick period, or the previous one when the fit has no
    /// positive slope: a period is never stored at or below zero.
    fn fit_period(&self) -> Option<f64> {
        let (i0, t0) = self.points[0];
        let n = self.points.len() as f64;
        let (mut sx, mut sy, mut sxx, mut sxy) = (0.0, 0.0, 0.0, 0.0);
        for &(i, t) in &self.points {
            let x = (i - i0) as f64;
            let y = (t - t0) as f64;
            sx += x;
            sy += y;
            sxx += x * x;
            sxy += x * y;
        }
        let denominator = n * sxx - sx * sx;
        let slope = (n * sxy - sx * sy) / denominator;
        if denominator > 0.0 && slope.is_finite() && slope > 0.0 {
            Some(slope)
        } else {
            self.period_us
        }
    }
}

pub(crate) fn bpm_from_tick_period_us(period_us: f64) -> f64 {
    60_000_000.0 / (period_us.max(1.0) * 24.0)
}

/// When the followed tempo (the live override, `played_bpm`) takes a new measured value: at once for a
/// change over `JUMP_BPM` (a real tempo change), after `SETTLE_SECS` for
/// a smaller but lasting difference (so the engine doesn't run up to
/// `JUMP_BPM` off the master for good), never below `IGNORE_BPM`. Keeps
/// the BPM field from flickering on jitter.
#[derive(Default)]
pub(crate) struct TempoGate {
    small_difference_since: Option<f64>,
}

const JUMP_BPM: f32 = 0.05;
const IGNORE_BPM: f32 = 0.01;
const SETTLE_SECS: f64 = 4.0;

impl TempoGate {
    /// The tempo to switch to (rounded to 0.01 BPM), if any, given the
    /// `current` played tempo and the `measured` one at `now_secs`.
    pub(crate) fn update(&mut self, current: f32, measured: f32, now_secs: f64) -> Option<f32> {
        let difference = (measured - current).abs();
        let adopt = if difference > JUMP_BPM {
            true
        } else if difference > IGNORE_BPM {
            let since = *self.small_difference_since.get_or_insert(now_secs);
            now_secs - since >= SETTLE_SECS
        } else {
            false
        };
        if adopt || difference <= IGNORE_BPM {
            self.small_difference_since = None;
        }
        adopt.then(|| {
            ((measured * 100.0).round() / 100.0).clamp(*TEMPO_RANGE.start(), *TEMPO_RANGE.end())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tick_us(bpm: f64) -> f64 {
        60_000_000.0 / bpm / 24.0
    }

    /// Feeds `ticks` clocks at `bpm` from `start_us`, with `jitter(i)`
    /// microseconds added to each; returns the last estimate and the
    /// time one period after the last tick.
    fn feed(
        est: &mut TempoEstimator,
        bpm: f64,
        start_us: f64,
        ticks: usize,
        jitter: impl Fn(usize) -> f64,
    ) -> (Option<f64>, f64) {
        let mut last = None;
        for i in 0..ticks {
            let t = start_us + i as f64 * tick_us(bpm) + jitter(i);
            last = est.push(t.round() as u64);
        }
        (last, start_us + ticks as f64 * tick_us(bpm))
    }

    /// A deterministic pseudo-random jitter within ±`amplitude` µs.
    fn lcg_jitter(amplitude: f64) -> impl Fn(usize) -> f64 {
        move |i| {
            let x = (i as u64)
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((x >> 33) as f64 / (1u64 << 31) as f64 * 2.0 - 1.0) * amplitude
        }
    }

    #[test]
    fn steady_clocks_give_the_exact_tempo() {
        for bpm in [120.0, 128.0, 87.5, 174.0] {
            let mut est = TempoEstimator::new();
            let (got, _) = feed(&mut est, bpm, 1_000_000.0, 200, |_| 0.0);
            let got = got.unwrap();
            assert!((got - bpm).abs() < 0.005, "{bpm}: got {got}");
        }
    }

    #[test]
    fn nothing_is_reported_before_half_a_beat() {
        let mut est = TempoEstimator::new();
        let (got, _) = feed(&mut est, 120.0, 0.0, MIN_INTERVALS, |_| 0.0);
        assert_eq!(got, None);
        let next = (MIN_INTERVALS as f64 * tick_us(120.0)).round() as u64;
        assert!(est.push(next).is_some());
    }

    #[test]
    fn a_millisecond_of_jitter_averages_out() {
        let mut est = TempoEstimator::new();
        let (got, _) = feed(&mut est, 128.0, 0.0, 400, lcg_jitter(1_000.0));
        let got = got.unwrap();
        assert!((got - 128.0).abs() < 0.05, "got {got}");
    }

    #[test]
    fn a_tempo_change_is_followed_within_two_beats() {
        let mut est = TempoEstimator::new();
        let (_, t) = feed(&mut est, 120.0, 0.0, 200, lcg_jitter(500.0));
        let (got, _) = feed(&mut est, 140.0, t, 48, lcg_jitter(500.0));
        let got = got.unwrap();
        assert!((got - 140.0).abs() < 0.3, "got {got}");
        // A small change (under the detector's 2 %) still settles once
        // the window has moved past the old tempo.
        let mut est = TempoEstimator::new();
        let (_, t) = feed(&mut est, 120.0, 0.0, 200, |_| 0.0);
        let (got, _) = feed(&mut est, 122.0, t, WINDOW + 2, |_| 0.0);
        let got = got.unwrap();
        assert!((got - 122.0).abs() < 0.01, "got {got}");
    }

    #[test]
    fn a_dropout_starts_over_and_the_gap_is_not_an_interval() {
        let mut est = TempoEstimator::new();
        let (_, t) = feed(&mut est, 120.0, 0.0, 100, |_| 0.0);
        // One second of silence, then a different tempo.
        let (got, t) = feed(&mut est, 100.0, t + 1_000_000.0, MIN_INTERVALS, |_| 0.0);
        assert_eq!(got, None, "fresh history after the dropout");
        let (got, _) = feed(&mut est, 100.0, t, 60, |_| 0.0);
        let got = got.unwrap();
        assert!((got - 100.0).abs() < 0.005, "got {got}");
    }

    #[test]
    fn a_dropped_tick_counts_as_two_intervals() {
        let mut est = TempoEstimator::new();
        let p = tick_us(120.0);
        let mut got = None;
        for i in 0..150 {
            if i == 70 {
                continue;
            }
            got = est.push((i as f64 * p).round() as u64);
        }
        let got = got.unwrap();
        assert!((got - 120.0).abs() < 0.005, "got {got}");
    }

    #[test]
    fn equal_time_stamps_never_give_a_zero_period() {
        // A backlog burst (or a virtual port) can stamp several ticks
        // with the same time; a zero period once overflowed the next
        // tick's index step.
        let mut est = TempoEstimator::new();
        for _ in 0..3 {
            est.push(1_000_000);
        }
        let p = tick_us(120.0);
        let mut got = None;
        for i in 1..60 {
            got = est.push(1_000_000 + (i as f64 * p).round() as u64);
        }
        let got = got.unwrap();
        assert!((got - 120.0).abs() < 0.005, "got {got}");
    }

    #[test]
    fn the_gate_follows_real_changes_and_ignores_jitter() {
        let mut gate = TempoGate::default();
        assert_eq!(gate.update(120.0, 120.004, 0.0), None, "jitter");
        assert_eq!(gate.update(120.0, 128.0, 0.1), Some(128.0), "a real change");
        assert_eq!(gate.update(128.0, 128.03, 1.0), None, "small: waits");
        assert_eq!(gate.update(128.0, 128.03, 4.9), None);
        assert_eq!(
            gate.update(128.0, 128.03, 5.0),
            Some(128.03),
            "small but lasting"
        );
        // A small difference that goes away restarts the wait.
        assert_eq!(gate.update(128.03, 128.05, 6.0), None);
        assert_eq!(gate.update(128.03, 128.035, 7.0), None);
        assert_eq!(gate.update(128.03, 128.05, 8.0), None);
        assert_eq!(gate.update(128.03, 128.05, 11.9), None);
        assert_eq!(gate.update(128.03, 128.05, 12.0), Some(128.05));
        assert_eq!(gate.update(120.0, 500.0, 13.0), Some(300.0), "clamped");
        assert_eq!(gate.update(120.0, 12.0, 14.0), Some(40.0), "clamped below");
    }
}
