//! Sample libraries: `SampleLibrary`, path remapping, the cached directory listing, the Samples tab
//! tree, the libraries manager window and its edits.

use super::super::library_dialog::LibraryEdit;
use super::sample_search::{SampleSearch, SearchHit, SearchResult};
use super::sound_fonts::sf2_presets;
use super::*;
use crate::file_kind::{
    has_extension, is_sound_font, sf2_preset, sound_font_file, sound_font_name,
};
use crate::polled_cache::{read_dir_entries, PolledCache};
use crate::ui::widgets::icon_label_after;
use crate::ui::widgets::MenuUntilClosedExt;

fn queued_edits_id() -> egui::Id {
    egui::Id::new("queued_sample_library_edits")
}

/// Edits of the sample libraries made outside the app's own dialog (a plugin window): the app
/// holds the list, so it applies them on its next frame.
pub(crate) fn queue_sample_library_edits(ctx: &egui::Context, edits: Vec<LibraryEdit>) {
    if edits.is_empty() {
        return;
    }
    let id = queued_edits_id();
    ctx.data_mut(|d| {
        d.get_temp_mut_or_default::<Vec<LibraryEdit>>(id)
            .extend(edits)
    });
    ctx.request_repaint_of(egui::ViewportId::ROOT);
}

/// One configured sample-library root, shown on the Samples tab as a
/// collapsible tree; `name`/`root` are persisted, `expanded` (the
/// subfolders currently open, by absolute path) is transient. The root
/// itself has no row and is always expanded.
pub(crate) struct SampleLibrary {
    pub(crate) name: String,
    pub(crate) root: PathBuf,
    pub(super) expanded: std::collections::HashSet<PathBuf>,
}

impl SampleLibrary {
    pub(crate) fn new(name: String, root: PathBuf) -> Self {
        Self {
            name,
            root,
            expanded: std::collections::HashSet::new(),
        }
    }

    /// A folder `old` was renamed to `new`: open folders under it stay open.
    pub(crate) fn remap_expanded(&mut self, old: &Path, new: &Path) {
        remap_paths_under(&mut self.expanded, old, new);
    }
}

/// `path` once the folder `old` it lies in (or is) became `new`; `None`
/// when it isn't under `old`.
pub(crate) fn remap_path(path: &Path, old: &Path, new: &Path) -> Option<PathBuf> {
    let rest = path.strip_prefix(old).ok()?;
    Some(if rest.as_os_str().is_empty() {
        new.to_path_buf()
    } else {
        new.join(rest)
    })
}

/// [`remap_path`] over every path in `set`.
fn remap_paths_under(set: &mut std::collections::HashSet<PathBuf>, old: &Path, new: &Path) {
    *set = set
        .drain()
        .map(|p| remap_path(&p, old, new).unwrap_or(p))
        .collect();
}

/// (subdirectories, sample files and `.sfz` instruments) directly inside `dir`, sorted. One
/// real filesystem read; the Samples tab only ever goes through
/// `SampleDirCache`, never calls this per frame.
pub(super) fn read_dir_listing(dir: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut dirs = Vec::new();
    let mut wavs = Vec::new();
    for (path, is_dir) in read_dir_entries(dir) {
        if is_dir {
            dirs.push(path);
        } else if FileKind::Audio.is(&path) || is_sound_font(&path) {
            wavs.push(path);
        }
    }
    crate::natural_order::sort_paths(&mut dirs);
    crate::natural_order::sort_paths(&mut wavs);
    (dirs, wavs)
}

/// Every directory listing the Samples tab draws, so a frame never
/// touches the filesystem: re-listing each expanded folder per frame
/// (a `read_dir` plus one `stat` per entry) measured ~6 ms per folder on
/// a FUSE-mounted sample pack, and every animated scroll or held arrow
/// key paid that on every frame. Freshness comes from the polled cache's
/// mtime sweep of the folders on screen, plus explicit `clear`s where
/// the app itself renames or deletes samples. Search mode does not walk these listings: it
/// reads the per-library name index in `search`, which this cache keeps current too.
#[derive(Default)]
pub(crate) struct SampleDirCache {
    /// (subdirectories, sample files) per folder.
    listings: PolledCache<(Vec<PathBuf>, Vec<PathBuf>)>,
    pub(crate) search: SampleSearch,
}

