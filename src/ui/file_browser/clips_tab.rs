//! The Clips tab: MIDI, generator and Automation clip rows, the clip colour menu, `draw_clips_tab`.

use super::*;
use crate::ui::widgets::MenuUntilClosedExt;

/// A library clip's "Change color" entry, or `None` for a kind drawn in
/// its track's colour (MIDI) and so without one.
pub(super) fn clip_color_menu(libs: &ClipLibraries<'_>, clip: ClipRef) -> Option<ColorMenu> {
    libs.own_color(clip).map(|(current, overridden)| ColorMenu {
        current,
        overridden,
        reset_label: RESET_TO_NAME_COLOR,
    })
}

/// The Clips tab's color dot for a MIDI clip: it carries no color of its
/// own, so it shows the color of the first track it's placed on
/// (`tracks::track_color`, the same color that track's row wears), and
/// the inactive-button grey of Mute/Solo while it isn't placed anywhere.
fn placed_clip_color(
    ui: &egui::Ui,
    tracks: &[crate::Track],
    placed_on: impl Fn(&crate::Track) -> bool,
) -> egui::Color32 {
    tracks
        .iter()
        .find(|t| placed_on(t))
        .map(super::super::tracks::track_color)
        .unwrap_or(ui.visuals().widgets.inactive.bg_fill)
}

/// An Automation clip's dot: the colour of the first track whose lane holds it (as a MIDI
/// clip's), the DAW accent when only the Tempo row holds it, the inactive grey when unplaced.
pub(crate) fn automation_clip_color(
    ui: &egui::Ui,
    tracks: &[crate::Track],
    tempo_row: &[crate::AutomationClipInstance],
    clip_id: u64,
) -> egui::Color32 {
    let on_track = |t: &crate::Track| t.automation_instances.iter().any(|i| i.clip_id == clip_id);
    if !tracks.iter().any(on_track) && tempo_row.iter().any(|i| i.clip_id == clip_id) {
        return crate::theme::palette().daw_accent;
    }
    placed_clip_color(ui, tracks, on_track)
}

/// `NavItem` for the Clips tab, whose `order` spans MIDI clip ids,
/// browse paths and Automation clip ids.
#[derive(Clone, PartialEq)]
pub(super) enum ClipsNavItem {
    Midi(u64),
    GeneratorTemplate(GeneratorTemplate),
    Dir(PathBuf),
    File(PathBuf),
    Automation(u64),
}

/// What the Clips tab's template rows tell the user instead of opening anything.
const TEMPLATE_HINT: &str = "Drag onto an Instrument lane";

/// What the Clips tab's MIDI rows asked for this frame, applied once every
/// row is drawn (a row can't borrow the app for the action it triggers).
#[derive(Default)]
struct MidiRowActions {
    open: Option<u64>,
    clone: Option<u64>,
    delete: Option<u64>,
}

/// The ▦ glyph drawn into a row's 10 px colour-dot slot: a generator row's mark sits
/// where a MIDI row's dot sits, so names line up across the Clips tab.
fn generated_glyph_in_slot(ui: &egui::Ui, slot: egui::Rect, color: egui::Color32) {
    ui.painter().text(
        slot.center(),
        egui::Align2::CENTER_CENTER,
        icons::GENERATED,
        egui::FontId::proportional(slot.height() + 2.0),
        color,
    );
}

