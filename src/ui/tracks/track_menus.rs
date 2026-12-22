//! The track header's context menu and its colour, freeze, bake and group entries.

use super::*;
use crate::ui::widgets::{self, MenuUntilClosedExt};

/// What the "Change color" swatch grid picked.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum ColorPick {
    Set(egui::Color32),
    /// Back to the colour derived from the name.
    Reset,
}

impl ColorPick {
    /// As stored: `None` means "from the name".
    pub(crate) fn as_override(self) -> Option<egui::Color32> {
        match self {
            ColorPick::Set(color) => Some(color),
            ColorPick::Reset => None,
        }
    }
}

/// Side of one swatch in the "Change color" grid, in points.
const SWATCH_SIZE: f32 = 18.0;

/// The reset entry's label where the colour otherwise comes from the name.
pub(crate) const RESET_TO_NAME_COLOR: &str = "Reset to name color";

/// The reset entry's label on a Group member or a linked automation track.
pub(super) const RESET_TO_PARENT_COLOR: &str = "Reset to parent colour";

/// What the "Change color" entry shows for one item.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct ColorMenu {
    /// Ringed in the grid.
    pub current: egui::Color32,
    /// Whether the user picked it (enables the reset entry).
    pub overridden: bool,
    /// The reset entry's label: where the colour goes back to.
    pub reset_label: &'static str,
}

/// The "Change color" context-menu entry every coloured item shares (a
/// track, a sample or automation clip in the Browser): a submenu holding
/// the `name_color::swatch_color` grid, the current colour ringed, and a
/// reset entry while overridden.
pub(crate) fn change_color_menu(ui: &mut egui::Ui, menu: ColorMenu) -> Option<ColorPick> {
    let mut pick = None;
    crate::ui::widgets::submenu(ui, "Change color", |ui| {
        ui.spacing_mut().item_spacing = egui::vec2(2.0, 2.0);
        for row in 0..name_color::SWATCH_ROWS {
            ui.horizontal(|ui| {
                for column in 0..name_color::SWATCH_COLUMNS {
                    let color = name_color::swatch_color(row, column);
                    let (rect, response) = ui.allocate_exact_size(
                        egui::vec2(SWATCH_SIZE, SWATCH_SIZE),
                        egui::Sense::click(),
                    );
                    ui.painter().rect_filled(rect, 2.0, color);
                    if color == menu.current || response.hovered() {
                        ui.painter().rect_stroke(
                            rect,
                            2.0,
                            egui::Stroke::new(theme::BORDER_WIDTH, theme::palette().clip_text),
                            egui::StrokeKind::Inside,
                        );
                    }
                    if response.clicked() {
                        pick = Some(ColorPick::Set(color));
                        ui.close();
                    }
                }
            });
        }
        ui.add_space(4.0);
        if ui
            // not a pill: menu entry
            .add_enabled(menu.overridden, egui::Button::new(menu.reset_label))
            .clicked()
        {
            pick = Some(ColorPick::Reset);
            ui.close();
        }
    });
    pick
}

/// The "+ Add" menu's entries: label, the track made, hover key (empty for none).
pub(super) fn add_track_kinds() -> [(&'static str, PickedInstrument, &'static str); 7] {
    [
        ("+ Instrument track", PickedInstrument::EmptyInstrument, ""),
        ("+ Samples track", PickedInstrument::Sample, ""),
        ("+ Recording track", PickedInstrument::Recording, ""),
        ("+ Automation track", PickedInstrument::Automation, ""),
        ("+ Bus", PickedInstrument::Bus, ""),
        ("+ Group", PickedInstrument::Group, "tracks.add_group"),
        (
            "+ Reference track",
            PickedInstrument::Reference,
            "tracks.add_reference",
        ),
    ]
}

