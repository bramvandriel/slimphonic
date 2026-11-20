//! Knobs over a value that is not a plugin parameter: `IntKnob` for a whole number (a step
//! sequencer row's length, velocity or offset), `ValueKnob` for an f32. `IntKnob` keeps its unrounded position in egui memory while
//! dragged, or a rounded value fed back each frame would re-seed the drag and the knob
//! would sit still (lesson 4), and it reports how its change was reached as a gesture
//! edge by the parameter knobs' rule, so a drag or a run of wheel notches is one undo step. Shared by the Schrittmacher and the Groovebox.

use super::*;
use crate::edit_history::GestureEdge;

pub(crate) struct IntKnob<'a> {
    pub(crate) id: egui::Id,
    pub(crate) min: i32,
    pub(crate) max: i32,
    pub(crate) default: i32,
    pub(crate) suffix: &'static str,
    /// Symmetric around 0 (a timing offset): shown with a plus sign when positive, and its arc
    /// drawn from the centre, as a pan knob's.
    pub(crate) signed: bool,
    pub(crate) hover: &'a str,
    pub(crate) accent: egui::Color32,
    pub(crate) size: KnobSize,
    /// The number is written in the knob's centre (the Groovebox's Len), not only on hover.
    pub(crate) value_in_centre: bool,
}

impl IntKnob<'_> {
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
        let mut raw = ui
            .memory(|m| m.data.get_temp::<f32>(raw_id))
            .filter(|r| r.round() as i32 == value)
            .unwrap_or(value as f32);
        let face = KnobFace {
            fill: Some(egui::Color32::BLACK),
            ring_accent: Some(self.accent),
            centered: self.signed,
            value_in_centre: self.value_in_centre,
            ..KnobFace::default()
        };
        let response = knob_ui_face(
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
            face,
        );
        let response = hovered(response, self.hover);
        let new = (raw.round() as i32).clamp(self.min, self.max);
        let edit = value_gesture_edge(ui, self.id, &response, new != value).map(|edge| (new, edge));
        ui.memory_mut(|m| m.data.insert_temp(raw_id, raw));
        (edit, response.rect)
    }
}

/// `response` with `hover` as its tooltip, none when `hover` is empty.
fn hovered(response: egui::Response, hover: &str) -> egui::Response {
    if hover.is_empty() {
        response
    } else {
        response.on_hover_text(hover)
    }
}

/// A knob over an f32 that is not a plugin parameter: no hardware-knob link in its menu, and
/// its wheel run one undo step (`value_gesture_edge`).
pub(crate) struct ValueKnob<'a> {
    pub(crate) id: egui::Id,
    pub(crate) range: (f32, f32),
    pub(crate) default: f32,
    pub(crate) format: KnobFormat,
    /// Empty for none.
    pub(crate) hover: &'a str,
    pub(crate) accent: egui::Color32,
    pub(crate) size: KnobSize,
    /// The value is written in the knob's centre, not only on hover.
    pub(crate) value_in_centre: bool,
    /// A label over the knob, in a column of this width; `None` draws the bare knob.
    pub(crate) label: Option<(&'a str, f32)>,
}

impl ValueKnob<'_> {
    /// The knob: a new value and how it was reached, if it changed, and where it was drawn.
    pub(crate) fn show(
        &self,
        ui: &mut egui::Ui,
        value: f32,
    ) -> (Option<(f32, GestureEdge)>, egui::Rect) {
        let knob = |ui: &mut egui::Ui| {
            let mut edited = value;
            let face = KnobFace {
                fill: Some(egui::Color32::BLACK),
                ring_accent: Some(self.accent),
                value_in_centre: self.value_in_centre,
                ..KnobFace::default()
            };
            let response = knob_ui_face(
                ui,
                self.id,
                &mut edited,
                self.range.0,
                self.range.1,
                self.size,
                self.default,
                self.format,
                face,
            );
            let response = hovered(response, self.hover);
            let edit = value_gesture_edge(ui, self.id, &response, edited != value)
                .map(|edge| (edited, edge));
            (edit, response.rect)
        };
        match self.label {
            Some((label, width)) => knob_column(ui, label, width, knob),
            None => knob(ui),
        }
    }
}

/// The undo edge of a value a widget changed this frame (`changed`), `None` when it did not:
/// a drag is `Begin` on its first changing frame and `Continue` after (a drag frame that
/// changes nothing opens nothing), anything else (a click, a typed value, a reset) `Instant`.
/// `open_id` keeps the drag open between frames.
pub(crate) fn drag_gesture_edge(
    ui: &egui::Ui,
    open_id: egui::Id,
    dragging: bool,
    changed: bool,
) -> Option<GestureEdge> {
    let was_open: bool = ui.memory(|m| m.data.get_temp(open_id)).unwrap_or(false);
    ui.memory_mut(|m| {
        m.data
            .insert_temp(open_id, dragging && (was_open || changed))
    });
    changed.then_some(match (dragging, was_open) {
        (false, _) => GestureEdge::Instant,
        (true, false) => GestureEdge::Begin,
        (true, true) => GestureEdge::Continue,
    })
}
