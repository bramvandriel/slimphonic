//! A guess at how many bars a sample is and the tempo that implies, from
//! its length alone. Pure; never rounded, so the shown tempo is honest
//! about the guess.

/// Bar counts tried, shortest first (a tie takes the first).
const CANDIDATE_BARS: [f64; 7] = [0.25, 0.5, 1.0, 2.0, 4.0, 8.0, 16.0];
/// A tempo outside this is not a loop's tempo.
// not a tempo bound: search window (a loop's tempo guess, not a limit)
const BPM_RANGE: std::ops::RangeInclusive<f64> = 60.0..=200.0; // not song time: the tempo search window

pub(crate) struct TempoInput {
    /// The length of the region that plays.
    pub region_secs: f64,
    pub beats_per_bar: f64,
    pub song_bpm: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Estimate {
    /// The bar count whose implied tempo is nearest the song's.
    Loop { bars: f64, bpm: f64 },
    /// No candidate gives a plausible tempo.
    LongRecording,
}

pub(crate) fn estimate(input: TempoInput) -> Option<Estimate> {
    let TempoInput {
        region_secs,
        beats_per_bar,
        song_bpm,
    } = input;
    if ![region_secs, beats_per_bar, song_bpm]
        .iter()
        .all(|v| v.is_finite() && *v > 0.0)
    {
        return None;
    }
    let mut best: Option<(f64, f64, f64)> = None;
    for bars in CANDIDATE_BARS {
        let bpm = crate::time::bpm_spanning(bars * beats_per_bar, region_secs);
        // not song time: a ratio of two tempos
        let distance = (bpm / song_bpm).ln().abs();
        // A tolerance, so a tie in exact arithmetic is a tie here too.
        if best.is_none_or(|(_, _, d)| distance < d - 1e-9) {
            best = Some((bars, bpm, distance));
        }
    }
    let (bars, bpm, _) = best?;
    Some(if BPM_RANGE.contains(&bpm) {
        Estimate::Loop { bars, bpm }
    } else {
        Estimate::LongRecording
    })
}

/// The length of `region_secs` in bars at `bpm`.
pub(crate) fn bars_at(region_secs: f64, bpm: f64, beats_per_bar: f64) -> f64 {
    crate::time::beat_at_seconds(region_secs, bpm) / beats_per_bar
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(region_secs: f64, song_bpm: f64) -> TempoInput {
        TempoInput {
            region_secs,
            beats_per_bar: 4.0,
            song_bpm,
        }
    }

    #[test]
    fn two_seconds_at_120_is_one_bar_at_120() {
        assert_eq!(
            estimate(input(2.0, 120.0)),
            Some(Estimate::Loop {
                bars: 1.0,
                bpm: 120.0
            })
        );
    }

    #[test]
    fn four_point_eight_seconds_at_120_is_two_bars_at_100() {
        let Some(Estimate::Loop { bars, bpm }) = estimate(input(4.8, 120.0)) else {
            panic!("expected a loop");
        };
        assert_eq!(bars, 2.0);
        assert!((bpm - 100.0).abs() < 1e-9, "{bpm}");
    }

    #[test]
    fn three_minutes_is_a_long_recording() {
        assert_eq!(estimate(input(180.0, 120.0)), Some(Estimate::LongRecording));
    }

    #[test]
    fn a_quarter_second_is_a_quarter_bar() {
        // 0.25 bar of 4 beats in 0.5 s is 120 BPM.
        assert_eq!(
            estimate(input(0.5, 120.0)),
            Some(Estimate::Loop {
                bars: 0.25,
                bpm: 120.0
            })
        );
    }

    #[test]
    fn nan_or_zero_is_none() {
        assert_eq!(estimate(input(f64::NAN, 120.0)), None);
        assert_eq!(estimate(input(0.0, 120.0)), None);
        assert_eq!(estimate(input(2.0, 0.0)), None);
    }

    #[test]
    fn a_tie_takes_fewer_bars() {
        // 1 bar and 2 bars are equally far from the song tempo when the
        // song sits at their geometric mean: 4 s -> 60 and 120 BPM.
        let mean = (60.0f64 * 120.0).sqrt();
        let Some(Estimate::Loop { bars, .. }) = estimate(input(4.0, mean)) else {
            panic!("expected a loop");
        };
        assert_eq!(bars, 1.0);
    }
}
