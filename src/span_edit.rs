//! The time-span editing every placed clip and every piano-roll note
//! shares: snapping a beat to the grid, the shortest a span may get, and
//! moving one edge with the other fixed. Clips add their trim offset on
//! top (`clip_placement`), notes their multi-selection fan-out
//! (`piano_roll::edit_ops`); identity, pitch, loops and the gesture state
//! machines stay with each kind.
//!
//! The one snap rule: a position snaps to the nearest of the grid lines
//! (`1/division` of a quarter) and the bar lines of the meter. Bars are
//! always part of the grid; beat-unit lines catch only where they are
//! grid lines too. In every meter whose bar lines are already grid lines
//! (all of `/4`, 6/8 and 12/8 with any division) the bar candidate is
//! never even computed, so those snap exactly as a plain grid does; in
//! 7/8 with a division of 1 or 3 the 3.5-quarter bar line now catches.

use crate::time_signature::TimeSignature;

/// The fine nudge with the precision modifier: a 192nd note, the finest
/// step that divides every grid option (1, 2, 3, 4, 6, 8, 12 per beat),
/// about 10 ms at 120 BPM, independent of the grid.
pub(crate) const FINE_NUDGE_BEATS: f64 = 1.0 / 48.0;

/// The shortest a span may get with snapping off (Alt).
pub(crate) const MIN_UNSNAPPED_SPAN: f32 = 1.0 / 128.0;

/// What a position snaps to: `division` grid lines per quarter plus the
/// bar lines of `meter`, counted from the frame's own beat 0 shifted by
/// `offset` (the frame position of local beat 0). The Tracks pane works
/// in song beats (offset 0), the piano roll in clip content beats (offset
/// 0, bars from the content start), and a placed automation clip's lane
/// in its content time with `offset` the song beat of content 0, so its
/// points land on the song's bars. A frame whose unit isn't a quarter
/// sets `scale`, the quarters per unit: the Wummsgeber's shape works in
/// fractions of its cycle, `scale` the cycle's length.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SnapGrid {
    pub division: u32,
    pub meter: TimeSignature,
    pub offset: f32,
    pub scale: f32,
}

impl SnapGrid {
    pub(crate) const fn new(division: u32, meter: TimeSignature) -> Self {
        Self {
            division,
            meter,
            offset: 0.0,
            scale: 1.0,
        }
    }

    /// The same grid seen from a frame whose beat 0 sits at `offset`.
    pub(crate) const fn with_offset(self, offset: f32) -> Self {
        Self { offset, ..self }
    }

    /// The same grid seen from a frame whose unit is `scale` quarters
    /// (frame position `p` is quarter `p * scale + offset`).
    pub(crate) const fn with_scale(self, scale: f32) -> Self {
        Self { scale, ..self }
    }

    /// This grid in quarters, for a scaled one's own rules.
    fn in_quarters(self) -> Self {
        Self { scale: 1.0, ..self }
    }

    /// Whether frame positions are quarters (every frame but a scaled
    /// one; its rules then run unchanged, bit for bit).
    fn unscaled(self) -> bool {
        let usable = self.scale.is_finite() && self.scale > 0.0;
        self.scale == 1.0 || !usable
    }

    /// One grid step in frame units (quarters unless scaled).
    pub(crate) fn step(self) -> f32 {
        let quarters = 1.0 / self.division.max(1) as f32;
        if self.unscaled() {
            quarters
        } else {
            quarters / self.scale
        }
    }

    /// Whether every bar line is a grid line: a bar of `num * 4 / den`
    /// quarters is a whole number of `1/division` steps. Integer maths,
    /// so no rounding decides it.
    fn bars_on_grid(self) -> bool {
        let num = self.meter.num.max(1) as u64;
        let den = self.meter.den.max(1) as u64;
        (num * 4 * self.division.max(1) as u64).is_multiple_of(den)
    }

    fn bar(self) -> f64 {
        self.meter.quarters_per_bar()
    }