impl SampleDirCache {
    /// (subdirectories, sample files) of `dir`, listing it on first use.
    pub(crate) fn listing(&mut self, dir: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
        self.listings
            .get_or_load(dir, || read_dir_listing(dir))
            .clone()
    }

    /// While `idle` (nothing playing or recording): the polled cache's sweep. A moved folder
    /// makes its library's search index rebuild. Call once per frame with the frame time.
    pub(crate) fn refresh(&mut self, now: f64, idle: bool) {
        if idle {
            for dir in self.listings.sweep(now) {
                self.search.mark_stale_under(&dir);
            }
        }
    }

    /// A library's Rescan entry: forget what is cached under `root`; its folders and its
    /// search index are read again.
    pub(crate) fn rescan(&mut self, root: &Path) {
        self.listings.invalidate(root);
        sound_fonts::forget_under(root);
        self.search.mark_stale_under(root);
    }

    /// The ranked files under `root` matching `query`, from the library's index.
    pub(crate) fn search(&mut self, root: &Path, query: &str) -> SearchResult {
        self.search.search(root, query)
    }

    /// Forget everything; the next frame re-lists what it draws.
    pub(crate) fn clear(&mut self) {
        self.listings.clear();
        self.search.mark_all_stale();
    }
}

fn heading_key(root: &Path) -> egui::Id {
    egui::Id::new(("sample_heading_fold", root))
}

/// A library's or Online service's heading as a keyboard row at depth 0 (its folders and files
/// sit one deeper), folding through the egui `CollapsingState` under `fold_id`.
pub(in crate::ui) fn register_heading(
    ui: &egui::Ui,
    order: &mut Vec<NavRow<PathBuf>>,
    root: &Path,
    fold_id: egui::Id,
    open: bool,
) {
    order.push(NavRow::new(root.to_path_buf(), 0, Some(open)));
    ui.data_mut(|d| d.insert_temp(heading_key(root), fold_id));
}

/// The Samples tab's button, opening the libraries dialog on its Add tab.
pub(crate) const SAMPLE_LIBRARIES_BUTTON: &str = "Manage libraries";

/// The Samples tab's right-click entry, opening it on the Manage tab.
pub(crate) const SAMPLE_LIBRARIES_MENU_ENTRY: &str = "Manage libraries…";

impl SlimphonicApp {
    /// Runs `edit` on the folder tree `path` lies in, with its root and its open folders: a
    /// user's library or an Online libraries service's downloads, the longest matching root
    /// (a download folder inside a library is the service's). Keyboard expand and collapse
    /// fire after the trees are drawn and find the tree here.
    fn with_sample_tree<R>(
        &mut self,
        path: &Path,
        edit: impl FnOnce(&Path, &mut std::collections::HashSet<PathBuf>) -> R,
    ) -> Option<R> {
        enum Tree {
            Library(usize),
            Service(usize),
        }
        let services: Vec<PathBuf> = {
            let online = self.online();
            (0..online.recipes.len())
                .map(|i| online.folder(i))
                .collect()
        };
        let libraries = self.sample_libraries.iter().enumerate();
        let (root, tree) = libraries
            .map(|(i, lib)| (lib.root.clone(), Tree::Library(i)))
            .chain(
                services
                    .into_iter()
                    .enumerate()
                    .map(|(i, root)| (root, Tree::Service(i))),
            )
            .filter(|(root, _)| path.starts_with(root))
            .max_by_key(|(root, _)| root.as_os_str().len())?;
        Some(match tree {
            Tree::Library(i) => edit(&root, &mut self.sample_libraries[i].expanded),
            Tree::Service(i) => edit(&root, &mut self.online().expanded[i]),
        })
    }

    /// Opens or closes a folder in place (the keyboard's fold, `NavOutcome::fold`); a library's
    /// or service's heading folds through its `CollapsingState` (`register_heading`).
    pub(super) fn set_sample_dir_open(&mut self, ctx: &egui::Context, dir: &Path, open: bool) {
        if let Some(id) = ctx.data(|d| d.get_temp::<egui::Id>(heading_key(dir))) {
            set_group_open(ctx, id, open);
            return;
        }
        self.with_sample_tree(dir, |_, expanded| {
            if open {
                expanded.insert(dir.to_path_buf());
            } else {
                expanded.remove(dir);
            }
        });
    }

