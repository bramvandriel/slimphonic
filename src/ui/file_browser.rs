//! The left navigation panel — Samples/Insts/Effects/Clips tabs — plus the
//! directory-browsing state and plugin-discovery helpers it's built on.

use std::path::{Path, PathBuf};

use eframe::egui;

use crate::{clap_host, ladspa, name_color, settings, truncate_label, AnyPluginInfo, DragPayload, SlimphonyApp, LONG_PRESS_SECONDS};

/// Up/Down moves `*selected` to the previous/next item in `order` (a
/// tab's own current, top-to-bottom, filtered/ranked navigation
/// sequence, rebuilt fresh every frame) — clamped at each end, never
/// wrapping around. No selection yet (or one that's fallen out of the
/// current `order`, e.g. a filter query narrowed it away) picks the
/// first item on either key. Returns whether Enter was pressed this
/// frame, since Enter always means "activate whatever's now selected"
/// (the same action a double-click performs) regardless of whether that
/// selection was just made by this very call — the caller checks this
/// after moving the selection, before deciding what to draw as
/// highlighted.
///
/// Generic over every kind of item a Browser tab's own navigable
/// sequence is made of (`PathBuf` for Samples, `AnyPluginInfo` for
/// Insts/Effects, `u64` for Clips' MIDI clip ids) — one keyboard-
/// navigation rule for the whole Browser, not four hand-rolled copies.
fn handle_list_navigation<T: PartialEq + Clone>(ctx: &egui::Context, order: &[T], selected: &mut Option<T>) -> bool {
    let (up, down, enter) = ctx.input(|i| (i.key_pressed(egui::Key::ArrowUp), i.key_pressed(egui::Key::ArrowDown), i.key_pressed(egui::Key::Enter)));
    if (up || down) && !order.is_empty() {
        let current_index = selected.as_ref().and_then(|s| order.iter().position(|item| item == s));
        let next_index = match current_index {
            Some(i) if down => (i + 1).min(order.len() - 1),
            Some(i) => i.saturating_sub(1), // up (the only other case `current_index` can reach here)
            None => 0,
        };
        *selected = Some(order[next_index].clone());
    }
    enter
}

/// A query only starts actually filtering once it's at least this many
/// characters — a single keystroke's worth of query matches so broadly
/// (especially once a match is checked against every file name in a
/// whole sample library, not just one folder) that showing its
/// "results" reads as noise, not narrowing, and made every panel's
/// first keystroke feel laggy for a filter that was about to be
/// replaced by the very next one anyway.
const MIN_SEARCH_CHARS: usize = 2;

/// Whether `query` is long enough to actually filter anything — see
/// `MIN_SEARCH_CHARS`. Shared by `filter_and_rank` and by the Samples
/// tab's own recursive-search mode (`draw_sample_browser_body`), so
/// both agree on the exact same threshold.
fn search_active(query: &str) -> bool {
    query.chars().count() >= MIN_SEARCH_CHARS
}

/// Filters `items` down to those whose `name_of` contains `query`
/// (case-insensitive), ranked prefix matches first: everything matching
/// `query*` (alphabetically among themselves), then everything else
/// matching `*query*` (also alphabetically). A `query` shorter than
/// `MIN_SEARCH_CHARS` returns every item, in its original order, same
/// as an empty one. Shared by every list the Browser's search box
/// filters — Samples, Insts/Effects "Discovered" and "Browse for more",
/// the Midi library and its own "Browse for more" — so they all rank
/// results identically.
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
        // The exact example from the request: typing "Bram" should rank
        // BramAaa/BramBbb/Bramsterdam (all start with "Bram") ahead of
        // "Different than Bram"/"Similar to Bram" (contain it, but
        // don't start with it) -- each group alphabetical on its own.
        let items = ["Bramsterdam filter", "Different than Bram filter", "BramBbb filter", "Similar to Bram filter", "BramAaa filter"];
        let ranked: Vec<&str> = filter_and_rank(&items, "Bram", |s| s).into_iter().copied().collect();
        assert_eq!(ranked, vec!["BramAaa filter", "BramBbb filter", "Bramsterdam filter", "Different than Bram filter", "Similar to Bram filter"]);
    }

    #[test]
    fn matching_is_case_insensitive() {
        let items = ["REVERB", "delay", "Bram Reverb"];
        let ranked: Vec<&str> = filter_and_rank(&items, "reverb", |s| s).into_iter().copied().collect();
        assert_eq!(ranked, vec!["REVERB", "Bram Reverb"]);
    }

    #[test]
    fn empty_query_returns_everything_unranked() {
        let items = ["Zebra", "Apple", "Mango"];
        let ranked: Vec<&str> = filter_and_rank(&items, "", |s| s).into_iter().copied().collect();
        assert_eq!(ranked, vec!["Zebra", "Apple", "Mango"], "an empty query shouldn't reorder anything");
    }

    #[test]
    fn no_matches_returns_empty() {
        let items = ["Zebra", "Apple"];
        assert!(filter_and_rank(&items, "xyz", |s| s).is_empty());
    }

    /// A single-character query is too broad to be useful (it can match
    /// almost anything) and was making the very first keystroke of a
    /// search feel laggy for a result about to be replaced by the next
    /// keystroke anyway — see `MIN_SEARCH_CHARS`. One character should
    /// behave like an empty query: everything, unranked, no filtering
    /// yet; two should start filtering as usual.
    #[test]
    fn a_single_character_query_does_not_filter_yet() {
        let items = ["Kick", "Snare", "Hat"];
        let ranked: Vec<&str> = filter_and_rank(&items, "K", |s| s).into_iter().copied().collect();
        assert_eq!(ranked, vec!["Kick", "Snare", "Hat"], "one character shouldn't filter or reorder anything yet");

        let ranked: Vec<&str> = filter_and_rank(&items, "Ki", |s| s).into_iter().copied().collect();
        assert_eq!(ranked, vec!["Kick"], "two characters should start filtering as usual");
    }
}