    /// `beat` on the nearest grid or bar line.
    fn snap(self, beat: f32) -> f32 {
        if !self.unscaled() {
            return self.in_quarters().snap(beat * self.scale) / self.scale;
        }
        let step = self.step();
        if self.bars_on_grid() && self.offset == 0.0 {
            return (beat / step).round() * step;
        }
        let pos = beat + self.offset;
        let grid = (pos / step).round() * step;
        if self.bars_on_grid() {
            return grid - self.offset;
        }
        let bar = self.bar();
        let bar_line = ((pos as f64 / bar).round() * bar) as f32;
        // The bar only when strictly nearer, so a tie keeps the grid line.
        let nearest = if (pos - bar_line).abs() < (pos - grid).abs() {
            bar_line
        } else {
            grid
        };
        nearest - self.offset
    }

    /// `beat` on the grid line at or before it, unless it lies in the last
    /// third of its cell (then the next line); a bar line at or before
    /// `beat` also counts when it is later than that grid line.
    fn snap_place(self, beat: f32) -> f32 {
        if !self.unscaled() {
            return self.in_quarters().snap_place(beat * self.scale) / self.scale;
        }
        let step = self.step() as f64;
        let pos = (beat + self.offset) as f64;
        // The epsilon keeps exactly two thirds on the left line.
        let grid = ((pos / step + 1.0 / 3.0 - 1e-6).floor() * step) as f32;
        if self.bars_on_grid() {
            return grid - self.offset;
        }
        let bar = self.bar();
        let bar_line = ((pos / bar).floor() * bar) as f32;
        grid.max(bar_line) - self.offset
    }

    /// The last grid or bar line at or before `beat`.
    fn point_at_or_before(self, beat: f32) -> f32 {
        if !self.unscaled() {
            return self.in_quarters().point_at_or_before(beat * self.scale) / self.scale;
        }
        let pos = (beat + self.offset) as f64;
        lines_around(pos, self.step() as f64, self.bar()).0 as f32 - self.offset
    }

    /// The first snap point strictly after `beat` (more than
    /// `MIN_UNSNAPPED_SPAN` later, so float noise on a line isn't "after").
    pub(crate) fn next_point_after(self, beat: f32) -> f32 {
        if !self.unscaled() {
            return self.in_quarters().next_point_after(beat * self.scale) / self.scale;
        }
        let pos = (beat + self.offset) as f64 + MIN_UNSNAPPED_SPAN as f64;
        let (_, after) = lines_around(pos, self.step() as f64, self.bar());
        after as f32 - self.offset
    }

    /// The last snap point strictly before `beat`.
    fn prev_point_before(self, beat: f32) -> f32 {
        if !self.unscaled() {
            return self.in_quarters().prev_point_before(beat * self.scale) / self.scale;
        }
        let pos = (beat + self.offset) as f64 - MIN_UNSNAPPED_SPAN as f64;
        let step = self.step() as f64;
        let grid = ((pos / step).ceil() - 1.0) * step;
        let bar = self.bar();
        let bar_line = ((pos / bar).ceil() - 1.0) * bar;
        grid.max(bar_line) as f32 - self.offset
    }
}

/// The grid's lines around `pos` (quarters from the grid's beat 0): the
/// line at or before it and the first line strictly after it, where the
/// lines are the multiples of `step` and of `bar`. Both the snap grid and
/// Grid assist's steps (`grid_assist::step_at`) find their lines here.
pub(crate) fn lines_around(pos: f64, step: f64, bar: f64) -> (f64, f64) {
    let at_or_before = line_at_or_before(pos, step).max(line_at_or_before(pos, bar));
    let after = line_after(pos, step).min(line_after(pos, bar));
    (at_or_before, after)
}

/// The largest multiple of `spacing` at or before `pos`.
fn line_at_or_before(pos: f64, spacing: f64) -> f64 {
    let k = index_at_or_before(pos, spacing);
    k * spacing
}

/// The smallest multiple of `spacing` strictly after `pos`.
fn line_after(pos: f64, spacing: f64) -> f64 {
    let k = index_at_or_before(pos, spacing) + 1.0;
    k * spacing
}

