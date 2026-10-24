//! Where automation clips overlap on one lane (a generator's fade grew into
//! the next clip, or the user dragged one over another), the lane plays a
//! crossfade instead of one clip winning: each clip's weight ramps up over
//! the stretch an earlier clip also covers and down over the stretch a
//! later-ending clip also covers, and the value is the weighted mean. Two
//! clips cross linearly; three, four or five chained clips give a weight
//! sum that is continuous at every boundary; a clip inside another fades in
//! and out over its whole length while the outer one stays at 1.
//!
//! The ramps are worked out once, on the GUI thread, when a lane is
//! resolved (`PlacedAutomationTrack::new`); the audio thread only reads
//! them, so evaluating stays allocation-free and O(clips).

/// One clip's overlap ramps, in beats.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub(crate) struct Fades {
    pub fade_in: f32,
    pub fade_out: f32,
}

/// The ramps of clips given as `(start, end)` and already ordered by start
/// (ties by their order in the lane): `in_i` is the longest stretch from
/// `start_i` an earlier clip also covers, `out_i` the longest stretch up to
/// `end_i` a clip ending later also covers (one ending together with it
/// counts if it comes later in the order, so the later clip is the one the
/// lane ends on), each within the clip's length.
pub(crate) fn overlap_fades(spans: &[(f32, f32)]) -> Vec<Fades> {
    spans
        .iter()
        .enumerate()
        .map(|(i, &(start, end))| {
            let len = (end - start).max(0.0);
            let fade_in = spans[..i]
                .iter()
                .map(|&(_, other_end)| other_end.min(end) - start)
                .fold(0.0_f32, f32::max)
                .clamp(0.0, len);
            let fade_out = spans
                .iter()
                .enumerate()
                .filter(|&(j, &(_, other_end))| other_end > end || (other_end == end && j > i))
                .map(|(_, &(other_start, _))| end - other_start.max(start))
                .fold(0.0_f32, f32::max)
                .clamp(0.0, len);
            Fades { fade_in, fade_out }
        })
        .collect()
}

/// A clip's weight at `time`: 1 in its body, a linear ramp over each fade.
pub(crate) fn weight(start: f32, end: f32, fades: Fades, time: f32) -> f32 {
    let mut w = 1.0;
    if fades.fade_in > 0.0 {
        w *= ((time - start) / fades.fade_in).clamp(0.0, 1.0);
    }
    if fades.fade_out > 0.0 {
        w *= ((end - time) / fades.fade_out).clamp(0.0, 1.0);
    }
    w
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fades(spans: &[(f32, f32)]) -> Vec<(f32, f32)> {
        overlap_fades(spans)
            .iter()
            .map(|f| (f.fade_in, f.fade_out))
            .collect()
    }

    #[test]
    fn clips_that_do_not_overlap_have_no_ramps() {
        assert_eq!(
            fades(&[(0.0, 4.0), (4.0, 8.0), (10.0, 12.0)]),
            [(0.0, 0.0); 3]
        );
    }

    #[test]
    fn two_overlapping_clips_cross_over_the_shared_stretch() {
        assert_eq!(fades(&[(0.0, 4.0), (2.0, 6.0)]), [(0.0, 2.0), (2.0, 0.0)]);
    }

    #[test]
    fn a_chain_of_three_crosses_at_each_joint() {
        assert_eq!(
            fades(&[(0.0, 4.0), (3.0, 7.0), (6.0, 10.0)]),
            [(0.0, 1.0), (1.0, 1.0), (1.0, 0.0)]
        );
    }

    #[test]
    fn a_clip_inside_another_fades_in_and_out_over_its_whole_length() {
        assert_eq!(fades(&[(0.0, 8.0), (2.0, 4.0)]), [(0.0, 0.0), (2.0, 2.0)]);
    }

    #[test]
    fn clips_with_equal_spans_cross_from_the_first_to_the_second() {
        assert_eq!(fades(&[(0.0, 4.0), (0.0, 4.0)]), [(0.0, 4.0), (4.0, 0.0)]);
    }

    #[test]
    fn clips_ending_together_end_on_the_later_one() {
        assert_eq!(fades(&[(0.0, 8.0), (4.0, 8.0)]), [(0.0, 4.0), (4.0, 0.0)]);
    }

    #[test]
    fn clips_that_only_touch_have_no_ramps() {
        assert_eq!(fades(&[(0.0, 4.0), (4.0, 8.0)]), [(0.0, 0.0), (0.0, 0.0)]);
    }

    #[test]
    fn the_weight_ramps_linearly_and_is_one_in_the_body() {
        let f = Fades {
            fade_in: 2.0,
            fade_out: 2.0,
        };
        assert_eq!(weight(0.0, 8.0, f, 0.0), 0.0);
        assert_eq!(weight(0.0, 8.0, f, 1.0), 0.5);
        assert_eq!(weight(0.0, 8.0, f, 4.0), 1.0);
        assert_eq!(weight(0.0, 8.0, f, 7.0), 0.5);
    }
}
