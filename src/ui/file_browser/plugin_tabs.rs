//! The Instruments and Effects tabs: `draw_plugin_tab`, and the Clips tab's MIDI file browser.

use super::*;
use crate::ui::widgets::icon_label;

/// The Effects tab's first group: the plugins listed as MIDI effects, installed ones only.
pub(super) const MIDI_EFFECTS_GROUP: &str = "MIDI effects";

impl SlimphonicApp {
    /// The Instruments (`instruments`) or Effects tab: the "Native" and
    /// "Discovered" lists (the Effects tab's "MIDI effects" first) and keyboard navigation
    /// across them. Returns the plugin a double-click or Enter
    /// activated (the selection is then cleared, so the Enter doesn't
    /// stay pending and re-add on the next press); adding it is the
    /// caller's.
    fn draw_plugin_tab(
        &mut self,
        ui: &mut egui::Ui,
        instruments: bool,
        keys: BrowserKeys,
    ) -> Option<AnyPluginInfo> {
        let mut selection = std::mem::take(if instruments {
            &mut self.browser_selection.instrument
        } else {
            &mut self.browser_selection.effect
        });
        let mut order: Vec<NavItem<AnyPluginInfo>> = Vec::new();
        let mut select: Option<AnyPluginInfo> = None;
        let mut activate: Option<AnyPluginInfo> = None;
        let selected_item = match &selection {
            Some(NavItem::Item(p)) => Some(p.clone()),
            _ => None,
        };

        // "Native": every bundled "Slim <Name>" plugin ahead of the
        // alphabetical "Discovered" list (`is_native`). Every plugin is listed as the kind
        // `PluginPrefs::kind_of` resolves; the Effects tab lists the MIDI effects in a flat
        // group of their own, first.
        let kind = if instruments {
            crate::HostedKind::Instrument
        } else {
            crate::HostedKind::Effect
        };
        let prefs = &self.web_catalog.prefs;
        let in_tab = |p: &AnyPluginInfo| {
            let resolved = prefs.kind_of(p);
            resolved == kind || (!instruments && resolved == crate::HostedKind::MidiEffect)
        };
        let (listed, hidden) = prefs.partition_hidden(&self.available_plugins);
        let (midi_effects, audio_kind): (Vec<AnyPluginInfo>, Vec<AnyPluginInfo>) = listed
            .into_iter()
            .filter(|p| in_tab(p))
            .partition(|p| prefs.kind_of(p) == crate::HostedKind::MidiEffect);
        let (native, discovered): (Vec<AnyPluginInfo>, Vec<AnyPluginInfo>) =
            audio_kind.into_iter().partition(is_native);
        let hidden: Vec<AnyPluginInfo> = hidden
            .into_iter()
            .map(|(p, _)| p)
            .filter(|p| in_tab(p))
            .collect();
        // The daily catalogue check, as the web catalogue's first draw does; cheap when not due.
        let filter = self.browser_filters.get(self.left_tab).to_string();
        // Absent means absent: no catalogue on this system, no "From web" section.
        let (picks, others) = if crate::web_catalog::available_here() {
            self.web_catalog.refresh_catalog_if_due();
            super::super::web_tab::from_web_rows(self, instruments, &filter)
        } else {
            (Vec::new(), Vec::new())
        };
        let selected_web = match &selection {
            Some(NavItem::Web(id)) => Some(id.clone()),
            _ => None,
        };
        let mut row_actions = PluginRowActions::default();
        let in_use = self.plugin_paths_in_use();
        let mut env = PluginRowEnv {
            catalog: &self.web_catalog,
            actions: &mut row_actions,
            in_use: &in_use,
        };
        let salt = if instruments { "insts" } else { "effects" };
        // Effects group both sections by `EffectGroup` (the user's choice, else the CLAP category); instruments group "Discovered" by
        // `PluginCategory` and keep the bundled "Native" ones flat. A query flattens every
        // section (a collapsed group would hide matches), as the Samples tab does.
        let prefs = &self.web_catalog.prefs;
        let instrument_group_of = |p: &AnyPluginInfo| prefs.category_of(p).index();
        let effect_group_of = |p: &AnyPluginInfo| prefs.effect_group_of(p).index();
        let grouping = if instruments {
            Grouping {
                labels: &PluginCategory::LABELS,
                group_of: &instrument_group_of,
            }
        } else {
            Grouping {
                labels: &EffectGroup::LABELS,
                group_of: &effect_group_of,
            }
        };
        let sections = [
            PluginSection {
                title: MIDI_EFFECTS_GROUP,
                plugins: &midi_effects,
                grouped: false,
            },
            PluginSection {
                title: "Native",
                plugins: &native,
                grouped: !instruments,
            },
            PluginSection {
                title: "Discovered",
                plugins: &discovered,
                grouped: true,
            },
        ];
        let mut web_intents: Vec<super::super::web_tab::Intent> = Vec::new();
        let mut cx = PluginListCtx {
            selected: selected_item.as_ref(),
            active: self.browser_active,
            dragging: &mut self.dragging,
            order: &mut order,
            select: &mut select,
            activate: &mut activate,
            env: &mut env,
            web_intents: &mut web_intents,
            selected_web: selected_web.as_deref(),
        };
        let hidden = HiddenRows {
            plugins: &hidden,
            unloadable: &self.unloadable_plugins,
        };
        draw_plugin_tree(
            ui,
            salt,
            &sections,
            &grouping,
            &WebRows {
                picks: &picks,
                others: &others,
            },
            &hidden,
            &filter,
            |ui| {
                if !filter.is_empty() {
                    ui.weak("No matches.");
                } else if instruments {
                    ui.weak("No instrument plugins found.");
                } else {
                    ui.weak("No effect plugins found.");
                    ui.weak("Scanned $LADSPA_PATH/$CLAP_PATH, or /usr/lib/ladspa, /usr/lib/clap and friends.");
                }
            },
            &mut cx,
        );

        if let Some((key, hide)) = row_actions.hide.take() {
            if let Err(e) = self.web_catalog.prefs.set_hidden(&key, hide) {
                self.status
                    .error(format!("Could not save the plugin visibility: {e}"));
            }
        }
        if let Some((key, category)) = row_actions.category.take() {
            if let Err(e) = self.web_catalog.prefs.set_category(&key, category) {
                self.status
                    .error(format!("Could not save the plugin category: {e}"));
            }
        }
        if let Some((key, group)) = row_actions.effect_group.take() {
            if let Err(e) = self.web_catalog.prefs.set_effect_group(&key, group) {
                self.status
                    .error(format!("Could not save the effect category: {e}"));
            }
        }
        if let Some((key, kind)) = row_actions.kind.take() {
            if let Err(e) = self.web_catalog.prefs.set_kind(&key, kind) {
                self.status
                    .error(format!("Could not save the plugin kind: {e}"));
            }
        }
        if let Some(catalog_id) = row_actions.uninstall.take() {
            self.web_uninstall(&catalog_id);
        }
        for intent in web_intents {
            if let Some(id) = super::super::web_tab::apply_intent(ui.ctx(), self, intent) {
                selection = Some(NavItem::Web(id));
            }
        }
        if let Some(plugin) = select {
            selection = Some(NavItem::Item(plugin));
        }

        let (enter_pressed, _moved) =
            handle_list_navigation(ui.ctx(), &order, &mut selection, keys);
        match selection.clone() {
            Some(NavItem::Item(plugin)) if enter_pressed => activate = Some(plugin),
            Some(NavItem::Web(id)) if enter_pressed => {
                super::super::web_tab::activate_entry(ui.ctx(), self, &id);
            }
            _ => {}
        }
        if activate.is_some() {
            selection = None;
        }
        *(if instruments {
            &mut self.browser_selection.instrument
        } else {
            &mut self.browser_selection.effect
        }) = selection;
        activate
    }

