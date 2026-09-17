//! The left navigation panel — Samples/Insts/Effects/Clips tabs — plus the
//! directory-browsing state and plugin-discovery helpers it's built on.

use std::path::{Path, PathBuf};

use eframe::egui;

use crate::{
    clap_host, ladspa, name_color, settings, truncate_label, AnyPluginInfo, DragPayload,
    SlimphonyApp, LONG_PRESS_SECONDS,
};

/// One row of a folder-plus-items browser's own flattened keyboard-nav
/// `order` — either a folder (drilled into via Enter/Right, same as a
/// click) or one of the real, actionable items underneath it (a plugin
/// today; the Samples tab's own `PathBuf`-only `order` doesn't need this
/// since a folder and a sample file are both already just `PathBuf`s).
/// Generic over the item type so the Insts and Effects tabs (`AnyPluginInfo`)
/// can share it.
#[derive(Clone, PartialEq)]
enum NavItem<T> {
    Dir(PathBuf),
    Item(T),
}

/// Same idea as `NavItem`, for the Clips tab specifically — its
/// flattened keyboard-nav `order` spans three different row shapes (a
/// MIDI library clip id, a `PathBuf` folder/file in MIDI's own "Browse
/// for more", and an Automation library clip id), one plain generic
/// enum not being enough since there are two distinct id spaces
/// (`u64` MIDI ids and `u64` Automation ids happen to share a type, but
/// mean different libraries) as well as the path-based browse rows.
#[derive(Clone, PartialEq)]
enum ClipsNavItem {
    Midi(u64),
    Dir(PathBuf),
    File(PathBuf),
    Automation(u64),
}

/// Up/Down moves `*selected` to the previous/next item in `order` (a
/// tab's own current, top-to-bottom, filtered/ranked navigation
/// sequence, rebuilt fresh every frame) — clamped at each end, never
/// wrapping around. No selection yet (or one that's fallen out of the
/// current `order`, e.g. a filter query narrowed it away) picks the
/// first item on either key. Returns `(enter_pressed, moved)`: `enter_
/// pressed` is whether Enter was pressed this frame, since Enter always
/// means "activate whatever's now selected" (the same action a double-
/// click performs) regardless of whether that selection was just made
/// by this very call — the caller checks this after moving the
/// selection, before deciding what to draw as highlighted. `moved` is
/// whether Up/Down actually changed `*selected` this frame — a row's
/// own draw call happens *before* this function runs (`order` isn't
/// known until every row has pushed onto it), so a caller wanting to
/// scroll the new selection into view can't act on `moved` until the
/// *next* frame; see `SlimphonyApp::browser_scroll_to_selection`'s own
/// doc comment for that one-frame hand-off.
///
/// Generic over every kind of item a Browser tab's own navigable
/// sequence is made of (`PathBuf` for Samples, `AnyPluginInfo` for
/// Insts/Effects, `u64` for Clips' MIDI clip ids) — one keyboard-
/// navigation rule for the whole Browser, not four hand-rolled copies.
///
/// `active` gates the whole thing (`SlimphonyApp::browser_active`'s own
/// doc comment) — `false` returns `(false, false)` without touching
/// `*selected` or even reading the keyboard, same as if this call
/// wasn't made at all. This is what stops a stray Enter (confirming an
/// unrelated rename elsewhere in the app, say) from also activating
/// whatever the Browser still has selected from earlier browsing — this
/// function's own raw `key_pressed` reads were never otherwise scoped
/// to whether the Browser actually had focus.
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

