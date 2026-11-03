//! The tempo map: song time (beats) to seconds and back when the tempo changes along the song.
//! Pure and `f64` throughout; the engine reads it through [`SongClock`], and the tempo row's
//! compile (`automation/tempo.rs`) builds it with [`cut`].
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

use crate::time::{self, SECONDS_PER_MINUTE};
use std::ops::Range;

/// The slowest tempo a map may play (`TEMPO_RANGE.start() / 4`: no division by zero, no
/// unbounded holds).
pub(crate) const PLAYED_BPM_FLOOR: f64 = *time::TEMPO_RANGE.start() as f64 / 4.0;
/// The fastest tempo a map may play (`TEMPO_RANGE.end() * 4`).
pub(crate) const PLAYED_BPM_CEILING: f64 = *time::TEMPO_RANGE.end() as f64 * 4.0;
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

#[derive(Clone, Debug)]
pub(crate) struct TempoMap {
    /// The tempo before the first segment's start and, with no segments, everywhere.
    pub start_bpm: f64,
    pub segments: Vec<Segment>,
    /// Which publish of the GUI's this map is (`AudioEngine::publish_tempo`): clip schedules
    /// carry the one they were resolved with. Left out of the equality, so a republish of an
    /// equal map is skipped.
    pub generation: u64,
    /// A hash of what the map plays (`hash_shape`), set where the segments are made: with the
    /// generation it keys the notes' end-second caches. 0 for a flat map.
    shape_id: u64,
}

impl PartialEq for TempoMap {
    fn eq(&self, other: &Self) -> bool {
        self.start_bpm == other.start_bpm && self.segments == other.segments
    }
}

impl TempoMap {
    /// A map at one tempo, everywhere.
    pub(crate) const fn flat(start_bpm: f64) -> Self {
        Self {
            start_bpm,
            segments: Vec::new(),
            generation: 0,
            shape_id: 0,
        }
    }

    /// Hashes what the map plays (the start tempo and every segment, not the generation).
    pub(crate) fn hash_shape(&self, h: &mut impl std::hash::Hasher) {
        use std::hash::Hash;
        self.start_bpm.to_bits().hash(h);
        for s in &self.segments {
            [s.start_beat, s.end_beat, s.from_bpm, s.to_bpm]
                .map(f64::to_bits)
                .hash(h);
        }
    }

    /// No segments: one tempo everywhere, and every lookup is `time.rs`'s.
    pub(crate) const fn is_flat(&self) -> bool {
        self.segments.is_empty()
    }

    /// A map over `segments` (sorted, gap-free from beat 0, positive lengths and tempos); their
    /// `start_secs` are computed here.
    pub(crate) fn new(start_bpm: f64, mut segments: Vec<Segment>) -> Self {
        fill_start_secs(&mut segments);
        let mut map = Self {
            start_bpm,
            segments,
            generation: 0,
            shape_id: 0,
        };
        let mut h = std::collections::hash_map::DefaultHasher::new();
        map.hash_shape(&mut h);
        std::hash::Hasher::write_u8(&mut h, 1);
        map.shape_id = std::hash::Hasher::finish(&h);
        map
    }

