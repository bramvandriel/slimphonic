//! The top bar (transport, tempo, time signature, grid, buffer size, MIDI
//! port), the slim feedback row beneath it, and the New/Open folder-picker
//! window those buttons launch.

use super::links_ui::{draw_link_readout, draw_links_dialog, link_readout};
use super::play_helpers_ui::draw_play_helpers;
use super::widgets::popup_title;
use crate::app_state::{AfterSave, BusyJob, Notice, Severity, StatusAction};
use crate::edit_history::GestureEdge;
use crate::ui::icons;
use crate::ui::widgets::MenuUntilClosedExt;
use std::path::PathBuf;

use eframe::egui;

use super::file_browser::{draw_folder_browser, FolderPick};
use super::widgets::{
    daw_toggle_button_painted, dialog_popup_with, dialog_viewport, scale_keyboard_picker_button,
    vu_light_ui, KnobSize,
};
use crate::midi::{DeviceId, Direction};
use crate::midi_sync::{self, SyncChoice, SyncMode};
use crate::settings::StoredId;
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
    new_folder_name: String,
    /// Open only: the highlighted project folder in the list.
    selected: Option<PathBuf>,
    /// Save As only: the Samples row's choice, starting as the project's own.
    samples: crate::project::SamplesChoice,
    /// Save As only: a folder or one package file; a folder until the user chooses.
    format: crate::app_state::SaveFormat,
    /// Save As only: the song's name, which the app turns into `<name>.slimphonic` inside
    /// `current_dir`. Not the browser's "New folder" field, which makes an ordinary folder.
    song_name: String,
}

