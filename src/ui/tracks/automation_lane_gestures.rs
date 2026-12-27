//! What a click, an eraser stroke and a drag on a lane of placed automation clips do, owner-free: read the input, return `LaneAction`s. The Tracks pane's Automation lane and a piano roll's clip-bound lane both call this, each applying the actions its own way.

use super::*;
use crate::lane_owner::LaneOwner;

/// Where a lane is and what it snaps to: the lane's own frame (song beats on the Tracks
/// pane, clip content beats in the piano roll).
pub(crate) struct LaneGeometry<'a> {
    pub view: TimelineView,
    pub rect: egui::Rect,
    pub library: &'a [automation::AutomationLibraryClip],
    pub grid: crate::span_edit::SnapGrid,
    /// Snap after the control scheme's modifiers.
    pub snap: bool,
}

/// This frame's eraser stroke; a click also takes whole placements.
#[derive(Clone, Copy)]
pub(crate) struct EraserStroke {
    pub stroke: (egui::Pos2, egui::Pos2),
    pub click: bool,
}

/// What a placed clip's eraser stroke crossed (`app_eraser.rs`).
#[derive(Debug)]
pub(crate) enum EraserHit {
    Instance {
        owner: LaneOwner,
        kind: ClipKind,
        instance_id: u64,
    },
    Point {
        clip_id: u64,
        point_id: u64,
    },
}

/// One thing a lane's input asked for, applied by the caller (the gestures read no app state
/// and touch none).
#[derive(Debug)]
pub(crate) enum LaneAction {
    /// A primary click or double-click, on a placement or on empty lane; `beat` in the lane's
    /// frame.
    Click {
        owner: LaneOwner,
        click: ListClick,
        instance_id: Option<u64>,
        beat: f32,
    },
    /// A double-click on a placement (off its curve, or on a point): its clip's editor.
    /// `rect` is the placement's visible part, main-window local; `None` in a piano roll.
    OpenEditor {
        clip_id: u64,
        rect: Option<egui::Rect>,
    },
    /// A double-click on empty lane: a new clip starts here.
    PlaceNew {
        beat: f32,
    },
    /// An edit to a library clip's points (double-click add, point or curve drag).
    Point(AutomationPointEdit),
    Erase(EraserHit),
    /// A right-click opened a point's menu: the placement's own menu stays shut.
    PointMenuOpened,
    /// A press on empty lane: the box selection starts here.
    EmptyPress {
        pos: egui::Pos2,
    },
    /// A body drag, every frame it lasts. `start_beat` is where the placement would start now
    /// (snapped, in the lane's frame); `first_frame` marks the press and `copy` (only then)
    /// the copy modifier.
    Body {
        owner: LaneOwner,
        instance_id: u64,
        grab_offset_beats: f32,
        start_beat: f32,
        first_frame: bool,
        copy: bool,
    },
    /// An edge drag: the first frame opens the undo step, the later ones change the edge by
    /// `delta_beats` from the press.
    Trim {
        owner: LaneOwner,
        state: InstanceDragState,
        delta_beats: f32,
        grid: crate::span_edit::SnapGrid,
        snap: bool,
        first_frame: bool,
    },
}

impl LaneAction {
    /// Whether the action stands: all do where the tool `edits`; under Listen only the
    /// secondary button's: the eraser, the point menu opening and the menu's own picks.
    pub(crate) fn stands(&self, edits: bool) -> bool {
        edits
            || matches!(
                self,
                LaneAction::Erase(_)
                    | LaneAction::PointMenuOpened
                    | LaneAction::Point(
                        AutomationPointEdit::SetValue { .. } | AutomationPointEdit::Delete { .. }
                    )
            )
    }
}

/// What a drag on the lane grabbed at its press, remembered until the next press.
#[derive(Clone, Copy)]
enum Grab {
    None,
    /// An automation point; `value_only` for the clip's first and last.
    Point {
        instance_id: u64,
        point_id: u64,
        value_only: bool,
    },
    /// The segment right of `left_point_id`, bent by the curve itself.
    Segment {
        instance_id: u64,
        left_point_id: u64,
    },
    Body {
        instance_id: u64,
        grab_offset_beats: f32,
    },
    Trim(InstanceDragState),
}

