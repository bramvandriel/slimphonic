//! The tempo map: song time (beats) to seconds and back when the tempo changes along the song.
//! Pure and `f64` throughout; the engine (A1) and the tempo row's compile (B1) build on it.
//!
//! A map is a start tempo plus segments, sorted and gap-free from beat 0 to the last change,
//! the tempo constant after it (and constant at the start tempo before beat 0). Inside a
//! segment the tempo is linear in BPM *over beats*, which has a closed form for seconds
//! (`ln_1p`) and for its inverse (`exp_m1`). `start_secs` is precomputed, so every lookup is one
//! binary search plus one closed form, whatever the segment count. A beat belongs to the
//! segment with `start_beat <= beat < end_beat`. A map without segments is flat and goes
//! through `time.rs`, bit for bit.
//!
//! [`cut`] turns curve pieces (a straight BPM line or a curved function over a beat span) into
//! segments: a straight piece stays one exact segment, a curved one is split until the line is
//! within [`CUT_TOLERANCE_BPM`] of the true tempo, doubling the tolerance if more than
//! [`MAX_SEGMENTS`] would result.

// Nothing outside the tests calls the map until unit A1; A1 removes this allow.
#![cfg_attr(not(test), allow(dead_code))]

use crate::time::{self, SECONDS_PER_MINUTE};
use std::ops::Range;

/// The slowest tempo a map may play (`TEMPO_RANGE.start() / 4`: no division by zero, no
/// unbounded holds). A4 derives it from `TEMPO_RANGE`.
pub(crate) const PLAYED_BPM_FLOOR: f64 = 10.0;
/// The fastest tempo a map may play (`TEMPO_RANGE.end() * 4`). A4 derives it from `TEMPO_RANGE`.
pub(crate) const PLAYED_BPM_CEILING: f64 = 1200.0;
/// How far the cut line may be from the true tempo.
pub(crate) const CUT_TOLERANCE_BPM: f64 = 0.05;
/// The most segments a map has.
pub(crate) const MAX_SEGMENTS: usize = 1024;

/// A ramp whose BPM change is below this fraction of its start is treated as constant.
const FLAT_RELATIVE: f64 = 1e-9;
/// Interior points the cut measures a curved span at, as `1/SAMPLES` fractions.
const CUT_SAMPLES: usize = 16;
/// The cut stops splitting a span below this many beats.
const MIN_SPAN_BEATS: f64 = 1e-6;

/// One stretch of the map: linear in BPM over beats from `from_bpm` at `start_beat` to
/// `to_bpm` at `end_beat`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Segment {
    pub start_beat: f64,
    pub end_beat: f64,
    pub from_bpm: f64,
    pub to_bpm: f64,
    /// Seconds at `start_beat`; filled when the map is built.
    pub start_secs: f64,
}

impl Segment {
    fn len(&self) -> f64 {
        self.end_beat - self.start_beat
    }

    fn is_constant(&self) -> bool {
        (self.to_bpm - self.from_bpm).abs() < FLAT_RELATIVE * self.from_bpm
    }

    /// Seconds from the segment's start to `x` beats into it.
    fn secs_in(&self, x: f64) -> f64 {
        if self.is_constant() {
            return time::seconds_at_beat(x, self.from_bpm);
        }
        let (b0, b1, l) = (self.from_bpm, self.to_bpm, self.len());
        SECONDS_PER_MINUTE * l / (b1 - b0) * ((b1 - b0) * x / (b0 * l)).ln_1p()
    }

    /// Beats from the segment's start after `t` seconds into it.
    fn beats_in(&self, t: f64) -> f64 {
        if self.is_constant() {
            return time::beat_at_seconds(t, self.from_bpm);
        }
        let (b0, b1, l) = (self.from_bpm, self.to_bpm, self.len());
        b0 * l / (b1 - b0) * (t * (b1 - b0) / (SECONDS_PER_MINUTE * l)).exp_m1()
    }

    fn bpm_in(&self, x: f64) -> f64 {
        self.from_bpm + (self.to_bpm - self.from_bpm) * x / self.len()
    }

    fn end_secs(&self) -> f64 {
        self.start_secs + self.secs_in(self.len())
    }
}

/// The segments a block touches, computed once by [`TempoMap::hint_for`]. A lookup with a hint
/// searches only those segments and returns the same bits as one without; a hint that does not
/// fit the position falls back to the full search.
pub(crate) type SegmentHint = Range<usize>;

/// Where a position falls.
enum Place {
    /// Before beat 0 (or no segments at all): the start tempo.
    Before,
    In(usize),
    /// After the last segment: its end tempo.
    After,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TempoMap {
    /// The tempo before the first segment's start and, with no segments, everywhere.
    pub start_bpm: f64,
    pub segments: Vec<Segment>,
}

impl TempoMap {
    /// A map at one tempo, everywhere.
    pub(crate) fn flat(start_bpm: f64) -> Self {
        Self {
            start_bpm,
            segments: Vec::new(),
        }
    }

