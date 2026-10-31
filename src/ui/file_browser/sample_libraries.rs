//! Sample libraries: `SampleLibrary`, path remapping, the cached directory listing, the Samples tab
//! tree, the libraries manager window and its edits.

use super::*;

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

/// (subdirectories, sample files) directly inside `dir`, sorted. One
/// real filesystem read; the Samples tab only ever goes through
/// `SampleDirCache`, never calls this per frame.
fn read_dir_listing(dir: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut dirs = Vec::new();
    let mut wavs = Vec::new();
    if let Ok(read_dir) = std::fs::read_dir(dir) {
        for entry in read_dir.flatten() {
            let path = entry.path();
            // `file_type()` comes free with the directory entry on most
            // filesystems; only a symlink (or a filesystem that doesn't
            // report types) needs the extra `stat`.
            let is_dir = match entry.file_type() {
                Ok(t) if t.is_dir() => true,
                Ok(t) if t.is_symlink() => path.is_dir(),
                Ok(_) => false,
                Err(_) => path.is_dir(),
            };
            if is_dir {
                // `samples/.cleaned/` holds Clean Up's undoable leftovers.
                if !entry.file_name().to_string_lossy().starts_with('.') {
                    dirs.push(path);
                }
            } else if is_supported_audio_file(&path) {
                wavs.push(path);
            }
        }
    }
    crate::natural_order::sort_paths(&mut dirs);
    crate::natural_order::sort_paths(&mut wavs);
    (dirs, wavs)
}

/// One cached directory listing plus the directory's own mtime, which
/// changes whenever an entry inside it is added, removed or renamed.
struct CachedDirListing {
    modified: Option<std::time::SystemTime>,
    dirs: Vec<PathBuf>,
    wavs: Vec<PathBuf>,
    /// Drawn since the last `refresh` sweep; anything else is evicted
    /// there, so the sweep only ever stats folders still on screen.
    used: bool,
}

/// Every directory listing the Samples tab draws, so a frame never
/// touches the filesystem: re-listing each expanded folder per frame
/// (a `read_dir` plus one `stat` per entry) measured ~6 ms per folder on
/// a FUSE-mounted sample pack, and every animated scroll or held arrow
/// key paid that on every frame. Freshness comes from a once-a-second
/// mtime sweep of the folders on screen, plus explicit `clear`s where
/// the app itself renames or deletes samples.
#[derive(Default)]
pub(crate) struct SampleDirCache {
    entries: std::collections::HashMap<PathBuf, CachedDirListing>,
    /// `ui.input().time` of the last mtime sweep.
    last_refresh: f64,
}

impl SampleDirCache {
    /// How often `refresh` actually stats the on-screen folders.
    const REFRESH_INTERVAL_SECS: f64 = 1.0;

    /// (subdirectories, sample files) of `dir`, listing it on first use.
    pub(crate) fn listing(&mut self, dir: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
        let entry = self
            .entries
            .entry(dir.to_path_buf())
            .or_insert_with(|| Self::list(dir));
        entry.used = true;
        (entry.dirs.clone(), entry.wavs.clone())
    }

    /// Every sample file anywhere under `root`, sorted, for search mode;
    /// walked through the same per-folder cache so the sweep keeps it
    /// fresh too.
    pub(crate) fn files_under(&mut self, root: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        let mut pending = vec![root.to_path_buf()];
        while let Some(dir) = pending.pop() {
            let (dirs, wavs) = self.listing(&dir);
            out.extend(wavs);
            pending.extend(dirs);
        }
        crate::natural_order::sort_paths(&mut out);
        out
    }

    /// Once per `REFRESH_INTERVAL_SECS`: re-list any drawn folder whose
    /// mtime moved (or that vanished), and forget the ones not drawn
    /// since the previous sweep. Call once per frame with the frame time.
    pub(crate) fn refresh(&mut self, now: f64) {
        if now - self.last_refresh < Self::REFRESH_INTERVAL_SECS {
            return;
        }
        self.last_refresh = now;
        self.entries.retain(|_, e| std::mem::take(&mut e.used));
        for (dir, entry) in &mut self.entries {
            if Self::modified(dir) != entry.modified {
                *entry = Self::list(dir);
                entry.used = true;
            }
        }
    }

    /// Forget everything; the next frame re-lists what it draws.
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
    }

    /// Whether `path` is a folder row the tree drew, answered from the
    /// listings already cached (a root is a key, any other folder is in
    /// its parent's `dirs`), so no `stat` per frame.
    pub(crate) fn is_folder_row(&self, path: &Path) -> bool {
        self.entries.contains_key(path)
            || path
                .parent()
                .and_then(|parent| self.entries.get(parent))
                .is_some_and(|e| e.dirs.iter().any(|d| d == path))
    }

    fn list(dir: &Path) -> CachedDirListing {
        let (dirs, wavs) = read_dir_listing(dir);
        CachedDirListing {
            modified: Self::modified(dir),
            dirs,
            wavs,
            used: false,
        }
    }

    fn modified(dir: &Path) -> Option<std::time::SystemTime> {
        std::fs::metadata(dir).and_then(|m| m.modified()).ok()
    }
}