/// `add_track_kinds` as entries, `marked` the key row (Enter picks it); the kind picked.
pub(super) fn add_track_entries(
    ui: &mut egui::Ui,
    marked: Option<usize>,
    enter: bool,
) -> Option<PickedInstrument> {
    let mut picked = None;
    for (i, (label, kind, hover)) in add_track_kinds().into_iter().enumerate() {
        let is_marked = marked == Some(i);
        // not a pill: menu entry
        let mut item = ui.add(egui::Button::new(label).selected(is_marked));
        if !hover.is_empty() {
            item = item.on_hover_text(texts::text(hover));
        }
        if item.clicked() || (enter && is_marked) {
            picked = Some(kind);
        }
    }
    picked
}

/// "Add Track below": the "+ Add" menu as a pop-out; not on a Reference track (own strip).
pub(super) fn add_track_below_entry(
    ui: &mut egui::Ui,
    track: &Track,
    slot: &mut Option<(u64, PickedInstrument)>,
) {
    if track.kind.is_outside_mix() {
        return;
    }
    ui.separator();
    let picked = widgets::submenu(ui, "Add Track below", |ui| {
        add_track_entries(ui, None, false)
    });
    if let Some(kind) = picked.inner.flatten() {
        *slot = Some((track.id, kind));
        ui.close();
    }
}

/// The dimmed line a track menu opens with when it acts on several
/// tracks, `(label, tooltip)`.
pub(super) fn selection_line(target_count: usize) -> Option<(String, String)> {
    (target_count > 1).then(|| {
        (
            format!("{target_count} tracks selected"),
            texts::text("track_menu.selection").to_string(),
        )
    })
}

/// The shared right-click menu on a track's name button: dimmed info lines
/// (`info_lines`, asked only while the menu is open: `selection_line`) and a
/// separator, then "Change color", what `after_color` adds (Change Instrument), Rename and
/// Delete, plus whatever `extra` adds (drawing its own leading separator).
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_track_context_menu(
    response: &egui::Response,
    info_lines: impl FnOnce() -> Vec<(String, String)>,
    color: ColorMenu,
    on_color: impl FnOnce(ColorPick),
    after_color: impl FnOnce(&mut egui::Ui),
    on_rename: impl FnOnce(),
    on_remove: impl FnOnce(),
    grouping: crate::app_grouping::GroupMenu,
    on_group: impl FnOnce(crate::app_grouping::GroupAction),
    freeze: Option<FreezeMenu>,
    on_freeze: impl FnOnce(FreezeAction),
    extra: impl FnOnce(&mut egui::Ui),
) {
    response.context_menu_until_closed(|ui| {
        let lines = info_lines();
        for (label, tooltip) in &lines {
            ui.add(egui::Label::new(egui::RichText::new(label).weak()))
                .on_hover_text(tooltip);
        }
        if !lines.is_empty() {
            ui.separator();
        }
        if let Some(pick) = change_color_menu(ui, color) {
            on_color(pick);
        }
        after_color(ui);
        ui.separator();
        // not a pill: menu entry
        if ui.button("Rename").clicked() {
            on_rename();
            ui.close();
        }
        // not a pill: menu entry
        if ui.button("Delete").clicked() {
            on_remove();
            ui.close();
        }
        if let Some(action) = group_menu_entries(ui, grouping) {
            on_group(action);
            ui.close();
        }
        if let Some(action) = freeze_menu_entries(ui, freeze) {
            on_freeze(action);
            ui.close();
        }
        extra(ui);
    });
}

/// What a track's menu offers about freezing and baking; `None` where the
/// track cannot be frozen.
#[derive(Clone, Copy)]
pub(super) struct FreezeMenu {
    frozen: bool,
    stale: bool,
    /// An Instrument track: its bake may keep the effects.
    instrument: bool,
}

pub(super) fn freeze_menu_for(track: &crate::Track) -> Option<FreezeMenu> {
    crate::app_freeze::can_freeze(track.kind).then(|| FreezeMenu {
        frozen: track.is_frozen(),
        stale: track.is_frozen_stale(),
        instrument: track.kind == crate::TrackKind::Instrument,
    })
}

