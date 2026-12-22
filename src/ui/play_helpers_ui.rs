//! The Play helpers dialog (Settings > Play helpers…): Grid assist with the song grid beside
//! it, the record Strength and Latch. A read-only view in, an action out; the state is
//! `app_state::PlayHelpers`.

use crate::texts;
use crate::ui::widgets::{
    dialog_popup_with, knob_ui_face, pill_toggle, popup_title, widget_state_scope_why, KnobFace,
    KnobFormat, KnobSize, WidgetState,
};
use crate::SlimphonicApp;
use eframe::egui;

const LATCH_LABEL: &str = "Latch";
const DIALOG_WIDTH: f32 = 260.0;

const STRENGTH_KNOB: KnobSize = KnobSize::M;
const STRENGTH_FORMAT: KnobFormat = KnobFormat::Percent {
    hundred_percent_at: 1.0,
};

/// What the group shows.
pub(crate) struct PlayHelpersView {
    pub grid_assist: bool,
    /// The Top menu's grid (`grid_division`), shown beside Grid assist.
    pub grid_division: u32,
    pub strength: f32,
    pub latch: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum PlayHelpersAction {
    GridAssist(bool),
    /// The knob moved; `done` when its gesture ended (a drag let go, a wheel notch, a
    /// double-click reset), the one moment the value is saved.
    Strength {
        strength: f32,
        done: bool,
    },
    Latch(bool),
}

impl SlimphonicApp {
    pub(crate) fn play_helpers_view(&self) -> PlayHelpersView {
        PlayHelpersView {
            grid_assist: self.play_helpers.grid_assist(),
            grid_division: self.grid_division,
            strength: self.play_helpers.strength(),
            latch: self.play_helpers.latch(),
        }
    }

    pub(crate) fn apply_play_helpers_action(&mut self, action: PlayHelpersAction) {
        let saved = match action {
            PlayHelpersAction::GridAssist(on) => self.play_helpers.set_grid_assist(on),
            PlayHelpersAction::Strength { strength, done } => {
                self.play_helpers.set_strength(strength, done)
            }
            PlayHelpersAction::Latch(on) => {
                self.play_helpers.set_latch(on);
                // The MIDI thread's copy, beside the held notes it acts on.
                self.midi.set_latch(on);
                Ok(())
            }
        };
        if let Err(e) = saved {
            self.status
                .error(format!("Couldn't save the Play helpers: {e}"));
        }
    }
}

impl SlimphonicApp {
    /// The Play helpers dialog (Settings > Play helpers…) while it is open, under `anchor`
    /// (a click there closes it).
    pub(crate) fn draw_play_helpers_dialog(&mut self, ui: &egui::Ui, anchor: &egui::Response) {
        let mut open = self.dialogs.play_helpers_popup_open && !anchor.clicked();
        let view = self.play_helpers_view();
        let mut action = None;
        let id = egui::Id::new("play_helpers_popup");
        dialog_popup_with(ui, id, &mut open, anchor, DIALOG_WIDTH, |ui| {
            *ui.style_mut() = (*ui.ctx().global_style()).clone();
            ui.set_min_width(DIALOG_WIDTH);
            popup_title(ui, "Play helpers");
            action = draw_play_helpers(ui, &view);
        });
        self.dialogs.play_helpers_popup_open = open;
        if let Some(action) = action {
            self.apply_play_helpers_action(action);
        }
    }
}

/// The id of the Strength knob.
pub(crate) fn strength_knob_id() -> egui::Id {
    egui::Id::new("play_helpers_strength")
}

/// The group, one line per helper, every element of a line on one centre.
fn draw_play_helpers(ui: &mut egui::Ui, view: &PlayHelpersView) -> Option<PlayHelpersAction> {
    let mut action = None;
    line(ui, |ui| {
        if pill_toggle(ui, "Grid assist", view.grid_assist)
            .on_hover_text(texts::text("play_helpers.grid_assist"))
            .clicked()
        {
            action = Some(PlayHelpersAction::GridAssist(!view.grid_assist));
        }
        ui.weak(format!(
            "Grid {}",
            crate::grid_option_label(view.grid_division)
        ))
        .on_hover_text(texts::text("play_helpers.grid"));
    });
    let state = WidgetState::active_if(view.grid_assist);
    let inactive = texts::text("play_helpers.strength_inactive");
    widget_state_scope_why(ui, state, inactive, |ui| {
        line(ui, |ui| {
            ui.label("Strength")
                .on_hover_text(texts::text("play_helpers.strength"));
            let mut strength = view.strength;
            let face = KnobFace {
                ring_accent: Some(crate::theme::palette().daw_accent),
                ..KnobFace::default()
            };
            let response = knob_ui_face(
                ui,
                strength_knob_id(),
                &mut strength,
                0.0,
                1.0,
                STRENGTH_KNOB,
                1.0,
                STRENGTH_FORMAT,
                face,
            );
            if response.changed() {
                action = Some(PlayHelpersAction::Strength {
                    strength,
                    done: !response.dragged(),
                });
            } else if response.drag_stopped() {
                action = Some(PlayHelpersAction::Strength {
                    strength,
                    done: true,
                });
            }
            ui.label(STRENGTH_FORMAT.display(strength));
        });
    });
    line(ui, |ui| {
        if pill_toggle(ui, LATCH_LABEL, view.latch)
            .on_hover_text(texts::text("play_helpers.latch"))
            .clicked()
        {
            action = Some(PlayHelpersAction::Latch(!view.latch));
        }
    });
    action
}

/// One line as tall as its tallest element, the knob or a pill, every element centred in it.
fn line(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    let height = ui.spacing().interact_size.y.max(STRENGTH_KNOB.px());
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), height),
        egui::Layout::left_to_right(egui::Align::Center),
        add,
    );
}

#[cfg(test)]
mod tests;
