//! The clip-selection and clip-menu gestures every lane shares, whoever owns it: a track's
//! lane (`lane_gestures.rs`) and the tempo row (`tempo_row.rs`) both call these, so a click, an
//! erasing press and a right-click mean the same on either. No `Track`, no `RowCtx`.

use super::*;
use crate::app_clips::SelectedClipInstance;
use crate::lane_owner::LaneOwner;
use crate::track_selection::ClickMods;

/// A click on a placement: its selection entry and the modifiers (extend, toggle) it came with.
pub(super) fn clip_click(
    ui: &egui::Ui,
    owner: SelectionOwner,
    kind: ClipKind,
    instance_id: u64,
) -> (SelectedClipInstance, ClickMods) {
    let mods = ui.input(|i| crate::controls::current().click_mods(&i.modifiers));
    (
        SelectedClipInstance {
            owner,
            kind,
            instance_id,
        },
        mods,
    )
}

/// A right-button press where right-click erases: the clip selection ends, whether or not the
/// press hits a clip (the piano roll does the same for notes).
pub(super) fn erasing_press(ui: &egui::Ui) -> bool {
    ui.input(|i| {
        i.pointer.button_pressed(egui::PointerButton::Secondary)
            && crate::controls::current().eraser(true, &i.modifiers)
    })
}

/// What a right-click landed on, as the lane's hit test reports it.
pub(super) enum MenuHit {
    /// A placement: its library clip and screen rect (the menu anchors above it).
    Clip {
        instance_id: u64,
        clip: ClipRef,
        rect: Option<egui::Rect>,
    },
    /// Something on the lane that took the click itself (a fade handle's reset).
    Handled,
    Empty,
}

/// What a lane's right-click asks for.
pub(super) enum LaneMenuClick {
    Clip(ClipMenu),
    /// Empty lane, at this position.
    Empty(egui::Pos2),
}

/// A right-click where right-click means the menu: `hit` says what is under the pointer. A click
/// on a point took it for the point's menu (`point_menu_opened`).
pub(super) fn menu_click(
    ui: &egui::Ui,
    response: &egui::Response,
    point_menu_opened: bool,
    owner: LaneOwner,
    kind: ClipKind,
    hit: impl FnOnce(egui::Pos2) -> MenuHit,
) -> Option<LaneMenuClick> {
    if !response.secondary_clicked() || point_menu_opened {
        return None;
    }
    let menu = ui.input(|i| {
        crate::controls::current().rmb_on_item(&i.modifiers) == crate::controls::RmbAction::Menu
    });
    let pos = response.interact_pointer_pos().filter(|_| menu)?;
    match hit(pos) {
        MenuHit::Handled => None,
        MenuHit::Empty => Some(LaneMenuClick::Empty(pos)),
        MenuHit::Clip {
            instance_id,
            clip,
            rect,
        } => Some(LaneMenuClick::Clip(ClipMenu {
            owner,
            kind,
            instance_id,
            clip,
            pos,
            rect: rect.unwrap_or(egui::Rect::from_center_size(pos, egui::Vec2::ZERO)),
            on_take_row: false,
        })),
    }
}
