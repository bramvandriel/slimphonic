//! The tempo row's values: the two axes, the tempo heard at a beat, and the compile of the
//! row into a [`TempoMap`]. GUI thread only: the audio thread plays the compiled map and never
//! sees a tempo clip (`evaluate_track` is untouched).
//!
//! A tempo clip's points are 0..100 % of the BPM axis (`TEMPO_RANGE`, linear); an adjustment
//! clip's are 0..100 % of the factor axis (log2, 50 % is 1.0, 0 % is 0.5x, 100 % is 2x). The
//! tempo heard at a beat is the tempo clips' crossfaded, holding value (the start tempo before
//! the first) times every adjustment covering the beat.

use super::{evaluate_track, PlacedAutomationClip, PlacedAutomationTrack};
use crate::tempo_map::{self, CurvePiece, Shape, TempoMap};
use crate::time::TEMPO_RANGE;

/// A tempo this close to the start tempo is the start tempo, so a clip drawn at the start
/// tempo compiles to the flat map.
const EXACT_BPM: f32 = 1e-4;
/// A factor this close to 1 is 1: a neutral adjustment changes nothing.
const EXACT_FACTOR: f32 = 1e-6;

/// BPM of a point on a tempo clip's axis.
pub(crate) fn bpm_of_percent(percent: f32) -> f32 {
    let (low, high) = (*TEMPO_RANGE.start(), *TEMPO_RANGE.end());
    low + percent / 100.0 * (high - low)
}

/// The axis position (0..100) of `bpm`.
#[cfg_attr(not(test), allow(dead_code))] // the editor's axis and snap (B3)
pub(crate) fn percent_of_bpm(bpm: f32) -> f32 {
    let (low, high) = (*TEMPO_RANGE.start(), *TEMPO_RANGE.end());
    (bpm - low) / (high - low) * 100.0
}

/// The factor of a point on an adjustment clip's axis: 2^((v - 50) / 50).
pub(crate) fn factor_of_percent(percent: f32) -> f32 {
    ((percent - 50.0) / 50.0).exp2()
}

/// The axis position (0..100) of `factor`.
#[cfg_attr(not(test), allow(dead_code))] // the editor's axis and snap (B3)
pub(crate) fn percent_of_factor(factor: f32) -> f32 {
    factor.log2() * 50.0 + 50.0
}

/// The tempo row's clips resolved to song beats: the tempo clips as a lane (they crossfade
/// where they overlap and hold their last value after), the adjustments as plain placements
/// (they multiply, never blend).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct PlacedTempoRow {
    pub tempo: PlacedAutomationTrack,
    pub adjustments: Vec<PlacedAutomationClip>,
}