impl FolderPicker {
    /// Starts where the current project lives (its parent folder), else
    /// in the working directory.
    fn new(
        mode: PickerMode,
        project_dir: Option<&std::path::Path>,
        samples: crate::project::SamplesChoice,
        song_name: &str,
    ) -> Self {
        let current_dir = project_dir
            .and_then(|d| d.parent())
            .map(|d| d.to_path_buf())
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."));
        Self {
            mode,
            current_dir,
            new_folder_name: String::new(),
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
            new_folder_name: String::new(),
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

/// The Audio Settings popup's area id.
const AUDIO_SETTINGS_POPUP: &str = "audio_settings_popup";

const THREADS_HOVER: &str = "Auto: tracks that don't depend on each other render on several \
    cores when one core wouldn't keep up. The output is identical; at least one core stays free.";

/// The Audio popup's Output row: what "Reconnect audio" does per backend.
const RECONNECT_HOVER: &str = "Sound stopped reaching the speakers (after a suspend or an output device change)? Under JACK this links Slimphonic's outputs to the playback device again; it also does that by itself within a second of noticing. On ALSA it reopens the output.";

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

const BACKEND_HOVER: &str = "The audio API. Applied at once and kept for the next start; SLIMPHONIC_BACKEND=auto|jack|cpal overrides the saved choice. ALSA is the cpal path (PipeWire's ALSA layer on a modern desktop).";

/// The Backend row's dropdown showing `label`; the option clicked, if it is not `current`.
fn backend_dropdown(
    ui: &mut egui::Ui,
    label: &str,
    current: crate::settings::BackendSetting,
) -> Option<crate::settings::BackendSetting> {
    let mut choice = None;
    crate::ui::widgets::dropdown(
        ui,
        "settings_backend_combo",
        crate::ui::widgets::DropdownOpts::new(label.to_string()).width(150.0),
        |ui| {
            for &option in <crate::settings::BackendSetting as StoredId>::ALL {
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
    let auto = policy == BackendPolicy::Auto;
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

const WORKERS_SHORT_HOVER: &str = "RealtimeKit refused some workers. The mixer renders only on \
    real-time workers, so fewer cores share the work and a heavy song overruns sooner.";

/// One width for the Top menu's dialog buttons (Audio, Controls, MIDI, Links): the widest of
/// their labels, so they line up and the MIDI button's note readout never shifts the row.
pub(crate) fn top_menu_button_width(ui: &egui::Ui) -> f32 {
    ["Audio", "Controls", "MIDI", "Links"]
        .iter()
        .map(|label| crate::ui::widgets::pill_width(ui, label))
        .fold(0.0, f32::max)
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
        if crate::ui::widgets::take_knob_link_request(ctx) {
            self.link_pending_pair(None);
        }
        egui::Panel::top("top_bar")
            .frame(top_bar_frame)
            .show_inside(ui, |ui| {
                ui.horizontal(|ui| {
                    self.draw_file_menu(ui);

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
                        && self.export_dialog.is_none()
                        && !self.freeze.is_running()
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
                        ui.ctx().request_repaint();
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
                    .on_hover_text(
                        "Stop: back to the start position (a second Stop: to the \
                             song start) and silences every instrument and effect \
                             (all notes off)",
                    )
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
                    .on_hover_text(
                        "Record on armed tracks (Arm with DAW) whenever the transport plays",
                    )
                    .clicked()
                    {
                        self.toggle_record_button();
                    }
                    if crate::app_midi_record::overdub_label_shown(
                        self.takes.midi_take_running(),
                        self.song_loop.active().is_some(),
                        !self.takes.active_takes.is_empty(),
                    ) {
                        ui.weak("Overdub")
                            .on_hover_text("Each loop pass adds to the same clip");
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
                        .on_hover_text("Metronome click while the transport plays")
                        .clicked()
                    {
                        self.metronome_enabled = !self.metronome_enabled;
                    }

                    ui.separator();

                    self.draw_tempo_field(ui);

                    let time_sig_label = format!("{}/{}", self.time_sig_num, self.time_sig_den);
                    let meter_before = self.time_sig();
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
                                {
                                    if !is_selected {
                                        let before = self.song_settings();
                                        self.push_song_step(GestureEdge::Instant, before);
                                    }
                                    self.time_sig_num = num;
                                    self.time_sig_den = den;
                                }
                            }
                        },
                    );
                    // A generator bakes the bar length into its notes.
                    if self.time_sig() != meter_before {
                        self.rerender_generators();
                    }
                    self.draw_swing_knob(ui);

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
                    snap.on_hover_text(format!(
                        "Snap new clips to the grid ({})",
                        super::timeline::SNAP_SHORTCUT_LABEL
                    ));

                    ui.separator();

                    self.draw_audio_settings_button(ui);
                    self.draw_controls_button(ui);

                    ui.separator();

                    self.draw_cpu_button(ui);

                    ui.separator();

                    self.draw_midi_devices_button(ui);
                    self.draw_links_button(ui, &links_view, &mut link_action);

                    ui.separator();

                    // Computer keyboard as a scale-locked MIDI keyboard
                    // (`plans/20260923.ComputerKeyboardAsMidi.md`); the
                    // actual key handling lives in
                    // `SlimphonicApp::update()`, next to the app-level
                    // undo/redo block -- this is only the toggle and
                    // the root/scale picker.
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
                    keys.on_hover_text(
                        "Play the selected track from the computer keyboard \
                             (QWERTYUIOP / ASDFGHJKL / ZXCVBNM, one octave per row)",
                    );
                    let mut layout = self.keyboard_layout();
                    scale_keyboard_picker_button(ui, &mut layout);
                    self.set_keyboard_layout(layout);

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
                            if let Some(notice) = self.status.notice().cloned() {
                                match draw_status_notice(ui, &notice, self.status.opacity(&notice))
                                {
                                    StatusEvent::None => {}
                                    StatusEvent::Dismissed => self.status.clear(),
                                    StatusEvent::Acted(action) => {
                                        self.status.clear();
                                        self.apply_status_action(action);
                                    }
                                }
                            } else if let Some(payload) = &self.dragging {
                                let what = match payload {
                                    DragPayload::Wav(wav) => wav
                                        .file_name()
                                        .unwrap_or_default()
                                        .to_string_lossy()
                                        .to_string(),
                                    DragPayload::Instance {
                                        kind: crate::ClipKind::Midi,
                                        ..
                                    }
                                    | DragPayload::MidiFromLibrary(_)
                                    | DragPayload::MidiFile(_)
                                    | DragPayload::NewGenerator(_) => {
                                        self.dragged_midi_name(payload)
                                    }
                                    DragPayload::Instance {
                                        kind: crate::ClipKind::Sample,
                                        ..
                                    } => "sample clip".to_string(),
                                    DragPayload::Instance {
                                        kind: crate::ClipKind::Automation,
                                        ..
                                    }
                                    | DragPayload::AutomationFromLibrary(_)
                                    | DragPayload::NewLfoMacher => {
                                        self.dragged_automation_name(payload)
                                    }
                                    DragPayload::Plugin(plugin) => {
                                        plugin.display_name().to_string()
                                    }
                                    DragPayload::EffectSlot { name, .. } => name.clone(),
                                    DragPayload::RouteConnection { .. } => "connection".to_string(),
                                    DragPayload::TrackReorder { .. } => "track".to_string(),
                                };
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
    }

    /// The File menu's actions, shared with the fixed keys (`app_keys.rs`).
    /// New: a clean unsaved project at once, after the unsaved-work question.
    pub(crate) fn file_new(&mut self) {
        if let Some(reason) = self.recording_blocks_reason() {
            self.status.error(reason);
        } else if self.has_unsaved_work() {
            self.dialogs.new_project_dialog_open = true;
        } else {
            self.start_blank_project();
        }
    }

    pub(crate) fn start_blank_project(&mut self) {
        let leaving = self.working_to_leave();
        self.reset_to_blank_project();
        self.remove_working_folder(leaving);
        self.status.info("New project.");
    }

    pub(crate) fn file_open(&mut self) {
        self.folder_picker = Some(FolderPicker::new(
            PickerMode::Open,
            self.save.home.saved(),
            self.save.samples,
            "",
        ));
    }

    /// Save; a never-saved project chooses where first, then saves.
    pub(crate) fn file_save(&mut self) {
        if !self.save.home.is_unsaved() {
            self.queue_busy_job(BusyJob::Save(AfterSave::Nothing));
        } else {
            self.file_save_as();
        }
    }

    /// A save that worked: its load-safety issues as a Warn, else "Project saved.".
    pub(crate) fn post_save_result(&mut self, issues: Option<String>) {
        let outside = match self.save.left_outside {
            0 => None,
            1 => Some(format!("1 sample stays {OUTSIDE_NOTE}")),
            n => Some(format!("{n} samples stay {OUTSIDE_NOTE}")),
        };
        match (issues, outside) {
            (Some(issues), Some(outside)) => self.status.warn(format!("{issues} {outside}")),
            (Some(issues), None) => self.status.warn(issues),
            (None, Some(outside)) => self.status.info(outside),
            (None, None) => self.status.info("Project saved."),
        }
    }

    pub(crate) fn file_save_as(&mut self) {
        self.folder_picker = Some(FolderPicker::new(
            PickerMode::SaveAs,
            self.save.home.saved(),
            self.save.samples,
            &self.project_name,
        ));
    }

    /// The "File" dropdown: New/Open/Save/Export (a placeholder), then
    /// the "Recent" list. Open and Save As use `FolderPicker`.
    fn draw_file_menu(&mut self, ui: &mut egui::Ui) {
        let button = crate::ui::widgets::pill_button(ui, "File");
        let id = ui.make_persistent_id("file_menu_popup");
        if button.clicked() {
            egui::Popup::toggle_id(ui.ctx(), id);
        }
        if !egui::Popup::is_id_open(ui.ctx(), id) {
            ui.data_mut(|d| d.remove_temp::<bool>(egui::Id::new("file_menu_has_versions")));
        }
        crate::ui::widgets::popup_below(
            id,
            &button,
            egui::PopupCloseBehavior::CloseOnClick,
            |ui| {
                crate::ui::widgets::apply_menu_style(ui.style_mut());
                ui.set_min_width(180.0);
                self.file_menu_entries(ui);
            },
        );
    }

    /// File > Save As…, greyed with the reason on hover while a take records.
    pub(crate) fn save_as_menu_item(&self, ui: &mut egui::Ui) -> egui::Response {
        let blocked = self.recording_blocks_reason();
        // not a pill: menu entry
        let item = egui::Button::new("Save As…").shortcut_text("Ctrl+Shift+S");
        let response = ui.add_enabled(blocked.is_none(), item);
        match blocked {
            Some(reason) => response.on_disabled_hover_text(reason),
            None => response,
        }
    }

    /// The File menu's entries.
    fn file_menu_entries(&mut self, ui: &mut egui::Ui) {
        {
            // not a pill: menu entry
            let shortcut = |text: &str| egui::Button::new(text);
            if ui.add(shortcut("New").shortcut_text("Ctrl+N")).clicked() {
                self.file_new();
                ui.close();
            }
            if ui.add(shortcut("Open…").shortcut_text("Ctrl+O")).clicked() {
                self.file_open();
                ui.close();
            }
            if ui.add(shortcut("Save").shortcut_text("Ctrl+S")).clicked() {
                self.file_save();
                ui.close();
            }
            if self.save_as_menu_item(ui).clicked() {
                self.file_save_as();
                ui.close();
            }
            let saved = !self.save.home.is_unsaved();
            // not a pill: menu entry
            let collect = ui
                .add_enabled(saved, egui::Button::new("Collect samples"))
                .on_hover_text(if saved {
                    crate::project::SamplesChoice::Collect.hover()
                } else {
                    "Save the project first"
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
                .on_hover_text("Render the song to audio files (Ctrl+Shift+E)");
            let export = match blocked {
                Some(reason) => export.on_disabled_hover_text(reason),
                None => export,
            };
            if export.clicked() {
                self.open_export_dialog();
                ui.close();
            }

            // Read when the menu opens, not on every frame it stays open.
            let has_versions_id = egui::Id::new("file_menu_has_versions");
            let has_versions = match ui.data(|d| d.get_temp::<bool>(has_versions_id)) {
                Some(known) => known,
                None => {
                    let found = !self.list_versions().is_empty();
                    ui.data_mut(|d| d.insert_temp(has_versions_id, found));
                    found
                }
            };
            // not a pill: menu entry
            let revert = ui.add_enabled(has_versions, egui::Button::new("Revert to…"));
            let revert = if has_versions {
                revert
            } else {
                revert.on_disabled_hover_text("No versions yet")
            };
            if revert.clicked() {
                self.dialogs.revert_open = true;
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

    /// The "Audio" button and its Sample Rate / Buffer popup. Not
    /// `popup_below`/`menu_button`: both share `Memory::popup`'s
    /// single "open popup" slot, and the nested `ComboBox`es use the same
    /// slot, so clicking either evicted this panel immediately (reported
    /// twice, confirmed with a standalone repro; `PopupCloseBehavior`
    /// can't fix it). This panel keeps its own bool
    /// (`audio_settings_popup_open`), draws a bare `Area`, and dismisses
    /// by hand: Escape, or a click outside both the button and last
    /// frame's panel rect.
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
            let (at_playhead, editing) = (self.tempo_field_value(), self.tempo_row.field_editing);
            let mut start = self.tempo_bpm;
            let width = tempo_field_width(ui);
            let response = crate::ui::widgets::flat_field(ui, |ui| {
                ui.spacing_mut().interact_size.x = width;
                // The text being edited keeps every decimal, so committing it unchanged
                // writes the stored tempo back as it was; at rest one decimal is shown.
                // The id read before the memory closure: nothing of `ui` or `ctx` inside it.
                let field_id = ui.next_auto_id();
                let focused = ui.memory(|m| m.has_focus(field_id));
                ui.add(
                    crate::ui::widgets::DragField::new(&mut start)
                        .speed(0.5)
                        .range(crate::time::TEMPO_RANGE)
                        .custom_formatter(move |v, _| {
                            if focused || editing {
                                crate::app_tempo_menu::trimmed_bpm(v as f32)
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
            self.tempo_row.field_editing = response.has_focus() || response.dragged();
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

    /// The BPM field's right-click menu: Internal, or follow/send MIDI
    /// clock on a port (radio-style; a mode's own radio reuses its last
    /// port, its submenu picks one).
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
        let response = ui
            .checkbox(&mut self.declick_clip_edges, "Declick clip edges") // not a pill: Play menu entry
            .on_hover_text(
                "A 3 ms fade at every sample clip's edge, so a cut never clicks. \
                 Turn off for drum slices that start on a transient.",
            );
        if response.changed() {
            self.push_song_step(GestureEdge::Instant, before);
        }
    }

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
            ui.weak(format!("{percent:+.0} % of a 16th")).on_hover_text(
                "The same amount as a share of a sixteenth note at the current tempo.",
            );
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
            "Link the last tweaked parameter to the hardware knob (Ctrl+L), \
             and manage every link"
        } else {
            "Manage controller links; move a parameter and a hardware knob \
             to link them (Ctrl+L)"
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
            "MIDI input devices"
        } else {
            "MIDI: no devices"
        });
        if button.clicked() {
            self.dialogs.midi_devices_popup_open = !self.dialogs.midi_devices_popup_open;
        }
        let mut open = self.dialogs.midi_devices_popup_open;
        let id = egui::Id::new("midi_devices_popup");
        let play_helpers = self.play_helpers_view();
        let mut play_action = None;
        dialog_popup_with(ui, id, &mut open, &button, 260.0, |ui| {
            *ui.style_mut() = (*ui.ctx().global_style()).clone();
            popup_title(ui, "MIDI Devices");
            // Collected first: the checkbox needs `&mut self.midi`.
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
            let reassign_key = egui::Id::new("midi_reassign_from");
            let mut toggled = None;
            let mut mpe_toggled = None;
            let mut reassign = None;
            for (index, device, enabled, present, mpe) in rows {
                let id = device.as_str();
                ui.horizontal(|ui| {
                    if super::widgets::pill_toggle(ui, "On", enabled).clicked() {
                        toggled = Some((index, !enabled));
                    }
                    if super::widgets::pill_toggle(ui, "MPE", mpe)
                        .on_hover_text(
                            "Per-note pitch bend, pressure and slide from an MPE controller",
                        )
                        .clicked()
                    {
                        mpe_toggled = Some((index, !mpe));
                    }
                    let label = if present {
                        egui::RichText::new(id)
                    } else {
                        egui::RichText::new(format!("{id} (not connected)")).weak()
                    };
                    ui.label(label);
                    if let Some(error) = self.midi.connect_error(index) {
                        ui.colored_label(theme::palette().status_error, "failed")
                            .on_hover_text(error);
                    }
                    if let Some((_, _, note)) = activity.iter().find(|(i, _, _)| *i == index) {
                        ui.monospace(note);
                    }
                });
                for text in claim_texts(&self.tracks, &device) {
                    ui.horizontal(|ui| {
                        ui.add_space(24.0);
                        let text = egui::RichText::new(format!("{} {text}", icons::LEADS_TO));
                        ui.label(if present { text } else { text.weak() });
                    });
                }
                if !present {
                    let open = ui.data(|d| d.get_temp::<crate::midi::DeviceId>(reassign_key))
                        == Some(device.clone());
                    ui.horizontal(|ui| {
                        ui.add_space(24.0);
                        let button = ui
                            .selectable_label(open, "Reassign…")
                            .on_hover_text("Move this device's claims to a connected device");
                        if button.clicked() {
                            ui.data_mut(|d| {
                                if open {
                                    d.remove::<crate::midi::DeviceId>(reassign_key);
                                } else {
                                    d.insert_temp(reassign_key, device.clone());
                                }
                            });
                        }
                    });
                    if open {
                        if present_ids.is_empty() {
                            ui.horizontal(|ui| {
                                ui.add_space(24.0);
                                ui.weak("No connected device");
                            });
                        }
                        for to in &present_ids {
                            ui.horizontal(|ui| {
                                ui.add_space(24.0);
                                if super::widgets::pill_button(
                                    ui,
                                    &format!("to {}", to.short_label()),
                                )
                                .clicked()
                                {
                                    reassign = Some((device.clone(), to.clone()));
                                }
                            });
                        }
                    }
                }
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
                ui.data_mut(|d| d.remove::<crate::midi::DeviceId>(reassign_key));
                self.reassign_midi_device(&from, &to);
            }
            ui.separator();
            ui.weak(
                "Devices connect by themselves; claim one on a track from its instrument window",
            );
            ui.separator();
            play_action = draw_play_helpers(ui, &play_helpers);
        });
        self.dialogs.midi_devices_popup_open = open;
        if let Some(action) = play_action {
            self.apply_play_helpers_action(action);
        }
    }

    fn draw_audio_settings_button(&mut self, ui: &mut egui::Ui) {
        let width = top_menu_button_width(ui);
        let button = crate::ui::widgets::pill(
            ui,
            "Audio",
            Some(width),
            false,
            theme::palette().daw_accent,
            true,
        )
        .on_hover_text("Sample rate and buffer size");
        if button.clicked() {
            self.dialogs.audio_settings_popup_open = !self.dialogs.audio_settings_popup_open;
        }
        let mut open = self.dialogs.audio_settings_popup_open;
        let id = egui::Id::new(AUDIO_SETTINGS_POPUP);
        dialog_popup_with(ui, id, &mut open, &button, 220.0, |ui| {
            // The plain theme, not the popup's menu look: these are combos
            // and labels, not menu entries.
            *ui.style_mut() = (*ui.ctx().global_style()).clone();
            ui.with_layout(egui::Layout::top_down_justified(egui::Align::LEFT), |ui| {
            ui.set_min_width(220.0);
            popup_title(ui, "Audio Settings");

            egui::Grid::new("audio_settings_grid").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                // The rate is auto-picked at startup (see
                // `pick_target_sample_rate`); this is the one user override.
                ui.label("Sample Rate").on_hover_text("Output sample rate — changing this rebuilds the audio stream");
                let sr_label = self.audio.as_ref().map(|a| format!("{}", a.sample_rate)).unwrap_or_else(|| "—".to_string());
                let take_running = self.takes.take_running();
                let stream_change_blocked = stream_change_blocked_reason(take_running, true);
                if self.audio.as_ref().is_some_and(|a| a.sample_rate_is_fixed()) {
                    ui.label(sr_label).on_hover_text("The audio server sets the rate");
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
                ui.label("Buffer").on_hover_text("Audio callback size — raise this if plugins cause crackling/underruns. Under JACK a choice is a request to the server: it sets PipeWire's quantum for every app while Slimphonic runs.");
                // "Default" shows the size it resolved to.
                let running = self.audio.as_ref().and_then(|a| a.observed_buffer_frames());
                let buffer_label = buffer_label(self.buffer_size_frames, running);
                crate::ui::widgets::dropdown(ui, "settings_buffer_size_combo", crate::ui::widgets::DropdownOpts::new(buffer_label).width(90.0), |ui| {
                    for option in BUFFER_SIZE_OPTIONS {
                        let label = match option {
                            Some(n) => format!("{n}"),
                            None => "Default".to_string(),
                        };
                        if ui.selectable_label(self.buffer_size_frames == option, label).clicked() && self.buffer_size_frames != option {
                            let rebuilds = self.audio.as_ref().is_none_or(|a| a.buffer_change_needs_rebuild());
                            if let Some(reason) = stream_change_blocked_reason(take_running, rebuilds) {
                                self.status.warn(reason.to_string());
                            } else if let Some(audio) = &mut self.audio {
                                let force_was_active = audio.buffer_force_active();
                                match audio.set_buffer_size(option) {
                                    Ok(()) => {
                                        self.buffer_size_frames = audio.buffer_size_frames;
                                        self.status.set(
                                            Severity::Info,
                                            (!rebuilds)
                                                .then(|| applied_buffer_status(option, force_was_active))
                                                .flatten(),
                                        );
                                    }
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
                    let mut hover = BACKEND_HOVER.to_string();
                    if let Some(forced) = &report.forced_by_env {
                        hover.push_str(&format!("\n\nSLIMPHONIC_BACKEND={forced}"));
                    }
                    for (name, error) in &report.attempts {
                        hover.push_str(&format!("\n\n{name} failed to open: {error}"));
                    }
                    if audio.fallback_count() > 0 {
                        hover.push_str(&format!("\n\nFallbacks this session: {}", audio.fallback_count()));
                    }
                    ui.label("Backend").on_hover_text(hover.as_str());
                    ui.horizontal(|ui| {
                        if state.read_only {
                            ui.label(state.label.as_str()).on_hover_text("Set by SLIMPHONIC_BACKEND");
                        } else {
                            let current = crate::settings::BackendSetting::from_policy(policy);
                            backend_choice = backend_dropdown(ui, &state.label, current);
                        }
                        if state.retry_shown
                            && crate::ui::widgets::pill_button(ui, "Retry")
                                .on_hover_text("Try the preferred audio backend again")
                                .clicked()
                        {
                            backend_retry = true;
                        }
                    });
                    ui.end_row();
                } else {
                    // No engine started: the row still offers a way out of the failure, and the
                    // reason sits under it.
                    ui.label("Backend").on_hover_text(BACKEND_HOVER);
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
                    if let Some(audio) = &mut self.audio {
                        match audio.retry_backend() {
                            Ok(()) => self.status.info(format!("Audio backend: {}", running_backend_label(&audio.backend_name()))),
                            Err(e) => self.status.error(format!("Could not retry the preferred audio backend: {e}")),
                        }
                    }
                }

                if self.audio.is_some() {
                    ui.label("Output").on_hover_text(RECONNECT_HOVER);
                    if crate::ui::widgets::pill_button(ui, "Reconnect audio")
                        .on_hover_text(RECONNECT_HOVER)
                        .clicked()
                    {
                        // Under JACK a relink, which never breaks a take; elsewhere a rebuild.
                        let rebuilds = self.audio.as_ref().is_some_and(|a| {
                            a.output_links() == crate::audio_backend::OutputLinks::Unchecked
                        });
                        match stream_change_blocked_reason(take_running, rebuilds) {
                            Some(reason) => self.status.warn(reason.to_string()),
                            None => self.reconnect_audio(),
                        }
                    }
                    ui.end_row();
                }

                let rt = crate::rt_priority::rt_status();
                let mut rt_hover = "Whether the audio threads got real-time scheduling. If not, either add your user to the `audio` group with an rtprio limit (e.g. a file in /etc/security/limits.d with `@audio - rtprio 95`, then log in again), or make sure `rtkit-daemon` is running.\n\nPipeWire's own audio thread (\"pipewire\") is raised by this app when PipeWire's portal request fails. To fix it for every app: copy /usr/share/pipewire/client-rt.conf to ~/.config/pipewire/ and add `rtportal.enabled = false` to the libpipewire-module-rt args.".to_string();
                if let Some(crate::platform::rt::RtOutcome::Normal { reason }) = &rt.audio_callback {
                    rt_hover.push_str(&format!("\n\nAudio thread: {reason}"));
                }
                ui.label("Real-time priority").on_hover_text(rt_hover.as_str());
                // No wrapping: the row reads as one line and sizes the popup.
                ui.add(egui::Label::new(rt.summary()).extend()).on_hover_text(rt_hover);
                ui.end_row();

                let clocks = self.input_clocks();
                if !clocks.is_empty() {
                    let hover = "How far each recording input's clock runs from the output's. \
                        \"in sync\": locked to it (PipeWire usually does this). An input that \
                        drifts is followed: its monitoring keeps pace, and its takes are \
                        resampled onto the song's clock after Stop, so takes from different \
                        interfaces stay aligned however long they run.";
                    let summary = clocks
                        .iter()
                        .map(|(name, drift)| {
                            format!("{name}: {}", crate::app_inputs::describe_input_clock(*drift))
                        })
                        .collect::<Vec<_>>()
                        .join(", ");
                    ui.label("Input clocks").on_hover_text(hover);
                    ui.add(egui::Label::new(summary).extend()).on_hover_text(hover);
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
            ui.strong("Threads").on_hover_text(THREADS_HOVER);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                for option in crate::settings::Threads::ALL.iter().copied().rev() {
                    if ui
                        .selectable_label(threads == option, option.label())
                        .on_hover_text(THREADS_HOVER)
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
            ui.label(cores_text).on_hover_text(THREADS_HOVER);
            if short {
                let warn = ui.visuals().warn_fg_color;
                ui.colored_label(warn, workers_text)
                    .on_hover_text(WORKERS_SHORT_HOVER);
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
        let button = crate::ui::widgets::pill_button(ui, "CPU")
            .on_hover_text("Click to break this down by plugin and see audio dropouts");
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
        .on_hover_text(format!("CPU load: {held_cpu_load:.0}%"));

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
                        ui.strong(format!("{total:.1}%")).on_hover_text(
                            "The engine's whole load, its mean over the last second",
                        );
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
                                            ui.weak("sleeping").on_hover_text(
                                                "Silent and not processed until a note, \
                                                 input or a change wakes it",
                                            );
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
                        .on_hover_text("Resident memory of this process");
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
            ui.ctx().request_repaint();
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
                        .on_hover_text(format!(
                            "Frames drawn per second and the longest gap between two frames, \
                             over the last second; the busiest frame took {:.1} ms of work",
                            r.worst_cpu_ms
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
                let label = format!("Save \"{song_name}\"");
                if song_name.is_empty() {
                    (label, false, Some("Give the song a name.".to_string()))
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
        let viewport_id = egui::ViewportId::from_hash_of("folder_picker");
        let size = egui::vec2(440.0, 400.0);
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
                if mode == PickerMode::SaveAs {
                    // Enter in the name field saves, as the button does.
                    if draw_song_name_row(ui, &mut picker.song_name) && confirm_enabled {
                        action = Some(PickerAction::Confirm(picker.current_dir.clone()));
                    }
                    draw_format_row(ui, &mut picker.format);
                    draw_samples_row(ui, &mut picker.samples);
                    ui.separator();
                }
                // Row labels name a song, a package and a working copy: the shared browser knows none.
                use crate::project::pieces::{
                    is_package_file, looks_like_a_song, package_of_working,
                };
                match draw_folder_browser(
                    ui,
                    &picker.current_dir,
                    "folder_picker_browser",
                    &mut picker.new_folder_name,
                    |d, name| {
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
                    },
                    // A project folder is picked as a whole, like a file: by Open to open it,
                    // and in Save As only so that it is no place to browse into. A package
                    // file is listed in Open only.
                    |d| {
                        mode != PickerMode::ExportFolder
                            && if d.is_dir() {
                                looks_like_a_song(d)
                            } else {
                                mode == PickerMode::Open && is_package_file(d)
                            }
                    },
                    picker.selected.as_deref(),
                    &confirm_label,
                    confirm_enabled,
                    "Cancel",
                    if mode == PickerMode::SaveAs {
                        "New folder in this place:"
                    } else {
                        "New folder:"
                    },
                ) {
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
            Some(PickerAction::Cancel) => {
                self.folder_picker = None;
                self.save.new_after_save = false;
            }
            None => {}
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
    ui.horizontal(|ui| {
        ui.label("Save as:");
        for (option, label, hover) in [
            (
                SaveFormat::Folder,
                "Folder",
                "A folder of files, saved in place",
            ),
            (
                SaveFormat::Package,
                "Package",
                "One file any zip tool opens; the app works in a folder beside it",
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
    ui.horizontal(|ui| {
        ui.label("Samples:");
        for option in crate::project::SamplesChoice::ALL {
            let pill = crate::ui::widgets::pill_toggle(ui, option.label(), *choice == option)
                .on_hover_text(option.hover());
            if pill.clicked() {
                *choice = option;
            }
        }
    });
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
/// palette colours; an action as a pill after the text.
fn draw_status_notice(ui: &mut egui::Ui, notice: &Notice, opacity: f32) -> StatusEvent {
    let palette = theme::palette();
    let color = match notice.severity {
        Severity::Info => ui.visuals().text_color(),
        Severity::Warn => palette.status_warn,
        Severity::Error => palette.status_error,
    };
    if notice.severity == Severity::Info && notice.action.is_none() {
        // Nothing else repaints an idle window while the fade runs.
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(50));
    }
    let text = egui::RichText::new(&notice.text).color(color.gamma_multiply(opacity));
    // not a pill: status text
    let dismissed = ui
        .add(egui::Label::new(text).sense(egui::Sense::click()))
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked();
    if let Some(action) = notice.action {
        if crate::ui::widgets::pill_button(ui, &action.label()).clicked() {
            return StatusEvent::Acted(action);
        }
    }
    if dismissed {
        StatusEvent::Dismissed
    } else {
        StatusEvent::None
    }
}

/// One clock mode's row in the sync menu: a radio that switches to the
/// mode on its remembered port (disabled until one was picked), and a
/// submenu listing the ports to pick from.
/// The Play/Pause button's glyph and hover text: Pause while the song plays
/// (or counts in), Play while it is stopped or paused.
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

fn play_button_face(playing: bool) -> (icons::PaintedIcon, &'static str) {
    if playing {
        (icons::PaintedIcon::Pause, "Pause (Space)")
    } else {
        (icons::PaintedIcon::Play, "Play (Space)")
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
                remembered_port.map_or("Pick a port from the submenu", DeviceId::short_label),
            )
            .on_disabled_hover_text("Pick a port from the submenu");
        if radio.clicked() {
            if let Some(port) = remembered_port {
                *choice = Some(make_choice(port.clone()));
            }
        }
        ui.menu_button(label, |ui| {
            let ports = ports_refreshed_on_open(ui, ui.id().with(label), direction);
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

/// The port list for a submenu, enumerated once when it opens rather than
/// on every frame it stays open (each listing opens an ALSA client).
fn ports_refreshed_on_open(
    ui: &egui::Ui,
    id: egui::Id,
    direction: Direction,
) -> Vec<(DeviceId, String)> {
    let frame = ui.ctx().cumulative_pass_nr();
    let cached: Option<(u64, Vec<(DeviceId, String)>)> = ui.data(|d| d.get_temp(id));
    let ports = match cached {
        Some((seen, ports)) if !submenu_just_opened(Some(seen), frame) => ports,
        _ => crate::midi::ports(direction),
    };
    ui.data_mut(|d| d.insert_temp(id, (frame, ports.clone())));
    ports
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
mod save_as_picker_tests;

#[cfg(test)]
mod view_setting_tests;

#[cfg(test)]
mod sync_menu_tests {
    use super::submenu_just_opened;

    #[test]
    fn the_port_list_refreshes_only_when_a_submenu_opens() {
        assert!(submenu_just_opened(None, 10), "first open");
        assert!(!submenu_just_opened(Some(10), 11), "still open");
        assert!(!submenu_just_opened(Some(11), 11), "drawn twice in a frame");
        assert!(submenu_just_opened(Some(10), 40), "closed, then reopened");
    }
}

#[cfg(test)]
mod transport_button_glyph_tests {
    #[test]
    fn the_play_button_shows_pause_while_playing() {
        use crate::ui::icons::PaintedIcon::{Pause, Play};
        assert_eq!(super::play_button_face(false).0, Play);
        assert_eq!(super::play_button_face(true).0, Pause);
    }
}

#[cfg(test)]
mod audio_settings_popup_tests {
    use crate::SlimphonicApp;
    use eframe::egui;

    /// With Auto the CPU popup grows three rows; they must not stretch it.
    #[test]
    fn the_cpu_popup_stays_a_sane_width_with_the_threads_rows() {
        crate::settings::with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = SlimphonicApp::new(ctx.clone(), None, None);
            app.threads = crate::settings::Threads::Auto;
            let popup_id = egui::Id::new("cpu_test_popup");
            let mut width = 0.0;
            for _ in 0..3 {
                let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
                    let ctx = &ui.ctx().clone();
                    egui::Area::new(popup_id).show(ctx, |ui| {
                        // The popup's own width: its min width, room to grow a little.
                        ui.set_min_width(280.0);
                        ui.set_max_width(320.0);
                        app.draw_threads_rows(ui);
                        width = ui.min_rect().width();
                    });
                });
            }
            assert!((280.0..=320.0).contains(&width), "CPU popup width {width}");
            let (cores, workers, _) = app.threads_readout();
            assert!(cores.starts_with("using 1 of "), "{cores}");
            assert!(
                workers.ends_with(" workers real-time") || workers.starts_with("no workers"),
                "{workers}"
            );
        });
    }

    /// The "Real-time priority" row is one long label; it must widen the
    /// popup to fit, not grow it without bound (StyleGuideAndTips.md
    /// section 1), and its separator glyphs must render.
    #[test]
    fn realtime_row_keeps_the_audio_popup_a_sane_width() {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        app.dialogs.audio_settings_popup_open = true;
        for _ in 0..3 {
            let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
                app.draw_top_bar(ui)
            });
        }
        for c in ['·', '…'] {
            assert!(
                ctx.fonts_mut(|f| f.has_glyph(&egui::FontId::default(), c)),
                "glyph {c:?} has no covering font"
            );
        }
        let width = ctx
            .memory(|m| m.area_rect(egui::Id::new(super::AUDIO_SETTINGS_POPUP)))
            .expect("popup drawn")
            .width();
        assert!(
            (220.0..600.0).contains(&width),
            "Audio popup width {width} should fit the row, not stretch"
        );
    }

    /// Clicks "Reconnect audio" in the open Audio popup of an app on a fake backend set up by
    /// `script`; returns the driver.
    fn click_reconnect(
        script: impl FnOnce(&crate::audio_backend::fake::FakeDriver),
    ) -> (SlimphonicApp, crate::audio_backend::fake::FakeDriver) {
        let (backend, driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
        script(&driver);
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), Some(engine), None);
        app.dialogs.audio_settings_popup_open = true;
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 800.0));
        let mut time = 0.0;
        let mut frame = |app: &mut SlimphonicApp, events: Vec<egui::Event>| {
            time += 0.05;
            let input = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(time),
                events,
                ..Default::default()
            };
            crate::headless_frame::run_frame(&ctx, input, |ui| app.draw_top_bar(ui))
        };
        frame(&mut app, vec![]);
        let open = frame(&mut app, vec![]);
        let pos = super::cpu_popup_tests::text_rect(&open, "Reconnect audio")
            .expect("the Reconnect audio pill")
            .center();
        let pressed = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&mut app, vec![egui::Event::PointerMoved(pos)]);
        frame(&mut app, vec![pressed(true)]);
        frame(&mut app, vec![pressed(false)]);
        (app, driver)
    }

    /// A popup frame runner for an app with no engine and `error` as its start failure.
    fn engineless_app(error: &str) -> (SlimphonicApp, egui::Context) {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, Some(error.to_string()));
        app.dialogs.audio_settings_popup_open = true;
        (app, ctx)
    }

    fn popup_frame(
        app: &mut SlimphonicApp,
        ctx: &egui::Context,
        time: &mut f64,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        *time += 0.05;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 800.0),
            )),
            time: Some(*time),
            events,
            ..Default::default()
        };
        crate::headless_frame::run_frame(ctx, input, |ui| app.draw_top_bar(ui))
    }

    #[test]
    fn with_no_engine_the_audio_popup_still_offers_the_backend_row_and_the_failure() {
        crate::settings::with_temp_config_home(|| {
            let error = "JACK: the server refused client";
            let (mut app, ctx) = engineless_app(error);
            let mut time = 0.0;
            popup_frame(&mut app, &ctx, &mut time, vec![]);
            let open = popup_frame(&mut app, &ctx, &mut time, vec![]);
            let find = |t: &str| super::cpu_popup_tests::text_rect(&open, t);
            assert!(find("Backend").is_some(), "the Backend row");
            assert!(find(error).is_some(), "the failure line");
            assert!(
                find("Auto").is_some(),
                "the dropdown shows the saved choice"
            );
        });
    }

    #[test]
    fn choosing_a_backend_with_no_engine_saves_the_setting() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, ctx) = engineless_app("failed");
            let mut time = 0.0;
            popup_frame(&mut app, &ctx, &mut time, vec![]);
            let open = popup_frame(&mut app, &ctx, &mut time, vec![]);
            let click = |app: &mut SlimphonicApp, time: &mut f64, pos: egui::Pos2| {
                let button = |pressed| egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                };
                popup_frame(app, &ctx, time, vec![egui::Event::PointerMoved(pos)]);
                popup_frame(app, &ctx, time, vec![button(true)]);
                popup_frame(app, &ctx, time, vec![button(false)])
            };
            let combo = super::cpu_popup_tests::text_rect(&open, "Auto")
                .unwrap()
                .center();
            click(&mut app, &mut time, combo);
            let listed = popup_frame(&mut app, &ctx, &mut time, vec![]);
            let option =
                crate::settings::BackendSetting::Only(crate::audio_backend::BackendId::Cpal)
                    .label();
            let at = super::cpu_popup_tests::text_rect(&listed, option)
                .expect("the options list")
                .center();
            click(&mut app, &mut time, at);
            assert_eq!(
                crate::settings::load_backend(),
                crate::settings::BackendSetting::Only(crate::audio_backend::BackendId::Cpal)
            );
        });
    }

    #[test]
    fn the_audio_popups_reconnect_audio_relinks_under_a_linking_backend() {
        use crate::audio_backend::{OutputLinks, Relink};
        crate::settings::with_temp_config_home(|| {
            let (app, driver) = click_reconnect(|driver| {
                driver.set_output_links(OutputLinks::Linked);
                driver.set_relink_result(Relink::Linked {
                    to: "system".to_string(),
                });
            });
            assert_eq!(driver.relinks(), vec![std::time::Duration::from_secs(2)]);
            assert_eq!(
                app.status.text(),
                Some("Audio output reconnected to system.")
            );
        });
    }

    #[test]
    fn the_audio_popups_reconnect_audio_rebuilds_the_stream_elsewhere() {
        crate::settings::with_temp_config_home(|| {
            let (app, driver) = click_reconnect(|_| {});
            assert_eq!(
                driver.requests().len(),
                2,
                "the first stream and its rebuild"
            );
            assert_eq!(app.status.text(), Some("Audio output reconnected."));
        });
    }
}

impl SlimphonicApp {
    /// Whether closing now would lose work: a saved project with changes
    /// since its last save, or a never-saved session holding anything.
    pub(crate) fn has_unsaved_work(&self) -> bool {
        match self.save.home.saved() {
            Some(_) => self.differs_from_saved(),
            None => !self.tracks.is_empty() || !self.midi_library.is_empty(),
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
        let id = egui::Id::new("swing_knob");
        let mut amount = self.swing.amount;
        let response = crate::ui::widgets::knob_ui(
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
        );
        if let Some(edge) = crate::ui::widgets::knob_gesture_edge(ui, id, &response) {
            self.push_song_step(edge, before);
        }
        if let Some(swing) = self.swing.with_amount(amount) {
            self.swing = swing;
        }
        response.on_hover_text(format!(
            "Swing {:.0} %: the second sixteenth of each pair plays this far into it \
             (50 % straight, 66 % triplet, 75 % dotted). MIDI only; notes stay as written",
            self.swing.amount
        ));
    }

    /// Closing the main window with unsaved work asks first (`leave_question`): Quit (a saved
    /// project is written first; a never-saved one is dropped), Save As for a never-saved
    /// one (after which the user quits again), or Cancel. Once per frame from `update()`.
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
        if answer == 0 && !self.abandon_export() {
            self.status
                .error("An export is still stopping; quit again in a moment.");
            return;
        }
        match (self.save.home.is_unsaved(), answer) {
            (false, 0) => self.queue_busy_job(BusyJob::Save(AfterSave::Quit)),
            (true, 0) => {
                self.discard_unsaved_home();
                self.quit_now(ctx);
            }
            (true, 1) => {
                self.folder_picker = Some(FolderPicker::new(
                    PickerMode::SaveAs,
                    None,
                    self.save.samples,
                    &self.project_name,
                ));
                self.status
                    .warn("Choose where to save the project, then quit again.");
            }
            (false, 1) if self.save.home.package().is_some() => {
                self.save.dont_save = true;
                self.quit_now(ctx);
            }
            _ => {}
        }
    }

    /// The question before the project is left (quit, New, Open): a saved project's folder is
    /// current, so it only confirms; a never-saved one offers to drop it or save it first.
    /// Returns the message and the buttons, the last being Cancel.
    fn leave_question(&self, verb: &str) -> (String, Vec<&'static str>) {
        let button = if verb == "quit" { "Quit" } else { "Close" };
        if self.save.home.is_unsaved() {
            (
                format!(
                    "This project has never been saved. {} and drop it, or save it first?",
                    button
                ),
                vec![button, "Save As", "Cancel"],
            )
        } else if self.save.home.package().is_some() {
            (
                format!(
                    "The package has changes that are not saved. {button} saves it first; \
                     Don't save drops the changes."
                ),
                vec![button, "Don't save", "Cancel"],
            )
        } else {
            (
                format!("Are you sure you want to {verb}?"),
                vec![button, "Cancel"],
            )
        }
    }

    /// Open asks the same question as New before it replaces the project; with nothing to lose
    /// it opens at once. A saved project's Close writes it first.
    pub(crate) fn request_open_project(&mut self, dir: PathBuf) {
        if self.has_unsaved_work() {
            self.dialogs.open_question = Some(dir);
        } else {
            self.queue_busy_job(BusyJob::OpenProject(dir));
        }
    }

    pub(crate) fn open_project_reporting(&mut self, dir: PathBuf) {
        let name = crate::project::pieces::shown_folder_name(&dir);
        if self.open_in_another_window(&dir) {
            self.refuse_open_elsewhere(&dir);
            self.save.dont_save = false;
            return;
        }
        if let Err(e) = self.open_path(dir) {
            self.report_open_failure(&name, e);
        }
    }

    /// The dialog `request_open_project` raises; once per frame from `update()`.
    pub(crate) fn draw_open_question(&mut self, ctx: &egui::Context) {
        if self.dialogs.open_question.is_none() {
            return;
        }
        let (message, mut buttons) = self.leave_question("close");
        // Save As is not offered here: Cancel keeps the project.
        buttons.retain(|b| *b != "Save As");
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

    fn answer_open_question(&mut self, answer: usize, dir: PathBuf) {
        if answer == 1 && self.save.home.package().is_some() {
            return self.answer_open_dont_save(dir);
        }
        if answer != 0 {
            return;
        }
        if self.save.home.is_unsaved() {
            self.discard_unsaved_home();
            self.queue_busy_job(BusyJob::OpenProject(dir));
        } else {
            self.queue_busy_job(BusyJob::Save(AfterSave::Open(dir)));
        }
    }

    /// "Don't save" at the Open question of a package: the open that follows deletes the
    /// working folder though the package is behind it.
    fn answer_open_dont_save(&mut self, dir: PathBuf) {
        self.save.dont_save = true;
        self.queue_busy_job(BusyJob::OpenProject(dir));
    }

    /// File > New with unsaved work asks first (`leave_question`): Close (a saved project is
    /// written first, a never-saved one dropped), Save As for a never-saved one (the new
    /// project starts once that saves), or Cancel. Once per frame from `update()`.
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
        match (self.save.home.is_unsaved(), answer) {
            (false, 0) => self.queue_busy_job(BusyJob::Save(AfterSave::NewProject)),
            (true, 0) => {
                self.discard_unsaved_home();
                self.start_blank_project();
            }
            (true, 1) => {
                self.save.new_after_save = true;
                self.file_save_as();
                self.status
                    .warn("Choose where to save the project; the new project starts after.");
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
        self.remove_session_marker();
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }
}

#[cfg(test)]
mod quit_tests {
    use crate::SlimphonicApp;
    use eframe::egui;

    fn frame(app: &mut SlimphonicApp, ctx: &egui::Context, close: bool) -> egui::FullOutput {
        let mut input = egui::RawInput::default();
        if close {
            input
                .viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .events
                .push(egui::ViewportEvent::Close);
        }
        crate::headless_frame::run_frame(ctx, input, |ui| {
            let ctx = &ui.ctx().clone();
            app.handle_quit_request(ctx)
        })
    }

    fn cancels_close(output: &egui::FullOutput) -> bool {
        output
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .is_some_and(|v| v.commands.contains(&egui::ViewportCommand::CancelClose))
    }

    #[test]
    fn quit_is_refused_while_recording_on_every_quit_path() {
        let ctx = egui::Context::default();
        for work in [false, true] {
            let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
            if work {
                app.add_empty_instrument_track();
            }
            app.recording = true;
            // The window's close button, with and without unsaved work to ask about.
            let output = frame(&mut app, &ctx, true);
            assert!(cancels_close(&output), "work {work}");
            assert!(!app.dialogs.quit_dialog_open && !app.save.quit_allowed);
            assert_eq!(app.status.text(), Some("Stop recording first."));
            // The question's answers and the save that quits after it.
            app.status.clear();
            app.answer_quit_question(&ctx, 0);
            assert!(
                !app.save.quit_allowed && app.status.text().is_some(),
                "answer"
            );
            app.status.clear();
            app.quit_now(&ctx);
            assert!(
                !app.save.quit_allowed && app.status.text().is_some(),
                "quit_now"
            );
            // Stopped: the same request goes through.
            app.recording = false;
            app.status.clear();
            app.quit_now(&ctx);
            assert!(app.save.quit_allowed);
        }
    }

    #[test]
    fn an_empty_untitled_session_quits_unasked() {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let ctx = egui::Context::default();
        assert!(!app.has_unsaved_work());
        assert!(!cancels_close(&frame(&mut app, &ctx, true)));
        assert!(!app.dialogs.quit_dialog_open);
    }

    #[test]
    fn unsaved_work_asks_and_cancel_returns_to_the_app() {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        app.add_empty_instrument_track();
        assert!(app.has_unsaved_work());
        let ctx = egui::Context::default();
        let output = frame(&mut app, &ctx, true);
        assert!(cancels_close(&output));
        assert!(app.dialogs.quit_dialog_open);
        let commands = &output.viewport_output[&egui::ViewportId::ROOT].commands;
        assert!(
            commands.contains(&egui::ViewportCommand::Focus)
                && !commands
                    .iter()
                    .any(|c| matches!(c, egui::ViewportCommand::WindowLevel(_))),
            "the main window is focused and no window level is touched: {commands:?}"
        );
        // Escape is the dialog's Cancel: back to the app, still unsaved.
        let mut input = egui::RawInput::default();
        input.events.push(egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        });
        let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
            let ctx = &ui.ctx().clone();
            app.handle_quit_request(ctx)
        });
        assert!(!app.dialogs.quit_dialog_open && !app.save.quit_allowed);
        assert!(cancels_close(&frame(&mut app, &ctx, true)), "asks again");
    }

    fn quit_frame(app: &mut SlimphonicApp) -> impl FnMut(&mut egui::Ui) + '_ {
        move |ui| {
            let ctx = ui.ctx().clone();
            app.handle_quit_request(&ctx)
        }
    }

    #[test]
    fn a_click_outside_the_quit_dialog_changes_nothing_and_its_buttons_still_answer() {
        use crate::ui::widgets::modal_tests::{Screen, OUTSIDE};
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        app.add_empty_instrument_track();
        app.dialogs.quit_dialog_open = true;
        let screen = Screen::new();
        screen.settle(&mut quit_frame(&mut app));
        screen.click(OUTSIDE, &mut quit_frame(&mut app));
        assert!(app.dialogs.quit_dialog_open, "a click beside it closed it");
        screen.click_text("Cancel", &mut quit_frame(&mut app));
        assert!(!app.dialogs.quit_dialog_open && !app.save.quit_allowed);
    }

    fn ask_frame(app: &mut SlimphonicApp, ctx: &egui::Context, key: Option<egui::Key>) {
        let mut input = egui::RawInput::default();
        if let Some(key) = key {
            input.events.push(egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Default::default(),
            });
        }
        let _ = crate::headless_frame::run_frame(ctx, input, |ui| {
            let ctx = &ui.ctx().clone();
            app.draw_new_project_question(ctx)
        });
    }

    #[test]
    fn the_save_as_samples_row_shows_and_sets_the_choice() {
        use super::draw_samples_row;
        use crate::project::SamplesChoice;
        use crate::ui::widgets::modal_tests::Screen;
        let screen = Screen::new();
        let mut choice = SamplesChoice::Reference;
        screen.settle(&mut |ui| draw_samples_row(ui, &mut choice));
        screen.click_text("Collect into project", &mut |ui| {
            draw_samples_row(ui, &mut choice)
        });
        assert_eq!(choice, SamplesChoice::Collect);
        screen.click_text("Keep references", &mut |ui| {
            draw_samples_row(ui, &mut choice)
        });
        assert_eq!(choice, SamplesChoice::Reference);
    }

    #[test]
    fn collect_samples_is_inactive_until_the_project_is_saved() {
        use crate::ui::widgets::modal_tests::Screen;
        crate::settings::with_temp_config_home(|| {
            let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
            let screen = Screen::new();
            screen.settle(&mut |ui| app.file_menu_entries(ui));
            screen.click_text("Collect samples", &mut |ui| app.file_menu_entries(ui));
            assert!(
                app.dialogs.busy.take_due().is_empty(),
                "never saved: no job"
            );
            app.save.home = crate::app_state::ProjectHome::Saved(std::env::temp_dir());
            screen.click_text("Collect samples", &mut |ui| app.file_menu_entries(ui));
            assert_eq!(app.dialogs.busy.take_due().len(), 1);
        });
    }

    #[test]
    fn new_on_a_fresh_app_resets_at_once() {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        app.add_empty_instrument_track();
        app.save.home = crate::app_state::ProjectHome::Saved(std::env::temp_dir());
        app.mark_saved();
        app.file_new();
        assert!(app.tracks.is_empty() && app.save.home.is_unsaved());
        assert!(app.undo.undo_stack.is_empty() && !app.dialogs.new_project_dialog_open);
        assert!(!app.has_unsaved_work());
        assert_eq!(app.status.text(), Some("New project."));
    }

    #[test]
    fn new_with_unsaved_work_asks_and_cancel_keeps_everything() {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let ctx = egui::Context::default();
        app.add_empty_instrument_track();
        app.file_new();
        assert!(app.dialogs.new_project_dialog_open && app.tracks.len() == 1);
        ask_frame(&mut app, &ctx, None);
        ask_frame(&mut app, &ctx, Some(egui::Key::Escape));
        assert!(!app.dialogs.new_project_dialog_open);
        assert_eq!(app.tracks.len(), 1);
        assert!(app.has_unsaved_work());
    }

    #[test]
    fn new_after_close_resets_and_the_title_is_untitled() {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        app.add_empty_instrument_track();
        app.project_name = "Song".to_string();
        app.file_new();
        app.answer_new_project_question(0);
        assert!(app.tracks.is_empty() && !app.has_unsaved_work());
        assert_eq!(app.project_name, "Untitled Project");
        assert!(app.save.home.is_unsaved());
    }

    #[test]
    fn new_with_save_on_a_never_saved_project_opens_save_as_then_starts_it() {
        crate::settings::with_temp_config_home(|| {
            let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
            app.add_empty_instrument_track();
            app.file_new();
            app.answer_new_project_question(1);
            assert!(app.folder_picker.is_some() && app.save.new_after_save);
            assert_eq!(app.tracks.len(), 1);
        });
    }

    struct Folder(std::path::PathBuf);
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn folder(name: &str) -> Folder {
        let dir = std::env::temp_dir().join(format!("slim-leave-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Folder(dir)
    }

    fn saved_app_with_a_change(dir: &std::path::Path) -> SlimphonicApp {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        app.add_empty_instrument_track();
        app.save_project_as(dir.to_path_buf(), None).expect("save");
        app.add_empty_instrument_track();
        assert!(app.has_unsaved_work());
        app
    }

    #[test]
    fn a_saved_project_with_changes_asks_quit_or_cancel() {
        crate::settings::with_temp_config_home(|| {
            let dir = folder("saved");
            let mut app = saved_app_with_a_change(&dir.0);
            let (message, buttons) = app.leave_question("quit");
            assert_eq!(message, "Are you sure you want to quit?");
            assert_eq!(buttons, ["Quit", "Cancel"]);
            let ctx = egui::Context::default();
            assert!(cancels_close(&frame(&mut app, &ctx, true)));
            // Cancel: nothing is written, the app stays.
            app.answer_quit_question(&ctx, 1);
            assert!(!app.save.quit_allowed && app.has_unsaved_work());
            // Quit writes the folder and closes, in the frame after the question's.
            app.answer_quit_question(&ctx, 0);
            app.run_busy_jobs(&ctx);
            assert!(app.save.quit_allowed && !app.has_unsaved_work());
            let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
            reopened.open_project(dir.0.clone()).expect("open");
            assert_eq!(reopened.tracks.len(), 2);
        });
    }

    #[test]
    fn a_failed_final_write_keeps_the_app_open() {
        crate::settings::with_temp_config_home(|| {
            let dir = folder("failed");
            let mut app = saved_app_with_a_change(&dir.0);
            // The project folder becomes a file: the write cannot succeed.
            std::fs::remove_dir_all(&dir.0).expect("remove");
            std::fs::write(&dir.0, b"x").expect("block");
            let ctx = egui::Context::default();
            app.answer_quit_question(&ctx, 0);
            app.run_busy_jobs(&ctx);
            let _ = std::fs::remove_file(&dir.0);
            assert!(!app.save.quit_allowed);
            assert!(app
                .status
                .text()
                .is_some_and(|m| m.starts_with("Save failed")));
        });
    }

    #[test]
    fn an_unsaved_project_asks_quit_save_as_or_cancel() {
        crate::settings::with_temp_config_home(|| {
            let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
            app.add_empty_instrument_track();
            let (message, buttons) = app.leave_question("quit");
            assert!(message.starts_with("This project has never been saved."));
            assert_eq!(buttons, ["Quit", "Save As", "Cancel"]);
            let home = app.save.home.dir().to_path_buf();
            std::fs::create_dir_all(&home).expect("home");
            let ctx = egui::Context::default();
            app.answer_quit_question(&ctx, 0);
            assert!(
                app.save.quit_allowed && !home.exists(),
                "Quit drops the folder"
            );
            let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
            app.add_empty_instrument_track();
            app.answer_quit_question(&ctx, 1);
            assert!(app.folder_picker.is_some() && !app.save.quit_allowed);
        });
    }

    #[test]
    fn new_on_an_unsaved_project_with_close_drops_the_folder() {
        crate::settings::with_temp_config_home(|| {
            let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
            app.add_empty_instrument_track();
            let home = app.save.home.dir().to_path_buf();
            std::fs::create_dir_all(&home).expect("home");
            app.file_new();
            app.answer_new_project_question(0);
            assert!(app.tracks.is_empty() && !home.exists());
        });
    }

    #[test]
    fn open_with_unsaved_work_asks_first() {
        crate::settings::with_temp_config_home(|| {
            let dir = folder("open");
            let mut other = SlimphonicApp::new(egui::Context::default(), None, None);
            other.add_empty_instrument_track();
            other.add_empty_instrument_track();
            other.save_project_as(dir.0.clone(), None).expect("save");
            let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
            app.add_empty_instrument_track();
            let home = app.save.home.dir().to_path_buf();
            std::fs::create_dir_all(&home).expect("home");
            app.request_open_project(dir.0.clone());
            assert!(app.dialogs.open_question.is_some() && app.tracks.len() == 1);
            // Cancel keeps the project and its folder.
            let ctx = egui::Context::default();
            let mut input = egui::RawInput::default();
            input.events.push(egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Default::default(),
            });
            let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
                let ctx = &ui.ctx().clone();
                app.draw_open_question(ctx)
            });
            let _ = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| {
                let ctx = &ui.ctx().clone();
                app.draw_open_question(ctx)
            });
            assert!(app.dialogs.open_question.is_none() && app.tracks.len() == 1);
            assert!(home.exists());
            // Close drops the unsaved folder and opens.
            app.answer_open_question(0, dir.0.clone());
            app.run_busy_jobs(&ctx);
            assert_eq!(app.tracks.len(), 2);
            assert!(!home.exists());
        });
    }

    #[test]
    fn a_reset_leaves_no_open_editor_and_no_clip_selection() {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        app.add_empty_instrument_track();
        let id = app.tracks[0].id;
        app.open_editor(crate::editor_window::EditorWindow::Instrument(id));
        let lib = app.create_kept_midi_clip(Some(0));
        app.create_midi_instance(0, lib, 0.0);
        app.select_all_clips();
        assert!(!app.clip_selection.is_empty());
        app.reset_to_blank_project();
        assert!(app.clip_selection.is_empty() && app.tracks.is_empty());
        assert!(app.clip_clipboard.is_empty() && app.loaded_clip.is_none());
    }

    #[test]
    fn a_saved_project_without_changes_quits_unasked() {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        app.add_empty_instrument_track();
        app.save.home = crate::app_state::ProjectHome::Saved(std::env::temp_dir());
        app.mark_saved();
        assert!(!app.has_unsaved_work());
        app.add_empty_instrument_track();
        assert!(app.has_unsaved_work());
    }
}

#[cfg(test)]
mod cpu_popup_tests {
    use super::{cpu_popup_rows, PluginCpuReading};
    #[cfg(target_os = "linux")]
    use crate::platform::memory::parse_statm_resident_pages;
    use crate::theme;
    use crate::ui::icons;
    use crate::SlimphonicApp;
    use eframe::egui;
    use std::collections::HashMap;

    const FRAME: f32 = 1.0 / 60.0;

    fn readings(a: f32, b: f32) -> Vec<PluginCpuReading> {
        let reading = |id: &str, raw_percent| PluginCpuReading {
            id: id.to_string(),
            label: id.to_string(),
            raw_percent,
            asleep: id == "b" && raw_percent == 0.0,
        };
        vec![reading("a", a), reading("b", b)]
    }

    /// Each row is its plugin's mean over the last second: the first frame
    /// shows the readings as they are, then each mean covers what has been
    /// seen (the window growing to a second), and the rows sort by it.
    #[test]
    fn each_row_is_its_plugins_mean_over_the_last_second() {
        let mut averages = HashMap::new();
        let rows = cpu_popup_rows(&mut averages, readings(10.0, 0.0), FRAME);
        assert_eq!(
            rows,
            vec![("a".to_string(), 10.0, false), ("b".to_string(), 0.0, true)]
        );
        // Half a second of b at 0, then half a second at 40: a mean of 20.
        let mut rows = Vec::new();
        for _ in 1..30 {
            cpu_popup_rows(&mut averages, readings(10.0, 0.0), FRAME);
        }
        for _ in 0..30 {
            rows = cpu_popup_rows(&mut averages, readings(10.0, 40.0), FRAME);
        }
        assert_eq!(rows[0].0, "b", "sorted by the mean");
        assert!((rows[0].1 - 20.0).abs() < 0.05, "{rows:?}");
        assert!((rows[1].1 - 10.0).abs() < 1e-4, "{rows:?}");
        // Another full second at 40: the zeros have left the window.
        for _ in 0..60 {
            rows = cpu_popup_rows(&mut averages, readings(10.0, 40.0), FRAME);
        }
        assert!((rows[0].1 - 40.0).abs() < 0.05, "{rows:?}");
    }

    /// A plugin reads "sleeping" only while the engine would process it:
    /// muted, or bypassed dry, it isn't called at all and the flag it
    /// slept with is stale.
    #[test]
    fn a_plugin_reads_sleeping_only_while_it_would_be_processed() {
        crate::settings::with_temp_config_home(|| {
            let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
            let idx = app.add_track(crate::InstrumentKind::Bus);
            let track = app.tracks[idx].track.clone();
            let gate = crate::plugin_library::bundled_clap("slimphonic_gate", "gate.clap");
            let info = crate::clap_host::plugins_in_file(&gate)
                .expect("the bundled plugin scans")
                .remove(0);
            app.add_effect_to_chain(
                &track.effects,
                &crate::AnyPluginInfo::from_arc(std::sync::Arc::new(info)),
            );
            let slot = track.effects.snapshot()[0].clone();
            slot.readouts.set_asleep(true);
            let asleep = |app: &SlimphonicApp| app.take_plugin_cpu_peaks()[0].asleep;
            assert!(asleep(&app));
            track.set_muted(true);
            assert!(!asleep(&app), "muted");
            track.set_muted(false);
            slot.set_bypassed(true);
            assert!(slot.passes_dry(), "the Gate has no bypass of its own");
            assert!(!asleep(&app), "bypassed dry");
            slot.set_bypassed(false);
            assert!(asleep(&app));
        });
    }

    /// Where the frame painted the text `wanted`.
    pub(super) fn text_rect(output: &egui::FullOutput, wanted: &str) -> Option<egui::Rect> {
        fn find(shape: &egui::Shape, wanted: &str) -> Option<egui::Rect> {
            match shape {
                egui::Shape::Text(t) if t.galley.text() == wanted => Some(t.visual_bounding_rect()),
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| find(s, wanted)),
                _ => None,
            }
        }
        output.shapes.iter().find_map(|c| find(&c.shape, wanted))
    }

    fn top_bar_frame(ctx: &egui::Context, app: &mut SlimphonicApp) -> egui::FullOutput {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 800.0));
        let input = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        crate::headless_frame::run_frame(ctx, input, |ui| app.draw_top_bar(ui))
    }

    /// Every filled rectangle the frame painted, with its fill.
    fn filled_rects(output: &egui::FullOutput) -> Vec<(egui::Rect, egui::Color32)> {
        fn walk(shape: &egui::Shape, out: &mut Vec<(egui::Rect, egui::Color32)>) {
            match shape {
                egui::Shape::Rect(r) => out.push((r.rect, r.fill)),
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        output.shapes.iter().for_each(|c| walk(&c.shape, &mut out));
        out
    }

    /// The four transport buttons, left to right: the painted rects of the transport size.
    fn transport_rects(
        ctx: &egui::Context,
        output: &egui::FullOutput,
    ) -> Vec<(egui::Rect, egui::Color32)> {
        let height = ctx.global_style().spacing.interact_size.y;
        let mut rects: Vec<_> = filled_rects(output)
            .into_iter()
            .filter(|(r, _)| (r.width() - 28.0).abs() < 0.01 && (r.height() - height).abs() < 0.01)
            .collect();
        rects.sort_by(|a, b| a.0.left().total_cmp(&b.0.left()));
        rects
    }

    #[test]
    fn the_play_buttons_menu_lists_the_follow_modes_and_the_count_in_rows_work_with_the_metronome_off(
    ) {
        crate::settings::with_temp_config_home(|| {
            for metronome in [false, true] {
                let ctx = crate::fonts::context();
                let mut app = SlimphonicApp::new(ctx.clone(), None, None);
                app.metronome_enabled = metronome;
                let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 800.0));
                let mut time = 0.0;
                let mut frame = |app: &mut SlimphonicApp, events: Vec<egui::Event>| {
                    time += 0.05;
                    let input = egui::RawInput {
                        screen_rect: Some(screen),
                        time: Some(time),
                        events,
                        ..Default::default()
                    };
                    crate::headless_frame::run_frame(&ctx, input, |ui| app.draw_top_bar(ui))
                };
                let output = frame(&mut app, Vec::new());
                let play = transport_rects(&ctx, &output)[0].0.center();
                let button = |button, pressed| egui::Event::PointerButton {
                    pos: play,
                    button,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                };
                frame(&mut app, vec![egui::Event::PointerMoved(play)]);
                frame(&mut app, vec![button(egui::PointerButton::Secondary, true)]);
                frame(
                    &mut app,
                    vec![button(egui::PointerButton::Secondary, false)],
                );
                let mut open = frame(&mut app, Vec::new());
                for _ in 0..2 {
                    open = frame(&mut app, Vec::new());
                }
                for label in [
                    "Follow playhead: Off",
                    "Follow playhead: Page jump",
                    "Follow playhead: Smooth scroll",
                    "Count-in",
                    "On Record",
                    "On Play",
                    "1 bar",
                    "2 bars",
                ] {
                    assert!(text_rect(&open, label).is_some(), "{label} is drawn");
                }
                let mut click = |app: &mut SlimphonicApp, label: &str, open: &egui::FullOutput| {
                    let pos = text_rect(open, label).unwrap().center();
                    let pressed = |pressed| egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    };
                    frame(app, vec![egui::Event::PointerMoved(pos)]);
                    frame(app, vec![pressed(true)]);
                    frame(app, vec![pressed(false)]);
                };
                click(&mut app, "On Play", &open);
                assert!(app.count_in.on_play, "metronome {metronome}");
            }
        });
    }

    #[test]
    fn the_declick_switch_writes_the_project_flag_and_saves() {
        crate::settings::with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = SlimphonicApp::new(ctx.clone(), None, None);
            assert!(app.declick_clip_edges, "on by default");
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 800.0));
            let mut time = 0.0;
            let mut frame = |app: &mut SlimphonicApp, events: Vec<egui::Event>| {
                time += 0.05;
                let input = egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(time),
                    events,
                    ..Default::default()
                };
                crate::headless_frame::run_frame(&ctx, input, |ui| app.draw_top_bar(ui))
            };
            let output = frame(&mut app, Vec::new());
            let play = transport_rects(&ctx, &output)[0].0.center();
            let button = |pos, button, pressed| egui::Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            let secondary = egui::PointerButton::Secondary;
            frame(&mut app, vec![egui::Event::PointerMoved(play)]);
            frame(&mut app, vec![button(play, secondary, true)]);
            frame(&mut app, vec![button(play, secondary, false)]);
            let mut open = frame(&mut app, Vec::new());
            for _ in 0..2 {
                open = frame(&mut app, Vec::new());
            }
            let pos = text_rect(&open, "Declick clip edges")
                .expect("the option is in the Play menu")
                .center();
            let primary = egui::PointerButton::Primary;
            frame(&mut app, vec![egui::Event::PointerMoved(pos)]);
            frame(&mut app, vec![button(pos, primary, true)]);
            frame(&mut app, vec![button(pos, primary, false)]);
            assert!(!app.declick_clip_edges, "the click turned it off");

            // It is saved with the project, and reopened.
            let dir = std::env::temp_dir()
                .join(format!("slimphonic_declick_switch_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            app.save_project_as(dir.clone(), None).expect("save");
            let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
            assert!(reopened.declick_clip_edges);
            reopened.open_project(dir.clone()).expect("open");
            assert!(!reopened.declick_clip_edges);
            std::fs::remove_dir_all(&dir).ok();
        });
    }

    #[test]
    fn the_four_transport_buttons_keep_one_size_whatever_is_on() {
        crate::settings::with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = SlimphonicApp::new(ctx.clone(), None, None);
            for (playing, recording, metronome) in [
                (false, false, false),
                (true, false, false),
                (false, true, false),
                (false, false, true),
                (true, true, true),
            ] {
                app.playing = playing;
                app.recording = recording;
                app.metronome_enabled = metronome;
                let output = top_bar_frame(&ctx, &mut app);
                let rects = transport_rects(&ctx, &output);
                assert_eq!(
                    rects.len(),
                    4,
                    "{playing} {recording} {metronome}: {rects:?}"
                );
                let top = rects[0].0.top();
                assert!(
                    rects.iter().all(|(r, _)| (r.top() - top).abs() < 0.01),
                    "{rects:?}"
                );
            }
        });
    }

    #[test]
    fn the_metronome_button_is_filled_with_the_accent_only_while_on() {
        crate::settings::with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = SlimphonicApp::new(ctx.clone(), None, None);
            app.metronome_enabled = false;
            let output = top_bar_frame(&ctx, &mut app);
            let off = transport_rects(&ctx, &output)[3].1;
            assert_eq!(off, ctx.global_style().visuals.widgets.inactive.bg_fill);
            app.metronome_enabled = true;
            let output = top_bar_frame(&ctx, &mut app);
            assert_eq!(
                transport_rects(&ctx, &output)[3].1,
                theme::palette().daw_accent
            );
        });
    }

    #[test]
    fn the_undo_pair_in_the_top_menu_is_the_compact_pair() {
        crate::settings::with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = SlimphonicApp::new(ctx.clone(), None, None);
            let output = top_bar_frame(&ctx, &mut app);
            let undo = text_rect(&output, icons::UNDO).expect("the Undo glyph");
            let redo = text_rect(&output, icons::REDO).expect("the Redo glyph");
            // The 44 px buttons put the glyphs 44+ px apart; the compact pair sits closer.
            let gap = redo.center().x - undo.center().x;
            assert!(gap < 44.0, "{gap}");
        });
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn the_resident_pages_are_the_second_statm_field() {
        assert_eq!(
            parse_statm_resident_pages("12345 678 90 1 0 2 0"),
            Some(678)
        );
        assert_eq!(parse_statm_resident_pages("junk"), None);
        assert_eq!(parse_statm_resident_pages("1 x 3"), None);
        assert_eq!(parse_statm_resident_pages(""), None);
    }

    #[test]
    fn the_links_button_follows_the_midi_devices_button_and_the_status_bar_has_none() {
        crate::settings::with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = SlimphonicApp::new(ctx.clone(), None, None);
            let output = top_bar_frame(&ctx, &mut app);
            let links = text_rect(&output, "Links").expect("the Links button");
            let midi = text_rect(&output, "MIDI").expect("the MIDI devices button");
            assert!(links.left() >= midi.right(), "{links:?} {midi:?}");
            assert!((links.center().y - midi.center().y).abs() < 1.0);
            assert!(
                text_rect(&output, "Link").is_none(),
                "no Link in the Status bar"
            );
        });
    }

    /// The means are kept only while the popup is open: closing it forgets
    /// them, so the next open starts its window from nothing.
    #[test]
    fn closing_the_popup_forgets_the_means() {
        crate::settings::with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = SlimphonicApp::new(ctx.clone(), None, None);
            let idx = app.add_track(crate::InstrumentKind::Bus);
            let track = app.tracks[idx].track.clone();
            let gate = crate::plugin_library::bundled_clap("slimphonic_gate", "gate.clap");
            let info = crate::clap_host::plugins_in_file(&gate)
                .expect("the bundled plugin scans")
                .remove(0);
            app.add_effect_to_chain(
                &track.effects,
                &crate::AnyPluginInfo::from_arc(std::sync::Arc::new(info)),
            );
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 800.0));
            let mut time = 0.0;
            let mut frame = |app: &mut SlimphonicApp, events: Vec<egui::Event>| {
                time += f64::from(FRAME);
                let input = egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(time),
                    events,
                    ..Default::default()
                };
                crate::headless_frame::run_frame(&ctx, input, |ui| app.draw_top_bar(ui))
            };
            let click = |pos| {
                let button = |pressed| egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                };
                [
                    vec![egui::Event::PointerMoved(pos), button(true)],
                    vec![button(false)],
                ]
            };
            let output = frame(&mut app, Vec::new());
            let cpu = text_rect(&output, "CPU").expect("the CPU button").center();
            for events in click(cpu) {
                frame(&mut app, events);
            }
            let mut open = frame(&mut app, Vec::new());
            for _ in 0..3 {
                open = frame(&mut app, Vec::new());
            }
            assert_eq!(
                app.perf.plugin_cpu_averages.len(),
                1,
                "the Gate's mean, while open"
            );
            let title = text_rect(&open, "CPU Load").expect("the title");
            let total = text_rect(&open, "0.0%").expect("the total, right-aligned");
            assert!(total.left() > title.right(), "{title:?} {total:?}");
            assert!(
                app.perf.cpu_total_average.mean().is_some(),
                "the total's mean, while open"
            );
            let memory = text_rect(&open, "Memory").expect("the Memory row");
            assert!(total.bottom() < memory.top(), "{total:?} {memory:?}");

            // A click outside closes it.
            for events in click(egui::pos2(800.0, 700.0)) {
                frame(&mut app, events);
            }
            frame(&mut app, Vec::new());
            assert!(
                app.perf.plugin_cpu_averages.is_empty(),
                "forgotten on close"
            );
            assert!(app.perf.cpu_total_average.mean().is_none(), "the total too");
        });
    }
}

