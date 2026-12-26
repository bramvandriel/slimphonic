//! The top bar (transport, tempo, time signature, grid, buffer size, MIDI
//! port), the slim feedback row beneath it, and the New/Open folder-picker
//! window those buttons launch.

use super::links_ui::{draw_link_readout, draw_links_dialog, link_readout};
use super::people_ui::PeopleAction;
use super::widgets::popup_title;
use crate::app_state::{AfterSave, BusyJob, Notice, ProjectHome, Severity, StatusAction};
use crate::edit_history::GestureEdge;
use crate::ui::icons;
use crate::ui::widgets::MenuUntilClosedExt;
use std::path::PathBuf;

use eframe::egui;

use super::file_browser::{
    draw_confirm_row, draw_folder_browser, draw_folder_list, forget_new_folder_dialog,
    is_drive_list, FolderPick,
};

/// The picker's folder browser id.
const PICKER_BROWSER_ID: &str = "folder_picker_browser";
use super::widgets::{
    daw_toggle_button_painted, dialog_popup_with, dialog_viewport, held_scope,
    scale_keyboard_picker_button, vu_light_ui, KnobSize,
};
use crate::midi::{DeviceId, Direction};
use crate::midi_sync::{self, SyncChoice, SyncMode};
use crate::platform::os::Os;
use crate::project::pieces::PieceName;
use crate::settings::StoredId;
use crate::texts;
use crate::{
    audio, metering, name_color, theme, DragPayload, InstrumentSlot, SlimphonicApp,
    BUFFER_SIZE_OPTIONS, TIME_SIG_PRESETS,
};

/// One row of the CPU dropdown: a stable id for its `PeakHold`, a label,
/// the raw reading, and whether the plugin sleeps now (`plugin_sleep.rs`).
struct PluginCpuReading {
    id: String,
    label: String,
    raw_percent: f32,
    asleep: bool,
}

/// The CPU dropdown's rows: each plugin's reading (its peak over the frame)
/// folded into its mean over the last second (`averages`, one per plugin,
/// made the first frame it shows), as `(label, percent, asleep)`, highest
/// first; a sleeping plugin's row says so instead of its percentage.
fn cpu_popup_rows(
    averages: &mut std::collections::HashMap<String, metering::WindowedAverage>,
    readings: Vec<PluginCpuReading>,
    dt: f32,
) -> Vec<(String, f32, bool)> {
    let mut rows: Vec<(String, f32, bool)> = readings
        .into_iter()
        .map(|r| {
            let mean = averages
                .entry(r.id)
                .or_insert_with(|| {
                    metering::WindowedAverage::new(metering::CPU_AVERAGE_WINDOW_SECONDS)
                })
                .update(r.raw_percent, dt);
            (r.label, mean, r.asleep)
        })
        .collect();
    rows.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    rows
}

#[derive(Clone, Copy, PartialEq)]
enum PickerMode {
    /// Load a saved project.
    Open,
    /// Save everything currently open into a folder.
    SaveAs,
    /// Choose the folder an export writes into.
    ExportFolder,
}

/// The folder-navigation window for Open/Save As, built in-app so
/// there's no GTK/Qt dialog dependency.
pub(crate) struct FolderPicker {
    mode: PickerMode,
    current_dir: PathBuf,
    /// Open only: the highlighted project folder in the list.
    selected: Option<PathBuf>,
    /// Save As only: the Samples row's choice, starting as the project's own.
    samples: crate::project::SamplesChoice,
    /// Save As only: a folder or one package file; at first what the song is (`save_format`).
    format: crate::app_state::SaveFormat,
    /// Save As only: the song's name, which the app turns into `<name>.slimphonic` inside
    /// `current_dir`.
    song_name: String,
}

impl FolderPicker {
    /// Starts in the folder that held the last saved project, else in the user's home.
    fn new(mode: PickerMode, samples: crate::project::SamplesChoice, song_name: &str) -> Self {
        Self {
            mode,
            current_dir: crate::settings::load_project_start_folder(),
            selected: None,
            samples,
            format: Default::default(),
            song_name: song_name.to_string(),
        }
    }
}

impl FolderPicker {
    /// The Export dialog's "Choose…": starts at `start`, or the nearest
    /// existing folder above it (the default folder is made on demand).
    pub(crate) fn choosing_export_folder(start: &std::path::Path) -> Self {
        let current_dir = start
            .ancestors()
            .find(|d| d.is_dir())
            .map_or_else(|| PathBuf::from("."), |d| d.to_path_buf());
        Self {
            mode: PickerMode::ExportFolder,
            current_dir,
            selected: None,
            samples: Default::default(),
            format: Default::default(),
            song_name: String::new(),
        }
    }
}

enum PickerAction {
    Confirm(PathBuf),
    Cancel,
}

/// What a Save says after the count of samples it left outside the project.
const OUTSIDE_NOTE: &str =
    "outside this project; it opens fully only on this computer and cannot be worked on together.";

const EXPORT_STOPPING: &str = "An export is still stopping; try again in a moment.";

/// The Audio Settings popup's area id.
pub(super) const AUDIO_SETTINGS_POPUP: &str = "audio_settings_popup";

/// Why the Audio popup's Buffer and Sample Rate can't change now: a rebuild of the stream
/// would break the take that records through it. A change the server takes itself (JACK's
/// buffer request) rebuilds nothing and is never blocked.
fn stream_change_blocked_reason(take_running: bool, needs_rebuild: bool) -> Option<&'static str> {
    (take_running && needs_rebuild).then_some("Stop recording first.")
}

/// The Buffer dropdown's label from the size asked for and the one the callbacks run at.
fn buffer_label(requested: Option<u32>, running: Option<u32>) -> String {
    match (requested, running) {
        (Some(r), Some(n)) if r != n => format!("requested {r} / running {n}"),
        (Some(r), _) => format!("{r}"),
        (None, Some(n)) => format!("{n} (Default)"),
        (None, None) => "Default".to_string(),
    }
}

/// The Status line after a buffer change the server applied in place.
fn applied_buffer_status(requested: Option<u32>, force_was_active: bool) -> Option<String> {
    match requested {
        Some(n) => Some(format!(
            "Buffer {n}: sets PipeWire's quantum for every app while Slimphonic runs"
        )),
        None if force_was_active => Some(
            "Default: the server's quantum returns when Slimphonic reopens the stream".to_string(),
        ),
        None => None,
    }
}

/// What the Backend row shows and offers.
#[derive(Debug, PartialEq, Eq)]
struct RowState {
    label: String,
    /// A fallback runs under Auto: the preferred backend can be tried again.
    retry_shown: bool,
    /// `SLIMPHONIC_BACKEND` decides: a label, no dropdown.
    read_only: bool,
}

/// The Backend row's dropdown showing `label`; the option clicked, if it is not `current`.
fn backend_dropdown(
    ui: &mut egui::Ui,
    label: &str,
    current: crate::settings::BackendSetting,
) -> Option<crate::settings::BackendSetting> {
    let offered = crate::settings::BackendSetting::offered(Os::CURRENT);
    let mut choice = None;
    crate::ui::widgets::dropdown(
        ui,
        "settings_backend_combo",
        crate::ui::widgets::DropdownOpts::new(label.to_string()).width(150.0),
        |ui| {
            for option in offered {
                if ui
                    .selectable_label(current == option, option.label())
                    .clicked()
                    && current != option
                {
                    choice = Some(option);
                }
            }
        },
    );
    choice
}

/// The Driver row: the `installed` low-latency drivers and "None"; the entry clicked, if it is
/// not `picked`.
fn driver_row(
    ui: &mut egui::Ui,
    installed: &[String],
    picked: Option<&str>,
) -> Option<Option<String>> {
    use crate::ui::widgets::{dropdown, widget_state_scope_why, DropdownOpts, WidgetState};
    ui.label("Driver:");
    let names = installed.iter().map(|name| Some(name.as_str()));
    let label = |name: Option<&str>| name.unwrap_or("None").to_string();
    let state = WidgetState::active_if(!installed.is_empty() || picked.is_some());
    let mut choice = None;
    widget_state_scope_why(ui, state, texts::text("audio.no_driver"), |ui| {
        let opts = DropdownOpts::new(label(picked)).width(150.0);
        dropdown(ui, "settings_driver_combo", opts, |ui| {
            for option in std::iter::once(None).chain(names) {
                let entry = ui.selectable_label(picked == option, label(option));
                if entry.clicked() && picked != option {
                    choice = Some(option.map(str::to_string));
                }
            }
        });
    });
    ui.end_row();
    choice
}

/// The Backend row's word for a running backend name.
fn running_backend_label(running: &str) -> String {
    crate::settings::BackendSetting::for_backend_name(running)
        .map_or_else(|| running.to_string(), |s| s.label().to_string())
}

/// `running`: the name of the backend that opened; `first_auto`: the one Auto tries first.
fn backend_row_state(
    policy: crate::audio_backend::auto::BackendPolicy,
    running: &str,
    forced_by_env: bool,
    first_auto: &str,
) -> RowState {
    use crate::audio_backend::auto::BackendPolicy;
    let setting = crate::settings::BackendSetting::from_policy(policy).label();
    // A pinned driver falls back as Auto does, so it says what runs too.
    let driver = crate::audio_backend::BackendId::Driver.name();
    let auto = policy == BackendPolicy::Auto
        || (policy == BackendPolicy::Only(driver) && running != driver);
    let label = if auto {
        format!("{setting} (running {})", running_backend_label(running))
    } else {
        setting.to_string()
    };
    RowState {
        label,
        retry_shown: auto && !forced_by_env && running != first_auto,
        read_only: forced_by_env,
    }
}

/// "using k of N cores", counting the audio thread itself as one.
fn threads_cores_text(workers_used: usize, cap: usize) -> String {
    format!("using {} of {} cores", workers_used + 1, cap + 1)
}

/// "n of M workers real-time", counting only the M workers the mixer can use
/// (`ThreadPool::wanted_realtime`), and whether some of those were refused: the
/// mixer renders only on real-time workers, so a shortfall means fewer cores
/// share the work and a heavy song overruns sooner.
fn workers_text(real_time: usize, wanted: usize) -> (String, bool) {
    if wanted == 0 {
        return ("no workers: too few cores".to_string(), false);
    }
    let real_time = real_time.min(wanted);
    (
        format!("{real_time} of {wanted} workers real-time"),
        real_time < wanted,
    )
}

/// A menu entry with its key hint, in this system's key names.
pub(crate) fn menu_item<'a>(label: &'a str, keys: &str) -> egui::Button<'a> {
    // not a pill: menu entry
    egui::Button::new(label).shortcut_text(Os::CURRENT.key_names(keys))
}

/// One width for the Top menu's dialog buttons (MIDI, Links): the widest of
/// their labels, so they line up and the MIDI button's note readout never shifts the row.
pub(crate) fn top_menu_button_width(ui: &egui::Ui) -> f32 {
    // The second is the shortest readout worth showing in the MIDI button ("<device> <note>").
    ["Device C4", "Links"]
        .iter()
        .map(|label| crate::ui::widgets::pill_width(ui, label))
        .fold(0.0, f32::max)
}

/// A Top menu dropdown: a click on `button` opens and closes it, a click on an entry closes it.
fn dropdown_menu(
    ui: &mut egui::Ui,
    id: &str,
    button: &egui::Response,
    entries: impl FnOnce(&mut egui::Ui),
) {
    let id = ui.make_persistent_id(id);
    if button.clicked() {
        egui::Popup::toggle_id(ui.ctx(), id);
    }
    crate::ui::widgets::popup_below(id, button, egui::PopupCloseBehavior::CloseOnClick, |ui| {
        crate::ui::widgets::apply_menu_style(ui.style_mut());
        ui.set_min_width(180.0);
        entries(ui);
    });
}

