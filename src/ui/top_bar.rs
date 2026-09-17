//! The top bar (transport, tempo, time signature, grid, buffer size, MIDI
//! port), the slim feedback row beneath it, and the New/Open folder-picker
//! window those buttons launch.

use crate::lock::LockIgnorePoison;
use std::path::PathBuf;

use eframe::egui;

use super::widgets::{vu_light_ui, KnobSize};
use crate::{
    audio, metering, name_color, theme, ClipRef, DragPayload, InstrumentSlot, SlimphonyApp,
    BUFFER_SIZE_OPTIONS, TIME_SIG_PRESETS,
};

/// One row of the CPU dropdown (`SlimphonyApp::draw_cpu_button`) — a
/// stable id for that row's own `PeakHold` (see `SlimphonyApp::
/// plugin_cpu_peak_holds`'s own doc comment), a human label, and this
/// block's raw (unsmoothed) reading.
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

                    // App-level undo/redo (track/instrument/MIDI-clip
                    // structural actions — see `AppSnapshot`). Ctrl+Z / Ctrl+Y
                    // do the same thing; each open piano roll has its own,
                    // separate undo history for note edits.
                    //
                    // Plain text labels, not the "↶"/"↷" glyphs this used to
                    // reach for — those aren't in egui's bundled font and
                    // rendered as blank tofu boxes no matter how the button
                    // around them was sized, which was the actual, repeated
                    // complaint (not the button's size/style). Text is
                    // guaranteed to render in any font, so it's the real fix.
                    // Same fixed-size-button trick `play_button_size` below
                    // uses (so a glyph swap can't resize the button out from
                    // under its neighbors) — here just to make the two read
                    // as a matched pair rather than each auto-sizing to its
                    // own label width.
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

                    // One play/stop toggle rather than separate play/pause and
                    // stop buttons — there's no pause state, so showing both
                    // never made sense. Space bar does the same thing,
                    // everywhere in the app, except while some other widget (a
                    // text field, a rename) wants the keyboard — the Samples
                    // tab used to be a second exception (Space there used to
                    // stop/restart the selected sample preview instead), which
                    // read as "the spacebar sometimes doesn't control
                    // playback" (reported directly, same complaint the
                    // instrument-editor window's own Space handling already
                    // had to fix once — see `effects_ui::draw_instrument_
                    // windows`'s own comment). Browsing samples no longer
                    // changes what Space does to the transport; a sample is
                    // still previewed by clicking it or via Up/Down
                    // (`file_browser.rs`).
                    let space_toggled = !ctx.wants_keyboard_input()
                        && ctx.input(|i| i.key_pressed(egui::Key::Space));
                    let icon = if self.playing { "⏹" } else { "▶" };
                    let hover = if self.playing {
                        "Stop (Space)"
                    } else {
                        "Play (Space)"
                    };
                    // A fixed min width — "⏹" and "▶" aren't the same glyph
                    // width, so a plain `ui.button(icon)` visibly resized the
                    // button (and everything after it) every time playback
                    // toggled.
                    let play_button_size = egui::vec2(28.0, ui.spacing().interact_size.y);
                    if ui
                        .add_sized(play_button_size, egui::Button::new(icon))
                        .on_hover_text(hover)
                        .clicked()
                        || space_toggled
                    {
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
                    ui.add(
                        egui::DragValue::new(&mut self.tempo_bpm)
                            .speed(0.5)
                            .range(20.0..=300.0)
                            .suffix(" BPM"),
                    );

                    ui.separator();

                    ui.label("Time Sig");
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
        egui::TopBottomPanel::top("feedback_row")
            .exact_height(22.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    // Right-aligned so it never competes with the left-
                    // aligned messages below for the same space — claimed
                    // first (egui's `right_to_left` layouts allocate from
                    // the row's own right edge inward) so the left-aligned
                    // content afterward gets whatever's left over, same
                    // "claim the fixed side first" order the CPU popup's
                    // own per-row percentage uses just above. Temporary,
                    // dev-facing surface for `parameters.rs`'s own last-
                    // touched-parameter tracking (`plans/D.Automation.md`)
                    // — exists so it can actually be exercised against
                    // every panel (dedicated and the generic hosted-plugin
                    // fallback alike) before anything real is built on top
                    // of it, not a finished feature in its own right.
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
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
                            DragPayload::MidiInstance { .. } | DragPayload::MidiFromLibrary(_) => {
                                self.dragged_midi_name(payload)
                            }
                            DragPayload::SampleInstance { .. } => "sample clip".to_string(),
                            DragPayload::AutomationInstance { .. }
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

    /// The top bar's leftmost "File" dropdown — New/Open/Save/Export
    /// (a placeholder for now — no bounce/render-to-file exists yet to
    /// hook it up to), a separator, then the "Recent" list
    /// (`settings::load_recent_projects`, already sorted newest-saved-
    /// first). New/Open still hand off to `FolderPicker` — see that
    /// struct's own doc comment for why this app has no native file-
    /// dialog dependency to reach for here instead.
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
                        // Stat fresh rather than trusting `entry.last_saved`
                        // (already known to be `Some` for anything that
                        // made it into this branch's list — see
                        // `load_recent_projects`) — the file could just as
                        // easily have been renamed/deleted in the moments
                        // between opening this menu and clicking an entry.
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

    /// The top bar's "Audio" button and the settings popup it opens —
    /// Sample Rate and Buffer size, previously two separate always-
    /// visible controls crowding the top bar directly. (A third control
    /// used to live here too — master-clip oversampling — removed once
    /// it became clear that's not a setting worth exposing: it only
    /// ever bears on the one place this app applies a hard nonlinearity
    /// on its own terms, the master clip, not on general "DAW audio
    /// quality" the way its old label implied; `audio::
    /// default_oversampling_factor` alone now decides it, re-applied
    /// automatically on every `set_sample_rate` — see that function's
    /// own doc comment.)
    ///
    /// **Deliberately not `egui::popup::popup_below_widget`/`egui::
    /// menu_button`** — both are built on `egui::Memory`'s own
    /// `open_popup`/`toggle_popup`/`is_popup_open`, which share *one*
    /// global slot for "the currently open popup" (`Memory::popup:
    /// Option<Id>` — its own doc comment: "at most, only one popup can
    /// be open at a time"). This panel nests two real `ComboBox`es
    /// (Sample Rate, Buffer), and a `ComboBox`'s own dropdown is itself
    /// built on that exact same mechanism — so the instant either one
    /// is clicked, its own `toggle_popup` call silently evicts *this*
    /// panel's id from that single shared slot, and `is_popup_open` for
    /// this panel starts reading `false` immediately, not on the next
    /// frame. No `PopupCloseBehavior` tuning on the outer popup can fix
    /// this (an earlier attempt tried exactly that, toggling
    /// `IgnoreClicks` based on whether a nested combo was open — it
    /// didn't touch the actual cause, `Memory::popup` simply being
    /// reassigned, so the panel still vanished the instant a dropdown
    /// was clicked open). Confirmed directly with a standalone multi-
    /// frame egui repro, not assumed — this was reported twice, in
    /// near-identical words each time: *"I cannot click the dropdowns
    /// and change either of them because the Audio Settings dialog is
    /// removed before I can do anything"*, and later *"clicking on the
    /// buffer dropdown immediately hides the entire dialog."*
    ///
    /// The actual fix: this panel's own open/closed state
    /// (`SlimphonyApp::audio_settings_popup_open`) never touches
    /// `egui::Memory::popup` at all — a plain bool we own and toggle
    /// ourselves, immune to whatever any nested `ComboBox` does to that
    /// shared slot. Drawn with a bare `egui::Area` (not `popup_below_
    /// widget`) gated on that bool. Dismissal is reimplemented by hand
    /// for the same reason: Escape, or a primary click this frame
    /// landing outside both the "Audio" button's own rect and this
    /// panel's own rect as of the *last* frame it was drawn
    /// (`audio_settings_popup_rect` — the one-frame staleness is the
    /// same trade-off `any_gui_destroyed_at` and friends already accept
    /// elsewhere in this struct) — clicking a widget *inside* the
    /// panel, including either nested combo's own button or its
    /// dropdown's own options, never satisfies "outside," so it can
    /// never trigger this.
    fn draw_audio_settings_button(&mut self, ui: &mut egui::Ui) {
        let button = ui
            .button("Audio")
            .on_hover_text("Sample rate and buffer size");
        if button.clicked() {
            self.audio_settings_popup_open = !self.audio_settings_popup_open;
        }
        if self.audio_settings_popup_open {
            // Suppressed for as long as either nested `ComboBox` was
            // open as of *last* frame (`audio_settings_child_combo_
            // open`, read here then rewritten at the bottom of this
            // function) — its own dropdown list is a separate `Area`,
            // positioned below the combo and not contained within this
            // panel's own `audio_settings_popup_rect`, so a click on
            // one of its options would otherwise always read as
            // "outside" and close this whole panel *before* the combo's
            // own click handling ever got a chance to apply the new
            // value — exactly the regression reported directly:
            // "the dropdown for Audio works... but what I select does
            // not matter... everything is back to its original
            // settings." Escape still always closes it regardless, even
            // mid-dropdown — a deliberate, stronger signal than a click.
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
        let area_response = egui::Area::new(ui.make_persistent_id("audio_settings_popup")).kind(egui::UiKind::Popup).order(egui::Order::Foreground).fixed_pos(button.rect.left_bottom()).pivot(egui::Align2::LEFT_TOP).show(ui.ctx(), |ui| {
            frame.show(ui, |ui| {
            ui.with_layout(egui::Layout::top_down_justified(egui::Align::LEFT), |ui| {
            ui.set_min_width(220.0);
            ui.strong("Audio Settings");
            ui.separator();

            egui::Grid::new("audio_settings_grid").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                // The sample rate itself is otherwise auto-picked at
                // startup — see `audio::pick_target_sample_rate`'s own
                // doc comment for why it now prefers 48kHz rather than
                // always maximizing — this is the one place it becomes
                // a user-facing control, for the rarer case a
                // different rate genuinely suits a specific interface
                // or workflow better.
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

                // Lets a plugin-heavy chain (or just a slower machine)
                // get more headroom per callback — cpal rebuilds the
                // whole stream on change, but every track/effect/
                // transport Arc carries straight over untouched, so
                // nothing resets.
                ui.label("Buffer").on_hover_text("Audio callback size — raise this if plugins cause crackling/underruns");
                let buffer_label = match self.buffer_size_frames {
                    Some(n) => format!("{n}"),
                    // "Default" was requested — show the size it
                    // actually resolved to (measured from the running
                    // stream) once known, rather than the meaningless
                    // word "Default".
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

    /// Every currently-loaded plugin's own most recent block's CPU-load
    /// reading — every track's instrument (if any), every track's own
    /// effect-chain slots, and Master's effect-chain slots — flattened
    /// into one unsorted list; `draw_cpu_button` sorts it after applying
    /// its own per-row smoothing.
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

    /// The top bar's CPU light, now a button: clicking it opens a
    /// dropdown breaking the single aggregate reading (still shown on
    /// the light itself, unchanged) down by individual plugin, sorted
    /// descending by load — so a heavy synth or effect is easy to spot
    /// without a dedicated panel. Uses `popup_below_widget`, same
    /// reasoning as `draw_audio_settings_button`'s own popup.
    ///
    /// Each row gets its own `PeakHold` (`SlimphonyApp::plugin_cpu_peak_
    /// holds`), identical ballistics to the single light this replaces
    /// — but that map is only ever touched while the popup is actually
    /// open (cleared fresh on every open, so a since-removed plugin's
    /// old row can never linger), so this costs nothing while closed.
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
        // Keeps each row's own `PeakHold` decaying smoothly frame to
        // frame while the popup is open, same as every other meter in
        // this app that only updates while its own panel is visible.
        if is_open {
            ui.ctx().request_repaint();
        }
    }

    /// Draws the New/Open folder-picker window, if one is active. Unlike
    /// the instrument/piano-roll windows, this one does *not* close when
    /// the main window regains focus — it behaves like a modal dialog you
    /// explicitly confirm or cancel, not a transient view.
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
