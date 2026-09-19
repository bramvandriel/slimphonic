//! The left navigation panel — Samples/Insts/Effects/Clips tabs — plus the
//! directory-browsing state and plugin-discovery helpers it's built on.

use std::path::{Path, PathBuf};

use eframe::egui;

use crate::{
    clap_host, ladspa, name_color, settings, AnyPluginInfo, DragPayload, SlimphonicApp,
    LONG_PRESS_SECONDS,
};

/// One row of a folder-plus-items browser's flattened keyboard-nav
/// `order`: a folder or an actionable item. Generic so the Insts and
/// Effects tabs share it.
#[derive(Clone, PartialEq)]
enum NavItem<T> {
    Dir(PathBuf),
    Item(T),
}

/// The Clips tab's color dot for a MIDI clip: it carries no color of its
/// own, so it shows the color of the first track it's placed on
/// (`tracks::track_color`, the same color that track's row wears), and
/// the inactive-button grey of Mute/Solo while it isn't placed anywhere.
/// Automation clips are different: they keep their own name-derived color.
fn placed_clip_color(
    ui: &egui::Ui,
    tracks: &[crate::Track],
    placed_on: impl Fn(&crate::Track) -> bool,
) -> egui::Color32 {
    tracks
        .iter()
        .find(|t| placed_on(t))
        .map(super::tracks::track_color)
        .unwrap_or(ui.visuals().widgets.inactive.bg_fill)
}

/// `NavItem` for the Clips tab, whose `order` spans MIDI clip ids,
/// browse paths and Automation clip ids.
#[derive(Clone, PartialEq)]
enum ClipsNavItem {
    Midi(u64),
    Dir(PathBuf),
    File(PathBuf),
    Automation(u64),
}

/// Up/Down moves `*selected` through `order` (rebuilt every frame),
/// clamped at the ends; no valid selection picks the first item.
/// Returns `(enter_pressed, moved)`: Enter means "activate the
/// selection" (same as double-click); `moved` can only be acted on next
/// frame, see `browser_scroll_to_selection`. `active == false` is a
/// complete no-op, so a stray Enter (confirming a rename elsewhere) can
/// never activate a stale Browser selection.
fn handle_list_navigation<T: PartialEq + Clone>(
    ctx: &egui::Context,
    order: &[T],
    selected: &mut Option<T>,
    active: bool,
) -> (bool, bool) {
    if !active {
        return (false, false);
    }
    let (up, down, enter) = ctx.input(|i| {
        (
            i.key_pressed(egui::Key::ArrowUp),
            i.key_pressed(egui::Key::ArrowDown),
            i.key_pressed(egui::Key::Enter),
        )
    });
    let mut moved = false;
    if (up || down) && !order.is_empty() {
        let current_index = selected
            .as_ref()
            .and_then(|s| order.iter().position(|item| item == s));
        let next_index = match current_index {
            Some(i) if down => (i + 1).min(order.len() - 1),
            Some(i) => i.saturating_sub(1), // up (the only other case `current_index` can reach here)
            None => 0,
        };
        *selected = Some(order[next_index].clone());
        moved = true;
    }
    (enter, moved)
}

/// The selected-row fill: the theme's selection tint while the Browser
/// is active, neutral grey once the user clicked elsewhere. The
/// selection itself stays.
fn selected_row_fill(ui: &egui::Ui, active: bool) -> egui::Color32 {
    if active {
        ui.visuals().selection.bg_fill.gamma_multiply(0.5)
    } else {
        ui.visuals().widgets.inactive.bg_fill
    }
}

/// A query only filters from this many characters: a single character
/// matches too broadly and made the first keystroke feel laggy.
const MIN_SEARCH_CHARS: usize = 2;

/// Whether `query` is long enough to filter (see `MIN_SEARCH_CHARS`).
fn search_active(query: &str) -> bool {
    query.chars().count() >= MIN_SEARCH_CHARS
}

/// Filters `items` to those whose `name_of` contains `query`
/// (case-insensitive), prefix matches first, each group alphabetical. A
/// short query returns everything in original order. Shared by every
/// Browser list.
fn filter_and_rank<'a, T>(items: &'a [T], query: &str, name_of: impl Fn(&T) -> &str) -> Vec<&'a T> {
    if !search_active(query) {
        return items.iter().collect();
    }
    let q = query.to_lowercase();
    let mut prefix: Vec<&T> = Vec::new();
    let mut contains: Vec<&T> = Vec::new();
    for item in items {
        let name = name_of(item).to_lowercase();
        if name.starts_with(&q) {
            prefix.push(item);
        } else if name.contains(&q) {
            contains.push(item);
        }
    }
    prefix.sort_by_key(|i| name_of(i).to_lowercase());
    contains.sort_by_key(|i| name_of(i).to_lowercase());
    prefix.into_iter().chain(contains).collect()
}

#[cfg(test)]
mod filter_and_rank_tests {
    use super::*;

    #[test]
    fn prefix_matches_come_first_alphabetically_then_substring_matches() {
        // "Bram" ranks BramAaa/BramBbb/Bramsterdam ahead of "Different
        // than Bram"/"Similar to Bram", each group alphabetical.
        let items = [
            "Bramsterdam filter",
            "Different than Bram filter",
            "BramBbb filter",
            "Similar to Bram filter",
            "BramAaa filter",
        ];
        let ranked: Vec<&str> = filter_and_rank(&items, "Bram", |s| s)
            .into_iter()
            .copied()
            .collect();
        assert_eq!(
            ranked,
            vec![
                "BramAaa filter",
                "BramBbb filter",
                "Bramsterdam filter",
                "Different than Bram filter",
                "Similar to Bram filter"
            ]
        );
    }

    #[test]
    fn matching_is_case_insensitive() {
        let items = ["REVERB", "delay", "Bram Reverb"];
        let ranked: Vec<&str> = filter_and_rank(&items, "reverb", |s| s)
            .into_iter()
            .copied()
            .collect();
        assert_eq!(ranked, vec!["REVERB", "Bram Reverb"]);
    }

    #[test]
    fn empty_query_returns_everything_unranked() {
        let items = ["Zebra", "Apple", "Mango"];
        let ranked: Vec<&str> = filter_and_rank(&items, "", |s| s)
            .into_iter()
            .copied()
            .collect();
        assert_eq!(
            ranked,
            vec!["Zebra", "Apple", "Mango"],
            "an empty query shouldn't reorder anything"
        );
    }

    #[test]
    fn no_matches_returns_empty() {
        let items = ["Zebra", "Apple"];
        assert!(filter_and_rank(&items, "xyz", |s| s).is_empty());
    }

    /// One character behaves like an empty query; two starts filtering.
    #[test]
    fn a_single_character_query_does_not_filter_yet() {
        let items = ["Kick", "Snare", "Hat"];
        let ranked: Vec<&str> = filter_and_rank(&items, "K", |s| s)
            .into_iter()
            .copied()
            .collect();
        assert_eq!(
            ranked,
            vec!["Kick", "Snare", "Hat"],
            "one character shouldn't filter or reorder anything yet"
        );

        let ranked: Vec<&str> = filter_and_rank(&items, "Ki", |s| s)
            .into_iter()
            .copied()
            .collect();
        assert_eq!(
            ranked,
            vec!["Kick"],
            "two characters should start filtering as usual"
        );
    }
}

#[cfg(test)]
mod handle_list_navigation_tests {
    use super::*;

