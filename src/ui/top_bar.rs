//! The top bar (transport, tempo, time signature, grid, buffer size, MIDI
//! port), the slim feedback row beneath it, and the New/Open folder-picker
//! window those buttons launch.

use crate::lock::LockIgnorePoison;
use std::path::PathBuf;

use eframe::egui;

use super::widgets::{daw_toggle_button, scale_keyboard_picker_button, vu_light_ui, KnobSize};
use crate::{
    audio, metering, name_color, theme, ClipRef, DragPayload, InstrumentSlot, SlimphonicApp,
    BUFFER_SIZE_OPTIONS, TIME_SIG_PRESETS,
};

/// One row of the CPU dropdown: a stable id for its `PeakHold`, a label,
/// and the raw reading.
struct PluginCpuReading {
    id: String,
    label: String,
    raw_percent: f32,
}

#[derive(Clone, Copy, PartialEq)]
enum PickerMode {
    New,
    Open,
}

/// The folder-navigation window for New/Open Project, built in-app so
/// there's no GTK/Qt dialog dependency.
pub(crate) struct FolderPicker {
    mode: PickerMode,
    current_dir: PathBuf,
    new_folder_name: String,
}

enum PickerAction {
    Confirm(PathBuf),
    Cancel,
}

impl SlimphonicApp {
    pub(crate) fn draw_top_bar(&mut self, ctx: &egui::Context) {
        let top_bar_frame = egui::Frame::side_top_panel(&ctx.style()).inner_margin(egui::Margin {
            left: 10.0,
            right: 10.0,
            top: 10.0,
            bottom: 8.0,
        });
        egui::TopBottomPanel::top("top_bar")
            .frame(top_bar_frame)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    self.draw_file_menu(ui);

                    ui.separator();

                    // App-level undo/redo (Ctrl+Z / Ctrl+Y); each piano roll has its
                    // own history. Plain text, not "↶"/"↷": those glyphs aren't in
                    // egui's font and rendered as tofu. Fixed size so the pair
                    // matches.
                    let undo_redo_button_size = egui::vec2(44.0, ui.spacing().interact_size.y);
                    ui.add_enabled_ui(!self.app_undo_stack.is_empty(), |ui| {
                        if ui
                            .add_sized(undo_redo_button_size, egui::Button::new("Undo"))
                            .on_hover_text("Undo (Ctrl+Z)")
                            .clicked()
                        {
                            self.undo();
                        }
                    });
                    ui.add_enabled_ui(!self.app_redo_stack.is_empty(), |ui| {
                        if ui
                            .add_sized(undo_redo_button_size, egui::Button::new("Redo"))
                            .on_hover_text("Redo (Ctrl+Y)")
                            .clicked()
                        {
                            self.redo();
                        }
                    });

                    ui.separator();

                    // One play/stop toggle (there's no pause state). Space does the
                    // same everywhere unless a widget wants the keyboard; the Samples
                    // tab used to be an exception, which read as "the spacebar
                    // sometimes doesn't control playback".
                    let space_toggled = !ctx.wants_keyboard_input()
                        && ctx.input(|i| i.key_pressed(egui::Key::Space));
                    let icon = if self.playing { "⏹" } else { "▶" };
                    let hover = if self.playing {
                        "Stop (Space)"
                    } else {
                        "Play (Space)"
                    };
                    // One fixed width shared by Play/Record/Metronome: each
                    // toggles between two glyphs of different natural width
                    // ("⏹"/"▶", the record dot's fill color alone, "♩" on/
                    // off), and without a shared size they'd each resize
                    // slightly on every toggle and drift out of alignment
                    // with each other.
                    let transport_button_size = egui::vec2(28.0, ui.spacing().interact_size.y);
                    if ui
                        .add_sized(transport_button_size, egui::Button::new(icon))
                        .on_hover_text(hover)
                        .clicked()
                        || space_toggled
                    {
                        self.toggle_playback();
                    }
                    if daw_toggle_button(
                        ui,
                        transport_button_size,
                        self.recording,
                        "⏺",
                        None,
                        theme::palette().record_active,
                    )
                    .on_hover_text(
                        "Record on armed tracks (Arm with DAW) whenever the transport plays",
                    )
                    .clicked()
                    {
                        self.recording = !self.recording;
                    }
                    // "♩" (a quarter note, the standard tempo-marking glyph
                    // — "♩ = 120" — rather than a generic music note): a
                    // metronome-shaped icon isn't in egui's bundled font
                    // (confirmed by probing `Fonts::has_glyph` before
                    // picking this one; see `StyleGuideAndTips.md` section
                    // 2's "measure, don't guess" for why that matters after
                    // the earlier tofu-glyph bug on this same row). Toggle
                    // styling matches Snap's own "on" color (`daw_accent`,
                    // the DAW's global `selection.bg_fill`) rather than
                    // Record's red, so two lit buttons side by side still
                    // read as two different things.
                    if daw_toggle_button(
                        ui,
                        transport_button_size,
                        self.metronome_enabled,
                        "♩",
                        None,
                        theme::palette().daw_accent,
                    )
                    .on_hover_text("Metronome click while the transport plays")
                    .clicked()
                    {
                        self.metronome_enabled = !self.metronome_enabled;
                    }

                    ui.separator();

                    ui.add(
                        egui::DragValue::new(&mut self.tempo_bpm)
                            .speed(0.5)
                            .range(20.0..=300.0)
                            .suffix(" BPM"),
                    );

                    let time_sig_label = format!("{}/{}", self.time_sig_num, self.time_sig_den);
                    egui::ComboBox::from_id_salt("time_sig_combo")
                        .width(42.0)
                        .selected_text(time_sig_label)
                        .show_ui(ui, |ui| {
                            for (num, den) in TIME_SIG_PRESETS {
                                let is_selected =
                                    self.time_sig_num == num && self.time_sig_den == den;
                                if ui
                                    .selectable_label(is_selected, format!("{num}/{den}"))
                                    .clicked()
                                {
                                    self.time_sig_num = num;
                                    self.time_sig_den = den;
                                }
                            }
                        });

                    ui.separator();

                    ui.label("Grid");
                    super::grid_division_combo(
                        ui,
                        "grid_division_combo",
                        Some(42.0),
                        &mut self.grid_division,
                    );
                    ui.toggle_value(&mut self.snap_enabled, "Snap")
                        .on_hover_text("Snap new clips to the grid");

                    ui.separator();

                    self.draw_audio_settings_button(ui);

                    ui.separator();

                    self.draw_cpu_button(ui);

                    ui.separator();

                    ui.label("MIDI In:");
                    self.midi.auto_connect(self.preferred_midi_port.as_deref());
                    let current = self
                        .midi
                        .connected_port_name()
                        .unwrap_or("— none —")
                        .to_string();
                    egui::ComboBox::from_id_salt("midi_port_combo")
                        .selected_text(current)
                        .show_ui(ui, |ui| {
                            let ports = self.midi.available_ports();
                            if ports.is_empty() {
                                ui.weak("No MIDI devices found");
                            }
                            for port in ports {
                                let is_selected =
                                    self.midi.connected_port_name() == Some(port.as_str());
                                if ui.selectable_label(is_selected, &port).clicked() {
                                    if let Err(e) = self.midi.select_port(&port) {
                                        self.status_message =
                                            Some(format!("MIDI connect failed: {e}"));
                                    }
                                }
                            }
                        });

                    ui.separator();

                    // Computer keyboard as a scale-locked MIDI keyboard
                    // (`plans/20260923.ComputerKeyboardAsMidi.md`); the
                    // actual key handling lives in
                    // `SlimphonicApp::update()`, next to the app-level
                    // undo/redo block -- this is only the toggle and
                    // the root/scale picker.
                    ui.toggle_value(&mut self.keyboard_as_midi_enabled, "🎹")
                        .on_hover_text(
                            "Play the selected track from the computer keyboard \
                             (QWERTYUIOP / ASDFGHJKL / ZXCVBNM, one octave per row)",
                        );
                    let (root_before, scale_before) = (self.keyboard_root, self.keyboard_scale);
                    scale_keyboard_picker_button(
                        ui,
                        &mut self.keyboard_root,
                        &mut self.keyboard_scale,
                    );
                    if (self.keyboard_root, self.keyboard_scale) != (root_before, scale_before) {
                        let _ = crate::settings::save_computer_keyboard_root_scale(
                            self.keyboard_root,
                            self.keyboard_scale,
                        );
                    }

                    if let Some(err) = &self.audio_error {
                        ui.separator();
                        ui.colored_label(theme::palette().status_error, "⚠ no audio device")
                            .on_hover_text(err.as_str());
                    }
                });
            });

        // A slim row for transient feedback, separate from the bottom panel.
        egui::TopBottomPanel::top("feedback_row")
            .exact_height(22.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    // Right-aligned and claimed first so the left-aligned
                    // messages get what's left. A temporary, dev-facing readout
                    // of the last-touched parameter, plus the MIDI note
                    // monitor (moved here from the menu bar above) --
                    // `right_to_left` adds right-most first, so the monitor
                    // goes in before the separator and "Last touched" to end
                    // up reading, left to right, "Last touched: X | C4 ↓".
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if let Some(event_text) = self.midi.last_event_text() {
                            ui.monospace(event_text);
                            ui.separator();
                        }
                        let text = match &self.last_touched_parameter {
                            Some(touch) => format!("Last touched: {}", touch.display_name),
                            None => "Last touched: —".to_string(),
                        };
                        ui.weak(text);
                    });
                    if let Some(msg) = &self.status_message {
                        ui.colored_label(theme::palette().status_error, msg);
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
                            | DragPayload::MidiFromLibrary(_) => self.dragged_midi_name(payload),
                            DragPayload::Instance {
                                kind: crate::ClipKind::Sample,
                                ..
                            } => "sample clip".to_string(),
                            DragPayload::Instance {
                                kind: crate::ClipKind::Automation,
                                ..
                            }
                            | DragPayload::AutomationFromLibrary(_) => {
                                self.dragged_automation_name(payload)
                            }
                            DragPayload::Plugin(plugin) => plugin.name().to_string(),
                            DragPayload::RouteConnection { .. } => "connection".to_string(),
                            DragPayload::TrackReorder { .. } => "track".to_string(),
                        };
                        let hint = match payload {
                            DragPayload::Plugin(p) if !p.is_instrument() => {
                                "drop on the selected track or Master's effect chain"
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
                    } else if let Some(clip_ref) = self.loaded_clip {
                        let name = match clip_ref {
                            ClipRef::Midi(id) => self
                                .midi_library
                                .iter()
                                .find(|c| c.id == id)
                                .map(|c| c.name.clone()),
                            ClipRef::Sample(id) => self
                                .sample_library
                                .iter()
                                .find(|c| c.id == id)
                                .map(|c| c.name.clone()),
                            ClipRef::Automation(id) => self
                                .automation_library
                                .iter()
                                .find(|c| c.id == id)
                                .map(|c| c.name.clone()),
                        };
                        if let Some(name) = name {
                            ui.weak(format!(
                                "Loaded: {name} — click a track to place another instance"
                            ));
                        }
                    }
                });
            });
    }

    /// The "File" dropdown: New/Open/Save/Export (a placeholder), then
    /// the "Recent" list. New/Open use `FolderPicker`.
    fn draw_file_menu(&mut self, ui: &mut egui::Ui) {
        ui.menu_button("File", |ui| {
            if ui.button("New…").clicked() {
                self.folder_picker = Some(FolderPicker { mode: PickerMode::New, current_dir: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")), new_folder_name: String::new() });
                ui.close_menu();
            }
            if ui.button("Open…").clicked() {
                self.folder_picker = Some(FolderPicker { mode: PickerMode::Open, current_dir: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")), new_folder_name: String::new() });
                ui.close_menu();
            }
            if ui.button("Save").clicked() {
                if self.project_dir.is_some() {
                    self.status_message = match self.save_project() {
                        Ok(()) => Some("Project saved.".to_string()),
                        Err(e) => Some(format!("Save failed: {e}")),
                    };
                } else {
                    self.folder_picker = Some(FolderPicker { mode: PickerMode::New, current_dir: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")), new_folder_name: String::new() });
                }
                ui.close_menu();
            }
            if ui.button("Export…").clicked() {
                self.status_message = Some("Export isn't implemented yet.".to_string());
                ui.close_menu();
            }

            ui.separator();

            let recent = crate::settings::load_recent_projects();
            if recent.is_empty() {
                ui.weak("No recent projects");
            } else {
                for entry in recent {
                    if ui.button(&entry.name).on_hover_text(entry.path.display().to_string()).clicked() {
                        ui.close_menu();
                        // Stat fresh: the file could have been renamed or
                        // deleted since the menu opened.
                        if entry.path.join("project.json").is_file() {
                            self.status_message = match self.open_project(entry.path.clone()) {
                                Ok(()) => Some("Project ready.".to_string()),
                                Err(e) => Some(e),
                            };
                        } else {
                            self.status_message = Some(format!("Can't open \"{}\" — its folder or project.json is missing (renamed or deleted since it was last opened).", entry.name));
                        }
                    }
                }
            }
        });
    }

    /// The "Audio" button and its Sample Rate / Buffer popup. Not
    /// `popup_below_widget`/`menu_button`: both share `Memory::popup`'s
    /// single "open popup" slot, and the nested `ComboBox`es use the same
    /// slot, so clicking either evicted this panel immediately (reported
    /// twice, confirmed with a standalone repro; `PopupCloseBehavior`
    /// can't fix it). This panel keeps its own bool
    /// (`audio_settings_popup_open`), draws a bare `Area`, and dismisses
    /// by hand: Escape, or a click outside both the button and last
    /// frame's panel rect.
    fn draw_audio_settings_button(&mut self, ui: &mut egui::Ui) {
        let button = ui
            .button("Audio")
            .on_hover_text("Sample rate and buffer size");
        if button.clicked() {
            self.audio_settings_popup_open = !self.audio_settings_popup_open;
        }
        if self.audio_settings_popup_open {
            // Suppressed while a nested combo was open last frame: its dropdown
            // is a separate `Area` outside this panel's rect, so a click on an
            // option read as "outside" and closed the panel before the combo
            // applied the value. Escape still always closes.
            let clicked_outside = !self.audio_settings_child_combo_open
                && ui.input(|i| {
                    i.pointer.any_click()
                        && i.pointer.interact_pos().is_some_and(|pos| {
                            !button.rect.contains(pos)
                                && self
                                    .audio_settings_popup_rect
                                    .is_none_or(|r| !r.contains(pos))
                        })
                });
            if clicked_outside || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.audio_settings_popup_open = false;
            }
        }
        if !self.audio_settings_popup_open {
            return;
        }
        let mut child_combo_open = false;
        let frame = egui::Frame::popup(ui.style());
        // `Order::Tooltip`, same reasoning as `widgets::dialog_popup_with`:
        // the Mixer's own routing-cable painter also uses `Order::
        // Foreground` and draws after the top bar every frame, so a
        // same-order top-menu popup could end up drawn under it.
        let area_response = egui::Area::new(ui.make_persistent_id("audio_settings_popup")).kind(egui::UiKind::Popup).order(egui::Order::Tooltip).fixed_pos(button.rect.left_bottom()).pivot(egui::Align2::LEFT_TOP).show(ui.ctx(), |ui| {
            frame.show(ui, |ui| {
            ui.with_layout(egui::Layout::top_down_justified(egui::Align::LEFT), |ui| {
            ui.set_min_width(220.0);
            ui.strong("Audio Settings");
            ui.separator();

            egui::Grid::new("audio_settings_grid").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                // The rate is auto-picked at startup (see
                // `pick_target_sample_rate`); this is the one user override.
                ui.label("Sample Rate").on_hover_text("Output sample rate — changing this rebuilds the audio stream");
                let sr_label = self.audio.as_ref().map(|a| format!("{}", a.sample_rate)).unwrap_or_else(|| "—".to_string());
                let sr_combo = egui::ComboBox::from_id_salt("settings_sample_rate_combo").width(90.0).selected_text(sr_label).show_ui(ui, |ui| {
                    let (current, options): (Option<u32>, Vec<u32>) = match &self.audio {
                        Some(a) => {
                            let (min, max) = a.sample_rate_range();
                            (Some(a.sample_rate), audio::KNOWN_SAMPLE_RATES.into_iter().filter(|r| (min..=max).contains(r)).collect())
                        }
                        None => (None, Vec::new()),
                    };
                    for rate in options {
                        if ui.selectable_label(current == Some(rate), format!("{rate}")).clicked() && current != Some(rate) {
                            if let Some(audio) = &mut self.audio {
                                self.status_message = match audio.set_sample_rate(rate) {
                                    Ok(()) => None,
                                    Err(e) => Some(format!("Failed to change sample rate: {e}")),
                                };
                            }
                        }
                    }
                });
                child_combo_open |= egui::ComboBox::is_open(ui.ctx(), sr_combo.response.id);
                ui.end_row();

                // Headroom per callback; cpal rebuilds the stream but every
                // Arc carries over.
                ui.label("Buffer").on_hover_text("Audio callback size — raise this if plugins cause crackling/underruns");
                let buffer_label = match self.buffer_size_frames {
                    Some(n) => format!("{n}"),
                    // Show the size "Default" actually resolved to.
                    None => match self.audio.as_ref().and_then(|a| a.observed_buffer_frames()) {
                        Some(n) => format!("{n} (Default)"),
                        None => "Default".to_string(),
                    },
                };
                let buf_combo = egui::ComboBox::from_id_salt("settings_buffer_size_combo").width(90.0).selected_text(buffer_label).show_ui(ui, |ui| {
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
                child_combo_open |= egui::ComboBox::is_open(ui.ctx(), buf_combo.response.id);
                ui.end_row();
            });
            });
            });
        });
        self.audio_settings_popup_rect = Some(area_response.response.rect);
        self.audio_settings_child_combo_open = child_combo_open;
    }

    /// Every loaded plugin's latest CPU reading (instruments, track chains,
    /// Master's chain), unsorted.
    fn collect_plugin_cpu_readings(&self) -> Vec<PluginCpuReading> {
        let mut readings = Vec::new();
        for track in &self.tracks {
            let instrument_label = match &track.slot {
                InstrumentSlot::Empty => None,
                InstrumentSlot::Clap(handle) => Some(handle.display_name.clone()),
                InstrumentSlot::Vst3(handle) => Some(handle.display_name.clone()),
            };
            if let Some(label) = instrument_label {
                readings.push(PluginCpuReading {
                    id: format!("instrument:{}", track.id),
                    label: format!("{} — {label}", track.name),
                    raw_percent: track.track.instrument_cpu_load_percent(),
                });
            }
            {
                let slots = track.track.effects.slots.lock_ignore_poison();
                for slot in slots.iter() {
                    readings.push(PluginCpuReading {
                        id: format!("effect:{}", slot.id),
                        label: format!("{} — {}", track.name, slot.display_name),
                        raw_percent: slot.cpu_load.get(),
                    });
                }
            }
        }
        if let Some(audio) = &self.audio {
            {
                let slots = audio.master_effects.slots.lock_ignore_poison();
                for slot in slots.iter() {
                    readings.push(PluginCpuReading {
                        id: format!("effect:{}", slot.id),
                        label: format!("Master — {}", slot.display_name),
                        raw_percent: slot.cpu_load.get(),
                    });
                }
            }
        }
        readings
    }

    /// The CPU light as a button: its dropdown breaks the aggregate down
    /// per plugin, sorted by load. Each row has its own `PeakHold` in
    /// `plugin_cpu_peak_holds`, only touched while the popup is open
    /// (cleared on every open).
    fn draw_cpu_button(&mut self, ui: &mut egui::Ui) {
        let popup_id = ui.make_persistent_id("cpu_dropdown_popup");
        let cpu_dt = ui.input(|i| i.stable_dt);
        let cpu_load = self
            .audio
            .as_ref()
            .map(|a| a.cpu_load_percent())
            .unwrap_or(0.0);
        let held_cpu_load = self.cpu_load_peak_hold.update(cpu_load, cpu_dt);
        let cpu_fill = name_color::cpu_load_color(held_cpu_load / 100.0);
        let cpu_overloaded = held_cpu_load >= 100.0;

        let button = ui
            .button("CPU")
            .on_hover_text("Click to break this down by plugin");
        if button.clicked() {
            let was_open = ui.memory(|m| m.is_popup_open(popup_id));
            ui.memory_mut(|m| m.toggle_popup(popup_id));
            if !was_open {
                self.plugin_cpu_peak_holds.clear();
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

        let is_open = ui.memory(|m| m.is_popup_open(popup_id));
        egui::popup::popup_below_widget(
            ui,
            popup_id,
            &button,
            egui::popup::PopupCloseBehavior::CloseOnClickOutside,
            |ui| {
                ui.set_min_width(280.0);
                ui.strong("CPU load by plugin");
                ui.separator();
                let readings = self.collect_plugin_cpu_readings();
                if readings.is_empty() {
                    ui.weak("No plugins loaded.");
                    return;
                }
                let mut rows: Vec<(String, f32)> = readings
                    .into_iter()
                    .map(|r| {
                        let held = self
                            .plugin_cpu_peak_holds
                            .entry(r.id)
                            .or_insert_with(|| {
                                metering::PeakHold::new(
                                    metering::CPU_LOAD_HOLD_SECONDS,
                                    metering::CPU_LOAD_DECAY_PERCENT_PER_SECOND,
                                )
                            })
                            .update(r.raw_percent, cpu_dt);
                        (r.label, held)
                    })
                    .collect();
                rows.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
                egui::ScrollArea::vertical()
                    .max_height(280.0)
                    .show(ui, |ui| {
                        for (label, percent) in rows {
                            ui.horizontal(|ui| {
                                ui.add(egui::Label::new(&label).truncate());
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.label(format!("{percent:.1}%"));
                                    },
                                );
                            });
                        }
                    });
            },
        );
        // Keep each row's `PeakHold` decaying while the popup is open.
        if is_open {
            ui.ctx().request_repaint();
        }
    }

    /// The New/Open folder picker, if active; a modal you confirm or
    /// cancel, not closed by the main window regaining focus.
    pub(crate) fn draw_folder_picker_window(&mut self, ctx: &egui::Context) {
        let Some(picker) = &mut self.folder_picker else {
            return;
        };
        let mode = picker.mode;
        let title = match mode {
            PickerMode::New => "New Project — Choose an Empty Folder",
            PickerMode::Open => "Open Project — Choose a Project Folder",
        };
        let confirm_label = match mode {
            PickerMode::New => "Use This Folder",
            PickerMode::Open => "Open This Folder",
        };
        let builder = egui::ViewportBuilder::default()
            .with_title(title)
            .with_inner_size([440.0, 400.0]);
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

                egui::ScrollArea::vertical()
                    .max_height(220.0)
                    .show(ui, |ui| {
                        if let Ok(read_dir) = std::fs::read_dir(&picker.current_dir) {
                            let mut dirs: Vec<PathBuf> = read_dir
                                .flatten()
                                .map(|e| e.path())
                                .filter(|p| p.is_dir())
                                .collect();
                            dirs.sort();
                            for d in dirs {
                                let name = d
                                    .file_name()
                                    .unwrap_or_default()
                                    .to_string_lossy()
                                    .to_string();
                                let is_project = d.join("project.json").exists();
                                let label = if is_project {
                                    format!("📁 {name}  (project)")
                                } else {
                                    format!("📁 {name}")
                                };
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

#[cfg(test)]
mod transport_button_glyph_tests {
    use eframe::egui;

    /// Every glyph the Play/Record/Metronome row draws must actually be
    /// covered by egui's own bundled font -- an uncovered codepoint draws
    /// as a missing-glyph tofu box instead of an icon, which is exactly
    /// what happened once already on this same row (the record-dot prefix
    /// on a Recording track's name, `app_inputs.rs`). Caught here instead
    /// of by looking at a screenshot.
    #[test]
    fn every_transport_glyph_has_real_font_coverage() {
        let ctx = egui::Context::default();
        let glyphs = ['⏹', '▶', '⏺', '♩'];
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |_ui| {
                for c in glyphs {
                    assert!(
                        ctx.fonts(|f| f.has_glyph(&egui::FontId::default(), c)),
                        "glyph {c:?} (U+{:04X}) has no covering font -- it will render as a tofu box",
                        c as u32
                    );
                }
            });
        });
    }
}