impl SlimphonicApp {
    /// One library MIDI clip's row on the Clips tab, plain or generated: the
    /// placing track's colour dot, the name (drag to place, double-click to
    /// open, the rename click to rename, right-click for rename/clone/delete), and
    /// for a generator clip the generated glyph before the name. While the
    /// clip is being renamed, the rename field instead.
    fn draw_midi_clip_row(&mut self, ui: &mut egui::Ui, midi_id: u64, rows: &mut MidiRowActions) {
        let Some((name, generated)) = self
            .midi_library
            .iter()
            .find(|c| c.id == midi_id)
            .map(|c| (c.name.clone(), c.generator.is_some()))
        else {
            return;
        };

        if self.renames.midi_rename.is(&midi_id) {
            let event = self.renames.midi_rename.show(ui, |ui, edit| {
                ui.add_sized([ui.available_width(), 20.0], edit)
            });
            if let RenameEvent::Confirmed(desired) = event {
                match self.rename_midi_clip(midi_id, &desired) {
                    Ok(()) => self.renames.midi_rename.finish(),
                    Err(()) => {
                        self.status.warn("That name (and every auto-numbered variant of it) is already taken — pick something else.")
                    }
                }
            }
            return;
        }

        ui.horizontal(|ui| {
            let (dot_rect, _) =
                ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
            let dot_color = placed_clip_color(ui, &self.tracks, |t| {
                t.midi_instances.iter().any(|i| i.midi_id == midi_id)
            });
            // A generator clip's dot is the ▦ glyph in the same colour, in the dot's own
            // slot, so every row's name starts at the same x.
            if generated {
                generated_glyph_in_slot(ui, dot_rect, dot_color);
            } else {
                ui.painter().rect_filled(dot_rect, 2.0, dot_color);
            }
            let label = name.clone();
            let is_selected = self.browser_selection.midi_clip == Some(midi_id);
            let tag = self
                .save
                .holder_tag(self.clip_piece(ClipRef::Midi(midi_id)));
            let response = crate::ui::widgets::with_name_tag(ui, tag, |ui| {
                selectable_row(ui, is_selected, self.browser_active, |ui| {
                    truncating_label(ui, label, egui::Sense::click_and_drag()).on_hover_text(
                        texts::fill("browser.clips.midi_row", &[("rename", &rename_hint())]),
                    )
                })
            });

            if row_drag_started(&response) {
                self.dragging = Some(DragPayload::MidiFromLibrary(midi_id));
            }
            let click = list_click(ui, egui::Id::new(("midi_clip_row", midi_id)), &response);
            if click.is_single() {
                self.browser_selection.clicked_clip = Some(ClipRef::Midi(midi_id));
            }
            if rename_click(ui, click, &response) {
                self.renames.midi_rename.start(midi_id, name.clone());
            } else if click.is_double() || (click.is_single() && is_selected) {
                // A second click on the selected row opens it too.
                rows.open = Some(midi_id);
            } else if click.is_single() {
                self.browser_selection.midi_clip = Some(midi_id);
                self.browser_selection.midi_browse = None;
                self.browser_selection.automation_clip = None;
                self.browser_selection.generator_template = None;
            }
            response.context_menu_until_closed(|ui| {
                // not a pill: menu entry
                if ui.button("Clone").clicked() {
                    rows.clone = Some(midi_id);
                    ui.close();
                }
                // not a pill: menu entry
                if ui.button("Rename").clicked() {
                    self.renames.midi_rename.start(midi_id, name.clone());
                    ui.close();
                }
                // not a pill: menu entry
                if ui.button("Delete").clicked() {
                    rows.delete = Some(midi_id);
                    ui.close();
                }
            });
        });
    }