    /// A library's tree, or in search mode a flat ranked list of every
    /// matching file (folders are never results). Draws straight into the
    /// Samples tab's one shared ScrollArea: a per-library ScrollArea here
    /// gave each library its own scrollbar instead of one long list.
    pub(super) fn draw_sample_library_body(
        &mut self,
        ui: &mut egui::Ui,
        library_index: usize,
        order: &mut Vec<NavRow<PathBuf>>,
        scroll_to_selection: bool,
    ) {
        let root = self.sample_libraries[library_index].root.clone();
        // Taken out of `self` for the `&mut self` walk.
        let mut expanded = std::mem::take(&mut self.sample_libraries[library_index].expanded);
        self.draw_sample_folder_body(ui, &root, &mut expanded, order, scroll_to_selection);
        self.sample_libraries[library_index].expanded = expanded;
    }

    /// The body of any library folder, a user's library or an Online libraries service:
    /// its tree with `expanded` open, or the search results under it.
    pub(in crate::ui) fn draw_sample_folder_body(
        &mut self,
        ui: &mut egui::Ui,
        root: &Path,
        expanded: &mut std::collections::HashSet<PathBuf>,
        order: &mut Vec<NavRow<PathBuf>>,
        scroll_to_selection: bool,
    ) {
        let root = root.to_path_buf();
        let query = self.browser_filters.applied(self.left_tab).to_string();
        if search_active(&query) {
            match self.sample_dir_cache.search(&root, &query) {
                SearchResult::Indexing => {
                    ui.weak("Indexing…");
                }
                SearchResult::Hits(hits) => {
                    self.draw_search_hits(ui, &hits, order, scroll_to_selection);
                }
            }
        } else {
            // The rows' sizes and the fragments to leave out.
            self.sample_dir_cache.search.index(&root);
            self.draw_sample_tree_node(ui, &root, 0, expanded, order, scroll_to_selection);
        }
    }

    /// The ranked hits as one flat list in the shared ScrollArea. Every hit joins the keyboard
    /// `order`, but only the rows in view are laid out (a `show_rows` by hand: this list shares
    /// its ScrollArea with the other libraries, so it cannot own one). Row 0 is measured for the
    /// height; the rows above and below the viewport become one gap each.
    fn draw_search_hits(
        &mut self,
        ui: &mut egui::Ui,
        hits: &[SearchHit],
        order: &mut Vec<NavRow<PathBuf>>,
        scroll_to_selection: bool,
    ) {
        order.extend(
            hits.iter()
                .map(|hit| NavRow::new(hit.path.clone(), 0, None)),
        );
        let Some(first) = hits.first() else { return };
        let top = ui.cursor().top();
        let text = &first.display;
        self.draw_sample_file_row(ui, &first.path, 0.0, text, text, None, false);
        let row_height = (ui.cursor().top() - top).max(1.0);
        let gap = |ui: &mut egui::Ui, rows: usize| {
            if rows > 0 {
                ui.add_space(rows as f32 * row_height - ui.spacing().item_spacing.y);
            }
        };
        let clip = ui.clip_rect();
        let end =
            (((clip.bottom() - top) / row_height).ceil().max(1.0) as usize + 1).min(hits.len());
        let start = (((clip.top() - top) / row_height).floor().max(1.0) as usize).min(end);
        gap(ui, start - 1);
        for hit in &hits[start..end] {
            let text = &hit.display;
            self.draw_sample_file_row(ui, &hit.path, 0.0, text, text, None, false);
        }
        gap(ui, hits.len() - end.max(start));
        if scroll_to_selection {
            // The selected row may be unlaid: scroll by its place in the list.
            let selected = self.browser_selection.sample.as_deref();
            if let Some(index) = hits
                .iter()
                .position(|hit| Some(hit.path.as_path()) == selected)
            {
                let min = egui::pos2(ui.min_rect().left(), top + index as f32 * row_height);
                ui.scroll_to_rect(
                    egui::Rect::from_min_size(min, egui::vec2(ui.available_width(), row_height)),
                    None,
                );
            }
        }
    }

