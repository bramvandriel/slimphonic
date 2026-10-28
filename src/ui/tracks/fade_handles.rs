//! The fade handles of a sample clip in the Tracks lane: a triangle in each top corner
//! (the fade's length), the fade curve and a circle at its middle (the tension). Pure
//! geometry, hit-testing and gesture-to-data functions; `row.rs` wires them to the
//! pointer and `draw_lane` paints them.

use eframe::egui;

use super::InstanceHit;
use crate::clip_mix::{ClipFade, ResolvedClip};
use crate::ui::widgets::{envelope_polyline, nearest_envelope, tension_after_drag, ENVELOPE_GRAB};
use crate::ui::TimelineView;
use crate::SampleClipInstance;
use curve::FadeShape;

/// The triangle's legs, in points.
const TRIANGLE: f32 = 9.0;
/// How near the pointer must be to the curve to grab it, a little tighter than the LFO
/// editor's: the curve runs over the clip's body, which a press elsewhere must still move.
const CURVE_GRAB: f32 = ENVELOPE_GRAB - 3.0;
const CIRCLE_RADIUS: f32 = 4.0;
const CIRCLE_GRAB: f32 = 6.5;
/// A fade narrower than this on screen has no circle (it would sit on the triangle).
const MIN_CIRCLE_FADE_PX: f32 = 16.0;
const CURVE_STEPS: usize = 24;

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
    /// The clip's audible span, in beats.
    pub clip_start_beat: f64,
    pub clip_end_beat: f64,
}

/// A click-type gesture, applied to the data after the pass (it needs an undo step
/// pushed before it changes anything).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FadeEditKind {
    ToggleShape,
    ResetCurve,
    ResetToAuto,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FadeEdit {
    pub instance_id: u64,
    pub side: FadeSide,
    pub kind: FadeEditKind,
}

impl FadeEdit {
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
        FadeEditKind::ToggleShape => {
            fade.shape = match fade.shape {
                FadeShape::SCurve => FadeShape::Single,
                FadeShape::Single => FadeShape::SCurve,
            }
        }
        FadeEditKind::ResetCurve => {
            fade.shape = FadeShape::SCurve;
            fade.tension = 0.0;
        }
        FadeEditKind::ResetToAuto => fade.manual_secs = None,
    }
}

/// The fade length (seconds) a triangle dragged by `delta_beats` from where it was
/// grabbed gives: the fade's far end snaps to the grid when `snap` is on (the fine
/// modifier turns it off, `RowCtx::effective_snap`), the length never goes negative. The
/// value is stored as dragged; resolving clamps it to the clip (D5.7).
#[allow(clippy::too_many_arguments)]
pub(crate) fn dragged_fade_secs(
    side: FadeSide,
    clip_start_beat: f64,
    clip_end_beat: f64,
    start_len_beats: f64,
    delta_beats: f64,
    tempo_bpm: f32,
    grid: crate::span_edit::SnapGrid,
    snap: bool,
) -> f32 {
    let beats = match side {
        FadeSide::In => {
            let foot = clip_start_beat + start_len_beats + delta_beats;
            let foot = f64::from(crate::span_edit::snap(foot as f32, grid, snap));
            foot - clip_start_beat
        }
        FadeSide::Out => {
            let foot = clip_end_beat - start_len_beats + delta_beats;
            let foot = f64::from(crate::span_edit::snap(foot as f32, grid, snap));
            clip_end_beat - foot
        }
    };
    (beats.max(0.0) * 60.0 / f64::from(tempo_bpm.max(1.0))) as f32
}

/// The fade made manual at `secs`.
pub(crate) fn set_manual_secs(fade: &mut ClipFade, secs: f32) {
    fade.manual_secs = Some(secs.max(0.0));
}

/// The fade's tension after a vertical drag, through the LFO editor's drag law.
pub(crate) fn bend_tension(fade: &mut ClipFade, drag_dy: f32) {
    fade.tension = tension_after_drag(fade.tension, drag_dy);
}

