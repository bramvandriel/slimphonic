//! The effects pane's one Add button and its menu: a search field over the installed effects
//! as the Browser's type tree (MIDI first), a pick routed by the plugin's kind.

use super::*;
use crate::app_effect_move::effect_role_of;
use crate::plugin_prefs::PluginPrefs;
use crate::ui::file_browser::{draw_plugin_type_menu, forget_type_menu_selection};
use crate::ui::widgets::{filter_field, picker_popup_with};

/// What the pane's row needs of the installed plugins: the ones the Add menu lists, the user's
/// kinds and groups, the Browser plugin being dragged over the pane (an effect or MIDI effect)
/// and the Add button's hover text, plus the stream's sample rate and the Tracks pane's grid
/// (faces draw with them).
pub(super) struct RowPlugins<'a> {
    /// Installed, not hidden, audio and MIDI effects only.
    pub(super) installed: &'a [AnyPluginInfo],
    pub(super) prefs: &'a PluginPrefs,
    pub(super) dragging: Option<&'a AnyPluginInfo>,
    pub(super) add_hover: Option<&'a str>,
    pub(super) sample_rate: u32,
    /// The Tracks pane's grid, which the Wummsgeber's cycle view snaps to.
    pub(super) grid: crate::span_edit::SnapGrid,
}

impl<'a> RowPlugins<'a> {
    /// A row offering `installed`, with nothing dragged and no hover text.
    #[cfg(test)]
    pub(super) fn of(installed: &'a [AnyPluginInfo], prefs: &'a PluginPrefs) -> Self {
        Self {
            installed,
            prefs,
            dragging: None,
            add_hover: None,
            sample_rate: 48_000,
            grid: crate::span_edit::SnapGrid::new(4, crate::time_signature::TimeSignature::COMMON),
        }
    }
}

impl RowPlugins<'_> {
    /// The chain `plugin` joins: a MIDI effect the MIDI chain, an audio effect the audio chain.
    pub(super) fn role_of(&self, plugin: &AnyPluginInfo) -> Option<effects::EffectRole> {
        effect_role_of(self.prefs.kind_of(plugin))
    }
}

/// The Add button's label, on three lines.
const ADD_BOX_LABEL: &str = "+\nAdd\neffect";

/// Tests only: the Add button as the last frame drew it.
#[cfg(test)]
pub(crate) const ADD_BOX_PROBE_ID: &str = "effect_add_box_probe";

/// The button's label font: the body text, as the slots' names.
fn add_box_font(style: &egui::Style) -> egui::FontId {
    egui::TextStyle::Body.resolve(style)
}

/// The button's width: its widest label line, measured, with two spaces of breathing room
/// (lesson 2). Whole pixels: egui lays the next box out on a whole pixel.
fn add_box_width(ui: &egui::Ui) -> f32 {
    let font = add_box_font(ui.style());
    let widest = ADD_BOX_LABEL
        .lines()
        .map(|line| {
            ui.painter()
                .layout_no_wrap(line.into(), font.clone(), egui::Color32::WHITE)
                .size()
                .x
        })
        .fold(0.0, f32::max);
    (widest + crate::fonts::text_breathing_room(ui.ctx(), &font)).ceil()
}

/// The Add button in the shape of a slot box, and while its menu is open the menu. Offers
/// MIDI effects when `offer_midi` and audio effects when `offer_audio` (the chains with room
/// left); returns the plugin picked, which closes the menu.
pub(super) fn draw_add_button(
    ui: &mut egui::Ui,
    row: &RowPlugins,
    offer_midi: bool,
    offer_audio: bool,
) -> Option<AnyPluginInfo> {
    // Same `Frame::group` as a real slot box so it lines up.
    let weak_color = ui.visuals().weak_text_color();
    let width = add_box_width(ui);
    let label = egui::RichText::new(ADD_BOX_LABEL).font(add_box_font(ui.style()));
    let group_response = egui::Frame::group(ui.style())
        .fill(ui.visuals().extreme_bg_color)
        .show(ui, |ui| {
            ui.set_width(width);
            ui.set_height(EFFECT_SLOT_HEIGHT);
            ui.centered_and_justified(|ui| {
                ui.add(
                    egui::Label::new(label.color(weak_color)).wrap_mode(egui::TextWrapMode::Extend),
                );
            });
        });
    #[cfg(test)]
    ui.ctx().data_mut(|d| {
        d.insert_temp(
            egui::Id::new(ADD_BOX_PROBE_ID),
            group_response.response.rect,
        )
    });
    let response = ui.interact(
        group_response.response.rect,
        ui.id().with("add_effect_slot"),
        egui::Sense::click(),
    );
    let response = match row.add_hover {
        Some(text) => response.on_hover_text(text),
        None => response,
    };
    let popup_id = ui.make_persistent_id("add_effect_popup");
    let (query_id, focus_id, tree_id) = (
        popup_id.with("query"),
        popup_id.with("focus"),
        popup_id.with("tree"),
    );
    let ctx = ui.ctx().clone();
    if response.clicked() {
        if !egui::Popup::is_id_open(&ctx, popup_id) {
            ctx.data_mut(|d| {
                d.insert_temp(query_id, String::new());
                d.insert_temp(focus_id, true);
            });
            forget_type_menu_selection(&ctx, tree_id);
        }
        egui::Popup::toggle_id(&ctx, popup_id);
    }
    // Closing on a click outside only: a click on a category header must not close it.
    let pick = picker_popup_with(
        popup_id,
        &response,
        220.0,
        egui::PopupCloseBehavior::CloseOnClickOutside,
        |ui| {
            let mut query = ui
                .data(|d| d.get_temp::<String>(query_id))
                .unwrap_or_default();
            let field = filter_field(ui, &mut query, "Search…", f32::INFINITY).response;
            if ui.data_mut(|d| d.remove_temp::<bool>(focus_id)).is_some() {
                field.request_focus();
            }
            ui.data_mut(|d| d.insert_temp(query_id, query.clone()));
            let listed: Vec<AnyPluginInfo> = row
                .installed
                .iter()
                .filter(|p| match row.role_of(p) {
                    Some(effects::EffectRole::Midi) => offer_midi,
                    Some(effects::EffectRole::Audio) => offer_audio,
                    None => false,
                })
                .cloned()
                .collect();
            let max_height = ui.ctx().content_rect().height() * MENU_HEIGHT_SHARE;
            draw_plugin_type_menu(ui, tree_id, &listed, row.prefs, &query, max_height)
        },
    )
    .flatten();
    if pick.is_some() {
        egui::Popup::close_id(&ctx, popup_id);
    }
    pick
}

/// The menu's list is at most this share of the window's height.
const MENU_HEIGHT_SHARE: f32 = 0.6;