    /// One level of a library's tree: subfolders (with an arrow, children
    /// drawn recursively while expanded) then files, all pushed onto the
    /// flattened keyboard-nav `order`.
    fn draw_sample_tree_node(
        &mut self,
        ui: &mut egui::Ui,
        dir: &Path,
        depth: usize,
        expanded: &mut std::collections::HashSet<PathBuf>,
        order: &mut Vec<NavRow<PathBuf>>,
        scroll_to_selection: bool,
    ) {
        const INDENT_PX: f32 = 14.0;
        let indent = depth as f32 * INDENT_PX;
        let (dirs, wavs) = self.sample_dir_cache.listing(dir);
        let active = self.browser_active;
        for child in &dirs {
            let is_expanded = expanded.contains(child);
            order.push(NavRow::new(child.clone(), depth + 1, Some(is_expanded)));
            let is_selected = self.browser_selection.sample.as_deref() == Some(child.as_path());
            let name = child
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            if self.renames.sample_rename.is(child) {
                ui.horizontal(|ui| {
                    ui.add_space(indent);
                    let event = self.renames.sample_rename.show(ui, |ui, edit| {
                        ui.add_sized([ui.available_width(), 20.0], edit)
                    });
                    if let RenameEvent::Confirmed(desired) = event {
                        match self.rename_sample_folder(child, &desired) {
                            Ok(new_dir) => {
                                self.renames.sample_rename.finish();
                                // This library's open folders are out of
                                // `self` during the walk.
                                remap_paths_under(expanded, child, &new_dir);
                            }
                            Err(e) => self.status.error(e),
                        }
                    }
                });
                // Renamed, its children are drawn under the new name next
                // frame.
                if is_expanded && self.renames.sample_rename.is(child) {
                    self.draw_sample_tree_node(
                        ui,
                        child,
                        depth + 1,
                        expanded,
                        order,
                        scroll_to_selection,
                    );
                }
                continue;
            }
            let row = ui.horizontal(|ui| {
                ui.add_space(indent);
                let arrow = if is_expanded {
                    icons::FOLD_OPEN
                } else {
                    icons::FOLD_CLOSED
                };
                let lead = format!("{arrow} ");
                let response = selectable_row(ui, is_selected, active, |ui| {
                    icon_label_after(
                        ui,
                        &lead,
                        icons::PaintedIcon::Folder,
                        &name,
                        egui::Sense::click_and_drag(),
                    )
                    .on_hover_text(texts::fill(
                        "browser.sample_folder",
                        &[("name", &name), ("rename", &rename_hint())],
                    ))
                });
                if row_drag_started(&response) {
                    self.dragging = Some(DragPayload::SampleFolder(child.clone()));
                    self.browser_selection.tree_drag = Some(child.clone());
                }
                if rename_click(ui, ListClick::of(&response), &response) {
                    self.renames
                        .sample_rename
                        .start(child.clone(), name.clone());
                } else if response.clicked() {
                    self.browser_selection.sample = Some(child.clone());
                    if is_expanded {
                        expanded.remove(child.as_path());
                    } else {
                        expanded.insert(child.clone());
                    }
                }
                response.context_menu_until_closed(|ui| {
                    if self.new_folder_entry(ui, child) {
                        expanded.insert(child.clone());
                    }
                    // not a pill: menu entry
                    if ui.button("Rename").clicked() {
                        self.renames
                            .sample_rename
                            .start(child.clone(), name.clone());
                        ui.close();
                    }
                    // not a pill: menu entry
                    if ui.button("Delete").clicked() {
                        match self.refuse_folder_delete(child) {
                            Ok(count) => self.dialogs.delete_folder = Some((child.clone(), count)),
                            Err(e) => self.status.error(e),
                        }
                        ui.close();
                    }
                    open_folder_entry(ui, child, &mut self.status);
                });
                response
            });
            if let Some((from, to)) = self.drop_into_folder(ui, row.response.rect, child) {
                // This library's open folders are out of `self` during the walk.
                remap_paths_under(expanded, &from, &to);
            }
            // Keyboard Up/Down pulls the new selection into view — only if
            // it isn't already (`None`): recentering on every step moved the
            // whole list under the cursor each keypress.
            if is_selected && scroll_to_selection {
                row.inner.scroll_to_me(None);
            }
            if is_expanded {
                self.draw_sample_tree_node(
                    ui,
                    child,
                    depth + 1,
                    expanded,
                    order,
                    scroll_to_selection,
                );
            }
        }
        for wav in &wavs {
            if self.sample_dir_cache.search.is_fragment(wav) {
                continue;
            }
            let name = wav
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            let hover = format!(
                "{name}\n\n{} {}",
                texts::text("browser.sample_file.select"),
                texts::fill("browser.sample_file.drag", &[("rename", &rename_hint())])
            );
            // An `.sf2` unfolds to its presets.
            let open = has_extension(wav, &["sf2"]).then(|| expanded.contains(wav));
            order.push(match open {
                Some(open) => NavRow::unfolding(wav.clone(), depth + 1, open),
                None => NavRow::new(wav.clone(), depth + 1, None),
            });
            let scroll = scroll_to_selection;
            if self.draw_sample_file_row(ui, wav, indent, &name, &hover, open, scroll) {
                if expanded.contains(wav) {
                    expanded.remove(wav);
                } else {
                    expanded.insert(wav.clone());
                }
            }
            if open != Some(true) {
                continue;
            }
            for preset in sf2_presets(wav).iter() {
                let name = sound_font_name(preset);
                order.push(NavRow::new(preset.clone(), depth + 2, None));
                let indent = indent + INDENT_PX;
                self.draw_sample_file_row(ui, preset, indent, &name, &name, None, scroll);
            }
        }
    }