/// The Samples tab's button, opening the libraries dialog on its Add tab.
pub(crate) const SAMPLE_LIBRARIES_BUTTON: &str = "Manage libraries";

/// The Samples tab's right-click entry, opening it on the Manage tab.
pub(crate) const SAMPLE_LIBRARIES_MENU_ENTRY: &str = "Manage libraries…";

impl SlimphonicApp {
    /// Which configured library `path` lives under (longest-matching
    /// root); keyboard expand/collapse fires after the tree is drawn and
    /// needs to look it up.
    fn sample_library_index_for(&self, path: &Path) -> Option<usize> {
        self.sample_libraries
            .iter()
            .enumerate()
            .filter(|(_, lib)| path.starts_with(&lib.root))
            .max_by_key(|(_, lib)| lib.root.as_os_str().len())
            .map(|(i, _)| i)
    }

    /// Expands a folder in place and moves the selection onto its first
    /// row (Enter/Right); already expanded just moves onto the first child.
    /// Untouched if the folder is empty.
    pub(super) fn expand_sample_dir(&mut self, dir: &Path) {
        let Some(i) = self.sample_library_index_for(dir) else {
            return;
        };
        self.sample_libraries[i].expanded.insert(dir.to_path_buf());
        let (dirs, wavs) = self.sample_dir_cache.listing(dir);
        if let Some(first) = dirs.into_iter().next().or_else(|| wavs.into_iter().next()) {
            self.browser_selection.sample = Some(first);
        }
    }

    /// Collapses (Left): an expanded selected folder collapses in place;
    /// otherwise the enclosing folder collapses and the selection lands on
    /// it. No-op on a root-level row.
    pub(super) fn collapse_sample_dir(&mut self, path: &Path) {
        let Some(i) = self.sample_library_index_for(path) else {
            return;
        };
        if self.sample_libraries[i].expanded.remove(path) {
            return;
        }
        let root = self.sample_libraries[i].root.clone();
        if let Some(parent) = path.parent() {
            if parent != root {
                self.sample_libraries[i].expanded.remove(parent);
                self.browser_selection.sample = Some(parent.to_path_buf());
            }
        }
    }