    /// A `Generators` template: no colour dot (its slot is kept so the
    /// names line up), no rename, clone or delete; dragging a Schrittmacher
    /// onto an Instrument lane makes a new generator clip there, an LFO-macher
    /// onto an Automation lane.
    fn draw_generator_template_row(&mut self, ui: &mut egui::Ui, kind: GeneratorTemplate) {
        ui.horizontal(|ui| {
            let (slot, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
            generated_glyph_in_slot(ui, slot, ui.visuals().weak_text_color());
            let is_selected = self.browser_selection.generator_template == Some(kind);
            let response = selectable_row(ui, is_selected, self.browser_active, |ui| {
                truncating_label(ui, kind.label(), egui::Sense::click_and_drag()).on_hover_text(
                    texts::fill("browser.clips.template_row", &[("kind", &kind.name())]),
                )
            });
            if row_drag_started(&response) {
                self.dragging = Some(match kind {
                    GeneratorTemplate::Midi(midi_kind) => DragPayload::NewGenerator(midi_kind),
                    GeneratorTemplate::Lfo => DragPayload::NewLfoMacher,
                });
            }
            if response.clicked() {
                self.browser_selection.generator_template = Some(kind);
                self.browser_selection.midi_clip = None;
                self.browser_selection.midi_browse = None;
                self.browser_selection.automation_clip = None;
            }
        });
    }

    /// The Clips tab: the project's MIDI and automation clips, the generator
    /// templates, then MIDI's "Browse for more", with one keyboard pass over all of them. The project's
    /// sample clips live on the Samples tab, next to the files they came from.
    pub(super) fn draw_clips_tab(&mut self, ui: &mut egui::Ui, keys: BrowserKeys) {
        // Grouped: Project MIDI (configured Schrittmacher clips too, marked with
        // the ▦ glyph), Project automation, Generators (the templates), then
        // "Browse for more" (MIDI only).
        if heading_with_sort(ui, "Project MIDI", |_| {}) {
            self.sort_clip_libraries();
        }

        // No "+ New MIDI" here: MIDI is created in the context of
        // a track.
        let filter = self.browser_filters.get(self.left_tab).to_string();
        let library_entries: Vec<(u64, String)> = self
            .midi_library
            .iter()
            .map(|c| (c.id, c.name.clone()))
            .collect();
        let library_empty = library_entries.is_empty();
        let sorted_ids: Vec<u64> =
            filter_and_rank(&library_entries, &filter, |(_, name)| name.as_str())
                .into_iter()
                .map(|(id, _)| *id)
                .collect();

        if library_empty {
            ui.weak("No MIDI clips yet.");
        } else if sorted_ids.is_empty() {
            ui.weak("No matches.");
        }

        let mut rows = MidiRowActions::default();
        // The flattened keyboard-nav order for the whole tab.
        let mut order: Vec<ClipsNavItem> = Vec::new();

        // `auto_shrink([false, true])`: see the sibling
        // comment on the Instruments/Effects list's own
        // `ScrollArea` for why this matters.
        egui::ScrollArea::vertical()
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for midi_id in sorted_ids {
                    order.push(ClipsNavItem::Midi(midi_id));
                    self.draw_midi_clip_row(ui, midi_id, &mut rows);
                }
            });

        if let Some(id) = rows.open {
            self.open_midi_clip_piano_roll(id, None);
        }
        if let Some(id) = rows.clone {
            self.clone_midi_clip(id);
        }
        if let Some(id) = rows.delete {
            self.delete_midi_clip(id);
        }

        ui.add_space(8.0);
        ui.separator();
        ui.strong("Project automation");

        // No "+ New" here either; created from a track's lane.
        let automation_entries: Vec<(u64, String)> = self
            .automation_library
            .iter()
            .map(|c| (c.id, c.name.clone()))
            .collect();
        let automation_empty = automation_entries.is_empty();
        let sorted_automation_ids: Vec<u64> = filter_and_rank(
            &automation_entries,
            self.browser_filters.get(self.left_tab),
            |(_, name)| name.as_str(),
        )
        .into_iter()
        .map(|(id, _)| *id)
        .collect();

        if automation_empty {
            ui.weak("No automation clips yet.");
        } else if sorted_automation_ids.is_empty() {
            ui.weak("No matches.");
        }

        let mut open_automation_id: Option<u64> = None;
        let mut delete_automation_id: Option<u64> = None;

