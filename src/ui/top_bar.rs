//! The top bar (transport, tempo, time signature, grid, buffer size, MIDI
//! port), the slim feedback row beneath it, and the New/Open folder-picker
//! window those buttons launch.

use std::path::PathBuf;

use eframe::egui;

use super::widgets::{vu_light_ui, KnobSize};
use crate::{name_color, theme, ClipRef, DragPayload, SlimphonyApp, BUFFER_SIZE_OPTIONS, TIME_SIG_PRESETS};

#[derive(Clone, Copy, PartialEq)]
enum PickerMode {
    New,
    Open,
}

/// A folder-navigation window used for both "New Project" (pick or create
/// an empty folder) and "Open Project" (pick a folder containing
/// `project.json`) — built on our own in-app directory browsing rather
/// than a native OS dialog, keeping the project's zero-GTK/Qt dependency
/// footprint intact.
pub(crate) struct FolderPicker {
    mode: PickerMode,
    current_dir: PathBuf,
    new_folder_name: String,
}

enum PickerAction {
    Confirm(PathBuf),
    Cancel,
}

impl SlimphonyApp {
    pub(crate) fn draw_top_bar(&mut self, ctx: &egui::Context) {
        let top_bar_frame = egui::Frame::side_top_panel(&ctx.style()).inner_margin(egui::Margin { left: 10.0, right: 10.0, top: 10.0, bottom: 8.0 });
        egui::TopBottomPanel::top("top_bar").frame(top_bar_frame).show(ctx, |ui| {
            ui.horizontal(|ui| {
                if ui.button("New").on_hover_text("Start a new project in an empty folder").clicked() {
                    self.folder_picker = Some(FolderPicker {
                        mode: PickerMode::New,
                        current_dir: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
                        new_folder_name: String::new(),
                    });
                }
                if ui.button("Open").on_hover_text("Open a project folder").clicked() {
                    self.folder_picker = Some(FolderPicker {
                        mode: PickerMode::Open,
                        current_dir: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
                        new_folder_name: String::new(),
                    });
                }
                if ui.button("Save").on_hover_text("Save the project").clicked() {
                    if self.project_dir.is_some() {
                        self.status_message = match self.save_project() {
                            Ok(()) => Some("Project saved.".to_string()),
                            Err(e) => Some(format!("Save failed: {e}")),
                        };
                    } else {
                        self.folder_picker = Some(FolderPicker {
                            mode: PickerMode::New,
                            current_dir: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
                            new_folder_name: String::new(),
                        });
                    }
                }

                ui.separator();

                // App-level undo/redo (track/instrument/MIDI-clip
                // structural actions — see `AppSnapshot`). Ctrl+Z / Ctrl+Y
                // do the same thing; each open piano roll has its own,
                // separate undo history for note edits.
                ui.add_enabled_ui(!self.app_undo_stack.is_empty(), |ui| {
                    if ui.button("↶").on_hover_text("Undo (Ctrl+Z)").clicked() {
                        self.undo();
                    }
                });
                ui.add_enabled_ui(!self.app_redo_stack.is_empty(), |ui| {
                    if ui.button("↷").on_hover_text("Redo (Ctrl+Y)").clicked() {
                        self.redo();
                    }
                });

                ui.separator();

                // One play/stop toggle rather than separate play/pause and
                // stop buttons — there's no pause state, so showing both
                // never made sense. Space bar does the same thing, except
                // while some other widget (a text field, a rename) wants
                // the keyboard.
                let space_toggled = !ctx.wants_keyboard_input() && ctx.input(|i| i.key_pressed(egui::Key::Space));
                let icon = if self.playing { "⏹" } else { "▶" };
                let hover = if self.playing { "Stop (Space)" } else { "Play (Space)" };
                // A fixed min width — "⏹" and "▶" aren't the same glyph
                // width, so a plain `ui.button(icon)` visibly resized the
                // button (and everything after it) every time playback
                // toggled.
                let play_button_size = egui::vec2(28.0, ui.spacing().interact_size.y);
                if ui.add_sized(play_button_size, egui::Button::new(icon)).on_hover_text(hover).clicked() || space_toggled {
                    self.toggle_playback();
                }
                let record_button = egui::Button::new("⏺").fill(if self.recording {
                    theme::palette().record_active
                } else {
                    ui.visuals().widgets.inactive.bg_fill
                });
                if ui
                    .add(record_button)
                    .on_hover_text("Recording not implemented yet")
                    .clicked()
                {
                    self.recording = !self.recording;
                }

                ui.separator();

                ui.label("Tempo");
                ui.add(egui::DragValue::new(&mut self.tempo_bpm).speed(0.5).range(20.0..=300.0).suffix(" BPM"));

                ui.separator();

                ui.label("Time Sig");
                let time_sig_label = format!("{}/{}", self.time_sig_num, self.time_sig_den);
                egui::ComboBox::from_id_salt("time_sig_combo").width(42.0).selected_text(time_sig_label).show_ui(ui, |ui| {
                    for (num, den) in TIME_SIG_PRESETS {
                        let is_selected = self.time_sig_num == num && self.time_sig_den == den;
                        if ui.selectable_label(is_selected, format!("{num}/{den}")).clicked() {
                            self.time_sig_num = num;
                            self.time_sig_den = den;
                        }
                    }
                });

                ui.separator();

                ui.label("Grid");
                super::grid_division_combo(ui, "grid_division_combo", Some(42.0), &mut self.grid_division);
                ui.toggle_value(&mut self.snap_enabled, "Snap").on_hover_text("Snap new clips to the grid");

                ui.separator();

                // Lets a plugin-heavy chain (or just a slower machine) get
                // more headroom per callback — cpal rebuilds the whole
                // stream on change, but every track/effect/transport Arc
                // carries straight over untouched, so nothing resets.
                ui.label("Buffer").on_hover_text("Audio callback size — raise this if plugins cause crackling/underruns");
                let buffer_label = match self.buffer_size_frames {
                    Some(n) => format!("{n}"),
                    // "Default" was requested — show the size it actually
                    // resolved to (measured from the running stream) once
                    // known, rather than the meaningless word "Default".
                    None => match self.audio.as_ref().and_then(|a| a.observed_buffer_frames()) {
                        Some(n) => format!("{n} (Default)"),
                        None => "Default".to_string(),
                    },
                };
                egui::ComboBox::from_id_salt("buffer_size_combo").width(64.0).selected_text(buffer_label).show_ui(ui, |ui| {
                    for option in BUFFER_SIZE_OPTIONS {
                        let label = match option {
                            Some(n) => format!("{n}"),
                            None => "Default".to_string(),
                        };
                        if ui.selectable_label(self.buffer_size_frames == option, label).clicked() && self.buffer_size_frames != option {
                            if let Some(audio) = &mut self.audio {
                                match audio.set_buffer_size(option) {
                                    Ok(()) => {
                                        self.buffer_size_frames = audio.buffer_size_frames;
                                        self.status_message = None;
                                    }
                                    Err(e) => self.status_message = Some(format!("Failed to change buffer size: {e}")),
                                }
                            }
                        }
                    }
                });

                // No label, per the user's own spec — just the value
                // and a hover tooltip explaining it. Placed here, next
                // to Buffer, since there's no separate "sample rate"
                // dropdown for it to sit beside (the sample rate itself
                // is auto-picked at startup — see
                // `audio::pick_target_sample_rate` — not a user-facing
                // control).
                egui::ComboBox::from_id_salt("oversampling_combo")
                    .width(40.0)
                    .selected_text(format!("{}x", self.oversampling_factor))
                    .show_ui(ui, |ui| {
                        for option in [1, 2, 4, 8] {
                            if ui.selectable_label(self.oversampling_factor == option, format!("{option}x")).clicked() {
                                self.oversampling_factor = option;
                            }
                        }
                    })
                    .response
                    .on_hover_text("DAW audio processing quality (oversampling)");

                // A round "light" reading how heavy the audio callback's
                // own processing load is (`AudioEngine::cpu_load_percent`
                // — the block's own wall-clock render time against its
                // real-time budget, not overall system CPU usage). Reuses
                // the generic VU-meter visual (`widgets::vu_light_ui`)
                // for a non-loudness signal, per the plan's own spec:
                // black at rest, sliding through green/yellow/orange/red
                // as load climbs (`name_color::cpu_load_color`),
                // flickering white once it's pegged at/over 100% — the
                // same overload cue `vu_knob_ui` uses for clipping.
                let cpu_dt = ui.input(|i| i.stable_dt);
                let cpu_load = self.audio.as_ref().map(|a| a.cpu_load_percent()).unwrap_or(0.0);
                let held_cpu_load = self.cpu_load_peak_hold.update(cpu_load, cpu_dt);
                let cpu_fill = name_color::cpu_load_color(held_cpu_load / 100.0);
                let cpu_overloaded = held_cpu_load >= 100.0;
                vu_light_ui(ui, egui::Id::new("cpu_load_light"), KnobSize::S, cpu_fill, cpu_overloaded).on_hover_text(format!("CPU load: {held_cpu_load:.0}%"));

                ui.separator();

                // Temporary, dev-only: toggles the "Parameters (debug)"
                // window (see `draw_parameters_debug_window`) — lists
                // every `parameters::Parameter` currently in the session
                // so the automation plan's phase 1/2 parameter
                // abstraction is visually verifiable ahead of the real
                // automation-track UI. Remove this button (and the
                // window it opens) once that UI exists.
                ui.toggle_value(&mut self.show_parameters_debug, "Params").on_hover_text("Debug: list every automatable Parameter (temporary, remove once real automation UI exists)");

                ui.separator();

                ui.label("MIDI In:");
                self.midi.auto_connect();
                let current = self.midi.connected_port_name().unwrap_or("— none —").to_string();
                egui::ComboBox::from_id_salt("midi_port_combo").selected_text(current).show_ui(ui, |ui| {
                    let ports = self.midi.available_ports();
                    if ports.is_empty() {
                        ui.weak("No MIDI devices found");
                    }
                    for port in ports {
                        let is_selected = self.midi.connected_port_name() == Some(port.as_str());
                        if ui.selectable_label(is_selected, &port).clicked() {
                            if let Err(e) = self.midi.select_port(&port) {
                                self.status_message = Some(format!("MIDI connect failed: {e}"));
                            }
                        }
                    }
                });

                if let Some(event_text) = self.midi.last_event_text() {
                    ui.add_space(6.0);
                    ui.monospace(event_text);
                }

                if let Some(err) = &self.audio_error {
                    ui.separator();
                    ui.colored_label(theme::palette().status_error, "⚠ no audio device")
                        .on_hover_text(err.as_str());
                }
            });
        });

        // A slim row for transient feedback (load/connect failures, drag
        // status) — kept separate from the bottom panel, which now holds
        // only filters/routing for the selected track.
        egui::TopBottomPanel::top("feedback_row").exact_height(22.0).show(ctx, |ui| {
            ui.horizontal(|ui| {
                if let Some(msg) = &self.status_message {
                    ui.colored_label(theme::palette().status_error, msg);
                } else if let Some(payload) = &self.dragging {
                    let what = match payload {
                        DragPayload::Wav(wav) => wav.file_name().unwrap_or_default().to_string_lossy().to_string(),
                        DragPayload::MidiInstance { .. } | DragPayload::MidiFromLibrary(_) => self.dragged_midi_name(payload),
                        DragPayload::SampleInstance { .. } => "sample clip".to_string(),
                        DragPayload::Plugin(plugin) => plugin.name().to_string(),
                        DragPayload::RouteConnection { .. } => "connection".to_string(),
                        DragPayload::TrackReorder { .. } => "track".to_string(),
                    };
                    let hint = match payload {
                        DragPayload::Plugin(p) if !p.is_instrument() => "drop on the selected track or Master's effect chain",
                        DragPayload::RouteConnection { .. } => "drop on Master's dot or a bus track's dot",
                        DragPayload::TrackReorder { .. } => "drop on another track row to move it there",
                        _ => "drop on a track row or the + slot",
                    };
                    ui.weak(format!("Dragging {what} — {hint}"));
                } else if let Some(clip_ref) = self.loaded_clip {
                    let name = match clip_ref {
                        ClipRef::Midi(id) => self.midi_library.iter().find(|c| c.id == id).map(|c| c.name.clone()),
                        ClipRef::Sample(id) => self.sample_library.iter().find(|c| c.id == id).map(|c| c.name.clone()),
                    };
                    if let Some(name) = name {
                        ui.weak(format!("Loaded: {name} — click a track to place another instance"));
                    }
                }
            });
        });
    }