    /// A library's tree, or in search mode a flat ranked list of every
    /// matching file (folders are never results). Draws straight into the
    /// Samples tab's one shared ScrollArea: a per-library ScrollArea here
    /// gave each library its own scrollbar instead of one long list.
    pub(super) fn draw_sample_library_body(
        &mut self,
        ui: &mut egui::Ui,
        library_index: usize,
        order: &mut Vec<PathBuf>,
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
        order: &mut Vec<PathBuf>,
        scroll_to_selection: bool,
    ) {
        let root = root.to_path_buf();
        if search_active(self.browser_filters.get(self.left_tab)) {
            let all = self.sample_dir_cache.files_under(&root);
            let wavs: Vec<PathBuf> =
                filter_and_rank(&all, self.browser_filters.get(self.left_tab), |p| {
                    p.file_name().and_then(|s| s.to_str()).unwrap_or("")
                })
                .into_iter()
                .cloned()
                .collect();
            for wav in &wavs {
                // Show the subfolder path to tell same-named files apart.
                let display = wav.strip_prefix(&root).unwrap_or(wav).display().to_string();
                self.draw_sample_file_row(
                    ui,
                    wav,
                    order,
                    0.0,
                    &display,
                    &display,
                    scroll_to_selection,
                );
            }
        } else {
            self.draw_sample_tree_node(ui, &root, 0, expanded, order, scroll_to_selection);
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
        order: &mut Vec<PathBuf>,
        scroll_to_selection: bool,
    ) {
        const INDENT_PX: f32 = 14.0;
        let indent = depth as f32 * INDENT_PX;
        let (dirs, wavs) = self.sample_dir_cache.listing(dir);
        let active = self.browser_active;
        for child in &dirs {
            order.push(child.clone());
            let is_expanded = expanded.contains(child);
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
                            Err(e) => self.status_message = Some(e),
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
                let label = format!("{arrow} {} {name}", icons::FOLDER);
                let response = selectable_row(ui, is_selected, active, |ui| {
                    truncating_label(ui, label, egui::Sense::click()).on_hover_text(format!(
                        "{name}\n\nClick: open or close. {hint} or right-click: rename.",
                        hint = rename_hint()
                    ))
                });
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
                response.context_menu(|ui| {
                    // not a pill: menu entry
                    if ui.button("Rename").clicked() {
                        self.renames
                            .sample_rename
                            .start(child.clone(), name.clone());
                        ui.close_menu();
                    }
                });
                response
            });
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
            let name = wav
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            let hover = format!(
                "{name}\n\nClick: select and preview. Enter: add an instrument track with this sample. Drag onto a track: load into its sampler. {hint} or right-click: rename.",
                hint = rename_hint()
            );
            self.draw_sample_file_row(ui, wav, order, indent, &name, &hover, scroll_to_selection);
        }
    }

    /// One sample-file row, shared by the tree (bare filename, indented)
    /// and search mode (path relative to the root, flat).
    #[allow(clippy::too_many_arguments)]
    fn draw_sample_file_row(
        &mut self,
        ui: &mut egui::Ui,
        wav: &Path,
        order: &mut Vec<PathBuf>,
        indent: f32,
        display: &str,
        hover_text: &str,
        scroll_to_selection: bool,
    ) {
        order.push(wav.to_path_buf());
        ui.horizontal(|ui| {
            ui.add_space(indent);
            if self.renames.sample_rename.target().map(PathBuf::as_path) == Some(wav) {
                let event = self.renames.sample_rename.show(ui, |ui, edit| {
                    ui.add_sized([ui.available_width(), 20.0], edit)
                });
                if let RenameEvent::Confirmed(desired) = event {
                    match self.rename_sample_file(wav, &desired) {
                        Ok(()) => {
                            self.renames.sample_rename.finish();
                            self.sample_dir_cache.clear();
                            self.preview_decoder.clear();
                        }
                        Err(e) => self.status_message = Some(e),
                    }
                }
                return;
            }

            let name = wav
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            let label = format!("{} {display}", icons::SAMPLE);
            let is_selected = self.browser_selection.sample.as_deref() == Some(wav);
            let response = selectable_row(ui, is_selected, self.browser_active, |ui| {
                truncating_label(ui, &label, egui::Sense::click_and_drag())
                    .on_hover_text(hover_text)
            });
            if is_selected {
                // Keyboard Up/Down pulls the new selection into view, only
                // if it isn't already; see `draw_sample_tree_node`.
                if scroll_to_selection {
                    response.scroll_to_me(None);
                }
            }
            if response.drag_started() {
                self.dragging = Some(DragPayload::Wav(wav.to_path_buf()));
                self.stop_sample_preview();
            }
            let click = list_click(ui, egui::Id::new(("sample_row", wav)), &response);
            if rename_click(ui, click, &response) {
                self.renames
                    .sample_rename
                    .start(wav.to_path_buf(), name.clone());
            } else if click.is_single() {
                self.browser_selection.sample = Some(wav.to_path_buf());
                self.preview_sample(wav);
            }
            response.context_menu(|ui| {
                // not a pill: menu entry
                if ui.button("Rename").clicked() {
                    self.renames
                        .sample_rename
                        .start(wav.to_path_buf(), name.clone());
                    ui.close_menu();
                }
            });
        });
    }

    /// F2 / Ctrl+R in the active Browser: renames the current tab's
    /// selected row (the highlighted one a click or Up/Down moved to) in
    /// place. Samples: the file or folder on disk. Clips: the MIDI or
    /// automation clip. The plugin tabs have nothing to rename. Returns
    /// whether a rename opened.
    pub(crate) fn rename_browser_selection(&mut self) -> bool {
        match self.left_tab {
            LeftTab::Samples => {
                let Some(path) = self.browser_selection.sample.clone() else {
                    return false;
                };
                // A search lists files only; a folder's field wouldn't show.
                if path.is_dir() && search_active(self.browser_filters.get(self.left_tab)) {
                    return false;
                }
                let name = path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string();
                self.renames.sample_rename.start(path, name);
                true
            }
            LeftTab::Clips => {
                if let Some(id) = self.browser_selection.midi_clip {
                    let Some(clip) = self.midi_library.iter().find(|c| c.id == id) else {
                        return false;
                    };
                    self.renames.midi_rename.start(id, clip.name.clone());
                    true
                } else if let Some(id) = self.browser_selection.automation_clip {
                    let Some(clip) = self.automation_library.iter().find(|c| c.id == id) else {
                        return false;
                    };
                    self.renames.automation_rename.start(id, clip.name.clone());
                    true
                } else {
                    false
                }
            }
            LeftTab::Instruments | LeftTab::Effects | LeftTab::Web => false,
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
            self.status_message = Some(format!("Failed to save sample library settings: {e}"));
        }
    }

    /// The shared libraries dialog for the sample libraries, if open.
    pub(crate) fn draw_sample_library_manager_window(&mut self, ctx: &egui::Context) {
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
    pub(crate) fn apply_sample_library_edits(
        &mut self,
        edits: Vec<super::super::library_dialog::LibraryEdit>,
    ) {
        use super::super::library_dialog::LibraryEdit;
        if edits.is_empty() {
            return;
        }
        for edit in edits {
            match edit {
                LibraryEdit::Add { name, path } => {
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
            .project_dir
            .clone()
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("/"))
    }
}