impl PlacedTempoRow {
    pub(crate) fn new(
        tempo: Vec<PlacedAutomationClip>,
        adjustments: Vec<PlacedAutomationClip>,
    ) -> Self {
        Self {
            tempo: PlacedAutomationTrack::new(None, tempo),
            adjustments,
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.tempo.clips.is_empty() && self.adjustments.is_empty()
    }
}

/// The tempo heard at `beat`, in BPM: the tempo clips' value (else `start_bpm`) times every
/// adjustment covering the beat. `f32` beats like `evaluate_track`; exactly `start_bpm` when
/// the tempo clips sit on it and the adjustments are neutral.
pub(crate) fn evaluate_tempo_row(row: &PlacedTempoRow, start_bpm: f32, beat: f32) -> f64 {
    let held = evaluate_track(&row.tempo, beat).map_or(start_bpm, bpm_of_percent);
    let base = if (held - start_bpm).abs() < EXACT_BPM {
        start_bpm
    } else {
        held
    };
    let mut factor = 1.0_f32;
    for clip in row
        .adjustments
        .iter()
        .filter(|c| beat >= c.start_beats && beat < c.end_beats())
    {
        if let Some(value) = clip.value_at(beat) {
            let f = factor_of_percent(value);
            if (f - 1.0).abs() >= EXACT_FACTOR {
                factor *= f;
            }
        }
    }
    if (factor - 1.0).abs() < EXACT_FACTOR {
        factor = 1.0;
    }
    f64::from(base) * f64::from(factor)
}

/// The tempo heard at a beat inside one piece of the cut.
type TempoAt<'a> = Box<dyn Fn(f64) -> f64 + 'a>;

/// A compiled row.
pub(crate) struct Compiled {
    pub map: TempoMap,
    /// The cut had to double its tolerance to stay within `MAX_SEGMENTS`.
    pub widened: bool,
}

/// The tempo map the row plays: a flat map at `follow_bpm` while a MIDI clock drives the tempo
/// (the clock is an input, never a second writer), else the row cut into segments on
/// [`tempo_map::cut`] (the start tempo before the first change, the last tempo clip's value
/// after the last). A row that never leaves `start_bpm` compiles to the flat map.
pub(crate) fn compile(row: &PlacedTempoRow, start_bpm: f32, follow_bpm: Option<f32>) -> Compiled {
    let flat = |bpm: f32| Compiled {
        map: TempoMap::flat(f64::from(bpm)),
        widened: false,
    };
    if let Some(bpm) = follow_bpm {
        return flat(bpm);
    }
    if row.is_empty() {
        return flat(start_bpm);
    }
    let marks = breakpoints(row);
    let past_all = *marks.last().unwrap_or(&0.0);
    let ends_at = |i: usize| marks.get(i + 1).copied();
    let mut curves: Vec<(f64, f64, TempoAt)> = Vec::new();
    for (i, &a) in marks.iter().enumerate() {
        let Some(b) = ends_at(i) else { break };
        // A beat at the piece's end belongs to the next piece: read the value just before it.
        let last = (b as f32).next_down();
        curves.push((
            a,
            b,
            Box::new(move |x| {
                let beat = if x >= b { last } else { x as f32 };
                evaluate_tempo_row(row, start_bpm, beat)
            }),
        ));
    }
    let after = evaluate_tempo_row(row, start_bpm, past_all as f32);
    let mut pieces: Vec<CurvePiece> = curves
        .iter()
        .map(|(a, b, f)| CurvePiece {
            start_beat: *a,
            end_beat: *b,
            shape: Shape::Curved(f.as_ref()),
        })
        .collect();
    // The tempo that holds past every clip.
    pieces.push(CurvePiece {
        start_beat: past_all,
        end_beat: past_all + 1.0,
        shape: Shape::Straight {
            from_bpm: after,
            to_bpm: after,
        },
    });
    let cut = tempo_map::cut(&pieces);
    let segments = merge_constant_runs(cut.segments);
    let start = f64::from(start_bpm);
    let stays_at_start = segments
        .iter()
        .all(|s| s.from_bpm == start && s.to_bpm == start);
    if stays_at_start {
        return flat(start_bpm);
    }
    Compiled {
        map: TempoMap::new(start, segments),
        widened: cut.widened,
    }
}

/// Where the tempo's shape changes, ascending from beat 0: every clip's start and end and
/// every interior point (a curve kinks there). Past `MAX_SEGMENTS / 2` marks the interior
/// points go, so the pieces can always collapse to one segment each.
fn breakpoints(row: &PlacedTempoRow) -> Vec<f64> {
    let clips = || row.tempo.clips.iter().chain(&row.adjustments);
    let mut marks: Vec<f64> = vec![0.0];
    marks.extend(
        clips()
            .flat_map(|c| [c.start_beats, c.end_beats()])
            .map(f64::from),
    );
    let edges = marks.len();
    marks.extend(clips().flat_map(|c| {
        c.points
            .iter()
            .map(move |p| c.origin_beats + p.time_beats)
            .filter(move |t| *t > c.start_beats && *t < c.end_beats())
            .map(f64::from)
    }));
    if marks.len() > tempo_map::MAX_SEGMENTS / 2 {
        marks.truncate(edges);
    }
    marks.retain(|m| m.is_finite() && *m >= 0.0);
    marks.sort_by(f64::total_cmp);
    marks.dedup();
    marks.truncate(tempo_map::MAX_SEGMENTS / 2);
    marks
}

/// Neighbouring segments that hold the same tempo are one segment.
fn merge_constant_runs(segments: Vec<tempo_map::Segment>) -> Vec<tempo_map::Segment> {
    let mut out: Vec<tempo_map::Segment> = Vec::with_capacity(segments.len());
    for s in segments {
        match out.last_mut() {
            Some(prev)
                if prev.from_bpm == prev.to_bpm
                    && s.from_bpm == s.to_bpm
                    && prev.to_bpm == s.from_bpm
                    && prev.end_beat == s.start_beat =>
            {
                prev.end_beat = s.end_beat;
            }
            _ => out.push(s),
        }
    }
    out
}

#[cfg(test)]
mod tests;