    /// The "New folder" entry of a folder's or library heading's menu; whether it made one, so
    /// the caller opens `parent` to show its name field.
    pub(super) fn new_folder_entry(&mut self, ui: &mut egui::Ui, parent: &Path) -> bool {
        // not a pill: menu entry
        if !ui.button("New folder").clicked() {
            return false;
        }
        ui.close();
        let made = self.new_sample_folder(parent);
        made.map_err(|e| self.status.error(e)).is_ok()
    }

    /// `rect`, a folder row or a library's heading, as where a dragged row of this tab is let
    /// go: it lights while the pointer holds one over it. Where the file or folder was and is
    /// once it moved.
    pub(super) fn drop_into_folder(
        &mut self,
        ui: &egui::Ui,
        rect: egui::Rect,
        folder: &Path,
    ) -> Option<(PathBuf, PathBuf)> {
        // A tree row's drag only: a Project row is a clip of the song's and moves nothing.
        let source = match &self.dragging {
            Some(
                DragPayload::Wav(path)
                | DragPayload::SoundFont(path)
                | DragPayload::SampleFolder(path),
            ) if self.browser_selection.tree_drag.as_ref() == Some(path) => path.clone(),
            _ => return None,
        };
        let (at, released) = ui.input(|i| (i.pointer.interact_pos(), i.pointer.any_released()));
        let over = at.is_some_and(|p| rect.intersect(ui.clip_rect()).contains(p));
        // Its own place takes nothing, and a window over the row takes the drop itself.
        let own = source == folder || source.parent() == Some(folder);
        if !over || own || self.wav_drop_claimed_by_editor(ui.ctx()) {
            return None;
        }
        let stroke = egui::Stroke::new(
            crate::theme::BORDER_WIDTH,
            ui.visuals().selection.stroke.color,
        );
        ui.painter()
            .rect_stroke(rect, 2.0, stroke, egui::StrokeKind::Inside);
        if !released {
            return None;
        }
        self.dragging = None;
        match self.move_sample(&source, folder) {
            Ok(new) => Some((source, new)),
            Err(e) => {
                self.status.error(e);
                None
            }
        }
    }

