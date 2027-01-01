//! The Clips tab: MIDI, generator and Automation clip rows, the clip colour menu, `draw_clips_tab`.

use super::*;
use crate::ui::widgets::MenuUntilClosedExt;

/// A clip's colour outside its lane, for every kind: no clip carries one of its own, so it is
/// the colour of the first track it is placed on (`tracks::track_color`, the same colour that
/// track's row wears), the DAW accent when only the Tempo row holds an Automation clip, and
/// the inactive-button grey of Mute/Solo while it isn't placed anywhere.
pub(crate) fn placed_clip_color(
    ui: &egui::Ui,
    tracks: &[crate::Track],
    tempo_row: &[crate::AutomationClipInstance],
    clip: ClipRef,
) -> egui::Color32 {
    let on_tempo_row =
        matches!(clip, ClipRef::Automation(id) if tempo_row.iter().any(|i| i.clip_id == id));
    match tracks.iter().find(|t| t.places(clip)) {
        Some(track) => super::super::tracks::track_color(track),
        None if on_tempo_row => crate::theme::palette().daw_accent,
        None => ui.visuals().widgets.inactive.bg_fill,
    }
}

/// A row of the Clips tab, which one navigator walks: project clips, generator
/// templates and MIDI's "Browse for more".
#[derive(Clone, PartialEq)]
pub(in crate::ui) enum ClipsNavItem {
    Midi(u64),
    GeneratorTemplate(GeneratorTemplate),
    Dir(PathBuf),
    File(PathBuf),
    Automation(u64),
}

impl ClipsNavItem {
    /// A project clip's row; the Clips tab lists no sample clips.
    pub(super) fn of(clip: ClipRef) -> Option<Self> {
        match clip {
            ClipRef::Midi(id) => Some(Self::Midi(id)),
            ClipRef::Automation(id) => Some(Self::Automation(id)),
            ClipRef::Sample(_) => None,
        }
    }
}

/// What the Clips tab's template rows tell the user instead of opening anything.
const TEMPLATE_HINT: &str = "Drag onto an Instrument lane";

/// What the Clips tab's clip rows asked for this frame, applied once every
/// row is drawn (a row can't borrow the app for the action it triggers).
#[derive(Default)]
struct ClipRowActions {
    open: Option<ClipRef>,
    clone: Option<u64>,
    delete: Option<ClipRef>,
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
    fn clip_rename(&mut self, clip: ClipRef) -> &mut crate::ui::InlineRename<u64> {
        match clip {
            ClipRef::Midi(_) => &mut self.renames.midi_rename,
            _ => &mut self.renames.automation_rename,
        }
    }

