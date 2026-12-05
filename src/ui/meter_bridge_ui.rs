//! Slim Meter Bridge's panel: a read-only view of the slot's readings that returns actions
//! (`links_ui.rs`' shape). A shell for now: the song's and the reference's highest peak since
//! Reset, which proves the pair tap's frames reach the GUI.

use std::sync::Arc;

use eframe::egui;

use super::widgets::button_pill;
use crate::effects;

/// The panel's size until its rows are designed.
const PANEL_SIZE: egui::Vec2 = egui::vec2(640.0, 64.0);
/// A peak below this reads "-inf".
const FLOOR_DB: f32 = -120.0;

/// What the panel shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct MeterBridgeView {
    /// Highest peak since Reset in dBFS; `None` until a sample has arrived.
    pub(crate) song_peak_db: Option<f32>,
    pub(crate) reference_peak_db: Option<f32>,
}

/// What the panel asks the app to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MeterBridgeAction {
    Reset,
}

pub(crate) fn measure_panel_size() -> egui::Vec2 {
    PANEL_SIZE
}

/// `None` for a slot that is no Bridge.
pub(crate) fn meter_bridge_view(slot: &effects::EffectSlot) -> Option<MeterBridgeView> {
    let (song, reference) = slot.bridge.as_ref()?.peaks();
    let db = |peak: f32| (peak > 0.0).then(|| decibel::gain_to_db_floored(peak, FLOOR_DB));
    Some(MeterBridgeView {
        song_peak_db: db(song),
        reference_peak_db: db(reference),
    })
}

pub(crate) fn apply_meter_bridge_action(slot: &effects::EffectSlot, action: MeterBridgeAction) {
    match (&slot.bridge, action) {
        (Some(bridge), MeterBridgeAction::Reset) => bridge.reset(),
        (None, _) => {}
    }
}

fn peak_text(label: &str, peak_db: Option<f32>) -> String {
    match peak_db {
        Some(db) => format!("{label} peak {db:.1} dBFS"),
        None => format!("{label} peak -inf dBFS"),
    }
}

pub(crate) fn draw_meter_bridge(
    ui: &mut egui::Ui,
    view: &MeterBridgeView,
) -> Option<MeterBridgeAction> {
    let mut action = None;
    ui.horizontal(|ui| {
        ui.label(peak_text("Song", view.song_peak_db));
        ui.label(peak_text("Reference", view.reference_peak_db));
        if button_pill(ui, "Reset", false, 56.0).clicked() {
            action = Some(MeterBridgeAction::Reset);
        }
    });
    action
}

pub(crate) fn draw_panel(ui: &mut egui::Ui, slot: &Arc<effects::EffectSlot>) {
    let Some(view) = meter_bridge_view(slot) else {
        return;
    };
    if let Some(action) = draw_meter_bridge(ui, &view) {
        apply_meter_bridge_action(slot, action);
    }
}

#[cfg(test)]
mod tests;
