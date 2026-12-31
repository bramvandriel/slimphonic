//! The open dialogs, popups and pending confirmations: the top-bar popups, the quit
//! and New questions, the open-failure message, the feedback and delete confirms and
//! the Tracks pane's right-click menus. Set by the menu and key handlers, drawn and
//! cleared by the dialog code in `ui/`, `app_inputs.rs` and `app_routing.rs`.

use crate::{app_inputs, app_routing, ui};

/// The piece asked about and, when its holder is gone and holds more of the song, all of them
/// (this piece among them; judged once, when the question opens).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TakeOverQuestion {
    pub(crate) piece: crate::project::pieces::PieceName,
    pub(crate) all: Vec<crate::project::pieces::PieceName>,
    /// The question's text, made with `all` so the buttons and the answer never disagree with it.
    pub(crate) message: String,
}

pub(crate) struct Dialogs {
    /// A connect the input dialog asked for that records this app's own
    /// output, waiting on the feedback warning's Connect/Cancel
    /// (`app_inputs::draw_feedback_confirm`).
    pub(crate) pending_feedback_confirm: Option<app_inputs::PendingFeedbackConfirm>,
    /// A Delete waiting on the Bus or Group dialog
    /// (`app_routing::draw_delete_confirm`).
    pub(crate) pending_delete: Option<app_routing::PendingDelete>,
    /// The sample file no wastebasket can take, waiting on "Delete for good?"
    /// (`draw_delete_for_good_question`).
    pub(crate) delete_for_good: Option<std::path::PathBuf>,
    /// The Samples folder waiting on "Delete folder?", with the files in it.
    pub(crate) delete_folder: Option<(std::path::PathBuf, usize)>,
    /// The placed clip's right-click menu while open (`ui/tracks/actions.rs`).
    pub(crate) clip_menu: Option<ui::tracks::ClipMenu>,
    /// The open Sample editor window (`ui/tracks/sample_editor_window.rs`).
    pub(crate) sample_editor: Option<ui::tracks::SampleEditor>,
    /// The menu of a right-click on an Automation lane's empty space.
    pub(crate) lane_menu: Option<ui::tracks::LaneMenu>,
    /// The "unsaved changes, quit anyway?" dialog is showing.
    pub(crate) quit_dialog_open: bool,
    /// File > New is asking about unsaved work (`draw_new_project_question`).
    pub(crate) new_project_dialog_open: bool,
    /// An Open is asking about the current project first; holds the folder to open after
    /// (`request_open_project`, `draw_open_question`).
    pub(crate) open_question: Option<std::path::PathBuf>,
    /// Why the last project open failed, shown in a dialog until
    /// dismissed (`report_open_failure`).
    pub(crate) open_failure: Option<String>,
    /// A quit, New or Open that a save left with unwritten pieces asks first; holds what follows
    /// (`leave_unless_diverged`).
    pub(crate) diverged_leave: Option<super::AfterSave>,
    /// What a Status line's "Take over…" asks about (`draw_take_over_question`).
    pub(crate) take_over_question: Option<TakeOverQuestion>,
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
            quit_dialog_open: false,
            new_project_dialog_open: false,
            open_question: None,
            open_failure: None,
            diverged_leave: None,
            take_over_question: None,
            pending_feedback_confirm: None,
            pending_delete: None,
            delete_for_good: None,
            delete_folder: None,
            clip_menu: None,
            sample_editor: None,
            lane_menu: None,
        }
    }
}
