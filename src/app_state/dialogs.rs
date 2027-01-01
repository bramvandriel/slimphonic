//! The open dialogs, popups and pending confirmations: the top-bar popups, the one
//! confirmation question and the Tracks pane's right-click menus. Set by the menu and key
//! handlers, drawn and cleared by the dialog code in `ui/` and `app_questions.rs`.

use crate::{app_inputs, app_routing, ui};

/// A question and what its answer is about (`app_questions.rs`).
pub(crate) struct Question {
    pub(crate) title: String,
    pub(crate) message: String,
    /// Left to right.
    pub(crate) buttons: Vec<&'static str>,
    /// Escape's answer.
    pub(crate) cancel: usize,
    pub(crate) asked: Asked,
}

pub(crate) enum Asked {
    /// Nothing follows the answer.
    Told,
    /// A quit, New or Open over unsaved work.
    Leave(super::AfterSave),
    /// The same after a save left pieces unwritten (`leave_unless_diverged`).
    LeaveDiverged(super::AfterSave),
    /// A Status line's "Take over…": the piece and, when its holder is gone and holds more of
    /// the song, all of them (this piece among them; judged once, when the question opens).
    TakeOver {
        piece: crate::project::pieces::PieceName,
        all: Vec<crate::project::pieces::PieceName>,
    },
    /// The Samples folder to delete.
    DeleteFolder(std::path::PathBuf),
    /// The sample file no wastebasket can take.
    DeleteForGood(std::path::PathBuf),
    /// A Delete of a Bus or Group.
    DeleteTracks(app_routing::PendingDelete),
    /// A connect that records this app's own output.
    Connect(app_inputs::PendingFeedbackConfirm),
}

pub(crate) struct Dialogs {
    /// The confirmation question being asked.
    pub(crate) question: Option<Question>,
    /// The placed clip's right-click menu while open (`ui/tracks/actions.rs`).
    pub(crate) clip_menu: Option<ui::tracks::ClipMenu>,
    /// The open Sample editor window (`ui/tracks/sample_editor_window.rs`).
    pub(crate) sample_editor: Option<ui::tracks::SampleEditor>,
    /// The menu of a right-click on an Automation lane's empty space.
    pub(crate) lane_menu: Option<ui::tracks::LaneMenu>,
    /// Audio Settings popup open state (`dialog_popup_with`), tracked
    /// here rather than through egui's single global popup slot, which
    /// the nested combo boxes evict.
    pub(crate) audio_settings_popup_open: bool,
    /// The output hardware line of that popup, read when it opens and after a reconnect or a
    /// backend change (`None`: read it next frame).
    pub(crate) audio_output_text: Option<String>,
    /// The low-latency driver (`None`: the system's own audio) and buffer size to open next
    /// frame (`ask_for_driver`).
    pub(crate) driver_to_open: Option<(Option<String>, Option<u32>)>,
    /// The Control scheme dialog (`ui/controls_ui.rs`).
    pub(crate) controls_popup_open: bool,
    /// The Play helpers dialog (`ui/play_helpers_ui.rs`).
    pub(crate) play_helpers_popup_open: bool,
    /// The main window's F1 shortcuts list (`app_keys.rs`).
    pub(crate) show_shortcuts_help: bool,
    /// The MIDI device list popup (`dialog_popup_with`).
    pub(crate) midi_devices_popup_open: bool,
    /// The Links dialog (`dialog_popup_with`).
    pub(crate) links_popup_open: bool,
    /// The missing-plugins dialog an open shows (`ui/missing_plugins_dialog.rs`).
    pub(crate) missing_plugins: Option<ui::missing_plugins_dialog::MissingPluginsDialog>,
    /// The SoundFonts the song lacks, listed in that dialog (`soundfont_missing.rs`).
    pub(crate) gone: crate::soundfont_missing::GoneSoundFonts,
    /// The welcome screen while it is open (`ui/welcome_dialog.rs`).
    pub(crate) welcome: Option<ui::welcome_dialog::WelcomeDialog>,
    /// The details line of the About dialog while it is open (`ui/about_dialog.rs`).
    pub(crate) about: Option<String>,
    /// The crash this start found, as About and a report name it.
    pub(crate) last_crash: Option<String>,
    /// The Versions dialog while it is open (`run_versions_dialog`).
    pub(crate) versions: Option<crate::ui::versions_ui::VersionsDialog>,
    /// The Save Version dialog's name while it is open (`draw_save_version_dialog`).
    pub(crate) save_version: Option<String>,
    /// The Collaboration dialog's name while it is open (`draw_collaboration_dialog`).
    pub(crate) person_name: Option<String>,
    /// The Tutorial mode dialog while it is open (`ui/tutorial_ui.rs`).
    pub(crate) tutorial: Option<ui::tutorial_ui::TutorialDialog>,
    /// Slow GUI-thread work waiting for its busy cursor to show first (`app_busy.rs`).
    pub(crate) busy: super::Busy,
}

impl Dialogs {
    pub(crate) fn new(ctx: &egui::Context) -> Self {
        let busy = super::Busy::default();
        busy.install(ctx);
        Self {
            busy,
            audio_settings_popup_open: false,
            audio_output_text: None,
            driver_to_open: None,
            controls_popup_open: false,
            play_helpers_popup_open: false,
            show_shortcuts_help: false,
            midi_devices_popup_open: false,
            links_popup_open: false,
            missing_plugins: None,
            gone: Default::default(),
            welcome: None,
            tutorial: None,
            about: None,
            last_crash: None,
            versions: None,
            save_version: None,
            person_name: None,
            question: None,
            clip_menu: None,
            sample_editor: None,
            lane_menu: None,
        }
    }

    /// Opens a question, in place of any other.
    pub(crate) fn ask(
        &mut self,
        title: impl Into<String>,
        message: impl Into<String>,
        buttons: &[&'static str],
        cancel: usize,
        asked: Asked,
    ) {
        self.question = Some(Question {
            title: title.into(),
            message: message.into(),
            buttons: buttons.to_vec(),
            cancel,
            asked,
        });
    }

    #[cfg(test)]
    pub(crate) fn pending_delete(&self) -> Option<&app_routing::PendingDelete> {
        match &self.question.as_ref()?.asked {
            Asked::DeleteTracks(pending) => Some(pending),
            _ => None,
        }
    }

    /// What follows the quit, New or Open question, while one is asked.
    pub(crate) fn asking_to_leave(&self) -> Option<&super::AfterSave> {
        match &self.question.as_ref()?.asked {
            Asked::Leave(then) => Some(then),
            _ => None,
        }
    }
}