    /// Temporary, dev-only: lists every `parameters::Parameter` currently
    /// in the session (each track's own volume/pan, plus its instrument's
    /// CLAP params if it hosts one) with its live value — see
    /// `show_parameters_debug`'s own doc comment. Remove this window once
    /// the real automation-track target picker (`plans/D.Automation.md`
    /// phase 4) exists; it exists purely to make phase 1/2's parameter
    /// abstraction visually verifiable before then.
    pub(crate) fn draw_parameters_debug_window(&mut self, ctx: &egui::Context) {
        if !self.show_parameters_debug {
            return;
        }
        let params = crate::parameters::list_parameters(&self.tracks);
        egui::Window::new("Parameters (debug)").open(&mut self.show_parameters_debug).default_width(360.0).show(ctx, |ui| {
            if params.is_empty() {
                ui.weak("No tracks yet — add one to see its parameters here.");
                return;
            }
            // Phase 3's own "hardcode a target/clip in code and confirm a
            // knob visibly moves on its own during playback" verification
            // step (`plans/D.Automation.md`) — no automation-track UI
            // exists yet, so this button is the only way to get one into
            // the audio engine at all. Remove alongside the rest of this
            // window once the real target picker/clip editor exist.
            if ui.button("Install demo automation on first track's Volume").on_hover_text("Ramps the first track's mixer Volume knob 20% -> 120% -> 20% over the first 8 beats of playback (repeats if the project loops within that span)").clicked() {
                if let (Some(audio), Some(first_track)) = (&self.audio, self.tracks.first()) {
                    use crate::automation::{AutomationClip, AutomationPoint, AutomationTrack, CurveKind};
                    let mut demo = AutomationTrack::new(1, "Demo: Volume ramp");
                    demo.target = Some(crate::parameters::ParameterId::TrackVolume(first_track.id));
                    demo.clips.push(AutomationClip {
                        id: 1,
                        start_beats: 0.0,
                        length_beats: 8.0,
                        points: vec![
                            AutomationPoint { time_beats: 0.0, value: 20.0, curve: CurveKind::Linear },
                            AutomationPoint { time_beats: 4.0, value: crate::VOLUME_MAX, curve: CurveKind::Linear },
                            AutomationPoint { time_beats: 8.0, value: 20.0, curve: CurveKind::Linear },
                        ],
                    });
                    audio.set_automation_tracks(vec![demo]);
                    self.status_message = Some(format!("Demo automation installed on \"{}\" — press Play to see its Volume knob move on its own.", first_track.name));
                }
            }
            ui.separator();
            egui::ScrollArea::vertical().max_height(400.0).show(ui, |ui| {
                egui::Grid::new("parameters_debug_grid").num_columns(3).striped(true).show(ui, |ui| {
                    ui.strong("Parameter");
                    ui.strong("Value");
                    ui.strong("Id");
                    ui.end_row();
                    for param in &params {
                        ui.label(&param.display_name);
                        ui.label(param.format.display(param.get()));
                        ui.weak(format!("{:?}", param.id));
                        ui.end_row();
                    }
                });
            });
        });
    }