impl SlimphonicApp {
    pub(crate) fn draw_top_bar(&mut self, ui: &mut egui::Ui) {
        let ctx = &ui.ctx().clone();
        let top_bar_frame =
            egui::Frame::side_top_panel(&ctx.global_style()).inner_margin(egui::Margin {
                left: 10,
                right: 10,
                top: 10,
                bottom: 8,
            });
        let (touched, moved) = self.pending_texts();
        let links_view = self.links_view();
        let mut link_action = None;
        let mut people_action = None;
        if crate::ui::widgets::take_knob_link_request(ctx) {
            self.link_pending_pair(None);
        }
        egui::Panel::top("top_bar")
            .frame(top_bar_frame)
            .show_inside(ui, |ui| {
                ui.horizontal(|ui| {
                    self.draw_file_menu(ui);
                    self.draw_settings_menu(ui);

                    ui.separator();

                    // App-level undo/redo; each piano roll has its own history. Ctrl+Z/Y
                    // are handled in `main.rs`.
                    match crate::ui::widgets::undo_redo_request_daw(
                        ui,
                        !self.undo.undo_stack.is_empty(),
                        !self.undo.redo_stack.is_empty(),
                    ) {
                        Some(crate::edit_history::UndoStep::Undo) => self.undo(),
                        Some(crate::edit_history::UndoStep::Redo) => self.redo(),
                        None => {}
                    }

                    ui.separator();

                    // Play/Pause, then Stop. Space plays, or stops (as the Stop button) everywhere
                    // unless a widget wants the keyboard; the Samples tab used to
                    // be an exception, which read as "the spacebar sometimes
                    // doesn't control playback".
                    let space_toggled = !ctx.egui_wants_keyboard_input()
                        && !crate::ui::window_placement::modal_dialog_showing(ctx)
                        && ctx.input(|i| i.key_pressed(egui::Key::Space));
                    let counting_in = self.audio.as_ref().is_some_and(|a| a.is_counting_in());
                    let (icon, hover) = play_button_face(self.playing || counting_in);
                    // One fixed width shared by the transport buttons: Play/
                    // Pause and Record each toggle between two looks of
                    // different natural width, and without a shared size
                    // they'd resize slightly on every toggle and drift out of
                    // alignment with each other.
                    let transport_button_size = egui::vec2(28.0, ui.spacing().interact_size.y);
                    // Never lit: the accent is only the faint hover tint.
                    let off_fill = theme::palette().daw_accent;
                    let waiting = self.link_launch_progress();
                    let play = if let Some(progress) = waiting {
                        crate::ui::pace::keep_moving(ui.ctx(), crate::ui::pace::Pace::Motion);
                        daw_toggle_button_painted(
                            ui,
                            transport_button_size,
                            false,
                            off_fill,
                            |painter, rect, color| {
                                paint_launch_fill(painter, rect, progress, off_fill);
                                icons::paint_icon(painter, rect, icon, color);
                            },
                        )
                    } else {
                        transport_button(ui, transport_button_size, false, icon, off_fill)
                    }
                    .on_hover_text(hover);
                    play.context_menu_until_closed(|ui| self.draw_play_menu(ui));
                    if play.clicked() {
                        self.toggle_playback();
                    } else if space_toggled {
                        // Space while playing is the Stop button, not a Pause.
                        self.toggle_playback_by_space();
                    }
                    // Always enabled: also the way out of a hanging note or a
                    // ringing tail while stopped.
                    if transport_button(
                        ui,
                        transport_button_size,
                        false,
                        icons::PaintedIcon::Stop,
                        off_fill,
                    )
                    .on_hover_text(texts::text("transport.stop"))
                    .clicked()
                    {
                        self.stop_all();
                    }
                    if transport_button(
                        ui,
                        transport_button_size,
                        self.recording,
                        icons::PaintedIcon::Record,
                        theme::palette().record_active,
                    )
                    .on_hover_text(texts::text("transport.record"))
                    .clicked()
                    {
                        self.toggle_record_button();
                    }
                    if crate::app_midi_record::overdub_label_shown(
                        self.takes.midi_take_running(),
                        self.song_loop.active().is_some(),
                    ) {
                        ui.weak("Overdub")
                            .on_hover_text(texts::text("transport.overdub"));
                    }
                    // Lit with the DAW accent (Snap's colour), not Record's red.
                    let metronome = daw_toggle_button_painted(
                        ui,
                        transport_button_size,
                        self.metronome_enabled,
                        theme::palette().daw_accent,
                        |painter, rect, color| {
                            let icon_rect = egui::Rect::from_center_size(
                                rect.center(),
                                egui::Vec2::splat(rect.height() - 8.0),
                            );
                            icons::paint_metronome(
                                painter,
                                icon_rect,
                                icons::metronome_stroke(icon_rect, color),
                                color,
                            );
                        },
                    );
                    if metronome
                        .on_hover_text(texts::text("transport.metronome"))
                        .clicked()
                    {
                        self.metronome_enabled = !self.metronome_enabled;
                    }

                    ui.separator();

                    // The tempo field's menu holds per-machine entries (Sync, Show tempo row), so
                    // the field is not covered: its writers refuse while the Song is held.
                    self.draw_tempo_field(ui);
                    let held_song = self.edit_refusal(PieceName::Song);

                    let time_sig_label = format!("{}/{}", self.time_sig_num, self.time_sig_den);
                    held_scope(ui, held_song.as_deref(), PieceName::Song, |ui| {
                        crate::ui::widgets::dropdown(
                            ui,
                            "time_sig_combo",
                            crate::ui::widgets::DropdownOpts::new(time_sig_label).width(42.0),
                            |ui| {
                                for (num, den) in TIME_SIG_PRESETS {
                                    let is_selected =
                                        self.time_sig_num == num && self.time_sig_den == den;
                                    if ui
                                        .selectable_label(is_selected, format!("{num}/{den}"))
                                        .clicked()
                                        && !is_selected
                                    {
                                        self.set_time_signature(num, den);
                                    }
                                }
                            },
                        );
                    });
                    self.draw_swing_knob(ui);

                    ui.separator();

                    let mut layout = self.keyboard_layout();
                    scale_keyboard_picker_button(ui, &mut layout);
                    self.set_keyboard_layout(layout);
                    // Computer keyboard as a scale-locked MIDI keyboard
                    // (`plans/20260923.ComputerKeyboardAsMidi.md`); the
                    // actual key handling lives in
                    // `SlimphonicApp::update()`, next to the app-level
                    // undo/redo block -- this is only the toggle.
                    let keys_size = egui::vec2(
                        crate::ui::widgets::pill_width(ui, icons::KEYBOARD_SLOT),
                        ui.spacing().interact_size.y,
                    );
                    let keys = crate::ui::widgets::pill_painted(
                        ui,
                        keys_size,
                        self.computer_keys.keyboard_as_midi_enabled,
                        theme::palette().daw_accent,
                        true,
                        |painter, rect, color| {
                            icons::paint_keyboard(
                                painter,
                                rect.shrink2(egui::vec2(4.0, 2.0)),
                                color,
                            );
                        },
                    );
                    if keys.clicked() {
                        self.computer_keys.keyboard_as_midi_enabled =
                            !self.computer_keys.keyboard_as_midi_enabled;
                    }
                    keys.on_hover_text(texts::text("top_menu.computer_keys"));

                    ui.separator();

                    ui.label("Grid");
                    let grid_before = self.grid_division;
                    super::grid_division_combo(
                        ui,
                        "grid_division_combo",
                        Some(42.0),
                        &mut self.grid_division,
                    );
                    if self.grid_division != grid_before {
                        crate::edit_history::note_view_change();
                    }
                    let snap = crate::ui::widgets::pill_toggle(ui, "Snap", self.snap_enabled);
                    if snap.clicked() {
                        self.snap_enabled = !self.snap_enabled;
                        crate::edit_history::note_view_change();
                    }
                    snap.on_hover_text(texts::fill(
                        "top_menu.snap",
                        &[("shortcut", &super::timeline::snap_shortcut_label())],
                    ));

                    ui.separator();

                    self.draw_cpu_button(ui);

                    ui.separator();

                    self.draw_midi_devices_button(ui);
                    self.draw_links_button(ui, &links_view, &mut link_action);

                    // Last in the row, so they move nothing when they come and go.
                    people_action = self.draw_people_button(ui);
                    if let Some(tag) = self.save.holder_tag(PieceName::Song) {
                        crate::ui::widgets::name_tag(ui, &tag);
                    }

                    if let Some(err) = &self.audio_error {
                        ui.separator();
                        ui.colored_label(
                            theme::palette().status_error,
                            format!("{} no audio device", icons::WARNING),
                        )
                        .on_hover_text(err.as_str());
                    }
                });
            });

        // A slim row for transient feedback, separate from the bottom panel.
        egui::Panel::top("feedback_row")
            .exact_size(22.0)
            .show_inside(ui, |ui| {
                ui.horizontal(|ui| {
                    // Right-aligned and claimed first so the left-aligned
                    // messages get what's left; `right_to_left` adds the
                    // right-most first, so this reads, left to right,
                    // "<pair readout> | C4 ↓".
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if let Some(event_text) =
                            self.midi.last_event_text(self.keyboard_layout().note_key())
                        {
                            ui.monospace(event_text);
                            ui.separator();
                        }
                        let readout = link_readout(moved.as_deref(), touched.as_deref());
                        draw_link_readout(ui, &readout, true);
                        // What is left of the row, filled from its left edge.
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            let pinned: Vec<_> = self
                                .status
                                .pinned()
                                .map(|(key, notice)| (key, notice.clone()))
                                .collect();
                            for (key, notice) in &pinned {
                                match draw_status_notice(ui, notice, 1.0, false) {
                                    StatusEvent::None => {}
                                    StatusEvent::Dismissed => self.status.dismiss(key),
                                    StatusEvent::Acted(action) => {
                                        self.status.unpin(key);
                                        self.apply_status_action(action);
                                    }
                                }
                            }
                            if let Some(notice) = self.status.notice().cloned() {
                                match draw_status_notice(
                                    ui,
                                    &notice,
                                    self.status.opacity(&notice),
                                    true,
                                ) {
                                    StatusEvent::None => {}
                                    StatusEvent::Dismissed => self.status.clear(),
                                    StatusEvent::Acted(action) => {
                                        self.status.clear();
                                        self.apply_status_action(action);
                                    }
                                }
                            } else if let Some(payload) = &self.dragging {
                                let (_, what) = self.drag_label(payload);
                                let hint = match payload {
                            DragPayload::Plugin(p)
                                if self.web_catalog.prefs.kind_of(p)
                                    == crate::HostedKind::Effect =>
                            {
                                "drop on the selected track or Master's effect chain"
                            }
                            DragPayload::Plugin(p)
                                if self.web_catalog.prefs.kind_of(p)
                                    == crate::HostedKind::MidiEffect =>
                            {
                                "drop on the MIDI block or a track that plays notes"
                            }
                            DragPayload::EffectSlot { .. } => {
                                "drop on a track to move it, with the copy modifier to copy it"
                            }
                            DragPayload::RouteConnection { .. } => {
                                "drop on Master's dot or a bus track's dot"
                            }
                            DragPayload::TrackReorder { .. } => {
                                "drop on another track row to move it there"
                            }
                            _ => "drop on a track row or the + slot",
                        };
                                ui.weak(format!("Dragging {what} — {hint}"));
                            } else if let Some(clip_ref) = self.loaded_clip.as_ref().map(|l| l.clip)
                            {
                                if let Some(name) = self.clip_libraries().name(clip_ref) {
                                    ui.weak(format!(
                                        "Loaded: {name} — click a track to place another instance"
                                    ));
                                }
                            }
                        });
                    });
                });
            });
        if let Some(action) = link_action {
            self.apply_link_action(action);
        }
        match people_action {
            Some(PeopleAction::TakeOver(piece)) => self.ask_take_over(piece),
            Some(PeopleAction::GiveBack(piece)) => self.give_back(piece),
            None => {}
        }
    }

    /// The File menu's actions, shared with the fixed keys (`app_keys.rs`).
    /// New: a clean unsaved project at once, after the unsaved-work question.
    pub(crate) fn file_new(&mut self) {
        if let Some(reason) = self.recording_blocks_reason() {
            self.status.error(reason);
        } else if self.has_unsaved_work() {
            if !self.leave_saved_song(AfterSave::NewProject) {
                self.dialogs.new_project_dialog_open = true;
            }
        } else {
            self.start_blank_project();
        }
    }

    pub(crate) fn start_blank_project(&mut self) {
        // A take can start between File > New and here, while the song is saved.
        if let Some(reason) = self.recording_blocks_reason() {
            self.status.error(reason);
            return;
        }
        let leaving = self.working_to_leave();
        self.reset_to_blank_project();
        self.remove_working_folder(leaving);
        self.status.info("New project.");
    }

    pub(crate) fn file_open(&mut self) {
        self.save.after_save_as = None;
        self.folder_picker = Some(FolderPicker::new(PickerMode::Open, self.save.samples, ""));
    }

    /// Save; a never-saved project chooses where first, then saves.
    pub(crate) fn file_save(&mut self) {
        if !self.save.home.is_unsaved() {
            self.queue_busy_job(BusyJob::Save(AfterSave::Nothing));
        } else {
            self.file_save_as();
        }
    }

    /// A save that worked: its load-safety issues as a Warn, else `saved` (an ordinary save's
    /// "Project saved." gives way to the notes, any other leads them).
    pub(crate) fn post_save_result(&mut self, issues: Option<String>, lead: Option<&str>) {
        let notes = match self.save.left_outside {
            0 => String::new(),
            1 => format!("1 sample stays {OUTSIDE_NOTE}"),
            n => format!("{n} samples stay {OUTSIDE_NOTE}"),
        };
        match (issues, notes.is_empty(), lead) {
            (Some(issues), false, _) => self.status.warn(format!("{issues} {notes}")),
            (Some(issues), true, _) => self.status.warn(issues),
            (None, false, None) => self.status.info(notes),
            (None, false, Some(lead)) => self.status.info(format!("{lead}. {notes}")),
            (None, true, lead) => self.status.info(lead.unwrap_or("Project saved.")),
        }
    }

    pub(crate) fn file_save_as(&mut self) {
        self.save.after_save_as = None;
        let mut picker =
            FolderPicker::new(PickerMode::SaveAs, self.save.samples, &self.project_name);
        picker.format = self.save.home.save_format();
        self.folder_picker = Some(picker);
    }

    /// The "File" dropdown: New/Open/Save/Export (a placeholder), then
    /// the "Recent" list. Open and Save As use `FolderPicker`.
    fn draw_file_menu(&mut self, ui: &mut egui::Ui) {
        let button = crate::ui::widgets::pill_button(ui, "File");
        dropdown_menu(ui, "file_menu_popup", &button, |ui| {
            self.file_menu_entries(ui)
        });
    }

    /// The "Settings" dropdown and the dialogs its entries open.
    fn draw_settings_menu(&mut self, ui: &mut egui::Ui) {
        let button = crate::ui::widgets::pill_button(ui, "Settings");
        dropdown_menu(ui, "settings_menu_popup", &button, |ui| {
            // not a pill: menu entry
            let audio = ui.button("Audio…");
            if audio.on_hover_text(texts::text("audio.settings")).clicked() {
                self.dialogs.audio_settings_popup_open = true;
                self.dialogs.audio_output_text = None;
                ui.close();
            }
            // not a pill: menu entry
            let scheme = ui.button("Control scheme…");
            if scheme
                .on_hover_text(texts::text("controls.button"))
                .clicked()
            {
                self.dialogs.controls_popup_open = true;
                ui.close();
            }
            // not a pill: menu entry
            if ui.button("Play helpers…").clicked() {
                self.dialogs.play_helpers_popup_open = true;
                ui.close();
            }
            // not a pill: menu entry
            if ui.button("Collaboration…").clicked() {
                self.dialogs.person_name = Some(crate::settings::person_name());
                ui.close();
            }
            if let Some(step) = crate::ui::ui_scale::menu(ui) {
                if let Err(e) = crate::settings::save_ui_scale(step) {
                    self.status
                        .error(format!("Could not save the UI scale: {e}"));
                }
                self.set_ui_scale(ui.ctx(), step);
                ui.close();
            }
            ui.separator();
            // not a pill: menu entry
            if ui.button("Welcome screen…").clicked() {
                self.open_welcome();
                ui.close();
            }
            // not a pill: menu entry
            if ui.button("About Slimphonic…").clicked() {
                self.open_about();
                ui.close();
            }
        });
        self.draw_control_scheme_dialog(ui, &button);
        self.draw_play_helpers_dialog(ui, &button);
        // Under the welcome screen it would be out of reach: that one draws it over itself.
        if self.dialogs.welcome.is_none() {
            self.draw_audio_settings_dialog(ui, &button);
        }
    }

    /// File > Save As…, greyed with the reason on hover while a take records.
    pub(crate) fn save_as_menu_item(&self, ui: &mut egui::Ui) -> egui::Response {
        let blocked = self.recording_blocks_reason();
        let item = menu_item("Save As…", "Ctrl+Shift+S");
        let response = ui.add_enabled(blocked.is_none(), item);
        match blocked {
            Some(reason) => response.on_disabled_hover_text(reason),
            None => response,
        }
    }

    /// The File menu's entries.
    fn file_menu_entries(&mut self, ui: &mut egui::Ui) {
        {
            if ui.add(menu_item("New", "Ctrl+N")).clicked() {
                self.file_new();
                ui.close();
            }
            if ui.add(menu_item("Open…", "Ctrl+O")).clicked() {
                self.file_open();
                ui.close();
            }
            if ui.add(menu_item("Save", "Ctrl+S")).clicked() {
                self.file_save();
                ui.close();
            }
            if self.save_as_menu_item(ui).clicked() {
                self.file_save_as();
                ui.close();
            }
            if ui.add(menu_item("Save Version…", "Ctrl+Alt+S")).clicked() {
                self.open_save_version_dialog();
                ui.close();
            }
            if self.save.read_only.is_some() {
                // not a pill: menu entry
                if ui.add(egui::Button::new("Open anyway")).clicked() {
                    self.open_anyway();
                    ui.close();
                }
            }
            let saved = !self.save.home.is_unsaved();
            // not a pill: menu entry
            let collect = ui
                .add_enabled(saved, egui::Button::new("Collect samples"))
                .on_hover_text(if saved {
                    crate::project::SamplesChoice::Collect.hover()
                } else {
                    texts::text("top_menu.collect_unsaved")
                });
            if collect.clicked() {
                self.run_busy(|app, _| app.collect_samples());
                ui.close();
            }
            let blocked = self.export_blocked_reason();
            // not a pill: menu entry
            let export_item = egui::Button::new("Export…");
            let export = ui
                .add_enabled(blocked.is_none(), export_item)
                .on_hover_text(texts::text("top_menu.export"));
            let export = match blocked {
                Some(reason) => export.on_disabled_hover_text(reason),
                None => export,
            };
            if export.clicked() {
                self.open_export_dialog();
                ui.close();
            }

            let has_versions = refreshed_on_open(ui, ui.id().with("has_versions"), || {
                !self.list_versions().is_empty()
            });
            // not a pill: menu entry
            let revert = ui.add_enabled(has_versions, egui::Button::new("Versions…"));
            let revert = if has_versions {
                revert
            } else {
                revert.on_disabled_hover_text(texts::text("top_menu.revert_none"))
            };
            if revert.clicked() {
                self.open_versions_dialog();
                ui.close();
            }

            ui.separator();

            let recent = crate::settings::load_recent_projects(Some(self.save.home.known_path()));
            if recent.is_empty() {
                ui.weak("No recent projects");
            } else {
                for entry in recent {
                    // not a pill: menu entry
                    if ui
                        .button(&entry.name)
                        .on_hover_text(entry.path.display().to_string())
                        .clicked()
                    {
                        ui.close();
                        // Stat fresh: the file could have been renamed or
                        // deleted since the menu opened.
                        if crate::project::pieces::is_openable(&entry.path) {
                            // open_project sets its own status on
                            // success (a plain "ready" or any load
                            // warnings) -- only its Err case needs
                            // reporting here.
                            self.request_open_project(entry.path.clone());
                        } else {
                            self.report_open_failure(
                                &entry.name,
                                "its folder or song.json is missing (renamed or deleted since it was last opened).".to_string(),
                            );
                        }
                    }
                }
            }
        }
    }

    /// The BPM field: editable normally, a read-only readout with an
    /// "EXT" marker while following a MIDI clock. Right-click opens the
    /// sync menu either way.
    fn draw_tempo_field(&mut self, ui: &mut egui::Ui) {
        let view = midi_sync::bpm_field_view(
            self.midi_sync.settings(),
            self.midi_sync.is_connected(),
            self.midi_clock_receiving(),
        );
        let now = ui.ctx().input(|i| i.time);
        self.end_stale_tap_run(now);
        if !self.tempo_row.tap.clock.is_empty() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_secs_f64(
                    crate::tempo_tap::RUN_GAP_SECS + 0.1,
                ));
        }
        let mut response = if view.editable {
            // The widget holds the start tempo, the one thing an edit changes; at rest it
            // shows the tempo at the playhead instead.
            let (at_playhead, dragged) = (self.tempo_field_value(), self.tempo_row.field_dragged);
            let mut start = self.tempo_bpm;
            let width = tempo_field_width(ui);
            let response = crate::ui::widgets::flat_field(ui, |ui| {
                ui.spacing_mut().interact_size.x = width;
                // The text being typed keeps every decimal, so committing it unchanged
                // writes the stored tempo back as it was; dragged or at rest one is shown.
                // The id read before the memory closure: nothing of `ui` or `ctx` inside it.
                let field_id = ui.next_auto_id();
                let focused = ui.memory(|m| m.has_focus(field_id));
                ui.add(
                    crate::ui::widgets::DragField::new(&mut start)
                        .speed(0.5)
                        .range(crate::time::TEMPO_RANGE)
                        .custom_formatter(move |v, _| {
                            if focused {
                                crate::app_tempo_menu::trimmed_bpm(v as f32)
                            } else if dragged {
                                // Dragged: one decimal, so the text keeps its length.
                                tempo_field_text(v as f32)
                            } else {
                                tempo_field_text(at_playhead)
                            }
                        })
                        // A typed value commits once, not per keystroke.
                        .update_while_editing(false)
                        .suffix(" BPM"),
                )
            });
            if response.changed() {
                let drag = response.dragged() || response.drag_started();
                self.edit_start_tempo_from_field(start, drag);
            }
            self.tempo_row.field_dragged = response.dragged();
            if !response.dragged() && !response.has_focus() && !self.tempo_row.triangle_dragging {
                // The edit is over: offer to restretch the clips it moved.
                self.finish_start_tempo_edit();
            }
            response
        } else {
            // A label that still senses clicks, so the menu opens from it.
            let width = tempo_field_width(ui);
            ui.add_sized(
                [width, ui.spacing().interact_size.y],
                egui::Label::new(format!("{} BPM", tempo_field_text(self.played_bpm())))
                    .sense(egui::Sense::click()),
            )
        };
        let editable = view.editable;
        let link = self.link_view();
        if let Some(peers) = link.marker {
            let marker = ui.add(
                egui::Label::new(
                    egui::RichText::new(peers)
                        .small()
                        .strong()
                        .color(theme::palette().daw_accent),
                )
                .sense(egui::Sense::click()),
            );
            response = response.union(marker);
        } else if view.external {
            let color = if view.clock_missing {
                theme::palette().status_error
            } else {
                theme::palette().daw_accent
            };
            let marker = ui.add(
                egui::Label::new(egui::RichText::new("EXT").small().strong().color(color))
                    .sense(egui::Sense::click()),
            );
            response = response.union(marker);
        }
        response
            .on_hover_text(link.tooltip.unwrap_or(view.tooltip))
            .context_menu_until_closed(|ui| {
                self.draw_tempo_menu(ui, editable);
                ui.separator();
                self.draw_sync_menu(ui);
            });
    }

    /// The tempo field's right-click menu above the sync entries: Tap (the menu stays open
    /// while tapping) and the "Show tempo row" toggle.
    fn draw_tempo_menu(&mut self, ui: &mut egui::Ui, editable: bool) {
        if editable && tempo_menu_entry(ui, "Tap") {
            let now = ui.ctx().input(|i| i.time);
            self.tap_tempo(now);
        }
        let mut shown = self.tempo_row.shown;
        // not a pill: tempo menu entry
        if ui.checkbox(&mut shown, "Show tempo row").changed() {
            self.set_tempo_row_shown(shown);
            ui.close();
        }
    }

    /// The Play button's right-click menu: how the Tracks pane follows the
    /// playhead, the project's count-in and the clip-edge declick. Plain state
    /// saved with the project; no undo step, but it marks the project changed
    /// (`edit_history::note_view_change`).
    fn draw_play_menu(&mut self, ui: &mut egui::Ui) {
        use crate::app_follow::FollowMode;
        for (mode, label) in [
            (FollowMode::Off, "Follow playhead: Off"),
            (FollowMode::Page, "Follow playhead: Page jump"),
            (FollowMode::Smooth, "Follow playhead: Smooth scroll"),
        ] {
            // not a pill: Play menu entry
            if ui.radio(self.tracks_view.follow == mode, label).clicked() {
                self.tracks_view.follow = mode;
                self.tracks_view.follow_animation = None;
                crate::edit_history::note_view_change();
                ui.close();
            }
        }
        ui.separator();
        ui.label(egui::RichText::new("Count-in").weak());
        let mut closes = false;
        closes |= ui
            .checkbox(&mut self.count_in.on_record, "On Record") // not a pill: Play menu entry
            .changed();
        closes |= ui.checkbox(&mut self.count_in.on_play, "On Play").changed(); // not a pill: Play menu entry
        for bars in [1, 2] {
            let label = if bars == 1 { "1 bar" } else { "2 bars" };
            // not a pill: Play menu entry
            if ui.radio(self.count_in.bars == bars, label).clicked() {
                self.count_in.bars = bars;
                closes = true;
            }
        }
        if closes {
            crate::edit_history::note_view_change();
            ui.close();
        }
        ui.separator();
        self.draw_declick_option(ui);
    }

    /// The project's "Declick clip edges": saved with the project, one undo step per click.
    fn draw_declick_option(&mut self, ui: &mut egui::Ui) {
        let before = self.song_settings();
        let held = self.edit_refusal(PieceName::Song);
        let mut declick = self.declick_clip_edges;
        let response = held_scope(ui, held.as_deref(), PieceName::Song, |ui| {
            ui.checkbox(&mut declick, "Declick clip edges") // not a pill: Play menu entry
                .on_hover_text(texts::text("audio.declick"))
        });
        if response.changed() && held.is_none() {
            self.declick_clip_edges = declick;
            self.push_song_step(GestureEdge::Instant, before);
        }
    }

    /// The BPM field's right-click menu: Internal, or follow/send MIDI
    /// clock on a port (radio-style; a mode's own radio reuses its last
    /// port, its submenu picks one).
    fn draw_sync_menu(&mut self, ui: &mut egui::Ui) {
        let settings = self.midi_sync.settings().clone();
        let mut choice = None;
        if ui
            .radio(settings.mode == SyncMode::Internal, "Sync: Internal") // not a pill: Sync menu entry
            .clicked()
        {
            choice = Some(SyncChoice::Internal);
        }
        sync_port_row(
            ui,
            "Follow MIDI clock",
            settings.mode == SyncMode::FollowClock,
            settings.follow_port.as_ref(),
            Direction::Input,
            SyncChoice::Follow,
            &mut choice,
        );
        sync_port_row(
            ui,
            "Send MIDI clock",
            settings.mode == SyncMode::SendClock,
            settings.send_port.as_ref(),
            Direction::Output,
            SyncChoice::Send,
            &mut choice,
        );
        if let Some(choice) = choice {
            ui.close();
            self.choose_midi_sync(choice, &ui.ctx().clone());
        } else {
            self.draw_sync_offset_field(ui, &settings);
        }
        ui.separator();
        let mut link_on = self.link.on;
        let view = self.link_view();
        // not a pill: Sync menu entry
        if ui.checkbox(&mut link_on, view.menu_label).changed() {
            self.set_link_enabled(link_on, &ui.ctx().clone());
            ui.close();
        }
        if let Some(label) = view.start_stop_label {
            let mut sync = self.link.start_stop_sync;
            ui.horizontal(|ui| {
                ui.add_space(ui.spacing().indent);
                // not a pill: Sync menu entry
                if ui.checkbox(&mut sync, label).changed() {
                    self.set_link_start_stop_sync(sync);
                }
            });
        }
    }

    /// The active mode's offset in ms, with its share of a sixteenth beside it; double-click
    /// resets it. Saved once the edit rests.
    fn draw_sync_offset_field(
        &mut self,
        ui: &mut egui::Ui,
        settings: &midi_sync::MidiSyncSettings,
    ) {
        let (Some((label, hover)), Some(mut ms)) = (
            midi_sync::offset_field_text(settings.mode),
            settings.offset_ms(),
        ) else {
            return;
        };
        ui.horizontal(|ui| {
            ui.label(label).on_hover_text(hover);
            let response = crate::ui::widgets::flat_field(ui, |ui| {
                ui.add(
                    crate::ui::widgets::DragField::new(&mut ms)
                        .range(midi_sync::OFFSET_RANGE_MS)
                        .speed(0.5)
                        .fixed_decimals(1)
                        .suffix(" ms")
                        .reset_to(0.0),
                )
            });
            let response = response.on_hover_text(hover);
            if response.changed() || response.double_clicked() {
                // A drag lands on tenths of a millisecond.
                ms = (ms * 10.0).round() / 10.0;
                self.midi_sync.set_offset_ms(ms, self.audio.as_ref());
            }
            if response.drag_stopped() || response.double_clicked() || response.lost_focus() {
                self.midi_sync.save_settings();
            }
            let percent = midi_sync::offset_percent_of_sixteenth(ms, self.played_bpm());
            ui.weak(format!("{percent:+.0} % of a 16th"))
                .on_hover_text(texts::text("top_menu.offset_percent"));
        });
    }

    /// The MIDI device list: the button reads the most recent device's
    /// note, the popup lists every known device with its enable box. Devices
    /// connect by themselves (`MidiManager::poll_hotplug`).
    /// The Links button; its dialog lists and edits every link, so it opens without a pending
    /// pair. Its action is applied by the caller after the panels are drawn.
    fn draw_links_button(
        &mut self,
        ui: &mut egui::Ui,
        view: &super::links_ui::LinksView,
        action: &mut Option<super::links_ui::LinkAction>,
    ) {
        let full = view.pending.is_some();
        let width = top_menu_button_width(ui);
        let button = crate::ui::widgets::pill(
            ui,
            "Links",
            Some(width),
            false,
            theme::palette().daw_accent,
            true,
        )
        .on_hover_text(if full {
            texts::text("top_menu.links_full")
        } else {
            texts::text("top_menu.links_empty")
        });
        if button.clicked() {
            self.dialogs.links_popup_open = !self.dialogs.links_popup_open;
        }
        let mut open = self.dialogs.links_popup_open;
        *action = draw_links_dialog(ui, &button, &mut open, view);
        self.dialogs.links_popup_open = open;
    }

    fn draw_midi_devices_button(&mut self, ui: &mut egui::Ui) {
        let activity = self.midi.device_activity(self.keyboard_layout().note_key());
        let any_present = self.midi.devices().listed().iter().any(|e| e.present);
        let text = match activity.first() {
            Some((_, device, note)) => format!("{device} {note}"),
            None => "MIDI".to_string(),
        };
        let width = top_menu_button_width(ui);
        let button = crate::ui::widgets::pill(
            ui,
            &text,
            Some(width),
            false,
            theme::palette().daw_accent,
            true,
        )
        .on_hover_text(if any_present {
            texts::text("top_menu.midi_devices")
        } else {
            texts::text("top_menu.midi_none")
        });
        if button.clicked() {
            self.dialogs.midi_devices_popup_open = !self.dialogs.midi_devices_popup_open;
        }
        let mut open = self.dialogs.midi_devices_popup_open;
        let id = egui::Id::new("midi_devices_popup");
        dialog_popup_with(ui, id, &mut open, &button, 360.0, |ui| {
            *ui.style_mut() = (*ui.ctx().global_style()).clone();
            popup_title(ui, "MIDI Devices");
            // Collected first: the rows need `&mut self.midi`.
            let rows: Vec<_> = self
                .midi
                .devices()
                .listed()
                .iter()
                .map(|e| (e.index, e.id.clone(), e.enabled, e.present, e.mpe))
                .collect();
            let present_ids: Vec<_> = rows.iter().filter(|r| r.3).map(|r| r.1.clone()).collect();
            if rows.is_empty() {
                ui.weak("No MIDI devices found");
            }
            let mut toggled = None;
            let mut mpe_toggled = None;
            let mut reassign = None;
            for (index, device, enabled, present, mpe) in rows {
                ui.horizontal(|ui| {
                    let power = super::widgets::power_toggle(ui, enabled).on_hover_text(
                        texts::text(if enabled {
                            "top_menu.device_on"
                        } else {
                            "top_menu.device_off"
                        }),
                    );
                    if power.clicked() {
                        toggled = Some((index, !enabled));
                    }
                    let name = egui::RichText::new(device.as_str());
                    ui.label(if present { name } else { name.weak() });
                    if !present {
                        ui.weak("(not connected)");
                    }
                    for text in claim_texts(&self.tracks, &device) {
                        let text = egui::RichText::new(format!("{} {text}", icons::LEADS_TO));
                        ui.label(if present { text } else { text.weak() });
                    }
                    if let Some(error) = self.midi.connect_error(index) {
                        ui.colored_label(theme::palette().status_error, "(failed)")
                            .on_hover_text(error);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if present {
                            if super::widgets::pill_toggle(ui, "MPE", mpe)
                                .on_hover_text(texts::text("top_menu.mpe"))
                                .clicked()
                            {
                                mpe_toggled = Some((index, !mpe));
                            }
                        } else if let Some(to) = reassign_dropdown(ui, index, &present_ids) {
                            reassign = Some((device.clone(), to));
                        }
                    });
                });
            }
            if let Some((index, on)) = toggled {
                if let Err(e) = self.midi.set_enabled(index, on) {
                    self.status
                        .error(format!("Couldn't save the MIDI devices: {e}"));
                }
            }
            if let Some((index, on)) = mpe_toggled {
                if let Err(e) = self.midi.set_mpe(index, on) {
                    self.status
                        .error(format!("Couldn't save the MIDI devices: {e}"));
                }
            }
            if let Some((from, to)) = reassign {
                self.reassign_midi_device(&from, &to);
            }
            ui.separator();
            ui.weak(texts::text("top_menu.midi_connect_auto"));
            ui.weak(texts::text("top_menu.midi_connect_fixed"));
        });
        self.dialogs.midi_devices_popup_open = open;
    }

    /// The Audio dialog while it is open, under `button`: the Settings pill (Settings > Audio…)
    /// or the welcome screen's link.
    pub(super) fn draw_audio_settings_dialog(
        &mut self,
        ui: &mut egui::Ui,
        button: &egui::Response,
    ) {
        let mut open = self.dialogs.audio_settings_popup_open && !button.clicked();
        let id = egui::Id::new(AUDIO_SETTINGS_POPUP);
        // No dialog-width standard exists (the confirm modal's 380 is its own); this one is
        // about 66 characters of the body font, the longer lines wrap.
        let width = ui
            .painter()
            .layout_no_wrap(
                "n".repeat(66),
                egui::FontId::default(),
                egui::Color32::WHITE,
            )
            .size()
            .x;
        dialog_popup_with(ui, id, &mut open, button, width, |ui| {
            // The plain theme, not the popup's menu look: these are combos
            // and labels, not menu entries.
            *ui.style_mut() = (*ui.ctx().global_style()).clone();
            ui.with_layout(egui::Layout::top_down_justified(egui::Align::LEFT), |ui| {
            ui.set_width(width);
            popup_title(ui, "Audio Settings");

            egui::Grid::new("audio_settings_grid").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                // The rate is auto-picked at startup (see
                // `pick_target_sample_rate`); this is the one user override.
                ui.label("Sample Rate").on_hover_text(texts::text("audio.sample_rate"));
                let sr_label = self.audio.as_ref().map(|a| format!("{}", a.sample_rate)).unwrap_or_else(|| "—".to_string());
                let take_running = self.takes.take_running();
                let stream_change_blocked = stream_change_blocked_reason(take_running, true);
                if self.audio.as_ref().is_some_and(|a| a.sample_rate_is_fixed()) {
                    ui.label(sr_label).on_hover_text(texts::text("audio.sample_rate_fixed"));
                } else {
                crate::ui::widgets::dropdown(ui, "settings_sample_rate_combo", crate::ui::widgets::DropdownOpts::new(sr_label).width(90.0), |ui| {
                    let (current, options): (Option<u32>, Vec<u32>) = match &self.audio {
                        Some(a) => (Some(a.sample_rate), a.sample_rates().iter().rev().copied().collect()),
                        None => (None, Vec::new()),
                    };
                    for rate in options {
                        if ui.selectable_label(current == Some(rate), format!("{rate}")).clicked() && current != Some(rate) {
                            if let Some(reason) = stream_change_blocked {
                                self.status.warn(reason.to_string());
                            } else if let Some(audio) = &mut self.audio {
                                match audio.set_sample_rate(rate) {
                                    Ok(()) => self.status.clear(),
                                    Err(e) => self.status.error(format!("Failed to change sample rate: {e}")),
                                }
                            }
                        }
                    }
                });
                }
                ui.end_row();

                // Headroom per callback; the backend rebuilds the stream but every
                // Arc carries over.
                ui.label("Buffer").on_hover_text(texts::text("audio.buffer"));
                // "Default" shows the size it resolved to.
                let running = self.audio.as_ref().and_then(|a| a.observed_buffer_frames());
                let requested = self.audio.as_ref().and_then(|a| a.buffer_size_frames);
                let buffer_label = buffer_label(requested, running);
                crate::ui::widgets::dropdown(ui, "settings_buffer_size_combo", crate::ui::widgets::DropdownOpts::new(buffer_label).width(90.0), |ui| {
                    for option in BUFFER_SIZE_OPTIONS {
                        let label = match option {
                            Some(n) => format!("{n}"),
                            None => "Default".to_string(),
                        };
                        if ui.selectable_label(requested == option, label).clicked() && requested != option {
                            let rebuilds = self.audio.as_ref().is_none_or(|a| a.buffer_change_needs_rebuild());
                            let driver = self.audio.as_ref().and_then(|a| a.running_driver());
                            if let Some(reason) = stream_change_blocked_reason(take_running, rebuilds) {
                                self.status.warn(reason.to_string());
                            } else if driver.is_some() {
                                self.ask_for_driver(ui.ctx(), driver, option);
                            } else if let Some(audio) = &mut self.audio {
                                let force_was_active = audio.buffer_force_active();
                                match audio.set_buffer_size(option) {
                                    Ok(()) => self.status.set(
                                        Severity::Info,
                                        (!rebuilds)
                                            .then(|| applied_buffer_status(option, force_was_active))
                                            .flatten(),
                                    ),
                                    Err(e) => self.status.error(format!("Failed to change buffer size: {e}")),
                                }
                            }
                        }
                    }
                });
                ui.end_row();

                let mut backend_choice = None;
                let mut backend_retry = false;
                if let Some(audio) = &self.audio {
                    let report = audio.backend_report();
                    let policy = audio.backend_policy();
                    let forced = report.forced_by_env.is_some();
                    let state = backend_row_state(policy, &report.backend, forced, &report.preferred);
                    let mut hover = texts::text("audio.backend").to_string();
                    if let Some(forced) = &report.forced_by_env {
                        hover.push_str(&format!("\n\n{}", texts::fill("audio.backend_forced", &[("value", forced)])));
                    }
                    for (name, error) in &report.attempts {
                        hover.push_str(&format!(
                            "\n\n{}",
                            texts::fill("audio.backend_failed", &[("name", name), ("error", error)])
                        ));
                    }
                    if audio.fallback_count() > 0 {
                        hover.push_str(&format!(
                            "\n\n{}",
                            texts::fill("audio.backend_fallbacks", &[("count", &audio.fallback_count())])
                        ));
                    }
                    ui.label("Backend").on_hover_text(hover.as_str());
                    ui.horizontal(|ui| {
                        if state.read_only {
                            ui.label(state.label.as_str()).on_hover_text(texts::text("audio.backend_env"));
                        } else {
                            let current = crate::settings::BackendSetting::from_policy(policy);
                            backend_choice = backend_dropdown(ui, &state.label, current);
                        }
                        if state.retry_shown
                            && crate::ui::widgets::pill_button(ui, "Retry")
                                .on_hover_text(texts::text("audio.backend_retry"))
                                .clicked()
                        {
                            backend_retry = true;
                        }
                    });
                    ui.end_row();
                } else {
                    // No engine started: the row still offers a way out of the failure, and the
                    // reason sits under it.
                    ui.label("Backend").on_hover_text(texts::text("audio.backend"));
                    if std::env::var("SLIMPHONIC_BACKEND").is_ok() {
                        ui.label("set by SLIMPHONIC_BACKEND");
                    } else {
                        let current = crate::settings::load_backend();
                        backend_choice = backend_dropdown(ui, current.label(), current);
                    }
                    ui.end_row();
                    if let Some(error) = &self.audio_error {
                        ui.label("Audio");
                        ui.scope(|ui| {
                            ui.set_max_width(260.0);
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(error.as_str())
                                        .color(theme::palette().status_error),
                                )
                                .wrap(),
                            );
                        });
                        ui.end_row();
                    }
                }
                if let Some(option) = backend_choice {
                    self.dialogs.audio_output_text = None;
                    if self.audio.is_none() {
                        // Nothing runs to rebuild: the choice is kept for the next start.
                        match crate::settings::save_backend(option) {
                            Ok(()) => self.status.info(format!("Audio backend {} saved; it takes effect at the next start", option.label())),
                            Err(e) => self.status.error(format!("Saving the audio backend failed: {e}")),
                        }
                    } else if let Some(reason) = stream_change_blocked {
                        self.status.warn(reason.to_string());
                    } else if let Some(audio) = &mut self.audio {
                        match audio.set_backend_policy(option.policy()) {
                            Ok(()) => match crate::settings::save_backend(option) {
                                Ok(()) => self.status.info(format!("Audio backend: {}", running_backend_label(&audio.backend_name()))),
                                Err(e) => self.status.warn(format!("Audio backend switched, but saving the choice failed: {e}")),
                            },
                            Err(e) => self.status.error(format!("Could not switch the audio backend: {e}")),
                        }
                    }
                }
                if backend_retry {
                    self.dialogs.audio_output_text = None;
                    if let Some(audio) = &mut self.audio {
                        match audio.retry_backend() {
                            Ok(()) => self.status.info(format!("Audio backend: {}", running_backend_label(&audio.backend_name()))),
                            Err(e) => self.status.error(format!("Could not retry the preferred audio backend: {e}")),
                        }
                    }
                }
                let switched = self.audio.as_ref().filter(|_| backend_choice.is_some() || backend_retry);
                if let Some(fallback) = switched.and_then(|audio| audio.driver_fallback()) {
                    self.status.warn(fallback);
                }

                let installed = self.audio.as_ref().map_or_else(Vec::new, |a| a.drivers());
                if self.audio.is_some() && (Os::CURRENT == Os::Windows || !installed.is_empty()) {
                    let picked = self.audio.as_ref().and_then(|a| a.picked_driver());
                    if let Some(name) = driver_row(ui, &installed, picked.as_deref()) {
                        let frames = name.as_deref().map_or(requested, crate::settings::load_driver_buffer);
                        match stream_change_blocked {
                            Some(reason) => self.status.warn(reason),
                            None => self.ask_for_driver(ui.ctx(), name, frames),
                        }
                    }
                }

                if self.audio.is_some() {
                    ui.label("Output").on_hover_text(texts::text("audio.reconnect"));
                    if crate::ui::widgets::pill_button(ui, "Reconnect audio")
                        .on_hover_text(texts::text("audio.reconnect"))
                        .clicked()
                    {
                        // Under JACK a relink, which never breaks a take; elsewhere a rebuild.
                        let rebuilds = self.audio.as_ref().is_some_and(|a| {
                            a.output_links() == crate::audio_backend::OutputLinks::Unchecked
                        });
                        match stream_change_blocked_reason(take_running, rebuilds) {
                            Some(reason) => self.status.warn(reason.to_string()),
                            None => {
                                self.reconnect_audio();
                                self.dialogs.audio_output_text = None;
                            }
                        }
                    }
                    ui.end_row();
                }
            });

            // The hardware the sound reaches, read when the popup opens and after a
            // reconnect or a backend change, not every frame.
            let output_text = self
                .dialogs
                .audio_output_text
                .get_or_insert_with(|| {
                    self.audio.as_ref().and_then(|a| a.output_hardware()).unwrap_or_default()
                })
                .clone();
            ui.separator();
            if !output_text.is_empty() {
                ui.label(output_text);
                ui.separator();
            }
            egui::Grid::new("audio_settings_status_grid").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                let rt = crate::rt_priority::rt_status();
                let mut rt_hover = texts::text("audio.realtime").to_string();
                if let Some(crate::platform::rt::RtOutcome::Normal { reason }) = &rt.audio_callback {
                    rt_hover.push_str(&format!(
                        "\n\n{}",
                        texts::fill("audio.realtime_reason", &[("reason", reason)])
                    ));
                }
                ui.label("Real-time priority").on_hover_text(rt_hover.as_str());
                ui.label(rt.summary()).on_hover_text(rt_hover);
                ui.end_row();

                let clocks = self.input_clocks();
                if !clocks.is_empty() {
                    let hover = texts::text("audio.input_clocks");
                    let summary = clocks
                        .iter()
                        .map(|(name, drift)| {
                            format!("{name}: {}", crate::app_inputs::describe_input_clock(*drift))
                        })
                        .collect::<Vec<_>>()
                        .join(", ");
                    ui.label("Input clocks").on_hover_text(hover);
                    ui.label(summary).on_hover_text(hover);
                    ui.end_row();
                }
            });
            });
        });
        self.dialogs.audio_settings_popup_open = open;
    }

    /// The CPU popup's Threads rows: the Off / Auto choice and, with Auto,
    /// "using k of N cores" and "n of M workers real-time". Plain selectable
    /// labels, not a dropdown: a dropdown's own popup counts as a click
    /// outside this one.
    pub(crate) fn draw_threads_rows(&mut self, ui: &mut egui::Ui) {
        let mut threads = self.threads;
        ui.horizontal(|ui| {
            ui.strong("Threads")
                .on_hover_text(texts::text("audio.threads"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                for option in crate::settings::Threads::ALL.iter().copied().rev() {
                    if ui
                        .selectable_label(threads == option, option.label())
                        .on_hover_text(texts::text("audio.threads"))
                        .clicked()
                    {
                        threads = option;
                    }
                }
            });
        });
        if threads != self.threads {
            self.threads = threads;
            if let Err(e) = crate::settings::save_threads(threads) {
                self.status
                    .error(format!("Could not save the Threads setting: {e}"));
            }
        }
        if self.threads == crate::settings::Threads::Auto {
            let (cores_text, workers_text, short) = self.threads_readout();
            ui.label(cores_text)
                .on_hover_text(texts::text("audio.threads"));
            if short {
                let warn = ui.visuals().warn_fg_color;
                ui.colored_label(warn, workers_text)
                    .on_hover_text(texts::text("audio.workers_short"));
            } else {
                ui.label(workers_text);
            }
            if self.raise_button_wanted()
                && crate::ui::widgets::pill_button(ui, "Increase DAW priority").clicked()
            {
                self.start_priority_raise();
            }
        }
    }

    /// The two Auto lines: "using k of N cores" (the callback
    /// thread counts as a core) and "n of M workers real-time" (`workers_text`),
    /// with whether that line is short of the workers the mixer can use.
    pub(crate) fn threads_readout(&mut self) -> (String, String, bool) {
        let (cap, peak) = self
            .audio
            .as_ref()
            .map_or((0, 0), |a| (a.graph_cap(), a.take_graph_workers_peak()));
        let (shown, seen) = self.perf.graph_workers_shown;
        if peak >= shown || seen.elapsed().as_secs_f32() > 1.5 {
            self.perf.graph_workers_shown = (peak, std::time::Instant::now());
        }
        let k = self.perf.graph_workers_shown.0.min(cap);
        let (real_time, wanted) = crate::clap_host::global_thread_pool_if_built()
            .map_or((0, 0), |p| (p.real_time_workers(), p.wanted_realtime()));
        let (workers, short) = workers_text(real_time, wanted);
        (threads_cores_text(k, cap), workers, short)
    }

    /// Every loaded plugin's peak CPU load since the last call (instruments,
    /// track chains, Master's chain), unsorted; taking them resets them. A
    /// plugin reads "sleeping" only while the engine would process it: on a
    /// muted track or a slot bypassed dry it isn't called at all, and the
    /// flag it slept with would be stale.
    fn take_plugin_cpu_peaks(&self) -> Vec<PluginCpuReading> {
        let mut readings = Vec::new();
        for track in &self.tracks {
            let muted = track.track.is_muted();
            let instrument_label = match &track.slot {
                InstrumentSlot::Empty | InstrumentSlot::Missing { .. } => None,
                InstrumentSlot::Plugin(handle) => Some(handle.display_name.clone()),
            };
            if let Some(label) = instrument_label {
                readings.push(PluginCpuReading {
                    id: format!("instrument:{}", track.id),
                    label: format!("{} — {label}", track.name),
                    raw_percent: track.track.take_instrument_cpu_load_peak_percent(),
                    asleep: !muted && track.track.instrument_readouts().is_asleep(),
                });
            }
            {
                let slots = track.track.effect_slots();
                for slot in slots.iter() {
                    readings.push(PluginCpuReading {
                        id: format!("effect:{}", slot.id),
                        label: format!("{} — {}", track.name, slot.display_name),
                        raw_percent: slot.cpu_load.swap(0.0),
                        asleep: !muted && !slot.passes_dry() && slot.readouts.is_asleep(),
                    });
                }
            }
        }
        if let Some(audio) = &self.audio {
            {
                let slots = audio.master_effects.snapshot();
                for slot in slots.iter() {
                    readings.push(PluginCpuReading {
                        id: format!("effect:{}", slot.id),
                        label: format!("Master — {}", slot.display_name),
                        raw_percent: slot.cpu_load.swap(0.0),
                        asleep: !slot.passes_dry() && slot.readouts.is_asleep(),
                    });
                }
            }
        }
        readings
    }

    /// The CPU popup's dropout section: every `DropoutCounters` counter
    /// since the last reset (see `audio::dropout_total` for what the total
    /// sums), plus a Reset button.
    fn draw_dropout_section(&self, ui: &mut egui::Ui) {
        let Some(audio) = &self.audio else { return };
        let snapshot = audio.dropouts().snapshot();
        let total = audio::dropout_total(&snapshot);
        ui.horizontal(|ui| {
            ui.strong("Audio dropouts");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("Reset").clicked() {
                    audio.dropouts().reset();
                }
            });
        });
        if snapshot.iter().all(|(_, n)| *n == 0) {
            ui.weak("None since the last reset.");
            return;
        }
        ui.label(
            egui::RichText::new(format!("{total} since the last reset"))
                .color(ui.visuals().warn_fg_color),
        );
        for reading in audio::Reading::ALL {
            let n = audio::dropout_reading(&snapshot, reading);
            ui.horizontal(|ui| {
                ui.label(reading.title()).on_hover_text(reading.hover());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(n.to_string());
                });
            });
        }
        egui::CollapsingHeader::new("Details")
            .id_salt("dropout_details")
            .default_open(false)
            .show(ui, |ui| {
                for (counter, n) in snapshot {
                    ui.horizontal(|ui| {
                        ui.weak(counter.label);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.weak(n.to_string());
                        });
                    });
                }
            });
    }

    /// The process's resident memory, re-read at most once a second.
    fn memory_reading_mb(&mut self) -> Option<f64> {
        let now = std::time::Instant::now();
        let stale = self
            .perf
            .memory_reading
            .is_none_or(|(_, at)| now.duration_since(at).as_secs_f32() >= 1.0);
        if stale {
            self.perf.memory_reading = Some((crate::platform::memory::process_memory_mb(), now));
        }
        self.perf.memory_reading.and_then(|(mb, _)| mb)
    }

    /// The CPU light as a button: its dropdown breaks the aggregate down
    /// per plugin, sorted by load, each its mean over the last second
    /// (`cpu_popup_rows`); the means start over every time it opens.
    fn draw_cpu_button(&mut self, ui: &mut egui::Ui) {
        let popup_id = ui.make_persistent_id("cpu_dropdown_popup");
        let cpu_dt = ui.input(|i| i.stable_dt);
        let cpu_load = self
            .audio
            .as_ref()
            .map(|a| a.take_cpu_load_peak_percent())
            .unwrap_or(0.0);
        let held_cpu_load = self.perf.cpu_load_peak_hold.update(cpu_load, cpu_dt);
        super::audio_load::publish(ui.ctx(), held_cpu_load);
        let cpu_fill = name_color::cpu_load_color(held_cpu_load / 100.0);
        let cpu_overloaded = held_cpu_load >= 100.0;

        // The dropout counters live in the popup only: they are debug
        // detail, not something the button itself should alarm users with.
        let button =
            crate::ui::widgets::pill_button(ui, "CPU").on_hover_text(texts::text("cpu.button"));
        if button.clicked() {
            let was_open = egui::Popup::is_id_open(ui.ctx(), popup_id);
            egui::Popup::toggle_id(ui.ctx(), popup_id);
            if !was_open {
                self.perf.plugin_cpu_averages.clear();
                self.perf.cpu_total_average.reset();
                // Nothing drains these while the popup is closed, so they
                // hold the peak since it was last open; start fresh.
                let _ = self.take_plugin_cpu_peaks();
            }
        }
        vu_light_ui(
            ui,
            egui::Id::new("cpu_load_light"),
            KnobSize::S,
            cpu_fill,
            cpu_overloaded,
        )
        .on_hover_text(texts::fill(
            "cpu.load",
            &[("percent", &format!("{held_cpu_load:.0}"))],
        ));

        let is_open = egui::Popup::is_id_open(ui.ctx(), popup_id);
        if !is_open {
            // Closed: the next open averages from nothing.
            self.perf.plugin_cpu_averages.clear();
            self.perf.cpu_total_average.reset();
        }
        crate::ui::widgets::popup_below(
            popup_id,
            &button,
            egui::PopupCloseBehavior::CloseOnClickOutside,
            |ui| {
                ui.set_min_width(280.0);
                let total = self.perf.cpu_total_average.update(cpu_load, cpu_dt);
                ui.horizontal(|ui| {
                    ui.strong("CPU Load");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.strong(format!("{total:.1}%"))
                            .on_hover_text(texts::text("cpu.total"));
                    });
                });
                ui.separator();
                self.draw_threads_rows(ui);
                ui.separator();
                let readings = self.take_plugin_cpu_peaks();
                if readings.is_empty() {
                    ui.weak("No plugins loaded.");
                }
                let rows = cpu_popup_rows(&mut self.perf.plugin_cpu_averages, readings, cpu_dt);
                egui::ScrollArea::vertical()
                    .max_height(280.0)
                    .show(ui, |ui| {
                        for (label, percent, asleep) in rows {
                            ui.horizontal(|ui| {
                                ui.add(egui::Label::new(&label).truncate());
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if asleep {
                                            ui.weak("sleeping")
                                                .on_hover_text(texts::text("cpu.sleeping"));
                                        } else {
                                            ui.label(format!("{percent:.1}%"));
                                        }
                                    },
                                );
                            });
                        }
                    });
                ui.separator();
                let memory = self.memory_reading_mb();
                ui.horizontal(|ui| {
                    ui.strong("Memory");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        match memory {
                            Some(mb) => ui.label(format!("{mb:.0} MB")),
                            None => ui.weak("unknown"),
                        }
                        .on_hover_text(texts::text("cpu.memory"));
                    });
                });
                ui.separator();
                self.draw_frame_row(ui);
                ui.separator();
                self.draw_dropout_section(ui);
            },
        );
        // Keep each row's mean moving while the popup is open.
        if is_open {
            crate::ui::pace::keep_moving(ui.ctx(), crate::ui::pace::Pace::Live);
        }
    }

    /// The CPU dropdown's "GUI" row: frames per second and the worst frame of the last second.
    fn draw_frame_row(&self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.strong("GUI");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                match self.perf.frame_times.report() {
                    Some(r) => ui
                        .label(format!("{:.0} fps, worst {:.0} ms", r.fps, r.worst_gap_ms))
                        .on_hover_text(texts::fill(
                            "cpu.frames",
                            &[("ms", &format!("{:.1}", r.worst_cpu_ms))],
                        )),
                    None => ui.weak("measuring"),
                };
            });
        });
    }

    /// The New/Open folder picker, if active; a modal you confirm or
    /// cancel, not closed by the main window regaining focus.
    pub(crate) fn draw_folder_picker_window(&mut self, ctx: &egui::Context) {
        let Some(picker) = &mut self.folder_picker else {
            return;
        };
        let mode = picker.mode;
        let title = match mode {
            PickerMode::Open => "Open Project",
            PickerMode::SaveAs => "Save Project As",
            PickerMode::ExportFolder => "Export — Choose a Folder",
        };
        // Open acts on the highlighted project, else on the folder being shown (if that's a
        // project itself); Save As on the song's name inside the shown folder; Export on the
        // shown folder.
        let target = picker
            .selected
            .clone()
            .unwrap_or_else(|| picker.current_dir.clone());
        let target_name = crate::project::pieces::shown_folder_name(&target);
        let target_is_project = crate::project::pieces::is_openable(&target);
        let song_name = picker.song_name.trim().to_string();
        let save_dir = picker
            .current_dir
            .join(crate::project::pieces::project_folder_name(&song_name));
        let format = picker.format;
        let is_current = match format {
            crate::app_state::SaveFormat::Folder => {
                self.save.home.saved() == Some(save_dir.as_path())
            }
            crate::app_state::SaveFormat::Package => {
                self.save.home.package() == Some(save_dir.as_path())
            }
        };
        let (confirm_label, confirm_enabled, hint) = match mode {
            PickerMode::Open if target_is_project => {
                (format!("Open \"{target_name}\""), true, None)
            }
            PickerMode::Open => (
                "Open".to_string(),
                false,
                Some(
                    "Click a folder marked (project) or a package to select it, double-click to open it."
                        .to_string(),
                ),
            ),
            PickerMode::SaveAs => {
                let label = "Save".to_string();
                if song_name.is_empty() {
                    (label, false, Some("Give the song a name.".to_string()))
                } else if is_current && self.save.read_only.is_some() {
                    let hint = "This song is read-only: choose another name or place.";
                    (label, false, Some(hint.to_string()))
                } else {
                    let refusal = match format {
                        crate::app_state::SaveFormat::Folder => {
                            crate::project::pieces::save_as_refusal(&save_dir, is_current)
                        }
                        crate::app_state::SaveFormat::Package => {
                            let working = crate::project::pieces::working_folder_of(
                                &save_dir,
                                crate::project::pieces::today(),
                            );
                            crate::project::pieces::save_as_package_refusal(
                                &save_dir, &working, is_current,
                            )
                        }
                    };
                    (label, refusal.is_none(), refusal)
                }
            }
            PickerMode::ExportFolder => (format!("Export Into \"{target_name}\""), true, None),
        };
        // The drive list is no place for a song.
        let confirm_enabled = confirm_enabled && !is_drive_list(&picker.current_dir);
        let viewport_id = egui::ViewportId::from_hash_of("folder_picker");
        // Save As has the name and two rows more around the list.
        let height = if mode == PickerMode::SaveAs {
            460.0
        } else {
            400.0
        };
        let size = egui::vec2(440.0, height);
        let builder = egui::ViewportBuilder::default()
            .with_title(title)
            .with_inner_size(size);
        let builder = super::window_placement::place_dialog_in_main_window(
            ctx,
            builder,
            viewport_id,
            size,
            0.5,
        );

        let mut action: Option<PickerAction> = None;

        let outcome = dialog_viewport(ctx, viewport_id, builder, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                // Row labels name a song, a package and a working copy: the shared browser knows none.
                use crate::project::pieces::{
                    is_package_file, looks_like_a_song, package_of_working,
                };
                let entry_label = |d: &std::path::Path, name: String| {
                    if is_package_file(d) {
                        let shown = crate::project::pieces::shown_project_name(&name);
                        format!("{shown}  (package)")
                    } else if let Some(package) = package_of_working(d) {
                        let shown = crate::project::pieces::shown_folder_name(&package);
                        format!("{name}  (working copy of {shown}; opens the package)")
                    } else if looks_like_a_song(d) {
                        let shown = crate::project::pieces::shown_project_name(&name);
                        format!("{shown}  (project)")
                    } else {
                        name
                    }
                };
                // A project folder is picked as a whole, like a file: by Open to open it,
                // and in Save As only so that it is no place to browse into. A package
                // file is listed in Open only.
                let pickable = |d: &std::path::Path| {
                    mode != PickerMode::ExportFolder
                        && if d.is_dir() {
                            looks_like_a_song(d)
                        } else {
                            mode == PickerMode::Open && is_package_file(d)
                        }
                };
                let pick = if mode == PickerMode::SaveAs {
                    // Enter in the name field saves, as the button does.
                    let entered = draw_song_name_row(ui, &mut picker.song_name) && confirm_enabled;
                    ui.separator();
                    let listed = draw_folder_list(
                        ui,
                        &picker.current_dir,
                        PICKER_BROWSER_ID,
                        entry_label,
                        pickable,
                        None,
                    );
                    ui.separator();
                    draw_format_row(ui, &mut picker.format);
                    draw_samples_row(ui, &mut picker.samples);
                    ui.separator();
                    match draw_confirm_row(ui, &confirm_label, confirm_enabled, "Cancel") {
                        Some(false) => FolderPick::Cancel,
                        Some(true) => FolderPick::Confirmed(picker.current_dir.clone()),
                        None if entered => FolderPick::Confirmed(picker.current_dir.clone()),
                        None => listed,
                    }
                } else {
                    draw_folder_browser(
                        ui,
                        &picker.current_dir,
                        PICKER_BROWSER_ID,
                        entry_label,
                        pickable,
                        picker.selected.as_deref(),
                        &confirm_label,
                        confirm_enabled,
                        "Cancel",
                    )
                };
                match pick {
                    FolderPick::None => {}
                    FolderPick::BrowseInto(d) => {
                        picker.current_dir = d;
                        picker.selected = None;
                    }
                    FolderPick::Select(d) if mode == PickerMode::Open => picker.selected = Some(d),
                    FolderPick::Select(_) => {}
                    // The button confirms the shown folder; a double-click on a project row is
                    // no place to save into.
                    FolderPick::Confirmed(d) if mode != PickerMode::SaveAs => {
                        action = Some(PickerAction::Confirm(d));
                    }
                    FolderPick::Confirmed(d) if d == picker.current_dir => {
                        action = Some(PickerAction::Confirm(d));
                    }
                    FolderPick::Confirmed(_) => {}
                    FolderPick::Cancel => action = Some(PickerAction::Cancel),
                }
                match (hint, mode) {
                    (Some(hint), PickerMode::SaveAs) => {
                        ui.colored_label(theme::palette().status_error, hint);
                    }
                    (Some(hint), _) => {
                        ui.weak(hint);
                    }
                    (None, _) => {}
                }
            });
        });
        if outcome.close {
            action = Some(PickerAction::Cancel);
        }

        let samples_picked = picker.samples;
        let format_picked = picker.format;
        if action.is_some() {
            // A window closed under its New folder dialog must not bring it back.
            forget_new_folder_dialog(ctx, &PICKER_BROWSER_ID);
        }
        match action {
            Some(PickerAction::Confirm(dir)) => {
                self.folder_picker = None;
                match mode {
                    // open_project sets its own status on
                    // success (a plain "ready" or any load warnings) --
                    // only its Err case needs reporting here.
                    PickerMode::Open => {
                        self.request_open_project(dir);
                    }
                    PickerMode::ExportFolder => {
                        if let Some(dlg) = &mut self.export_dialog {
                            dlg.choices.folder = Some(dir);
                        }
                    }
                    PickerMode::SaveAs => {
                        self.queue_busy_job(BusyJob::SaveAs(
                            save_dir,
                            song_name,
                            samples_picked,
                            format_picked,
                        ));
                    }
                }
            }
            Some(PickerAction::Cancel) => self.cancel_folder_picker(ctx),
            None => {}
        }
    }

    /// The picker's Cancel, also how the app closes it.
    pub(crate) fn cancel_folder_picker(&mut self, ctx: &egui::Context) {
        if self.folder_picker.take().is_some() {
            forget_new_folder_dialog(ctx, &PICKER_BROWSER_ID);
            self.save.after_save_as = None;
        }
    }
}

