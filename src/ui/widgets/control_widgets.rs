//! Widgets bound to one plugin param: choice pills and pill rows, on/off
//! pills and buttons, a choice combo and a checkbox. Each reads the
//! param, draws, and writes a click through `parameters::apply_user_edit`,
//! so every panel's toggle latches automation the same way.

use eframe::egui;

use super::{
    button_pill, checkbox_ui, commit_control_edit, daw_toggle_button, pill_button_lit,
    pill_button_look, PillLit, PillLook,
};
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
    look: PillLook,
) -> egui::Response {
    let selected = ctrl.value.get().round() as i32 == value as i32;
    let response = pill_button_look(ui, label, selected, width, look);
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

    fn lit(self, current: i32) -> PillLit {
        if current == self.once as i32 {
            PillLit::Selected
        } else if current == self.twice as i32 {
            PillLit::Bright
        } else {
            PillLit::Off
        }
    }
}

/// A pill cycling the stepped `ctrl` through `values` (off, once, twice):
/// unlit while it holds neither, lit like any selected pill at `once`,
/// bright at `twice`.
pub(crate) fn control_cycle_pill(
    ui: &mut egui::Ui,
    ctrl: &EffectControl,
    label: &str,
    values: CycleValues,
    width: f32,
    look: PillLook,
) -> egui::Response {
    let current = ctrl.value.get().round() as i32;
    let response = pill_button_lit(ui, label, values.lit(current), width, look);
    if response.clicked() {
        parameters::apply_user_edit(ctrl, values.next(current) as f32);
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
    look: PillLook,
) {
    for pill in pills {
        let response = control_choice_pill(ui, ctrl, pill.value, pill.label, width, look);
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
    look: PillLook,
) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = spacing;
        control_pills(ui, ctrl, pills, width, look);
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

/// A button for an on/off param, showing `on_label` or `off_label`
/// (`daw_toggle_button`: the theme's accent fill with white text while
/// on, never the grey-until-hovered text of a filled `egui::Button`). As
/// wide as the wider label, so it doesn't change width when flipped.
pub(crate) fn control_toggle_button(
    ui: &mut egui::Ui,
    ctrl: &EffectControl,
    on_label: &str,
    off_label: &str,
) -> egui::Response {
    let on = ctrl.value.get() >= 0.5;
    let label_width = [on_label, off_label]
        .iter()
        .map(|label| super::text_width(ui, label, egui::TextStyle::Button))
        .fold(0.0, f32::max);
    let size = egui::vec2(
        label_width + 2.0 * ui.spacing().button_padding.x,
        ui.spacing().interact_size.y,
    );
    let fill = ui.visuals().selection.bg_fill;
    let response = daw_toggle_button(
        ui,
        size,
        on,
        if on { on_label } else { off_label },
        None,
        fill,
    );
    if response.clicked() {
        parameters::apply_user_edit(ctrl, if on { 0.0 } else { 1.0 });
    }
    response
}

/// A stepped param as an `egui::ComboBox` over `labels`; `width`
/// overrides the closed button's width.
pub(crate) fn control_combo(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    ctrl: &EffectControl,
    labels: &[&str],
    width: Option<f32>,
) -> egui::Response {
    let mut current = ctrl.value.get().round() as usize;
    let text = labels.get(current).copied().unwrap_or("?");
    let mut combo = egui::ComboBox::from_id_salt(id_salt).selected_text(text);
    if let Some(width) = width {
        combo = combo.width(width);
    }
    combo
        .show_ui(ui, |ui| {
            for (i, label) in labels.iter().enumerate() {
                if ui.selectable_value(&mut current, i, *label).changed() {
                    parameters::apply_user_edit(ctrl, i as f32);
                }
            }
        })
        .response
}

/// An on/off param as a checkbox (`checkbox_ui`'s neutral label).
pub(crate) fn control_checkbox(
    ui: &mut egui::Ui,
    ctrl: &EffectControl,
    label: &str,
) -> egui::Response {
    let mut on = ctrl.value.get() >= 0.5;
    let response = checkbox_ui(ui, &mut on, label);
    if response.changed() {
        parameters::apply_user_edit(ctrl, if on { 1.0 } else { 0.0 });
    }
    response
}

/// `ctrl` (a MIDI note, within its own range) as the two-box
/// [`note_selector_edit`], committed as a user edit (latches automation).
/// The gesture edge of a change this frame, if any.
#[allow(dead_code)] // first user: the Sampler pane (next unit)
pub(crate) fn control_note_selector(
    ui: &mut egui::Ui,
    id: egui::Id,
    ctrl: &EffectControl,
    size: egui::Vec2,
) -> Option<crate::midi_generator::GestureEdge> {
    let range =
        ctrl.min().round().clamp(0.0, 127.0) as u8..=ctrl.max().round().clamp(0.0, 127.0) as u8;
    let note = ctrl.value.get().round().clamp(0.0, 127.0) as u8;
    let (new, edge) = super::note_selector_edit(ui, id, note, range, size)?;
    parameters::apply_user_edit(ctrl, f32::from(new));
    Some(edge)
}

/// `ctrl` as an `egui::DragValue` (shaped by `configure`), active or
/// inactive (`super::widget_state_scope`: greyed and inert, not faded),
/// committed as a user edit (a drag latches it user-controlled).
pub(crate) fn control_drag_value(
    ui: &mut egui::Ui,
    ctrl: &EffectControl,
    enabled: bool,
    configure: impl FnOnce(egui::DragValue<'_>) -> egui::DragValue<'_>,
) -> egui::Response {
    let before = ctrl.value.get();
    let mut value = before;
    let response = super::widget_state_scope(ui, super::WidgetState::active_if(enabled), |ui| {
        ui.add(configure(egui::DragValue::new(&mut value)))
    });
    commit_control_edit(ctrl, &response, before, value);
    response
}

#[cfg(test)]
mod control_note_selector_tests {
    use super::*;
    use std::sync::Arc;

    fn run_frame(ctx: &egui::Context, time: f64, events: Vec<egui::Event>, ctrl: &EffectControl) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(300.0, 100.0),
            )),
            time: Some(time),
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.add_space(20.0 - ui.cursor().top());
                ui.horizontal(|ui| {
                    ui.add_space(20.0 - ui.cursor().left());
                    control_note_selector(ui, egui::Id::new("sel"), ctrl, egui::vec2(50.0, 20.0));
                });
            });
        });
    }

    #[test]
    fn a_step_writes_the_param_through_apply_user_edit_and_latches_automation() {
        let ctrl = EffectControl::new(
            "Root".into(),
            Arc::new(crate::atomic_value::AtomicF32::new(60.0)),
            0.0,
            127.0,
            60.0,
        );
        assert!(!crate::automation_override::is_current(
            ctrl.override_epoch
                .load(std::sync::atomic::Ordering::Relaxed)
        ));
        let ctx = egui::Context::default();
        // The octave box, at the right end of the selector.
        let at = egui::pos2(20.0 + 50.0 - 8.0, 20.0 + 10.0);
        run_frame(&ctx, 0.05, vec![egui::Event::PointerMoved(at)], &ctrl);
        run_frame(
            &ctx,
            0.1,
            vec![egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: egui::vec2(0.0, 1.0),
                modifiers: egui::Modifiers::NONE,
            }],
            &ctrl,
        );
        assert_ne!(ctrl.value.get(), 60.0, "the note moved");
        assert!(crate::automation_override::is_current(
            ctrl.override_epoch
                .load(std::sync::atomic::Ordering::Relaxed)
        ));
    }
}
