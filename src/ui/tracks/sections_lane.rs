//! The sections lane under the ruler, drawn while the song has a section: each section a bar in
//! its muted colour over its span with its name at the left. A read-only view goes in, the app's
//! actions come out (`SlimphonicApp::apply_section_actions`). Body drag moves and edge drag
//! resizes through the clips' own code, snapped to bars (with a key that ignores the grid: to the grid), previewed
//! through `sections::clamp_edit` and committed once on release (Escape ends the drag in egui, so nothing commits). Also the name
//! field popup and where it sits.

use super::*;
use crate::app_state::SectionName;
use crate::clip_placement::{resize_placement, Placement};
use crate::controls;
use crate::name_color::{color_for_name, muted};
use crate::sections::{clamp_edit, Section};
use crate::span_edit::{self, SnapGrid};
use crate::ui::widgets::MenuUntilClosedExt;

pub(crate) struct SectionsView<'a> {
    /// The lane: the row from the lanes' left edge to the pane's right.
    pub lane: egui::Rect,
    pub view: TimelineView,
    pub sections: &'a [Section],
    pub selected: Option<u64>,
    pub bar_beats: f32,
    pub grid: SnapGrid,
    /// Snap is on (the setting); with `grid_held` it is to the grid instead of bars.
    pub snap: bool,
    pub grid_held: bool,
}

pub(crate) enum SectionAction {
    /// A double-click on empty lane: a section from this bar line; the lane is where its name
    /// field sits.
    Create(f32, egui::Rect),
    /// A plain click on empty lane.
    Deselect,
    /// A section is selected; a click also puts the start position at `at`.
    Select {
        id: u64,
        at: Option<f32>,
    },
    /// A drag ended: the placement it wanted, `grab` the edge (`None`: a move).
    Commit {
        id: u64,
        wanted: Placement,
        grab: Option<InstanceDragKind>,
    },
    /// Rename section `id`, its bar where the name field sits.
    Rename(u64, egui::Rect),
    Remove(u64),
    Color(u64, Option<egui::Color32>),
}

impl SectionsView<'_> {
    fn snap_beat(&self, beat: f32) -> f32 {
        match (self.snap, self.grid_held) {
            (false, _) => beat,
            (true, true) => span_edit::snap(beat, self.grid, true),
            (true, false) => (beat / self.bar_beats).round() * self.bar_beats,
        }
    }

    /// What a press (`action`, at `press_x`) asks for with the pointer at `pointer_x`, before the
    /// neighbours clamp it.
    fn wanted(&self, (action, press_x): (PressAction, f32), pointer_x: f32) -> Option<Placement> {
        let mut placement = self
            .sections
            .iter()
            .find(|s| s.id == action.id())?
            .placement;
        match action {
            PressAction::Body {
                grab_offset_beats, ..
            } => {
                let raw = self.view.x_to_beat(self.lane, pointer_x) - grab_offset_beats;
                placement.start_beat = self.snap_beat(raw).max(0.0);
            }
            PressAction::Resize(state) => {
                let delta =
                    (pointer_x - press_x) / self.lane.width().max(1.0) * self.view.visible_beats();
                let edge = match state.kind {
                    InstanceDragKind::ResizeLeft => state.orig_start_beat,
                    InstanceDragKind::ResizeRight => state.orig_start_beat + state.orig_length,
                };
                let snapped = self.snap_beat(edge + delta) - edge;
                // Snapped here, in bars: the resize itself takes the delta as it is.
                resize_placement(&mut placement, &state, snapped, self.grid, false);
            }
        }
        Some(placement)
    }

    pub(super) fn bar(&self, placement: &Placement) -> egui::Rect {
        let (x0, x1) = (
            self.view.beat_to_x(self.lane, placement.start_beat),
            self.view.beat_to_x(self.lane, placement.end_beat(0.0)),
        );
        egui::Rect::from_x_y_ranges(x0..=x1, self.lane.shrink2(egui::vec2(0.0, 1.0)).y_range())
    }
}