/// Save As's name row: the song's name, with the extension the folder will carry after it.
/// True when Enter was pressed in the field.
fn draw_song_name_row(ui: &mut egui::Ui, name: &mut String) -> bool {
    ui.horizontal(|ui| {
        ui.label("Song name:");
        let field = crate::ui::widgets::flat_field(ui, |ui| ui.text_edit_singleline(name));
        ui.weak(crate::project::pieces::PROJECT_SUFFIX);
        field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
    })
    .inner
}

/// Save As's "Save as" row: a folder or one package file, the lit pill is the choice.
fn draw_format_row(ui: &mut egui::Ui, format: &mut crate::app_state::SaveFormat) {
    use crate::app_state::SaveFormat;
    option_row(ui, "Save as:", |ui| {
        // Added right to left: Package then Folder read left to right.
        for (option, label, hover) in [
            (
                SaveFormat::Folder,
                "Folder",
                texts::text("top_menu.save_folder"),
            ),
            (
                SaveFormat::Package,
                "Package",
                texts::text("top_menu.save_package"),
            ),
        ] {
            if crate::ui::widgets::pill_toggle(ui, label, *format == option)
                .on_hover_text(hover)
                .clicked()
            {
                *format = option;
            }
        }
    });
}

/// Save As's "Samples" row: the two choices as pills, the lit one is the choice.
fn draw_samples_row(ui: &mut egui::Ui, choice: &mut crate::project::SamplesChoice) {
    option_row(ui, "Samples:", |ui| {
        for option in crate::project::SamplesChoice::ALL.into_iter().rev() {
            let pill = crate::ui::widgets::pill_toggle(ui, option.label(), *choice == option)
                .on_hover_text(option.hover());
            if pill.clicked() {
                *choice = option;
            }
        }
    });
}

