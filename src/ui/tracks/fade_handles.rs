//! The fade handles of a sample clip in the Tracks lane: a dot where each fade meets the
//! clip's top edge (its length), the fade curve and a dot at its middle (the tension). Pure
//! geometry, hit-testing and gesture-to-data functions; `row.rs` wires them to the
//! pointer and `draw_lane` paints them.

use eframe::egui;

use super::clip_shape;
use super::stretch_grips::{self, GripSide};
use super::InstanceHit;
use crate::clip_mix::{ClipFade, ResolvedClip};
use crate::tempo_map::TempoMap;
use crate::ui::widgets::{
    envelope_polyline, nearest_envelope, paint_handle_dot, paint_handle_half_dot,
    tension_after_drag, ENVELOPE_GRAB, HANDLE_RADIUS_NEAR,
};
use crate::ui::TimelineView;
use crate::SampleClipInstance;

/// A lane shorter than this has no handles (they would sit on each other).
const MIN_HANDLE_CLIP_HEIGHT: f32 = 18.0;
/// How near the pointer must be to a fade-length dot to grab it. The dots are drawn small
/// (`HANDLE_RADIUS`), the grab stays generous.
const LENGTH_GRAB: f32 = 7.0;
/// How near the pointer must be to the curve to grab it, a little tighter than the LFO
/// editor's: the curve runs over the clip's body, which a press elsewhere must still move.
const CURVE_GRAB: f32 = ENVELOPE_GRAB - 3.0;
const CIRCLE_GRAB: f32 = 7.0;
/// A fade narrower than this on screen has no tension dot: two grab diameters, so it can be
/// grabbed apart from its length dot.
const MIN_CIRCLE_FADE_PX: f32 = 2.0 * CIRCLE_GRAB;
const CURVE_STEPS: usize = 24;
/// The gain half-dot on a clip's lower edge.
const GAIN_GRAB: f32 = 8.0;
/// A clip narrower than this on screen has no gain dot: two grab diameters.
pub(super) const MIN_GAIN_CLIP_PX: f32 = 2.0 * GAIN_GRAB;
/// Gain per point of vertical drag, and with the control scheme's fine modifier held.
const GAIN_DB_PER_PX: f32 = 0.25;
const GAIN_DB_PER_PX_FINE: f32 = 0.02;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FadeSide {
    In,
    Out,
}

/// What a press on a handle drags.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FadeGrab {
    Length,
    Tension,
}

/// A fade gesture in progress, remembered from the press to the release.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FadeDrag {
    pub instance_id: u64,
    pub side: FadeSide,
    pub grab: FadeGrab,
    /// The fade's resolved length at the press, in beats.
    pub start_len_beats: f64,
    /// The other side at the press: its resolved length in seconds, from where a drag pushes
    /// it, and its stored length, which a drag that does not reach it leaves.
    pub other_secs: f32,
    pub other_stored: Option<f32>,
    /// The clip's audible span, in beats.
    pub clip_start_beat: f64,
    pub clip_end_beat: f64,
    /// The fade's resolved curve at the press: where a drag of an automatic curve starts.
    pub start_tension: f32,
}

impl FadeDrag {
    /// The drag a press on `hit` begins on its clip `r`, whose stored fades are `fades`, in
    /// then out; none on a handle that is not a fade's.
    pub(crate) fn begin(
        hit: &InstanceHit,
        r: &ResolvedClip,
        fades: [ClipFade; 2],
        map: &TempoMap,
    ) -> Option<Self> {
        let (instance_id, side, grab) = hit_fade(hit)?;
        let (this, other) = if side == FadeSide::In { (0, 1) } else { (1, 0) };
        let fade_in = (r.start_beat, r.start_beat + r.fade_in_beats);
        let fade_out = (r.end_beat - r.fade_out_beats, r.end_beat);
        let (from, to) = [fade_in, fade_out][other];
        Some(Self {
            instance_id,
            side,
            grab,
            start_len_beats: [r.fade_in_beats, r.fade_out_beats][this],
            other_secs: map.secs_between(from, to) as f32,
            other_stored: fades[other].manual_secs,
            clip_start_beat: r.start_beat,
            clip_end_beat: r.end_beat,
            start_tension: [r.fade_in_tension, r.fade_out_tension][this],
        })
    }

    /// One frame of the drag on the clip's fades, in then out, drawn through `view` over
    /// `rect`: the length follows the pointer's sideways travel since the press, the tension
    /// its vertical travel since the last frame. The status line.
    pub(crate) fn frame(
        &self,
        ui: &egui::Ui,
        [fade_in, fade_out]: [&mut ClipFade; 2],
        map: &TempoMap,
        (view, rect): (TimelineView, egui::Rect),
    ) -> Option<String> {
        let (side, tension) = (self.side, self.start_tension);
        let (fade, other) = match side {
            FadeSide::In => (fade_in, fade_out),
            FadeSide::Out => (fade_out, fade_in),
        };
        let mut secs = 0.0;
        match self.grab {
            FadeGrab::Length => {
                let press = ui.input(|inp| inp.pointer.press_origin())?;
                let cur = ui.input(|inp| inp.pointer.interact_pos())?;
                let (start, end, was) = (
                    self.clip_start_beat,
                    self.clip_end_beat,
                    self.start_len_beats,
                );
                let delta = f64::from((cur.x - press.x) / rect.width() * view.visible_beats());
                secs = dragged_fade_secs_on_map(map, side, start, end, was, delta);
                let len = map.secs_between(start, end) as f32;
                set_manual_secs(fade, secs);
                // A manual fade whose stored length no longer fits beside it is pushed shorter,
                // never past its length at the press. An automatic one gives way by itself.
                other.manual_secs = self.other_stored;
                if self.other_stored.is_some_and(|stored| secs + stored > len) {
                    set_manual_secs(other, self.other_secs.min(len - secs));
                }
            }
            FadeGrab::Tension => bend_tension(fade, tension, ui.input(|i| i.pointer.delta().y)),
        }
        Some(drag_status(side, self.grab, fade, tension, secs))
    }
}

