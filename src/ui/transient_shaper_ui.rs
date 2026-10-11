//! The Transient Shaper's editor panel: a stub until S4 draws the real one. It lists the
//! plugin's 14 controls through the generic panel's list, which the exhaustive
//! `effects_ui.rs` size and draw matches need an arm for.

use std::sync::Arc;

use eframe::egui;

use crate::effects;

/// Fixed for now: room for 14 generic rows (about 26 px each) without a scrollbar.
pub(crate) fn measure_panel_size() -> egui::Vec2 {
    egui::vec2(440.0, 420.0)
}

pub(crate) fn draw_panel(ui: &mut egui::Ui, slot: &Arc<effects::EffectSlot>) {
    super::effects_ui::generic_control_list(ui, &slot.controls, &|_| false, None, false);
}