/// The Freeze pop-out, or Unfreeze (Refreeze) plain on a frozen track; then the Bake pop-out.
fn freeze_menu_entries(ui: &mut egui::Ui, menu: Option<FreezeMenu>) -> Option<FreezeAction> {
    let menu = menu?;
    ui.separator();
    let freeze = freeze_entries(ui, menu);
    let bake = bake_entries(ui, menu);
    freeze.or(bake)
}

/// Menu entries `(label, hover key, action)`; the action of the one clicked.
fn action_entries(
    ui: &mut egui::Ui,
    entries: &[(&str, &str, FreezeAction)],
) -> Option<FreezeAction> {
    let mut picked = None;
    for (label, hover, action) in entries {
        // not a pill: menu entry
        if ui
            .button(*label)
            .on_hover_text(texts::text(hover))
            .clicked()
        {
            picked = Some(*action);
        }
    }
    picked
}

fn freeze_entries(ui: &mut egui::Ui, menu: FreezeMenu) -> Option<FreezeAction> {
    use FreezeAction::*;
    if menu.frozen {
        let entries = [
            ("Refreeze", "track_menu.refreeze", Refreeze),
            ("Unfreeze", "track_menu.unfreeze", Unfreeze),
        ];
        // Drops the first (Refreeze) unless the freeze is stale.
        return action_entries(ui, &entries[usize::from(!menu.stale)..]);
    }
    let entries = [
        ("Audio only", "track_menu.freeze", Freeze),
        (
            "Audio and effects",
            "track_menu.freeze_with_effects",
            FreezeWithEffects,
        ),
    ];
    widgets::submenu(ui, "Freeze", |ui| action_entries(ui, &entries))
        .inner
        .flatten()
}

/// Bake's "Audio only" (the effects stay) is for Instrument tracks.
fn bake_entries(ui: &mut egui::Ui, menu: FreezeMenu) -> Option<FreezeAction> {
    use FreezeAction::*;
    let entries = [
        ("Audio only", "track_menu.bake_instrument", Bake),
        (
            "Audio and effects",
            "track_menu.bake_with_effects",
            BakeWithEffects,
        ),
    ];
    // Drops the first (Audio only) unless an Instrument track.
    let shown = &entries[usize::from(!menu.instrument)..];
    widgets::submenu(ui, "Bake", |ui| action_entries(ui, shown))
        .inner
        .flatten()
}

/// A track menu's Group / Ungroup entries (plan 1.6, 1.7): Group when
/// every target can be grouped; the two Ungroup choices on a grouped
/// track; Ungroup on a Group dissolves it. Returns the one clicked.
fn group_menu_entries(
    ui: &mut egui::Ui,
    menu: crate::app_grouping::GroupMenu,
) -> Option<crate::app_grouping::GroupAction> {
    use crate::app_grouping::GroupAction;
    if !(menu.can_group || menu.has_members || menu.has_groups) {
        return None;
    }
    let shortcut = |keys: &str| {
        if cfg!(target_os = "macos") {
            keys.replace("Ctrl", "Cmd")
        } else {
            keys.to_string()
        }
    };
    ui.separator();
    let mut picked = None;
    if menu.can_group
        && ui
            // not a pill: menu entry
            .add(egui::Button::new("Group").shortcut_text(shortcut("Ctrl+G")))
            .on_hover_text(texts::text("track_menu.group"))
            .clicked()
    {
        picked = Some(GroupAction::Group);
    }
    if menu.has_members || menu.has_groups {
        let label = if menu.has_members {
            "Ungroup and reroute"
        } else {
            "Ungroup (dissolve group)"
        };
        if ui
            // not a pill: menu entry
            .add(egui::Button::new(label).shortcut_text(shortcut("Ctrl+Shift+G")))
            .on_hover_text(texts::text("track_menu.ungroup_reroute"))
            .clicked()
        {
            picked = Some(GroupAction::UngroupReroute);
        }
    }
    if menu.has_members
        && ui
            // not a pill: menu entry
            .button("Ungroup and break connections")
            .on_hover_text(texts::text("track_menu.ungroup_break"))
            .clicked()
    {
        picked = Some(GroupAction::UngroupBreak);
    }
    picked
}
