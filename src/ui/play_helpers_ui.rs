//! The MIDI dialog's "Play helpers" group (Top menu): Grid assist with the song grid beside
//! it, the record Strength and Latch. A read-only view in, an action out; the state is
//! `app_state::PlayHelpers`.

use crate::ui::widgets::{
    knob_ui_face, pill_toggle, widget_state_scope_why, KnobFace, KnobFormat, KnobSize, WidgetState,
};
use crate::SlimphonicApp;
use eframe::egui;

const GRID_ASSIST_HOVER: &str = "Keys played just before a grid line or its centre wait for \
                                 it; keys played just after sound at once. Follows the grid \
                                 in the Top menu";
const STRENGTH_HOVER: &str =
    "How far a recorded note moves to the grid line it was played for (0% = as played)";
const STRENGTH_INACTIVE: &str = "Strength works with Grid assist on";
/// The Latch pill's label, here and on the plugin wrappers' bar.
pub(crate) const LATCH_LABEL: &str = "Latch";
pub(crate) const LATCH_HOVER: &str =
    "Notes stay held after you let go, until you play the next ones";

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

/// The id of the Strength knob.
pub(crate) fn strength_knob_id() -> egui::Id {
    egui::Id::new("play_helpers_strength")
}

/// The group, heading first, one line per helper, every element of a line on one centre.
pub(crate) fn draw_play_helpers(
    ui: &mut egui::Ui,
    view: &PlayHelpersView,
) -> Option<PlayHelpersAction> {
    let mut action = None;
    ui.strong("Play helpers");
    line(ui, |ui| {
        if pill_toggle(ui, "Grid assist", view.grid_assist)
            .on_hover_text(GRID_ASSIST_HOVER)
            .clicked()
        {
            action = Some(PlayHelpersAction::GridAssist(!view.grid_assist));
        }
        ui.weak(format!(
            "Grid {}",
            crate::grid_option_label(view.grid_division)
        ))
        .on_hover_text("The grid set in the Top menu");
    });
    let state = WidgetState::active_if(view.grid_assist);
    widget_state_scope_why(ui, state, STRENGTH_INACTIVE, |ui| {
        line(ui, |ui| {
            ui.label("Strength").on_hover_text(STRENGTH_HOVER);
            let mut strength = view.strength;
            let face = KnobFace {
                ring_accent: Some(crate::theme::palette().daw_accent),
                no_hardware_link: true,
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
            .on_hover_text(LATCH_HOVER)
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