#[cfg(test)]
mod dropout_summary_tests {
    use crate::audio::{dropout_reading, dropout_total, DropoutCounters, Reading};
    use std::sync::atomic::Ordering;

    /// A snapshot where counter `i` holds `1 << i`, so a sum names its members.
    fn distinct_snapshot() -> crate::audio::DropoutSnapshot {
        let mut snapshot = DropoutCounters::default().snapshot();
        for (i, (_, n)) in snapshot.iter_mut().enumerate() {
            *n = 1 << i;
        }
        snapshot
    }

    #[test]
    fn the_popup_heading_is_the_sum_of_the_four_readings() {
        let snapshot = distinct_snapshot();
        let readings: u64 = Reading::ALL
            .iter()
            .map(|r| dropout_reading(&snapshot, *r))
            .sum();
        assert_eq!(readings, dropout_total(&snapshot));
        assert!(readings > 0);
    }

    #[test]
    fn a_stream_error_counts_in_the_heading_and_in_other_lost_audio() {
        let counters = DropoutCounters::default();
        counters.stream_errors.fetch_add(1, Ordering::Relaxed);
        let snapshot = counters.snapshot();
        assert_eq!(dropout_total(&snapshot), 1);
        assert_eq!(dropout_reading(&snapshot, Reading::OtherAudio), 1);
    }
}