/// Draws the lane and reads its input.
pub(crate) fn draw_sections_lane(ui: &mut egui::Ui, v: &SectionsView<'_>) -> Vec<SectionAction> {
    let mut out = Vec::new();
    let response = ui.interact(
        v.lane,
        ui.id().with("sections_lane"),
        egui::Sense::click_and_drag(),
    );
    let drag_id = response.id.with("drag");
    let menu_id = response.id.with("menu_target");
    let pointer = ui.input(|i| i.pointer.interact_pos());
    let on_beat = |beat| hit_test_body(v.sections, beat, |s| s.placement.effective_length(0.0));
    let under = |pos: egui::Pos2| on_beat(v.view.x_to_beat(v.lane, pos.x));
    let min_length = span_edit::min_span(v.grid, v.snap);

    if response.drag_started_by(egui::PointerButton::Primary) {
        let press = ui.input(|i| i.pointer.press_origin());
        let pressed = press.and_then(|press| {
            classify_press(
                v.sections,
                |s| s.placement.effective_length(0.0),
                |_| Some(min_length),
                v.view,
                v.lane,
                Some(press),
            )
            .zip(Some(press.x))
        });
        // Always written, `None` on empty lane: a drag cancelled by Escape never reached its
        // release, and its entry must not move a section for the next press.
        ui.memory_mut(|m| m.data.insert_temp(drag_id, pressed));
        if let Some((action, _)) = pressed {
            out.push(SectionAction::Select {
                id: action.id(),
                at: None,
            });
        }
    }
    let mut preview = None;
    let mut lit_edge = None;
    let held = response.dragged_by(egui::PointerButton::Primary);
    let released = response.drag_stopped_by(egui::PointerButton::Primary);
    if held || released {
        let drag = ui
            .memory(|m| m.data.get_temp::<Option<(PressAction, f32)>>(drag_id))
            .flatten();
        // Escape needs no code here: egui ends the drag without a stop, so nothing commits.
        if let (Some(drag), Some(pointer)) = (drag, pointer) {
            let (action, _) = drag;
            let id = action.id();
            let grab = match action {
                PressAction::Resize(state) => Some(state.kind),
                PressAction::Body { .. } => None,
            };
            if let Some(wanted) = v.wanted(drag, pointer.x) {
                if released {
                    out.push(SectionAction::Commit { id, wanted, grab });
                } else {
                    preview = Some((id, clamp_edit(v.sections, id, wanted, grab, min_length)));
                }
            }
            if grab.is_some() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            }
        }
        if released {
            ui.memory_mut(|m| m.data.remove::<Option<(PressAction, f32)>>(drag_id));
        }
    } else if response.clicked() {
        let click = lane_click(
            ui,
            "sections_lane",
            &response,
            v.view,
            v.lane,
            v.grid.division,
            |pos| on_beat(v.view.x_to_beat(v.lane, pos.x)),
        );
        let hit = response.interact_pointer_pos().and_then(under);
        match hit.and_then(|id| v.sections.iter().find(|s| s.id == id)) {
            Some(section) if rename_click(ui, click, &response) => {
                out.push(SectionAction::Rename(section.id, v.bar(&section.placement)))
            }
            Some(section) => out.push(SectionAction::Select {
                id: section.id,
                at: Some(section.start()),
            }),
            None if click.is_double() => {
                if let Some(pos) = response.interact_pointer_pos() {
                    let beat = v.view.x_to_beat(v.lane, pos.x).max(0.0);
                    out.push(SectionAction::Create(
                        (beat / v.bar_beats).floor() * v.bar_beats,
                        egui::Rect::from_x_y_ranges(pos.x..=pos.x, v.lane.y_range()),
                    ));
                }
            }
            None => out.push(SectionAction::Deselect),
        }
    } else if response.secondary_clicked() {
        let hit = response.interact_pointer_pos().and_then(under);
        ui.memory_mut(|m| m.data.insert_temp(menu_id, hit));
        let mods = ui.input(|i| i.modifiers);
        if let Some(id) = hit.filter(|_| controls::current().rmb_deletes(&mods)) {
            out.push(SectionAction::Remove(id));
        }
    } else if let Some(pos) = response.hover_pos() {
        let edge = match hit_test_edges(
            v.sections,
            |s| s.placement.effective_length(0.0),
            v.view,
            v.lane,
            pos,
        ) {
            Some(InstanceHit::LeftEdge(id)) => Some((id, true)),
            Some(InstanceHit::RightEdge(id)) => Some((id, false)),
            _ => None,
        };
        if let Some((id, left)) = edge {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            let section = v.sections.iter().find(|s| s.id == id);
            lit_edge = section.map(|s| (v.bar(&s.placement), left));
        }
    }

    let target: Option<u64> = ui
        .memory(|m| m.data.get_temp::<Option<u64>>(menu_id))
        .flatten();
    if let Some(section) = target.and_then(|id| v.sections.iter().find(|s| s.id == id)) {
        let bar = v.bar(&section.placement);
        response.item_menu_until_closed(|ui| section_menu(ui, section, bar, &mut out));
    }

    paint_sections(ui, v, preview);
    if let Some((bar, left)) = lit_edge {
        crate::ui::widgets::paint_crop_edge(&ui.painter().with_clip_rect(v.lane), bar, left);
    }
    out
}

