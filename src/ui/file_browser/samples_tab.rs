//! The Samples tab body: `draw_samples_tab`, the Project section and the sample clip rows.

use super::*;
use crate::file_kind::{is_sound_font, sf2_preset};
use crate::ui::widgets::{paint_fold_triangle, MenuUntilClosedExt};

/// Tallest the Samples tab's Project list grows before it scrolls.
const PROJECT_SAMPLES_MAX_HEIGHT: f32 = 140.0;

/// The Preview gain knob's interaction id; the tests read its response rect under it.
pub(super) const PREVIEW_GAIN_KNOB_ID: &str = "preview_gain_knob";

/// Where the clean-up pill leaves its rect, for the tests.
pub(super) fn clean_up_pill_id() -> egui::Id {
    egui::Id::new("clean_up_pill_rect")
}

impl SlimphonicApp {
    /// The Samples tab below its Project section and filter box (both drawn by
    /// `draw_file_browser`): every configured library as a collapsible tree (a plain
    /// heading while searching), keyboard navigation with previews, and the
    /// "Add sample libraries" button.
    pub(super) fn draw_samples_tab(&mut self, ui: &mut egui::Ui, keys: BrowserKeys) {
        // Consumed one frame after `handle_list_navigation` set
        // it; see `BrowserSelection::scroll_to_selection`.
        let scroll_to_selection = std::mem::take(&mut self.browser_selection.scroll_to_selection);
        let idle = !self.playing && !self.recording;
        self.sample_dir_cache.refresh(ui.input(|i| i.time), idle);
        // Always visible: the one way besides the tab's right-click
        // menu to open the add flow.
        egui::Panel::bottom("sample_libraries_add_button")
            .frame(egui::Frame::new())
            .show_separator_line(false)
            .show_inside(ui, |ui| {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    // So the focus outline isn't clipped.
                    ui.add_space(1.0);
                    if crate::ui::widgets::pill_button(ui, SAMPLE_LIBRARIES_BUTTON).clicked() {
                        self.open_sample_libraries_adding();
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // So the knob's focus outline isn't clipped.
                        ui.add_space(1.0);
                        self.draw_preview_gain_knob(ui);
                        ui.label("Gain");
                    });
                });
                ui.add_space(4.0);
            });

        egui::CentralPanel::default()
            .frame(egui::Frame::new())
            .show_inside(ui, |ui| {
                self.draw_starter_pack_row(ui);
                if self.sample_libraries.is_empty() && self.online().recipes.is_empty() {
                    // An empty Samples tab shows only the buttons.
                    return;
                }

                let mut order: Vec<NavRow<PathBuf>> = Vec::new();
                // The one scrollbar for every library. Not animated: a
                // keyboard step should land instantly, not slide.
                // `auto_shrink([false, true])`: see the sibling
                // comment on the Instruments/Effects list's own
                // `ScrollArea` for why this matters.
                // While a query is active, each library's
                // `CollapsingHeader` is skipped, not forced open: its
                // body never runs while collapsed, so a collapsed
                // library would drop out of the results, and forcing
                // it open would overwrite its remembered state. Skipped,
                // that state is untouched and back once the query
                // clears (sub-folders work the same way, see
                // `draw_sample_library_body`).
                let searching = search_active(self.browser_filters.applied(self.left_tab));
                egui::ScrollArea::vertical()
                    .id_salt("sample_libraries_scroll")
                    .animated(false)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        self.draw_online_libraries_section(ui, &mut order, scroll_to_selection);
                        for i in 0..self.sample_libraries.len() {
                            let name = self.sample_libraries[i].name.clone();
                            let root = self.sample_libraries[i].root.clone();
                            let header_id = ui.make_persistent_id(("sample_library", i));
                            let fold_id = header_fold_id(ui, ("sample_library", i));
                            let header = if self.renames.sample_library_rename.is(&root) {
                                self.draw_sample_library_rename(ui, i);
                                // The body stays as it was, open or not.
                                let open = searching
                                    || egui::collapsing_header::CollapsingState::load(
                                        ui.ctx(),
                                        fold_id,
                                    )
                                    .is_none_or(|s| s.is_open());
                                if open {
                                    ui.indent(header_id, |ui| {
                                        self.draw_sample_library_body(
                                            ui,
                                            i,
                                            &mut order,
                                            scroll_to_selection,
                                        );
                                    });
                                }
                                None
                            } else if searching {
                                let header = super::truncating_label(
                                    ui,
                                    egui::RichText::new(&name).strong(),
                                    egui::Sense::click(),
                                );
                                self.draw_sample_library_body(
                                    ui,
                                    i,
                                    &mut order,
                                    scroll_to_selection,
                                );
                                Some(header)
                            } else {
                                let open = egui::collapsing_header::CollapsingState::load_with_default_open(
                                    ui.ctx(), fold_id, true,
                                )
                                .is_open();
                                register_heading(ui, &mut order, &root, fold_id, open);
                                let selected = self.browser_selection.sample.as_ref() == Some(&root);
                                let header = selectable_row(ui, selected, self.browser_active, |ui| {
                                    egui::CollapsingHeader::new(&name)
                                        .id_salt(("sample_library", i))
                                        .default_open(true)
                                        .show(ui, |ui| {
                                            self.draw_sample_library_body(
                                                ui,
                                                i,
                                                &mut order,
                                                scroll_to_selection,
                                            );
                                        })
                                        .header_response
                                });
                                if header.clicked() {
                                    self.browser_selection.sample = Some(root.clone());
                                }
                                Some(header)
                            };
                            // A library's name is its display name, as in
                            // the Manage dialog; the folder keeps its own.
                            if let Some(header) = header {
                                let header = header.on_hover_text(texts::fill(
                                    "browser.sample_library",
                                    &[("path", &root.display()), ("rename", &rename_hint())],
                                ));
                                self.drop_into_folder(ui, header.rect, &root);
                                header.context_menu_until_closed(|ui| {
                                    if self.new_folder_entry(ui, &root) {
                                        self.set_sample_dir_open(ui.ctx(), &root, true);
                                    }
                                    // not a pill: menu entry
                                    if ui.button("Rename").clicked() {
                                        self.renames
                                            .sample_library_rename
                                            .start(root.clone(), name.clone());
                                        ui.close();
                                    }
                                    // not a pill: menu entry
                                    if ui
                                        .button("Rescan")
                                        .on_hover_text(texts::text("browser.sample_library_rescan"))
                                        .clicked()
                                    {
                                        self.sample_dir_cache.rescan(&root);
                                        ui.close();
                                    }
                                    open_folder_entry(ui, &root, &mut self.status);
                                });
                                if rename_click(ui, ListClick::of(&header), &header) {
                                    self.renames
                                        .sample_library_rename
                                        .start(root.clone(), name.clone());
                                }
                            }
                        }
                    });

                // A file renamed during a search is listed once its index is rebuilt: scroll then.
                let selected = self.browser_selection.sample.as_ref();
                if scroll_to_selection
                    && searching
                    && selected.is_some_and(|s| order.iter().all(|r| r.key != *s))
                {
                    self.browser_selection.scroll_to_selection = true;
                }

                // Up/Down walk the flattened order across every
                // library, previewing each sample; the folds open and close
                // (`handle_tree_navigation`). Space deliberately does not
                // preview: it's the transport's Play/Stop.
                let had_selection = self.browser_selection.sample.clone();
                let nav = handle_tree_navigation(
                    ui.ctx(),
                    &order,
                    &mut self.browser_selection.sample,
                    keys,
                );
                if nav.moved {
                    self.browser_selection.scroll_to_selection = true;
                }
                if let Some((dir, open)) = &nav.fold {
                    self.set_sample_dir_open(ui.ctx(), dir, *open);
                }
                // Picked before the index knew it for a fragment, it has no row any more.
                let search = &self.sample_dir_cache.search;
                let selected = &mut self.browser_selection.sample;
                selected.take_if(|path| search.is_fragment(path));
                // A folder has nothing to preview or add.
                let file = (self.browser_selection.sample.clone())
                    .filter(|p| !order.iter().any(|r| r.key == *p && r.is_folder()));
                if let Some(path) = file {
                    if nav.enter {
                        self.run_busy(move |app, _| {
                            if is_sound_font(&path) {
                                app.drop_sound_font(&path, None);
                            } else {
                                app.add_instrument_track_with_sample(&path);
                            }
                        });
                        // Otherwise the Enter stays pending and would
                        // re-add on the next press.
                        self.browser_selection.sample = None;
                    } else if self.browser_selection.sample != had_selection {
                        self.preview_sample(&path);
                    }
                }
                // Keep the rows around the cursor decoded, and stop a
                // streamed preview the cursor has left; cheap when
                // nothing moved (see `PreviewDecoder::set_window`).
                if let Some(sample_rate) = self.audio.as_ref().map(|a| a.sample_rate) {
                    let window = crate::sample_preview::neighbour_window(
                        &order,
                        |r| &r.key,
                        self.browser_selection.sample.as_deref(),
                        |r| !r.is_folder(),
                    );
                    // An instrument's row stands for the one sound its click plays.
                    let search = &self.sample_dir_cache.search;
                    let window = window.map(|path| {
                        // A preset of an `.sf2` stands for itself.
                        path.and_then(
                            |path| match is_sound_font(&path) && sf2_preset(&path).is_none() {
                                true => search.sound_font(&path)?.sound().ok(),
                                false => Some(path),
                            },
                        )
                    });
                    self.preview_decoder.set_window(window, sample_rate);
                }
            });
    }

    /// The Samples tab's "Project" section, above the filter box: every
    /// sample clip in the project's library, in its own colour, unfiltered
    /// (the filter is for the libraries below). The one place a sample
    /// clip's own menu lives (a right-click on a placement removes that
    /// placement), so "Change color" and "Rename" act on the library clip
    /// and every placement follows. Dragging a row places it like a
    /// library file. Scrolls past a fixed height so a big project can't
    /// push the libraries off the pane.
    pub(super) fn draw_project_samples(&mut self, ui: &mut egui::Ui) {
        // The broom cleans the project's WAVs only, so it sits on this heading.
        let sort = heading_with_sort(ui, "Project", |ui| {
            if !self.save.home.is_unsaved() {
                self.draw_clean_up_pill(ui);
            }
        });
        if sort {
            self.sort_sample_library();
        }
        let mut delete: Option<u64> = None;
        if self.sample_library.is_empty() {
            ui.weak("no project samples yet");
        } else {
            egui::ScrollArea::vertical()
                .id_salt("project_samples")
                .max_height(PROJECT_SAMPLES_MAX_HEIGHT)
                .auto_shrink([false, true])
                .show(ui, |ui| self.draw_sample_clip_rows(ui, &mut delete));
        }
        if let Some(sample_id) = delete {
            self.delete_sample_clip(sample_id);
            self.sample_dir_cache.clear();
            self.preview_decoder.clear();
        }
        ui.add_space(4.0);
    }

    /// The starter pack's button while no library is listed, or its progress while it loads.
    fn draw_starter_pack_row(&mut self, ui: &mut egui::Ui) {
        use crate::starter_pack::{megabytes as mb, StarterPackView};
        let pill = |ui: &mut egui::Ui, key| {
            crate::ui::widgets::pill_button(ui, crate::texts::text(key)).clicked()
        };
        let pressed = match self.starter_pack_view() {
            Some(StarterPackView::Idle { size }) if self.sample_libraries.is_empty() => {
                let pressed = pill(ui, "starter_pack.download");
                let size = mb(size);
                ui.label(crate::texts::fill("starter_pack.about", &[("size", &size)]));
                pressed
            }
            Some(StarterPackView::Downloading { done, size }) => {
                let (done, size) = (mb(done), mb(size));
                ui.label(crate::texts::fill(
                    "starter_pack.downloading",
                    &[("done", &done), ("size", &size)],
                ));
                pill(ui, "starter_pack.cancel")
            }
            Some(StarterPackView::Unpacking) => {
                ui.label(crate::texts::text("starter_pack.unpacking"));
                false
            }
            _ => return,
        };
        ui.add_space(6.0);
        if pressed {
            self.press_starter_pack();
        }
    }

    /// The Preview gain knob at the right end of the Samples tab's bottom row, beside the
    /// "Manage libraries" pill, labelled "Gain" by the caller: how loud the
    /// Browser's audition plays, straight to the output (this machine's setting, no undo step).
    /// Double-click resets to -6 dB.
    fn draw_preview_gain_knob(&mut self, ui: &mut egui::Ui) {
        use crate::audio::{PREVIEW_GAIN_DEFAULT_DB, PREVIEW_GAIN_MAX_DB, PREVIEW_GAIN_MIN_DB};
        let mut db = self.preview_decoder.gain_db;
        let response = crate::ui::widgets::knob_ui(
            ui,
            egui::Id::new(PREVIEW_GAIN_KNOB_ID),
            &mut db,
            PREVIEW_GAIN_MIN_DB,
            PREVIEW_GAIN_MAX_DB,
            crate::ui::widgets::KnobSize::S,
            PREVIEW_GAIN_DEFAULT_DB,
            crate::ui::widgets::db_format(0),
            None,
            None,
        );
        if response.double_clicked() {
            self.reset_preview_gain();
        } else if response.changed() {
            self.preview_decoder.gain_db = db;
            // Saved when the gesture ends, not on every frame of a drag.
            if !response.dragged() {
                self.save_preview_gain();
            }
        }
        if response.drag_stopped() {
            self.save_preview_gain();
        }
        response.on_hover_text(texts::text("browser.preview_gain"));
    }

    /// Back to -6 dB (the knob's reset), kept like any change.
    pub(crate) fn reset_preview_gain(&mut self) {
        self.preview_decoder.gain_db = crate::audio::PREVIEW_GAIN_DEFAULT_DB;
        self.save_preview_gain();
    }

    fn save_preview_gain(&mut self) {
        if let Err(e) = crate::settings::save_preview_gain_db(self.preview_decoder.gain_db) {
            self.status
                .error(format!("Could not save the Preview gain: {e}"));
        }
    }

    /// The icon-only broom on the "Project" heading's line: drops the unused samples and moves
    /// the unused WAVs out of `samples/` (one undo step). Its rect is left in egui's temp data
    /// for the tests.
    fn draw_clean_up_pill(&mut self, ui: &mut egui::Ui) {
        let h = ui.spacing().interact_size.y;
        let em = ui.text_style_height(&egui::TextStyle::Button);
        let accent = crate::theme::palette().daw_accent;
        let clean_up = super::super::widgets::pill_painted(
            ui,
            egui::vec2(h * 1.4, h),
            false,
            accent,
            true,
            |p, rect, color| {
                let slot = egui::Rect::from_center_size(rect.center(), egui::vec2(em, em));
                icons::paint_broom(p, slot, icons::line_art_stroke(em, color));
            },
        );
        ui.ctx()
            .data_mut(|d| d.insert_temp(clean_up_pill_id(), clean_up.rect));
        if clean_up
            .on_hover_text(texts::text("browser.clean_up"))
            .clicked()
        {
            self.run_busy(|app, _| app.clean_up_reporting());
        }
    }

    /// The rows of `draw_project_samples`: a clip each, except that clips named alike up to a
    /// final letter (`names::letter_group`, two or more) are one foldable row at the first's place.
    fn draw_sample_clip_rows(&mut self, ui: &mut egui::Ui, delete: &mut Option<u64>) {
        let entries: Vec<(u64, String)> = self
            .sample_library
            .iter()
            .map(|c| (c.id, c.name.clone()))
            .collect();
        for (sample_id, name) in &entries {
            let stem = crate::names::letter_group(name);
            let members: Vec<u64> = entries
                .iter()
                .filter(|(_, n)| stem.is_some() && crate::names::letter_group(n) == stem)
                .map(|(id, _)| *id)
                .collect();
            match stem {
                Some(stem) if members.len() > 1 => {
                    if members[0] == *sample_id {
                        self.draw_sample_group(ui, stem, &members, delete);
                    }
                }
                _ => self.draw_sample_clip_row(ui, *sample_id, delete),
            }
        }
    }

    /// The row of a group of clips named alike: a fold triangle and the stem; the clips' own
    /// rows under it, indented, while open. Not draggable, no colour, no preview. Its one menu
    /// entry renames every clip, each keeping its letter.
    fn draw_sample_group(
        &mut self,
        ui: &mut egui::Ui,
        stem: &str,
        members: &[u64],
        delete: &mut Option<u64>,
    ) {
        let id = ui.make_persistent_id(("sample_group", stem));
        let mut fold =
            egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, false);
        if self.renames.sample_group_rename.is(&stem.to_string()) {
            let event = self.renames.sample_group_rename.show(ui, |ui, edit| {
                ui.add_sized([ui.available_width(), 20.0], edit)
            });
            if let RenameEvent::Confirmed(desired) = event {
                // A refused name leaves the field open for a correction.
                if self.rename_sample_group(stem, &desired).is_ok() {
                    self.renames.sample_group_rename.finish();
                }
            }
        } else {
            let response = ui
                .horizontal(|ui| {
                    let (slot, triangle) =
                        ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::click());
                    let label = truncating_label(ui, stem, egui::Sense::click());
                    let open = fold.is_open();
                    let hovered = triangle.hovered() || label.hovered();
                    paint_fold_triangle(ui, slot.center(), !open, hovered);
                    if triangle.clicked() || label.clicked() {
                        fold.toggle(ui);
                    }
                    label
                })
                .inner;
            response.context_menu_until_closed(|ui| {
                // not a pill: menu entry
                if ui.button("Rename").clicked() {
                    self.renames
                        .sample_group_rename
                        .start_selecting_all(stem.to_string(), stem);
                    ui.close();
                }
            });
        }
        if fold.is_open() {
            ui.indent(id, |ui| {
                for &sample_id in members {
                    self.draw_sample_clip_row(ui, sample_id, delete);
                }
            });
        }
        fold.store(ui.ctx());
    }

    /// One clip's row: its colour dot and name, with the clip's menu.
    fn draw_sample_clip_row(
        &mut self,
        ui: &mut egui::Ui,
        sample_id: u64,
        delete: &mut Option<u64>,
    ) {
        let Some(clip) = self.sample_library.iter().find(|c| c.id == sample_id) else {
            return;
        };
        let (name, path) = (clip.name.clone(), clip.path.clone());
        let clip_ref = ClipRef::Sample(sample_id);
        let dot_color = placed_clip_color(ui, &self.tracks, &self.tempo_row.instances, clip_ref);
        ui.horizontal(|ui| {
            let (dot_rect, _) =
                ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
            ui.painter().rect_filled(dot_rect, 2.0, dot_color);
            // Selected and previewed on a click, as a library file is.
            let is_selected = self.browser_selection.sample.as_deref() == Some(path.as_path());
            let tag = self.save.holder_tag(self.clip_piece(clip_ref));
            let response = crate::ui::widgets::with_name_tag(ui, tag, |ui| {
                selectable_row(ui, is_selected, self.browser_active, |ui| {
                    truncating_label(ui, &name, egui::Sense::click_and_drag())
                        .on_hover_text(texts::text("browser.sample_row"))
                })
            });
            if row_drag_started(&response) {
                self.dragging = Some(DragPayload::Wav(path.clone()));
                self.browser_selection.tree_drag = None;
                self.stop_sample_preview();
            }
            response.context_menu_until_closed(|ui| {
                // not a pill: menu entry
                if ui.button("Rename").clicked() {
                    // The same floating dialog as a placement's rename,
                    // above this row.
                    self.start_clip_rename(clip_ref, name.clone(), Some(response.rect));
                    ui.close();
                }
                // not a pill: menu entry
                if ui.button("Delete").clicked() {
                    *delete = Some(sample_id);
                    ui.close();
                }
            });
            let click = list_click(
                ui,
                egui::Id::new(("project_sample_row", sample_id)),
                &response,
            );
            if click.is_single() {
                self.browser_selection.clicked_clip = Some(clip_ref);
            }
            if rename_click(ui, click, &response) {
                self.start_clip_rename(clip_ref, name.clone(), Some(response.rect));
            } else if click.is_single() {
                self.browser_selection.sample = Some(path.clone());
                self.preview_sample(&path);
            }
        });
    }
}
