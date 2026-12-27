//! Widgets bound to one plugin param: choice pills and pill rows, on/off
//! pills, a note selector and a drag value, plus a drag value for a value
//! derived from params. Each reads the param, draws, and writes a click
//! through `parameters::apply_user_edit`, so every panel's toggle latches
//! automation the same way.

use eframe::egui;

use super::DragField;
use super::{button_pill, commit_control_edit, pill_button_lit_sized, pill_button_look, PillLit};
use crate::effects::EffectControl;
use crate::parameters;

/// One pill of a choice row: the param value it sets, its label, and an
/// optional hover text.
#[derive(Clone, Copy)]
pub(crate) struct PillSpec<'a> {
    pub(crate) value: usize,
    pub(crate) label: &'a str,
    pub(crate) hover: Option<&'a str>,
}

impl<'a> PillSpec<'a> {
    pub(crate) const fn new(value: usize, label: &'a str) -> Self {
        Self {
            value,
            label,
            hover: None,
        }
    }

    pub(crate) const fn with_hover(mut self, hover: &'a str) -> Self {
        self.hover = Some(hover);
        self
    }
}

/// `labels` as pills setting values `0..len`, in order.
pub(crate) fn indexed_pills<'a>(labels: &[&'a str]) -> Vec<PillSpec<'a>> {
    labels
        .iter()
        .enumerate()
        .map(|(value, &label)| PillSpec::new(value, label))
        .collect()
}

/// A pill lit while the stepped `ctrl` holds `value`; a click sets it.
pub(crate) fn control_choice_pill(
    ui: &mut egui::Ui,
    ctrl: &EffectControl,
    value: usize,
    label: &str,
    width: f32,
) -> egui::Response {
    let selected = ctrl.value.get().round() as i32 == value as i32;
    let response = pill_button_look(ui, label, selected, width);
    if response.clicked() {
        parameters::apply_user_edit(ctrl, value as f32);
    }
    response
}

/// The values a [`control_cycle_pill`] steps its param through.
#[derive(Clone, Copy, Debug)]
pub(crate) struct CycleValues {
    pub(crate) off: usize,
    pub(crate) once: usize,
    pub(crate) twice: usize,
}

impl CycleValues {
    /// The value a click sets: off to once, once to twice, twice to off
    /// (any other value counts as off).
    pub(crate) fn next(self, current: i32) -> usize {
        if current == self.once as i32 {
            self.twice
        } else if current == self.twice as i32 {
            self.off
        } else {
            self.once
        }
    }

    /// 0 off, 1 once, 2 twice.
    fn state(self, current: i32) -> usize {
        if current == self.once as i32 {
            1
        } else if current == self.twice as i32 {
            2
        } else {
            0
        }
    }
}

/// A pill cycling `current` through `values` (off, once, twice): unlit while it holds
/// neither, lit like any selected pill at `once`, bright at `twice`, showing that state's
/// word from `labels`; with it the value a click sets.
pub(crate) fn cycle_pill(
    ui: &mut egui::Ui,
    current: i32,
    labels: [&str; 3],
    values: CycleValues,
    size: egui::Vec2,
) -> (egui::Response, Option<usize>) {
    let state = values.state(current);
    let lit = [PillLit::Off, PillLit::Selected, PillLit::Bright][state];
    let response = pill_button_lit_sized(ui, labels[state], lit, size);
    let next = response.clicked().then(|| values.next(current));
    (response, next)
}

/// [`cycle_pill`] over the stepped `ctrl`.
pub(crate) fn control_cycle_pill(
    ui: &mut egui::Ui,
    ctrl: &EffectControl,
    labels: [&str; 3],
    values: CycleValues,
    size: egui::Vec2,
) -> egui::Response {
    let current = ctrl.value.get().round() as i32;
    let (response, next) = cycle_pill(ui, current, labels, values, size);
    if let Some(next) = next {
        parameters::apply_user_edit(ctrl, next as f32);
    }
    response
}

/// `pills` for `ctrl`, each `width` wide, laid out in `ui`'s own
/// direction and spacing (a row, a stack).
pub(crate) fn control_pills(
    ui: &mut egui::Ui,
    ctrl: &EffectControl,
    pills: &[PillSpec],
    width: f32,
) {
    for pill in pills {
        let response = control_choice_pill(ui, ctrl, pill.value, pill.label, width);
        // An abbreviated label ("LP") names itself in full unless the
        // pill has its own hover.
        if let Some(hover) = pill.hover.or_else(|| super::full_name(pill.label)) {
            response.on_hover_text(hover);
        }
    }
}

/// `pills` for `ctrl` in a row, each `width` wide and `spacing` apart.
pub(crate) fn control_pill_row(
    ui: &mut egui::Ui,
    ctrl: &EffectControl,
    pills: &[PillSpec],
    width: f32,
    spacing: f32,
) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = spacing;
        control_pills(ui, ctrl, pills, width);
    });
}

/// The standard toggle for an on/off param: a [`super::button_pill`]
/// `width` wide, lit while on, a click flips it. Borderless; inside an
/// inactive [`super::widget_state_scope`] it greys and ignores clicks.
pub(crate) fn toggle_pill(
    ui: &mut egui::Ui,
    ctrl: &EffectControl,
    label: &str,
    width: f32,
) -> egui::Response {
    let on = ctrl.value.get() >= 0.5;
    let response = button_pill(ui, label, on, width);
    if response.clicked() {
        parameters::apply_user_edit(ctrl, if on { 0.0 } else { 1.0 });
    }
    response
}

/// `ctrl` as a [`DragField`] (shaped by `configure`), active or
/// inactive (`super::widget_state_scope`: greyed and inert, not faded),
/// committed as a user edit (a drag latches it user-controlled).
pub(crate) fn control_drag_value(
    ui: &mut egui::Ui,
    ctrl: &EffectControl,
    enabled: bool,
    configure: impl FnOnce(DragField<'_, f32>) -> DragField<'_, f32>,
) -> egui::Response {
    let before = ctrl.value.get();
    let mut value = before;
    let response = super::widget_state_scope(ui, super::WidgetState::active_if(enabled), |ui| {
        ui.add(configure(DragField::new(&mut value)))
    });
    commit_control_edit(ctrl, &response, before, value);
    response
}

/// A value derived from params, not one itself (the Sampler's Bars), as an
/// [`DragField`] shaped by `configure`, active or inactive as
/// [`control_drag_value`]. A drag lands on whole multiples of `drag_step`; a
/// typed value is taken as typed. `set` gets the user's value and writes the
/// params it derives from (through `parameters::apply_user_edit`, so a
/// gesture is one undo step) or refuses it: the field reads the old value
/// again on the next frame.
pub(crate) fn derived_drag_value(
    ui: &mut egui::Ui,
    value: f64,
    enabled: bool,
    drag_step: f64,
    configure: impl FnOnce(DragField<'_, f64>) -> DragField<'_, f64>,
    set: impl FnOnce(f64),
) -> egui::Response {
    let mut edited = value;
    let response = super::widget_state_scope(ui, super::WidgetState::active_if(enabled), |ui| {
        ui.add(configure(DragField::new(&mut edited)))
    });
    if response.dragged() {
        edited = (edited / drag_step).round() * drag_step;
    }
    if response.changed() && edited != value {
        set(edited);
    }
    response
}