    /// A map over `segments` (sorted, gap-free from beat 0, positive lengths and tempos); their
    /// `start_secs` are computed here.
    pub(crate) fn new(start_bpm: f64, mut segments: Vec<Segment>) -> Self {
        fill_start_secs(&mut segments);
        Self {
            start_bpm,
            segments,
        }
    }

    /// The segments `beat_from..=beat_to` touches, for the hinted lookups.
    pub(crate) fn hint_for(&self, beat_from: f64, beat_to: f64) -> SegmentHint {
        let lo = self
            .segments
            .partition_point(|s| s.start_beat <= beat_from)
            .saturating_sub(1);
        let hi = self.segments.partition_point(|s| s.start_beat <= beat_to);
        lo..hi.max(lo)
    }

    pub(crate) fn seconds_at(&self, beat: f64) -> f64 {
        self.seconds_at_hinted(beat, None)
    }

    pub(crate) fn beat_at(&self, secs: f64) -> f64 {
        self.beat_at_hinted(secs, None)
    }

    pub(crate) fn bpm_at(&self, beat: f64) -> f64 {
        self.bpm_at_hinted(beat, None)
    }

    pub(crate) fn seconds_at_hinted(&self, beat: f64, hint: Option<&SegmentHint>) -> f64 {
        let Some(last) = self.segments.last() else {
            return time::seconds_at_beat(beat, self.start_bpm);
        };
        match self.place_of_beat(beat, hint) {
            Place::Before => time::seconds_at_beat(beat, self.start_bpm),
            Place::In(i) => {
                let s = &self.segments[i];
                s.start_secs + s.secs_in(beat - s.start_beat)
            }
            Place::After => {
                last.end_secs() + time::seconds_at_beat(beat - last.end_beat, last.to_bpm)
            }
        }
    }

    pub(crate) fn beat_at_hinted(&self, secs: f64, hint: Option<&SegmentHint>) -> f64 {
        let Some(last) = self.segments.last() else {
            return time::beat_at_seconds(secs, self.start_bpm);
        };
        match self.place_of_secs(secs, hint) {
            Place::Before => time::beat_at_seconds(secs, self.start_bpm),
            Place::In(i) => {
                let s = &self.segments[i];
                s.start_beat + s.beats_in(secs - s.start_secs)
            }
            Place::After => {
                last.end_beat + time::beat_at_seconds(secs - last.end_secs(), last.to_bpm)
            }
        }
    }

    pub(crate) fn bpm_at_hinted(&self, beat: f64, hint: Option<&SegmentHint>) -> f64 {
        let Some(last) = self.segments.last() else {
            return self.start_bpm;
        };
        match self.place_of_beat(beat, hint) {
            Place::Before => self.start_bpm,
            Place::In(i) => {
                let s = &self.segments[i];
                s.bpm_in(beat - s.start_beat)
            }
            Place::After => last.to_bpm,
        }
    }

    /// The number of segments for which `started` holds, found inside `hint` when the hint
    /// brackets the answer, else over all of them. `started` is true for a prefix.
    fn count_started(
        &self,
        hint: Option<&SegmentHint>,
        started: impl Fn(&Segment) -> bool,
    ) -> usize {
        let segs = &self.segments;
        if let Some(h) = hint {
            let (lo, hi) = (h.start.min(segs.len()), h.end.min(segs.len()));
            if (lo == 0 || started(&segs[lo - 1])) && (hi == segs.len() || !started(&segs[hi])) {
                return lo + segs[lo..hi].partition_point(started);
            }
        }
        segs.partition_point(started)
    }

    fn place_of_beat(&self, beat: f64, hint: Option<&SegmentHint>) -> Place {
        match self.count_started(hint, |s| s.start_beat <= beat) {
            0 => Place::Before,
            n if beat >= self.segments[n - 1].end_beat => Place::After,
            n => Place::In(n - 1),
        }
    }

    fn place_of_secs(&self, secs: f64, hint: Option<&SegmentHint>) -> Place {
        match self.count_started(hint, |s| s.start_secs <= secs) {
            0 => Place::Before,
            n if n == self.segments.len() && secs >= self.segments[n - 1].end_secs() => {
                Place::After
            }
            n => Place::In(n - 1),
        }
    }
}

fn fill_start_secs(segments: &mut [Segment]) {
    let mut secs = 0.0;
    for s in segments {
        s.start_secs = secs;
        secs += s.secs_in(s.len());
    }
}

/// How a curve piece's tempo runs over its beats.
pub(crate) enum Shape<'a> {
    /// Linear in BPM over beats: one exact segment.
    Straight { from_bpm: f64, to_bpm: f64 },
    /// Any function from an absolute beat to BPM, cut by the error bound.
    Curved(&'a dyn Fn(f64) -> f64),
}

/// A beat span and its tempo; a list of pieces is contiguous and starts at beat 0.
pub(crate) struct CurvePiece<'a> {
    pub start_beat: f64,
    pub end_beat: f64,
    pub shape: Shape<'a>,
}