    /// The Clips tab's on-disk `.mid` browser; clicking a file imports it
    /// into the library and opens its piano roll. Rows go onto `order`.
    pub(super) fn draw_midi_file_browser(
        &mut self,
        ui: &mut egui::Ui,
        selected: Option<&Path>,
        order: &mut Vec<ClipsNavItem>,
        select: &mut Option<PathBuf>,
    ) {
        dir_up_header(ui, &mut self.midi_browser.current_dir);

        let (dirs, files) = self.midi_browser.midi_entries();
        let files: Vec<PathBuf> =
            filter_and_rank(&files, self.browser_filters.get(self.left_tab), |p| {
                p.file_name().and_then(|s| s.to_str()).unwrap_or("")
            })
            .into_iter()
            .cloned()
            .collect();
        egui::ScrollArea::vertical()
            .id_salt("midi_browse_scroll")
            // See the sibling comment on the Instruments/Effects list's own
            // `ScrollArea` for why this matters.
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for dir in &dirs {
                    order.push(ClipsNavItem::Dir(dir.clone()));
                    let name = dir
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_string();
                    let is_selected = selected == Some(dir.as_path());
                    let response = selectable_row(ui, is_selected, self.browser_active, |ui| {
                        icon_label(ui, icons::PaintedIcon::Folder, &name, egui::Sense::click())
                            .on_hover_text(&name)
                    });
                    if response.clicked() {
                        self.midi_browser.current_dir = dir.clone();
                        *select = Some(dir.clone());
                    }
                    response.context_menu_until_closed(|ui| {
                        open_folder_entry(ui, dir, &mut self.status);
                    });
                }
                if dirs.is_empty() && files.is_empty() {
                    ui.weak("Nothing here.");
                }
                for file in &files {
                    order.push(ClipsNavItem::File(file.clone()));
                    let name = file
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_string();
                    let label = format!("{} {name}", icons::MIDI_FILE);
                    let is_selected = selected == Some(file.as_path());
                    let response = selectable_row(ui, is_selected, self.browser_active, |ui| {
                        truncating_label(ui, label, egui::Sense::click_and_drag()).on_hover_text(
                            "Click to import into the MIDI library and open its piano roll. \
                             Drag onto an Instrument or Group lane: import it and place it there.",
                        )
                    });
                    if row_drag_started(&response) {
                        self.dragging = Some(DragPayload::MidiFile(file.clone()));
                    }
                    if response.clicked() {
                        *select = Some(file.clone());
                        if let Err(e) = self.import_midi_file(file) {
                            self.status.error(e);
                        }
                    }
                }
            });
    }

    /// The Instruments tab: `draw_plugin_tab` for instruments; activating one adds
    /// a track with it.
    pub(super) fn draw_instruments_tab(&mut self, ui: &mut egui::Ui, keys: BrowserKeys) {
        // Instruments only (Bus/Sample quick-adds live in the
        // track menus). A click selects; double-click or Enter adds
        // a track. Up/Down walk "Native" + "Discovered".
        if let Some(plugin) = self.draw_plugin_tab_with_manage_button(ui, true, keys) {
            if self.web_catalog.prefs.kind_of(&plugin) == crate::HostedKind::Instrument {
                self.add_track_with_plugin(&plugin.source(), plugin.name());
            }
        }
    }

    /// The Effects tab: `draw_plugin_tab` for effects; activating one adds it to the
    /// current selection's chain of its kind (a MIDI effect to the track's MIDI effects).
    pub(super) fn draw_effects_tab(&mut self, ui: &mut egui::Ui, keys: BrowserKeys) {
        if let Some(plugin) = self.draw_plugin_tab_with_manage_button(ui, false, keys) {
            self.add_effect_to_current_chain(&plugin);
        }
    }

    /// `draw_plugin_tab` over the always visible "Manage plugins" button, placed as the
    /// Samples tab's "Manage libraries".
    fn draw_plugin_tab_with_manage_button(
        &mut self,
        ui: &mut egui::Ui,
        instruments: bool,
        keys: BrowserKeys,
    ) -> Option<AnyPluginInfo> {
        if crate::web_catalog::available_here() {
            egui::Panel::bottom(egui::Id::new(("manage_plugins_button", instruments)))
                .frame(egui::Frame::new())
                .show_separator_line(false)
                .show_inside(ui, |ui| {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        // So the focus outline isn't clipped.
                        ui.add_space(1.0);
                        let label = super::super::plugin_manager::MANAGE_PLUGINS_BUTTON;
                        if crate::ui::widgets::pill_button(ui, label).clicked() {
                            self.open_plugin_manager();
                        }
                    });
                    ui.add_space(4.0);
                });
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::new())
            .show_inside(ui, |ui| self.draw_plugin_tab(ui, instruments, keys))
            .inner
    }
}