/// One option row of Save As: the label left, the pills (added right to left) at the right edge.
fn option_row(ui: &mut egui::Ui, label: &str, pills: impl FnOnce(&mut egui::Ui)) {
    const LABEL_WIDTH: f32 = 80.0;
    let right_w = ui.available_width() - LABEL_WIDTH - ui.spacing().item_spacing.x;
    let row_h = ui.spacing().interact_size.y;
    crate::ui::widgets::form_row(
        ui,
        LABEL_WIDTH,
        right_w,
        row_h,
        |ui| {
            ui.label(label);
        },
        pills,
    );
}

/// What the user did to the Status bar's notice this frame.
enum StatusEvent {
    None,
    /// Clicked the text.
    Dismissed,
    /// Clicked the notice's action pill.
    Acted(StatusAction),
}

/// The Status bar's notice: Info in the text colour, fading out; Warn and Error in their
/// palette colours, a Warn after the warning sign; an action as a pill before the text.
/// `fades`: a passing notice, whose Info needs the repaints of its fade.
fn draw_status_notice(
    ui: &mut egui::Ui,
    notice: &Notice,
    opacity: f32,
    fades: bool,
) -> StatusEvent {
    let palette = theme::palette();
    let color = match notice.severity {
        Severity::Info => ui.visuals().text_color(),
        Severity::Warn => palette.status_warn,
        Severity::Error => palette.status_error,
    };
    if fades && notice.severity == Severity::Info && notice.action.is_none() {
        // Nothing else repaints an idle window while the fade runs.
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(50));
    }
    // The pill first: the text takes what is left of the row and is cut short there, so a long
    // one cannot push its own pill off the row.
    let acted = notice
        .action
        .filter(|action| crate::ui::widgets::pill_button(ui, &action.label()).clicked());
    let text = match notice.severity {
        Severity::Warn => format!("{} {}", icons::WARNING, notice.text),
        Severity::Info | Severity::Error => notice.text.clone(),
    };
    let text = egui::RichText::new(text).color(color.gamma_multiply(opacity));
    // not a pill: status text
    let dismissed = ui
        .add(
            egui::Label::new(text)
                .truncate()
                .sense(egui::Sense::click()),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked();
    // The click removes the text, so a problem's goes where it can still be looked up or sent.
    if dismissed && notice.severity != Severity::Info {
        ui.ctx().copy_text(notice.text.clone());
    }
    match acted {
        Some(action) => StatusEvent::Acted(action),
        None if dismissed => StatusEvent::Dismissed,
        None => StatusEvent::None,
    }
}

