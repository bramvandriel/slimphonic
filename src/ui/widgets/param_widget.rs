//! The one shape of a widget over an `EffectControl`: it edits the set value (`value`), draws
//! the shown one (`EffectControl::shown_value`: automation, then the plugin's own modulation),
//! and while the user edits it draws the edit. Every such widget is built on this file.

use eframe::egui;

use crate::effects::EffectControl;
use crate::parameters;

/// The value a widget draws: the moved one while a lane or the plugin's own modulation moves the
/// control, and then the window keeps repainting, so every panel animates without asking.
pub(crate) fn heard_shown(ui: &egui::Ui, control: &EffectControl) -> f32 {
    if control.is_adjusted() || control.motion_value().is_some() {
        crate::ui::pace::keep_moving(ui.ctx(), crate::ui::pace::Pace::Motion);
    }
    control.shown_value()
}

/// What to draw once the widget has answered: the edit while the user makes one.
pub(crate) fn drawn(response: &egui::Response, set: f32, shown: f32) -> f32 {
    if response.changed() || response.dragged() {
        set
    } else {
        shown
    }
}

/// Runs a widget over `control`: `draw` gets the set value to edit and the shown one to draw,
/// and what it leaves in the first is committed.
pub(crate) fn param_widget(
    ui: &mut egui::Ui,
    control: &EffectControl,
    draw: impl FnOnce(&mut egui::Ui, &mut f32, f32) -> egui::Response,
) -> egui::Response {
    let before = control.value.get();
    let mut set = before;
    let shown = heard_shown(ui, control);
    let response = draw(ui, &mut set, shown);
    commit_control_edit(control, &response, before, set);
    response
}

/// Lands a widget's edit of `control` (`before` is the value the widget read, `after` what it
/// holds now): a drag's start marks it user-controlled, an edit goes through
/// `parameters::apply_user_edit` (latch, then write, then touch), and a drag's end releases it.
/// Without an edit, a differing `after` (a stepped knob flooring a fractional value) is written
/// plainly, with no latch; an equal one isn't written, so an idle widget can't put back a value
/// automation replaced since the widget read it.
pub(crate) fn commit_control_edit(
    control: &EffectControl,
    response: &egui::Response,
    before: f32,
    after: f32,
) {
    // The primary button only: a middle drag pans what is under the widget.
    if response.drag_started_by(egui::PointerButton::Primary) {
        control.set_user_controlled(true);
    }
    if response.changed() {
        parameters::apply_user_edit(control, after);
    } else if after != before {
        control.value.set(after);
    }
    // Any button's release ends egui's drag, so this asks the flag, not the button.
    if response.drag_stopped() && control.is_user_controlled() {
        control.set_user_controlled(false);
    }
}
