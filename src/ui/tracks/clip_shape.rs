//! Where a sample clip is seen on its lane: the part of its box that no clip above covers and
//! that is not already shown by a clip below. Where a fade of a clip has a clip below it the
//! two meet along the fade's curve, the level the engine plays. Pure geometry, no painting.

use super::TimelineView;
use crate::clip_mix::ResolvedClip;

/// The columns a clip is seen in: column `k` spans `x0 + k .. x0 + k + 1`, with the y range
/// (top, bottom) drawn there, or none.
pub(super) struct Region {
    x0: f32,
    cols: Vec<Option<(f32, f32)>>,
    box_top: f32,
    box_bottom: f32,
    /// The box runs on past the lane's left or right edge: no side is drawn there.
    cut_left: bool,
    cut_right: bool,
}

/// A clip's own level from its two fades (no declick, no gain), `beat` inside its audible span.
/// A fade shorter than `min_beats` (under 3 px on screen) is a straight edge: level 1.
fn level(r: &ResolvedClip, beat: f64, min_beats: f64) -> f32 {
    let ramp = |into: f64, len: f64, tension: f32| {
        if len > 0.0 && len >= min_beats && into < len {
            curve::clip_fade_shape((into / len) as f32, tension)
        } else {
            1.0
        }
    };
    ramp(beat - r.start_beat, r.fade_in_beats, r.fade_in_tension)
        * ramp(r.end_beat - beat, r.fade_out_beats, r.fade_out_tension)
}

fn holds(r: &ResolvedClip, beat: f64) -> bool {
    r.start_beat <= beat && beat < r.end_beat
}

/// The highest clip below `resolved[me]` (earlier in the stacking order) that plays at `beat`:
/// the one the engine hands over from and to.
pub(super) fn below_at(resolved: &[ResolvedClip], me: usize, beat: f64) -> Option<usize> {
    resolved[..me].iter().rposition(|o| holds(o, beat))
}

/// The y of the signal line at `beat`: the middle of the row of the top clip heard there
/// (`row_mid` by clip id), and over the fades of that clip with a clip below it the way from
/// the lower clip's row middle to its own at the fade's level. `None` where nothing is heard.
pub(super) fn signal_y(
    resolved: &[ResolvedClip],
    row_mid: impl Fn(u64) -> Option<f32>,
    beat: f64,
) -> Option<f32> {
    let top = resolved.iter().rposition(|r| holds(r, beat))?;
    let y_top = row_mid(resolved[top].id)?;
    let Some(below) = below_at(resolved, top, beat) else {
        return Some(y_top);
    };
    let y_below = row_mid(resolved[below].id)?;
    Some(y_below + (y_top - y_below) * level(&resolved[top], beat, 0.0))
}

/// The beats of 3 px on screen: a fade shorter than that is a straight edge, not a border.
fn min_fade_beats(view: TimelineView, lane: egui::Rect) -> f64 {
    f64::from(view.x_to_beat(lane, lane.left() + 3.0) - view.x_to_beat(lane, lane.left()))
}

/// Which sides of `resolved[me]` (fade-in, fade-out) are a border: the fade is at least 3 px
/// long and a clip below plays somewhere in its span, so the two meet along its curve.
pub(super) fn border_sides(
    resolved: &[ResolvedClip],
    me: usize,
    view: TimelineView,
    lane: egui::Rect,
) -> [bool; 2] {
    let (r, min) = (&resolved[me], min_fade_beats(view, lane));
    let side = |from: f64, len: f64| {
        len > 0.0
            && len >= min
            && resolved[..me]
                .iter()
                .any(|o| o.start_beat < from + len && o.end_beat > from)
    };
    [
        side(r.start_beat, r.fade_in_beats),
        side(r.end_beat - r.fade_out_beats, r.fade_out_beats),
    ]
}

