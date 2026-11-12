//! A knob over a whole number that is not a plugin parameter (a step sequencer row's
//! length, velocity or offset): it keeps its unrounded position in egui memory while
//! dragged, or a rounded value fed back each frame would re-seed the drag and the knob
//! would sit still (lesson 4), and it reports how its change was reached as a gesture
//! edge, so a drag is one undo step. Shared by the Schrittmacher and the Groovebox.

use super::*;
use crate::edit_history::GestureEdge;

pub(crate) struct IntKnob {
    pub(crate) id: egui::Id,
    pub(crate) min: i32,
    pub(crate) max: i32,
    pub(crate) default: i32,
    pub(crate) suffix: &'static str,
    /// Shown with a plus sign when positive (a timing offset).
    pub(crate) signed: bool,
    pub(crate) hover: &'static str,
    pub(crate) accent: egui::Color32,
    pub(crate) size: KnobSize,
    /// The number is written in the knob's centre (the Groovebox's Len), not only on hover.
    pub(crate) value_in_centre: bool,
}

impl IntKnob {
    /// The value as the knob's readout shows it: "+30%", "16".
    pub(crate) fn text(&self, value: i32) -> String {
        if self.signed && value > 0 {
            format!("+{value}{}", self.suffix)
        } else {
            format!("{value}{}", self.suffix)
        }
    }

    /// The knob: a new value and how it was reached, if it changed, and where it was drawn.
    pub(crate) fn show(
        &self,
        ui: &mut egui::Ui,
        value: i32,
    ) -> (Option<(i32, GestureEdge)>, egui::Rect) {
        let raw_id = self.id.with("raw");
        let open_id = self.id.with("open");
        let mut raw = ui
            .memory(|m| m.data.get_temp::<f32>(raw_id))
            .filter(|r| r.round() as i32 == value)
            .unwrap_or(value as f32);
        let knob = if self.value_in_centre {
            knob_ui_value_in_centre
        } else {
            knob_ui
        };
        let response = knob(
            ui,
            self.id,
            &mut raw,
            self.min as f32,
            self.max as f32,
            self.size,
            self.default as f32,
            KnobFormat::Raw {
                decimals: 0,
                suffix: self.suffix,
            },
            Some(egui::Color32::BLACK),
            Some(self.accent),
        )
        .on_hover_text(self.hover);
        let new = (raw.round() as i32).clamp(self.min, self.max);
        let dragging = response.dragged();
        let was_open: bool = ui.memory(|m| m.data.get_temp(open_id)).unwrap_or(false);
        let edit = (new != value).then(|| {
            let edge = match (dragging, was_open) {
                (false, _) => GestureEdge::Instant,
                (true, false) => GestureEdge::Begin,
                (true, true) => GestureEdge::Continue,
            };
            (new, edge)
        });
        ui.memory_mut(|m| {
            m.data.insert_temp(raw_id, raw);
            m.data
                .insert_temp(open_id, dragging && (was_open || edit.is_some()));
        });
        (edit, response.rect)
    }
}
