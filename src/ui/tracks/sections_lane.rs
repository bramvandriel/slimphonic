//! The sections lane under the ruler, drawn while the song has a section: each section a bar in
//! its muted colour over its span with its name at the left. A read-only view goes in, the app's
//! actions come out (`SlimphonicApp::apply_section_actions`). Body drag moves and edge drag
//! resizes through the clips' own code, snapped to bars (the precision key: the grid), previewed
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
    pub grid_division: u32,
    /// Snap is on (the setting); `precision` held snaps to the grid instead of bars.
    pub snap: bool,
    pub precision: bool,
    pub min_length: f32,
}

pub(crate) enum SectionAction {
    /// A double-click on empty lane: a section from this bar line.
    Create(f32),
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
    Rename(u64),
    Remove(u64),
    Color(u64, Option<egui::Color32>),
}

/// A press that started on a section, kept across the drag.
#[derive(Clone, Copy)]
struct Drag {
    id: u64,
    /// The edge resize it is, or `None` for a move.
    resize: Option<InstanceDragState>,
    /// A move: how far inside the section the press was, in beats.
    grab_offset_beats: f32,
    press_x: f32,
}

impl SectionsView<'_> {
    fn snap_beat(&self, beat: f32) -> f32 {
        match (self.snap, self.precision) {
            (false, _) => beat,
            (true, true) => span_edit::snap(beat, self.grid, true),
            (true, false) => (beat / self.bar_beats).round() * self.bar_beats,
        }
    }

    /// What `drag` asks for with the pointer at `pointer_x`, before the neighbours clamp it.
    fn wanted(&self, drag: &Drag, pointer_x: f32) -> Option<Placement> {
        let mut placement = self.sections.iter().find(|s| s.id == drag.id)?.placement;
        match drag.resize {
            None => {
                let raw = self.view.x_to_beat(self.lane, pointer_x) - drag.grab_offset_beats;
                placement.start_beat = self.snap_beat(raw).max(0.0);
            }
            Some(state) => {
                let delta = (pointer_x - drag.press_x) / self.lane.width().max(1.0)
                    * self.view.visible_beats();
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

    fn bar(&self, placement: &Placement) -> egui::Rect {
        let (x0, x1) = (
            self.view.beat_to_x(self.lane, placement.start_beat),
            self.view.beat_to_x(self.lane, placement.end_beat(0.0)),
        );
        egui::Rect::from_x_y_ranges(x0..=x1, self.lane.shrink2(egui::vec2(0.0, 1.0)).y_range())
    }
}

fn grab_of(drag: &Drag) -> Option<InstanceDragKind> {
    drag.resize.map(|state| state.kind)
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
    let under =
        |pos: egui::Pos2| hit_test_body(v.sections, v.view.x_to_beat(v.lane, pos.x), |_| 0.0);

    if response.drag_started_by(egui::PointerButton::Primary) {
        let press = ui.input(|i| i.pointer.press_origin());
        let hit = classify_press(
            v.sections,
            |_| 0.0,
            |_| Some(v.min_length),
            v.view,
            v.lane,
            press,
        );
        let started = match (hit, press) {
            (
                Some(PressAction::Body {
                    id,
                    grab_offset_beats,
                }),
                Some(p),
            ) => Some(Drag {
                id,
                resize: None,
                grab_offset_beats,
                press_x: p.x,
            }),
            (Some(PressAction::Resize(state)), Some(p)) => Some(Drag {
                id: state.instance_id,
                resize: Some(state),
                grab_offset_beats: 0.0,
                press_x: p.x,
            }),
            _ => None,
        };
        if let Some(drag) = started {
            out.push(SectionAction::Select {
                id: drag.id,
                at: None,
            });
            ui.memory_mut(|m| m.data.insert_temp(drag_id, drag));
        }
    }
    let mut preview = None;
    let held = response.dragged_by(egui::PointerButton::Primary);
    let released = response.drag_stopped_by(egui::PointerButton::Primary);
    if held || released {
        let drag: Option<Drag> = ui.memory(|m| m.data.get_temp(drag_id));
        // Escape needs no code here: egui ends the drag without a stop, so nothing commits.
        if let (Some(drag), Some(pointer)) = (drag, pointer) {
            if let Some(wanted) = v.wanted(&drag, pointer.x) {
                let grab = grab_of(&drag);
                if released {
                    out.push(SectionAction::Commit {
                        id: drag.id,
                        wanted,
                        grab,
                    });
                } else {
                    preview = Some((
                        drag.id,
                        clamp_edit(v.sections, drag.id, wanted, grab, v.min_length),
                    ));
                }
            }
            if drag.resize.is_some() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            }
        }
        if released {
            ui.memory_mut(|m| m.data.remove::<Drag>(drag_id));
        }
    } else if response.clicked() {
        let click = lane_click(
            ui,
            "sections_lane",
            &response,
            v.view,
            v.lane,
            v.grid_division,
            |beat| hit_test_body(v.sections, beat, |_| 0.0),
        );
        let hit = response.interact_pointer_pos().and_then(under);
        match hit.and_then(|id| v.sections.iter().find(|s| s.id == id)) {
            Some(section) if rename_click(ui, click, &response) => {
                out.push(SectionAction::Rename(section.id))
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
                    ));
                }
            }
            None => {}
        }
    } else if response.secondary_clicked() {
        let hit = response.interact_pointer_pos().and_then(under);
        ui.memory_mut(|m| m.data.insert_temp(menu_id, hit));
        let mods = ui.input(|i| i.modifiers);
        if let Some(id) = hit.filter(|_| controls::current().rmb_deletes(&mods)) {
            out.push(SectionAction::Remove(id));
        }
    } else if let Some(pos) = response.hover_pos() {
        if matches!(
            hit_test_edges(v.sections, |_| 0.0, v.view, v.lane, pos),
            Some(InstanceHit::LeftEdge(_) | InstanceHit::RightEdge(_))
        ) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        }
    }

    let target: Option<u64> = ui
        .memory(|m| m.data.get_temp::<Option<u64>>(menu_id))
        .flatten();
    if let Some(section) = target.and_then(|id| v.sections.iter().find(|s| s.id == id)) {
        response.item_menu_until_closed(|ui| section_menu(ui, section, &mut out));
    }

    paint_sections(ui, v, preview);
    out
}