/// Reads the lane's input this frame and returns what it asked for: clicks, the eraser,
/// and a drag's grab (point, then edge, then curve, then body) and every frame of it.
pub(crate) fn automation_lane_gestures(
    ui: &egui::Ui,
    response: &egui::Response,
    owner: &LaneOwner,
    instances: &[AutomationClipInstance],
    geo: &LaneGeometry<'_>,
    eraser: Option<EraserStroke>,
) -> Vec<LaneAction> {
    let lane = Lane {
        ui,
        response,
        owner: *owner,
        instances,
        geo,
        grab_id: response.id.with("automation_grab"),
    };
    let mut out = Vec::new();
    lane.clicks(&mut out);
    lane.point_menu(&mut out);
    if let Some(stroke) = eraser {
        lane.erase(stroke, &mut out);
    }
    lane.press(&mut out);
    lane.drag(&mut out);
    out
}

struct Lane<'a> {
    ui: &'a egui::Ui,
    response: &'a egui::Response,
    owner: LaneOwner,
    instances: &'a [AutomationClipInstance],
    geo: &'a LaneGeometry<'a>,
    grab_id: egui::Id,
}

/// The point a press at `pos` on `clip` grabs, as `(point_id, value_only)`: an interior one
/// moves in time and value, the first and last in value only (a time drag would resize the
/// library clip, against the edge drag on the same pixels).
pub(crate) fn point_grab(
    clip: &automation::AutomationLibraryClip,
    map: &AutomationLaneMap,
    pos: egui::Pos2,
) -> Option<(u64, bool)> {
    use crate::ui::automation_ui::{classify_automation_press, end_point_near};
    let (beat_to_x, value_to_y) = (|t| map.beat_to_x(t), |v| map.value_to_y(v));
    let points = clip.editable_points();
    classify_automation_press(points, map.window(), &beat_to_x, &value_to_y, Some(pos))
        .map(|hit| (hit.point_id, false))
        .or_else(|| {
            end_point_near(points, map.window(), &beat_to_x, &value_to_y, Some(pos))
                .map(|id| (id, true))
        })
}

/// Whether `pos` is on `clip`'s curve.
pub(crate) fn on_curve(
    clip: &automation::AutomationLibraryClip,
    map: &AutomationLaneMap,
    pos: egui::Pos2,
) -> bool {
    crate::ui::automation_ui::curve_distance(
        clip.editable_points(),
        &|t| map.beat_to_x(t),
        &|v| map.value_to_y(v),
        pos,
    ) <= crate::ui::automation_ui::LANE_LINE_HIT_DISTANCE
}

type AutomationHit<'a> = (
    &'a AutomationClipInstance,
    &'a automation::AutomationLibraryClip,
    AutomationLaneMap,
);

