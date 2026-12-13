//! The track header's context menu and its colour, freeze, bake and group entries, plus the voice readout.

use super::*;
use crate::ui::widgets::MenuUntilClosedExt;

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
    ui.menu_button("Change color", |ui| {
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

/// The polyphony line an Instrument track's name-button menu opens with,
/// `(label, tooltip)`, for a plugin's `clap.voice-info`. That extension reports the
/// patch's voice count (how many it can use; 1 = mono) and the allocated
/// capacity, never how many voices are sounding now, so the readout is a
/// static "voices N/M", or "N voices" when the two agree. A count outside
/// the spec's `1..=capacity` shows the capacity alone.
pub(super) fn voice_info_readout(info: &clap_abi::ClapVoiceInfo) -> Option<(String, String)> {
    let (count, capacity) = (info.voice_count, info.voice_capacity);
    let plural = |n: u32| if n == 1 { "voice" } else { "voices" };
    if (1..=capacity).contains(&count) {
        let label = if count == capacity {
            format!("{count} {}", plural(count))
        } else {
            format!("voices {count}/{capacity}")
        };
        let tooltip = texts::fill(
            "track_menu.polyphony",
            &[
                ("count", &count),
                ("capacity", &capacity),
                ("voices", &plural(capacity)),
            ],
        );
        Some((label, tooltip))
    } else if capacity > 0 {
        Some((
            format!("{capacity} {}", plural(capacity)),
            texts::fill(
                "track_menu.polyphony_capacity",
                &[("capacity", &capacity), ("voices", &plural(capacity))],
            ),
        ))
    } else {
        None
    }
}

/// The voices line an Instrument track's name-button menu opens with:
/// its plugin's `clap.voice-info`, `None` for a plugin without it (or any
/// other kind of track). Asks the plugin's main-thread half, never the
/// audio lock.
pub(super) fn track_voices_line(track: &Track) -> Option<(String, String)> {
    if track.kind != crate::TrackKind::Instrument {
        return None;
    }
    track
        .track
        .with_clap_main_thread(|main| main.voice_info())
        .flatten()
        .and_then(|info| voice_info_readout(&info))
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
/// (`info_lines`, asked only while the menu is open: `selection_line`, a
/// voices line) and a separator, then "Change color", Rename and Delete,
/// plus whatever `extra` adds (drawing its own leading separator).
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_track_context_menu(
    response: &egui::Response,
    info_lines: impl FnOnce() -> Vec<(String, String)>,
    color: ColorMenu,
    on_color: impl FnOnce(ColorPick),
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

/// "Remove covered takes" on a track that holds sample clips: enabled while a clip is
/// covered everywhere (the ids are read from the lane at the click) and the track is not frozen.
pub(super) fn covered_takes_entry(
    ui: &mut egui::Ui,
    i: usize,
    track: &Track,
    libs: &crate::app_clips::ClipLibraries<'_>,
    (mix_rate, declick): (u32, bool),
    action: &mut Option<(usize, Vec<u64>)>,
) {
    if !track.kind.supports_sample_clips() {
        return;
    }
    let resolved = crate::clip_mix::resolve_track(
        &track.sample_instances,
        libs.sample,
        &libs.map,
        mix_rate,
        declick,
    );
    let ids = crate::clip_mix::removable_ids(&resolved);
    let enabled = !ids.is_empty() && !track.is_frozen();
    ui.separator();
    // not a pill: menu entry
    let entry = ui.add_enabled(enabled, egui::Button::new("Remove covered takes"));
    if enabled
        && entry
            .on_hover_text(texts::text("track_menu.remove_covered"))
            .clicked()
    {
        *action = Some((i, ids));
        ui.close();
    }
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

/// Freeze and Freeze with effects, or Unfreeze on a frozen track; then the
/// bake entries.
fn freeze_menu_entries(ui: &mut egui::Ui, menu: Option<FreezeMenu>) -> Option<FreezeAction> {
    let menu = menu?;
    ui.separator();
    let freeze = freeze_entries(ui, menu);
    let bake = bake_entries(ui, menu);
    freeze.or(bake)
}

fn freeze_entries(ui: &mut egui::Ui, menu: FreezeMenu) -> Option<FreezeAction> {
    if menu.frozen {
        if menu.stale
            && ui
                // not a pill: menu entry
                .button("Refreeze")
                .on_hover_text(texts::text("track_menu.refreeze"))
                .clicked()
        {
            return Some(FreezeAction::Refreeze);
        }
        return ui
            // not a pill: menu entry
            .button("Unfreeze")
            .on_hover_text(texts::text("track_menu.unfreeze"))
            .clicked()
            .then_some(FreezeAction::Unfreeze);
    }
    if ui
        // not a pill: menu entry
        .button("Freeze")
        .on_hover_text(texts::text("track_menu.freeze"))
        .clicked()
    {
        return Some(FreezeAction::Freeze);
    }
    // not a pill: menu entry
    ui.button("Freeze with effects")
        .on_hover_text(texts::text("track_menu.freeze_with_effects"))
        .clicked()
        .then_some(FreezeAction::FreezeWithEffects)
}

/// Bake audio (Instrument tracks only: the effects stay) and Bake audio +
/// effects (the chain is removed).
fn bake_entries(ui: &mut egui::Ui, menu: FreezeMenu) -> Option<FreezeAction> {
    ui.separator();
    if menu.instrument
        && ui
            // not a pill: menu entry
            .button("Bake audio")
            .on_hover_text(texts::text("track_menu.bake_instrument"))
            .clicked()
    {
        return Some(FreezeAction::Bake);
    }
    // not a pill: menu entry
    ui.button("Bake audio + effects")
        .on_hover_text(texts::text("track_menu.bake_with_effects"))
        .clicked()
        .then_some(FreezeAction::BakeWithEffects)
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