/// A lost device's "Reassign" dropdown: the connected devices as selectable rows, as the Bus
/// window's source list draws its picks; the one picked this frame, if any.
fn reassign_dropdown(
    ui: &mut egui::Ui,
    index: u16,
    present: &[crate::midi::DeviceId],
) -> Option<crate::midi::DeviceId> {
    let opts = crate::ui::widgets::DropdownOpts::new("Reassign");
    let list = crate::ui::widgets::dropdown(ui, ("midi_reassign", index), opts, |ui| {
        if present.is_empty() {
            ui.weak("No connected device");
        }
        // not a pill: a selectable list row, as the Bus window's source rows
        present.iter().find(|to| {
            ui.add(egui::Button::selectable(false, to.short_label()))
                .clicked()
        })
    });
    list.response
        .on_hover_text(texts::text("top_menu.reassign"));
    list.inner.flatten().cloned()
}

/// What claims `device` in the device list: the track names.
fn claim_texts(tracks: &[crate::Track], device: &crate::midi::DeviceId) -> Vec<String> {
    tracks
        .iter()
        .flat_map(|t| {
            t.midi_claims
                .iter()
                .filter(|c| &c.device == device)
                .map(move |_| t.name.clone())
        })
        .collect()
}

/// The Play/Pause button's glyph and hover text: Pause while the song plays
/// (or counts in), Play while it is stopped or paused.
fn play_button_face(playing: bool) -> (icons::PaintedIcon, &'static str) {
    if playing {
        (icons::PaintedIcon::Pause, texts::text("transport.pause"))
    } else {
        (icons::PaintedIcon::Play, texts::text("transport.play"))
    }
}