impl Lane<'_> {
    fn at(&self, pos: egui::Pos2) -> Option<AutomationHit<'_>> {
        let g = self.geo;
        automation_instance_at(g.view, g.rect, self.instances, g.library, pos)
    }

    fn body_at(&self, beat: f32) -> Option<u64> {
        hit_test_body(self.instances, beat, |i| {
            i.effective_length(self.geo.library)
        })
    }

    fn snap_for(&self, inst: &AutomationClipInstance) -> Option<crate::span_edit::SnapGrid> {
        automation_point_snap(self.geo.grid, self.geo.snap, inst)
    }

    /// `inst`'s clip-local mapping where it is drawn now.
    fn map_of(&self, inst: &AutomationClipInstance) -> Option<AutomationLaneMap> {
        let g = self.geo;
        let rect = automation_instance_rect(g.view, g.rect, inst, g.library)?;
        Some(AutomationLaneMap::new(
            rect,
            inst.trim_start,
            inst.effective_length(g.library),
        ))
    }

    fn clicks(&self, out: &mut Vec<LaneAction>) {
        let g = self.geo;
        let click = lane_click(
            self.ui,
            self.response.id,
            self.response,
            g.view,
            g.rect,
            g.grid.division,
            |pos| self.body_at(g.view.x_to_beat(g.rect, pos.x)),
        );
        let Some(pos) = self
            .response
            .interact_pointer_pos()
            .filter(|_| click != ListClick::None)
        else {
            return;
        };
        let beat = g.view.x_to_beat(g.rect, pos.x).max(0.0);
        out.push(LaneAction::Click {
            owner: self.owner,
            click,
            instance_id: self.body_at(beat),
            beat,
        });
        if !click.is_double() {
            return;
        }
        // Near the curve and off every point adds a point; anywhere else on a clip (a point
        // included) opens its editor.
        out.push(match self.at(pos) {
            Some((inst, clip, map)) => {
                match classify_automation_double_click(clip, &map, pos, self.snap_for(inst)) {
                    AutomationDoubleClickOutcome::AddPoint { time_beats, value } => {
                        LaneAction::Point(AutomationPointEdit::Insert {
                            clip_id: inst.clip_id,
                            time_beats,
                            value,
                        })
                    }
                    AutomationDoubleClickOutcome::OpenEditor => LaneAction::OpenEditor {
                        clip_id: inst.clip_id,
                        rect: automation_instance_rect(g.view, g.rect, inst, g.library)
                            .filter(|_| !matches!(self.owner, LaneOwner::MidiLane { .. }))
                            .map(|rect| rect.intersect(g.rect).intersect(self.ui.clip_rect())),
                    },
                }
            }
            None => LaneAction::PlaceNew { beat },
        });
    }

    /// A right-click on a point where right-click means the menu opens its point menu; while
    /// it is open it is drawn here and its pick returned as an edit. The state lives in egui
    /// memory under the lane's id, so the Tracks pane and the piano roll share it.
    fn point_menu(&self, out: &mut Vec<LaneAction>) {
        use crate::ui::automation_ui::{interior_point_near, point_near, LANE_POINT_HIT_RADIUS};
        use crate::ui::editor_profile::EditorProfile;
        use crate::ui::point_menu::{draw_point_menu, PointMenu, PointMenuOutcome};
        let ctx = self.ui.ctx();
        let key = self.response.id.with("point_menu");
        if self.response.secondary_clicked()
            && !self
                .ui
                .input(|i| crate::controls::current().rmb_deletes(&i.modifiers))
        {
            let hit = self
                .response
                .interact_pointer_pos()
                .and_then(|pos| self.at(pos).map(|h| (pos, h)));
            if let Some((pos, (inst, clip, map))) = hit {
                let (to_x, to_y) = (|t| map.beat_to_x(t), |v| map.value_to_y(v));
                let points = clip.editable_points();
                if let Some(point_id) = point_near(points, &to_x, &to_y, pos, LANE_POINT_HIT_RADIUS)
                {
                    let interior =
                        interior_point_near(points, &to_x, &to_y, pos, LANE_POINT_HIT_RADIUS)
                            .is_some();
                    let menu = PointMenu::new(pos, point_id, Some(inst.clip_id), interior);
                    ctx.memory_mut(|m| m.data.insert_temp(key, menu));
                    out.push(LaneAction::PointMenuOpened);
                }
            }
        }
        let Some(mut menu) = ctx.memory(|m| m.data.get_temp::<PointMenu>(key)) else {
            return;
        };
        let current = menu.clip_id.and_then(|clip_id| {
            let clip = self.geo.library.iter().find(|c| c.id == clip_id)?;
            let point = clip.points.iter().find(|p| p.id == menu.point_id)?;
            Some((clip_id, point.value, clip.domain, clip.mode))
        });
        let Some((clip_id, value, domain, mode)) = current else {
            ctx.memory_mut(|m| m.data.remove::<PointMenu>(key));
            return;
        };
        let point_id = menu.point_id;
        let outcome = draw_point_menu(
            ctx,
            key,
            &mut menu,
            value,
            &EditorProfile::of(domain, mode).axis(),
        );
        if outcome == PointMenuOutcome::Open {
            ctx.memory_mut(|m| m.data.insert_temp(key, menu));
            return;
        }
        ctx.memory_mut(|m| m.data.remove::<PointMenu>(key));
        match outcome {
            PointMenuOutcome::SetValue(value) => {
                out.push(LaneAction::Point(AutomationPointEdit::SetValue {
                    clip_id,
                    point_id,
                    value,
                }))
            }
            PointMenuOutcome::Delete => out.push(LaneAction::Point(AutomationPointEdit::Delete {
                clip_id,
                point_id,
            })),
            _ => {}
        }
    }

    /// An interior point under the stroke goes instead of the placement, and the placement
    /// only on a click that hits no point, so a sweep thins a curve without taking the clip.
    fn erase(&self, eraser: EraserStroke, out: &mut Vec<LaneAction>) {
        let g = self.geo;
        for pos in crate::app_eraser::stroke_samples(eraser.stroke.0, eraser.stroke.1) {
            if !g.rect.contains(pos) {
                continue;
            }
            let point = self.at(pos).and_then(|(inst, clip, map)| {
                crate::ui::automation_ui::interior_point_near(
                    clip.editable_points(),
                    &|t| map.beat_to_x(t),
                    &|v| map.value_to_y(v),
                    pos,
                    crate::ui::automation_ui::LANE_POINT_HIT_RADIUS,
                )
                .map(|point_id| (inst.clip_id, point_id))
            });
            if let Some((clip_id, point_id)) = point {
                out.push(LaneAction::Erase(EraserHit::Point { clip_id, point_id }));
            } else if let Some(instance_id) = eraser
                .click
                .then(|| self.body_at(g.view.x_to_beat(g.rect, pos.x)))
                .flatten()
            {
                out.push(LaneAction::Erase(EraserHit::Instance {
                    owner: self.owner,
                    kind: ClipKind::Automation,
                    instance_id,
                }));
            }
        }
    }

    /// Classifies a drag from its press point (the pointer is already past the drag
    /// threshold by `drag_started`) and remembers what it grabbed.
    fn press(&self, out: &mut Vec<LaneAction>) {
        let g = self.geo;
        if !self.response.drag_started_by(egui::PointerButton::Primary) {
            return;
        }
        let press = self
            .ui
            .input(|i| i.pointer.press_origin())
            .or_else(|| self.response.interact_pointer_pos());
        let hit = press.and_then(|pos| self.at(pos).map(|h| (pos, h)));
        let point = hit.as_ref().and_then(|(pos, (inst, clip, map))| {
            let (point_id, value_only) = point_grab(clip, map, *pos)?;
            Some(Grab::Point {
                instance_id: inst.id,
                point_id,
                value_only,
            })
        });
        let grab = point.unwrap_or_else(|| {
            let action = classify_press(
                self.instances,
                |inst| inst.effective_length(g.library),
                |inst| inst.minimal_length(g.library, g.grid.meter.bar_beats()),
                g.view,
                g.rect,
                press,
            );
            match action {
                Some(PressAction::Body {
                    id,
                    grab_offset_beats,
                }) => {
                    let segment = hit.as_ref().and_then(|(pos, (inst, clip, map))| {
                        let left_point_id = on_curve(clip, map, *pos)
                            .then(|| {
                                crate::ui::automation_ui::segment_at(
                                    clip.editable_points(),
                                    map.window(),
                                    map.x_to_beat(pos.x),
                                )
                            })
                            .flatten()?;
                        Some(Grab::Segment {
                            instance_id: inst.id,
                            left_point_id,
                        })
                    });
                    segment.unwrap_or(Grab::Body {
                        instance_id: id,
                        grab_offset_beats,
                    })
                }
                // A generated clip has nothing behind its edges: the left one moves the
                // placement, it never trims.
                Some(PressAction::Resize(state)) => Grab::Trim(
                    if self
                        .instances
                        .iter()
                        .any(|i| i.id == state.instance_id && i.is_generated(g.library))
                    {
                        state.without_content_bounds()
                    } else {
                        state
                    },
                ),
                None => {
                    if let Some(pos) = press {
                        out.push(LaneAction::EmptyPress { pos });
                    }
                    Grab::None
                }
            }
        });
        // Written whatever it is, so a later drag never inherits a stale grab.
        self.ui
            .memory_mut(|m| m.data.insert_temp(self.grab_id, grab));
    }

    /// One frame of the drag in progress, per what its press grabbed.
    fn drag(&self, out: &mut Vec<LaneAction>) {
        let g = self.geo;
        let primary = egui::PointerButton::Primary;
        if !self.response.dragged_by(primary) {
            return;
        }
        let first_frame = self.response.drag_started_by(primary);
        let grab = self
            .ui
            .memory(|m| m.data.get_temp::<Grab>(self.grab_id))
            .unwrap_or(Grab::None);
        let Some(pos) = self.ui.input(|i| i.pointer.interact_pos()) else {
            return;
        };
        let instance_of = |id| self.instances.iter().find(|c| c.id == id);
        match grab {
            Grab::None => {}
            Grab::Point {
                instance_id,
                point_id,
                value_only,
            } => {
                let Some((inst, map)) =
                    instance_of(instance_id).and_then(|i| Some((i, self.map_of(i)?)))
                else {
                    return;
                };
                let clip_id = inst.clip_id;
                let (domain, mode) = self.geo.library.iter().find(|c| c.id == clip_id).map_or(
                    (
                        crate::automation::ClipDomain::Knob,
                        crate::automation::ClipMode::Absolute,
                    ),
                    |c| (c.domain, c.mode),
                );
                let value = crate::ui::editor_profile::EditorProfile::of(domain, mode)
                    .axis()
                    .snap(map.y_to_value(pos.y), g.snap);
                out.push(LaneAction::Point(if value_only {
                    AutomationPointEdit::MoveValueOnly {
                        clip_id,
                        point_id,
                        value,
                        first_frame,
                    }
                } else {
                    AutomationPointEdit::Move {
                        clip_id,
                        point_id,
                        time_beats: crate::ui::automation_ui::snap_time(
                            map.x_to_beat(pos.x),
                            self.snap_for(inst),
                        ),
                        value,
                        first_frame,
                    }
                }));
            }
            Grab::Segment {
                instance_id,
                left_point_id,
            } => {
                let Some((inst, map)) =
                    instance_of(instance_id).and_then(|i| Some((i, self.map_of(i)?)))
                else {
                    return;
                };
                out.push(LaneAction::Point(AutomationPointEdit::Bend {
                    clip_id: inst.clip_id,
                    left_point_id,
                    delta_y_px: self.ui.input(|i| i.pointer.delta().y),
                    height_px: map.usable_height(),
                    first_frame,
                }));
            }
            Grab::Body {
                instance_id,
                grab_offset_beats,
            } => {
                let Some(inst) = instance_of(instance_id) else {
                    return;
                };
                let raw = g.view.x_to_beat(g.rect, pos.x) - grab_offset_beats;
                let len = inst.effective_length(g.library);
                out.push(LaneAction::Body {
                    owner: self.owner,
                    instance_id,
                    grab_offset_beats,
                    start_beat: crate::clip_placement::snapped_move(raw, len, g.grid, g.snap)
                        .max(0.0),
                    first_frame,
                    copy: first_frame
                        && self
                            .ui
                            .input(|i| crate::controls::current().copy_drag(&i.modifiers)),
                });
            }
            Grab::Trim(state) => {
                let Some(press) = self.ui.input(|i| i.pointer.press_origin()) else {
                    return;
                };
                out.push(LaneAction::Trim {
                    owner: self.owner,
                    state,
                    delta_beats: (pos.x - press.x) / g.rect.width() * g.view.visible_beats(),
                    grid: g.grid,
                    snap: g.snap,
                    first_frame,
                });
            }
        }
    }
}