/// A click-type gesture, applied to the data after the pass (it needs an undo step
/// pushed before it changes anything).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FadeEditKind {
    /// Right-click on the curve or its circle: the automatic curve again.
    ResetCurve,
    /// Right-click on the length triangle: the automatic length again.
    ResetToAuto,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FadeEdit {
    pub instance_id: u64,
    pub side: FadeSide,
    pub kind: FadeEditKind,
}

impl FadeEdit {
    /// What a right-click on `hit` makes automatic again: the curve or its circle the curve,
    /// a triangle the length.
    pub(crate) fn reset(hit: &InstanceHit) -> Option<Self> {
        let (instance_id, side, grab) = hit_fade(hit)?;
        let kind = match grab {
            FadeGrab::Tension => FadeEditKind::ResetCurve,
            FadeGrab::Length => FadeEditKind::ResetToAuto,
        };
        Some(Self {
            instance_id,
            side,
            kind,
        })
    }

    /// Whether applying it changes `fade`.
    pub(crate) fn changes(&self, fade: &ClipFade) -> bool {
        let mut after = *fade;
        apply_edit(&mut after, self.kind);
        after != *fade
    }

    pub(crate) fn apply(&self, inst: &mut SampleClipInstance) {
        apply_edit(self.fade_mut(inst), self.kind);
    }

    pub(crate) fn fade<'a>(&self, inst: &'a SampleClipInstance) -> &'a ClipFade {
        match self.side {
            FadeSide::In => &inst.fade_in,
            FadeSide::Out => &inst.fade_out,
        }
    }

    fn fade_mut<'a>(&self, inst: &'a mut SampleClipInstance) -> &'a mut ClipFade {
        match self.side {
            FadeSide::In => &mut inst.fade_in,
            FadeSide::Out => &mut inst.fade_out,
        }
    }
}

fn apply_edit(fade: &mut ClipFade, kind: FadeEditKind) {
    match kind {
        FadeEditKind::ResetCurve => fade.tension = None,
        FadeEditKind::ResetToAuto => fade.manual_secs = None,
    }
}

/// The beats a fade covers when its triangle is dragged by `delta_beats` from where it was
/// grabbed, as `(from, to)` song beats: the far end lands exactly where the pointer put it (a
/// fade ignores the grid), the length never goes negative.
fn dragged_fade_span(
    side: FadeSide,
    clip_start_beat: f64,
    clip_end_beat: f64,
    start_len_beats: f64,
    delta_beats: f64,
) -> (f64, f64) {
    match side {
        FadeSide::In => {
            let foot = clip_start_beat + start_len_beats + delta_beats;
            (clip_start_beat, foot.max(clip_start_beat))
        }
        FadeSide::Out => {
            let foot = clip_end_beat - start_len_beats + delta_beats;
            (foot.min(clip_end_beat), clip_end_beat)
        }
    }
}

/// The fade length (seconds) a triangle dragged by `delta_beats` from where it was
/// grabbed gives, at one tempo. The value is stored as dragged; resolving clamps it to the
/// clip (D5.7).
pub(crate) fn dragged_fade_secs(
    side: FadeSide,
    clip_start_beat: f64,
    clip_end_beat: f64,
    start_len_beats: f64,
    delta_beats: f64,
    tempo_bpm: f32,
) -> f32 {
    let (from, to) = dragged_fade_span(
        side,
        clip_start_beat,
        clip_end_beat,
        start_len_beats,
        delta_beats,
    );
    crate::time::seconds_at_beat(to - from, f64::from(tempo_bpm.max(1.0))) as f32
}

/// [`dragged_fade_secs`] through the tempo map: the seconds between the fade's two ends, so
/// on a ramp the drawn triangle lands where the pointer is. A flat map is the one-tempo law.
pub(crate) fn dragged_fade_secs_on_map(
    map: &crate::tempo_map::TempoMap,
    side: FadeSide,
    clip_start_beat: f64,
    clip_end_beat: f64,
    start_len_beats: f64,
    delta_beats: f64,
) -> f32 {
    if map.is_flat() {
        return dragged_fade_secs(
            side,
            clip_start_beat,
            clip_end_beat,
            start_len_beats,
            delta_beats,
            map.bpm_at(clip_start_beat) as f32,
        );
    }
    let (from, to) = dragged_fade_span(
        side,
        clip_start_beat,
        clip_end_beat,
        start_len_beats,
        delta_beats,
    );
    map.secs_between(from, to).max(0.0) as f32
}

/// The fade made manual at `secs`.
pub(crate) fn set_manual_secs(fade: &mut ClipFade, secs: f32) {
    fade.manual_secs = Some(secs.max(0.0));
}

/// The fade's curve after a vertical drag, through the LFO editor's drag law: up raises
/// it towards +1 (a mirrored J, rising early), down lowers it towards -1 (a J, holding
/// back), the straight line at 0. An automatic curve starts from `resolved`, its value now.
pub(crate) fn bend_tension(fade: &mut ClipFade, resolved: f32, drag_dy: f32) {
    fade.tension = Some(tension_after_drag(
        fade.tension.unwrap_or(resolved),
        drag_dy,
    ));
}

/// A gain gesture, applied to the data after the pass (the app knows the clip selection).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct GainEdit {
    pub instance_id: u64,
    pub kind: GainEditKind,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum GainEditKind {
    /// Right-click on the semicircle: back to 0 dB.
    Reset,
    /// A drag frame: shift by this many dB (the undo step was pushed at the press).
    Shift(f32),
}

/// The dB a vertical pointer travel of `dy` points shifts a clip's gain by: up raises.
pub(crate) fn gain_delta_db(dy: f32, fine: bool) -> f32 {
    -dy * if fine {
        GAIN_DB_PER_PX_FINE
    } else {
        GAIN_DB_PER_PX
    }
}

/// `db` shifted by `delta`, kept inside the gain range.
pub(crate) fn shifted_gain_db(db: f32, delta: f32) -> f32 {
    (db + delta).clamp(crate::clip_mix::MIN_GAIN_DB, crate::clip_mix::MAX_GAIN_DB)
}

