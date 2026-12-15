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
}

/// A clip's own level from its two fades (no declick, no gain), `beat` inside its audible span.
fn level(r: &ResolvedClip, beat: f64) -> f32 {
    let ramp = |into: f64, len: f64, tension: f32| {
        if len > 0.0 && into < len {
            curve::sine_fade((into / len) as f32, tension)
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

/// Whether a clip below `resolved[me]` (earlier in the stacking order) plays at `beat`.
pub(super) fn has_below(resolved: &[ResolvedClip], me: usize, beat: f64) -> bool {
    resolved[..me].iter().any(|o| holds(o, beat))
}

/// The region of the clip `id` whose box is `clip_rect` on `lane`, or `None` where it is its
/// whole box (no other clip plays under it, or the resolver left it out).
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
            let upper = if has_below(resolved, me, beat) {
                bottom - level(r, beat) * h
            } else {
                top
            };
            let covering = (r.above.iter())
                .map(|o| &resolved[o.index])
                .filter(|o| holds(o, beat))
                .map(|o| level(o, beat))
                .fold(0.0, f32::max);
            let floor = bottom - covering * h;
            (upper < floor).then_some((upper, floor))
        })
        .collect();
    Some(Region { x0, cols })
}

impl Region {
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

    /// The closed outline of each run, one pixel inside the seen part along a curve (a side
    /// that is not the box's own top or bottom), so two clips meeting there keep one pixel
    /// between their outlines: a 3 px border.
    pub(super) fn outlines(&self, box_top: f32, box_bottom: f32) -> Vec<Vec<egui::Pos2>> {
        self.runs()
            .into_iter()
            .map(|(x, run)| {
                // One vertical step along the normal: the slope makes it longer on a steep curve.
                let shift = |k: usize, y_of: &dyn Fn(usize) -> f32| {
                    let slope =
                        (y_of((k + 1).min(run.len() - 1)) - y_of(k.saturating_sub(1))) / 2.0;
                    slope.hypot(1.0).min(4.0)
                };
                let top_of = |k: usize| run[k].0;
                let floor_of = |k: usize| run[k].1;
                let tops = (0..run.len()).map(|k| {
                    let own = top_of(k) <= box_top + 0.01;
                    (
                        x + k as f32 + 0.5,
                        top_of(k) + if own { 0.0 } else { shift(k, &top_of) },
                    )
                });
                let floors = (0..run.len()).map(|k| {
                    let own = floor_of(k) >= box_bottom - 0.01;
                    (
                        x + k as f32 + 0.5,
                        floor_of(k) - if own { 0.0 } else { shift(k, &floor_of) },
                    )
                });
                let end = x + run.len() as f32;
                let mut points = vec![egui::pos2(x, run[0].0)];
                points.extend(tops.map(|(px, y)| egui::pos2(px, y)));
                points.push(egui::pos2(end, run[run.len() - 1].0));
                points.push(egui::pos2(end, run[run.len() - 1].1));
                points.extend(floors.rev().map(|(px, y)| egui::pos2(px, y)));
                points.push(egui::pos2(x, run[0].1));
                points
            })
            .collect()
    }
}