#[cfg(test)]
mod overdub_label_tests {
    use crate::app_midi_record::overdub_label_shown;

    #[test]
    fn overdub_label_only_with_loop_and_midi_take() {
        assert!(overdub_label_shown(true, true, false));
        assert!(!overdub_label_shown(false, true, false), "no MIDI take");
        assert!(!overdub_label_shown(true, false, false), "no loop range");
        assert!(
            !overdub_label_shown(true, true, true),
            "audio records: no wrap"
        );
    }
}

#[cfg(test)]
mod workers_text_tests {
    use super::workers_text;

    /// The line counts the workers the mixer can use, never the pool's spare one, and
    /// flags a shortfall only when RealtimeKit refused one of those.
    #[test]
    fn the_workers_line_counts_only_the_usable_workers() {
        assert_eq!(
            workers_text(5, 5),
            ("5 of 5 workers real-time".to_string(), false)
        );
        assert_eq!(
            workers_text(3, 5),
            ("3 of 5 workers real-time".to_string(), true)
        );
        assert!(!workers_text(0, 0).1);
        assert!(workers_text(0, 0).0.starts_with("no workers"));
    }
}

#[cfg(test)]
mod tempo_field_tests {
    use crate::SlimphonicApp;
    use eframe::egui;

    /// One frame of the field alone: its rect and every string painted.
    fn frame(
        ctx: &egui::Context,
        app: &mut SlimphonicApp,
        events: Vec<egui::Event>,
    ) -> (egui::Rect, String) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            events,
            ..Default::default()
        };
        let mut rect = egui::Rect::NOTHING;
        let output = crate::headless_frame::run_frame(ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                rect = ui.horizontal(|ui| app.draw_tempo_field(ui)).response.rect;
            });
        });
        let mut text = String::new();
        for clipped in &output.shapes {
            if let egui::epaint::Shape::Text(t) = &clipped.shape {
                text.push_str(t.galley.text());
            }
        }
        (rect, text)
    }

    #[test]
    fn the_tempo_field_keeps_one_width_at_any_tempo() {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        let mut widths = Vec::new();
        for bpm in [40.0, 120.25, 300.0] {
            app.tempo_bpm = bpm;
            frame(&ctx, &mut app, Vec::new());
            widths.push(frame(&ctx, &mut app, Vec::new()).0.width());
        }
        assert!(widths[0] > 20.0, "{widths:?}");
        assert!(
            widths.iter().all(|w| (w - widths[0]).abs() < 0.5),
            "{widths:?}"
        );
    }

    #[test]
    fn the_tempo_field_shows_one_decimal_and_focus_alone_keeps_the_tempo() {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        app.tempo_bpm = 120.25;
        frame(&ctx, &mut app, Vec::new());
        let (rect, text) = frame(&ctx, &mut app, Vec::new());
        assert!(text.contains("120.3 BPM"), "{text:?}");
        let click = |ctx: &egui::Context, app: &mut SlimphonicApp, pos: egui::Pos2| {
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(ctx, app, vec![egui::Event::PointerMoved(pos)]);
            frame(ctx, app, vec![button(true)]);
            frame(ctx, app, vec![button(false)]);
        };
        click(&ctx, &mut app, rect.center());
        frame(&ctx, &mut app, Vec::new());
        assert!(ctx.memory(|m| m.focused()).is_some(), "the field has focus");
        frame(&ctx, &mut app, Vec::new());
        click(&ctx, &mut app, egui::pos2(900.0, 700.0));
        frame(&ctx, &mut app, Vec::new());
        assert!(ctx.memory(|m| m.focused()).is_none(), "focus left");
        assert_eq!(app.tempo_bpm, 120.25);
    }
}