/// Browses the real filesystem anywhere on disk, rooted wherever the app
/// was launched from — used for the Insts/Effects tabs' own "find a
/// plugin anywhere on disk" section (`plugin_entries`) and the Clips
/// tab's MIDI-file import browser (`midi_entries`). The Samples tab
/// doesn't use this any more: it only ever browses configured `ui::
/// SampleLibrary` roots (`main.rs`'s own `sample_libraries`).
pub(crate) struct FileBrowser {
    current_dir: PathBuf,
}

impl FileBrowser {
    pub(crate) fn new() -> Self {
        Self {
            current_dir: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        }
    }

    /// Returns (subdirectories, plugin files) in the current directory,
    /// sorted — for browsing to a plugin anywhere on disk, filtered by
    /// `is_supported_plugin_file`.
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

    /// Returns (subdirectories, MIDI files) in the current directory,
    /// sorted — for browsing to a `.mid`/`.midi` file anywhere on disk to
    /// import into the library, filtered by `is_supported_midi_file`.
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

/// One configured sample-library root, shown on the Samples tab as its
/// own collapsible folder/file browser once at least one exists (see
/// `SlimphonyApp::sample_libraries`) — persisted via `settings::save_
/// sample_libraries` (`name`/`root` only). `current_dir` is transient,
/// never persisted: wherever this library's own browser is currently
/// navigated to, always at or below `root` — its own "⬆" never climbs
/// past `root`, since the whole point of a library is a bounded root,
/// not a launchpad onto the rest of the filesystem the way the free-
/// roaming `FileBrowser` (used when no libraries are configured yet) is.
pub(crate) struct SampleLibrary {
    pub(crate) name: String,
    pub(crate) root: PathBuf,
    current_dir: PathBuf,
}

impl SampleLibrary {
    pub(crate) fn new(name: String, root: PathBuf) -> Self {
        let current_dir = root.clone();
        Self { name, root, current_dir }
    }

