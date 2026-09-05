//! The left navigation panel — Files/Insts/Effects/Midi tabs — plus the
//! directory-browsing state and plugin-discovery helpers it's built on.

use std::path::{Path, PathBuf};

use eframe::egui;

use crate::{clap_host, ladspa, name_color, piano_roll_viewport_id, truncate_label, AnyPluginInfo, DragPayload, InstrumentKind, MinimalDawApp, LONG_PRESS_SECONDS};

/// Browses the real filesystem for audio samples to load (see
/// `is_supported_audio_file` for which formats), rooted wherever the app
/// was launched from.
pub(crate) struct FileBrowser {
    current_dir: PathBuf,
}

impl FileBrowser {
    pub(crate) fn new() -> Self {
        Self {
            current_dir: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        }
    }

    /// Returns (subdirectories, wav files, plugin files, other files) in
    /// the current directory, sorted — the generic "shows everything"
    /// listing: recognized types get their own bucket so the caller can
    /// make them draggable/clickable, anything else falls into `other`.
    fn entries(&self) -> (Vec<PathBuf>, Vec<PathBuf>, Vec<PathBuf>, Vec<PathBuf>) {
        let mut dirs = Vec::new();
        let mut wavs = Vec::new();
        let mut plugins = Vec::new();
        let mut other = Vec::new();
        if let Ok(read_dir) = std::fs::read_dir(&self.current_dir) {
            for entry in read_dir.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    dirs.push(path);
                } else if is_supported_audio_file(&path) {
                    wavs.push(path);
                } else if is_supported_plugin_file(&path) {
                    plugins.push(path);
                } else {
                    other.push(path);
                }
            }
        }
        dirs.sort();
        wavs.sort();
        plugins.sort();
        other.sort();
        (dirs, wavs, plugins, other)
    }

    /// Returns (subdirectories, plugin files) in the current directory,
    /// sorted — for browsing to a plugin anywhere on disk, same navigation
    /// as `entries()` but filtered by `is_supported_plugin_file` instead
    /// of `.wav`.
    fn plugin_entries(&self) -> (Vec<PathBuf>, Vec<PathBuf>) {
        let mut dirs = Vec::new();
        let mut plugins = Vec::new();
        if let Ok(read_dir) = std::fs::read_dir(&self.current_dir) {
            for entry in read_dir.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    dirs.push(path);
                } else if is_supported_plugin_file(&path) {
                    plugins.push(path);
                }
            }
        }
        dirs.sort();
        plugins.sort();
        (dirs, plugins)
    }
}

/// Whether `path`'s extension is an audio format `decode_audio_file`
/// (via `symphonia`) can load — every extension here has a matching
/// feature enabled in `Cargo.toml`, so this list and that one must be
/// kept in sync.
fn is_supported_audio_file(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()),
        Some(ext) if ["wav", "aiff", "aif", "flac", "mp3", "m4a", "aac", "ogg"].iter().any(|s| ext.eq_ignore_ascii_case(s))
    )
}

/// Whether `path`'s extension identifies it as a plugin file this DAW
/// knows how to host — LADSPA's `.so` or CLAP's `.clap`.
fn is_supported_plugin_file(path: &Path) -> bool {
    matches!(path.extension().and_then(|e| e.to_str()), Some(ext) if ext.eq_ignore_ascii_case("so") || ext.eq_ignore_ascii_case("clap"))
}