        // Tempo and adjustment clips list apart, under "Tempo clips".
        let is_tempo = |app: &Self, id: u64| {
            app.automation_library
                .iter()
                .any(|c| c.id == id && c.is_tempo())
        };
        let (tempo_ids, knob_ids): (Vec<u64>, Vec<u64>) = sorted_automation_ids
            .iter()
            .copied()
            .partition(|id| is_tempo(self, *id));
        let first_tempo = tempo_ids.first().copied();
        let rename = rename_hint();
        for clip_id in knob_ids.into_iter().chain(tempo_ids) {
            if Some(clip_id) == first_tempo {
                ui.add_space(4.0);
                ui.strong("Tempo clips");
            }
            order.push(ClipsNavItem::Automation(clip_id));
            let Some(name) = self
                .automation_library
                .iter()
                .find(|c| c.id == clip_id)
                .map(|c| c.name.clone())
            else {
                continue;
            };

            if self.renames.automation_rename.is(&clip_id) {
                let event = self.renames.automation_rename.show(ui, |ui, edit| {
                    ui.add_sized([ui.available_width(), 20.0], edit)
                });
                if let RenameEvent::Confirmed(desired) = event {
                    match self.rename_automation_clip(clip_id, &desired) {
                        Ok(()) => self.renames.automation_rename.finish(),
                        Err(()) => {
                            self.status.warn("That name (and every auto-numbered variant of it) is already taken — pick something else.")
                        }
                    }
                }
                continue;
            }

            ui.horizontal(|ui| {
                let (dot_rect, _) =
                    ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                let dot_color =
                    automation_clip_color(ui, &self.tracks, &self.tempo_row.instances, clip_id);
                // A generated clip's dot is the ▦ glyph, as a generated MIDI clip's.
                if self.automation_clip_is_generated(clip_id) {
                    generated_glyph_in_slot(ui, dot_rect, dot_color);
                } else {
                    ui.painter().rect_filled(dot_rect, 2.0, dot_color);
                }

                let is_selected = self.browser_selection.automation_clip == Some(clip_id);
                let tag = self
                    .save
                    .holder_tag(self.clip_piece(ClipRef::Automation(clip_id)));
                let response = crate::ui::widgets::with_name_tag(ui, tag, |ui| {
                    selectable_row(ui, is_selected, self.browser_active, |ui| {
                        let adjustment = self
                            .automation_library
                            .iter()
                            .any(|c| c.id == clip_id && c.is_adjustment());
                        let shown = format!("{name}{}", if adjustment { " (adj)" } else { "" });
                        truncating_label(ui, &shown, egui::Sense::click_and_drag()).on_hover_text(
                            texts::fill("browser.clips.automation_row", &[("rename", &rename)]),
                        )
                    })
                });

                if row_drag_started(&response) {
                    self.dragging = Some(DragPayload::AutomationFromLibrary(clip_id));
                }
                let click = list_click(
                    ui,
                    egui::Id::new(("automation_clip_row", clip_id)),
                    &response,
                );
                if click.is_single() {
                    self.browser_selection.clicked_clip = Some(ClipRef::Automation(clip_id));
                }
                if rename_click(ui, click, &response) {
                    self.renames.automation_rename.start(clip_id, name.clone());
                } else if click.is_double() || (click.is_single() && is_selected) {
                    // A second click on the selected row opens it too.
                    open_automation_id = Some(clip_id);
                } else if click.is_single() {
                    self.browser_selection.automation_clip = Some(clip_id);
                    self.browser_selection.midi_clip = None;
                    self.browser_selection.midi_browse = None;
                    self.browser_selection.generator_template = None;
                }
                response.context_menu_until_closed(|ui| {
                    // not a pill: menu entry
                    if ui.button("Rename").clicked() {
                        self.renames.automation_rename.start(clip_id, name.clone());
                        ui.close();
                    }
                    // not a pill: menu entry
                    if ui.button("Delete").clicked() {
                        delete_automation_id = Some(clip_id);
                        ui.close();
                    }
                });
            });
        }

        ui.add_space(8.0);
        ui.separator();
        ui.strong("Generators");
        // A template is never filtered out: it is the only way to make a first clip.
        for kind in GeneratorTemplate::ALL {
            order.push(ClipsNavItem::GeneratorTemplate(kind));
            self.draw_generator_template_row(ui, kind);
        }

        ui.add_space(8.0);
        ui.separator();
        ui.strong("Browse for more");
        let mut browse_select: Option<PathBuf> = None;
        let browse_selected = self.browser_selection.midi_browse.clone();
        self.draw_midi_file_browser(
            ui,
            browse_selected.as_deref(),
            &mut order,
            &mut browse_select,
        );
        if browse_select.is_some() {
            self.browser_selection.midi_browse = browse_select;
            self.browser_selection.midi_clip = None;
            self.browser_selection.automation_clip = None;
            self.browser_selection.generator_template = None;
        }