/// A section's menu: Rename, the colour menu, Remove (a clip's wordings).
fn section_menu(
    ui: &mut egui::Ui,
    section: &Section,
    bar: egui::Rect,
    out: &mut Vec<SectionAction>,
) {
    // not a pill: menu entry
    if ui.button("Rename\u{2026}").clicked() {
        out.push(SectionAction::Rename(section.id, bar));
        ui.close();
    }
    let menu = ColorMenu {
        current: section_color(section),
        overridden: section.color.is_some(),
        reset_label: RESET_TO_NAME_COLOR,
    };
    if let Some(pick) = change_color_menu(ui, menu) {
        out.push(SectionAction::Color(section.id, pick.as_override()));
    }
    ui.separator();
    // not a pill: menu entry
    if ui.button("Remove").clicked() {
        out.push(SectionAction::Remove(section.id));
        ui.close();
    }
}

/// The sections touching `view`, in their muted colour: built once a frame for the lanes' washes
/// and lines and the ruler's lines.
pub(super) fn visible_spans(sections: &[Section], view: TimelineView) -> Vec<SectionSpan> {
    let (first, last) = view.visible_range();
    sections
        .iter()
        .filter(|s| s.end() >= first && s.start() <= last)
        .map(|s| SectionSpan {
            start: s.start(),
            end: s.end(),
            color: muted(section_color(s)),
        })
        .collect()
}

/// The colour a section is given: its override, else its name's (the bar draws it `muted`).
fn section_color(section: &Section) -> egui::Color32 {
    section
        .color
        .unwrap_or_else(|| color_for_name(&section.name))
}

fn paint_sections(ui: &egui::Ui, v: &SectionsView<'_>, preview: Option<(u64, Placement)>) {
    let painter = ui.painter().with_clip_rect(v.lane);
    painter.rect_filled(v.lane, 2.0, ui.visuals().extreme_bg_color);
    let palette = crate::theme::palette();
    for section in v.sections {
        let placement = match preview {
            Some((id, p)) if id == section.id => p,
            _ => section.placement,
        };
        let bar = v.bar(&placement);
        if !bar.intersects(v.lane) {
            continue;
        }
        painter.rect_filled(bar, 2.0, muted(section_color(section)));
        if v.selected == Some(section.id) {
            painter.rect_stroke(
                bar,
                2.0,
                egui::Stroke::new(crate::theme::BORDER_WIDTH, palette.selection_stroke),
                egui::StrokeKind::Inside,
            );
        }
        painter.with_clip_rect(bar.intersect(v.lane)).text(
            egui::pos2(bar.left().max(v.lane.left()) + 4.0, bar.center().y),
            egui::Align2::LEFT_CENTER,
            &section.name,
            crate::ui::widgets::pill_font(),
            palette.clip_text,
        );
    }
}

impl SlimphonicApp {
    /// The name field's floating popup (a clip rename's look); Enter renames the section or makes
    /// one over the loop area, Escape closes it.
    pub(super) fn draw_section_name_popup(&mut self, ctx: &egui::Context) {
        let Some(&target) = self.renames.section_name.target() else {
            return;
        };
        let gone = match target {
            SectionName::Section(id) => self.sections.list.iter().all(|s| s.id != id),
            SectionName::LoopArea => self.song_loop.active().is_none(),
        };
        if gone {
            self.renames.section_name.finish();
            return;
        }
        let anchor = self.renames.section_name_anchor;
        let title = self.renames.section_name_title;
        let popup = self
            .renames
            .section_name
            .popup(ctx, "section_name_popup", title, anchor);
        if let Some(typed) = popup {
            self.confirm_section_name(target, typed.trim());
        }
    }
}
