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
    /// Per column, the y of a fade's curve that cuts into the clip (nothing below it): the
    /// part above is drawn bare, only its waveform in the accent.
    cut: Vec<Option<f32>>,
    /// Per column, whether it has no height with nothing above: a flat fade's foot.
    foot: Vec<bool>,
    /// The gap's edges along the curves the clip meets another on.
    gaps: Vec<Gap>,
    box_top: f32,
    box_bottom: f32,
}

/// How far past a fade's ends an edge can still be inside the box.
const REACH: f32 = 1.5 * std::f32::consts::SQRT_2;

/// A clip's side of the gap along one fade's curve on screen: `side` 1 it lies under the
/// curve, -1 above it. The edge is 1.5 px across the curve, less where that runs flat along a
/// border of the box, so the gap closes gradually.
#[derive(Clone, Copy)]
pub(super) struct Gap {
    /// The fade's own x range and the box's height.
    x: egui::Rangef,
    y: egui::Rangef,
    tension: f32,
    rising: bool,
    side: f32,
}

impl Gap {
    pub(super) fn new(
        view: TimelineView,
        lane: egui::Rect,
        y: egui::Rangef,
        (from, beats, tension, rising): (f64, f64, f32, bool),
        side: f32,
    ) -> Gap {
        let x = |beat: f64| view.beat_to_x(lane, beat as f32);
        let x = egui::Rangef::new(x(from), x(from + beats));
        Gap {
            x,
            y,
            tension,
            rising,
            side,
        }
    }

    /// The edge's y at `x`, past the box where it has left it; `None` away from the fade.
    fn y_at(&self, x: f32) -> Option<f32> {
        if x < self.x.min - REACH || x > self.x.max + REACH {
            return None;
        }
        let len = self.x.span();
        let curve = |t: f32| {
            let t = if self.rising { t } else { 1.0 - t };
            self.y.max - curve::clip_fade_shape(t, self.tension) * self.y.span()
        };
        // Past the ends the curve goes on straight, at the slope it ends with.
        let t = (x - self.x.min) / len;
        let u = t.clamp(0.0, 1.0);
        let h = (0.5 / len).min(0.5);
        let (a, b) = ((u - h).max(0.0), (u + h).min(1.0));
        let slope = (curve(b) - curve(a)) / ((b - a) * len);
        let here = curve(u);
        let border = (here - self.y.min).min(self.y.max - here).max(0.0);
        let width = 1.5 * slope.abs().max(border / 1.5).min(1.0);
        Some(here + slope * (t - u) * len + self.side * width * slope.hypot(1.0))
    }

    /// The edge from `from` to `to` within `lane`, a point per pixel, running on where they are
    /// its ends. Along the clip's far border, where nothing of it is left, only the crossing.
    pub(super) fn line(&self, from: f32, to: f32, lane: egui::Rangef) -> Vec<egui::Pos2> {
        let reach = |end: bool| if end { REACH } else { 0.0 };
        let from = (from - reach(from <= self.x.min + 0.01)).max(lane.min - REACH);
        let to = (to + reach(to >= self.x.max - 0.01)).min(lane.max + REACH);
        let line: Vec<_> = (0..=(to - from).ceil() as usize)
            .filter_map(|i| {
                let x = (from + i as f32).min(to);
                Some(egui::pos2(x, self.y_at(x)?))
            })
            .collect();
        let far = if self.side > 0.0 {
            self.y.max
        } else {
            self.y.min
        };
        let inside = |p: &egui::Pos2| self.side * (p.y - far) < -0.05;
        (line.iter().enumerate())
            .filter(|&(i, _)| {
                line[i.saturating_sub(1)..line.len().min(i + 2)]
                    .iter()
                    .any(inside)
            })
            .map(|(_, p)| *p)
            .collect()
    }
}

/// The two fades of `r`, in then out: (first beat, beats, tension, rising).
pub(super) fn fades(r: &ResolvedClip) -> [(f64, f64, f32, bool); 2] {
    let out = r.end_beat - r.fade_out_beats;
    [
        (r.start_beat, r.fade_in_beats, r.fade_in_tension, true),
        (out, r.fade_out_beats, r.fade_out_tension, false),
    ]
}