    /// Draws the New/Open folder-picker window, if one is active. Unlike
    /// the instrument/piano-roll windows, this one does *not* close when
    /// the main window regains focus — it behaves like a modal dialog you
    /// explicitly confirm or cancel, not a transient view.
    pub(crate) fn draw_folder_picker_window(&mut self, ctx: &egui::Context) {
        let Some(picker) = &mut self.folder_picker else { return };
        let mode = picker.mode;
        let title = match mode {
            PickerMode::New => "New Project — Choose an Empty Folder",
            PickerMode::Open => "Open Project — Choose a Project Folder",
        };
        let confirm_label = match mode {
            PickerMode::New => "Use This Folder",
            PickerMode::Open => "Open This Folder",
        };
        let builder = egui::ViewportBuilder::default().with_title(title).with_inner_size([440.0, 400.0]);
        let viewport_id = egui::ViewportId::from_hash_of("folder_picker");

        let mut action: Option<PickerAction> = None;

        ctx.show_viewport_immediate(viewport_id, builder, |ctx, _class| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if ui.button("⬆").on_hover_text("Up one directory").clicked() {
                        if let Some(parent) = picker.current_dir.parent() {
                            picker.current_dir = parent.to_path_buf();
                        }
                    }
                    ui.add(egui::Label::new(picker.current_dir.display().to_string()).truncate());
                });
                ui.separator();

                egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                    if let Ok(read_dir) = std::fs::read_dir(&picker.current_dir) {
                        let mut dirs: Vec<PathBuf> = read_dir.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
                        dirs.sort();
                        for d in dirs {
                            let name = d.file_name().unwrap_or_default().to_string_lossy().to_string();
                            let is_project = d.join("project.json").exists();
                            let label = if is_project { format!("📁 {name}  (project)") } else { format!("📁 {name}") };
                            if ui.selectable_label(false, label).clicked() {
                                picker.current_dir = d;
                            }
                        }
                    }
                });

                ui.separator();
                ui.horizontal(|ui| {
                    ui.label("New folder:");
                    ui.text_edit_singleline(&mut picker.new_folder_name);
                    if ui.button("Create").clicked() && !picker.new_folder_name.trim().is_empty() {
                        let new_dir = picker.current_dir.join(picker.new_folder_name.trim());
                        if std::fs::create_dir_all(&new_dir).is_ok() {
                            picker.current_dir = new_dir;
                            picker.new_folder_name.clear();
                        }
                    }
                });

                ui.separator();
                ui.horizontal(|ui| {
                    if ui.button(confirm_label).clicked() {
                        action = Some(PickerAction::Confirm(picker.current_dir.clone()));
                    }
                    if ui.button("Cancel").clicked() {
                        action = Some(PickerAction::Cancel);
                    }
                });
            });
            if ctx.input(|i| i.viewport().close_requested()) {
                action = Some(PickerAction::Cancel);
            }
        });

        match action {
            Some(PickerAction::Confirm(dir)) => {
                self.folder_picker = None;
                let result = match mode {
                    PickerMode::New => self.start_new_project(dir),
                    PickerMode::Open => self.open_project(dir),
                };
                self.status_message = match result {
                    Ok(()) => Some("Project ready.".to_string()),
                    Err(e) => Some(e),
                };
            }
            Some(PickerAction::Cancel) => {
                self.folder_picker = None;
            }
            None => {}
        }
    }
}