/// A linear clip gain in dB, the bottom of the range for silence.
fn linear_to_db(gain: f32) -> f32 {
    decibel::gain_to_db(gain).clamp(crate::clip_mix::MIN_GAIN_DB, crate::clip_mix::MAX_GAIN_DB)
}

/// The gain as shown beside the semicircle and in the Status bar: "Gain −3.5 dB",
/// "Gain −∞ dB" at the bottom of the range.
pub(crate) fn gain_text(db: f32) -> String {
    if db <= crate::clip_mix::MIN_GAIN_DB {
        return "Gain −∞ dB".to_string();
    }
    let db = (db * 10.0).round() / 10.0;
    let sign = if db < 0.0 {
        "−"
    } else if db > 0.0 {
        "+"
    } else {
        ""
    };
    format!("Gain {sign}{:.1} dB", db.abs())
}

/// The status line of a fade being dragged.
pub(crate) fn drag_status(
    side: FadeSide,
    grab: FadeGrab,
    fade: &ClipFade,
    resolved_tension: f32,
    shown_secs: f32,
) -> String {
    let name = match side {
        FadeSide::In => "Fade-in",
        FadeSide::Out => "Fade-out",
    };
    match grab {
        FadeGrab::Length => format!("{name} {:.0} ms", shown_secs * 1000.0),
        FadeGrab::Tension => format!(
            "{name} curve {:+.0} %",
            fade.tension.unwrap_or(resolved_tension) * 100.0
        ),
    }
}

/// Whether a clip shows its handles: only on a lane tall enough (`show_content`, the
/// layout's clip-content threshold) and while the pointer is over the clip or it is
/// selected.
pub(crate) fn handles_visible(
    show_content: bool,
    clip_rect: egui::Rect,
    selected: bool,
    pointer: Option<egui::Pos2>,
) -> bool {
    show_content
        && clip_rect.height() >= MIN_HANDLE_CLIP_HEIGHT
        && (selected || pointer.is_some_and(|p| clip_rect.contains(p)))
}

/// Where a clip is drawn, which decides the handles it has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HandlePlace {
    /// On a lane; `borders` is false on a layer row, where a clip is drawn whole: no region,
    /// no border sides.
    Lane { borders: bool },
    /// In the Sample editor, whole: only its fades' handles, larger.
    Editor,
}

impl HandlePlace {
    /// The size of the fades' dots and of their grab areas, the lane's 1.
    pub(crate) fn scale(self) -> f32 {
        if self == Self::Editor {
            1.5
        } else {
            1.0
        }
    }
}

/// One fade's handle geometry on screen.
#[derive(Clone, Debug)]
pub(crate) struct SideGeometry {
    pub side: FadeSide,
    /// `HandlePlace::scale`.
    scale: f32,
    /// The clip's edge this fade starts at, and where it ends (the triangle's corner).
    edge_x: f32,
    foot_x: f32,
    top: f32,
    bottom: f32,
    tension: f32,
    /// The length dot exists: no clip above covers its point.
    length_on: bool,
    /// The tension dot exists: no clip above covers its point and its grab area would not
    /// overlap another handle's (`resolve_overlaps`).
    tension_dot: bool,
    /// The curve can be grabbed: a free side's while its clip shows handles, a border's
    /// (`clip_shape::border_sides`, the border itself is the handle) while the pointer is near.
    curve_live: bool,
}

impl SideGeometry {
    fn near_curve(&self, pos: egui::Pos2) -> bool {
        nearest_envelope(&[((), self.line())], pos, CURVE_GRAB).is_some()
    }

    fn rising(&self) -> bool {
        self.side == FadeSide::In
    }

    fn gain_at(&self, u: f32) -> f32 {
        curve::clip_fade_shape(if self.rising() { u } else { 1.0 - u }, self.tension)
    }

    /// The curve from the clip's edge to the fade's foot (inward for the fade-out).
    fn point_at(&self, u: f32) -> egui::Pos2 {
        let (from, to) = if self.rising() {
            (self.edge_x, self.foot_x)
        } else {
            (self.foot_x, self.edge_x)
        };
        egui::pos2(
            from + (to - from) * u,
            self.bottom - self.gain_at(u) * (self.bottom - self.top),
        )
    }

    fn line(&self) -> Vec<egui::Pos2> {
        if (self.foot_x - self.edge_x).abs() < 0.5 {
            return Vec::new();
        }
        envelope_polyline(CURVE_STEPS, |u| self.point_at(u))
    }

    pub(crate) fn curve(&self) -> Vec<egui::Pos2> {
        if self.curve_live {
            self.line()
        } else {
            Vec::new()
        }
    }

    pub(super) fn circle(&self) -> Option<egui::Pos2> {
        let wide = (self.foot_x - self.edge_x).abs() >= MIN_CIRCLE_FADE_PX * self.scale;
        (self.tension_dot && wide).then(|| self.point_at(0.5))
    }

    /// The fade-length dot, where the fade meets the clip's top edge.
    fn length_dot(&self) -> egui::Pos2 {
        egui::pos2(self.foot_x, self.top)
    }

    pub(super) fn length_handle(&self) -> Option<egui::Pos2> {
        self.length_on.then(|| self.length_dot())
    }

    fn near_length_dot(&self, pos: egui::Pos2) -> bool {
        self.length_on
            && pos.y >= self.top - 1.0
            && (self.length_dot() - pos).length() <= LENGTH_GRAB * self.scale
    }
}

/// The gain half-dot: flat side on the clip's lower edge, bulging up.
#[derive(Clone, Copy, Debug)]
pub(crate) struct GainGeometry {
    center: egui::Pos2,
    pub db: f32,
}

