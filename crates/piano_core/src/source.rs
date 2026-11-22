//! A looped 16-bit buffer as a `resampling::PlaybackSource`: what a piano voice reads.

use crate::manifest::LoopPoints;
use resampling::PlaybackSource;

/// One channel of a sample's interleaved 16-bit data. With a loop, a read at or past its end
/// wraps back into `start..end`, so the cubic interpolator's neighbours come from the other
/// side of the wrap; the load-time cross-fade (`set.rs`) has made that wrap continuous.
/// Without one, reads past the end are silence. No allocation, no lock: it runs on the audio
/// thread.
#[derive(Clone, Copy)]
pub struct LoopedI16<'a> {
    samples: &'a [i16],
    channels: usize,
    channel: usize,
    frames: usize,
    /// The first frame that is not a plain read: the loop's end, or the end of the data.
    limit: u64,
    loop_points: Option<(i64, i64)>,
}

impl<'a> LoopedI16<'a> {
    /// `samples` is interleaved at `channels`; `channel` picks the one this source reads.
    /// A loop must lie inside the data (the manifest's validation guarantees it).
    pub(crate) fn new(
        samples: &'a [i16],
        channels: usize,
        channel: usize,
        loop_points: Option<LoopPoints>,
    ) -> Self {
        assert!(channels >= 1 && channel < channels);
        let frames = samples.len() / channels;
        let loop_points = loop_points.map(|l| {
            assert!(l.start < l.end && l.end as usize <= frames);
            (l.start as i64, l.end as i64)
        });
        Self {
            samples,
            channels,
            channel,
            frames,
            limit: loop_points.map_or(frames as u64, |(_, end)| end as u64),
            loop_points,
        }
    }
}

impl PlaybackSource for LoopedI16<'_> {
    fn len(&self) -> usize {
        match self.loop_points {
            Some(_) => i64::MAX as usize,
            None => self.frames,
        }
    }

    fn read(&self, i: i64, _release_anchor: Option<i64>) -> f32 {
        // One unsigned compare covers the common case: a frame before the wrap (or the end).
        let frame = if (i as u64) < self.limit {
            i as usize
        } else {
            match self.loop_points {
                Some((start, end)) if i >= end => (start + (i - start) % (end - start)) as usize,
                _ => return 0.0,
            }
        };
        match self.samples.get(frame * self.channels + self.channel) {
            Some(&s) => f32::from(s) * (1.0 / 32768.0),
            None => 0.0,
        }
    }
}