/// A section's menu: Rename, the colour menu, Remove (a clip's wordings).
fn section_menu(ui: &mut egui::Ui, section: &Section, out: &mut Vec<SectionAction>) {
    // not a pill: menu entry
    if ui.button("Rename\u{2026}").clicked() {
        out.push(SectionAction::Rename(section.id));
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
    /// Where the name field sits this frame: over the section it renames, or over the loop area
    /// in the ruler. Called once the ruler and the lane are laid out.
    pub(super) fn anchor_section_name(
        &mut self,
        ruler: egui::Rect,
        lane: Option<egui::Rect>,
        view: TimelineView,
    ) {
        self.renames.section_name_anchor = match self.renames.section_name.target() {
            Some(SectionName::Section(id)) => self
                .sections
                .list
                .iter()
                .find(|s| s.id == *id)
                .zip(lane)
                .map(|(s, lane)| {
                    egui::Rect::from_x_y_ranges(
                        view.beat_to_x(lane, s.start())..=view.beat_to_x(lane, s.end()),
                        lane.y_range(),
                    )
                }),
            Some(SectionName::LoopArea) => self.song_loop.active().map(|r| {
                egui::Rect::from_x_y_ranges(
                    view.beat_to_x(ruler, r.start())..=view.beat_to_x(ruler, r.end()),
                    ruler.y_range(),
                )
            }),
            None => None,
        };
    }

    /// The name field's floating popup (a clip rename's look), over its anchor; Enter renames the
    /// section or makes one over the loop area, Escape closes it.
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
        let popup_id = egui::Id::new("section_name_popup");
        let size = egui::AreaState::load(ctx, popup_id)
            .and_then(|state| state.size)
            .unwrap_or(egui::vec2(224.0, 64.0));
        let pos = self.renames.section_name_anchor.map(|anchor| {
            crate::ui::widgets::rename_popup_rect(anchor, size, ctx.content_rect()).min
        });
        let mut open = true;
        let mut window = egui::Window::new("Section name")
            .id(popup_id)
            .order(crate::ui::widgets::DIALOG_ORDER)
            .collapsible(false)
            .resizable(false)
            .open(&mut open);
        if let Some(pos) = pos {
            window = window.fixed_pos(pos);
        }
        window.show(ctx, |ui| {
            let event = self
                .renames
                .section_name
                .show(ui, |ui, edit| ui.add_sized([200.0, 20.0], edit));
            if let RenameEvent::Confirmed(typed) = event {
                self.confirm_section_name(target, typed.trim());
                self.renames.section_name.finish();
            }
        });
        if !open {
            self.renames.section_name.finish();
        }
    }
}