    /// (subdirectories, sample files) in `current_dir` — same shape as
    /// `FileBrowser::entries`.
    fn entries(&self) -> (Vec<PathBuf>, Vec<PathBuf>) {
        let mut dirs = Vec::new();
        let mut wavs = Vec::new();
        if let Ok(read_dir) = std::fs::read_dir(&self.current_dir) {
            for entry in read_dir.flatten() {
                let path = entry.path();
                if path.is_dir() {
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
}

/// The "Manage sample libraries" dialog (right-click the Samples tab) —
/// lists configured libraries (name editable in place, path shown
/// read-only, a Remove button each), plus an "Add Library" flow that
/// embeds a small folder browser directly in this same window rather
/// than opening a second, nested one.
pub(crate) struct SampleLibraryManager {
    /// `Some(dir)` while the "add a new library" sub-view is showing,
    /// currently browsing `dir`; `None` shows the plain list.
    adding_from: Option<PathBuf>,
}

impl SampleLibraryManager {
    pub(crate) fn new() -> Self {
        Self { adding_from: None }
    }

    /// Opens straight into the "add a new library" sub-view, browsing
    /// `start` — used by the Samples tab's own persistent "Add Sample
    /// Libraries…" button, where the whole point of the click is to add
    /// one, so there's no reason to make the user land on the plain
    /// list first and click "+ Add Library…" a second time.
    pub(crate) fn new_adding(start: PathBuf) -> Self {
        Self { adding_from: Some(start) }
    }
}

/// Every supported audio file anywhere under `root`, recursed through
/// every subfolder — unlike `entries()`/`SampleLibrary::entries()` (one
/// directory only, for plain up/down navigation), the Samples tab's
/// search box needs to reach a file regardless of which subfolder the
/// browser currently happens to be showing (see `draw_sample_browser_
/// body`'s own search-mode branch, the only caller). Sorted; not
/// cached, same as every other directory read in this module — the
/// filesystem itself is the cache.
fn all_audio_files_under(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    collect_audio_files_under(root, &mut out);
    out.sort();
    out
}

fn collect_audio_files_under(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(read_dir) = std::fs::read_dir(dir) else { return };
    for entry in read_dir.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_audio_files_under(&path, out);
        } else if is_supported_audio_file(&path) {
            out.push(path);
        }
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

/// Whether `path`'s extension is a Standard MIDI File format `midi_file`
/// (this project's own hand-rolled SMF reader) can load.
fn is_supported_midi_file(path: &Path) -> bool {
    matches!(path.extension().and_then(|e| e.to_str()), Some(ext) if ext.eq_ignore_ascii_case("mid") || ext.eq_ignore_ascii_case("midi"))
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

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum LeftTab {
    Samples,
    Instruments,
    Effects,
    /// "Clips" — anything that can be dropped on a track: MIDI clips
    /// today, grouped under their own "MIDI" heading (see `draw_left_
    /// panel`) since more clip kinds (automation, and later others) are
    /// coming and will each get their own group in this same tab.
    Clips,
}

/// One draggable, selectable plugin row — shared by the Insts/Effects
/// tabs' "Discovered" list and their own "Browse for more" on-disk
/// browser, so both look and behave identically regardless of format or
/// where it came from. Draws a highlight background when `selected`.
/// A single click only ever selects (the caller updates its own
/// selection state from `response.clicked()`); double-click is what
/// performs each tab's own action (add a track for an instrument, add
/// to the current chain for an effect) — the one thing that differs
/// between them, so the caller checks `response.double_clicked()`
/// itself rather than this function deciding.
fn plugin_row_ui(ui: &mut egui::Ui, plugin: &AnyPluginInfo, selected: bool, dragging: &mut Option<DragPayload>) -> egui::Response {
    let icon = if plugin.is_instrument() { "🎛" } else { "🔌" };
    let label = truncate_label(plugin.name(), 24);
    let bg_idx = ui.painter().add(egui::Shape::Noop);
    let response = ui
        .add(egui::Label::new(format!("{icon} {label}")).sense(egui::Sense::click_and_drag()).selectable(false))
        .on_hover_text(plugin.hover_text());
    if selected {
        ui.painter().set(bg_idx, egui::Shape::rect_filled(response.rect.expand(1.0), 2.0, ui.visuals().selection.bg_fill.gamma_multiply(0.5)));
    }
    if response.drag_started() {
        *dragging = Some(DragPayload::Plugin(plugin.clone()));
    }
    response
}

impl SlimphonyApp {
    /// One browsable folder + sample list — the body every Samples-tab
    /// section shares, whether that's a configured `SampleLibrary` or
    /// the fallback free-roaming `file_browser` shown when none are
    /// configured yet. `root_floor`, if given, stops "⬆" from climbing
    /// above it (a library's own root); `None` keeps the old unbounded
    /// behavior. `current_dir` is a plain `&mut PathBuf` rather than
    /// reached through `self` — this only ever gets called with a local
    /// clone of whichever `current_dir` the caller actually owns
    /// (`file_browser.current_dir` or one `sample_libraries[i]`'s own),
    /// written back after, so this method is free to also take `&mut
    /// self` for `renaming_sample`/`dragging`/etc. without a borrow
    /// conflict.
    #[allow(clippy::too_many_arguments)]
    fn draw_sample_browser_body(&mut self, ui: &mut egui::Ui, current_dir: &mut PathBuf, root_floor: Option<&Path>, entries: (Vec<PathBuf>, Vec<PathBuf>), order: &mut Vec<PathBuf>) {
        ui.horizontal(|ui| {
            let can_go_up = current_dir.parent().is_some() && root_floor != Some(current_dir.as_path());
            ui.add_enabled_ui(can_go_up, |ui| {
                if ui.button("⬆").on_hover_text("Up one directory").clicked() {
                    if let Some(parent) = current_dir.parent() {
                        *current_dir = parent.to_path_buf();
                    }
                }
            });
            // Only the current directory's own name, truncated with an
            // ellipsis if needed — a full path can be arbitrarily long
            // and was forcing this panel wider than it should ever need
            // to be.
            let dir_name = current_dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| current_dir.display().to_string());
            ui.add(egui::Label::new(dir_name).truncate()).on_hover_text(current_dir.display().to_string());
        });
        ui.separator();

        // Only folders to navigate and recognized sample formats —
        // plugins live in the Insts/Effects tabs instead, and anything
        // else isn't shown here at all any more.
        let (dirs, wavs) = entries;
        // A search searches every file anywhere in the library (or,
        // with no configured library, anywhere under wherever the
        // free-roaming browser is currently pointed), not just whatever
        // one subfolder is currently open — folders themselves are
        // never search results, only the files under them are.
        let searching = search_active(&self.browser_filter);
        let search_root: PathBuf = root_floor.map(Path::to_path_buf).unwrap_or_else(|| current_dir.clone());
        let wavs: Vec<PathBuf> = if searching { all_audio_files_under(&search_root) } else { wavs };
        let wavs: Vec<PathBuf> = filter_and_rank(&wavs, &self.browser_filter, |p| p.file_name().and_then(|s| s.to_str()).unwrap_or("")).into_iter().cloned().collect();
        egui::ScrollArea::vertical().id_salt(("sample_browser_body", current_dir.as_os_str().to_owned())).show(ui, |ui| {
            if !searching {
                for dir in &dirs {
                    let name = dir.file_name().unwrap_or_default().to_string_lossy().to_string();
                    let label = format!("📁 {}", truncate_label(&name, 22));
                    if ui.selectable_label(false, label).on_hover_text(name).clicked() {
                        *current_dir = dir.clone();
                    }
                }
            }
            for wav in &wavs {
                order.push(wav.clone());
                if self.renaming_sample.as_deref() == Some(wav.as_path()) {
                    let response = ui.add_sized([ui.available_width(), 20.0], egui::TextEdit::singleline(&mut self.sample_rename_buffer));
                    if self.sample_rename_needs_focus {
                        response.request_focus();
                        self.sample_rename_needs_focus = false;
                    }
                    let enter = ui.input(|inp| inp.key_pressed(egui::Key::Enter));
                    let escape = ui.input(|inp| inp.key_pressed(egui::Key::Escape));
                    if response.lost_focus() && enter {
                        let desired = self.sample_rename_buffer.clone();
                        match self.rename_sample_file(wav, &desired) {
                            Ok(()) => self.renaming_sample = None,
                            Err(e) => self.status_message = Some(e),
                        }
                    } else if escape || (response.lost_focus() && !enter) {
                        self.renaming_sample = None;
                    }
                    continue;
                }

                let name = wav.file_name().unwrap_or_default().to_string_lossy().to_string();
                // While searching, results can come from anywhere under
                // the library root, so show each one's own subfolder
                // path (not just the bare filename) to tell apart
                // same-named files living in different folders.
                let display = if searching { wav.strip_prefix(&search_root).unwrap_or(wav).display().to_string() } else { name.clone() };
                let label = format!("🎵 {}", truncate_label(&display, 28));
                let is_selected = self.browser_selected_sample.as_deref() == Some(wav.as_path());
                let bg_idx = ui.painter().add(egui::Shape::Noop);
                let response = ui
                    .add(egui::Label::new(&label).sense(egui::Sense::click_and_drag()).selectable(false))
                    .on_hover_text(if searching {
                        display.clone()
                    } else {
                        "Click: select and preview. Double-click or Enter: add an instrument track with this sample. Drag onto a track: load into its sampler. Long-press, shift-click, or right-click: rename.".to_string()
                    });
                if is_selected {
                    ui.painter().set(bg_idx, egui::Shape::rect_filled(response.rect.expand(1.0), 2.0, ui.visuals().selection.bg_fill.gamma_multiply(0.5)));
                }
                if response.drag_started() {
                    self.dragging = Some(DragPayload::Wav(wav.clone()));
                }
                let shift_clicked = response.clicked() && ui.input(|i| i.modifiers.shift);
                if response.double_clicked() {
                    self.browser_selected_sample = Some(wav.clone());
                    self.add_instrument_track_with_sample(wav);
                } else if response.clicked() && !shift_clicked {
                    self.browser_selected_sample = Some(wav.clone());
                    self.preview_sample(wav);
                }
                if shift_clicked {
                    self.renaming_sample = Some(wav.clone());
                    self.sample_rename_buffer = name.clone();
                    self.sample_rename_needs_focus = true;
                }
                response.context_menu(|ui| {
                    if ui.button("Rename").clicked() {
                        self.renaming_sample = Some(wav.clone());
                        self.sample_rename_buffer = name.clone();
                        self.sample_rename_needs_focus = true;
                        ui.close_menu();
                    }
                });

                // Long-press (without dragging) to rename — same pattern
                // as the MIDI tab's own long-press.
                if response.is_pointer_button_down_on() && !response.dragged() {
                    let now = ui.input(|i| i.time);
                    match &self.sample_long_press {
                        Some((p, start)) if p == wav => {
                            if now - start >= LONG_PRESS_SECONDS {
                                self.renaming_sample = Some(wav.clone());
                                self.sample_rename_buffer = name.clone();
                                self.sample_rename_needs_focus = true;
                                self.sample_long_press = None;
                            }
                        }
                        _ => self.sample_long_press = Some((wav.clone(), now)),
                    }
                } else if self.sample_long_press.as_ref().map(|(p, _)| p) == Some(wav) {
                    self.sample_long_press = None;
                }
            }
        });
    }

    /// Writes `self.sample_libraries` out to disk (see `settings.rs`) —
    /// called after every add/rename/remove so a restart always sees
    /// the current list. Best-effort: a failure just surfaces as a
    /// status message rather than blocking whatever UI action triggered
    /// it, since (unlike a project save) there's no user work at risk
    /// of being lost.
    fn persist_sample_libraries(&mut self) {
        let entries: Vec<settings::SampleLibraryEntry> = self.sample_libraries.iter().map(|l| settings::SampleLibraryEntry { name: l.name.clone(), path: l.root.clone() }).collect();
        if let Err(e) = settings::save_sample_libraries(&entries) {
            self.status_message = Some(format!("Failed to save sample library settings: {e}"));
        }
    }

    /// The "browse anywhere on disk for a plugin" section shared by the
    /// Insts and Effects tabs — same navigable directory, same cache,
    /// just filtered by `want_instruments` so each tab only shows (and
    /// acts on) the half of the discovered list it owns. Every plugin
    /// row drawn is pushed onto `order` (the tab's own flattened, top-
    /// to-bottom navigation sequence — continuing on from whatever the
    /// "Discovered" section above already added), highlighted when it
    /// matches `selected`; a plain click writes into `select`, a
    /// double-click into `activate`, both left for the caller (which
    /// alone knows what "activate" means for this tab) to actually act
    /// on.
    #[allow(clippy::too_many_arguments)]
    fn draw_plugin_browser(
        &mut self,
        ui: &mut egui::Ui,
        want_instruments: bool,
        selected: Option<&AnyPluginInfo>,
        order: &mut Vec<AnyPluginInfo>,
        select: &mut Option<AnyPluginInfo>,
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
            ui.add(egui::Label::new(dir_name).truncate()).on_hover_text(self.plugin_browser.current_dir.display().to_string());
        });

        if self.plugin_browser_cache.0 != self.plugin_browser.current_dir {
            let (_, files) = self.plugin_browser.plugin_entries();
            let plugins = files.iter().flat_map(|f| any_plugins_in_file(f)).collect();
            self.plugin_browser_cache = (self.plugin_browser.current_dir.clone(), plugins);
        }
        let (dirs, _) = self.plugin_browser.plugin_entries();
        let matching: Vec<AnyPluginInfo> = self.plugin_browser_cache.1.iter().filter(|p| p.is_instrument() == want_instruments).cloned().collect();
        let matching: Vec<AnyPluginInfo> = filter_and_rank(&matching, &self.browser_filter, |p| p.name()).into_iter().cloned().collect();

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
                order.push(plugin.clone());
                let is_selected = selected == Some(&plugin);
                let response = plugin_row_ui(ui, &plugin, is_selected, &mut self.dragging);
                if response.double_clicked() {
                    *activate = Some(plugin);
                } else if response.clicked() {
                    *select = Some(plugin);
                }
            }
        });
    }