/// The Play button's wait for an Ableton Link launch: the face fills from the left with the
/// bar's progress, under the icon.
fn paint_launch_fill(
    painter: &egui::Painter,
    rect: egui::Rect,
    progress: f32,
    accent: egui::Color32,
) {
    let mut filled = rect;
    filled.set_width(rect.width() * progress.clamp(0.0, 1.0));
    painter.rect_filled(
        filled,
        crate::ui::widgets::PILL_ROUNDING,
        accent.gamma_multiply(0.55),
    );
}

/// One transport toggle, its face painted by `icons::paint_icon`.
fn transport_button(
    ui: &mut egui::Ui,
    size: egui::Vec2,
    on: bool,
    icon: icons::PaintedIcon,
    on_fill: egui::Color32,
) -> egui::Response {
    daw_toggle_button_painted(ui, size, on, on_fill, |painter, rect, color| {
        icons::paint_icon(painter, rect, icon, color);
    })
}

/// One clock mode's row in the sync menu: a radio that switches to the
/// mode on its remembered port (disabled until one was picked), and a
/// submenu listing the ports to pick from.
fn sync_port_row(
    ui: &mut egui::Ui,
    label: &str,
    active: bool,
    remembered_port: Option<&DeviceId>,
    direction: Direction,
    make_choice: fn(DeviceId) -> SyncChoice,
    choice: &mut Option<SyncChoice>,
) {
    ui.horizontal(|ui| {
        let radio = ui
            .add_enabled(
                remembered_port.is_some(),
                egui::RadioButton::new(active, ""),
            )
            .on_hover_text(
                remembered_port.map_or(texts::text("top_menu.pick_port"), DeviceId::short_label),
            )
            .on_disabled_hover_text(texts::text("top_menu.pick_port"));
        if radio.clicked() {
            if let Some(port) = remembered_port {
                *choice = Some(make_choice(port.clone()));
            }
        }
        crate::ui::widgets::submenu(ui, label, |ui| {
            let ports =
                refreshed_on_open(ui, ui.id().with(label), || crate::midi::ports(direction));
            if ports.is_empty() {
                ui.weak("No MIDI ports found");
            }
            for (port, _) in ports {
                let selected = active && remembered_port == Some(&port);
                // not a pill: MIDI port submenu entry
                if ui.radio(selected, port.short_label()).clicked() {
                    *choice = Some(make_choice(port));
                }
            }
        });
    });
}