    /// `active: false` must be a genuine no-op, so a stray Enter (e.g.
    /// confirming a rename) never activates a stale selection.
    #[test]
    fn inactive_ignores_enter_and_arrows_and_leaves_selection_untouched() {
        let ctx = egui::Context::default();
        let order = vec![PathBuf::from("a"), PathBuf::from("b"), PathBuf::from("c")];
        let mut selected = Some(PathBuf::from("a"));
        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        raw.events.push(egui::Event::Key {
            key: egui::Key::ArrowDown,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        let mut result = (false, false);
        let _ = ctx.run(raw, |ctx| {
            result = handle_list_navigation(ctx, &order, &mut selected, false);
        });
        assert_eq!(result, (false, false), "an inactive Browser must report neither Enter nor a move, regardless of what was actually pressed");
        assert_eq!(
            selected,
            Some(PathBuf::from("a")),
            "the selection itself must stay exactly where it was"
        );
    }

    /// The same key event with `active: true` behaves normally.
    #[test]
    fn active_still_reports_enter_and_moves_the_selection() {
        let ctx = egui::Context::default();
        let order = vec![PathBuf::from("a"), PathBuf::from("b"), PathBuf::from("c")];
        let mut selected = Some(PathBuf::from("a"));
        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        raw.events.push(egui::Event::Key {
            key: egui::Key::ArrowDown,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        let mut result = (false, false);
        let _ = ctx.run(raw, |ctx| {
            result = handle_list_navigation(ctx, &order, &mut selected, true);
        });
        assert_eq!(result, (true, true));
        assert_eq!(selected, Some(PathBuf::from("b")));
    }
}

/// Browses the real filesystem from the launch directory, for the
/// Insts/Effects "find a plugin anywhere" section and the Clips tab's
/// MIDI-file import browser. The Samples tab browses configured
/// `SampleLibrary` roots instead.
pub(crate) struct FileBrowser {
    current_dir: PathBuf,
}

impl FileBrowser {
    pub(crate) fn new() -> Self {
        Self {
            current_dir: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        }
    }

    /// (subdirectories, plugin files) in the current directory, sorted.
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

    /// (subdirectories, MIDI files) in the current directory, sorted.
    fn midi_entries(&self) -> (Vec<PathBuf>, Vec<PathBuf>) {
        let mut dirs = Vec::new();
        let mut midis = Vec::new();
        if let Ok(read_dir) = std::fs::read_dir(&self.current_dir) {
            for entry in read_dir.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    dirs.push(path);
                } else if is_supported_midi_file(&path) {
                    midis.push(path);
                }
            }
        }
        dirs.sort();
        midis.sort();
        (dirs, midis)
    }
}

/// One configured sample-library root, shown on the Samples tab as a
/// collapsible tree; `name`/`root` are persisted, `expanded` (the
/// subfolders currently open, by absolute path) is transient. The root
/// itself has no row and is always expanded.
pub(crate) struct SampleLibrary {
    pub(crate) name: String,
    pub(crate) root: PathBuf,
    expanded: std::collections::HashSet<PathBuf>,
}

impl SampleLibrary {
    pub(crate) fn new(name: String, root: PathBuf) -> Self {
        Self {
            name,
            root,
            expanded: std::collections::HashSet::new(),
        }
    }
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
                dirs.push(path);
            } else if is_supported_audio_file(&path) {
                wavs.push(path);
            }
        }
    }
    dirs.sort();
    wavs.sort();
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
        out.sort();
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

/// The "Manage sample libraries" dialog: the configured list (rename in
/// place, Remove) plus an "Add Library" flow with an embedded folder
/// browser.
pub(crate) struct SampleLibraryManager {
    /// `Some(dir)` while the "add a new library" sub-view is showing,
    /// currently browsing `dir`; `None` shows the plain list.
    adding_from: Option<PathBuf>,
}

impl SampleLibraryManager {
    pub(crate) fn new() -> Self {
        Self { adding_from: None }
    }

    /// Opens straight into the add-a-library sub-view at `start`.
    pub(crate) fn new_adding(start: PathBuf) -> Self {
        Self {
            adding_from: Some(start),
        }
    }
}