/// The `k` of the last line `k * spacing` at or before `pos`. The quotient
/// `pos / spacing` can round across an integer (a line `3 * (1/3)` divides
/// back to just under 3), so the line itself, as the product it is, decides.
fn index_at_or_before(pos: f64, spacing: f64) -> f64 {
    let mut k = (pos / spacing).floor();
    if k * spacing > pos {
        k -= 1.0;
    } else if (k + 1.0) * spacing <= pos {
        k += 1.0;
    }
    k
}

/// `beat` on the nearest grid or bar line of `grid` when `enabled`, else
/// unchanged.
pub(crate) fn snap(beat: f32, grid: SnapGrid, enabled: bool) -> f32 {
    if !enabled {
        return beat;
    }
    grid.snap(beat)
}

/// The grid or bar line at or left of `beat` when `enabled`, else `beat` itself: where a
/// listen press starts, never ahead of the pointer.
pub(crate) fn snap_floor(beat: f32, grid: SnapGrid, enabled: bool) -> f32 {
    if !enabled {
        return beat;
    }
    grid.point_at_or_before(beat)
}

/// Where a note or clip being *placed* at `beat` lands: like `snap`, but
/// biased left. A click in the first two thirds of a cell takes the cell's
/// left line, so placing a thing under the cursor rarely jumps ahead of
/// where the eye is; moves of existing things keep `snap`'s nearest
/// rounding so a drag feels symmetric.
pub(crate) fn snap_place(beat: f32, grid: SnapGrid, enabled: bool) -> f32 {
    if !enabled {
        return beat;
    }
    grid.snap_place(beat)
}

/// The shortest a span may get anywhere: one grid division while
/// snapping, else `MIN_UNSNAPPED_SPAN`. A span next to a bar line that
/// falls between grid lines may get shorter (`min_length_from`).
pub(crate) fn min_span(grid: SnapGrid, snap_enabled: bool) -> f32 {
    if snap_enabled {
        grid.step()
    } else {
        MIN_UNSNAPPED_SPAN
    }
}

/// The shortest a span starting at `start` may get when its end moves:
/// `min_span`, or, while snapping in a meter whose bar lines fall between
/// grid lines, the distance to the next snap point if that is nearer (so
/// an end snapped onto the 3.5 bar line of 7/8 on a quarter grid stays
/// there instead of being pushed out to a whole division).
pub(crate) fn min_length_from(start: f32, grid: SnapGrid, snap_enabled: bool) -> f32 {
    let floor = min_span(grid, snap_enabled);
    if !snap_enabled || grid.bars_on_grid() {
        return floor;
    }
    floor.min(grid.next_point_after(start) - start)
}

/// `min_length_from`'s mirror for a span ending at `end` whose start moves.
pub(crate) fn min_length_to(end: f32, grid: SnapGrid, snap_enabled: bool) -> f32 {
    let floor = min_span(grid, snap_enabled);
    if !snap_enabled || grid.bars_on_grid() {
        return floor;
    }
    floor.min(end - grid.prev_point_before(end))
}

/// Moves a span's left edge by `delta` beats with its end fixed: the new
/// start snapped, never below beat 0, and never closer to the end than
/// `min_length_to` (or the span's own length, if already shorter).
/// Returns `(start, length)`.
pub(crate) fn resize_left(
    start: f32,
    length: f32,
    delta: f32,
    grid: SnapGrid,
    snap_enabled: bool,
) -> (f32, f32) {
    let end = start + length;
    let min_len = min_length_to(end, grid, snap_enabled).min(length.max(0.0));
    let new_start = snap(start + delta, grid, snap_enabled)
        .max(0.0)
        .min((end - min_len).max(0.0));
    (new_start, end - new_start)
}

/// Moves a span's right edge by `delta` beats with its start fixed: the
/// new end snapped, the length kept between `min_length_from` (or
/// `max_length`, if smaller) and `max_length`. Returns the new length.
pub(crate) fn resize_right(
    start: f32,
    length: f32,
    delta: f32,
    grid: SnapGrid,
    snap_enabled: bool,
    max_length: f32,
) -> f32 {
    let min_len = min_length_from(start, grid, snap_enabled).min(max_length.max(0.0));
    let end = snap(start + length + delta, grid, snap_enabled);
    (end - start).clamp(min_len, max_length)
}