/// What a menu or submenu reads from outside, read once when it opens rather than on every
/// frame it stays open (a port listing opens an ALSA client, the versions a folder).
fn refreshed_on_open<T: Clone + Send + Sync + 'static>(
    ui: &egui::Ui,
    id: egui::Id,
    read: impl FnOnce() -> T,
) -> T {
    let frame = ui.ctx().cumulative_pass_nr();
    let cached: Option<(u64, T)> = ui.data(|d| d.get_temp(id));
    let value = match cached {
        Some((seen, value)) if !submenu_just_opened(Some(seen), frame) => value,
        _ => read(),
    };
    ui.data_mut(|d| d.insert_temp(id, (frame, value.clone())));
    value
}

/// One flat entry of the tempo menu; whether it was clicked.
fn tempo_menu_entry(ui: &mut egui::Ui, label: &str) -> bool {
    // not a pill: tempo menu entry
    ui.button(label).clicked()
}

/// Whether a submenu last drawn on frame `last_seen` (`None`: never) is
/// newly open on `frame`: it wasn't drawn on the frame before.
fn submenu_just_opened(last_seen: Option<u64>, frame: u64) -> bool {
    last_seen.is_none_or(|seen| seen + 1 < frame)
}

/// The tempo as the field shows it at rest: always one decimal, so the width holds still.
fn tempo_field_text(bpm: f32) -> String {
    // Halves round up (120.25 -> 120.3); `{:.1}` alone ties to even.
    format!("{:.1}", (bpm * 10.0).round() / 10.0) // not song time: display rounding
}

/// One width for the tempo field, measured from the widest text it can show.
fn tempo_field_width(ui: &egui::Ui) -> f32 {
    let widest = format!("{} BPM", tempo_field_text(*crate::time::TEMPO_RANGE.end()));
    let font = egui::TextStyle::Button.resolve(ui.style());
    let color = ui.visuals().text_color();
    let text = ui.fonts_mut(|f| f.layout_no_wrap(widest, font, color).size().x);
    // egui rounds a widget's padding to whole points (`Margin` is an i8).
    text + 2.0 * ui.spacing().button_padding.x.round()
}

#[cfg(test)]
mod midi_devices_tests;

#[cfg(test)]
mod popup_rule_tests;

#[cfg(test)]
mod save_as_picker_tests;

#[cfg(test)]
mod view_setting_tests;

#[cfg(test)]
mod sync_menu_tests;

#[cfg(test)]
mod transport_button_glyph_tests;

#[cfg(test)]
mod audio_settings_popup_tests;