#[cfg(test)]
mod stream_change_tests {
    use super::*;

    #[test]
    fn the_audio_popup_refuses_a_stream_change_only_while_a_take_runs() {
        assert_eq!(stream_change_blocked_reason(false, true), None);
        assert_eq!(
            stream_change_blocked_reason(true, true),
            Some("Stop recording first.")
        );
    }

    #[test]
    fn buffer_label_in_each_state() {
        assert_eq!(
            buffer_label(Some(128), Some(1024)),
            "requested 128 / running 1024"
        );
        assert_eq!(buffer_label(Some(512), Some(512)), "512");
        assert_eq!(buffer_label(Some(512), None), "512");
        assert_eq!(buffer_label(None, Some(1024)), "1024 (Default)");
        assert_eq!(buffer_label(None, None), "Default");
    }

    #[test]
    fn the_default_status_line_needs_an_active_force() {
        assert_eq!(applied_buffer_status(None, false), None);
        assert!(applied_buffer_status(None, true).is_some_and(|s| s.contains("reopens")));
    }

    #[test]
    fn a_no_rebuild_buffer_change_is_allowed_during_a_take() {
        assert_eq!(stream_change_blocked_reason(true, false), None);
        assert!(applied_buffer_status(Some(256), false).is_some_and(|s| s.contains("every app")));
        assert!(applied_buffer_status(None, true).is_some_and(|s| s.contains("reopens")));
        assert_eq!(applied_buffer_status(None, false), None);
    }

