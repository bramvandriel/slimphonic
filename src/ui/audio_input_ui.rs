//! The Recording-track input dialog and arm menu: what a Recording
//! track's name button opens and its right-click menu adds (`ui/tracks.rs`),
//! analogous to `automation_targets_ui.rs` for an Automation track's
//! name button. The dialog only reports what the user asked for; `ui/
//! tracks.rs` applies it through `app_inputs.rs`.

use std::collections::HashMap;

use eframe::egui;

use super::widgets::picker_popup_with;
use crate::audio_input::{channel_picks, InputChannels, InputSource, InputSourceKind};
use crate::{ArmState, AudioInputBinding};

/// What the user asked the input dialog to do.
#[derive(Clone, Debug)]
pub(crate) enum InputDialogAction {
    Connect {
        source: InputSource,
        channel_label: String,
        channels: InputChannels,
    },
    Disconnect,
}

/// Every source/channel-pick already bound to some track, keyed so a
/// picked interface's individual channel rows (not just the interface
/// as a whole) show as taken -- two tracks can each hold a different
/// channel pair off the same multi-channel interface. Built once per
/// frame (`ui/tracks.rs`), not per row.
pub(crate) fn bound_picks(
    tracks: &[crate::Track],
) -> HashMap<(String, InputChannels), (u64, String)> {
    tracks
        .iter()
        .filter_map(|t| {
            t.audio_input
                .as_ref()
                .map(|b| ((b.source_id.clone(), b.channels), (t.id, t.name.clone())))
        })
        .collect()
}

/// The dialog: an *Interfaces* section, one row per source, sub-rows per
/// mono/stereo pick (`audio_input::channel_picks`) -- a row taken by
/// another track is disabled and named; the row(s) matching `current`
/// are highlighted. Disconnect at the bottom, enabled only when bound.
/// *Desktop audio*/*Applications* sections are deliberately not built
/// yet (`plans/20260919.AudioInput.md`).
pub(crate) fn draw_input_dialog_popup(
    ui: &egui::Ui,
    popup_id: egui::Id,
    anchor: &egui::Response,
    sources: &[InputSource],
    this_track_id: u64,
    current: Option<&AudioInputBinding>,
    bound: &HashMap<(String, InputChannels), (u64, String)>,
) -> Option<InputDialogAction> {
    picker_popup_with(
        ui,
        popup_id,
        anchor,
        220.0,
        egui::PopupCloseBehavior::CloseOnClickOutside,
        |ui| {
            let mut action = None;
            ui.strong("Interfaces");
            if sources.is_empty() {
                ui.weak("No input devices found (connecting…)");
            }
            // Only Interfaces are ever shown this round -- a defensive
            // filter, not just a UI choice: `PulseInputBackend` only
            // ever produces `Interface` today, but the field exists so
            // a later Desktop-audio/Applications backend doesn't leak
            // into this list by accident (`plans/20260919.AudioInput.md`).
            for source in sources
                .iter()
                .filter(|s| s.kind == InputSourceKind::Interface)
            {
                ui.label(&source.display_name);
                for (label, channels) in channel_picks(source.channels) {
                    let bound_here =
                        current.is_some_and(|c| c.source_id == source.id && c.channels == channels);
                    let taken_by = bound
                        .get(&(source.id.clone(), channels))
                        .filter(|(id, _)| *id != this_track_id)
                        .map(|(_, name)| name.clone());
                    ui.horizontal(|ui| {
                        ui.add_space(12.0);
                        let response = ui.add_enabled(
                            taken_by.is_none(),
                            egui::SelectableLabel::new(bound_here, &label),
                        );
                        if response.clicked() {
                            action = Some(InputDialogAction::Connect {
                                source: source.clone(),
                                channel_label: label,
                                channels,
                            });
                        }
                        if let Some(other) = &taken_by {
                            ui.weak(format!("(used by {other})"));
                        }
                    });
                }
            }
            ui.separator();
            if ui
                .add_enabled(current.is_some(), egui::Button::new("Disconnect"))
                .clicked()
            {
                action = Some(InputDialogAction::Disconnect);
            }
            action
        },
    )
    .flatten()
}

/// The arm-mode items for the name pill's right-click menu, drawn after
/// the shared Rename/Remove Track items' own separator. `on_record_now`
/// always starts the transport, playing or not (`plans/20260919.
/// AudioInput.md`'s Decided section).
pub(crate) fn draw_arm_menu_items(
    ui: &mut egui::Ui,
    current: ArmState,
    mut on_pick: impl FnMut(ArmState),
    mut on_record_now: impl FnMut(),
) {
    ui.separator();
    if ui.radio(current == ArmState::Off, "Disarm").clicked() {
        on_pick(ArmState::Off);
        ui.close_menu();
    }
    if ui
        .radio(current == ArmState::WithDaw, "Arm with DAW")
        .clicked()
    {
        on_pick(ArmState::WithDaw);
        ui.close_menu();
    }
    if ui
        .radio(current == ArmState::ArmedForPlay, "Record on Play")
        .clicked()
    {
        on_pick(ArmState::ArmedForPlay);
        ui.close_menu();
    }
    ui.separator();
    if ui.button("Record now").clicked() {
        on_record_now();
        ui.close_menu();
    }
}