    /// One library clip's row on the Clips tab, MIDI or automation, plain or generated: the
    /// placing track's colour dot, the name (drag to place, double-click to
    /// open, the rename click to rename, right-click for rename/clone/delete), and
    /// for a generator clip the generated glyph before the name. While the
    /// clip is being renamed, the rename field instead.
    fn draw_clip_row(
        &mut self,
        ui: &mut egui::Ui,
        clip: ClipRef,
        nav: &mut TreeNav<ClipsNavItem>,
        rows: &mut ClipRowActions,
    ) {
        let found = match clip {
            ClipRef::Midi(id) => (self.midi_library.iter().find(|c| c.id == id))
                .map(|c| (id, c.name.clone(), "", c.generator.is_some())),
            ClipRef::Automation(id) => {
                (self.automation_library.iter().find(|c| c.id == id)).map(|c| {
                    let suffix = if c.is_adjustment() { " (adj)" } else { "" };
                    let generated = self.automation_clip_is_generated(id);
                    (id, c.name.clone(), suffix, generated)
                })
            }
            ClipRef::Sample(_) => None,
        };
        let (Some((id, name, suffix, generated)), Some(item)) = (found, ClipsNavItem::of(clip))
        else {
            return;
        };

        if self.clip_rename(clip).is(&id) {
            nav.unseen(item);
            let event = self.clip_rename(clip).show(ui, |ui, edit| {
                ui.add_sized([ui.available_width(), 20.0], edit)
            });
            if let RenameEvent::Confirmed(desired) = event {
                let renamed = match clip {
                    ClipRef::Midi(_) => self.rename_midi_clip(id, &desired),
                    _ => self.rename_automation_clip(id, &desired),
                };
                match renamed {
                    Ok(()) => self.clip_rename(clip).finish(),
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
            let dot_color = placed_clip_color(ui, &self.tracks, &self.tempo_row.instances, clip);
            // A generator clip's dot is the ▦ glyph in the same colour, in the dot's own
            // slot, so every row's name starts at the same x.
            if generated {
                generated_glyph_in_slot(ui, dot_rect, dot_color);
            } else {
                ui.painter().rect_filled(dot_rect, 2.0, dot_color);
            }
            let tag = self.save.holder_tag(self.clip_piece(clip));
            let (hover, salt) = match clip {
                ClipRef::Midi(_) => ("browser.clips.midi_row", "midi_clip_row"),
                _ => ("browser.clips.automation_row", "automation_clip_row"),
            };
            let before = nav.selected.clone();
            let is_selected = before.as_ref() == Some(&item);
            let active = nav.active;
            let response = nav.row(item, 0, None, |selected| {
                crate::ui::widgets::with_name_tag(ui, tag, |ui| {
                    selectable_row(ui, selected, active, |ui| {
                        let shown = format!("{name}{suffix}");
                        truncating_label(ui, &shown, egui::Sense::click_and_drag())
                            .on_hover_text(texts::fill(hover, &[("rename", &rename_hint())]))
                    })
                })
            });

            if row_drag_started(&response) {
                self.dragging = Some(match clip {
                    ClipRef::Midi(_) => DragPayload::MidiFromLibrary(id),
                    _ => DragPayload::AutomationFromLibrary(id),
                });
            }
            let click = list_click(ui, egui::Id::new((salt, id)), &response);
            if click.is_single() {
                self.browser_selection.clicked_clip = Some(clip);
            }
            if rename_click(ui, click, &response) {
                // A rename click does not select.
                nav.selected = before;
                self.clip_rename(clip).start(id, name.clone());
            } else if click.is_double() || (click.is_single() && is_selected) {
                // A second click on the selected row opens it too.
                rows.open = Some(clip);
            }
            response.context_menu_until_closed(|ui| {
                // not a pill: menu entry
                if matches!(clip, ClipRef::Midi(_)) && ui.button("Clone").clicked() {
                    rows.clone = Some(id);
                    ui.close();
                }
                // not a pill: menu entry
                if ui.button("Rename").clicked() {
                    self.clip_rename(clip).start(id, name.clone());
                    ui.close();
                }
                // not a pill: menu entry
                if ui.button("Delete").clicked() {
                    rows.delete = Some(clip);
                    ui.close();
                }
            });
        });
    }

    /// A `Generators` template: no colour dot (its slot is kept so the
    /// names line up), no rename, clone or delete; dragging a Schrittmacher
    /// onto an Instrument lane makes a new generator clip there, an LFO-macher
    /// onto an Automation lane.
    fn draw_generator_template_row(
        &mut self,
        ui: &mut egui::Ui,
        kind: GeneratorTemplate,
        nav: &mut TreeNav<ClipsNavItem>,
    ) {
        ui.horizontal(|ui| {
            let (slot, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
            generated_glyph_in_slot(ui, slot, ui.visuals().weak_text_color());
            let active = nav.active;
            let item = ClipsNavItem::GeneratorTemplate(kind);
            let response = nav.row(item, 0, None, |selected| {
                selectable_row(ui, selected, active, |ui| {
                    truncating_label(ui, kind.label(), egui::Sense::click_and_drag()).on_hover_text(
                        texts::fill("browser.clips.template_row", &[("kind", &kind.name())]),
                    )
                })
            });
            if row_drag_started(&response) {
                self.dragging = Some(match kind {
                    GeneratorTemplate::Midi(midi_kind) => DragPayload::NewGenerator(midi_kind),
                    GeneratorTemplate::Lfo => DragPayload::NewLfoMacher,
                });
            }
        });
    }

    /// The Clips tab: the project's MIDI and automation clips, the generator
    /// templates, then MIDI's "Browse for more", in one scroll area with one keyboard pass
    /// over all of them. The project's sample clips live on the Samples tab, next to the
    /// files they came from.
    pub(super) fn draw_clips_tab(&mut self, ui: &mut egui::Ui, keys: BrowserKeys) {
        let mut nav = std::mem::take(&mut self.browser_selection.clips);
        nav.active = self.browser_active;
        nav.begin();
        let mut rows = ClipRowActions::default();
        // `auto_shrink([false, true])`: see the sibling comment on the
        // Instruments/Effects list's own `ScrollArea` for why this matters.
        egui::ScrollArea::vertical()
            .id_salt("clips_tab_scroll")
            .auto_shrink([false, true])
            .show(ui, |ui| self.draw_clips_rows(ui, &mut nav, &mut rows));

        let out = nav.finish(ui.ctx(), Some(keys));
        // Gated by `keys` like the navigation above.
        let pressed = |key| keys.sideways && ui.ctx().input(|i| i.key_pressed(key));
        let right = pressed(egui::Key::ArrowRight);
        match nav.selected.clone() {
            Some(ClipsNavItem::Dir(dir)) if out.enter || right => {
                self.midi_browser.current_dir = dir;
                // Land on the entered folder's first row.
                let (dirs, files) = self.midi_browser.midi_entries(ui);
                let dirs = dirs.into_iter().map(ClipsNavItem::Dir);
                let files = files.into_iter().map(ClipsNavItem::File);
                nav.selected = dirs.chain(files).next();
            }
            // An Enter that opens or imports clears the selection, else it stays pending.
            Some(ClipsNavItem::Midi(id)) if out.enter => {
                rows.open = Some(ClipRef::Midi(id));
                nav.selected = None;
            }
            Some(ClipsNavItem::Automation(id)) if out.enter => {
                rows.open = Some(ClipRef::Automation(id));
                nav.selected = None;
            }
            Some(ClipsNavItem::File(file)) if out.enter => {
                self.import_midi_busy(file);
                nav.selected = None;
            }
            Some(ClipsNavItem::GeneratorTemplate(_)) if out.enter => {
                self.status.info(TEMPLATE_HINT.to_string());
            }
            _ => {}
        }
        if pressed(egui::Key::ArrowLeft) {
            // The only folder here is MIDI's "Browse for more":
            // step back out and land on the folder just left.
            let previous_dir = self.midi_browser.current_dir.clone();
            if let Some(up) = up_from(&previous_dir, &crate::platform::fs::drives()) {
                self.midi_browser.current_dir = up;
                nav.selected = Some(ClipsNavItem::Dir(previous_dir));
            }
        }
        self.browser_selection.clips = nav;

        match rows.open {
            Some(ClipRef::Midi(id)) => self.open_midi_clip_piano_roll(id, None),
            Some(ClipRef::Automation(id)) => {
                self.open_editor(crate::editor_window::EditorWindow::Automation(id))
            }
            _ => {}
        }
        if let Some(id) = rows.clone {
            self.clone_midi_clip(id);
        }
        match rows.delete {
            Some(ClipRef::Midi(id)) => self.delete_midi_clip(id),
            Some(ClipRef::Automation(id)) => self.delete_automation_clip(id),
            _ => {}
        }
    }

    /// The tab's contents, each row registered with `nav`.
    fn draw_clips_rows(
        &mut self,
        ui: &mut egui::Ui,
        nav: &mut TreeNav<ClipsNavItem>,
        rows: &mut ClipRowActions,
    ) {
        // Grouped: Project MIDI (configured Schrittmacher clips too, marked with
        // the ▦ glyph), Project automation, Generators (the templates), then
        // "Browse for more" (MIDI only).
        if heading_with_sort(ui, "Project MIDI", |_| {}) {
            self.sort_clip_libraries();
        }
        let filter = self.browser_filters.get(self.left_tab).to_string();
        let ranked = |entries: Vec<(u64, String)>| -> Vec<u64> {
            let found = filter_and_rank(&entries, &filter, |(_, name)| name.as_str());
            found.into_iter().map(|(id, _)| *id).collect()
        };

        // No "+ New MIDI" here: MIDI is created in the context of
        // a track.
        let midi = self.midi_library.iter().map(|c| (c.id, c.name.clone()));
        let midi = ranked(midi.collect());
        if self.midi_library.is_empty() {
            ui.weak("No MIDI clips yet.");
        } else if midi.is_empty() {
            ui.weak("No matches.");
        }
        for id in midi {
            self.draw_clip_row(ui, ClipRef::Midi(id), nav, rows);
        }

        ui.add_space(8.0);
        ui.separator();
        ui.strong("Project automation");

        // No "+ New" here either; created from a track's lane.
        let automation = self.automation_library.iter();
        let automation = ranked(automation.map(|c| (c.id, c.name.clone())).collect());
        if self.automation_library.is_empty() {
            ui.weak("No automation clips yet.");
        } else if automation.is_empty() {
            ui.weak("No matches.");
        }

        // Tempo and adjustment clips list apart, under "Tempo clips".
        let is_tempo = |id: &u64| {
            let mut library = self.automation_library.iter();
            library.any(|c| c.id == *id && c.is_tempo())
        };
        let (tempo_ids, knob_ids): (Vec<u64>, Vec<u64>) =
            automation.into_iter().partition(is_tempo);
        let first_tempo = tempo_ids.first().copied();
        for id in knob_ids.into_iter().chain(tempo_ids) {
            if Some(id) == first_tempo {
                ui.add_space(4.0);
                ui.strong("Tempo clips");
            }
            self.draw_clip_row(ui, ClipRef::Automation(id), nav, rows);
        }

        ui.add_space(8.0);
        ui.separator();
        ui.strong("Generators");
        // A template is never filtered out: it is the only way to make a first clip.
        for kind in GeneratorTemplate::ALL {
            self.draw_generator_template_row(ui, kind, nav);
        }

        ui.add_space(8.0);
        ui.separator();
        ui.strong("Browse for more");
        self.draw_midi_file_browser(ui, nav);
    }
}
