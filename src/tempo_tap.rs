//! Tap tempo: the beat of a run of taps, pure (the clock is a parameter, in seconds).

use crate::time::TEMPO_RANGE;

/// A gap longer than this between two taps starts the run over.
pub(crate) const RUN_GAP_SECS: f64 = 2.0;
/// The tempo is the median of at most this many of the latest intervals.
const INTERVALS_KEPT: usize = 8;
/// The first tempo comes with the fourth tap.
const FIRST_TEMPO_TAP: usize = 4;

/// The taps of the current run.
#[derive(Default)]
pub(crate) struct TapClock {
    taps: Vec<f64>,
}

/// What one tap did.
pub(crate) struct Tapped {
    /// The tap came after a gap and began a new run; the old one is over.
    pub restarted: bool,
    /// The run's tempo so far, once there are enough taps: in BPM, to 0.1, inside `TEMPO_RANGE`.
    pub bpm: Option<f32>,
}

impl TapClock {
    /// A tap at `now` seconds.
    pub(crate) fn tap(&mut self, now: f64) -> Tapped {
        let restarted = self
            .taps
            .last()
            .is_some_and(|&last| now - last > RUN_GAP_SECS);
        if restarted {
            self.taps.clear();
        }
        self.taps.push(now);
        if self.taps.len() > INTERVALS_KEPT + 1 {
            self.taps.remove(0);
        }
        Tapped {
            restarted,
            bpm: self.bpm(),
        }
    }

    /// Whether the run has been quiet long enough to be over at `now`.
    pub(crate) fn is_over(&self, now: f64) -> bool {
        self.taps
            .last()
            .is_some_and(|&last| now - last > RUN_GAP_SECS)
    }

    pub(crate) fn clear(&mut self) {
        self.taps.clear();
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.taps.is_empty()
    }

    fn bpm(&self) -> Option<f32> {
        if self.taps.len() < FIRST_TEMPO_TAP {
            return None;
        }
        let mut intervals: Vec<f64> = self.taps.windows(2).map(|w| w[1] - w[0]).collect();
        intervals.sort_by(f64::total_cmp);
        let mid = intervals.len() / 2;
        let median = if intervals.len() % 2 == 1 {
            intervals[mid]
        } else {
            (intervals[mid - 1] + intervals[mid]) / 2.0
        };
        if median <= 0.0 {
            return None;
        }
        let bpm = ((crate::time::bpm_spanning(1.0, median) * 10.0).round() / 10.0) as f32;
        Some(bpm.clamp(*TEMPO_RANGE.start(), *TEMPO_RANGE.end()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn taps(clock: &mut TapClock, times: &[f64]) -> Option<f32> {
        times.iter().fold(None, |_, &t| clock.tap(t).bpm)
    }

    #[test]
    fn four_taps_half_a_second_apart_are_120() {
        let mut clock = TapClock::default();
        assert_eq!(taps(&mut clock, &[0.0, 0.5, 1.0]), None);
        assert_eq!(clock.tap(1.5).bpm, Some(120.0));
    }

    #[test]
    fn the_median_of_the_last_eight_intervals_ignores_one_stray_tap() {
        let mut clock = TapClock::default();
        // Eight intervals of 0.5 s, one of 0.9 s among them, then the oldest drop out.
        let times = [0.0, 0.5, 1.0, 1.9, 2.4, 2.9, 3.4, 3.9, 4.4];
        assert_eq!(taps(&mut clock, &times), Some(120.0));
        // An even count of intervals averages the middle two: 0.5 and 0.6 s -> 109.1.
        let mut even = TapClock::default();
        assert_eq!(taps(&mut even, &[0.0, 0.5, 1.0, 1.6]), Some(120.0));
        assert_eq!(taps(&mut even, &[2.2]), Some(109.1));
    }

    #[test]
    fn a_gap_over_two_seconds_starts_over_and_the_rate_is_clamped() {
        let mut clock = TapClock::default();
        taps(&mut clock, &[0.0, 0.5, 1.0, 1.5]);
        let late = clock.tap(3.6);
        assert!(late.restarted);
        assert_eq!(late.bpm, None);
        assert!(clock.is_over(5.7) && !clock.is_over(5.5));
        let mut fast = TapClock::default();
        assert_eq!(taps(&mut fast, &[0.0, 0.01, 0.02, 0.03]), Some(300.0));
        let mut slow = TapClock::default();
        assert_eq!(taps(&mut slow, &[0.0, 1.9, 3.8, 5.7]), Some(40.0));
    }
}