/// The status line of a fade being dragged.
pub(crate) fn drag_status(
    side: FadeSide,
    grab: FadeGrab,
    fade: &ClipFade,
    shown_secs: f32,
) -> String {
    let name = match side {
        FadeSide::In => "Fade-in",
        FadeSide::Out => "Fade-out",
    };
    match grab {
        FadeGrab::Length => format!("{name} {:.0} ms", shown_secs * 1000.0),
        FadeGrab::Tension => format!("{name} tension {:+.2}", fade.tension),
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
        && clip_rect.height() >= 2.0 * TRIANGLE
        && (selected || pointer.is_some_and(|p| clip_rect.contains(p)))
}

/// One fade's handle geometry on screen.
#[derive(Clone, Debug)]
pub(crate) struct SideGeometry {
    pub side: FadeSide,
    /// The clip's edge this fade starts at, and where it ends (the triangle's corner).
    edge_x: f32,
    foot_x: f32,
    top: f32,
    bottom: f32,
    shape: FadeShape,
    tension: f32,
}

impl SideGeometry {
    fn rising(&self) -> bool {
        self.side == FadeSide::In
    }

    fn gain_at(&self, u: f32) -> f32 {
        curve::fade_gain(
            if self.rising() { u } else { 1.0 - u },
            self.shape,
            self.tension,
        )
    }

    /// The curve from the clip's edge to the triangle's foot (inward for the fade-out).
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

    pub(crate) fn curve(&self) -> Vec<egui::Pos2> {
        if (self.foot_x - self.edge_x).abs() < 0.5 {
            return Vec::new();
        }
        envelope_polyline(CURVE_STEPS, |u| self.point_at(u))
    }

    fn circle(&self) -> Option<egui::Pos2> {
        ((self.foot_x - self.edge_x).abs() >= MIN_CIRCLE_FADE_PX).then(|| self.point_at(0.5))
    }

    fn triangle(&self) -> [egui::Pos2; 3] {
        let inward = if self.rising() { TRIANGLE } else { -TRIANGLE };
        [
            egui::pos2(self.foot_x, self.top),
            egui::pos2(self.foot_x + inward, self.top),
            egui::pos2(self.foot_x, self.top + TRIANGLE),
        ]
    }

    fn in_triangle(&self, pos: egui::Pos2) -> bool {
        let dx = if self.rising() {
            pos.x - self.foot_x
        } else {
            self.foot_x - pos.x
        };
        let dy = pos.y - self.top;
        dx >= -1.0 && dy >= -1.0 && dx + dy <= TRIANGLE + 1.0
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ClipHandles {
    pub id: u64,
    pub sides: [SideGeometry; 2],
}

/// The handle state of one lane: the clips whose handles show this frame. One struct
/// for `draw_lane` and the press hit-test alike, so what lights up is what a press grabs.
#[derive(Clone, Debug, Default)]
pub(crate) struct FadeHandles {
    pub clips: Vec<ClipHandles>,
}

impl FadeHandles {
    pub(crate) fn build(
        view: TimelineView,
        lane_rect: egui::Rect,
        resolved: &[ResolvedClip],
        selected: &[(crate::ClipKind, u64)],
        pointer: Option<egui::Pos2>,
        show_content: bool,
    ) -> Self {
        let clips = resolved
            .iter()
            .filter_map(|r| {
                let x_start = view.beat_to_x(lane_rect, r.start_beat as f32);
                let x_end = view.beat_to_x(lane_rect, r.end_beat as f32);
                let clip_rect = super::super::tracks::clip_box(lane_rect, x_start, x_end);
                let is_selected = selected.contains(&(crate::ClipKind::Sample, r.id));
                handles_visible(show_content, clip_rect, is_selected, pointer).then(|| {
                    let side = |side, edge_x, foot_x, shape, tension| SideGeometry {
                        side,
                        edge_x,
                        foot_x,
                        top: clip_rect.top(),
                        bottom: clip_rect.bottom(),
                        shape,
                        tension,
                    };
                    ClipHandles {
                        id: r.id,
                        sides: [
                            side(
                                FadeSide::In,
                                x_start,
                                view.beat_to_x(lane_rect, (r.start_beat + r.fade_in_beats) as f32),
                                r.fade_in_shape,
                                r.fade_in_tension,
                            ),
                            side(
                                FadeSide::Out,
                                x_end,
                                view.beat_to_x(lane_rect, (r.end_beat - r.fade_out_beats) as f32),
                                r.fade_out_shape,
                                r.fade_out_tension,
                            ),
                        ],
                    }
                })
            })
            .collect();
        Self { clips }
    }

    /// The handle under `pos`: triangles first, then circles, then the curves; the clip
    /// drawn on top wins an overlap.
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
        if let Some((id, s)) = sides().find(|(_, s)| s.in_triangle(pos)) {
            return Some(length(id, s));
        }
        if let Some((id, s)) = sides().find(|(_, s)| {
            s.circle()
                .is_some_and(|c| (c - pos).length() <= CIRCLE_GRAB)
        }) {
            return Some(tension(id, s));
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
    pub(crate) fn paint(&self, painter: &egui::Painter) {
        let fill = egui::Color32::WHITE.gamma_multiply(0.8);
        for s in &self.sides {
            painter.add(egui::Shape::convex_polygon(
                s.triangle().to_vec(),
                fill,
                egui::Stroke::NONE,
            ));
            if let Some(c) = s.circle() {
                painter.circle(
                    c,
                    CIRCLE_RADIUS,
                    egui::Color32::from_black_alpha(160),
                    egui::Stroke::new(1.5_f32, fill),
                );
            }
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clip_mix::{resolve_clips, ClipInput, MixSettings};
    use crate::span_edit::SnapGrid;
    use crate::time_signature::TimeSignature;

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
                tempo_bpm: 120.0,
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
        FadeHandles::build(view, lane, resolved, &selected, None, show_content)
    }

    fn grid() -> SnapGrid {
        SnapGrid::new(4, TimeSignature::COMMON)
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
    fn dragging_a_triangle_sets_a_manual_fade_in_seconds_snapped_to_the_grid() {
        let step = f64::from(grid().step());
        let secs = dragged_fade_secs(FadeSide::In, 0.0, 16.0, 0.0, 2.3, 120.0, grid(), true);
        let snapped_beats = (2.3 / step).round() * step;
        assert!(
            (f64::from(secs) - snapped_beats * 0.5).abs() < 1e-6,
            "{secs}"
        );
        let mut fade = ClipFade::default();
        set_manual_secs(&mut fade, secs);
        assert_eq!(fade.manual_secs, Some(secs));
        // Dragged back past the clip's edge: no negative length.
        let secs = dragged_fade_secs(FadeSide::In, 0.0, 16.0, 1.0, -5.0, 120.0, grid(), true);
        assert_eq!(secs, 0.0);
        // The fade-out grows leftwards from the clip's end.
        let secs = dragged_fade_secs(FadeSide::Out, 0.0, 16.0, 0.0, -2.0, 120.0, grid(), false);
        assert!((secs - 1.0).abs() < 1e-6, "{secs}");
    }

    #[test]
    fn the_fine_modifier_turns_the_snap_off() {
        let shift = egui::Modifiers {
            shift: true,
            ..Default::default()
        };
        let controls = crate::controls::Controls::default();
        let snap = controls.snap(true, &shift);
        assert!(!snap, "the precision modifier bypasses the grid");
        let free = dragged_fade_secs(FadeSide::In, 0.0, 16.0, 0.0, 2.3, 120.0, grid(), snap);
        assert!((f64::from(free) - 2.3 * 0.5).abs() < 1e-6, "{free}");
        assert!(controls.snap(true, &egui::Modifiers::NONE));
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
        bend_tension(&mut fade, -20.0);
        assert_eq!(
            fade.tension,
            crate::ui::widgets::tension_after_drag(0.0, -20.0)
        );
        assert!(fade.tension > 0.0, "up raises the curve");
        bend_tension(&mut fade, 500.0);
        assert_eq!(fade.tension, -1.0, "clamped");
    }

    #[test]
    fn double_click_toggles_the_shape() {
        let mut fade = ClipFade::default();
        apply_edit(&mut fade, FadeEditKind::ToggleShape);
        assert_eq!(fade.shape, FadeShape::Single);
        apply_edit(&mut fade, FadeEditKind::ToggleShape);
        assert_eq!(fade.shape, FadeShape::SCurve);
    }

    #[test]
    fn right_click_on_the_curve_resets_shape_and_tension() {
        let mut fade = ClipFade {
            manual_secs: Some(0.2),
            shape: FadeShape::Single,
            tension: 0.7,
        };
        apply_edit(&mut fade, FadeEditKind::ResetCurve);
        assert_eq!(fade.shape, FadeShape::SCurve);
        assert_eq!(fade.tension, 0.0);
        assert_eq!(fade.manual_secs, Some(0.2), "the length is left alone");
    }

    #[test]
    fn right_click_on_a_triangle_returns_the_fade_to_auto() {
        let mut fade = ClipFade {
            manual_secs: Some(0.2),
            shape: FadeShape::Single,
            tension: 0.7,
        };
        apply_edit(&mut fade, FadeEditKind::ResetToAuto);
        assert_eq!(fade.manual_secs, None);
        assert_eq!(fade.tension, 0.7, "the curve is left alone");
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
        );
        assert_eq!(hovered.clips.len(), 1);
    }
}