/// The region of the clip `id` whose box is `clip_rect` on `lane`, or `None` where it is its
/// whole box (nothing plays under it, the resolver left it out, or every handover is under 3 px).
/// Accepted edge (Bram, 2026-12-14: "we will only draw two"): with three clips a middle clip
/// can be heard quietly while its band is empty, the clip above it being nearly at full level.
pub(super) fn region(
    resolved: &[ResolvedClip],
    id: u64,
    view: TimelineView,
    lane: egui::Rect,
    clip_rect: egui::Rect,
) -> Option<Region> {
    let me = resolved.iter().position(|r| r.id == id)?;
    let r = &resolved[me];
    let (b0, b1) = (
        f64::from(view.x_to_beat(lane, clip_rect.left())),
        f64::from(view.x_to_beat(lane, clip_rect.right())),
    );
    let others = |j: usize, o: &ResolvedClip| j != me && o.start_beat < b1 && o.end_beat > b0;
    if !resolved.iter().enumerate().any(|(j, o)| others(j, o)) {
        return None;
    }
    let min_beats = min_fade_beats(view, lane);
    let (top, bottom, h) = (clip_rect.top(), clip_rect.bottom(), clip_rect.height());
    let x0 = clip_rect.left().max(lane.left());
    let width = (clip_rect.right().min(lane.right()) - x0).ceil().max(0.0) as usize;
    let cols = (0..width)
        .map(|k| {
            let beat = f64::from(view.x_to_beat(lane, x0 + k as f32 + 0.5));
            if !holds(r, beat) {
                // The bare tail of a box cropped past its sample: seen only where nothing plays.
                let played = resolved
                    .iter()
                    .enumerate()
                    .any(|(j, o)| j != me && holds(o, beat));
                return (!played).then_some((top, bottom));
            }
            let upper = if below_at(resolved, me, beat).is_some() {
                bottom - level(r, beat, min_beats) * h
            } else {
                top
            };
            let mut covering = 0.0_f32;
            for o in r.above.iter().map(|&j| &resolved[j]) {
                if holds(o, beat) {
                    covering = covering.max(level(o, beat, min_beats));
                }
                if covering >= 1.0 {
                    break;
                }
            }
            let floor = bottom - covering * h;
            (upper < floor).then_some((upper, floor))
        })
        .collect::<Vec<_>>();
    // Every column whole (only handovers too narrow to show): the plain box path.
    if cols.iter().all(|c| *c == Some((top, bottom))) {
        return None;
    }
    Some(Region {
        x0,
        cols,
        box_top: top,
        box_bottom: bottom,
        cut_left: clip_rect.left() < lane.left(),
        cut_right: clip_rect.right() > lane.right(),
    })
}

/// The screen box of sample placement `inst` on `lane`, as drawn.
pub(super) fn instance_box(
    inst: &crate::SampleClipInstance,
    library: &[crate::SampleLibraryClip],
    map: &crate::tempo_map::TempoMap,
    view: TimelineView,
    lane: egui::Rect,
) -> egui::Rect {
    let end = inst.start_beat + inst.length_beats(library, map);
    super::clip_box(
        lane,
        view.beat_to_x(lane, inst.start_beat),
        view.beat_to_x(lane, end),
    )
}

/// The topmost clip (later in `instances` is on top) drawn at `pos`: one whose region is the
/// whole box (`None`: a stub, a clip the resolver left out, a bare tail) is hit anywhere in its
/// box, one with an empty region (a clip another covers completely) never. The lane's strips
/// above and below the boxes count as the box's edge, so a press there is still the clip's.
pub(super) fn sample_clip_at<'a>(
    instances: &'a [crate::SampleClipInstance],
    library: &[crate::SampleLibraryClip],
    map: &crate::tempo_map::TempoMap,
    resolved: &[ResolvedClip],
    view: TimelineView,
    lane: egui::Rect,
    pos: egui::Pos2,
) -> Option<&'a crate::SampleClipInstance> {
    instances.iter().rev().find(|inst| {
        let rect = instance_box(inst, library, map, view, lane);
        rect.x_range().contains(pos.x)
            && region(resolved, inst.id, view, lane, rect).is_none_or(|r| r.sees(pos))
    })
}

impl Region {
    /// Whether `pos` lies in the seen part. The box's own edge counts (a zero-length fade's
    /// dot sits on it), as do the strips of the lane above and below the box.
    pub(super) fn sees(&self, pos: egui::Pos2) -> bool {
        let x = pos.x.clamp(self.x0, self.x0 + self.cols.len() as f32 - 0.5);
        let y = pos.y.clamp(self.box_top, self.box_bottom - 0.5);
        self.range_at(x)
            .is_some_and(|(top, floor)| top <= y && y < floor)
    }

    /// The x span of the widest run of columns where the seen part reaches the box's bottom
    /// (a clip with another inside it is seen left and right of it: never the span across).
    pub(super) fn bottom_span(&self) -> Option<(f32, f32)> {
        let reach = |c: &Option<(f32, f32)>| c.is_some_and(|(_, f)| f >= self.box_bottom - 0.01);
        let mut at = 0;
        self.cols
            .chunk_by(|a, b| reach(a) == reach(b))
            .map(|run| {
                at += run.len();
                (at - run.len(), run)
            })
            .filter(|(_, run)| reach(&run[0]))
            .max_by_key(|(_, run)| run.len())
            .map(|(from, run)| (self.x0 + from as f32, self.x0 + (from + run.len()) as f32))
    }