    #[test]
    fn the_backend_row_offers_retry_only_on_a_fallback_under_auto() {
        use crate::audio_backend::auto::BackendPolicy;
        let cpal = crate::audio_backend::cpal::CpalBackend::NAME;
        let jack = crate::audio_backend::BackendId::Jack.name();
        let on_preferred = backend_row_state(BackendPolicy::Auto, jack, false, jack);
        assert_eq!(on_preferred.label, "Auto (running JACK)");
        assert!(!on_preferred.retry_shown && !on_preferred.read_only);
        let fallen = backend_row_state(BackendPolicy::Auto, cpal, false, jack);
        assert_eq!(fallen.label, "Auto (running ALSA)");
        assert!(fallen.retry_shown);
        let pinned = backend_row_state(BackendPolicy::Only(jack), cpal, false, jack);
        assert_eq!(pinned.label, "JACK");
        assert!(!pinned.retry_shown, "a pinned choice never falls back");
        let forced = backend_row_state(BackendPolicy::Only(jack), jack, true, jack);
        assert!(forced.read_only && !forced.retry_shown);
        assert!(backend_row_state(BackendPolicy::Auto, cpal, true, jack).read_only);
    }
}

#[cfg(test)]
mod status_bar_tests {
    use super::cpu_popup_tests::text_rect;
    use crate::SlimphonicApp;
    use eframe::egui;