/// Every plugin exported by one file, regardless of format — dispatches
/// on extension to the right backend's own `plugins_in_file`.
fn any_plugins_in_file(path: &Path) -> Vec<AnyPluginInfo> {
    match path.extension().and_then(|e| e.to_str()) {
        Some(ext) if ext.eq_ignore_ascii_case("so") => ladspa::plugins_in_file(path).into_iter().map(|p| AnyPluginInfo::Ladspa(std::sync::Arc::new(p))).collect(),
        Some(ext) if ext.eq_ignore_ascii_case("clap") => clap_host::plugins_in_file(path).into_iter().map(|p| AnyPluginInfo::Clap(std::sync::Arc::new(p))).collect(),
        _ => Vec::new(),
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum LeftTab {
    Files,
    Instruments,
    Effects,
    Midi,
}

/// One draggable plugin row — shared by the Plugins tab's fixed system-path
/// list and the Instruments tab's browsable-anywhere list, so both look
/// and behave identically regardless of format or where it came from.
/// One row in the Insts or Effects tab (or the effect chain's own "+"
/// picker): draggable everywhere, and clickable — the caller decides what
/// a click means (add a channel for an instrument, add to the current
/// chain for an effect) since that differs by which tab it's in. Returns
/// whether it was clicked this frame.
fn plugin_row_ui(ui: &mut egui::Ui, plugin: &AnyPluginInfo, dragging: &mut Option<DragPayload>) -> bool {
    let icon = if plugin.is_instrument() { "🎛" } else { "🔌" };
    let label = truncate_label(plugin.name(), 24);
    let response = ui.add(egui::Label::new(format!("{icon} {label}")).sense(egui::Sense::click_and_drag())).on_hover_text(plugin.hover_text());
    if response.drag_started() {
        *dragging = Some(DragPayload::Plugin(plugin.clone()));
    }
    response.clicked()
}

impl MinimalDawApp {
    /// The "browse anywhere on disk for a plugin" section shared by the
    /// Insts and Effects tabs — same navigable directory, same cache,
    /// just filtered by `want_instruments` so each tab only shows (and
    /// acts on) the half of the discovered list it owns.
    fn draw_plugin_browser(&mut self, ui: &mut egui::Ui, want_instruments: bool) {
        ui.horizontal(|ui| {
            if ui.button("⬆").on_hover_text("Up one directory").clicked() {
                if let Some(parent) = self.plugin_browser.current_dir.parent() {
                    self.plugin_browser.current_dir = parent.to_path_buf();
                }
            }
            let dir_name = self
                .plugin_browser
                .current_dir
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| self.plugin_browser.current_dir.display().to_string());
            ui.add(egui::Label::new(dir_name).truncate()).on_hover_text(self.plugin_browser.current_dir.display().to_string());
        });

        if self.plugin_browser_cache.0 != self.plugin_browser.current_dir {
            let (_, files) = self.plugin_browser.plugin_entries();
            let plugins = files.iter().flat_map(|f| any_plugins_in_file(f)).collect();
            self.plugin_browser_cache = (self.plugin_browser.current_dir.clone(), plugins);
        }
        let (dirs, _) = self.plugin_browser.plugin_entries();
        let matching: Vec<AnyPluginInfo> = self.plugin_browser_cache.1.iter().filter(|p| p.is_instrument() == want_instruments).cloned().collect();

        let scroll_salt = if want_instruments { "plugin_browse_scroll_insts" } else { "plugin_browse_scroll_effects" };
        egui::ScrollArea::vertical().id_salt(scroll_salt).show(ui, |ui| {
            for dir in &dirs {
                let name = dir.file_name().unwrap_or_default().to_string_lossy().to_string();
                let label = format!("📁 {}", truncate_label(&name, 22));
                if ui.selectable_label(false, label).on_hover_text(name).clicked() {
                    self.plugin_browser.current_dir = dir.clone();
                }
            }
            if matching.is_empty() && dirs.is_empty() {
                ui.weak("Nothing here.");
            }
            for plugin in matching {
                if plugin_row_ui(ui, &plugin, &mut self.dragging) {
                    match &plugin {
                        AnyPluginInfo::Clap(info) if info.is_instrument => {
                            self.add_channel_with_clap_plugin(&info.path, &info.plugin_id, &info.name);
                        }
                        _ => self.add_effect_to_current_chain(&plugin),
                    }
                }
            }
        });
    }

    /// The left panel: Files/Insts/Effects/Midi tabs. Returns the piano
    /// roll viewport (if any) that should be focused this frame — set from
    /// the Midi tab's "click to open" action, applied by the caller after
    /// every panel this frame has had a chance to set one (the central
    /// panel's own MIDI actions can also set it, and win if both fire).
    pub(crate) fn draw_file_browser(&mut self, ctx: &egui::Context) -> Option<egui::ViewportId> {
        let side_panel_frame = egui::Frame::side_top_panel(&ctx.style()).inner_margin(egui::Margin::same(8.0));
        let mut focus_piano_roll_viewport: Option<egui::ViewportId> = None;

        egui::SidePanel::left("file_browser")
            .resizable(true)
            .default_width(200.0)
            .width_range(120.0..=400.0)
            .frame(side_panel_frame)
            .show(ctx, |ui| {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.left_tab, LeftTab::Files, "Files");
                    ui.selectable_value(&mut self.left_tab, LeftTab::Instruments, "Insts");
                    ui.selectable_value(&mut self.left_tab, LeftTab::Effects, "Effects");
                    ui.selectable_value(&mut self.left_tab, LeftTab::Midi, "Midi");
                });
                ui.separator();

                match self.left_tab {
                    LeftTab::Files => {
                        if let Some(dir) = self.project_dir.clone() {
                            ui.add(egui::Label::new(dir.display().to_string()).truncate()).on_hover_text(dir.display().to_string());
                            if ui.button("🧹 Clean Up Unused WAVs").on_hover_text("Deletes samples/ files no channel references anymore").clicked() {
                                let removed = self.cleanup_unused_samples();
                                self.status_message = Some(format!("Removed {removed} unused sample file(s)."));
                            }
                            ui.separator();
                        }

                        ui.horizontal(|ui| {
                            if ui.button("⬆").on_hover_text("Up one directory").clicked() {
                                if let Some(parent) = self.file_browser.current_dir.parent() {
                                    self.file_browser.current_dir = parent.to_path_buf();
                                }
                            }
                            // Only the current directory's own name,
                            // truncated with an ellipsis if needed — a
                            // full path can be arbitrarily long and was
                            // forcing this panel wider than it should
                            // ever need to be.
                            let dir_name = self
                                .file_browser
                                .current_dir
                                .file_name()
                                .map(|n| n.to_string_lossy().to_string())
                                .unwrap_or_else(|| self.file_browser.current_dir.display().to_string());
                            ui.add(egui::Label::new(dir_name).truncate())
                                .on_hover_text(self.file_browser.current_dir.display().to_string());
                        });
                        ui.separator();

                        // Generic: every file in the current directory is
                        // listed, not just audio samples — recognized
                        // types (audio samples, LADSPA/CLAP plugins) are
                        // draggable and clickable, landing wherever that
                        // type actually makes sense (a sample onto a
                        // channel's sampler, a plugin onto a channel or an
                        // effect chain); anything else is just shown by
                        // name.
                        let (dirs, wavs, plugins, other) = self.file_browser.entries();
                        egui::ScrollArea::vertical().show(ui, |ui| {
                            for dir in &dirs {
                                let name = dir.file_name().unwrap_or_default().to_string_lossy().to_string();
                                let label = format!("📁 {}", truncate_label(&name, 22));
                                if ui.selectable_label(false, label).on_hover_text(name).clicked() {
                                    self.file_browser.current_dir = dir.clone();
                                }
                            }
                            for wav in &wavs {
                                let label = format!("🎵 {}", wav.file_name().unwrap_or_default().to_string_lossy());
                                let response = ui
                                    .add(egui::Label::new(&label).sense(egui::Sense::click_and_drag()).truncate())
                                    .on_hover_text("Click or drag onto a channel: load into its sampler.");
                                if response.drag_started() {
                                    self.dragging = Some(DragPayload::Wav(wav.clone()));
                                }
                                if response.clicked() {
                                    if self.channels.is_empty() {
                                        self.status_message = Some("Add a channel first".to_string());
                                    } else {
                                        let idx = self.selected_channel.unwrap_or(0).min(self.channels.len() - 1);
                                        self.load_wav_as_sampler(idx, wav);
                                    }
                                }
                            }
                            for plugin_path in &plugins {
                                for plugin in any_plugins_in_file(plugin_path) {
                                    let clicked = plugin_row_ui(ui, &plugin, &mut self.dragging);
                                    if clicked {
                                        match &plugin {
                                            AnyPluginInfo::Clap(info) if info.is_instrument => {
                                                self.add_channel_with_clap_plugin(&info.path, &info.plugin_id, &info.name);
                                            }
                                            _ => self.add_effect_to_current_chain(&plugin),
                                        }
                                    }
                                }
                            }
                            for path in &other {
                                let name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
                                ui.weak(truncate_label(&name, 26));
                            }
                        });
                    }

                    LeftTab::Instruments => {
                        ui.label(egui::RichText::new("Basic").weak());
                        for kind in [InstrumentKind::Sampler, InstrumentKind::AdditiveSynth, InstrumentKind::Bus] {
                            let response = ui
                                .add(egui::Label::new(kind.label()).sense(egui::Sense::click_and_drag()))
                                .on_hover_text("Click: add as a new channel. Drag onto a channel: change its instrument. Drag onto the + slot: add a new channel.");
                            if response.drag_started() {
                                self.dragging = Some(DragPayload::Instrument(kind));
                            }
                            if response.clicked() {
                                self.add_channel(kind);
                            }
                        }

                        ui.separator();
                        ui.label(egui::RichText::new("Discovered").weak());
                        let discovered: Vec<AnyPluginInfo> = self.available_plugins.iter().filter(|p| p.is_instrument()).cloned().collect();
                        if discovered.is_empty() {
                            ui.weak("No instrument plugins found.");
                        } else {
                            egui::ScrollArea::vertical().id_salt("insts_discovered_scroll").show(ui, |ui| {
                                for plugin in discovered {
                                    if plugin_row_ui(ui, &plugin, &mut self.dragging) {
                                        if let AnyPluginInfo::Clap(info) = &plugin {
                                            self.add_channel_with_clap_plugin(&info.path, &info.plugin_id, &info.name);
                                        }
                                    }
                                }
                            });
                        }

                        ui.separator();
                        ui.label(egui::RichText::new("Browse for more").weak());
                        self.draw_plugin_browser(ui, true);
                    }

                    LeftTab::Effects => {
                        ui.label(egui::RichText::new("Discovered").weak());
                        let discovered: Vec<AnyPluginInfo> = self.available_plugins.iter().filter(|p| !p.is_instrument()).cloned().collect();
                        if discovered.is_empty() {
                            ui.weak("No effect plugins found.");
                            ui.weak("Scanned $LADSPA_PATH/$CLAP_PATH, or /usr/lib/ladspa, /usr/lib/clap and friends.");
                        } else {
                            egui::ScrollArea::vertical().id_salt("effects_discovered_scroll").show(ui, |ui| {
                                for plugin in discovered {
                                    if plugin_row_ui(ui, &plugin, &mut self.dragging) {
                                        self.add_effect_to_current_chain(&plugin);
                                    }
                                }
                            });
                        }

                        ui.separator();
                        ui.label(egui::RichText::new("Browse for more").weak());
                        self.draw_plugin_browser(ui, false);
                    }

                    LeftTab::Midi => {
                        if ui.button("+ New MIDI").on_hover_text("Creates an empty MIDI clip and opens its piano roll").clicked() {
                            self.create_midi_clip();
                        }
                        ui.separator();

                        let mut sorted_ids: Vec<u64> = self.midi_library.iter().map(|c| c.id).collect();
                        sorted_ids.sort_by_key(|id| self.midi_library.iter().find(|c| c.id == *id).map(|c| c.name.to_lowercase()).unwrap_or_default());

                        if sorted_ids.is_empty() {
                            ui.weak("No MIDI clips yet.");
                        }

                        let mut open_id: Option<u64> = None;
                        let mut clone_id: Option<u64> = None;
                        let mut delete_id: Option<u64> = None;

                        egui::ScrollArea::vertical().show(ui, |ui| {
                            for midi_id in sorted_ids {
                                let Some(name) = self.midi_library.iter().find(|c| c.id == midi_id).map(|c| c.name.clone()) else { continue };

                                if self.renaming_midi == Some(midi_id) {
                                    let response = ui.add_sized([ui.available_width(), 20.0], egui::TextEdit::singleline(&mut self.midi_rename_buffer));
                                    if self.midi_rename_needs_focus {
                                        response.request_focus();
                                        self.midi_rename_needs_focus = false;
                                    }
                                    let enter = ui.input(|inp| inp.key_pressed(egui::Key::Enter));
                                    let escape = ui.input(|inp| inp.key_pressed(egui::Key::Escape));
                                    if response.lost_focus() && enter {
                                        let desired = self.midi_rename_buffer.clone();
                                        match self.rename_midi_clip(midi_id, &desired) {
                                            Ok(()) => self.renaming_midi = None,
                                            Err(()) => {
                                                self.status_message = Some("That name (and every auto-numbered variant of it) is already taken — pick something else.".to_string())
                                            }
                                        }
                                    } else if escape || (response.lost_focus() && !enter) {
                                        self.renaming_midi = None;
                                    }
                                    continue;
                                }

                                ui.horizontal(|ui| {
                                    let (dot_rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                                    ui.painter().rect_filled(dot_rect, 2.0, name_color::color_for_name(&name));

                                    let response = ui
                                        .add(egui::Label::new(truncate_label(&name, 20)).sense(egui::Sense::click_and_drag()))
                                        .on_hover_text("Click: open its piano roll. Drag onto a channel: place an instance. Long-press or right-click: rename/clone/delete.");

                                    if response.drag_started() {
                                        self.dragging = Some(DragPayload::MidiFromLibrary(midi_id));
                                    }
                                    if response.clicked() {
                                        open_id = Some(midi_id);
                                    }
                                    response.context_menu(|ui| {
                                        if ui.button("Clone").clicked() {
                                            clone_id = Some(midi_id);
                                            ui.close_menu();
                                        }
                                        if ui.button("Rename").clicked() {
                                            self.renaming_midi = Some(midi_id);
                                            self.midi_rename_buffer = name.clone();
                                            self.midi_rename_needs_focus = true;
                                            ui.close_menu();
                                        }
                                        if ui.button("Delete").clicked() {
                                            delete_id = Some(midi_id);
                                            ui.close_menu();
                                        }
                                    });

                                    // Long-press (without dragging) to
                                    // rename — a quicker path than the
                                    // right-click menu for the same thing.
                                    if response.is_pointer_button_down_on() && !response.dragged() {
                                        let now = ui.input(|i| i.time);
                                        match self.midi_long_press {
                                            Some((id, start)) if id == midi_id => {
                                                if now - start >= LONG_PRESS_SECONDS {
                                                    self.renaming_midi = Some(midi_id);
                                                    self.midi_rename_buffer = name.clone();
                                                    self.midi_rename_needs_focus = true;
                                                    self.midi_long_press = None;
                                                }
                                            }
                                            _ => self.midi_long_press = Some((midi_id, now)),
                                        }
                                    } else if self.midi_long_press.map(|(id, _)| id) == Some(midi_id) {
                                        self.midi_long_press = None;
                                    }
                                });
                            }
                        });

                        if let Some(id) = open_id {
                            for c in &mut self.midi_library {
                                let is_target = c.id == id;
                                c.show_piano_roll = is_target;
                                if is_target {
                                    c.needs_scroll_reset = true;
                                }
                            }
                            focus_piano_roll_viewport = Some(piano_roll_viewport_id(id));
                        }
                        if let Some(id) = clone_id {
                            self.clone_midi_clip(id);
                        }
                        if let Some(id) = delete_id {
                            self.delete_midi_clip(id);
                        }
                    }
                }
            });

        focus_piano_roll_viewport
    }
}