    /// The Midi tab's "browse anywhere on disk for a `.mid`/`.midi` file"
    /// section — same navigable-directory shape as `draw_plugin_browser`,
    /// but importing a file adds it to the shared MIDI library rather
    /// than acting on it directly. Clicking a file imports it (and opens
    /// its piano roll, matching "+ New MIDI"'s own behavior); dragging it
    /// isn't supported here (unlike the library's own rows) since the
    /// import has to happen before there's a `midi_id` to drag.
    fn draw_midi_file_browser(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if ui.button("⬆").on_hover_text("Up one directory").clicked() {
                if let Some(parent) = self.midi_browser.current_dir.parent() {
                    self.midi_browser.current_dir = parent.to_path_buf();
                }
            }
            let dir_name = self.midi_browser.current_dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| self.midi_browser.current_dir.display().to_string());
            ui.add(egui::Label::new(dir_name).truncate()).on_hover_text(self.midi_browser.current_dir.display().to_string());
        });

        let (dirs, files) = self.midi_browser.midi_entries();
        let files: Vec<PathBuf> = filter_and_rank(&files, &self.browser_filter, |p| p.file_name().and_then(|s| s.to_str()).unwrap_or("")).into_iter().cloned().collect();
        egui::ScrollArea::vertical().id_salt("midi_browse_scroll").show(ui, |ui| {
            for dir in &dirs {
                let name = dir.file_name().unwrap_or_default().to_string_lossy().to_string();
                let label = format!("📁 {}", truncate_label(&name, 22));
                if ui.selectable_label(false, label).on_hover_text(name).clicked() {
                    self.midi_browser.current_dir = dir.clone();
                }
            }
            if dirs.is_empty() && files.is_empty() {
                ui.weak("Nothing here.");
            }
            for file in &files {
                let name = file.file_name().unwrap_or_default().to_string_lossy().to_string();
                let label = format!("🎼 {}", truncate_label(&name, 22));
                if ui.selectable_label(false, label).on_hover_text("Click to import into the MIDI library and open its piano roll").clicked() {
                    if let Err(e) = self.import_midi_file(file) {
                        self.status_message = Some(e);
                    }
                }
            }
        });
    }

    /// The left panel: Files/Insts/Effects/Midi tabs. A newly (re)opened
    /// piano roll window's own focus is handled separately, via
    /// `MidiClip::focus_until` and `draw_piano_roll_windows`'s own
    /// multi-frame retry — see that field's doc comment for why a single
    /// one-shot request (this function used to return one) isn't
    /// reliable enough on its own.
    pub(crate) fn draw_file_browser(&mut self, ctx: &egui::Context) {
        let side_panel_frame = egui::Frame::side_top_panel(&ctx.style()).inner_margin(egui::Margin::same(8.0));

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
                // One shared filter box for whichever tab is active (see
                // `filter_and_rank`) — grabs keyboard focus the instant a
                // tab is switched to, so the user can just start typing
                // without clicking into it first.
                let tab_just_switched = self.left_tab != self.left_tab_prev;
                self.left_tab_prev = self.left_tab;
                let filter_response = ui.add(egui::TextEdit::singleline(&mut self.browser_filter).hint_text("Filter…").desired_width(f32::INFINITY));
                if tab_just_switched {
                    filter_response.request_focus();
                }
                ui.separator();

                match self.left_tab {
                    LeftTab::Samples => {
                        // Always visible at the bottom of the tab,
                        // whether or not any libraries are configured
                        // yet — the one way (besides the "Samples" tab's
                        // own right-click menu) to open the add flow.
                        egui::TopBottomPanel::bottom("sample_libraries_add_button")
                            .frame(egui::Frame::none())
                            .show_separator_line(false)
                            .show_inside(ui, |ui| {
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    // 1px nudge so the hover/focus outline
                                    // doesn't get clipped against the
                                    // pane's own left edge.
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
                                // Nothing else — an empty Samples tab
                                // shows only the persistent "Add Sample
                                // Libraries…" button above, not a
                                // placeholder message or the old free-
                                // roaming fallback browser.
                                return;
                            }

                            if let Some(dir) = self.project_dir.clone() {
                                ui.add(egui::Label::new(dir.display().to_string()).truncate()).on_hover_text(dir.display().to_string());
                                if ui.button("🧹 Clean Up Unused WAVs").on_hover_text("Deletes samples/ files no track references anymore").clicked() {
                                    let removed = self.cleanup_unused_samples();
                                    self.status_message = Some(format!("Removed {removed} unused sample file(s)."));
                                }
                                ui.separator();
                            }

                            let mut order: Vec<PathBuf> = Vec::new();
                            egui::ScrollArea::vertical().id_salt("sample_libraries_scroll").show(ui, |ui| {
                                for i in 0..self.sample_libraries.len() {
                                    let (dirs, wavs) = self.sample_libraries[i].entries();
                                    let root = self.sample_libraries[i].root.clone();
                                    let name = self.sample_libraries[i].name.clone();
                                    let mut current_dir = self.sample_libraries[i].current_dir.clone();
                                    egui::CollapsingHeader::new(&name).id_salt(("sample_library", i)).default_open(true).show(ui, |ui| {
                                        self.draw_sample_browser_body(ui, &mut current_dir, Some(&root), (dirs, wavs), &mut order);
                                    });
                                    self.sample_libraries[i].current_dir = current_dir;
                                }
                            });

                            // Up/Down walk the flattened, top-to-bottom
                            // sample order across every library section
                            // above, previewing each newly-selected
                            // sample as it's landed on; Space toggles
                            // play/pause of whichever sample is currently
                            // selected, from the start each time it
                            // (re)starts.
                            let had_selection = self.browser_selected_sample.clone();
                            if handle_list_navigation(ui.ctx(), &order, &mut self.browser_selected_sample) {
                                if let Some(path) = self.browser_selected_sample.clone() {
                                    self.add_instrument_track_with_sample(&path);
                                }
                            } else if self.browser_selected_sample != had_selection {
                                if let Some(path) = self.browser_selected_sample.clone() {
                                    self.preview_sample(&path);
                                }
                            }
                            if !ui.ctx().wants_keyboard_input() && ui.ctx().input(|i| i.key_pressed(egui::Key::Space)) {
                                self.toggle_sample_preview();
                            }
                        });
                    }

                    LeftTab::Instruments => {
                        // Bus/Sample-track quick-adds don't belong here —
                        // this tab is specifically for *instruments*
                        // (things with sound to generate), and a Bus/
                        // Sample track deliberately has none; both are
                        // still reachable via the track row's own "+ Add"
                        // menu and right-click "Change Instrument", which
                        // aren't instrument-only in the same way.
                        //
                        // A single click only ever selects/highlights a
                        // row; double-click (or Enter, once selected)
                        // is what actually adds a track for it — Up/Down
                        // walk the combined "Discovered" + "Browse for
                        // more" sequence, in that same top-to-bottom
                        // order.
                        let mut order: Vec<AnyPluginInfo> = Vec::new();
                        let mut select: Option<AnyPluginInfo> = None;
                        let mut activate: Option<AnyPluginInfo> = None;

                        ui.label(egui::RichText::new("Discovered").weak());
                        let discovered: Vec<AnyPluginInfo> = self.available_plugins.iter().filter(|p| p.is_instrument()).cloned().collect();
                        let discovered: Vec<AnyPluginInfo> = filter_and_rank(&discovered, &self.browser_filter, |p| p.name()).into_iter().cloned().collect();
                        if discovered.is_empty() {
                            ui.weak(if self.browser_filter.is_empty() { "No instrument plugins found." } else { "No matches." });
                        } else {
                            egui::ScrollArea::vertical().id_salt("insts_discovered_scroll").show(ui, |ui| {
                                for plugin in discovered {
                                    order.push(plugin.clone());
                                    let is_selected = self.browser_selected_instrument.as_ref() == Some(&plugin);
                                    let response = plugin_row_ui(ui, &plugin, is_selected, &mut self.dragging);
                                    if response.double_clicked() {
                                        activate = Some(plugin);
                                    } else if response.clicked() {
                                        select = Some(plugin);
                                    }
                                }
                            });
                        }

                        ui.separator();
                        ui.label(egui::RichText::new("Browse for more").weak());
                        let selected_instrument = self.browser_selected_instrument.clone();
                        self.draw_plugin_browser(ui, true, selected_instrument.as_ref(), &mut order, &mut select, &mut activate);

                        if select.is_some() {
                            self.browser_selected_instrument = select;
                        }
                        if handle_list_navigation(ui.ctx(), &order, &mut self.browser_selected_instrument) {
                            activate = self.browser_selected_instrument.clone();
                        }
                        if let Some(AnyPluginInfo::Clap(info)) = &activate {
                            self.add_track_with_clap_plugin(&info.path, &info.plugin_id, &info.name);
                        }
                    }

                    LeftTab::Effects => {
                        let mut order: Vec<AnyPluginInfo> = Vec::new();
                        let mut select: Option<AnyPluginInfo> = None;
                        let mut activate: Option<AnyPluginInfo> = None;

                        ui.label(egui::RichText::new("Discovered").weak());
                        let discovered: Vec<AnyPluginInfo> = self.available_plugins.iter().filter(|p| !p.is_instrument()).cloned().collect();
                        let discovered: Vec<AnyPluginInfo> = filter_and_rank(&discovered, &self.browser_filter, |p| p.name()).into_iter().cloned().collect();
                        if discovered.is_empty() {
                            if self.browser_filter.is_empty() {
                                ui.weak("No effect plugins found.");
                                ui.weak("Scanned $LADSPA_PATH/$CLAP_PATH, or /usr/lib/ladspa, /usr/lib/clap and friends.");
                            } else {
                                ui.weak("No matches.");
                            }
                        } else {
                            egui::ScrollArea::vertical().id_salt("effects_discovered_scroll").show(ui, |ui| {
                                for plugin in discovered {
                                    order.push(plugin.clone());
                                    let is_selected = self.browser_selected_effect.as_ref() == Some(&plugin);
                                    let response = plugin_row_ui(ui, &plugin, is_selected, &mut self.dragging);
                                    if response.double_clicked() {
                                        activate = Some(plugin);
                                    } else if response.clicked() {
                                        select = Some(plugin);
                                    }
                                }
                            });
                        }

                        ui.separator();
                        ui.label(egui::RichText::new("Browse for more").weak());
                        let selected_effect = self.browser_selected_effect.clone();
                        self.draw_plugin_browser(ui, false, selected_effect.as_ref(), &mut order, &mut select, &mut activate);

                        if select.is_some() {
                            self.browser_selected_effect = select;
                        }
                        if handle_list_navigation(ui.ctx(), &order, &mut self.browser_selected_effect) {
                            activate = self.browser_selected_effect.clone();
                        }
                        if let Some(plugin) = activate {
                            self.add_effect_to_current_chain(&plugin);
                        }
                    }

                    LeftTab::Clips => {
                        // Grouped by clip type — MIDI always first, since
                        // it's the only kind that actually exists today.
                        // "Automation" and "Other" (per the project's own
                        // naming doc: LFOs may land under "Other" later)
                        // are structurally-ready empty sections below, so
                        // a future clip kind has an obvious place to
                        // register itself rather than needing a second
                        // pass through this tab's layout.
                        ui.strong("MIDI");

                        // No "+ New MIDI" button here on purpose — MIDI is
                        // always created in the context of a track (double
                        // -click an empty lane, see `tracks.rs`), never
                        // floating with no instrument to belong to. This tab
                        // is purely for browsing/reusing what already exists.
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
                        let mut order: Vec<u64> = Vec::new();

                        egui::ScrollArea::vertical().show(ui, |ui| {
                            for midi_id in sorted_ids {
                                order.push(midi_id);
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

                                    let is_selected = self.browser_selected_midi_clip == Some(midi_id);
                                    let bg_idx = ui.painter().add(egui::Shape::Noop);
                                    let response = ui
                                        .add(egui::Label::new(truncate_label(&name, 20)).sense(egui::Sense::click_and_drag()).selectable(false))
                                        .on_hover_text("Click: select. Double-click or Enter: open its piano roll. Drag onto a track: place an instance. Long-press, shift-click, or right-click: rename/clone/delete.");
                                    if is_selected {
                                        ui.painter().set(bg_idx, egui::Shape::rect_filled(response.rect.expand(1.0), 2.0, ui.visuals().selection.bg_fill.gamma_multiply(0.5)));
                                    }

                                    if response.drag_started() {
                                        self.dragging = Some(DragPayload::MidiFromLibrary(midi_id));
                                    }
                                    let shift_clicked = response.clicked() && ui.input(|i| i.modifiers.shift);
                                    if response.double_clicked() {
                                        open_id = Some(midi_id);
                                    } else if response.clicked() && !shift_clicked {
                                        self.browser_selected_midi_clip = Some(midi_id);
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

                        if handle_list_navigation(ui.ctx(), &order, &mut self.browser_selected_midi_clip) {
                            open_id = self.browser_selected_midi_clip;
                        }

                        if let Some(id) = open_id {
                            // Only one piano roll open at a time — closing
                            // every other one this way (not just
                            // `show_piano_roll = false`) also discards it
                            // if it was a freshly-created, never-touched
                            // empty clip; see `close_piano_roll`.
                            let to_close: Vec<u64> = self.midi_library.iter().filter(|c| c.show_piano_roll && c.id != id).map(|c| c.id).collect();
                            for close_id in to_close {
                                self.close_piano_roll(close_id);
                            }
                            if let Some(c) = self.midi_library.iter_mut().find(|c| c.id == id) {
                                c.show_piano_roll = true;
                                c.needs_scroll_reset = true;
                                c.name_edit = c.name.clone();
                                c.focus_until = Some(self.ui_time + crate::PIANO_ROLL_FOCUS_RETRY_SECS);
                            }
                        }
                        if let Some(id) = clone_id {
                            self.clone_midi_clip(id);
                        }
                        if let Some(id) = delete_id {
                            self.delete_midi_clip(id);
                        }

                        ui.separator();
                        ui.label(egui::RichText::new("Browse for more").weak());
                        self.draw_midi_file_browser(ui);

                        ui.add_space(8.0);
                        ui.separator();
                        ui.strong("Automation");
                        ui.weak("Coming soon.");

                        ui.add_space(8.0);
                        ui.separator();
                        ui.strong("Other");
                        ui.weak("Coming soon.");
                    }
                }
            });

        // A click anywhere in the Browser "unloads" whatever clip the
        // Tracks pane had loaded into the cursor (see the doc comment on
        // `loaded_clip`) — touching the browser is one of the explicit
        // examples the user gave for where that should happen. This
        // never fights with *starting* a drag from a browser row (which
        // is what actually loads a fresh clip on drop, over the Tracks
        // pane): a drag that leaves the click-distance threshold behind
        // doesn't register as a click here at all.
        if browser_panel_response.response.contains_pointer() && ctx.input(|i| i.pointer.any_click()) {
            self.loaded_clip = None;
        }
    }

    /// The "Manage sample libraries" dialog, if open (right-click the
    /// Samples tab) — same "own OS window, explicitly confirmed/
    /// cancelled rather than a transient view" behavior as `draw_folder_
    /// picker_window`. Two sub-views in one window rather than a second
    /// nested viewport: the plain list (rename in place, remove), or —
    /// while `manager.adding_from` is `Some` — a small embedded folder
    /// browser to pick a new library's root.
    pub(crate) fn draw_sample_library_manager_window(&mut self, ctx: &egui::Context) {
        let Some(manager) = &mut self.sample_library_manager else { return };
        let adding = manager.adding_from.clone();
        let builder = egui::ViewportBuilder::default().with_title("Manage Sample Libraries").with_inner_size([440.0, 400.0]);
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
                        egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                            for (i, lib) in self.sample_libraries.iter_mut().enumerate() {
                                ui.horizontal(|ui| {
                                    if ui.add(egui::TextEdit::singleline(&mut lib.name).desired_width(140.0)).changed() {
                                        renamed = true;
                                    }
                                    // Before the path (not after) so it
                                    // stays visible regardless of how
                                    // long the path itself is — it used
                                    // to sit at the end of the row,
                                    // which could push it out of view
                                    // for a deeply nested folder.
                                    if ui.button("Remove").clicked() {
                                        removed_idx = Some(i);
                                    }
                                    ui.add(egui::Label::new(lib.root.display().to_string()).truncate()).on_hover_text(lib.root.display().to_string());
                                });
                            }
                        });
                        ui.separator();
                        if ui.button("+ Add Library…").clicked() {
                            let start = self.project_dir.clone().or_else(|| std::env::current_dir().ok()).unwrap_or_else(|| PathBuf::from("/"));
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
                        egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                            if let Ok(read_dir) = std::fs::read_dir(dir) {
                                let mut dirs: Vec<PathBuf> = read_dir.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
                                dirs.sort();
                                for d in dirs {
                                    let name = d.file_name().unwrap_or_default().to_string_lossy().to_string();
                                    if ui.selectable_label(false, format!("📁 {name}")).clicked() {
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
            let name = dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| dir.display().to_string());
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