impl SlimphonicApp {
    /// Whether closing now would lose work: a saved project with changes
    /// since its last save, or a never-saved session holding anything (but not a shipped
    /// song nobody changed).
    pub(crate) fn has_unsaved_work(&self) -> bool {
        match self.save.home.saved() {
            // A piece a save left unwritten is a change that is not on disk.
            Some(_) => self.differs_from_saved() || !self.save.locks.diverged.is_empty(),
            None => {
                !self.is_untouched() && (!self.tracks.is_empty() || !self.midi_library.is_empty())
            }
        }
    }

    /// A project that couldn't be opened: said in the status bar and in a
    /// dialog that stays until dismissed, since the open project simply
    /// stays as it was and nothing else would show that anything happened.
    pub(crate) fn report_open_failure(&mut self, name: &str, reason: String) {
        let message = format!("Couldn't open \"{name}\": {reason}");
        self.status.error(message.clone());
        self.dialogs.open_failure = Some(message);
    }

    /// The dialog `report_open_failure` raises; once per frame from
    /// `update()`.
    pub(crate) fn draw_open_failure(&mut self, ctx: &egui::Context) {
        let Some(message) = &self.dialogs.open_failure else {
            return;
        };
        if crate::ui::confirm_modal(ctx, "Project not opened", message, &["OK"], 0).is_some() {
            self.dialogs.open_failure = None;
        }
    }

    /// After a tempo edit moved sample clips (their length in seconds kept, so in beats
    /// changed): "Restretch" gives each the ratio that keeps its length in beats, within
    /// the tempo edit's undo step; "Leave" keeps them as they are.
    pub(crate) fn draw_tempo_restretch_dialog(&mut self, ctx: &egui::Context) {
        let Some((old, new)) = self.pending_tempo_restretch else {
            return;
        };
        let count = self.clips_a_tempo_change_moves();
        if count == 0 {
            self.pending_tempo_restretch = None;
            return;
        }
        let message = format!(
            "The tempo changed from {old:.2} to {new:.2} BPM. Restretch {count} sample \
             clip(s) so they keep their length in beats, or leave them as they are (longer \
             or shorter on the grid)?"
        );
        let Some(answer) =
            crate::ui::confirm_modal(ctx, "Tempo changed", &message, &["Restretch", "Leave"], 1)
        else {
            return;
        };
        self.pending_tempo_restretch = None;
        if answer == 0 {
            // Part of the tempo edit's step: one undo takes both back.
            let moved = self.within_last_undo_step(|app| app.restretch_sample_clips(old, new));
            self.status.info(format!(
                "Restretched {moved} sample clip(s) to the new tempo"
            ));
        }
    }

    /// The swing knob beside the time signature, unlabelled (Bram, 2026-10-31: nothing more
    /// yet): 50 % straight to 75 %, every MIDI note's second sixteenth of a pair played
    /// later (`swing.rs`). One undo step per gesture, as the meter.
    fn draw_swing_knob(&mut self, ui: &mut egui::Ui) {
        let before = self.song_settings();
        let held = self.edit_refusal(PieceName::Song);
        let id = egui::Id::new("swing_knob");
        let mut amount = self.swing.amount;
        let response = held_scope(ui, held.as_deref(), PieceName::Song, |ui| {
            crate::ui::widgets::knob_ui(
                ui,
                id,
                &mut amount,
                crate::swing::SWING_MIN,
                crate::swing::SWING_MAX,
                crate::ui::widgets::KnobSize::S,
                crate::swing::SWING_MIN,
                crate::ui::widgets::KnobFormat::Raw {
                    decimals: 0,
                    suffix: " %",
                },
                None,
                None,
            )
        });
        if held.is_none() {
            if let Some(edge) = crate::ui::widgets::knob_gesture_edge(ui, id, &response) {
                self.push_song_step(edge, before);
            }
            if let Some(swing) = self.swing.with_amount(amount) {
                self.swing = swing;
            }
        }
        response.on_hover_text(texts::fill(
            "top_menu.swing",
            &[("percent", &format!("{:.0}", self.swing.amount))],
        ));
    }

    /// Closing the main window with unsaved work: a song saved to a folder is written and left
    /// unasked (`leave_saved_song`); a package or a never-saved one asks first (`leave_question`):
    /// Save and Quit (a never-saved one goes through Save As and quits once that has saved),
    /// Quit without saving, or Cancel. Once per frame from `update()`.
    pub(crate) fn handle_quit_request(&mut self, ctx: &egui::Context) {
        if self.smoke.is_some() {
            return;
        }
        if ctx.input(|i| i.viewport().close_requested()) && !self.save.quit_allowed {
            // A take being recorded is placed and saved only while the app runs: no quit
            // until it stops.
            if let Some(reason) = self.recording_blocks_reason() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.status.error(reason);
                return;
            }
            if self.has_unsaved_work() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                if self.leave_saved_song(AfterSave::Quit) {
                    return;
                }
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                self.dialogs.quit_dialog_open = true;
            }
        }
        if !self.dialogs.quit_dialog_open {
            return;
        }
        let (message, buttons) = self.leave_question("quit");
        let Some(answer) = crate::ui::confirm_modal(
            ctx,
            "Quit Slimphonic",
            &message,
            &buttons,
            buttons.len() - 1,
        ) else {
            return;
        };
        self.dialogs.quit_dialog_open = false;
        self.answer_quit_question(ctx, answer);
    }

    pub(crate) fn answer_quit_question(&mut self, ctx: &egui::Context, answer: usize) {
        if let Some(reason) = self.recording_blocks_reason() {
            self.status.error(reason);
            return;
        }
        // An export's temporary take tracks must not reach the saved project.
        if (answer == 0 || (self.save.home.is_unsaved() && answer == 1)) && !self.abandon_export() {
            self.status.error(EXPORT_STOPPING);
            return;
        }
        match (self.save.home.is_unsaved(), answer) {
            (false, 0) => self.queue_busy_job(BusyJob::Save(AfterSave::Quit)),
            (true, 0) => {
                self.file_save_as();
                self.save.after_save_as = Some(AfterSave::Quit);
                self.status
                    .warn("Choose where to save the project; Slimphonic quits after.");
            }
            (true, 1) => {
                self.discard_unsaved_home();
                self.quit_now(ctx);
            }
            (false, 1) if self.save.home.package().is_some() => {
                self.save.dont_save = true;
                self.quit_now(ctx);
            }
            _ => {}
        }
    }

    /// Leaving a song saved to a folder asks nothing: what is unsaved is written first (the
    /// same save as Ctrl+S), then `then` follows; a read-only song cannot write
    /// and just leaves. False for any other home, which asks (`leave_question`).
    fn leave_saved_song(&mut self, then: AfterSave) -> bool {
        if !matches!(self.save.home, ProjectHome::Saved(_)) {
            return false;
        }
        if !self.abandon_export() {
            self.status.error(EXPORT_STOPPING);
        } else if self.save.read_only.is_some() {
            self.run_busy(move |app, ctx| app.finish_leaving(ctx, then));
        } else {
            self.queue_busy_job(BusyJob::Save(then));
        }
        true
    }

    /// The question before a package or a never-saved project is left (quit, New, Open): Save
    /// (a package's pack, or Save As) and the button that drops the changes. Returns the message
    /// and the buttons, the last being Cancel.
    fn leave_question(&self, verb: &str) -> (String, Vec<&'static str>) {
        let (save, drop) = if verb == "quit" {
            ("Save and Quit", "Quit without saving")
        } else {
            ("Save and continue", "Continue without saving")
        };
        (
            "There are still unsaved changes.".to_string(),
            vec![save, drop, "Cancel"],
        )
    }

    /// Open asks the same question as New before it replaces a package or a never-saved
    /// project; with nothing to lose it opens at once, and a saved song is written first.
    pub(crate) fn request_open_project(&mut self, dir: PathBuf) {
        if self.has_unsaved_work() {
            if !self.leave_saved_song(AfterSave::Open(dir.clone())) {
                self.dialogs.open_question = Some(dir);
            }
        } else {
            self.queue_busy_job(BusyJob::OpenProject(dir));
        }
    }

    /// `open_path` with a failure on the Status bar; whether it opened.
    pub(crate) fn open_project_reporting(&mut self, dir: PathBuf) -> bool {
        let name = crate::project::pieces::shown_folder_name(&dir);
        let opened = self.open_path(dir);
        let ok = opened.is_ok();
        if let Err(e) = opened {
            self.report_open_failure(&name, e);
        }
        ok
    }

    /// The dialog `request_open_project` raises; once per frame from `update()`.
    pub(crate) fn draw_open_question(&mut self, ctx: &egui::Context) {
        if self.dialogs.open_question.is_none() {
            return;
        }
        let (message, mut buttons) = self.leave_question("close");
        // Save As is not offered here: Cancel keeps the project.
        if self.save.home.is_unsaved() {
            buttons.retain(|b| !b.starts_with("Save"));
        }
        let Some(answer) =
            crate::ui::confirm_modal(ctx, "Open project", &message, &buttons, buttons.len() - 1)
        else {
            return;
        };
        let Some(dir) = self.dialogs.open_question.take() else {
            return;
        };
        self.answer_open_question(answer, dir);
    }

    pub(crate) fn answer_open_question(&mut self, answer: usize, dir: PathBuf) {
        if answer == 1 && self.save.home.package().is_some() {
            return self.answer_open_dont_save(dir);
        }
        if answer != 0 {
            return;
        }
        if self.save.home.is_unsaved() {
            // Discarded only once the other song is open: a failed open leaves this one on screen.
            self.run_busy(move |app, _| {
                let left = app.save.home.dir().to_path_buf();
                let left_id = app.save.project_id;
                // Asked here: a job that ran before this one may have saved the song.
                let unsaved = app.save.home.is_unsaved();
                if app.open_project_reporting(dir) && unsaved && app.save.home.dir() != left {
                    crate::project::pieces::forget_machine(&left, left_id);
                    let _ = std::fs::remove_dir_all(left);
                }
            });
        } else {
            self.queue_busy_job(BusyJob::Save(AfterSave::Open(dir)));
        }
    }

    /// "Continue without saving" at the Open question of a package: the open that follows deletes the
    /// working folder though the package is behind it.
    fn answer_open_dont_save(&mut self, dir: PathBuf) {
        self.save.dont_save = true;
        self.queue_busy_job(BusyJob::OpenProject(dir));
    }

    /// File > New with unsaved work asks first (`leave_question`): Save and continue (a never-saved
    /// one goes through Save As), Continue without
    /// saving (drops the changes), or Cancel. The new project starts once a Save As saves. Once per frame from `update()`.
    pub(crate) fn draw_new_project_question(&mut self, ctx: &egui::Context) {
        if !self.dialogs.new_project_dialog_open {
            return;
        }
        let (message, buttons) = self.leave_question("close");
        let Some(answer) =
            crate::ui::confirm_modal(ctx, "New project", &message, &buttons, buttons.len() - 1)
        else {
            return;
        };
        self.dialogs.new_project_dialog_open = false;
        self.answer_new_project_question(answer);
    }

    pub(crate) fn answer_new_project_question(&mut self, answer: usize) {
        // With Record armed, a count-in or an external clock can start a take under the question.
        if let Some(reason) = self.recording_blocks_reason() {
            self.status.error(reason);
            return;
        }
        match (self.save.home.is_unsaved(), answer) {
            (false, 0) => self.queue_busy_job(BusyJob::Save(AfterSave::NewProject)),
            (true, 0) => {
                self.file_save_as();
                self.save.after_save_as = Some(AfterSave::NewProject);
                self.status
                    .warn("Choose where to save the project; the new project starts after.");
            }
            (true, 1) => {
                self.discard_unsaved_home();
                self.start_blank_project();
            }
            (false, 1) if self.save.home.package().is_some() => {
                self.save.dont_save = true;
                self.start_blank_project();
            }
            _ => {}
        }
    }

    /// Closes the main window, past the unsaved-work question.
    pub(crate) fn quit_now(&mut self, ctx: &egui::Context) {
        if let Some(reason) = self.recording_blocks_reason() {
            self.status.error(reason);
            return;
        }
        self.save.quit_allowed = true;
        self.leave_presence();
        self.remove_session_marker();
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }
}

#[cfg(test)]
mod quit_tests;

#[cfg(test)]
mod cpu_popup_tests;

#[cfg(test)]
mod dropout_summary_tests;

#[cfg(test)]
mod overdub_label_tests;

#[cfg(test)]
mod workers_text_tests;

#[cfg(test)]
mod tempo_field_tests;

#[cfg(test)]
mod stream_change_tests;

#[cfg(test)]
mod status_bar_tests;

#[cfg(test)]
mod folder_picker_escape_tests;
