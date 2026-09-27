//! The Recording-track input dialog: what a Recording track's name
//! button opens (`ui/tracks.rs`), analogous to `automation_targets_ui.
//! rs` for an Automation track's name button. Source/channel picking and
//! arm-mode (Disarm/Arm when DAW is armed/Go rogue: record on play/Go
//! wild: record now!) both live here, in the dialog's two columns; the
//! track's own right-click menu is back to the shared Rename/Remove
//! Track default, same as every other track kind. The dialog only
//! reports what the user asked for; `ui/tracks.rs` applies it through
//! `app_inputs.rs`.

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
/// A microphone is named by its port instead ("Internal Microphone"), the
/// name a user looks for; a desktop monitor as the output it records
/// ("M4 output").
fn source_row_label(source: &InputSource) -> String {
    let name = source
        .product_name
        .as_deref()
        .unwrap_or(&source.display_name);
    let label = match (&source.mic_port, source.kind) {
        (Some(port), _) => port.clone(),
        (None, InputSourceKind::DesktopMonitor) => format!("{name} output"),
        (None, _) => name.to_string(),
    };
    truncate_label(&label, SOURCE_LABEL_MAX_CHARS)
}

/// The row's hover text: the full description, plus the hardware name a
/// mic label leaves out, plus why a monitor of our own output is risky.
fn source_hover_text(source: &InputSource) -> String {
    let mut text = match (&source.mic_port, &source.product_name) {
        (Some(_), Some(product)) => format!("{product} — {}", source.display_name),
        _ => source.display_name.clone(),
    };
    if source.monitors_default_output {
        text.push_str(
            "\nRecords what this computer plays, Slimphonic included: \
             a feedback risk while monitoring.",
        );
    }
    text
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
/// matching `current` are highlighted; the outputs' monitors follow
/// under *Desktop audio*; Disconnect at the bottom, enabled only when
/// bound. Right, *Arm for recording*: the arm-mode picks and Record now,
/// disabled entirely until a source is connected -- arm state is
/// meaningless without one. An *Applications* section is not built yet
/// (`plans/20260919.AudioInput.md`).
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
    // Interfaces first, then what the computer's outputs play; an
    // Application kind (not built, `plans/20260919.AudioInput.md`) never
    // leaks into either list by accident.
    let interfaces = sources
        .iter()
        .filter(|s| s.kind == InputSourceKind::Interface);
    let monitors: Vec<&InputSource> = sources
        .iter()
        .filter(|s| s.kind == InputSourceKind::DesktopMonitor)
        .collect();
    for source in interfaces {
        if let Some(a) = draw_source_rows(ui, source, this_track_id, current, bound) {
            action = Some(a);
        }
    }
    if !monitors.is_empty() {
        ui.add_space(6.0);
        ui.strong("Desktop audio (what the computer plays)");
        ui.separator();
        for source in monitors {
            if let Some(a) = draw_source_rows(ui, source, this_track_id, current, bound) {
                action = Some(a);
            }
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

/// One source's heading plus its mono/stereo pick rows.
fn draw_source_rows(
    ui: &mut egui::Ui,
    source: &InputSource,
    this_track_id: u64,
    current: Option<&AudioInputBinding>,
    bound: &HashMap<(String, InputChannels), (u64, String)>,
) -> Option<InputDialogAction> {
    let mut action = None;
    ui.label(source_row_label(source))
        .on_hover_text(source_hover_text(source));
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
    action
}

/// The dialog's right column: the three arm-mode radios and Record now
/// button, reachable directly from the same dialog the source itself is
/// picked in -- the track's own right-click menu no longer carries any
/// of this (`ui/tracks.rs`'s `draw_track_context_menu` call for a
/// Recording track is back to the shared Rename/Remove Track default).
/// Disabled as a whole while no source is connected, since
/// `AudioInputBinding::arm` doesn't exist until then.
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
    if arm == ArmState::RecordNow {
        ui.weak("Recording now: disarms on Stop");
    }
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

/// Width of the feedback warning's text, bounded so the window sizes to
/// it rather than to the screen (`StyleGuideAndTips.md` section 1).
const FEEDBACK_WARNING_WIDTH: f32 = 380.0;

/// The feedback-risk warning as a modal: a centered window over a
/// backdrop that swallows clicks, so nothing behind it can be used until
/// it's answered. `Some(true)` for Connect anyway, `Some(false)` for
/// Cancel or Escape, `None` while it's still open.
pub(crate) fn draw_feedback_confirm(ctx: &egui::Context, message: &str) -> Option<bool> {
    let screen = ctx.screen_rect();
    egui::Area::new(egui::Id::new("feedback_confirm_backdrop"))
        .order(egui::Order::Middle)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(screen.size(), egui::Sense::click());
            ui.painter()
                .rect_filled(rect, 0.0, egui::Color32::from_black_alpha(140));
        });
    let mut answer = None;
    egui::Window::new("Feedback risk")
        .id(egui::Id::new("feedback_confirm"))
        .order(egui::Order::Foreground)
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .collapsible(false)
        .resizable(false)
        .show(ctx, |ui| {
            ui.set_max_width(FEEDBACK_WARNING_WIDTH);
            ui.label(message);
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    answer = Some(false);
                }
                if ui.button("Connect anyway").clicked() {
                    answer = Some(true);
                }
            });
        });
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        answer = Some(false);
    }
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(kind: InputSourceKind) -> InputSource {
        InputSource {
            id: "alsa_input.pci-0000_06_00.6.analog-stereo".to_string(),
            display_name: "Family 17h/19h HD Audio Controller Analog Stereo".to_string(),
            product_name: Some("Realtek ALC285".to_string()),
            mic_port: None,
            channels: 2,
            kind,
            monitors_default_output: false,
        }
    }

    /// The built-in mic reads as a microphone, not as its codec chip;
    /// the chip is still one hover away.
    #[test]
    fn a_microphone_is_labelled_by_its_port() {
        let mut mic = source(InputSourceKind::Interface);
        mic.mic_port = Some("Internal Microphone".to_string());
        assert_eq!(source_row_label(&mic), "Internal Microphone");
        assert!(source_hover_text(&mic).starts_with("Realtek ALC285 — "));
    }

    #[test]
    fn an_interface_keeps_its_hardware_name() {
        let interface = source(InputSourceKind::Interface);
        assert_eq!(source_row_label(&interface), "Realtek ALC285");
        assert_eq!(source_hover_text(&interface), interface.display_name);
    }

    #[test]
    fn a_monitor_is_labelled_as_the_output_it_records_and_warns_on_hover() {
        let mut monitor = source(InputSourceKind::DesktopMonitor);
        monitor.product_name = Some("M4".to_string());
        monitor.monitors_default_output = true;
        assert_eq!(source_row_label(&monitor), "M4 output");
        assert!(source_hover_text(&monitor).contains("feedback"));
    }
}
