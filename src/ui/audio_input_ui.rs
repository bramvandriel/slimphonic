//! The Recording-track input dialog: what a Recording track's name
//! button opens (`ui/tracks.rs`), analogous to `automation_targets_ui.
//! rs` for an Automation track's name button. Source/channel picking and
//! arm-mode (Disarm/Arm when DAW is armed/Go rogue: record on play/Go
//! wild: record now!) both live here, in the dialog's two columns; the
//! track's own right-click menu is back to the shared Rename/Remove
//! Track default, same as every other track kind. The dialog only
//! reports what the user asked for; `ui/tracks.rs` applies it through
//! `app_inputs.rs`.

use eframe::egui;

use super::input_source_ui::{
    binding_title, draw_arm_pane, draw_source_tree, open_epoch, ArmPaneAction, InputCategories,
    LevelInputs, SourceAction, TreeContents, TreeScope, PILL_PADDING, SOURCE_LIST_HEIGHT,
};
use super::widgets::{picker_popup_with, popup_title};
use crate::app_inputs::TrackInputOffers;
use crate::audio_input::{InputChannels, InputSource, SourceGain};
use crate::{ArmState, AudioInputBinding};
use std::collections::HashMap;

/// Width of each of the dialog's two columns, same shape as
/// `automation_targets_ui::COLUMN_WIDTH` (the analogous two-column
/// dialog this one was widened to match).
const COLUMN_WIDTH: f32 = 220.0;

/// What the user asked the input dialog to do.
#[derive(Clone, Debug)]
pub(crate) enum InputDialogAction {
    Connect {
        source: InputSource,
        channel_label: String,
        channels: InputChannels,
    },
    /// A track already roped into this one, taken as the input.
    ConnectTrack {
        source_track_id: u64,
        channels: InputChannels,
    },
    Disconnect,
    SetArm(ArmState),
    /// The Gain knob settled on this many dB over the source's neutral point.
    SetGain(f32),
    RecordNow,
    /// Go wild's button while its recording runs: the main window's Stop.
    StopRecording,
}

/// What the dialog shows besides the track's own binding: a read-only view.
pub(crate) struct InputDialogView<'a> {
    pub sources: &'a [InputSource],
    /// Every device pick already bound to some track (`bound_picks`).
    pub bound: &'a HashMap<(String, InputChannels), (u64, String)>,
    pub offers: &'a TrackInputOffers,
    /// The bound source's system input gain as last read; `None` before the first read.
    pub gain: Option<&'a Result<SourceGain, String>>,
}

/// The dialog: two even columns, same shape as `automation_targets_ui`'s
/// own two-column popup. Left, *Audio source*: a tree in a fixed-height
/// scroll area, Connected tracks, Audio interfaces (a collapsible device
/// per source, its mono/stereo picks below: `audio_input::channel_picks`;
/// a row taken by another track is disabled and named, the row(s) matching
/// `current` highlighted), then a folded Hidden category holding the
/// internal outputs; Disconnect at the bottom, enabled only when bound. Right, *Arm for recording*: the arm-mode picks and Record now,
/// disabled entirely until a source is connected -- arm state is
/// meaningless without one. An *Applications* section is not built yet
/// (`plans/20260919.AudioInput.md`).
pub(crate) fn draw_input_dialog_popup(
    ui: &egui::Ui,
    popup_id: egui::Id,
    anchor: &egui::Response,
    view: &InputDialogView,
    this_track_id: u64,
    current: Option<&AudioInputBinding>,
    level: LevelInputs,
) -> Option<InputDialogAction> {
    let mut level = level;
    let (dt, now) = ui.input(|i| (i.stable_dt, i.time));
    picker_popup_with(
        popup_id,
        anchor,
        COLUMN_WIDTH * 2.0 + 24.0,
        egui::PopupCloseBehavior::CloseOnClickOutside,
        |ui| {
            let scope = TreeScope {
                owner: this_track_id,
                epoch: open_epoch(ui.ctx(), popup_id.with("open")),
            };
            // Inside the popup: only the open dialog's track follows the shared Level row.
            level.follow(scope, current);
            let title = binding_title(current, view.sources, view.offers);
            let mut action = None;
            ui.horizontal(|ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(COLUMN_WIDTH, ui.available_height()),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        if let Some(a) = draw_source_column(ui, view, scope, current) {
                            action = Some(a);
                        }
                    },
                );
                ui.separator();
                ui.allocate_ui_with_layout(
                    egui::vec2(COLUMN_WIDTH, ui.available_height()),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        let pane =
                            draw_arm_pane(ui, current, view.gain, &mut level, &title, dt, now);
                        if let Some(a) = pane {
                            action = Some(a.into());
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
    view: &InputDialogView,
    scope: TreeScope,
    current: Option<&AudioInputBinding>,
) -> Option<InputDialogAction> {
    popup_title(ui, "Audio source");
    let contents = TreeContents::Inputs {
        sources: view.sources,
        bound: view.bound,
        offers: view.offers,
        current,
        categories: InputCategories::ALL,
    };
    let mut action =
        draw_source_tree(ui, scope, &contents, SOURCE_LIST_HEIGHT).and_then(input_action);
    ui.separator();
    let disconnect = super::widgets::pill_width(ui, "Disconnect") + PILL_PADDING;
    if super::widgets::pill(
        ui,
        "Disconnect",
        Some(disconnect),
        false,
        crate::theme::palette().daw_accent,
        current.is_some(),
    )
    .clicked()
    {
        action = Some(InputDialogAction::Disconnect);
    }
    action
}

impl From<ArmPaneAction> for InputDialogAction {
    fn from(action: ArmPaneAction) -> Self {
        match action {
            ArmPaneAction::SetArm(arm) => Self::SetArm(arm),
            ArmPaneAction::SetGain(db) => Self::SetGain(db),
            ArmPaneAction::RecordNow => Self::RecordNow,
            ArmPaneAction::StopRecording => Self::StopRecording,
        }
    }
}

/// The input tree lists no output ports, so a `Port` pick cannot come out of it.
fn input_action(action: SourceAction) -> Option<InputDialogAction> {
    match action {
        SourceAction::Connect {
            source,
            channel_label,
            channels,
        } => Some(InputDialogAction::Connect {
            source,
            channel_label,
            channels,
        }),
        SourceAction::ConnectTrack {
            source_track_id,
            channels,
        } => Some(InputDialogAction::ConnectTrack {
            source_track_id,
            channels,
        }),
        SourceAction::Port(_) => None,
    }
}

/// The feedback-risk warning as a modal (`widgets::confirm_modal`).
/// `Some(true)` for Connect anyway, `Some(false)` for Cancel or Escape,
/// `None` while it's still open.
pub(crate) fn draw_feedback_confirm(ctx: &egui::Context, message: &str) -> Option<bool> {
    crate::ui::confirm_modal(
        ctx,
        "Feedback risk",
        message,
        &["Cancel", "Connect anyway"],
        0,
    )
    .map(|button| button == 1)
}
