//! The Recording-track input dialog and arm menu: what a Recording
//! track's name button opens and its right-click menu adds (`ui/tracks.rs`),
//! analogous to `automation_targets_ui.rs` for an Automation track's
//! name button. The dialog only reports what the user asked for; `ui/
//! tracks.rs` applies it through `app_inputs.rs`.

use std::collections::HashMap;

use eframe::egui;

use super::widgets::picker_popup_with;
use crate::audio_input::{channel_picks, InputChannels, InputSource, InputSourceKind};
use crate::{truncate_label, ArmState, AudioInputBinding};

/// Width of each of the dialog's two columns, same shape as
/// `automation_targets_ui::COLUMN_WIDTH` (the analogous two-column
/// dialog this one was widened to match).
const COLUMN_WIDTH: f32 = 220.0;

/// Same length limit `pulse_backend::short_hardware_name` treats a
/// `device.product.name` as still trustworthy at -- chosen together,
/// intentionally the same number: this is the actual "fits on one line"
/// guarantee that limit exists to serve, a belt-and-braces truncation
/// for whichever candidate name `short_hardware_name` picked, however
/// long it still turned out to be (e.g. a long `alsa.mixer_name` on some
/// other device this app hasn't been tested against).
const SOURCE_LABEL_MAX_CHARS: usize = 30;

/// What the user asked the input dialog to do.
#[derive(Clone, Debug)]
pub(crate) enum InputDialogAction {
    Connect {
        source: InputSource,
        channel_label: String,
        channels: InputChannels,
    },
    Disconnect,
    SetArm(ArmState),
    RecordNow,
}

/// The row label for a source in the dialog's left column: its short
/// hardware name when the backend found one (`InputSource::product_
/// name`'s own doc comment — e.g. "Realtek ALC285" rather than
/// PulseAudio's full "Family 17h/19h HD Audio Controller Analog Stereo"
/// description), falling back to the full description only when no
/// shorter name exists at all, then truncated to [`SOURCE_LABEL_MAX_
/// CHARS`] either way so it always fits on one line. The full
/// description is still available on hover, so nothing is actually lost
/// by shortening the row itself.
fn source_row_label(source: &InputSource) -> String {
    let name = source
        .product_name
        .as_deref()
        .unwrap_or(&source.display_name);
    truncate_label(name, SOURCE_LABEL_MAX_CHARS)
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

/// The dialog: two even columns, same shape as `automation_targets_ui`'s
/// own two-column popup. Left, *Audio source (interface)*: one row per
/// source, sub-rows per mono/stereo pick (`audio_input::channel_picks`)
/// -- a row taken by another track is disabled and named; the row(s)
/// matching `current` are highlighted; Disconnect at the bottom, enabled
/// only when bound. Right, *Arm for recording*: the same arm-mode picks
/// the right-click menu still offers (`draw_arm_menu_items`) plus Record
/// now, disabled entirely until a source is connected -- arm state is
/// meaningless without one. *Desktop audio*/*Applications* sections are
/// deliberately not built yet (`plans/20260919.AudioInput.md`).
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
        COLUMN_WIDTH * 2.0 + 24.0,
        egui::PopupCloseBehavior::CloseOnClickOutside,
        |ui| {
            let mut action = None;
            ui.horizontal(|ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(COLUMN_WIDTH, ui.available_height()),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        if let Some(a) =
                            draw_source_column(ui, sources, this_track_id, current, bound)
                        {
                            action = Some(a);
                        }
                    },
                );
                ui.separator();
                ui.allocate_ui_with_layout(
                    egui::vec2(COLUMN_WIDTH, ui.available_height()),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        if let Some(a) = draw_arm_column(ui, current) {
                            action = Some(a);
                        }
                    },
                );
            });
            action
        },
    )
    .flatten()
}

/// The dialog's left column. See `draw_input_dialog_popup`'s own doc
/// comment for the overall shape.
fn draw_source_column(
    ui: &mut egui::Ui,
    sources: &[InputSource],
    this_track_id: u64,
    current: Option<&AudioInputBinding>,
    bound: &HashMap<(String, InputChannels), (u64, String)>,
) -> Option<InputDialogAction> {
    let mut action = None;
    ui.strong("Audio source (interface)");
    ui.separator();
    if sources.is_empty() {
        ui.weak("No input devices found (connecting…)");
    }
    // Only Interfaces are ever shown this round -- a defensive filter,
    // not just a UI choice: `PulseInputBackend` only ever produces
    // `Interface` today, but the field exists so a later Desktop-audio/
    // Applications backend doesn't leak into this list by accident
    // (`plans/20260919.AudioInput.md`).
    for source in sources
        .iter()
        .filter(|s| s.kind == InputSourceKind::Interface)
    {
        ui.label(source_row_label(source))
            .on_hover_text(&source.display_name);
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
}

/// The dialog's right column: the same three arm-mode radios and Record
/// now button the right-click menu offers (`draw_arm_menu_items`),
/// reachable directly from the same dialog the source itself is picked
/// in rather than needing a second menu -- the first step of "the move
/// of functionality from the right click menu" the right-click version
/// still exists to finish. Disabled as a whole while no source is
/// connected, since `AudioInputBinding::arm` doesn't exist until then.
fn draw_arm_column(
    ui: &mut egui::Ui,
    current: Option<&AudioInputBinding>,
) -> Option<InputDialogAction> {
    let mut action = None;
    ui.strong("Arm for recording");
    ui.separator();
    let connected = current.is_some();
    let arm = current.map(|c| c.arm).unwrap_or_default();
    ui.add_enabled_ui(connected, |ui| {
        if ui.radio(arm == ArmState::Off, "Disarm").clicked() {
            action = Some(InputDialogAction::SetArm(ArmState::Off));
        }
        if ui
            .radio(arm == ArmState::WithDaw, "Arm when DAW is armed")
            .clicked()
        {
            action = Some(InputDialogAction::SetArm(ArmState::WithDaw));
        }
        if ui
            .radio(arm == ArmState::ArmedForPlay, "Go rogue: record on play")
            .clicked()
        {
            action = Some(InputDialogAction::SetArm(ArmState::ArmedForPlay));
        }
    });
    ui.separator();
    if ui
        .add_enabled(connected, egui::Button::new("Go wild: record now!"))
        .clicked()
    {
        action = Some(InputDialogAction::RecordNow);
        // Unlike every other action in this dialog (a source/channel
        // pick, an arm-mode radio), this one actually starts the
        // transport -- closing the dialog behind it, rather than
        // leaving it open to be dismissed separately, matches what a
        // user expects a "go" button to do.
        ui.memory_mut(|m| m.close_popup());
    }
    if !connected {
        ui.weak("Connect a source first");
    }
    action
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