/// The row-highlight fill for a Browser row that's currently selected —
/// the normal theme "selection" tint while the Browser is active
/// (`SlimphonyApp::browser_active`'s own doc comment), a plain neutral
/// grey once the user has clicked/focused elsewhere. The selection
/// itself never goes away either way — only how it reads visually
/// changes, so it's still obvious at a glance where Up/Down will
/// resume from once the user clicks back into the Browser, without it
/// looking like "the thing Enter/a click would act on right now" while
/// it isn't.
fn selected_row_fill(ui: &egui::Ui, active: bool) -> egui::Color32 {
    if active {
        ui.visuals().selection.bg_fill.gamma_multiply(0.5)
    } else {
        ui.visuals().widgets.inactive.bg_fill
    }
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
/// tab's own recursive-search mode (`draw_sample_library_body`), so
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

    /// A single-character query is too broad to be useful (it can match
    /// almost anything) and was making the very first keystroke of a
    /// search feel laggy for a result about to be replaced by the next
    /// keystroke anyway — see `MIN_SEARCH_CHARS`. One character should
    /// behave like an empty query: everything, unranked, no filtering
    /// yet; two should start filtering as usual.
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

    /// Regression guard for a real, reported bug: `active: false` must
    /// be a genuine no-op — not read the keyboard, not touch `selected`
    /// at all — so a stray Enter meant for something else entirely (the
    /// user's own report: confirming a track/MIDI rename) can never
    /// also activate whatever the Browser still remembers as selected
    /// from earlier browsing.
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

    /// Same input, `active: true` — the normal, still-supported case
    /// (this is the exact same key event `inactive_ignores_enter_and_
    /// arrows_and_leaves_selection_untouched` sends), confirming the
    /// `active` gate only suppresses input, never changes what a real
    /// Enter/Down does once the Browser is genuinely the thing being
    /// used.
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
/// own collapsible folder/file tree once at least one exists (see
/// `SlimphonyApp::sample_libraries`) — persisted via `settings::save_
/// sample_libraries` (`name`/`root` only). `expanded` is transient,
/// never persisted: the set of this library's own subfolders (by
/// absolute path, any depth) currently expanded in place — the tree
/// always shows every row from `root` downward; a folder not in this set
/// just has its own children collapsed out of view, same idea as any
/// ordinary file-tree widget. The root itself has no row of its own and
/// is implicitly always "expanded".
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

/// (subdirectories, sample files) directly inside `dir`, sorted — one
/// tree node's worth, not `dir`'s whole subtree. Shared by the Samples
/// tab's own recursive tree renderer and by whatever needs to know a
/// freshly-expanded/collapsed-into folder's own first row.
fn dir_audio_entries(dir: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut dirs = Vec::new();
    let mut wavs = Vec::new();
    if let Ok(read_dir) = std::fs::read_dir(dir) {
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
        Self {
            adding_from: Some(start),
        }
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
    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return;
    };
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
/// kept in sync. `pub(crate)`: also the filter `ui/drumkit_ui.rs`'s own
/// "Load Sample…" dialog reuses, rather than a second, possibly-
/// drifting extension list.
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
    /// "Clips" — anything that can be dropped on a track: MIDI clips
    /// today, grouped under their own "MIDI" heading (see `draw_left_
    /// panel`) since more clip kinds (automation, and later others) are
    /// coming and will each get their own group in this same tab.
    Clips,
}

/// One draggable, selectable plugin row — shared by the Insts/Effects
/// tabs' "Discovered" list and their own "Browse for more" on-disk
/// browser, so both look and behave identically regardless of format or
/// where it came from. Draws a highlight background when `selected`
/// (`selected_row_fill`'s own doc comment on the `active`-gated color).
/// A single click only ever selects (the caller updates its own
/// selection state from `response.clicked()`); double-click is what
/// performs each tab's own action (add a track for an instrument, add
/// to the current chain for an effect) — the one thing that differs
/// between them, so the caller checks `response.double_clicked()`
/// itself rather than this function deciding.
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
    let label = truncate_label(plugin.name(), 24);
    let bg_idx = ui.painter().add(egui::Shape::Noop);
    let response = ui
        .add(
            egui::Label::new(format!("{icon} {label}"))
                .sense(egui::Sense::click_and_drag())
                .selectable(false),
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

/// Draws one plugin-list section (a weak header label, then a
/// scrollable list of rows filtered/ranked by the live search box) —
/// shared by the "Native"/"Discovered" sections on both the
/// Instruments and Effects tabs, which were otherwise near-identical
/// copies of the same loop. Every row drawn is appended to `order`,
/// in the same top-to-bottom sequence the user sees, so Up/Down
/// keyboard nav flows correctly across however many of these sections
/// sit stacked above "Browse for more."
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
        // `draw_empty` decides for itself whether to draw anything at
        // all, header included — an empty "Native" heading sitting
        // above a populated "Discovered" (e.g. on a dev checkout with
        // no bundled plugins built yet) would read as a bug, not as
        // "this section legitimately has zero entries right now," so
        // that section's own closure draws nothing.
        draw_empty(ui);
        return;
    }
    ui.label(egui::RichText::new(header).weak());
    egui::ScrollArea::vertical()
        .id_salt(id_salt)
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

impl SlimphonyApp {
    /// Which configured sample library `path` (a folder or file
    /// currently shown in the Samples tab's tree) lives under — the
    /// longest-matching root, in the unlikely case two libraries' roots
    /// nest. The keyboard-driven expand/collapse actions fire *after*
    /// the whole tree has been drawn, against the flattened cross-
    /// library selection, so they need to look the owning library back
    /// up by path instead of already having it in hand.
    fn sample_library_index_for(&self, path: &Path) -> Option<usize> {
        self.sample_libraries
            .iter()
            .enumerate()
            .filter(|(_, lib)| path.starts_with(&lib.root))
            .max_by_key(|(_, lib)| lib.root.as_os_str().len())
            .map(|(i, _)| i)
    }

    /// "Expands" a folder row in place (its children appear indented
    /// right below it, every other row on screen staying put — see
    /// `SampleLibrary::expanded`) and moves the keyboard selection onto
    /// its own first row (a subfolder if it has one, else its first
    /// sample file) — reached from the keyboard (Enter or Right-arrow on
    /// a selected folder), same as a click. Already-expanded is fine
    /// too: Right/Enter then just moves onto the first child, the same
    /// place Down would also reach — the user's own explicit call, so
    /// diving one level deeper never requires backtracking through
    /// Down first. Leaves the selection untouched if the folder turns
    /// out empty.
    fn expand_sample_dir(&mut self, dir: &Path) {
        let Some(i) = self.sample_library_index_for(dir) else {
            return;
        };
        self.sample_libraries[i].expanded.insert(dir.to_path_buf());
        let (dirs, wavs) = dir_audio_entries(dir);
        if let Some(first) = dirs.into_iter().next().or_else(|| wavs.into_iter().next()) {
            self.browser_selected_sample = Some(first);
        }
    }

    /// "Collapses" one folder — reached from the keyboard (Left-arrow).
    /// `path` is whatever's currently selected: if it's itself an
    /// expanded folder, that folder collapses in place and the selection
    /// stays put (its children just disappear from view). Otherwise
    /// (a sample file, or an already-collapsed folder — neither has
    /// anything of its own left to collapse) the folder it *lives in*
    /// collapses instead, and the selection moves onto that enclosing
    /// folder's own row — the user's own explicit call, so Left always
    /// reads as "step back out to where I came from", never "reset to
    /// the top of the list". A no-op once `path` is already a root-level
    /// row (the library's own root has no row of its own to land on).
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

    /// A configured library's whole tree (search mode: a flat, ranked
    /// list of every matching file anywhere under it instead — folders
    /// are never search results, only the files under them are) or its
    /// real folder/file tree, expand state persisted per library (see
    /// `SampleLibrary::expanded`).
    fn draw_sample_library_body(
        &mut self,
        ui: &mut egui::Ui,
        library_index: usize,
        order: &mut Vec<PathBuf>,
        scroll_to_selection: bool,
    ) {
        let root = self.sample_libraries[library_index].root.clone();
        let searching = search_active(&self.browser_filter);
        egui::ScrollArea::vertical()
            .id_salt(("sample_browser_body", library_index))
            .show(ui, |ui| {
                if searching {
                    // `all_audio_files_under` recurses the whole library
                    // tree — cheap once, but this whole panel redraws every
                    // frame egui repaints, and re-walking the filesystem on
                    // every one of those frames (not just when the query
                    // text actually changes) is what made typing in the
                    // filter box feel sluggish. Cached the same way
                    // `plugin_browser_cache` already caches its own
                    // directory read, keyed on the root being searched —
                    // recomputed only when that root changes, never per-
                    // keystroke or per-frame.
                    if self.sample_search_cache.0 != root {
                        self.sample_search_cache = (root.clone(), all_audio_files_under(&root));
                    }
                    let wavs: Vec<PathBuf> =
                        filter_and_rank(&self.sample_search_cache.1, &self.browser_filter, |p| {
                            p.file_name().and_then(|s| s.to_str()).unwrap_or("")
                        })
                        .into_iter()
                        .cloned()
                        .collect();
                    for wav in &wavs {
                        // Results can come from anywhere under the library
                        // root, so show each one's own subfolder path (not
                        // just the bare filename) to tell apart same-named
                        // files living in different folders.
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
                    // Taken out of `self` for the duration of the (recursive,
                    // `&mut self`) tree walk, then put back — same pattern
                    // the per-library loop above already uses for `current_
                    // dir`, just for a `HashSet` instead of a `PathBuf`.
                    let mut expanded =
                        std::mem::take(&mut self.sample_libraries[library_index].expanded);
                    self.draw_sample_tree_node(
                        ui,
                        &root,
                        0,
                        &mut expanded,
                        order,
                        scroll_to_selection,
                    );
                    self.sample_libraries[library_index].expanded = expanded;
                }
            });
    }

    /// One level of a library's folder tree: `dir`'s own subfolders
    /// (each indented `depth` steps, an expand/collapse arrow ahead of
    /// its name, its own children drawn recursively right below it while
    /// `expanded` — every sibling folder staying exactly where it is,
    /// never replaced by drilling into one of them, unlike the old
    /// single-current-directory drill-down this replaced) followed by
    /// `dir`'s own sample files. Both push onto the same flattened,
    /// top-to-bottom keyboard-nav `order` a folder or file's own row is
    /// drawn in, so Up/Down walks the whole visible tree in one
    /// continuous sequence regardless of how many folders happen to be
    /// expanded right now.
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
        let (dirs, wavs) = dir_audio_entries(dir);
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
                let label = format!("{arrow} 📁 {}", truncate_label(&name, 22));
                let bg_idx = ui.painter().add(egui::Shape::Noop);
                let response = ui.selectable_label(false, label).on_hover_text(&name);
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
            // Keyboard Up/Down (never a click — see `browser_scroll_to_
            // selection`'s own doc comment) pulls the newly-selected row
            // into view, however deep it's nested.
            if is_selected && scroll_to_selection {
                row.inner.scroll_to_me(Some(egui::Align::Center));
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

    /// One sample-file row — shared by the tree (`display`/`hover_text`
    /// are the bare filename, `indent` its tree depth) and search mode
    /// (`display`/`hover_text` are the path relative to the library
    /// root, `indent` always `0.0` — search results aren't nested).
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
                        Ok(()) => self.renaming_sample = None,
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
            let label = format!("🎵 {}", truncate_label(display, 28));
            let is_selected = self.browser_selected_sample.as_deref() == Some(wav);
            let bg_idx = ui.painter().add(egui::Shape::Noop);
            let response = ui
                .add(
                    egui::Label::new(&label)
                        .sense(egui::Sense::click_and_drag())
                        .selectable(false),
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
                // Keyboard Up/Down (never a click — see `browser_scroll_
                // to_selection`'s own doc comment) pulls the newly-
                // selected row into view.
                if scroll_to_selection {
                    response.scroll_to_me(Some(egui::Align::Center));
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

    /// Writes `self.sample_libraries` out to disk (see `settings.rs`) —
    /// called after every add/rename/remove so a restart always sees
    /// the current list. Best-effort: a failure just surfaces as a
    /// status message rather than blocking whatever UI action triggered
    /// it, since (unlike a project save) there's no user work at risk
    /// of being lost.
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

    /// After moving `self.plugin_browser.current_dir` to a freshly-
    /// entered folder, picks what the keyboard selection should land on:
    /// that folder's own first subfolder if it has one, else its first
    /// plugin matching `want_instruments` — refreshing `plugin_browser_
    /// cache` right away (rather than waiting for `draw_plugin_browser`'s
    /// own lazy check next frame) so that plugin is actually known here.
    /// `None` if the folder is empty (of the half this tab cares about).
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
            .show(ui, |ui| {
                for dir in &dirs {
                    order.push(NavItem::Dir(dir.clone()));
                    let name = dir
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_string();
                    let label = format!("📁 {}", truncate_label(&name, 22));
                    let is_selected = selected_dir == Some(dir.as_path());
                    let bg_idx = ui.painter().add(egui::Shape::Noop);
                    let response = ui.selectable_label(false, label).on_hover_text(name);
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

    /// The Midi tab's "browse anywhere on disk for a `.mid`/`.midi` file"
    /// section — same navigable-directory shape as `draw_plugin_browser`,
    /// but importing a file adds it to the shared MIDI library rather
    /// than acting on it directly. Clicking a file imports it (and opens
    /// its piano roll, matching "+ New MIDI"'s own behavior); dragging it
    /// isn't supported here (unlike the library's own rows) since the
    /// import has to happen before there's a `midi_id` to drag. Every
    /// folder/file row drawn is pushed onto `order` (continuing on from
    /// the MIDI library rows already added above) and highlighted
    /// against `selected`, matching `draw_plugin_browser`'s own
    /// contract — the caller reconciles the click into its own combined
    /// selection state via `select`.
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
            .show(ui, |ui| {
                for dir in &dirs {
                    order.push(ClipsNavItem::Dir(dir.clone()));
                    let name = dir
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_string();
                    let label = format!("📁 {}", truncate_label(&name, 22));
                    let is_selected = selected == Some(dir.as_path());
                    let bg_idx = ui.painter().add(egui::Shape::Noop);
                    let response = ui.selectable_label(false, label).on_hover_text(name);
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
                    let label = format!("🎼 {}", truncate_label(&name, 22));
                    let is_selected = selected == Some(file.as_path());
                    let bg_idx = ui.painter().add(egui::Shape::Noop);
                    let response = ui.selectable_label(false, label).on_hover_text(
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

    /// The left panel: Files/Insts/Effects/Midi tabs. A newly (re)opened
    /// piano roll window's own focus is handled separately, via
    /// `MidiClip::focus_until` and `draw_piano_roll_windows`'s own
    /// multi-frame retry — see that field's doc comment for why a single
    /// one-shot request (this function used to return one) isn't
    /// reliable enough on its own.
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
                // One shared filter box for whichever tab is active (see
                // `filter_and_rank`) — grabs keyboard focus the instant a
                // tab is switched to, so the user can just start typing
                // without clicking into it first.
                let tab_just_switched = self.left_tab != self.left_tab_prev;
                self.left_tab_prev = self.left_tab;
                let filter_was_empty = self.browser_filter.is_empty();
                let filter_response = ui.add(egui::TextEdit::singleline(&mut self.browser_filter).hint_text("Filter…").desired_width(f32::INFINITY));
                if tab_just_switched {
                    filter_response.request_focus();
                }
                // A Space as the very first character typed into an empty
                // filter box is dropped rather than entered — nobody
                // starts a search with a leading space — and falls through
                // to the same global Play/Stop shortcut Space is
                // everywhere else in the app (`top_bar.rs`), rather than
                // silently vanishing. `filter_was_empty` (captured before
                // this frame's own `TextEdit` ran) is what tells a
                // deliberate " " search apart from this: only the box's
                // very first keystroke is ever eaten this way, not a space
                // typed into existing text.
                if filter_was_empty && self.browser_filter == " " {
                    self.browser_filter.clear();
                    self.toggle_playback();
                }
                ui.separator();

                match self.left_tab {
                    LeftTab::Samples => {
                        // Consumed here, one frame after `handle_list_
                        // navigation` (below) last set it — see
                        // `browser_scroll_to_selection`'s own doc
                        // comment for why this can't happen the same
                        // frame Up/Down is actually pressed. Threaded
                        // down through the tree walk so whichever row
                        // turns out to be selected this frame can pull
                        // itself into view.
                        let scroll_to_selection = std::mem::take(&mut self.browser_scroll_to_selection);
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
                                    let name = self.sample_libraries[i].name.clone();
                                    egui::CollapsingHeader::new(&name).id_salt(("sample_library", i)).default_open(true).show(ui, |ui| {
                                        self.draw_sample_library_body(ui, i, &mut order, scroll_to_selection);
                                    });
                                }
                            });

                            // Up/Down walk the flattened, top-to-bottom
                            // order across every library section above —
                            // folder rows and sample rows alike, any
                            // number of them expanded at once — previewing
                            // each newly-selected sample as it's landed
                            // on. Enter/Right-arrow on a folder expands it
                            // in place and moves onto its own first row;
                            // Left-arrow collapses whichever folder is now
                            // enclosing the selection (itself, if a folder
                            // is what's selected) and lands on it.
                            //
                            // Space deliberately does **not** play/pause
                            // the selected sample here (it used to) — that
                            // collided with Space's own, more important
                            // job as the main transport's Play/Stop
                            // shortcut (reported directly: pressing Space
                            // while browsing samples should never be
                            // ambiguous with starting/stopping the song).
                            // A sample can still be previewed by clicking
                            // it, or via Up/Down as noted above; Space
                            // here now falls through to `top_bar.rs`'s own
                            // global handler like everywhere else in the
                            // app.
                            let had_selection = self.browser_selected_sample.clone();
                            let (enter_pressed, moved) = handle_list_navigation(ui.ctx(), &order, &mut self.browser_selected_sample, self.browser_active);
                            if moved {
                                self.browser_scroll_to_selection = true;
                            }
                            // Gated on `browser_active` too — same reason
                            // `handle_list_navigation` itself is (see its
                            // own doc comment): a stray Left/Right meant
                            // for something else must not silently expand/
                            // collapse a folder the Browser only still
                            // "remembers" as selected from earlier.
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
                                    // Otherwise this same Enter press stays
                                    // "pending" — the next Enter while the
                                    // Browser is still active would
                                    // silently re-add it — reported
                                    // directly (this is also exactly what
                                    // `browser_active` now guards against
                                    // for an Enter that wasn't even meant
                                    // for the Browser in the first place).
                                    self.browser_selected_sample = None;
                                } else if self.browser_selected_sample != had_selection {
                                    self.preview_sample(&path);
                                }
                                if left_pressed {
                                    self.collapse_sample_dir(&path);
                                }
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
                        // more" sequence (folder rows included), in that
                        // same top-to-bottom order. Enter/Right-arrow on
                        // a folder expands it; Left-arrow collapses
                        // whichever folder "Browse for more" currently
                        // has open.
                        let mut order: Vec<NavItem<AnyPluginInfo>> = Vec::new();
                        let mut select: Option<AnyPluginInfo> = None;
                        let mut select_dir: Option<PathBuf> = None;
                        let mut activate: Option<AnyPluginInfo> = None;

                        // "Native" — every bundled Slimphony* plugin,
                        // instrument or effect, ahead of everything else
                        // discovered — split out of the plain alphabetical
                        // "Discovered" list (where "Slimphony Delay" used
                        // to sort in wherever "S" happened to land amongst
                        // third-party plugins) since our own bundled
                        // plugins are the ones a user reaches for first.
                        // `AnyPluginInfo::name()` is the *raw* descriptor
                        // name (`plugin_row_ui` doesn't strip the prefix
                        // for this list, unlike an already-placed track's
                        // own name), so every bundled plugin's own
                        // `"Slimphony <Name>"` convention is exactly the
                        // filter this needs, no extra bookkeeping.
                        let (native, discovered): (Vec<AnyPluginInfo>, Vec<AnyPluginInfo>) =
                            self.available_plugins.iter().filter(|p| p.is_instrument()).cloned().partition(|p| p.name().starts_with("Slimphony "));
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
                                    // Land on the freshly-entered folder's
                                    // own first row (a subfolder, else its
                                    // first instrument) rather than losing
                                    // the selection outright — empty stays
                                    // empty.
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
                            // Step back out onto the folder just left —
                            // it's one of the new (parent) listing's own
                            // rows — rather than resetting to the top.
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
                            // Otherwise this same Enter press stays
                            // "pending" — the next Enter anywhere in the
                            // app (this list's own key check isn't scoped
                            // to whether the Browser actually has focus)
                            // would silently re-add it — reported
                            // directly.
                            self.browser_selected_instrument = None;
                            self.browser_selected_instrument_dir = None;
                        }
                    }

                    LeftTab::Effects => {
                        let mut order: Vec<NavItem<AnyPluginInfo>> = Vec::new();
                        let mut select: Option<AnyPluginInfo> = None;
                        let mut select_dir: Option<PathBuf> = None;
                        let mut activate: Option<AnyPluginInfo> = None;

                        // "Native"/"Discovered" split — same reasoning as
                        // the Instruments tab's own identical section
                        // above.
                        let (native, discovered): (Vec<AnyPluginInfo>, Vec<AnyPluginInfo>) =
                            self.available_plugins.iter().filter(|p| !p.is_instrument()).cloned().partition(|p| p.name().starts_with("Slimphony "));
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
                            // Otherwise this same Enter press stays
                            // "pending" — the next Enter anywhere in the
                            // app (this list's own key check isn't scoped
                            // to whether the Browser actually has focus)
                            // would silently re-add it — reported
                            // directly.
                            self.browser_selected_effect = None;
                            self.browser_selected_effect_dir = None;
                        }
                    }

                    LeftTab::Clips => {
                        // Grouped by clip type — MIDI first, then
                        // Automation, then a single "Browse for more"
                        // section at the very bottom (MIDI only — there's
                        // no on-disk automation format to browse into).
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
                        // Flattened, top-to-bottom keyboard-nav order for
                        // the *whole* Clips tab — MIDI library rows, then
                        // Automation library rows, then MIDI's own
                        // "Browse for more" folders/files at the very
                        // bottom — so Up/Down (and Enter/Right/Left, see
                        // the combined handling at the bottom of this
                        // arm) walk across every separator in one
                        // continuous sequence, the same way the Insts/
                        // Effects tabs already do for "Discovered" +
                        // "Browse for more".
                        let mut order: Vec<ClipsNavItem> = Vec::new();

                        egui::ScrollArea::vertical().show(ui, |ui| {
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
                                    ui.painter().rect_filled(dot_rect, 2.0, name_color::color_for_name(&name));

                                    let is_selected = self.browser_selected_midi_clip == Some(midi_id);
                                    let bg_idx = ui.painter().add(egui::Shape::Noop);
                                    let response = ui
                                        .add(egui::Label::new(truncate_label(&name, 20)).sense(egui::Sense::click_and_drag()).selectable(false))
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

                        // No "+ New" button here either, same reasoning
                        // as MIDI above — an automation library clip is
                        // always created in the context of a track
                        // (clicking empty automation-lane space, see
                        // `SlimphonyApp::add_automation_clip_at`).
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
                                ui.painter().rect_filled(dot_rect, 2.0, name_color::color_for_name(&name));

                                let is_selected = self.browser_selected_automation_clip == Some(clip_id);
                                let bg_idx = ui.painter().add(egui::Shape::Noop);
                                let response = ui
                                    .add(egui::Label::new(truncate_label(&name, 20)).sense(egui::Sense::click_and_drag()).selectable(false))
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

                        // One combined Up/Down/Enter/Right/Left pass over
                        // the whole flattened `order` built above — MIDI
                        // library rows, then Automation library rows,
                        // then MIDI's own "Browse for more" folders/files
                        // at the very bottom — so the keyboard cursor
                        // crosses every separator in this tab exactly the
                        // way Insts/Effects' "Discovered" -> "Browse for
                        // more" already does.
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
                                    // Otherwise this same Enter press stays
                                    // "pending" — the next Enter anywhere
                                    // in the app (this list's own key
                                    // check isn't scoped to whether the
                                    // Browser actually has focus) would
                                    // silently reopen it again.
                                    self.browser_selected_midi_clip = None;
                                }
                            }
                            Some(ClipsNavItem::Dir(dir)) => {
                                self.browser_selected_midi_browse = Some(dir.clone());
                                self.browser_selected_midi_clip = None;
                                self.browser_selected_automation_clip = None;
                                if enter_pressed || right_pressed {
                                    self.midi_browser.current_dir = dir;
                                    // Land on the freshly-entered folder's
                                    // own first row instead of losing the
                                    // selection outright — empty stays
                                    // empty.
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
                                    // Otherwise this same Enter press stays
                                    // "pending" — the next Enter anywhere
                                    // in the app would silently re-import
                                    // this same file again.
                                    self.browser_selected_midi_browse = None;
                                }
                            }
                            Some(ClipsNavItem::Automation(id)) => {
                                self.browser_selected_automation_clip = Some(id);
                                self.browser_selected_midi_clip = None;
                                self.browser_selected_midi_browse = None;
                                if enter_pressed {
                                    open_automation_id = Some(id);
                                    // Otherwise this same Enter press stays
                                    // "pending" — the next Enter anywhere
                                    // in the app would silently reopen it
                                    // again.
                                    self.browser_selected_automation_clip = None;
                                }
                            }
                            None => {}
                        }
                        if left_pressed {
                            // The only "folder" in this combined list is
                            // MIDI's own "Browse for more" — collapse
                            // whichever directory it currently has open,
                            // same as clicking its own "⬆" button, and
                            // land the selection on the folder just
                            // stepped back out of rather than resetting
                            // to the top.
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
                                clip.show_editor = true;
                            }
                        }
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
        if browser_panel_response.response.contains_pointer()
            && ctx.input(|i| i.pointer.any_click())
        {
            self.loaded_clip = None;
        }

        // `browser_active`'s own doc comment: a click landing inside the
        // Browser (re)activates it, a click anywhere else deactivates
        // it — read by every tab's own row draw (this same frame's own
        // reads reflect *last* frame's click, one frame behind, same as
        // `browser_scroll_to_selection`'s own hand-off; the click that
        // actually matters — e.g. double-clicking a track name to start
        // renaming it — always happens several frames before the Enter
        // that later confirms it, so this lag is never actually visible
        // for the bug this exists to fix).
        if ctx.input(|i| i.pointer.any_click()) {
            self.browser_active = browser_panel_response.response.contains_pointer();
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
                                        // Before the path (not after) so it
                                        // stays visible regardless of how
                                        // long the path itself is — it used
                                        // to sit at the end of the row,
                                        // which could push it out of view
                                        // for a deeply nested folder.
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