/// Cuts `item` at each of `beats` (ascending), each cut splitting the part on the right
/// through `split` (the two halves, or `None` when the beat cuts nothing; the left half
/// carries the old identity). With `drop_shorter` an item cut into exactly two parts loses
/// the shorter by `len` (of two equal ones, the right). `None` when nothing was cut.
pub(crate) fn cut_parts<T: Clone>(
    item: &T,
    beats: &[f32],
    mut split: impl FnMut(&T, f32) -> Option<(T, T)>,
    len: impl Fn(&T) -> f32,
    drop_shorter: bool,
) -> Option<Vec<T>> {
    let mut parts = vec![item.clone()];
    for &beat in beats {
        if let Some((left, right)) = split(parts.last()?, beat) {
            parts.pop();
            parts.extend([left, right]);
        }
    }
    if parts.len() == 1 {
        return None;
    }
    if drop_shorter && parts.len() == 2 {
        let left_shorter = len(&parts[0]) < len(&parts[1]) - 1e-6;
        parts.remove(usize::from(!left_shorter));
    }
    Some(parts)
}

/// Where a repeating cut at `beat` cuts an item ending at `end`: there and on every grid line
/// after it before the end.
pub(crate) fn repeat_cut_beats(end: f32, beat: f32, grid: SnapGrid) -> Vec<f32> {
    let end = end - MIN_UNSNAPPED_SPAN;
    let mut beats = vec![beat];
    let mut at = grid.next_point_after(beat);
    while at <= end {
        beats.push(at);
        at = grid.next_point_after(at);
    }
    beats
}

/// One slot a paint drag has just reached: slot `index` starts at
/// `first_start + index * length`; `paint` is false when a note of the row overlaps it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PaintSlot {
    pub(crate) index: i32,
    pub(crate) start: f32,
    pub(crate) paint: bool,
}

/// The slots a paint drag reaches with the pointer at `pointer_beat`, notes `length` long laid
/// back to back from `first_start`: every slot from the first note's (index 0) to the one under
/// the pointer, on either side, in order outward, except those already `visited` and those
/// whose start lies outside `range` (the clip's beats, end excluded). `row` holds the
/// `(start, length)` of every note on the row the slots land on; a slot any of them overlaps,
/// even partly, is reached but not painted.
fn paint_slots(
    first_start: f32,
    length: f32,
    pointer_beat: f32,
    range: (f32, f32),
    visited: &[i32],
    row: &[(f32, f32)],
) -> Vec<PaintSlot> {
    const EPS: f32 = 1e-4;
    if length <= EPS {
        return Vec::new();
    }
    let slot_start = |k: i32| first_start + k as f32 * length;
    // The pointer's slot, held to the slots whose start is inside the range, so a far pointer
    // never walks slots that cannot be painted.
    let lowest = ((range.0 - first_start - EPS) / length).ceil() as i32;
    let highest = ((range.1 - first_start - EPS) / length).ceil() as i32 - 1;
    let under = ((pointer_beat - first_start) / length).floor() as i32;
    let reach = under.clamp(lowest.min(0), highest.max(0));
    let indices: Vec<i32> = if reach >= 0 {
        (0..=reach).collect()
    } else {
        (reach..=0).rev().collect()
    };
    indices
        .into_iter()
        .filter(|k| !visited.contains(k) && (lowest..=highest).contains(k))
        .map(|index| {
            let start = slot_start(index);
            let end = start + length;
            let paint = row
                .iter()
                .all(|&(s, l)| s >= end - EPS || s + l <= start + EPS);
            PaintSlot {
                index,
                start,
                paint,
            }
        })
        .collect()
}

/// A paint drag's fixed layout and what it has reached: slots `step` long back to back from
/// `first`, each visited once (a note painter on a piano roll row, a clip stamper on a lane).
#[derive(Clone, Debug)]
pub(crate) struct PaintRun {
    pub(crate) first: f32,
    pub(crate) step: f32,
    visited: Vec<i32>,
}

impl PaintRun {
    pub(crate) fn new(first: f32, step: f32) -> Self {
        Self {
            first,
            step,
            visited: Vec::new(),
        }
    }

