//! Widgets bound to one plugin param: choice pills and pill rows, on/off
//! pills, a note selector and a drag value, plus a drag value for a value
//! derived from params, and a dropdown. The ones over a param are built on
//! `param_widget`.

use eframe::egui;

use super::DragField;
use super::{
    button_pill, dropdown, lend, param_click, param_widget, pill_button_lit_sized,
    pill_button_look, DropdownOpts, PillLit,
};
use crate::effects::EffectControl;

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
    param_click(
        ui,
        ctrl,
        |ui, shown| pill_button_look(ui, label, shown.round() as i32 == value as i32, width),
        |_| value as f32,
    )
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
    param_click(
        ui,
        ctrl,
        |ui, shown| cycle_pill(ui, shown.round() as i32, labels, values, size).0,
        |set| values.next(set.round() as i32) as f32,
    )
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
    param_click(
        ui,
        ctrl,
        |ui, shown| button_pill(ui, label, shown >= 0.5, width),
        |set| if set >= 0.5 { 0.0 } else { 1.0 },
    )
}

/// A dropdown over the stepped `ctrl` with `entries` values from 0: the box (`opts`) shows the
/// shown entry, the menu (`item`, told whether the entry is the set one) picks the set one.
pub(crate) fn control_dropdown(
    ui: &mut egui::Ui,
    ctrl: &EffectControl,
    id_salt: impl std::hash::Hash,
    entries: usize,
    opts: impl FnOnce(usize) -> DropdownOpts,
    mut item: impl FnMut(&mut egui::Ui, usize, bool) -> egui::Response,
) -> egui::Response {
    let index = move |v: f32| (v.round().max(0.0) as usize).min(entries - 1);
    param_widget(ui, ctrl, |ui, set, shown| {
        let current = index(*set);
        let mut picked = None;
        let mut response = dropdown(ui, id_salt, opts(index(shown)), |ui| {
            for value in 0..entries {
                if item(ui, value, value == current).clicked() {
                    picked = Some(value);
                }
            }
        })
        .response;
        // Picking the set entry is an edit too, as a re-click on a choice pill: it latches.
        if let Some(value) = picked {
            *set = value as f32;
            response.mark_changed();
        }
        response
    })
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
    param_widget(ui, ctrl, |ui, set, shown| {
        super::widget_state_scope(ui, super::WidgetState::active_if(enabled), |ui| {
            lend(ui, set, shown, |ui, value| {
                ui.add(configure(DragField::new(value)))
            })
        })
    })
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