    /// One sample-file row, shared by the tree (bare filename, indented)
    /// and search mode (path relative to the root, flat). `open` is the fold of an `.sf2` row
    /// in the tree; whether its arrow was clicked.
    #[allow(clippy::too_many_arguments)]
    fn draw_sample_file_row(
        &mut self,
        ui: &mut egui::Ui,
        wav: &Path,
        indent: f32,
        display: &str,
        hover_text: &str,
        open: Option<bool>,
        scroll_to_selection: bool,
    ) -> bool {
        let mut fold = false;
        ui.horizontal(|ui| {
            ui.add_space(indent);
            if let Some(open) = open {
                let arrow = if open {
                    icons::FOLD_OPEN
                } else {
                    icons::FOLD_CLOSED
                };
                let arrow = egui::Label::new(arrow).sense(egui::Sense::click());
                fold = ui.add(arrow).clicked();
            }
            let preset = sf2_preset(wav);
            if self.renames.sample_rename.target().map(PathBuf::as_path) == Some(wav) {
                let event = self.renames.sample_rename.show(ui, |ui, edit| {
                    ui.add_sized([ui.available_width(), 20.0], edit)
                });
                if let RenameEvent::Confirmed(desired) = event {
                    match self.rename_sample_file(wav, &desired) {
                        Ok(()) => {
                            self.renames.sample_rename.finish();
                        }
                        Err(e) => self.status.error(e),
                    }
                }
                return;
            }

            let name = wav
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            let sound_font = is_sound_font(wav);
            let facts = sound_font
                .then(|| self.sample_dir_cache.search.sound_font(wav))
                .flatten();
            let file = sound_font_file(wav);
            let (glyph, hover) = if sound_font {
                let folder = file.parent().unwrap_or(file).display();
                let mut hover = format!("{name}\n{folder}");
                if let Some(facts) = facts {
                    let plural = if facts.sounds == 1 { "" } else { "s" };
                    hover.push_str(&format!("\n{} sound{plural}", facts.sounds));
                }
                (icons::SOUND_FONT, hover)
            } else {
                (icons::SAMPLE, hover_text.to_string())
            };
            let size = facts.map(|f| crate::app_online_libraries::format_size(f.size));
            let label = format!("{glyph} {display}");
            let is_selected = self.browser_selection.sample.as_deref() == Some(wav);
            let response = selectable_row(ui, is_selected, self.browser_active, |ui| {
                let row = |ui: &mut egui::Ui| {
                    truncating_label(ui, &label, egui::Sense::click_and_drag()).on_hover_text(hover)
                };
                let Some(size) = size else { return row(ui) };
                // The size first, from the right, so a long name is what gets cut.
                let from_right = egui::Layout::right_to_left(egui::Align::Center);
                ui.with_layout(from_right, |ui| {
                    ui.weak(size);
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), row)
                        .inner
                })
                .inner
            });
            if is_selected {
                // Keyboard Up/Down pulls the new selection into view, only
                // if it isn't already; see `draw_sample_tree_node`.
                if scroll_to_selection {
                    response.scroll_to_me(None);
                }
            }
            if row_drag_started(&response) {
                self.dragging = Some(if sound_font {
                    DragPayload::SoundFont(wav.to_path_buf())
                } else {
                    DragPayload::Wav(wav.to_path_buf())
                });
                self.browser_selection.tree_drag = Some(wav.to_path_buf());
                self.stop_sample_preview();
            }
            let click = list_click(ui, egui::Id::new(("sample_row", wav)), &response);
            // A preset is no file of its own to rename.
            if preset.is_none() && rename_click(ui, click, &response) {
                self.renames
                    .sample_rename
                    .start(wav.to_path_buf(), name.clone());
            } else if click.is_single() {
                self.browser_selection.sample = Some(wav.to_path_buf());
                self.preview_sample(wav);
            } else if sound_font && click.is_double() {
                let path = wav.to_path_buf();
                self.run_busy(move |app, _| app.drop_sound_font(&path, None));
            }
            response.context_menu_until_closed(|ui| {
                // not a pill: menu entry
                if preset.is_none() && ui.button("Rename").clicked() {
                    self.renames
                        .sample_rename
                        .start(wav.to_path_buf(), name.clone());
                    ui.close();
                }
                // No Delete for an instrument: it would leave its sounds behind unsaid.
                if sound_font {
                    // The Drum Kit plays `.sfz` files only.
                    let kit_too = has_extension(wav, &["sfz"]);
                    for (kit, key) in [
                        (true, "soundfont.add_as_kit"),
                        (false, "soundfont.add_as_player"),
                    ] {
                        // not a pill: menu entry
                        if (kit_too || !kit) && ui.button(texts::text(key)).clicked() {
                            let path = wav.to_path_buf();
                            self.run_busy(move |app, _| {
                                app.add_sound_font_track(&path, kit, None);
                            });
                            ui.close();
                        }
                    }
                    let file = sound_font_file(wav);
                    open_folder_entry(ui, file.parent().unwrap_or(file), &mut self.status);
                    return;
                }
                // not a pill: menu entry
                if ui.button("Delete").clicked() {
                    if let Err(e) = self.delete_sample_file(wav) {
                        self.status.error(e);
                    }
                    ui.close();
                }
            });
        });
        fold
    }

    /// The question a Delete asks when no wastebasket can take the file
    /// (`Dialogs::delete_for_good`).
    pub(crate) fn draw_delete_for_good_question(&mut self, ctx: &egui::Context) {
        let Some(path) = self.dialogs.delete_for_good.clone() else {
            return;
        };
        let message = format!(
            "{} cannot go to the {}. Deleting it cannot be undone, and the undo history will be \
             cleared.",
            path.file_name().unwrap_or_default().to_string_lossy(),
            crate::platform::trash::bin_name()
        );
        let buttons = ["Delete for good", "Cancel"];
        let Some(answer) = crate::ui::confirm_modal(ctx, "Delete for good?", &message, &buttons, 1)
        else {
            return;
        };
        self.dialogs.delete_for_good = None;
        if answer == 0 {
            if let Err(e) = self.delete_sample_file_for_good(&path) {
                self.status.error(e);
            }
        }
    }

    /// The inline field renaming library `i`'s display name, in place of
    /// its heading.
    pub(super) fn draw_sample_library_rename(&mut self, ui: &mut egui::Ui, i: usize) {
        let event = self.renames.sample_library_rename.show(ui, |ui, edit| {
            ui.add_sized([ui.available_width(), 20.0], edit)
        });
        if let RenameEvent::Confirmed(desired) = event {
            let desired = desired.trim();
            if crate::is_reasonable_name(desired) {
                self.sample_libraries[i].name = desired.to_string();
                self.persist_sample_libraries();
            }
            self.renames.sample_library_rename.finish();
        }
    }

    /// Persists `sample_libraries` after every add/rename/remove.
    /// Best-effort: a failure is a status message.
    pub(crate) fn persist_sample_libraries(&mut self) {
        let entries: Vec<settings::SampleLibraryEntry> = self
            .sample_libraries
            .iter()
            .map(|l| settings::SampleLibraryEntry {
                name: l.name.clone(),
                path: l.root.clone(),
            })
            .collect();
        if let Err(e) = settings::save_sample_libraries(&entries) {
            self.status
                .error(format!("Failed to save sample library settings: {e}"));
        }
    }

    /// The shared libraries dialog for the sample libraries, if open, after the edits a plugin
    /// window's picker queued.
    pub(crate) fn draw_sample_library_manager_window(&mut self, ctx: &egui::Context) {
        let queued = ctx.data_mut(|d| d.remove_temp::<Vec<LibraryEdit>>(queued_edits_id()));
        self.apply_sample_library_edits(queued.unwrap_or_default());
        let Some(dialog) = &mut self.sample_library_manager else {
            return;
        };
        let rows: Vec<(String, PathBuf)> = self
            .sample_libraries
            .iter()
            .map(|l| (l.name.clone(), l.root.clone()))
            .collect();
        let (edits, close) = super::super::library_dialog::show_window(
            ctx,
            "sample_library_manager",
            "Sample Libraries",
            "sample",
            dialog,
            &rows,
        );
        self.apply_sample_library_edits(edits);
        if close {
            self.sample_library_manager = None;
        }
    }

    /// Applies the dialog's edits to `sample_libraries` and persists them.
    pub(crate) fn apply_sample_library_edits(&mut self, edits: Vec<LibraryEdit>) {
        if edits.is_empty() {
            return;
        }
        for edit in edits {
            match edit {
                LibraryEdit::Add { name, path } => {
                    self.sample_dir_cache.search.index(&path);
                    self.sample_libraries.push(SampleLibrary::new(name, path));
                }
                LibraryEdit::Rename { index, name } => {
                    if let Some(lib) = self.sample_libraries.get_mut(index) {
                        lib.name = name;
                    }
                }
                LibraryEdit::Remove(index) => {
                    if index < self.sample_libraries.len() {
                        self.sample_libraries.remove(index);
                    }
                }
            }
        }
        self.persist_sample_libraries();
    }

    /// The Samples tab's button: the libraries dialog on its Add tab.
    pub(super) fn open_sample_libraries_adding(&mut self) {
        self.sample_library_manager = Some(LibraryDialog::new_adding(self.library_dialog_start()));
    }

    /// The Samples tab's right-click entry: the dialog on its Manage tab.
    pub(super) fn open_sample_libraries_managing(&mut self) {
        self.sample_library_manager =
            Some(LibraryDialog::new_managing(self.library_dialog_start()));
    }

    /// Where the libraries dialog's Add tab starts browsing.
    fn library_dialog_start(&self) -> PathBuf {
        self.save
            .home
            .saved()
            .map(std::path::Path::to_path_buf)
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("/"))
    }
}