    /// The slots newly reached with the pointer at `pointer_beat` (`paint_slots`), now visited,
    /// so none is reached again whichever row or lane the caller lands them on.
    pub(crate) fn reach(
        &mut self,
        pointer_beat: f32,
        range: (f32, f32),
        row: &[(f32, f32)],
    ) -> Vec<PaintSlot> {
        let slots = paint_slots(
            self.first,
            self.step,
            pointer_beat,
            range,
            &self.visited,
            row,
        );
        self.visited.extend(slots.iter().map(|s| s.index));
        slots
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOUR: SnapGrid = SnapGrid::new(4, TimeSignature::COMMON);

    fn grid(division: u32, num: u32, den: u32) -> SnapGrid {
        SnapGrid::new(division, TimeSignature::new(num, den))
    }

    /// The pre-meter rule, kept to prove the meters it can't change.
    fn plain_grid_snap(beat: f32, division: u32) -> f32 {
        let step = 1.0 / division.max(1) as f32;
        (beat / step).round() * step
    }

    #[test]
    fn snap_floor_takes_the_line_at_or_left_of_the_beat_unless_snapping_is_bypassed() {
        let precision_held = crate::controls::current().snap(true, &egui::Modifiers::SHIFT);
        for (beat, snapping, want) in [
            (2.25, true, 2.25),
            (2.4, true, 2.25),
            (2.499, true, 2.25),
            (2.249, true, 2.0),
            (2.4, false, 2.4),
            (2.4, precision_held, 2.4),
        ] {
            assert_eq!(
                snap_floor(beat, FOUR, snapping),
                want,
                "{beat} snapping {snapping}"
            );
        }
        // A bar line off the grid's steps still counts: 5/8 bars have 2.5-beat lines.
        assert_eq!(snap_floor(2.6, grid(1, 5, 8), true), 2.5);
    }

    #[test]
    fn snap_place_takes_the_left_line_through_two_thirds_of_a_cell() {
        // Quarter grid: a cell is 0.25 beat wide, so fractions scale by it.
        let at = |fraction: f32| snap_place(2.0 + fraction * 0.25, FOUR, true);
        assert_eq!(at(0.0), 2.0);
        assert_eq!(at(0.3), 2.0);
        assert_eq!(at(0.65), 2.0);
        assert_eq!(at(0.7), 2.25);
        assert_eq!(at(0.99), 2.25);
        assert_eq!(
            snap_place(2.0 + 0.25 * 2.0 / 3.0, FOUR, true),
            2.0,
            "exactly two thirds"
        );
        assert_eq!(snap_place(0.1, FOUR, false), 0.1, "off: untouched");
        assert_eq!(snap_place(0.0, FOUR, true), 0.0);
        assert_eq!(
            snap_place(0.2, FOUR, true),
            0.25,
            "past two thirds of the first cell"
        );
    }

    #[test]
    fn snap_place_counts_a_bar_line_between_grid_lines() {
        let seven_eight = grid(1, 7, 8);
        assert_eq!(snap_place(3.6, seven_eight, true), 3.5);
        assert_eq!(snap_place(3.4, seven_eight, true), 3.0);
    }

    #[test]
    fn snap_rounds_to_the_grid_only_when_enabled() {
        assert_eq!(snap(1.13, FOUR, true), 1.25);
        assert_eq!(snap(1.13, FOUR, false), 1.13);
        assert_eq!(
            snap(1.13, SnapGrid::new(0, TimeSignature::COMMON), true),
            1.0,
            "a zero division is one per beat"
        );
    }

    #[test]
    fn seven_eight_bar_lines_catch_on_a_grid_that_misses_them() {
        for division in [1, 3] {
            let g = grid(division, 7, 8);
            assert_eq!(snap(3.45, g, true), 3.5, "division {division}");
            assert_eq!(snap(3.55, g, true), 3.5, "division {division}");
            assert_eq!(snap(10.54, g, true), 10.5, "division {division}");
        }
        // Away from a bar line the grid still wins.
        assert_eq!(snap(3.36, grid(3, 7, 8), true), plain_grid_snap(3.36, 3));
        assert_eq!(snap(2.2, grid(1, 7, 8), true), 2.0);
        // Beat-unit lines (eighths) don't catch unless they are grid lines.
        assert_eq!(snap(1.45, grid(1, 7, 8), true), 1.0);
        // On a grid that holds its bar lines (division 2) 7/8 is a plain grid.
        assert_eq!(snap(3.45, grid(2, 7, 8), true), 3.5);
        assert_eq!(snap(3.3, grid(2, 7, 8), true), 3.5);
    }

    #[test]
    fn meters_whose_bars_are_grid_lines_snap_bit_for_bit_as_before() {
        let meters = [(4, 4), (3, 4), (5, 4), (2, 4), (2, 2), (6, 8), (12, 8)];
        for (num, den) in meters {
            for division in [0, 1, 2, 3, 4, 6, 8, 12, 16, 32] {
                let g = grid(division, num, den);
                for i in -100..20_000 {
                    // An irregular walk, so values fall between and on lines.
                    let beat = i as f32 * 0.013_7 + (i % 7) as f32 * 0.001;
                    let new = snap(beat, g, true);
                    let old = plain_grid_snap(beat, division);
                    assert_eq!(
                        new.to_bits(),
                        old.to_bits(),
                        "{num}/{den} /{division} @ {beat}"
                    );
                    assert_eq!(min_length_from(beat, g, true), min_span(g, true));
                    assert_eq!(min_length_to(beat, g, true), min_span(g, true));
                }
            }
        }
    }

    #[test]
    fn an_offset_frame_snaps_to_the_song_grid() {
        // Local 0 at song beat 0.3: local 0.8 is song 1.1, on beat 1.
        let g = SnapGrid::new(1, TimeSignature::COMMON).with_offset(0.3);
        assert!((snap(0.8, g, true) - 0.7).abs() < 1e-6);
        // In 7/8 the song's bar line at 3.5 is local 3.2.
        let g = grid(1, 7, 8).with_offset(0.3);
        assert!((snap(3.25, g, true) - 3.2).abs() < 1e-6);
    }

    #[test]
    fn the_left_edge_keeps_the_end_and_the_floor() {
        assert_eq!(resize_left(1.0, 2.0, 0.6, FOUR, true), (1.5, 1.5));
        // Never past the end minus one division, nor below beat 0.
        assert_eq!(resize_left(1.0, 2.0, 5.0, FOUR, true), (2.75, 0.25));
        assert_eq!(resize_left(1.0, 2.0, -5.0, FOUR, true), (0.0, 3.0));
        // A span already shorter than the floor can't grow negative.
        let (start, len) = resize_left(1.0, 0.1, 1.0, FOUR, true);
        assert!(start == 1.0 && (len - 0.1).abs() < 1e-6, "{start}, {len}");
    }

    #[test]
    fn the_right_edge_snaps_the_end() {
        let len = resize_right(0.1, 1.0, 0.5, FOUR, true, f32::MAX);
        assert!((0.1 + len - 1.5).abs() < 1e-6);
        assert_eq!(resize_right(0.0, 1.0, -5.0, FOUR, true, f32::MAX), 0.25);
        assert_eq!(resize_right(0.0, 1.0, 5.0, FOUR, true, 2.0), 2.0);
    }

    #[test]
    fn a_seven_eight_bar_line_is_a_reachable_edge_on_a_quarter_grid() {
        let g = grid(1, 7, 8);
        // From 3..4, the end dragged onto the 3.5 bar line stays there.
        assert_eq!(resize_right(3.0, 1.0, -0.45, g, true, f32::MAX), 0.5);
        // Further left it stops at the bar line, the nearest snap point.
        assert_eq!(resize_right(3.0, 1.0, -0.9, g, true, f32::MAX), 0.5);
        // The start dragged onto it from 3..4 likewise.
        assert_eq!(resize_left(3.0, 1.0, 0.45, g, true), (3.5, 0.5));
        assert_eq!(resize_left(3.0, 1.0, 0.9, g, true), (3.5, 0.5));
        // From the bar line itself the next point is the grid's 4.0.
        assert_eq!(min_length_from(3.5, g, true), 0.5);
        assert_eq!(min_length_from(0.0, g, true), 1.0);
        assert_eq!(min_length_to(4.0, g, true), 0.5);
        assert_eq!(min_length_from(3.0, g, false), MIN_UNSNAPPED_SPAN);
    }

    /// A frame whose unit is a 4-quarter cycle: a quarter grid at
    /// sixteenths divides it into 16, so 0.3 of the cycle lands on 0.3125,
    /// and the step reads in cycles. In 7/8 the 3.5-quarter bar line sits
    /// at 0.875 of the same cycle. Scale 1 is the plain grid.
    #[test]
    fn a_scaled_frame_snaps_in_its_own_units() {
        let cycle = FOUR.with_scale(4.0);
        assert_eq!(cycle.step(), 1.0 / 16.0);
        assert_eq!(snap(0.3, cycle, true), 0.3125);
        assert_eq!(snap(0.97, cycle, true), 1.0);
        let seven = grid(1, 7, 8).with_scale(4.0);
        assert_eq!(snap(0.86, seven, true), 0.875);
        assert_eq!(min_length_from(0.75, seven, true), 0.125);
        assert_eq!(FOUR.with_scale(1.0), FOUR);
        for beat in [0.1, 1.37, 3.9] {
            assert_eq!(
                snap(beat, FOUR.with_scale(1.0), true),
                snap(beat, FOUR, true)
            );
        }
    }

    #[test]
    fn a_repeating_cut_falls_on_every_grid_line_before_the_notes_end() {
        assert_eq!(
            repeat_cut_beats(2.0, 0.75, grid(2, 4, 4)),
            vec![0.75, 1.0, 1.5]
        );
        assert_eq!(repeat_cut_beats(2.0, 1.5, grid(2, 4, 4)), vec![1.5]);
    }

    fn starts(slots: &[PaintSlot]) -> Vec<(i32, f32, bool)> {
        slots.iter().map(|s| (s.index, s.start, s.paint)).collect()
    }

    #[test]
    fn paint_slots_to_the_right_reach_up_to_the_slot_under_the_pointer() {
        let slots = paint_slots(1.0, 0.5, 2.3, (0.0, 16.0), &[], &[]);
        assert_eq!(
            starts(&slots),
            [(0, 1.0, true), (1, 1.5, true), (2, 2.0, true)]
        );
        // The slots already visited are not reached again.
        let slots = paint_slots(1.0, 0.5, 2.6, (0.0, 16.0), &[0, 1, 2], &[]);
        assert_eq!(starts(&slots), [(3, 2.5, true)]);
    }

    #[test]
    fn paint_slots_to_the_left_of_the_first_note_run_leftwards() {
        let slots = paint_slots(2.0, 0.5, 1.2, (0.0, 16.0), &[0], &[]);
        assert_eq!(starts(&slots), [(-1, 1.5, true), (-2, 1.0, true)]);
    }

    #[test]
    fn a_paint_slot_overlapping_a_note_of_the_row_is_reached_but_skipped() {
        // A note from 1.25 to 1.75 overlaps slots 1.0..1.5 and 1.5..2.0; one ending exactly at
        // a slot's start does not.
        let row = [(1.25, 0.5), (2.0, 0.5)];
        let slots = paint_slots(0.0, 0.5, 2.9, (0.0, 16.0), &[], &row);
        assert_eq!(
            starts(&slots),
            [
                (0, 0.0, true),
                (1, 0.5, true),
                (2, 1.0, false),
                (3, 1.5, false),
                (4, 2.0, false),
                (5, 2.5, true)
            ]
        );
    }

    #[test]
    fn no_paint_slot_starts_outside_the_clip() {
        // Left of beat 0 and from the range's end on, nothing is reached however far the
        // pointer goes.
        let slots = paint_slots(1.0, 1.0, -5.0, (0.0, 4.0), &[0], &[]);
        assert_eq!(starts(&slots), [(-1, 0.0, true)]);
        let slots = paint_slots(1.0, 1.0, 50.0, (0.0, 4.0), &[0], &[]);
        assert_eq!(starts(&slots), [(1, 2.0, true), (2, 3.0, true)]);
        assert!(paint_slots(1.0, 0.0, 3.0, (0.0, 4.0), &[], &[]).is_empty());
    }
}
