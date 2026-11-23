//! Slim Chorus's placeholder panel: its 10 controls through the generic list. The real panel
//! replaces it (unit C3 of `plans/20261123.SlimChorus.md`).

use std::sync::Arc;

use eframe::egui;

use crate::effects;

/// Fixed: room for 10 generic rows (about 26 px each) without a scrollbar.
pub(crate) fn measure_panel_size() -> egui::Vec2 {
    egui::vec2(440.0, 300.0)
}

pub(crate) fn draw_panel(ui: &mut egui::Ui, slot: &Arc<effects::EffectSlot>) {
    super::effects_ui::generic_panel::generic_control_list(
        ui,
        &slot.controls,
        &|_| false,
        None,
        false,
    );
}