    /// The y range seen at `x`.
    pub(super) fn range_at(&self, x: f32) -> Option<(f32, f32)> {
        let k = (x - self.x0).floor();
        if k < 0.0 {
            return None;
        }
        self.cols.get(k as usize).copied().flatten()
    }

    /// Whether nothing of the box is seen.
    pub(super) fn is_empty(&self) -> bool {
        self.cols.iter().all(Option::is_none)
    }

    /// The runs of adjacent seen columns: the x of the first and its ranges.
    pub(super) fn runs(&self) -> Vec<(f32, Vec<(f32, f32)>)> {
        let mut out: Vec<(f32, Vec<(f32, f32)>)> = Vec::new();
        for (k, col) in self.cols.iter().enumerate() {
            let Some(range) = *col else { continue };
            let x = self.x0 + k as f32;
            match out.last_mut() {
                Some((x_run, run)) if *x_run + run.len() as f32 == x => run.push(range),
                _ => out.push((x, vec![range])),
            }
        }
        out
    }

    /// Where a name of `min_h` height and `min_w` width starts: the first column where the
    /// region is at least as high as the text, with room to its right.
    pub(super) fn name_at(&self, min_h: f32, min_w: f32) -> Option<egui::Pos2> {
        let k = (self.cols.iter()).position(|c| c.is_some_and(|(t, f)| f - t > min_h))?;
        let (top, _) = self.cols[k]?;
        ((self.cols.len() - k) as f32 > min_w).then(|| egui::pos2(self.x0 + k as f32, top))
    }

    /// The range at `x` without the 1 px gap of the 3 px border on each side that is a curve
    /// (not the box's own top or bottom): where the waveform stops.
    pub(super) fn inner_at(&self, x: f32) -> Option<(f32, f32)> {
        let (top, floor) = self.range_at(x)?;
        let gap = |own: bool| if own { 0.0 } else { 1.0 };
        Some((
            top + gap(top <= self.box_top + 0.01),
            floor - gap(floor >= self.box_bottom - 0.01),
        ))
    }

    /// The closed outline of each run, one pixel inside the seen part along a curve (a side
    /// that is not the box's own top or bottom), so two clips meeting there keep one pixel
    /// between their outlines: a 3 px border. A region-drawn clip has square corners.
    pub(super) fn outlines(&self) -> Vec<Vec<egui::Pos2>> {
        let (box_top, box_bottom) = (self.box_top, self.box_bottom);
        self.runs()
            .into_iter()
            .map(|(x, run)| {
                // One vertical step along the normal (longer on a steep curve), never more
                // than half the column's height so the outline stays inside the box.
                let shift = |k: usize, y_of: &dyn Fn(usize) -> f32| {
                    let slope =
                        (y_of((k + 1).min(run.len() - 1)) - y_of(k.saturating_sub(1))) / 2.0;
                    slope.hypot(1.0).min(4.0).min((run[k].1 - run[k].0) / 2.0)
                };
                // Stroked centred: the box's own sides sit half a pixel in, as `Inside` does.
                let top_y = |k: usize| {
                    let top = run[k].0;
                    if top <= box_top + 0.01 {
                        box_top + 0.5
                    } else {
                        top + shift(k, &|j| run[j].0)
                    }
                };
                let floor_y = |k: usize| {
                    let floor = run[k].1;
                    if floor >= box_bottom - 0.01 {
                        box_bottom - 0.5
                    } else {
                        floor - shift(k, &|j| run[j].1)
                    }
                };
                // A column's point is its middle; the loop's closing segments are the sides.
                // Where the box runs on past the lane, the end column's point lies outside the
                // lane's clip, so no side shows there (a plain box has none either).
                let end = self.x0 + self.cols.len() as f32;
                let col_x = |k: usize| {
                    let at = x + k as f32;
                    if self.cut_left && k == 0 && x == self.x0 {
                        at - 1.0
                    } else if self.cut_right && at + 1.0 >= end {
                        at + 2.0
                    } else {
                        at + 0.5
                    }
                };
                let columns = 0..run.len();
                let mut points: Vec<egui::Pos2> = (columns.clone())
                    .map(|k| egui::pos2(col_x(k), top_y(k)))
                    .collect();
                points.extend(columns.rev().map(|k| egui::pos2(col_x(k), floor_y(k))));
                points
            })
            .collect()
    }
}