    /// Names this map's shape and publish for a cache of values it computed; never 0 (empty),
    /// and 0 for a flat map, whose lookups are cheaper than a cache.
    pub(crate) fn cache_key(&self) -> u64 {
        if self.is_flat() {
            0
        } else {
            (self.shape_id ^ self.generation.wrapping_mul(0x9E37_79B9_7F4A_7C15)) | 1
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

impl TempoMap {
    /// The beats `len_secs` seconds span from song second `from_secs`. A flat map converts the
    /// length alone, as `time.rs` does.
    pub(crate) fn beats_spanned(&self, from_secs: f64, len_secs: f64) -> f64 {
        if self.is_flat() {
            time::beat_at_seconds(len_secs, self.start_bpm)
        } else {
            self.beat_at(from_secs + len_secs) - self.beat_at(from_secs)
        }
    }

    /// The map beats a sample clip at `start_beat` spans, given its length `local_beats` in
    /// beats at the tempo of its start: the length is fixed in seconds there (position-only,
    /// plan section 8), so on a ramp the drawn length is not the stored one. Flat: unchanged.
    pub(crate) fn drawn_len_beats(&self, start_beat: f64, local_beats: f64) -> f64 {
        if self.is_flat() {
            return local_beats;
        }
        let secs = time::seconds_at_beat(local_beats, self.bpm_at(start_beat));
        self.beats_spanned(self.seconds_at(start_beat), secs)
    }

    /// The song seconds between two beats (a flat map converts the length alone).
    pub(crate) fn secs_between(&self, from_beat: f64, to_beat: f64) -> f64 {
        if self.is_flat() {
            time::seconds_at_beat(to_beat - from_beat, self.start_bpm)
        } else {
            self.seconds_at(to_beat) - self.seconds_at(from_beat)
        }
    }

    /// A sample clip's stored length in beats at the tempo of `start_beat` for `secs` seconds
    /// (the unit `drawn_len_beats` takes).
    pub(crate) fn local_beats_of_secs(&self, start_beat: f64, secs: f64) -> f64 {
        time::beat_at_seconds(secs, self.bpm_at(start_beat))
    }

    /// The inverse of `drawn_len_beats`: the stored length of a sample clip at `start_beat`
    /// whose drawn end is `drawn_end_beat`. Flat: the beat difference, unchanged.
    pub(crate) fn local_len_beats(&self, start_beat: f64, drawn_end_beat: f64) -> f64 {
        if self.is_flat() {
            return drawn_end_beat - start_beat;
        }
        self.local_beats_of_secs(start_beat, self.secs_between(start_beat, drawn_end_beat))
    }

    /// The beat `secs` seconds before `beat`. A flat map subtracts in beats, as `time.rs`
    /// converts; otherwise it goes through seconds, so a ramp is followed.
    pub(crate) fn beat_before(&self, beat: f64, secs: f64) -> f64 {
        if self.is_flat() {
            beat - time::beat_at_seconds(secs, self.start_bpm)
        } else {
            self.beat_at(self.seconds_at(beat) - secs)
        }
    }
}

/// A map read at one sample rate, with the segments one block touches (so each lookup searches
/// only those): what the audio thread converts song time with. A flat map gives `time.rs`'s
/// bits. `Copy`, so a `BlockClock` and the tracks' tasks carry it by value.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SongClock<'a> {
    map: &'a TempoMap,
    sample_rate: f64,
    hint: Option<(usize, usize)>,
    /// The tempo of a flat map: its lookups skip the map (the hot case).
    flat_bpm: Option<f64>,
}

impl<'a> SongClock<'a> {
    pub(crate) const fn new(map: &'a TempoMap, sample_rate: f64) -> Self {
        Self {
            map,
            sample_rate,
            hint: None,
            flat_bpm: if map.is_flat() {
                Some(map.start_bpm)
            } else {
                None
            },
        }
    }

    /// The same clock searching only the segments `beat_from..=beat_to` touches; a position
    /// outside them still gets the right answer, from the full search.
    pub(crate) fn hinted(self, beat_from: f64, beat_to: f64) -> Self {
        let h = self.map.hint_for(beat_from, beat_to);
        Self {
            hint: Some((h.start, h.end)),
            ..self
        }
    }

    /// The same clock with a hint spanning both of `self`'s and `other`'s segments, for a
    /// block that wraps (its two stretches of song time).
    pub(crate) fn hinted_over(self, other: Self) -> Self {
        let hint = match (self.hint, other.hint) {
            (Some(a), Some(b)) => Some((a.0.min(b.0), a.1.max(b.1))),
            _ => None,
        };
        Self { hint, ..self }
    }

    pub(crate) fn map(&self) -> &'a TempoMap {
        self.map
    }

    pub(crate) fn sample_rate(&self) -> f64 {
        self.sample_rate
    }

    fn hint_range(&self) -> Option<SegmentHint> {
        self.hint.map(|(lo, hi)| lo..hi)
    }

    #[inline]
    pub(crate) fn seconds_at(&self, beat: f64) -> f64 {
        match self.flat_bpm {
            Some(bpm) => time::seconds_at_beat(beat, bpm),
            None => self.map.seconds_at_hinted(beat, self.hint_range().as_ref()),
        }
    }

    pub(crate) fn bpm_at(&self, beat: f64) -> f64 {
        self.map.bpm_at_hinted(beat, self.hint_range().as_ref())
    }

    /// The exact (fractional) beat that `frame` is at.
    #[inline]
    pub(crate) fn beat_at_frame(&self, frame: f64) -> f64 {
        let secs = frame / self.sample_rate;
        match self.flat_bpm {
            Some(bpm) => time::beat_at_seconds(secs, bpm),
            None => self.map.beat_at_hinted(secs, self.hint_range().as_ref()),
        }
    }

    /// The frame of `beat`, as a position (rounded half down).
    #[inline]
    pub(crate) fn frame_at_beat(&self, beat: f64) -> i64 {
        time::frame_at_seconds(self.seconds_at(beat), self.sample_rate)
    }

    /// The frame of song second `secs`, as `frame_at_beat` rounds it.
    #[inline]
    pub(crate) fn frame_at_secs(&self, secs: f64) -> i64 {
        time::frame_at_seconds(secs, self.sample_rate)
    }

    /// A length in frames: the difference of the two rounded edges.
    pub(crate) fn frames_between(&self, from_beat: f64, to_beat: f64) -> i64 {
        self.frame_at_beat(to_beat) - self.frame_at_beat(from_beat)
    }

    /// The frame of tick `tick` of `ppqn` ticks per quarter. A flat map multiplies out before
    /// the one division (a tick on a frame stays on it); a ramp goes through the tick's beat.
    pub(crate) fn frame_at_tick(&self, tick: i64, ppqn: i64) -> i64 {
        if self.map.is_flat() {
            time::frame_at_tick(tick, ppqn, self.map.start_bpm, self.sample_rate)
        } else {
            self.frame_at_beat(tick as f64 / ppqn as f64)
        }
    }
}

/// 120 up to 180 BPM over the first eight beats, 180 down to 90 over the next eight, 90 after:
/// the ramp the GUI-side readers' tests run on (the GUI publishes only flat maps today).
#[cfg(test)]
pub(crate) fn test_ramp_map() -> TempoMap {
    let segment = |start_beat, end_beat, from_bpm, to_bpm| Segment {
        start_beat,
        end_beat,
        from_bpm,
        to_bpm,
        start_secs: 0.0,
    };
    TempoMap::new(
        120.0,
        vec![
            segment(0.0, 8.0, 120.0, 180.0),
            segment(8.0, 16.0, 180.0, 90.0),
        ],
    )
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
    #[cfg_attr(not(test), allow(dead_code))] // the tests read the tolerance that was met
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