/// Whether `path`'s extension is one `symphonia` can decode; this list
/// and the features in `Cargo.toml` must stay in sync. Also the Drum
/// Kit's "Load Sample…" filter.
pub(crate) fn is_supported_audio_file(path: &Path) -> bool {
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

/// Whether `path`'s extension is a Standard MIDI File format `midi_file`
/// (this project's own hand-rolled SMF reader) can load.
fn is_supported_midi_file(path: &Path) -> bool {
    matches!(path.extension().and_then(|e| e.to_str()), Some(ext) if ext.eq_ignore_ascii_case("mid") || ext.eq_ignore_ascii_case("midi"))
}

/// Every plugin exported by one file, regardless of format — dispatches
/// on extension to the right backend's own `plugins_in_file`.
fn any_plugins_in_file(path: &Path) -> Vec<AnyPluginInfo> {
    match path.extension().and_then(|e| e.to_str()) {
        Some(ext) if ext.eq_ignore_ascii_case("so") => ladspa::plugins_in_file(path)
            .into_iter()
            .map(|p| AnyPluginInfo::Ladspa(std::sync::Arc::new(p)))
            .collect(),
        Some(ext) if ext.eq_ignore_ascii_case("clap") => clap_host::plugins_in_file(path)
            .into_iter()
            .map(|p| AnyPluginInfo::Clap(std::sync::Arc::new(p)))
            .collect(),
        _ => Vec::new(),
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum LeftTab {
    Samples,
    Instruments,
    Effects,
    /// "Clips": anything droppable on a track, grouped by kind.
    Clips,
}

/// One draggable, selectable plugin row, shared by "Discovered" and
/// "Browse for more". A click selects (the caller updates its state);
/// the caller checks `double_clicked()` for the tab's own action.
fn plugin_row_ui(
    ui: &mut egui::Ui,
    plugin: &AnyPluginInfo,
    selected: bool,
    active: bool,
    dragging: &mut Option<DragPayload>,
) -> egui::Response {
    let icon = if plugin.is_instrument() {
        "🎛"
    } else {
        "🔌"
    };
    let bg_idx = ui.painter().add(egui::Shape::Noop);
    let response = ui
        .add(
            egui::Label::new(format!("{icon} {}", plugin.name()))
                .sense(egui::Sense::click_and_drag())
                .selectable(false)
                .truncate(),
        )
        .on_hover_text(plugin.hover_text());
    if selected {
        ui.painter().set(
            bg_idx,
            egui::Shape::rect_filled(
                response.rect.expand(1.0),
                2.0,
                selected_row_fill(ui, active),
            ),
        );
    }
    if response.drag_started() {
        *dragging = Some(DragPayload::Plugin(plugin.clone()));
    }
    response
}

/// One plugin-list section (a header and a filtered, ranked list),
/// shared by the "Native"/"Discovered" sections of both tabs. Every row
/// is appended to `order` in visual sequence for keyboard nav.
#[allow(clippy::too_many_arguments)]
fn draw_plugin_list_section(
    ui: &mut egui::Ui,
    id_salt: &str,
    header: &str,
    plugins: &[AnyPluginInfo],
    filter: &str,
    draw_empty: impl FnOnce(&mut egui::Ui),
    selected: Option<&AnyPluginInfo>,
    active: bool,
    dragging: &mut Option<DragPayload>,
    order: &mut Vec<NavItem<AnyPluginInfo>>,
    select: &mut Option<AnyPluginInfo>,
    activate: &mut Option<AnyPluginInfo>,
) {
    let filtered: Vec<AnyPluginInfo> = filter_and_rank(plugins, filter, |p| p.name())
        .into_iter()
        .cloned()
        .collect();
    if filtered.is_empty() {
        // `draw_empty` decides whether to draw anything, header included:
        // an empty "Native" heading would read as a bug.
        draw_empty(ui);
        return;
    }
    ui.label(egui::RichText::new(header).weak());
    egui::ScrollArea::vertical()
        .id_salt(id_salt)
        // Default `auto_shrink` is `true` on both axes: the area (and so
        // its content's own `available_width()`, and where the vertical
        // scrollbar actually sits) shrinks to whatever's currently the
        // *widest row*, not the panel's real width -- so widening the
        // resizable Browser pane never gave a row's own `.truncate()`
        // any more room to work with, and the scrollbar drifted off the
        // panel's real right edge. Never shrink horizontally; still
        // shrink vertically, same as any ordinary scrollable list.
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for plugin in filtered {
                order.push(NavItem::Item(plugin.clone()));
                let is_selected = selected == Some(&plugin);
                let response = plugin_row_ui(ui, &plugin, is_selected, active, dragging);
                if response.double_clicked() {
                    *activate = Some(plugin);
                } else if response.clicked() {
                    *select = Some(plugin);
                }
            }
        });
}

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
    fn expand_sample_dir(&mut self, dir: &Path) {
        let Some(i) = self.sample_library_index_for(dir) else {
            return;
        };
        self.sample_libraries[i].expanded.insert(dir.to_path_buf());
        let (dirs, wavs) = self.sample_dir_cache.listing(dir);
        if let Some(first) = dirs.into_iter().next().or_else(|| wavs.into_iter().next()) {
            self.browser_selected_sample = Some(first);
        }
    }

    /// Collapses (Left): an expanded selected folder collapses in place;
    /// otherwise the enclosing folder collapses and the selection lands on
    /// it. No-op on a root-level row.
    fn collapse_sample_dir(&mut self, path: &Path) {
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
                self.browser_selected_sample = Some(parent.to_path_buf());
            }
        }
    }

    /// A library's tree, or in search mode a flat ranked list of every
    /// matching file (folders are never results). Draws straight into the
    /// Samples tab's one shared ScrollArea: a per-library ScrollArea here
    /// gave each library its own scrollbar instead of one long list.
    fn draw_sample_library_body(
        &mut self,
        ui: &mut egui::Ui,
        library_index: usize,
        order: &mut Vec<PathBuf>,
        scroll_to_selection: bool,
    ) {
        let root = self.sample_libraries[library_index].root.clone();
        if search_active(&self.browser_filter) {
            let all = self.sample_dir_cache.files_under(&root);
            let wavs: Vec<PathBuf> = filter_and_rank(&all, &self.browser_filter, |p| {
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
            // Taken out of `self` for the recursive `&mut self` walk.
            let mut expanded = std::mem::take(&mut self.sample_libraries[library_index].expanded);
            self.draw_sample_tree_node(ui, &root, 0, &mut expanded, order, scroll_to_selection);
            self.sample_libraries[library_index].expanded = expanded;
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
            let is_selected = self.browser_selected_sample.as_deref() == Some(child.as_path());
            let name = child
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            let row = ui.horizontal(|ui| {
                ui.add_space(indent);
                let arrow = if is_expanded { "▼" } else { "▶" };
                let label = format!("{arrow} 📁 {name}");
                let bg_idx = ui.painter().add(egui::Shape::Noop);
                let response = ui
                    .add(
                        egui::Label::new(label)
                            .sense(egui::Sense::click())
                            .truncate(),
                    )
                    .on_hover_text(&name);
                if is_selected {
                    ui.painter().set(
                        bg_idx,
                        egui::Shape::rect_filled(
                            response.rect.expand(1.0),
                            2.0,
                            selected_row_fill(ui, active),
                        ),
                    );
                }
                if response.clicked() {
                    self.browser_selected_sample = Some(child.clone());
                    if is_expanded {
                        expanded.remove(child.as_path());
                    } else {
                        expanded.insert(child.clone());
                    }
                }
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
                "{name}\n\nClick: select and preview. Double-click or Enter: add an instrument track with this sample. Drag onto a track: load into its sampler. Long-press, shift-click, or right-click: rename."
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
            if self.renaming_sample.as_deref() == Some(wav) {
                let response = ui.add_sized(
                    [ui.available_width(), 20.0],
                    egui::TextEdit::singleline(&mut self.sample_rename_buffer),
                );
                if self.sample_rename_needs_focus {
                    response.request_focus();
                    self.sample_rename_needs_focus = false;
                }
                let enter = ui.input(|inp| inp.key_pressed(egui::Key::Enter));
                let escape = ui.input(|inp| inp.key_pressed(egui::Key::Escape));
                if response.lost_focus() && enter {
                    let desired = self.sample_rename_buffer.clone();
                    match self.rename_sample_file(wav, &desired) {
                        Ok(()) => {
                            self.renaming_sample = None;
                            self.sample_dir_cache.clear();
                            self.preview_decoder.clear();
                        }
                        Err(e) => self.status_message = Some(e),
                    }
                } else if escape || (response.lost_focus() && !enter) {
                    self.renaming_sample = None;
                }
                return;
            }

            let name = wav
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            let label = format!("🎵 {display}");
            let is_selected = self.browser_selected_sample.as_deref() == Some(wav);
            let bg_idx = ui.painter().add(egui::Shape::Noop);
            let response = ui
                .add(
                    egui::Label::new(&label)
                        .sense(egui::Sense::click_and_drag())
                        .selectable(false)
                        .truncate(),
                )
                .on_hover_text(hover_text);
            if is_selected {
                ui.painter().set(
                    bg_idx,
                    egui::Shape::rect_filled(
                        response.rect.expand(1.0),
                        2.0,
                        selected_row_fill(ui, self.browser_active),
                    ),
                );
                // Keyboard Up/Down pulls the new selection into view, only
                // if it isn't already; see `draw_sample_tree_node`.
                if scroll_to_selection {
                    response.scroll_to_me(None);
                }
            }
            if response.drag_started() {
                self.dragging = Some(DragPayload::Wav(wav.to_path_buf()));
            }
            let shift_clicked = response.clicked() && ui.input(|i| i.modifiers.shift);
            if response.double_clicked() {
                self.browser_selected_sample = Some(wav.to_path_buf());
                self.add_instrument_track_with_sample(wav);
            } else if response.clicked() && !shift_clicked {
                self.browser_selected_sample = Some(wav.to_path_buf());
                self.preview_sample(wav);
            }
            if shift_clicked {
                self.renaming_sample = Some(wav.to_path_buf());
                self.sample_rename_buffer = name.clone();
                self.sample_rename_needs_focus = true;
            }
            response.context_menu(|ui| {
                if ui.button("Rename").clicked() {
                    self.renaming_sample = Some(wav.to_path_buf());
                    self.sample_rename_buffer = name.clone();
                    self.sample_rename_needs_focus = true;
                    ui.close_menu();
                }
            });

            // Long-press (without dragging) to rename — same pattern as
            // the MIDI tab's own long-press.
            if response.is_pointer_button_down_on() && !response.dragged() {
                let now = ui.input(|i| i.time);
                match &self.sample_long_press {
                    Some((p, start)) if p.as_path() == wav => {
                        if now - start >= LONG_PRESS_SECONDS {
                            self.renaming_sample = Some(wav.to_path_buf());
                            self.sample_rename_buffer = name.clone();
                            self.sample_rename_needs_focus = true;
                            self.sample_long_press = None;
                        }
                    }
                    _ => self.sample_long_press = Some((wav.to_path_buf(), now)),
                }
            } else if self.sample_long_press.as_ref().map(|(p, _)| p.as_path()) == Some(wav) {
                self.sample_long_press = None;
            }
        });
    }

    /// Persists `sample_libraries` after every add/rename/remove.
    /// Best-effort: a failure is a status message.
    fn persist_sample_libraries(&mut self) {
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

    /// After entering a folder, what the selection should land on: its
    /// first subfolder, else its first matching plugin (refreshing the
    /// cache now). `None` if empty.
    fn first_item_in_current_plugin_dir(
        &mut self,
        want_instruments: bool,
    ) -> Option<NavItem<AnyPluginInfo>> {
        let (dirs, _) = self.plugin_browser.plugin_entries();
        if let Some(dir) = dirs.into_iter().next() {
            return Some(NavItem::Dir(dir));
        }
        let current_dir = self.plugin_browser.current_dir.clone();
        if self.plugin_browser_cache.0 != current_dir {
            let (_, files) = self.plugin_browser.plugin_entries();
            let plugins = files.iter().flat_map(|f| any_plugins_in_file(f)).collect();
            self.plugin_browser_cache = (current_dir, plugins);
        }
        self.plugin_browser_cache
            .1
            .iter()
            .find(|p| p.is_instrument() == want_instruments)
            .cloned()
            .map(NavItem::Item)
    }

    /// The "browse anywhere on disk" section shared by the Insts and
    /// Effects tabs, filtered by `want_instruments`. Rows go onto `order`;
    /// a click writes `select`, a double-click `activate`, for the caller.
    #[allow(clippy::too_many_arguments)]
    fn draw_plugin_browser(
        &mut self,
        ui: &mut egui::Ui,
        want_instruments: bool,
        selected: Option<&AnyPluginInfo>,
        selected_dir: Option<&Path>,
        order: &mut Vec<NavItem<AnyPluginInfo>>,
        select: &mut Option<AnyPluginInfo>,
        select_dir: &mut Option<PathBuf>,
        activate: &mut Option<AnyPluginInfo>,
    ) {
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
            ui.add(egui::Label::new(dir_name).truncate())
                .on_hover_text(self.plugin_browser.current_dir.display().to_string());
        });

        if self.plugin_browser_cache.0 != self.plugin_browser.current_dir {
            let (_, files) = self.plugin_browser.plugin_entries();
            let plugins = files.iter().flat_map(|f| any_plugins_in_file(f)).collect();
            self.plugin_browser_cache = (self.plugin_browser.current_dir.clone(), plugins);
        }
        let (dirs, _) = self.plugin_browser.plugin_entries();
        let matching: Vec<AnyPluginInfo> = self
            .plugin_browser_cache
            .1
            .iter()
            .filter(|p| p.is_instrument() == want_instruments)
            .cloned()
            .collect();
        let matching: Vec<AnyPluginInfo> =
            filter_and_rank(&matching, &self.browser_filter, |p| p.name())
                .into_iter()
                .cloned()
                .collect();

        let scroll_salt = if want_instruments {
            "plugin_browse_scroll_insts"
        } else {
            "plugin_browse_scroll_effects"
        };
        egui::ScrollArea::vertical()
            .id_salt(scroll_salt)
            // See the sibling comment on the Insts/Effects list's own
            // `ScrollArea` for why this matters.
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for dir in &dirs {
                    order.push(NavItem::Dir(dir.clone()));
                    let name = dir
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_string();
                    let label = format!("📁 {name}");
                    let is_selected = selected_dir == Some(dir.as_path());
                    let bg_idx = ui.painter().add(egui::Shape::Noop);
                    let response = ui
                        .add(
                            egui::Label::new(label)
                                .sense(egui::Sense::click())
                                .truncate(),
                        )
                        .on_hover_text(name);
                    if is_selected {
                        ui.painter().set(
                            bg_idx,
                            egui::Shape::rect_filled(
                                response.rect.expand(1.0),
                                2.0,
                                selected_row_fill(ui, self.browser_active),
                            ),
                        );
                    }
                    if response.clicked() {
                        self.plugin_browser.current_dir = dir.clone();
                        *select_dir = Some(dir.clone());
                    }
                }
                if matching.is_empty() && dirs.is_empty() {
                    ui.weak("Nothing here.");
                }
                for plugin in matching {
                    order.push(NavItem::Item(plugin.clone()));
                    let is_selected = selected == Some(&plugin);
                    let response = plugin_row_ui(
                        ui,
                        &plugin,
                        is_selected,
                        self.browser_active,
                        &mut self.dragging,
                    );
                    if response.double_clicked() {
                        *activate = Some(plugin);
                    } else if response.clicked() {
                        *select = Some(plugin);
                    }
                }
            });
    }

    /// The Clips tab's on-disk `.mid` browser; clicking a file imports it
    /// into the library and opens its piano roll. Rows go onto `order`.
    fn draw_midi_file_browser(
        &mut self,
        ui: &mut egui::Ui,
        selected: Option<&Path>,
        order: &mut Vec<ClipsNavItem>,
        select: &mut Option<PathBuf>,
    ) {
        ui.horizontal(|ui| {
            if ui.button("⬆").on_hover_text("Up one directory").clicked() {
                if let Some(parent) = self.midi_browser.current_dir.parent() {
                    self.midi_browser.current_dir = parent.to_path_buf();
                }
            }
            let dir_name = self
                .midi_browser
                .current_dir
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| self.midi_browser.current_dir.display().to_string());
            ui.add(egui::Label::new(dir_name).truncate())
                .on_hover_text(self.midi_browser.current_dir.display().to_string());
        });

        let (dirs, files) = self.midi_browser.midi_entries();
        let files: Vec<PathBuf> = filter_and_rank(&files, &self.browser_filter, |p| {
            p.file_name().and_then(|s| s.to_str()).unwrap_or("")
        })
        .into_iter()
        .cloned()
        .collect();
        egui::ScrollArea::vertical()
            .id_salt("midi_browse_scroll")
            // See the sibling comment on the Insts/Effects list's own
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
                    let label = format!("📁 {name}");
                    let is_selected = selected == Some(dir.as_path());
                    let bg_idx = ui.painter().add(egui::Shape::Noop);
                    let response = ui
                        .add(
                            egui::Label::new(label)
                                .sense(egui::Sense::click())
                                .truncate(),
                        )
                        .on_hover_text(name);
                    if is_selected {
                        ui.painter().set(
                            bg_idx,
                            egui::Shape::rect_filled(
                                response.rect.expand(1.0),
                                2.0,
                                selected_row_fill(ui, self.browser_active),
                            ),
                        );
                    }
                    if response.clicked() {
                        self.midi_browser.current_dir = dir.clone();
                        *select = Some(dir.clone());
                    }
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
                    let label = format!("🎼 {name}");
                    let is_selected = selected == Some(file.as_path());
                    let bg_idx = ui.painter().add(egui::Shape::Noop);
                    let response = ui
                        .add(
                            egui::Label::new(label)
                                .sense(egui::Sense::click())
                                .truncate(),
                        )
                        .on_hover_text(
                            "Click to import into the MIDI library and open its piano roll",
                        );
                    if is_selected {
                        ui.painter().set(
                            bg_idx,
                            egui::Shape::rect_filled(
                                response.rect.expand(1.0),
                                2.0,
                                selected_row_fill(ui, self.browser_active),
                            ),
                        );
                    }
                    if response.clicked() {
                        *select = Some(file.clone());
                        if let Err(e) = self.import_midi_file(file) {
                            self.status_message = Some(e);
                        }
                    }
                }
            });
    }

    /// The Browser: Samples/Insts/Effects/Clips tabs.
    pub(crate) fn draw_file_browser(&mut self, ctx: &egui::Context) {
        let side_panel_frame =
            egui::Frame::side_top_panel(&ctx.style()).inner_margin(egui::Margin::same(8.0));

        let browser_panel_response = egui::SidePanel::left("file_browser")
            .resizable(true)
            .default_width(200.0)
            .width_range(120.0..=400.0)
            .frame(side_panel_frame)
            .show(ctx, |ui| {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let samples_tab_response = ui.selectable_value(&mut self.left_tab, LeftTab::Samples, "Samples");
                    samples_tab_response.context_menu(|ui| {
                        if ui.button("Manage sample libraries…").clicked() {
                            self.sample_library_manager = Some(SampleLibraryManager::new());
                            ui.close_menu();
                        }
                    });
                    ui.selectable_value(&mut self.left_tab, LeftTab::Instruments, "Insts");
                    ui.selectable_value(&mut self.left_tab, LeftTab::Effects, "Effects");
                    ui.selectable_value(&mut self.left_tab, LeftTab::Clips, "Clips");
                });
            // One shared filter box, focused the instant a tab is switched.
                let tab_just_switched = self.left_tab != self.left_tab_prev;
                self.left_tab_prev = self.left_tab;
                let filter_was_empty = self.browser_filter.is_empty();
                // A line under the tabs, like the one under the Tracks
                // pane's ruler and the Mixer's title.
                ui.separator();
                let filter_response = ui.add(egui::TextEdit::singleline(&mut self.browser_filter).hint_text("Filter…").desired_width(f32::INFINITY));
                if tab_just_switched {
                    filter_response.request_focus();
                }
            // A leading Space in an empty filter box is dropped and falls
            // through to the global Play/Stop; only the very first keystroke.
                if filter_was_empty && self.browser_filter == " " {
                    self.browser_filter.clear();
                    self.toggle_playback();
                }
                ui.separator();

                match self.left_tab {
                    LeftTab::Samples => {
                    // Consumed one frame after `handle_list_navigation` set
                    // it; see `browser_scroll_to_selection`.
                        let scroll_to_selection = std::mem::take(&mut self.browser_scroll_to_selection);
                        self.sample_dir_cache.refresh(ui.input(|i| i.time));
                    // Always visible: the one way besides the tab's right-click
                    // menu to open the add flow.
                        egui::TopBottomPanel::bottom("sample_libraries_add_button")
                            .frame(egui::Frame::none())
                            .show_separator_line(false)
                            .show_inside(ui, |ui| {
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                // So the focus outline isn't clipped.
                                    ui.add_space(1.0);
                                    if ui.button("Add sample libraries").clicked() {
                                        let start = self.project_dir.clone().or_else(|| std::env::current_dir().ok()).unwrap_or_else(|| PathBuf::from("/"));
                                        self.sample_library_manager = Some(SampleLibraryManager::new_adding(start));
                                    }
                                });
                                ui.add_space(4.0);
                            });

                        egui::CentralPanel::default().frame(egui::Frame::none()).show_inside(ui, |ui| {
                            if self.sample_libraries.is_empty() {
                        // An empty Samples tab shows only the button.
                                return;
                            }

                            if let Some(dir) = self.project_dir.clone() {
                                ui.add(egui::Label::new(dir.display().to_string()).truncate()).on_hover_text(dir.display().to_string());
                                if ui.button("🧹 Clean Up Unused WAVs").on_hover_text("Deletes samples/ files no track references anymore").clicked() {
                                    let removed = self.cleanup_unused_samples();
                                    self.sample_dir_cache.clear();
                                    self.preview_decoder.clear();
                                    self.status_message = Some(format!("Removed {removed} unused sample file(s)."));
                                }
                                ui.separator();
                            }

                            let mut order: Vec<PathBuf> = Vec::new();
                        // The one scrollbar for every library. Not animated: a
                        // keyboard step should land instantly, not slide.
                            // `auto_shrink([false, true])`: see the sibling
                            // comment on the Insts/Effects list's own
                            // `ScrollArea` for why this matters.
                            egui::ScrollArea::vertical().id_salt("sample_libraries_scroll").animated(false).auto_shrink([false, true]).show(ui, |ui| {
                                for i in 0..self.sample_libraries.len() {
                                    let name = self.sample_libraries[i].name.clone();
                                    egui::CollapsingHeader::new(&name).id_salt(("sample_library", i)).default_open(true).show(ui, |ui| {
                                        self.draw_sample_library_body(ui, i, &mut order, scroll_to_selection);
                                    });
                                }
                            });

                        // Up/Down walk the flattened order across every
                        // library, previewing each sample; Enter/Right expands
                        // a folder, Left collapses. Space deliberately does not
                        // preview: it's the transport's Play/Stop.
                            let had_selection = self.browser_selected_sample.clone();
                            let (enter_pressed, moved) = handle_list_navigation(ui.ctx(), &order, &mut self.browser_selected_sample, self.browser_active);
                            if moved {
                                self.browser_scroll_to_selection = true;
                            }
                        // Gated on `browser_active` like `handle_list_navigation`.
                            let (left_pressed, right_pressed) = if self.browser_active {
                                ui.ctx().input(|i| (i.key_pressed(egui::Key::ArrowLeft), i.key_pressed(egui::Key::ArrowRight)))
                            } else {
                                (false, false)
                            };
                            if let Some(path) = self.browser_selected_sample.clone() {
                                if path.is_dir() {
                                    if enter_pressed || right_pressed {
                                        self.expand_sample_dir(&path);
                                    }
                                } else if enter_pressed {
                                    self.add_instrument_track_with_sample(&path);
                                // Otherwise the Enter stays pending and would
                                // re-add on the next press.
                                    self.browser_selected_sample = None;
                                } else if self.browser_selected_sample != had_selection {
                                    self.preview_sample(&path);
                                }
                                if left_pressed {
                                    self.collapse_sample_dir(&path);
                                }
                            }
                        // Keep the rows around the cursor decoded, and stop a
                        // streamed preview the cursor has left; cheap when
                        // nothing moved (see `PreviewDecoder::set_window`).
                            if let Some(sample_rate) = self.audio.as_ref().map(|a| a.sample_rate) {
                                let window = crate::sample_preview::neighbour_window(
                                    &order,
                                    self.browser_selected_sample.as_deref(),
                                    |p| !self.sample_dir_cache.is_folder_row(p),
                                );
                                self.preview_decoder.set_window(window, sample_rate);
                            }
                        });
                    }

                    LeftTab::Instruments => {
                    // Instruments only (Bus/Sample quick-adds live in the
                    // track menus). A click selects; double-click or Enter adds
                    // a track. Up/Down walk "Discovered" + "Browse for more".
                        let mut order: Vec<NavItem<AnyPluginInfo>> = Vec::new();
                        let mut select: Option<AnyPluginInfo> = None;
                        let mut select_dir: Option<PathBuf> = None;
                        let mut activate: Option<AnyPluginInfo> = None;

                    // "Native": every bundled "Slim <Name>" plugin ahead of
                    // the alphabetical "Discovered" list; the raw descriptor
                    // name is exactly the filter needed.
                        let (native, discovered): (Vec<AnyPluginInfo>, Vec<AnyPluginInfo>) =
                            self.available_plugins.iter().filter(|p| p.is_instrument()).cloned().partition(|p| p.name().starts_with("Slim "));
                        draw_plugin_list_section(
                            ui,
                            "insts_native_scroll",
                            "Native",
                            &native,
                            &self.browser_filter,
                            |_ui| {},
                            self.browser_selected_instrument.as_ref(),
                            self.browser_active,
                            &mut self.dragging,
                            &mut order,
                            &mut select,
                            &mut activate,
                        );
                        draw_plugin_list_section(
                            ui,
                            "insts_discovered_scroll",
                            "Discovered",
                            &discovered,
                            &self.browser_filter,
                            |ui| {
                                ui.label(egui::RichText::new("Discovered").weak());
                                ui.weak(if self.browser_filter.is_empty() { "No instrument plugins found." } else { "No matches." });
                            },
                            self.browser_selected_instrument.as_ref(),
                            self.browser_active,
                            &mut self.dragging,
                            &mut order,
                            &mut select,
                            &mut activate,
                        );

                        ui.separator();
                        ui.label(egui::RichText::new("Browse for more").weak());
                        let selected_instrument = self.browser_selected_instrument.clone();
                        let selected_instrument_dir = self.browser_selected_instrument_dir.clone();
                        self.draw_plugin_browser(ui, true, selected_instrument.as_ref(), selected_instrument_dir.as_deref(), &mut order, &mut select, &mut select_dir, &mut activate);

                        if select.is_some() {
                            self.browser_selected_instrument = select;
                            self.browser_selected_instrument_dir = None;
                        }
                        if select_dir.is_some() {
                            self.browser_selected_instrument_dir = select_dir;
                            self.browser_selected_instrument = None;
                        }

                        let mut combined: Option<NavItem<AnyPluginInfo>> =
                            self.browser_selected_instrument_dir.clone().map(NavItem::Dir).or_else(|| self.browser_selected_instrument.clone().map(NavItem::Item));
                        let (enter_pressed, _moved) = handle_list_navigation(ui.ctx(), &order, &mut combined, self.browser_active);
                        let (left_pressed, right_pressed) = if self.browser_active {
                            ui.ctx().input(|i| (i.key_pressed(egui::Key::ArrowLeft), i.key_pressed(egui::Key::ArrowRight)))
                        } else {
                            (false, false)
                        };
                        match combined {
                            Some(NavItem::Dir(dir)) => {
                                self.browser_selected_instrument_dir = Some(dir.clone());
                                self.browser_selected_instrument = None;
                                if enter_pressed || right_pressed {
                                    self.plugin_browser.current_dir = dir;
                                // Land on the entered folder's first row.
                                    match self.first_item_in_current_plugin_dir(true) {
                                        Some(NavItem::Dir(d)) => {
                                            self.browser_selected_instrument_dir = Some(d);
                                            self.browser_selected_instrument = None;
                                        }
                                        Some(NavItem::Item(p)) => {
                                            self.browser_selected_instrument = Some(p);
                                            self.browser_selected_instrument_dir = None;
                                        }
                                        None => {
                                            self.browser_selected_instrument_dir = None;
                                            self.browser_selected_instrument = None;
                                        }
                                    }
                                }
                            }
                            Some(NavItem::Item(plugin)) => {
                                self.browser_selected_instrument = Some(plugin.clone());
                                self.browser_selected_instrument_dir = None;
                                if enter_pressed {
                                    activate = Some(plugin);
                                }
                            }
                            None => {}
                        }
                        if left_pressed {
                            // Step back out onto the folder just left.
                            let previous_dir = self.plugin_browser.current_dir.clone();
                            if let Some(parent) = previous_dir.parent() {
                                self.plugin_browser.current_dir = parent.to_path_buf();
                                self.browser_selected_instrument_dir = Some(previous_dir);
                                self.browser_selected_instrument = None;
                            }
                        }
                        match &activate {
                            Some(AnyPluginInfo::Clap(info)) => {
                                self.add_track_with_clap_plugin(&info.path, &info.plugin_id, &info.name);
                            }
                            Some(AnyPluginInfo::Vst3(info)) => {
                                self.add_track_with_vst3_plugin(&info.so_path, info.class_id, &info.name);
                            }
                            _ => {}
                        }
                        if activate.is_some() {
                            // Otherwise the Enter stays pending and would
                            // re-add on the next press.
                            self.browser_selected_instrument = None;
                            self.browser_selected_instrument_dir = None;
                        }
                    }

                    LeftTab::Effects => {
                        let mut order: Vec<NavItem<AnyPluginInfo>> = Vec::new();
                        let mut select: Option<AnyPluginInfo> = None;
                        let mut select_dir: Option<PathBuf> = None;
                        let mut activate: Option<AnyPluginInfo> = None;

                    // "Native"/"Discovered" split, as on the Instruments tab.
                        let (native, discovered): (Vec<AnyPluginInfo>, Vec<AnyPluginInfo>) =
                            self.available_plugins.iter().filter(|p| !p.is_instrument()).cloned().partition(|p| p.name().starts_with("Slim "));
                        draw_plugin_list_section(
                            ui,
                            "effects_native_scroll",
                            "Native",
                            &native,
                            &self.browser_filter,
                            |_ui| {},
                            self.browser_selected_effect.as_ref(),
                            self.browser_active,
                            &mut self.dragging,
                            &mut order,
                            &mut select,
                            &mut activate,
                        );
                        draw_plugin_list_section(
                            ui,
                            "effects_discovered_scroll",
                            "Discovered",
                            &discovered,
                            &self.browser_filter,
                            |ui| {
                                ui.label(egui::RichText::new("Discovered").weak());
                                if self.browser_filter.is_empty() {
                                    ui.weak("No effect plugins found.");
                                    ui.weak("Scanned $LADSPA_PATH/$CLAP_PATH, or /usr/lib/ladspa, /usr/lib/clap and friends.");
                                } else {
                                    ui.weak("No matches.");
                                }
                            },
                            self.browser_selected_effect.as_ref(),
                            self.browser_active,
                            &mut self.dragging,
                            &mut order,
                            &mut select,
                            &mut activate,
                        );

                        ui.separator();
                        ui.label(egui::RichText::new("Browse for more").weak());
                        let selected_effect = self.browser_selected_effect.clone();
                        let selected_effect_dir = self.browser_selected_effect_dir.clone();
                        self.draw_plugin_browser(ui, false, selected_effect.as_ref(), selected_effect_dir.as_deref(), &mut order, &mut select, &mut select_dir, &mut activate);

                        if select.is_some() {
                            self.browser_selected_effect = select;
                            self.browser_selected_effect_dir = None;
                        }
                        if select_dir.is_some() {
                            self.browser_selected_effect_dir = select_dir;
                            self.browser_selected_effect = None;
                        }

                        let mut combined: Option<NavItem<AnyPluginInfo>> =
                            self.browser_selected_effect_dir.clone().map(NavItem::Dir).or_else(|| self.browser_selected_effect.clone().map(NavItem::Item));
                        let (enter_pressed, _moved) = handle_list_navigation(ui.ctx(), &order, &mut combined, self.browser_active);
                        let (left_pressed, right_pressed) = if self.browser_active {
                            ui.ctx().input(|i| (i.key_pressed(egui::Key::ArrowLeft), i.key_pressed(egui::Key::ArrowRight)))
                        } else {
                            (false, false)
                        };
                        match combined {
                            Some(NavItem::Dir(dir)) => {
                                self.browser_selected_effect_dir = Some(dir.clone());
                                self.browser_selected_effect = None;
                                if enter_pressed || right_pressed {
                                    self.plugin_browser.current_dir = dir;
                                    match self.first_item_in_current_plugin_dir(false) {
                                        Some(NavItem::Dir(d)) => {
                                            self.browser_selected_effect_dir = Some(d);
                                            self.browser_selected_effect = None;
                                        }
                                        Some(NavItem::Item(p)) => {
                                            self.browser_selected_effect = Some(p);
                                            self.browser_selected_effect_dir = None;
                                        }
                                        None => {
                                            self.browser_selected_effect_dir = None;
                                            self.browser_selected_effect = None;
                                        }
                                    }
                                }
                            }
                            Some(NavItem::Item(plugin)) => {
                                self.browser_selected_effect = Some(plugin.clone());
                                self.browser_selected_effect_dir = None;
                                if enter_pressed {
                                    activate = Some(plugin);
                                }
                            }
                            None => {}
                        }
                        if left_pressed {
                            let previous_dir = self.plugin_browser.current_dir.clone();
                            if let Some(parent) = previous_dir.parent() {
                                self.plugin_browser.current_dir = parent.to_path_buf();
                                self.browser_selected_effect_dir = Some(previous_dir);
                                self.browser_selected_effect = None;
                            }
                        }
                        if let Some(plugin) = activate {
                            self.add_effect_to_current_chain(&plugin);
                            // Otherwise the Enter stays pending and would
                            // re-add on the next press.
                            self.browser_selected_effect = None;
                            self.browser_selected_effect_dir = None;
                        }
                    }

                    LeftTab::Clips => {
                    // Grouped: MIDI, Automation, then "Browse for more" (MIDI
                    // only).
                        ui.strong("MIDI");

                    // No "+ New MIDI" here: MIDI is created in the context of
                    // a track.
                        let mut library_entries: Vec<(u64, String)> = self.midi_library.iter().map(|c| (c.id, c.name.clone())).collect();
                        library_entries.sort_by_key(|(_, name)| name.to_lowercase());
                        let library_empty = library_entries.is_empty();
                        let sorted_ids: Vec<u64> = filter_and_rank(&library_entries, &self.browser_filter, |(_, name)| name.as_str()).into_iter().map(|(id, _)| *id).collect();

                        if library_empty {
                            ui.weak("No MIDI clips yet.");
                        } else if sorted_ids.is_empty() {
                            ui.weak("No matches.");
                        }

                        let mut open_id: Option<u64> = None;
                        let mut clone_id: Option<u64> = None;
                        let mut delete_id: Option<u64> = None;
                    // The flattened keyboard-nav order for the whole tab.
                        let mut order: Vec<ClipsNavItem> = Vec::new();

                        // `auto_shrink([false, true])`: see the sibling
                        // comment on the Insts/Effects list's own
                        // `ScrollArea` for why this matters.
                        egui::ScrollArea::vertical().auto_shrink([false, true]).show(ui, |ui| {
                            for midi_id in sorted_ids {
                                order.push(ClipsNavItem::Midi(midi_id));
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
                                    let dot_color = placed_clip_color(ui, &self.tracks, |t| t.midi_instances.iter().any(|i| i.midi_id == midi_id));
                                    ui.painter().rect_filled(dot_rect, 2.0, dot_color);

                                    let is_selected = self.browser_selected_midi_clip == Some(midi_id);
                                    let bg_idx = ui.painter().add(egui::Shape::Noop);
                                    let response = ui
                                        .add(egui::Label::new(&name).sense(egui::Sense::click_and_drag()).selectable(false).truncate())
                                        .on_hover_text("Click: select. Double-click or Enter: open its piano roll. Drag onto a track: place an instance. Long-press, shift-click, or right-click: rename/clone/delete.");
                                    if is_selected {
                                        ui.painter().set(bg_idx, egui::Shape::rect_filled(response.rect.expand(1.0), 2.0, selected_row_fill(ui, self.browser_active)));
                                    }

                                    if response.drag_started() {
                                        self.dragging = Some(DragPayload::MidiFromLibrary(midi_id));
                                    }
                                    let shift_clicked = response.clicked() && ui.input(|i| i.modifiers.shift);
                                    if response.double_clicked() {
                                        open_id = Some(midi_id);
                                    } else if response.clicked() && !shift_clicked {
                                        self.browser_selected_midi_clip = Some(midi_id);
                                        self.browser_selected_midi_browse = None;
                                        self.browser_selected_automation_clip = None;
                                    }
                                    if shift_clicked {
                                        self.renaming_midi = Some(midi_id);
                                        self.midi_rename_buffer = name.clone();
                                        self.midi_rename_needs_focus = true;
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

                                // Long-press (without dragging) to rename.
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
                            self.open_midi_clip_piano_roll(id);
                        }
                        if let Some(id) = clone_id {
                            self.clone_midi_clip(id);
                        }
                        if let Some(id) = delete_id {
                            self.delete_midi_clip(id);
                        }

                        ui.add_space(8.0);
                        ui.separator();
                        ui.strong("Automation");

                    // No "+ New" here either; created from a track's lane.
                        let mut automation_entries: Vec<(u64, String)> = self.automation_library.iter().map(|c| (c.id, c.name.clone())).collect();
                        automation_entries.sort_by_key(|(_, name)| name.to_lowercase());
                        let automation_empty = automation_entries.is_empty();
                        let sorted_automation_ids: Vec<u64> =
                            filter_and_rank(&automation_entries, &self.browser_filter, |(_, name)| name.as_str()).into_iter().map(|(id, _)| *id).collect();

                        if automation_empty {
                            ui.weak("No automation clips yet.");
                        } else if sorted_automation_ids.is_empty() {
                            ui.weak("No matches.");
                        }

                        let mut open_automation_id: Option<u64> = None;

                        for clip_id in sorted_automation_ids {
                            order.push(ClipsNavItem::Automation(clip_id));
                            let Some(name) = self.automation_library.iter().find(|c| c.id == clip_id).map(|c| c.name.clone()) else { continue };

                            if self.renaming_automation == Some(clip_id) {
                                let response = ui.add_sized([ui.available_width(), 20.0], egui::TextEdit::singleline(&mut self.automation_rename_buffer));
                                if self.automation_rename_needs_focus {
                                    response.request_focus();
                                    self.automation_rename_needs_focus = false;
                                }
                                let enter = ui.input(|inp| inp.key_pressed(egui::Key::Enter));
                                let escape = ui.input(|inp| inp.key_pressed(egui::Key::Escape));
                                if response.lost_focus() && enter {
                                    let desired = self.automation_rename_buffer.clone();
                                    match self.rename_automation_clip(clip_id, &desired) {
                                        Ok(()) => self.renaming_automation = None,
                                        Err(()) => {
                                            self.status_message = Some("That name (and every auto-numbered variant of it) is already taken — pick something else.".to_string())
                                        }
                                    }
                                } else if escape || (response.lost_focus() && !enter) {
                                    self.renaming_automation = None;
                                }
                                continue;
                            }

                            ui.horizontal(|ui| {
                                let (dot_rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                                // An Automation clip keeps its own name-derived
                                // color (its placed instances are drawn in it too),
                                // unlike a MIDI clip, which takes its track's.
                                ui.painter().rect_filled(dot_rect, 2.0, name_color::color_for_name(&name));

                                let is_selected = self.browser_selected_automation_clip == Some(clip_id);
                                let bg_idx = ui.painter().add(egui::Shape::Noop);
                                let response = ui
                                    .add(egui::Label::new(&name).sense(egui::Sense::click_and_drag()).selectable(false).truncate())
                                    .on_hover_text("Click: select. Double-click or Enter: open its curve editor. Drag onto an Automation track: place an instance. Long-press, shift-click, or right-click: rename.");
                                if is_selected {
                                    ui.painter().set(bg_idx, egui::Shape::rect_filled(response.rect.expand(1.0), 2.0, selected_row_fill(ui, self.browser_active)));
                                }

                                if response.drag_started() {
                                    self.dragging = Some(DragPayload::AutomationFromLibrary(clip_id));
                                }
                                let shift_clicked = response.clicked() && ui.input(|i| i.modifiers.shift);
                                if response.double_clicked() {
                                    open_automation_id = Some(clip_id);
                                } else if response.clicked() && !shift_clicked {
                                    self.browser_selected_automation_clip = Some(clip_id);
                                    self.browser_selected_midi_clip = None;
                                    self.browser_selected_midi_browse = None;
                                }
                                if shift_clicked {
                                    self.renaming_automation = Some(clip_id);
                                    self.automation_rename_buffer = name.clone();
                                    self.automation_rename_needs_focus = true;
                                }
                                response.context_menu(|ui| {
                                    if ui.button("Rename").clicked() {
                                        self.renaming_automation = Some(clip_id);
                                        self.automation_rename_buffer = name.clone();
                                        self.automation_rename_needs_focus = true;
                                        ui.close_menu();
                                    }
                                });

                                if response.is_pointer_button_down_on() && !response.dragged() {
                                    let now = ui.input(|i| i.time);
                                    match self.automation_long_press {
                                        Some((id, start)) if id == clip_id => {
                                            if now - start >= LONG_PRESS_SECONDS {
                                                self.renaming_automation = Some(clip_id);
                                                self.automation_rename_buffer = name.clone();
                                                self.automation_rename_needs_focus = true;
                                                self.automation_long_press = None;
                                            }
                                        }
                                        _ => self.automation_long_press = Some((clip_id, now)),
                                    }
                                } else if self.automation_long_press.map(|(id, _)| id) == Some(clip_id) {
                                    self.automation_long_press = None;
                                }
                            });
                        }

                        ui.add_space(8.0);
                        ui.separator();
                        ui.label(egui::RichText::new("Browse for more").weak());
                        let mut browse_select: Option<PathBuf> = None;
                        let browse_selected = self.browser_selected_midi_browse.clone();
                        self.draw_midi_file_browser(ui, browse_selected.as_deref(), &mut order, &mut browse_select);
                        if browse_select.is_some() {
                            self.browser_selected_midi_browse = browse_select;
                            self.browser_selected_midi_clip = None;
                            self.browser_selected_automation_clip = None;
                        }

                    // One combined key pass over the whole flattened order.
                        let mut combined: Option<ClipsNavItem> = self
                            .browser_selected_midi_clip
                            .map(ClipsNavItem::Midi)
                            .or_else(|| self.browser_selected_midi_browse.clone().map(|p| if p.is_dir() { ClipsNavItem::Dir(p) } else { ClipsNavItem::File(p) }))
                            .or_else(|| self.browser_selected_automation_clip.map(ClipsNavItem::Automation));
                        let (enter_pressed, _moved) = handle_list_navigation(ui.ctx(), &order, &mut combined, self.browser_active);
                        let (left_pressed, right_pressed) = if self.browser_active {
                            ui.ctx().input(|i| (i.key_pressed(egui::Key::ArrowLeft), i.key_pressed(egui::Key::ArrowRight)))
                        } else {
                            (false, false)
                        };
                        match combined {
                            Some(ClipsNavItem::Midi(id)) => {
                                self.browser_selected_midi_clip = Some(id);
                                self.browser_selected_midi_browse = None;
                                self.browser_selected_automation_clip = None;
                                if enter_pressed {
                                    self.open_midi_clip_piano_roll(id);
                                    // Otherwise the Enter stays pending.
                                    self.browser_selected_midi_clip = None;
                                }
                            }
                            Some(ClipsNavItem::Dir(dir)) => {
                                self.browser_selected_midi_browse = Some(dir.clone());
                                self.browser_selected_midi_clip = None;
                                self.browser_selected_automation_clip = None;
                                if enter_pressed || right_pressed {
                                    self.midi_browser.current_dir = dir;
                                // Land on the entered folder's first row.
                                    let (dirs, files) = self.midi_browser.midi_entries();
                                    self.browser_selected_midi_browse = dirs.into_iter().next().or_else(|| files.into_iter().next());
                                }
                            }
                            Some(ClipsNavItem::File(file)) => {
                                self.browser_selected_midi_browse = Some(file.clone());
                                self.browser_selected_midi_clip = None;
                                self.browser_selected_automation_clip = None;
                                if enter_pressed {
                                    if let Err(e) = self.import_midi_file(&file) {
                                        self.status_message = Some(e);
                                    }
                                // Otherwise the Enter stays pending.
                                    self.browser_selected_midi_browse = None;
                                }
                            }
                            Some(ClipsNavItem::Automation(id)) => {
                                self.browser_selected_automation_clip = Some(id);
                                self.browser_selected_midi_clip = None;
                                self.browser_selected_midi_browse = None;
                                if enter_pressed {
                                    open_automation_id = Some(id);
                                // Otherwise the Enter stays pending.
                                    self.browser_selected_automation_clip = None;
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
                                self.browser_selected_midi_browse = Some(previous_dir);
                                self.browser_selected_midi_clip = None;
                                self.browser_selected_automation_clip = None;
                            }
                        }

                        if let Some(id) = open_automation_id {
                            self.hide_all_instrument_editors();
                            if let Some(clip) = self.automation_library.iter_mut().find(|c| c.id == id) {
                                clip.open_editor(self.ui_time);
                            }
                        }
                    }
                }
            });

        // A click in the Browser unloads the clip cursor (see
        // `loaded_clip`); a drag past the click threshold isn't a click.
        if browser_panel_response.response.contains_pointer()
            && ctx.input(|i| i.pointer.any_click())
        {
            self.loaded_clip = None;
        }

        // A click inside the Browser activates it, elsewhere deactivates
        // it; read one frame behind, which is never visible for the bug
        // this fixes.
        if ctx.input(|i| i.pointer.any_click()) {
            self.browser_active = browser_panel_response.response.contains_pointer();
        }
    }

    /// The "Manage sample libraries" dialog, if open: the plain list, or
    /// an embedded folder browser while `adding_from` is `Some`.
    pub(crate) fn draw_sample_library_manager_window(&mut self, ctx: &egui::Context) {
        let Some(manager) = &mut self.sample_library_manager else {
            return;
        };
        let adding = manager.adding_from.clone();
        let builder = egui::ViewportBuilder::default()
            .with_title("Manage Sample Libraries")
            .with_inner_size([440.0, 400.0]);
        let viewport_id = egui::ViewportId::from_hash_of("sample_library_manager");

        let mut renamed = false;
        let mut removed_idx: Option<usize> = None;
        let mut close_dialog = false;
        let mut start_adding: Option<PathBuf> = None;
        let mut cancel_adding = false;
        let mut confirm_add: Option<PathBuf> = None;
        let mut browse_into: Option<PathBuf> = None;

        ctx.show_viewport_immediate(viewport_id, builder, |ctx, _class| {
            egui::CentralPanel::default().show(ctx, |ui| {
                match &adding {
                    None => {
                        if self.sample_libraries.is_empty() {
                            ui.weak("No sample libraries configured yet.");
                        }
                        egui::ScrollArea::vertical()
                            .max_height(260.0)
                            .show(ui, |ui| {
                                for (i, lib) in self.sample_libraries.iter_mut().enumerate() {
                                    ui.horizontal(|ui| {
                                        if ui
                                            .add(
                                                egui::TextEdit::singleline(&mut lib.name)
                                                    .desired_width(140.0),
                                            )
                                            .changed()
                                        {
                                            renamed = true;
                                        }
                                        // Before the path so a long path can't push it out
                                        // of view.
                                        if ui.button("Remove").clicked() {
                                            removed_idx = Some(i);
                                        }
                                        ui.add(
                                            egui::Label::new(lib.root.display().to_string())
                                                .truncate(),
                                        )
                                        .on_hover_text(lib.root.display().to_string());
                                    });
                                }
                            });
                        ui.separator();
                        if ui.button("+ Add Library…").clicked() {
                            let start = self
                                .project_dir
                                .clone()
                                .or_else(|| std::env::current_dir().ok())
                                .unwrap_or_else(|| PathBuf::from("/"));
                            start_adding = Some(start);
                        }
                        ui.separator();
                        if ui.button("Close").clicked() {
                            close_dialog = true;
                        }
                    }
                    Some(dir) => {
                        ui.label("Choose a folder to add as a sample library:");
                        ui.separator();
                        ui.horizontal(|ui| {
                            if ui.button("⬆").on_hover_text("Up one directory").clicked() {
                                if let Some(parent) = dir.parent() {
                                    browse_into = Some(parent.to_path_buf());
                                }
                            }
                            ui.add(egui::Label::new(dir.display().to_string()).truncate());
                        });
                        ui.separator();
                        egui::ScrollArea::vertical()
                            .max_height(220.0)
                            .show(ui, |ui| {
                                if let Ok(read_dir) = std::fs::read_dir(dir) {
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
                                        if ui
                                            .selectable_label(false, format!("📁 {name}"))
                                            .clicked()
                                        {
                                            browse_into = Some(d);
                                        }
                                    }
                                }
                            });
                        ui.separator();
                        ui.horizontal(|ui| {
                            if ui.button("Use This Folder").clicked() {
                                confirm_add = Some(dir.clone());
                            }
                            if ui.button("Cancel").clicked() {
                                cancel_adding = true;
                            }
                        });
                    }
                }
            });
            if ctx.input(|i| i.viewport().close_requested()) {
                close_dialog = true;
            }
        });

        if renamed {
            self.persist_sample_libraries();
        }
        if let Some(i) = removed_idx {
            self.sample_libraries.remove(i);
            self.persist_sample_libraries();
        }
        if let Some(dir) = start_adding {
            if let Some(manager) = &mut self.sample_library_manager {
                manager.adding_from = Some(dir);
            }
        }
        if let Some(dir) = browse_into {
            if let Some(manager) = &mut self.sample_library_manager {
                manager.adding_from = Some(dir);
            }
        }
        if cancel_adding {
            if let Some(manager) = &mut self.sample_library_manager {
                manager.adding_from = None;
            }
        }
        if let Some(dir) = confirm_add {
            let name = dir
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| dir.display().to_string());
            self.sample_libraries.push(SampleLibrary::new(name, dir));
            self.persist_sample_libraries();
            if let Some(manager) = &mut self.sample_library_manager {
                manager.adding_from = None;
            }
        }
        if close_dialog {
            self.sample_library_manager = None;
        }
    }
}