/// The result of [`cut`].
pub(crate) struct Cut {
    pub segments: Vec<Segment>,
    /// The tolerance that was met (the default, or a doubling of it).
    pub tolerance_bpm: f64,
    /// Whether the tolerance had to be doubled to stay within [`MAX_SEGMENTS`].
    pub widened: bool,
}

fn clamp_played(bpm: f64) -> f64 {
    if bpm.is_nan() {
        PLAYED_BPM_FLOOR
    } else {
        bpm.clamp(PLAYED_BPM_FLOOR, PLAYED_BPM_CEILING)
    }
}

/// Segments whose line is within [`CUT_TOLERANCE_BPM`] of `pieces`' true tempo (played tempo
/// clamped to the floor and ceiling), at most [`MAX_SEGMENTS`] of them, doubling the tolerance
/// until that holds. Straight pieces are exact. Pieces beyond the cap on their own cannot be
/// reduced; the caller keeps them below it.
pub(crate) fn cut(pieces: &[CurvePiece]) -> Cut {
    let mut tolerance_bpm = CUT_TOLERANCE_BPM;
    loop {
        let widened = tolerance_bpm > CUT_TOLERANCE_BPM;
        if let Some(segments) = cut_within(pieces, tolerance_bpm) {
            return Cut {
                segments,
                tolerance_bpm,
                widened,
            };
        }
        tolerance_bpm *= 2.0;
        if tolerance_bpm > PLAYED_BPM_CEILING {
            // Every curved span is one segment by now; only straight pieces are left over.
            let mut segments = cut_within(pieces, f64::INFINITY).unwrap_or_default();
            segments.truncate(MAX_SEGMENTS);
            return Cut {
                segments,
                tolerance_bpm,
                widened: true,
            };
        }
    }
}

/// `None` as soon as more than [`MAX_SEGMENTS`] would result.
fn cut_within(pieces: &[CurvePiece], tolerance_bpm: f64) -> Option<Vec<Segment>> {
    let mut out: Vec<Segment> = Vec::new();
    for p in pieces {
        if p.end_beat <= p.start_beat {
            continue;
        }
        debug_assert!(out
            .last()
            .map_or(p.start_beat == 0.0, |s| s.end_beat == p.start_beat));
        match &p.shape {
            Shape::Straight { from_bpm, to_bpm } => out.push(Segment {
                start_beat: p.start_beat,
                end_beat: p.end_beat,
                from_bpm: clamp_played(*from_bpm),
                to_bpm: clamp_played(*to_bpm),
                start_secs: 0.0,
            }),
            Shape::Curved(f) => {
                let at = |b: f64| clamp_played(f(b));
                split(
                    &at,
                    p.start_beat,
                    p.end_beat,
                    (at(p.start_beat), at(p.end_beat)),
                    tolerance_bpm,
                    &mut out,
                )?;
            }
        }
        if out.len() > MAX_SEGMENTS {
            return None;
        }
    }
    fill_start_secs(&mut out);
    Some(out)
}

/// Appends the segments for `[a, b]`, whose end tempos are `ends`, splitting at the middle
/// while the line misses the curve by more than `tol`.
fn split(
    at: &dyn Fn(f64) -> f64,
    a: f64,
    b: f64,
    ends: (f64, f64),
    tol: f64,
    out: &mut Vec<Segment>,
) -> Option<()> {
    if out.len() > MAX_SEGMENTS {
        return None;
    }
    let (fa, fb) = ends;
    let miss = (1..CUT_SAMPLES).any(|k| {
        let u = k as f64 / CUT_SAMPLES as f64;
        (at(a + (b - a) * u) - (fa + (fb - fa) * u)).abs() > tol
    });
    if !miss || b - a < 2.0 * MIN_SPAN_BEATS {
        out.push(Segment {
            start_beat: a,
            end_beat: b,
            from_bpm: fa,
            to_bpm: fb,
            start_secs: 0.0,
        });
        return Some(());
    }
    let mid = a + (b - a) / 2.0;
    let fm = at(mid);
    split(at, a, mid, (fa, fm), tol, out)?;
    split(at, mid, b, (fm, fb), tol, out)
}

#[cfg(test)]
mod tests;