    static FRAMES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);

    fn frame(
        ctx: &egui::Context,
        app: &mut SlimphonicApp,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 800.0),
            )),
            // Each frame later than the last, so egui sees the press and the release apart.
            time: Some(FRAMES.fetch_add(1, std::sync::atomic::Ordering::Relaxed) as f64 * 0.05),
            events,
            ..Default::default()
        };
        crate::headless_frame::run_frame(ctx, input, |ui| app.draw_top_bar(ui))
    }

    /// The colour the frame painted `wanted` in.
    fn text_color(output: &egui::FullOutput, wanted: &str) -> egui::Color32 {
        fn find(shape: &egui::Shape, wanted: &str) -> Option<egui::Color32> {
            match shape {
                egui::Shape::Text(t) if t.galley.text() == wanted => {
                    Some(t.galley.job.sections[0].format.color)
                }
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| find(s, wanted)),
                _ => None,
            }
        }
        output
            .shapes
            .iter()
            .find_map(|c| find(&c.shape, wanted))
            .unwrap_or_else(|| panic!("{wanted:?} was not painted"))
    }

    #[test]
    fn the_bar_draws_each_severity_in_its_colour() {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        let palette = crate::theme::palette();
        app.status.info("an info");
        let output = frame(&ctx, &mut app, Vec::new());
        assert_eq!(
            text_color(&output, "an info"),
            ctx.global_style().visuals.text_color()
        );
        app.status.warn("a warning");
        let output = frame(&ctx, &mut app, Vec::new());
        assert_eq!(text_color(&output, "a warning"), palette.status_warn);
        app.status.error("an error");
        let output = frame(&ctx, &mut app, Vec::new());
        assert_eq!(text_color(&output, "an error"), palette.status_error);
    }

    #[test]
    fn a_click_on_the_status_bar_clears_a_warning() {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        app.status.warn("a warning");
        let output = (0..4)
            .map(|_| frame(&ctx, &mut app, Vec::new()))
            .last()
            .unwrap();
        let at = text_rect(&output, "a warning").expect("painted").center();
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&ctx, &mut app, vec![egui::Event::PointerMoved(at)]);
        frame(&ctx, &mut app, vec![button(true)]);
        assert!(app.status.text().is_some(), "a press alone keeps it");
        frame(&ctx, &mut app, vec![button(false)]);
        assert_eq!(app.status.text(), None);
    }
}

#[cfg(test)]
mod folder_picker_escape_tests {
    use crate::SlimphonicApp;
    use eframe::egui;

    #[test]
    fn escape_closes_the_folder_picker() {
        let ctx = crate::fonts::context();
        crate::headless_frame::draw_viewports_in_the_frame(&ctx);
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        app.file_open();
        let frame = |app: &mut SlimphonicApp, events| {
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            crate::headless_frame::run_frame(&ctx, input, |ui| {
                app.draw_folder_picker_window(ui.ctx());
            });
        };
        frame(&mut app, Vec::new());
        assert!(app.folder_picker.is_some());
        frame(
            &mut app,
            vec![crate::ui::widgets::modal_tests::key(egui::Key::Escape)],
        );
        assert!(app.folder_picker.is_none());
    }
}