impl GainGeometry {
    fn contains(&self, pos: egui::Pos2) -> bool {
        pos.y <= self.center.y + 1.0 && (pos - self.center).length() <= GAIN_GRAB
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ClipHandles {
    pub id: u64,
    pub sides: [SideGeometry; 2],
    pub gain: Option<GainGeometry>,
    /// The stretch grips, left then right (`stretch_grips::grip_rects`).
    pub grips: [Option<egui::Rect>; 2],
}

/// The handle state of one lane: the clips whose handles show this frame. One struct
/// for `draw_lane` and the press hit-test alike, so what lights up is what a press grabs.
#[derive(Clone, Debug, Default)]
pub(crate) struct FadeHandles {
    pub clips: Vec<ClipHandles>,
    /// The gain or stretch handle being dragged: it stays lit (its gain readout up) wherever
    /// the pointer is.
    pub active: Option<InstanceHit>,
}

impl FadeHandles {
    pub(crate) fn build(
        view: TimelineView,
        lane_rect: egui::Rect,
        resolved: &[ResolvedClip],
        selected: &[(crate::ClipKind, u64)],
        pointer: Option<egui::Pos2>,
        show_content: bool,
        place: HandlePlace,
    ) -> Self {
        let (borders, scale) = (place == HandlePlace::Lane { borders: true }, place.scale());
        let clips = resolved
            .iter()
            .enumerate()
            .filter_map(|(i, r)| {
                let x_start = view.beat_to_x(lane_rect, r.start_beat as f32);
                let x_end = view.beat_to_x(lane_rect, r.end_beat as f32);
                let clip_rect = super::super::tracks::clip_box(lane_rect, x_start, x_end);
                let is_selected = selected.contains(&(crate::ClipKind::Sample, r.id));
                let visible = handles_visible(show_content, clip_rect, is_selected, pointer);
                let border = if borders {
                    clip_shape::border_sides(resolved, i, view, lane_rect)
                } else {
                    [false; 2]
                };
                // A border's curve is live from outside the box too, so its clip's region is
                // needed then as well: a covered clip's border must stay dead.
                let region = (borders && (visible || border.contains(&true)))
                    .then(|| clip_shape::region(resolved, r.id, view, lane_rect, clip_rect))
                    .flatten();
                // A clip another covers completely is not drawn: it has no handles.
                let covered = region.as_ref().is_some_and(clip_shape::Region::is_empty);
                let seen = |p| region.as_ref().is_none_or(|g| g.sees(p));
                let shown = visible && !covered && (is_selected || pointer.is_some_and(seen));
                let tall = show_content && clip_rect.height() >= MIN_HANDLE_CLIP_HEIGHT;
                let side = |side, edge_x, foot_x, tension, border| {
                    let mut s = SideGeometry {
                        side,
                        scale,
                        edge_x,
                        foot_x,
                        top: clip_rect.top(),
                        bottom: clip_rect.bottom(),
                        tension,
                        length_on: false,
                        tension_dot: false,
                        curve_live: shown,
                    };
                    if border {
                        s.curve_live = tall && !covered && pointer.is_some_and(|p| s.near_curve(p));
                    }
                    // A border's dots show as a free side's do, and near its curve.
                    if shown || s.curve_live {
                        let free = |p| region.as_ref().is_none_or(|g| g.uncovered(p));
                        s.length_on = free(s.length_dot());
                        s.tension_dot = free(s.point_at(0.5));
                    }
                    s
                };
                let sides = [
                    side(
                        FadeSide::In,
                        x_start,
                        view.beat_to_x(lane_rect, (r.start_beat + r.fade_in_beats) as f32),
                        r.fade_in_tension,
                        border[0],
                    ),
                    side(
                        FadeSide::Out,
                        x_end,
                        view.beat_to_x(lane_rect, (r.end_beat - r.fade_out_beats) as f32),
                        r.fade_out_tension,
                        border[1],
                    ),
                ];
                if !shown && !sides.iter().any(|s| s.curve_live) {
                    return None;
                }
                // The gain dot sits mid-way along the bottom edge's seen columns.
                let seen_bottom = match &region {
                    Some(g) => g.bottom_span(),
                    None => Some((
                        clip_rect.left().max(lane_rect.left()),
                        clip_rect.right().min(lane_rect.right()),
                    )),
                };
                let fades_only = place == HandlePlace::Editor;
                let gain = seen_bottom
                    .filter(|&(left, right)| {
                        shown
                            && !fades_only
                            && right - left >= MIN_GAIN_CLIP_PX
                            && clip_rect.width() >= MIN_GAIN_CLIP_PX
                    })
                    .map(|(left, right)| GainGeometry {
                        center: egui::pos2((left + right) / 2.0, clip_rect.bottom()),
                        db: linear_to_db(r.gain),
                    });
                let mut grips = stretch_grips::grip_rects(clip_rect, lane_rect, MIN_GAIN_CLIP_PX);
                for (k, grip) in grips.iter_mut().enumerate() {
                    let free = shown && !fades_only && !border[k];
                    *grip = grip.filter(|g| free && seen(g.center()));
                }
                let mut handles = ClipHandles {
                    id: r.id,
                    gain,
                    grips,
                    sides,
                };
                handles.resolve_overlaps();
                Some(handles)
            })
            .collect();
        Self {
            clips,
            active: None,
        }
    }

    /// The handle under `pos`: triangles first, then the tension circles, then the gain
    /// semicircle, then the curves; the clip drawn on top wins an overlap.
    pub(crate) fn hit(&self, pos: egui::Pos2) -> Option<InstanceHit> {
        let sides = || {
            self.clips
                .iter()
                .rev()
                .flat_map(|c| c.sides.iter().map(move |s| (c.id, s)))
        };
        let length = |id, s: &SideGeometry| match s.side {
            FadeSide::In => InstanceHit::FadeIn(id),
            FadeSide::Out => InstanceHit::FadeOut(id),
        };
        let tension = |id, s: &SideGeometry| match s.side {
            FadeSide::In => InstanceHit::FadeInTension(id),
            FadeSide::Out => InstanceHit::FadeOutTension(id),
        };
        // Where both of a clip's length dots are under the pointer (touching fades), the side
        // of the point between them picks: left the fade-in, right the fade-out.
        let dot = self.clips.iter().rev().find_map(|c| {
            let [fin, fout] = &c.sides;
            let both = fin.near_length_dot(pos) && fout.near_length_dot(pos);
            let right = pos.x > (fin.foot_x + fout.foot_x) / 2.0;
            (c.sides.iter().skip(usize::from(both && right)))
                .find(|s| s.near_length_dot(pos))
                .map(|s| length(c.id, s))
        });
        if dot.is_some() {
            return dot;
        }
        if let Some((id, s)) = sides().find(|(_, s)| {
            s.circle()
                .is_some_and(|c| (c - pos).length() <= CIRCLE_GRAB * s.scale)
        }) {
            return Some(tension(id, s));
        }
        for c in self.clips.iter().rev() {
            for (k, grip) in c.grips.iter().enumerate() {
                if grip.is_some_and(|g| g.contains(pos)) {
                    return Some(if k == 0 {
                        InstanceHit::StretchLeft(c.id)
                    } else {
                        InstanceHit::StretchRight(c.id)
                    });
                }
            }
        }
        if let Some(c) = self
            .clips
            .iter()
            .rev()
            .find(|c| c.gain.is_some_and(|g| g.contains(pos)))
        {
            return Some(InstanceHit::Gain(c.id));
        }
        let lines: Vec<((u64, usize), Vec<egui::Pos2>)> = self
            .clips
            .iter()
            .rev()
            .flat_map(|c| {
                c.sides
                    .iter()
                    .enumerate()
                    .map(move |(k, s)| ((c.id, k), s.curve()))
            })
            .collect();
        nearest_envelope(&lines, pos, CURVE_GRAB).map(|(id, k)| {
            let s = &self
                .clips
                .iter()
                .find(|c| c.id == id)
                .expect("hit clip")
                .sides[k];
            tension(id, s)
        })
    }
}

impl ClipHandles {
    /// On a narrow clip the grab areas of the dots would overlap: the tension dots give
    /// way first (to a length dot, the gain dot or each other), then the gain dot (to a
    /// length dot). The length dots always stay.
    fn resolve_overlaps(&mut self) {
        let clash = |a: egui::Pos2, ga: f32, b: egui::Pos2, gb: f32| (a - b).length() < ga + gb;
        let lengths = [self.sides[0].length_handle(), self.sides[1].length_handle()];
        let gain = self.gain.map(|g| g.center);
        let tensions = [self.sides[0].circle(), self.sides[1].circle()];
        let [circle, length] = [CIRCLE_GRAB, LENGTH_GRAB].map(|r| r * self.sides[0].scale);
        for k in 0..2 {
            let Some(t) = tensions[k] else { continue };
            let clashes = (lengths.iter().flatten()).any(|&l| clash(t, circle, l, length))
                || gain.is_some_and(|g| clash(t, circle, g, GAIN_GRAB))
                || tensions[1 - k].is_some_and(|o| clash(t, circle, o, circle));
            if clashes {
                self.sides[k].tension_dot = false;
            }
        }
        if gain.is_some_and(|g| {
            (lengths.iter().flatten()).any(|&l| clash(g, GAIN_GRAB, l, LENGTH_GRAB))
        }) {
            self.gain = None;
        }
        // The gain dot was there first: on a clip too narrow to hold it between the two
        // grips, the grips go.
        let gain = self.gain.map(|g| g.center);
        let grips_clash = self.grips.iter().flatten().any(|g| {
            gain.is_some_and(|c| clash(c, GAIN_GRAB, g.center(), stretch_grips::GRIP / 2.0))
        });
        if grips_clash {
            self.grips = [None, None];
        }
    }

    /// Paints the handles; a dot grows when `hovered` (what `FadeHandles::hit` finds under
    /// the pointer) is its own handle.
    pub(crate) fn paint(
        &self,
        painter: &egui::Painter,
        hovered: Option<&InstanceHit>,
        gain_active: bool,
    ) {
        let color = super::clip_content_color();
        let hovered_fade = hovered
            .and_then(hit_fade)
            .filter(|(id, _, _)| *id == self.id);
        for s in &self.sides {
            let near = |grab| hovered_fade.is_some_and(|(_, side, g)| side == s.side && g == grab);
            if let Some(l) = s.length_handle() {
                paint_handle_dot(painter, l, near(FadeGrab::Length), s.scale, color);
            }
            if let Some(c) = s.circle() {
                paint_handle_dot(painter, c, near(FadeGrab::Tension), s.scale, color);
            }
        }
        let stretch = hovered.and_then(hit_stretch);
        for (k, grip) in self.grips.iter().enumerate() {
            let side = if k == 0 {
                GripSide::Left
            } else {
                GripSide::Right
            };
            if let Some(rect) = grip {
                let near = stretch == Some((self.id, side));
                stretch_grips::paint_grip(painter, *rect, side, near, color);
            }
        }
        if let Some(g) = self.gain {
            let near = hovered.and_then(hit_gain) == Some(self.id);
            paint_handle_half_dot(painter, g.center, near, color);
            if gain_active || near {
                let galley = painter.layout_no_wrap(
                    gain_text(g.db),
                    egui::FontId::proportional(10.0),
                    egui::Color32::WHITE,
                );
                let at = g.center + egui::vec2(HANDLE_RADIUS_NEAR + 4.0, -galley.size().y - 2.0);
                painter.rect_filled(
                    egui::Rect::from_min_size(at, galley.size()).expand(2.0),
                    2.0,
                    egui::Color32::from_black_alpha(190),
                );
                painter.galley(at, galley, egui::Color32::WHITE);
            }
        }
    }
}

/// The cursor over a sample lane: a fade-length handle keeps the normal pointer, even on
/// the clip's edge; the other handles drag vertically; the resize cursor is the edge's
/// (trim) alone. `None` leaves the pointer as it is.
pub(crate) fn lane_cursor(
    near_edge: bool,
    handle: Option<&InstanceHit>,
) -> Option<egui::CursorIcon> {
    match handle.and_then(hit_fade) {
        Some((_, _, FadeGrab::Length)) => return None,
        Some((_, _, FadeGrab::Tension)) => return Some(egui::CursorIcon::ResizeVertical),
        None => {}
    }
    if handle.and_then(hit_gain).is_some() {
        return Some(egui::CursorIcon::ResizeVertical);
    }
    if handle.and_then(hit_stretch).is_some() {
        return Some(egui::CursorIcon::ResizeColumn);
    }
    near_edge.then_some(egui::CursorIcon::ResizeHorizontal)
}

/// The fade a handle hit belongs to.
pub(crate) fn hit_fade(hit: &InstanceHit) -> Option<(u64, FadeSide, FadeGrab)> {
    match *hit {
        InstanceHit::FadeIn(id) => Some((id, FadeSide::In, FadeGrab::Length)),
        InstanceHit::FadeOut(id) => Some((id, FadeSide::Out, FadeGrab::Length)),
        InstanceHit::FadeInTension(id) => Some((id, FadeSide::In, FadeGrab::Tension)),
        InstanceHit::FadeOutTension(id) => Some((id, FadeSide::Out, FadeGrab::Tension)),
        _ => None,
    }
}

/// The clip and corner a stretch-grip hit belongs to.
pub(crate) fn hit_stretch(hit: &InstanceHit) -> Option<(u64, GripSide)> {
    match *hit {
        InstanceHit::StretchLeft(id) => Some((id, GripSide::Left)),
        InstanceHit::StretchRight(id) => Some((id, GripSide::Right)),
        _ => None,
    }
}

/// The clip whose gain semicircle a hit is.
pub(crate) fn hit_gain(hit: &InstanceHit) -> Option<u64> {
    match *hit {
        InstanceHit::Gain(id) => Some(id),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clip_mix::{resolve_clips, ClipInput, MixSettings};

    const LANE: HandlePlace = HandlePlace::Lane { borders: true };

    /// 10 points per beat, a 60 point lane from x = 0.
    fn view_and_lane() -> (TimelineView, egui::Rect) {
        (
            TimelineView::new(10.0, 0.0, 4.0),
            egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(400.0, 60.0)),
        )
    }

    /// One 16-beat clip at beat 0, 120 bpm, with the given manual fade-in.
    fn resolved_with_fade_in(secs: f32) -> Vec<ResolvedClip> {
        let fade_in = ClipFade {
            manual_secs: Some(secs),
            ..ClipFade::default()
        };
        resolve_clips(
            &[ClipInput {
                id: 7,
                start_beat: 0.0,
                length_beats: 16.0,
                trim_beats: 0.0,
                source_secs: 100.0,
                fade_in,
                fade_out: ClipFade::default(),
                gain_db: 0.0,
            }],
            &MixSettings {
                map: &crate::tempo_map::TempoMap::flat(120.0),
                rate: 44_100,
                declick: true,
            },
        )
    }

    fn handles(resolved: &[ResolvedClip], show_content: bool, selected: bool) -> FadeHandles {
        let (view, lane) = view_and_lane();
        let selected: Vec<(crate::ClipKind, u64)> = if selected {
            vec![(crate::ClipKind::Sample, 7)]
        } else {
            Vec::new()
        };
        FadeHandles::build(view, lane, resolved, &selected, None, show_content, LANE)
    }

    #[test]
    fn a_press_on_a_fade_triangle_hits_it_before_the_clip_edge() {
        let (view, lane) = view_and_lane();
        let resolved = resolved_with_fade_in(0.0);
        let pos = egui::pos2(1.0, 5.0);
        // The same press is the clip's left trim edge without the handles.
        let edge_x = view.beat_to_x(lane, 0.0);
        assert!(
            pos.x - edge_x <= 4.0,
            "the press lies in the left edge zone"
        );
        let hit = handles(&resolved, true, true).hit(pos);
        assert!(matches!(hit, Some(InstanceHit::FadeIn(7))), "{hit:?}");
        // The fade-out triangle in the right corner.
        let right = view.beat_to_x(lane, 16.0);
        let hit = handles(&resolved, true, true).hit(egui::pos2(right - 1.0, 5.0));
        assert!(matches!(hit, Some(InstanceHit::FadeOut(7))), "{hit:?}");
        // Off every handle, nothing: the clip's body and edges are the caller's.
        assert!(handles(&resolved, true, true)
            .hit(egui::pos2(80.0, 40.0))
            .is_none());
    }

    #[test]
    fn where_two_length_dots_are_near_the_side_of_their_point_picks_the_fade() {
        // Two 4 s fades on the 8 s clip meet at x = 80; at 5 s and 1 s only the fade-in is near.
        for (fin, fout, x, want) in [
            (4.0, 4.0, 78.0, FadeSide::In),
            (4.0, 4.0, 82.0, FadeSide::Out),
            (5.0, 1.0, 102.0, FadeSide::In),
        ] {
            let mut resolved = resolved_with_fade_in(fin);
            resolved[0].fade_out_beats = fout * 2.0;
            let hit = handles(&resolved, true, true).hit(egui::pos2(x, 3.0));
            let got = hit.as_ref().and_then(hit_fade).map(|(_, side, _)| side);
            assert_eq!(got, Some(want), "{fin} s, {fout} s, x = {x}");
        }
    }

    #[test]
    fn dragging_a_triangle_sets_a_manual_fade_in_seconds_ignoring_the_grid() {
        // 2.3 beats at 120 bpm stays 1.15 s, off every grid line.
        let secs = dragged_fade_secs(FadeSide::In, 0.0, 16.0, 0.0, 2.3, 120.0);
        assert!((f64::from(secs) - 2.3 * 0.5).abs() < 1e-6, "{secs}");
        let mut fade = ClipFade::default();
        set_manual_secs(&mut fade, secs);
        assert_eq!(fade.manual_secs, Some(secs));
        // Dragged back past the clip's edge: no negative length.
        let secs = dragged_fade_secs(FadeSide::In, 0.0, 16.0, 1.0, -5.0, 120.0);
        assert_eq!(secs, 0.0);
        // The fade-out grows leftwards from the clip's end.
        let secs = dragged_fade_secs(FadeSide::Out, 0.0, 16.0, 0.0, -2.0, 120.0);
        assert!((secs - 1.0).abs() < 1e-6, "{secs}");
    }

    #[test]
    fn dragging_the_circle_changes_tension_like_the_lfo_editor() {
        let resolved = resolved_with_fade_in(1.0);
        let handles = handles(&resolved, true, true);
        let circle = handles.clips[0].sides[0].circle().expect("a circle");
        let hit = handles.hit(circle);
        assert!(
            matches!(hit, Some(InstanceHit::FadeInTension(7))),
            "{hit:?}"
        );
        let mut fade = ClipFade::default();
        bend_tension(&mut fade, 0.0, -20.0);
        assert_eq!(
            fade.tension,
            Some(crate::ui::widgets::tension_after_drag(0.0, -20.0))
        );
        assert!(fade.tension > Some(0.0), "up raises the curve");
        bend_tension(&mut fade, 0.0, 500.0);
        assert_eq!(fade.tension, Some(-1.0), "down goes all the way to -1");
        // An automatic curve starts from its resolved value.
        let mut auto = ClipFade::default();
        bend_tension(&mut auto, 1.0, 0.0);
        assert_eq!(auto.tension, Some(1.0));
    }

    #[test]
    fn right_click_on_the_curve_returns_it_to_auto() {
        let mut fade = ClipFade {
            manual_secs: Some(0.2),
            tension: Some(0.7),
        };
        apply_edit(&mut fade, FadeEditKind::ResetCurve);
        assert_eq!(fade.tension, None);
        assert_eq!(fade.manual_secs, Some(0.2), "the length is left alone");
    }

    #[test]
    fn right_click_on_a_triangle_returns_the_fade_to_auto() {
        let mut fade = ClipFade {
            manual_secs: Some(0.2),
            tension: Some(0.7),
        };
        apply_edit(&mut fade, FadeEditKind::ResetToAuto);
        assert_eq!(fade.manual_secs, None);
        assert_eq!(fade.tension, Some(0.7), "the curve is left alone");
    }

    #[test]
    fn the_gain_semicircle_is_hit_before_the_clip_body() {
        let resolved = resolved_with_fade_in(0.0);
        let handles = handles(&resolved, true, true);
        let gain = handles.clips[0].gain.expect("a semicircle");
        // Just above the lower edge, at the clip's middle: the clip's body without it.
        let pos = gain.center + egui::vec2(0.0, -3.0);
        let hit = handles.hit(pos);
        assert!(matches!(hit, Some(InstanceHit::Gain(7))), "{hit:?}");
        assert_eq!(hit_gain(&hit.unwrap()), Some(7));
        // Beside it and above it, the body is the caller's.
        assert!(handles.hit(gain.center + egui::vec2(20.0, -3.0)).is_none());
        assert!(handles.hit(gain.center + egui::vec2(0.0, -25.0)).is_none());
        // Below the edge it is not the semicircle either.
        assert!(handles.hit(gain.center + egui::vec2(0.0, 4.0)).is_none());
        // 0 dB reads as 0 dB.
        assert!(gain.db.abs() < 1e-4, "{}", gain.db);
    }

    #[test]
    fn a_narrow_clip_has_no_semicircle() {
        let (view, lane) = view_and_lane();
        let mut resolved = resolved_with_fade_in(0.0);
        resolved[0].end_beat = 1.0;
        let handles = FadeHandles::build(
            view,
            lane,
            &resolved,
            &[],
            Some(egui::pos2(5.0, 30.0)),
            true,
            LANE,
        );
        assert!(handles.clips[0].gain.is_none());
    }

    #[test]
    fn dragging_the_semicircle_sets_gain_in_db_clamped() {
        // Up raises, down lowers; the fine modifier takes small steps.
        assert_eq!(gain_delta_db(-4.0, false), 1.0);
        assert_eq!(gain_delta_db(8.0, false), -2.0);
        assert!(gain_delta_db(-4.0, true).abs() < gain_delta_db(-4.0, false).abs() / 5.0);
        let mut db = 0.0;
        for _ in 0..10 {
            db = shifted_gain_db(db, gain_delta_db(-4.0, false));
        }
        assert_eq!(db, 10.0);
        assert_eq!(shifted_gain_db(db, 1000.0), crate::clip_mix::MAX_GAIN_DB);
        assert_eq!(shifted_gain_db(db, -1000.0), crate::clip_mix::MIN_GAIN_DB);
        // The readout.
        assert_eq!(gain_text(-3.5), "Gain −3.5 dB");
        assert_eq!(gain_text(2.0), "Gain +2.0 dB");
        assert_eq!(gain_text(0.0), "Gain 0.0 dB");
        assert_eq!(gain_text(crate::clip_mix::MIN_GAIN_DB), "Gain −∞ dB");
    }

    #[test]
    fn the_semicircle_shows_the_clips_gain() {
        let mut resolved = resolved_with_fade_in(0.0);
        resolved[0].gain = crate::clip_mix::gain_linear(-6.0);
        let handles = handles(&resolved, true, true);
        let db = handles.clips[0].gain.unwrap().db;
        assert!((db + 6.0).abs() < 1e-3, "{db}");
        resolved[0].gain = 0.0;
        assert_eq!(
            super::linear_to_db(resolved[0].gain),
            crate::clip_mix::MIN_GAIN_DB
        );
    }

    #[test]
    fn handles_are_hidden_on_a_short_lane() {
        let resolved = resolved_with_fade_in(1.0);
        assert_eq!(handles(&resolved, true, true).clips.len(), 1);
        assert!(handles(&resolved, false, true).clips.is_empty());
        // Tall lane, but neither hovered nor selected.
        assert!(handles(&resolved, true, false).clips.is_empty());
        let (view, lane) = view_and_lane();
        let hovered = FadeHandles::build(
            view,
            lane,
            &resolved,
            &[],
            Some(egui::pos2(50.0, 30.0)),
            true,
            LANE,
        );
        assert_eq!(hovered.clips.len(), 1);
    }

    #[test]
    fn the_lfo_output_is_unchanged() {
        // The LFO-macher keeps its own fade law (`Single`); clip fades are `clip_fade_shape`.
        for tension in [-1.0f32, -0.4, 0.0, 0.5, 1.0] {
            for t in [0.0f32, 0.1, 0.5, 0.9, 1.0] {
                assert_eq!(
                    curve::fade_gain(t, curve::FadeShape::Single, tension),
                    curve::eased(t, -tension)
                );
            }
        }
    }

    #[test]
    fn the_automation_points_and_the_clip_handles_use_one_painter() {
        let tracks = concat!(
            include_str!("../tracks.rs"),
            include_str!("automation_lane.rs"),
            include_str!("lane_draw.rs"),
        );
        let handles = include_str!("fade_handles.rs");
        assert!(tracks.contains("paint_handle_dot("), "automation points");
        assert!(handles.contains("paint_handle_dot("), "fade handles");
        assert!(handles.contains("paint_handle_half_dot("), "gain handle");
        assert!(
            !tracks.contains("circle_filled(center, radius"),
            "no private dot in the lane"
        );
        assert!(
            !handles.contains(&["painter", ".circle"].concat()),
            "no private dot in the handles"
        );
    }

    #[test]
    fn the_length_handle_keeps_the_normal_cursor_and_the_edge_keeps_resize() {
        let resolved = resolved_with_fade_in(0.0);
        let handles = handles(&resolved, true, true);
        let on_length = handles.hit(egui::pos2(1.0, 5.0));
        assert!(matches!(on_length, Some(InstanceHit::FadeIn(7))));
        // On the edge and the length handle at once: the normal pointer.
        assert_eq!(lane_cursor(true, on_length.as_ref()), None);
        // On the edge alone: trim.
        assert_eq!(
            lane_cursor(true, None),
            Some(egui::CursorIcon::ResizeHorizontal)
        );
        assert_eq!(lane_cursor(false, None), None);
        // The other handles drag vertically.
        assert_eq!(
            lane_cursor(false, Some(&InstanceHit::FadeInTension(7))),
            Some(egui::CursorIcon::ResizeVertical)
        );
        assert_eq!(
            lane_cursor(false, Some(&InstanceHit::Gain(7))),
            Some(egui::CursorIcon::ResizeVertical)
        );
    }

    #[test]
    fn handles_stay_available_on_narrow_clips() {
        let (view, lane) = view_and_lane();
        let pointer = Some(egui::pos2(5.0, 30.0));
        let built = |end_beat: f64, fade_beats: f64| {
            let mut resolved = resolved_with_fade_in(0.0);
            resolved[0].end_beat = end_beat;
            resolved[0].fade_in_beats = fade_beats;
            resolved[0].fade_out_beats = fade_beats;
            FadeHandles::build(view, lane, &resolved, &[], pointer, true, LANE)
        };
        // The thresholds come from the grab radii: two grab diameters.
        assert_eq!(MIN_GAIN_CLIP_PX, 2.0 * GAIN_GRAB);
        assert_eq!(LANE.scale(), 1.0);
        assert_eq!(MIN_CIRCLE_FADE_PX, 2.0 * CIRCLE_GRAB);
        // The gain dot shows from 16 points of clip (10 points per beat), not 48.
        assert!(built(1.6, 0.0).clips[0].gain.is_some());
        assert!(built(1.5, 0.0).clips[0].gain.is_none());
        // A tension dot shows once its fade is two grab diameters wide, on a clip wide
        // enough for it to clear the gain dot (a 60-point clip, 20-point fades).
        let wide = built(6.0, 2.0);
        assert!(wide.clips[0].sides[0].circle().is_some());
        assert!(wide.clips[0].gain.is_some());
        assert!(
            built(6.0, 1.3).clips[0].sides[0].circle().is_none(),
            "13 points of fade"
        );
        // Squeezed together, the tension dots go first; the length dots stay always.
        // On a short lane the dots sit close, so a clip 30 points wide has its tension dots
        // dropped and keeps the gain dot.
        let short = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(400.0, 24.0));
        let mut resolved = resolved_with_fade_in(0.0);
        resolved[0].end_beat = 3.0;
        resolved[0].fade_in_beats = 1.5;
        resolved[0].fade_out_beats = 1.5;
        let tall = FadeHandles::build(view, lane, &resolved, &[], pointer, true, LANE);
        assert!(tall.clips[0].sides.iter().all(|s| s.circle().is_some()));
        let tight = FadeHandles::build(
            view,
            short,
            &resolved,
            &[],
            Some(egui::pos2(5.0, 12.0)),
            true,
            LANE,
        );
        let c = &tight.clips[0];
        assert!(c.sides.iter().all(|s| s.circle().is_none()));
        assert!(c.gain.is_some(), "the gain dot outlasts the tension dots");
        for width in [1.6, 1.0, 0.5] {
            let narrow = built(width, 0.0);
            assert_eq!(narrow.clips.len(), 1);
            let hit = narrow.hit(egui::pos2(0.5, 3.0));
            assert!(matches!(hit, Some(InstanceHit::FadeIn(7))), "{hit:?}");
        }
        assert!(built(1.0, 0.0).clips[0].gain.is_none());
    }

    #[test]
    fn a_fade_drag_under_a_ramp_lands_where_the_pointer_is() {
        let map = crate::tempo_map::test_ramp_map();
        let (start, end) = (2.0, 14.0);
        // The fade-in's far end follows the pointer from beat 2 to beat 9.5, across the knee.
        let secs = dragged_fade_secs_on_map(&map, FadeSide::In, start, end, 0.0, 7.5);
        let foot = map.beat_at(map.seconds_at(start) + f64::from(secs));
        assert!((foot - 9.5).abs() < 1e-4, "{foot}");
        // The fade-out grows leftwards from the end: grabbed at its end, dragged to beat 6.
        let secs = dragged_fade_secs_on_map(&map, FadeSide::Out, start, end, 0.0, -8.0);
        let foot = map.beat_at(map.seconds_at(end) - f64::from(secs));
        assert!((foot - 6.0).abs() < 1e-4, "{foot}");
        // A flat map is the one-tempo law.
        let flat = crate::tempo_map::TempoMap::flat(120.0);
        let secs = dragged_fade_secs_on_map(&flat, FadeSide::In, 0.0, 16.0, 0.0, 2.3);
        assert_eq!(
            secs,
            dragged_fade_secs(FadeSide::In, 0.0, 16.0, 0.0, 2.3, 120.0)
        );
    }
}