        // One combined key pass over the whole flattened order.
        let mut combined: Option<ClipsNavItem> = self
            .browser_selection
            .midi_clip
            .map(ClipsNavItem::Midi)
            .or(self
                .browser_selection
                .generator_template
                .map(ClipsNavItem::GeneratorTemplate))
            .or_else(|| {
                self.browser_selection.midi_browse.clone().map(|p| {
                    if p.is_dir() {
                        ClipsNavItem::Dir(p)
                    } else {
                        ClipsNavItem::File(p)
                    }
                })
            })
            .or_else(|| {
                self.browser_selection
                    .automation_clip
                    .map(ClipsNavItem::Automation)
            });
        let rows: Vec<_> = (order.into_iter())
            .map(|item| NavRow::new(item, 0, None))
            .collect();
        let enter_pressed = handle_tree_navigation(ui.ctx(), &rows, &mut combined, keys).enter;
        // Gated by `keys` like the navigation above.
        let (left_pressed, right_pressed) = if keys.sideways {
            ui.ctx().input(|i| {
                (
                    i.key_pressed(egui::Key::ArrowLeft),
                    i.key_pressed(egui::Key::ArrowRight),
                )
            })
        } else {
            (false, false)
        };
        match combined {
            Some(ClipsNavItem::Midi(id)) => {
                self.browser_selection.midi_clip = Some(id);
                self.browser_selection.midi_browse = None;
                self.browser_selection.automation_clip = None;
                self.browser_selection.generator_template = None;
                if enter_pressed {
                    self.open_midi_clip_piano_roll(id, None);
                    // Otherwise the Enter stays pending.
                    self.browser_selection.midi_clip = None;
                }
            }
            Some(ClipsNavItem::Dir(dir)) => {
                self.browser_selection.midi_browse = Some(dir.clone());
                self.browser_selection.midi_clip = None;
                self.browser_selection.automation_clip = None;
                self.browser_selection.generator_template = None;
                if enter_pressed || right_pressed {
                    self.midi_browser.current_dir = dir;
                    // Land on the entered folder's first row.
                    let (dirs, files) = self.midi_browser.midi_entries();
                    self.browser_selection.midi_browse =
                        dirs.into_iter().next().or_else(|| files.into_iter().next());
                }
            }
            Some(ClipsNavItem::File(file)) => {
                self.browser_selection.midi_browse = Some(file.clone());
                self.browser_selection.midi_clip = None;
                self.browser_selection.automation_clip = None;
                self.browser_selection.generator_template = None;
                if enter_pressed {
                    self.import_midi_busy(file);
                    // Otherwise the Enter stays pending.
                    self.browser_selection.midi_browse = None;
                }
            }
            Some(ClipsNavItem::Automation(id)) => {
                self.browser_selection.automation_clip = Some(id);
                self.browser_selection.midi_clip = None;
                self.browser_selection.midi_browse = None;
                self.browser_selection.generator_template = None;
                if enter_pressed {
                    open_automation_id = Some(id);
                    // Otherwise the Enter stays pending.
                    self.browser_selection.automation_clip = None;
                    self.browser_selection.generator_template = None;
                }
            }
            Some(ClipsNavItem::GeneratorTemplate(kind)) => {
                self.browser_selection.generator_template = Some(kind);
                self.browser_selection.midi_clip = None;
                self.browser_selection.midi_browse = None;
                self.browser_selection.automation_clip = None;
                if enter_pressed {
                    self.status.info(TEMPLATE_HINT.to_string());
                }
            }
            None => {}
        }
        if left_pressed {
            // The only folder here is MIDI's "Browse for more":
            // step back out and land on the folder just left.
            let previous_dir = self.midi_browser.current_dir.clone();
            if let Some(parent) = previous_dir.parent() {
                self.midi_browser.current_dir = parent.to_path_buf();
                self.browser_selection.midi_browse = Some(previous_dir);
                self.browser_selection.midi_clip = None;
                self.browser_selection.automation_clip = None;
                self.browser_selection.generator_template = None;
            }
        }

        if let Some(id) = open_automation_id {
            self.open_editor(crate::editor_window::EditorWindow::Automation(id));
        }
        if let Some(id) = delete_automation_id {
            self.delete_automation_clip(id);
        }
    }
}