/// A clip's own level from its two fades (no declick, no gain), `beat` inside its audible span.
/// A fade shorter than `min_beats` (under 3 px on screen) is a straight edge: level 1.
fn level(r: &ResolvedClip, beat: f64, min_beats: f64) -> f32 {
    let ramp = |into: f64, len: f64, tension: f32| {
        if shown(len, min_beats) && into < len {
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

/// Whether a fade of `len` beats is drawn as a fade, given `min_fade_beats`.
fn shown(len: f64, min_beats: f64) -> bool {
    len > 0.0 && len >= min_beats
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
        shown(len, min)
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
/// whole box (nothing plays under it and no fade cuts into it, the resolver left it out, or
/// every handover is under 3 px).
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
    let min_beats = min_fade_beats(view, lane);
    let fading = [r.fade_in_beats, r.fade_out_beats]
        .iter()
        .any(|&len| shown(len, min_beats));
    if !fading && !resolved.iter().enumerate().any(|(j, o)| others(j, o)) {
        return None;
    }
    let (top, bottom, h) = (clip_rect.top(), clip_rect.bottom(), clip_rect.height());
    let x0 = clip_rect.left().max(lane.left());
    let width = (clip_rect.right().min(lane.right()) - x0).ceil().max(0.0) as usize;
    let mut foot = vec![false; width];
    let cols = (0..width)
        .map(|k| {
            // The middle of the column's part inside the box: the last one can be a sliver.
            let left = x0 + k as f32;
            let mid = (left + (left + 1.0).min(clip_rect.right())) / 2.0;
            let beat = f64::from(view.x_to_beat(lane, mid));
            if !holds(r, beat) {
                // The bare tail of a box cropped past its sample: seen only where nothing plays.
                let played = resolved
                    .iter()
                    .enumerate()
                    .any(|(j, o)| j != me && holds(o, beat));
                return ((!played).then_some((top, bottom)), None);
            }
            // With a clip below, the curve is where the two meet; with none, it cuts into
            // the clip itself: the fill stops there and the waveform changes colour.
            let curve = bottom - level(r, beat, min_beats) * h;
            let below = below_at(resolved, me, beat).is_some();
            let upper = if below { curve } else { top };
            let cut = (!below && curve > top + 0.01).then_some(curve);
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
            foot[k] = covering == 0.0 && upper >= floor;
            ((upper < floor).then_some((upper, floor)), cut)
        })
        .unzip::<_, _, Vec<_>, Vec<_>>();
    let (cols, cut) = cols;
    // Every column whole (only handovers too narrow to show): the plain box path. Also the answer
    // for zero columns (a box wholly off the lane): `sees` and `uncovered` clamp to `len - 0.5`
    // and rely on at least one column.
    if cut.iter().all(Option::is_none) && cols.iter().all(|c| *c == Some((top, bottom))) {
        return None;
    }
    // The clip's own borders from under them, those of the clips above from over.
    let sides = std::iter::once((me, 1.0)).chain(r.above.iter().map(|&j| (j, -1.0)));
    let gaps = sides.flat_map(|(j, side)| {
        let borders = border_sides(resolved, j, view, lane);
        (fades(&resolved[j]).into_iter().zip(borders))
            .filter(|&(_, border)| border)
            .map(move |(fade, _)| Gap::new(view, lane, clip_rect.y_range(), fade, side))
    });
    let gaps = gaps.collect();
    Some(Region {
        x0,
        cols,
        cut,
        foot,
        gaps,
        box_top: top,
        box_bottom: bottom,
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

    /// The part of the seen columns below the cutting curves (`above` false: what is drawn
    /// solid) or above them (`above` true: the bare part). A column no curve cuts is all
    /// below.
    pub(super) fn split_at_cut(&self, above: bool) -> Region {
        let cols = (self.cols.iter().zip(&self.cut))
            .map(|(col, cut)| match (*col, *cut) {
                (col, None) => col.filter(|_| !above),
                (Some((top, floor)), Some(cut)) if above => {
                    (top < cut).then_some((top, cut.min(floor)))
                }
                (Some((top, floor)), Some(cut)) => (cut < floor).then_some((cut.max(top), floor)),
                (None, Some(_)) => None,
            })
            .collect();
        Region {
            x0: self.x0,
            cols,
            // Kept so `fill_at` knows which edge is the cut, not a clip-to-clip boundary.
            cut: self.cut.clone(),
            foot: self.foot.clone(),
            gaps: self.gaps.clone(),
            box_top: self.box_top,
            box_bottom: self.box_bottom,
        }
    }

    /// Whether all of the box is seen.
    pub(super) fn is_whole(&self) -> bool {
        let whole = Some((self.box_top, self.box_bottom));
        self.cols.iter().all(|c| *c == whole)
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
        // The window's largest top and smallest floor, so the name sits below every column's top.
        let span = |w: &[Option<(f32, f32)>]| {
            w.iter().try_fold((f32::MIN, f32::MAX), |(t, f), c| {
                c.map(|(ct, cf)| (t.max(ct), f.min(cf)))
            })
        };
        let (k, top) = self
            .cols
            .windows(min_w as usize + 1)
            .enumerate()
            .find_map(|(k, w)| span(w).filter(|(t, f)| f - t > min_h).map(|(t, _)| (k, t)))?;
        Some(egui::pos2(self.x0 + k as f32, top))
    }

    /// The cut of column `k`.
    fn cut_at(&self, k: usize) -> Option<f32> {
        self.cut.get(k).copied().flatten()
    }

    /// The y of a cut column's top at its left and right edge: the mean of its curve and the
    /// neighbour's, so a steep fade is a slope, not steps. `top` itself where `x` is no cut.
    fn cut_slope_at(&self, x: f32, top: f32) -> (f32, f32) {
        let k = (x - self.x0).floor() as usize;
        let cut = |k: Option<usize>| k.and_then(|k| self.cut_at(k));
        if cut(Some(k)) != Some(top) {
            return (top, top);
        }
        let mean = |n: Option<f32>| n.map_or(top, |n| (n + top) / 2.0);
        (mean(cut(k.checked_sub(1))), mean(cut(Some(k + 1))))
    }

    /// Whether `pos` is not under a clip above: for what sits on a fade's curve itself (its
    /// line and dots), where a column's top is that same curve.
    pub(super) fn uncovered(&self, pos: egui::Pos2) -> bool {
        let x = pos.x.clamp(self.x0, self.x0 + self.cols.len() as f32 - 0.5);
        let foot = || self.foot[(x - self.x0) as usize].then_some(self.box_bottom);
        (self.range_at(x).map(|r| r.1).or_else(foot)).is_some_and(|floor| pos.y <= floor + 0.5)
    }

    /// The y of the gap's edge on `side` at `x`, the box's own where no curve reaches.
    fn gap(&self, side: f32, x: f32) -> f32 {
        let under = side > 0.0;
        let clear = if under { self.box_top } else { self.box_bottom };
        (self.gaps.iter().filter(|g| g.side == side))
            .filter_map(|g| g.y_at(x))
            .fold(clear, |a, y| if under { a.max(y) } else { a.min(y) })
            .clamp(self.box_top, self.box_bottom)
    }

    /// The top and floor at `x` of the column around `mid`: the gap's edges, or the slope of
    /// a cut, which borders the lane and keeps its own y. Crossed where nothing is left.
    pub(super) fn fill_at(&self, mid: f32, x: f32) -> Option<(f32, f32)> {
        let (top, floor) = self.range_at(mid)?;
        let k = (mid - self.x0).floor();
        let cut = self.cut_at(k as usize);
        let edge = |y: f32, side: f32| {
            if cut != Some(y) {
                return self.gap(side, x);
            }
            let (left, right) = self.cut_slope_at(mid, y);
            left + (right - left) * (x - self.x0 - k)
        };
        Some((edge(top, 1.0), edge(floor, -1.0)))
    }

    /// What the whole column at `x` has clear of the gap: where the waveform is drawn.
    pub(super) fn inner_at(&self, x: f32) -> Option<(f32, f32)> {
        let (own_top, own_floor) = self.range_at(x)?;
        let k = (x - self.x0).floor();
        let cut = self.cut_at(k as usize);
        let xs = [self.x0 + k, self.x0 + k + 1.0];
        let top = match cut == Some(own_top) {
            true => own_top,
            false => xs.map(|x| self.gap(1.0, x)).into_iter().fold(0.0, f32::max),
        };
        let floor = match cut == Some(own_floor) {
            true => own_floor,
            false => (xs.map(|x| self.gap(-1.0, x)).into_iter()).fold(self.box_bottom, f32::min),
        };
        // Under 2 px tall no waveform is drawn.
        (floor - top >= 2.0).then_some((top, floor))
    }
}
