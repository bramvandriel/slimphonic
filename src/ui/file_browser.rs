//! The left navigation panel — Samples/Insts/Effects/Clips tabs — plus the
//! directory-browsing state and plugin-discovery helpers it's built on.

use crate::ui::icons;
use std::path::{Path, PathBuf};

use eframe::egui;

use super::library_dialog::LibraryDialog;
use super::list_click::{list_click, rename_click, ListClick};
use super::tracks::{change_color_menu, ColorMenu, ColorPick, RESET_TO_NAME_COLOR};
use super::widgets::{tab_strip, RenameEvent, TAB_STRIP_HEIGHT};
use crate::app_clips::{ClipColor, ClipLibraries};
use crate::app_web_catalog::WebCatalog;
use crate::midi_generator::GeneratorTemplate;
use crate::plugin_category::PluginCategory;
use crate::plugin_format::{PluginFormat, UnloadablePlugin};
use crate::plugin_key::PluginKey;
use crate::plugin_prefs::HiddenBy;
use crate::{name_color, settings, AnyPluginInfo, ClipRef, DragPayload, SlimphonicApp};

/// A library clip's "Change color" entry, or `None` for a kind drawn in
/// its track's colour (MIDI) and so without one.
fn clip_color_menu(libs: &ClipLibraries<'_>, clip: ClipRef) -> Option<ColorMenu> {
    libs.own_color(clip).map(|(current, overridden)| ColorMenu {
        current,
        overridden,
        reset_label: RESET_TO_NAME_COLOR,
    })
}

/// One row of a folder-plus-items browser's flattened keyboard-nav
/// `order`: a folder or an actionable item. Generic so the Insts and
/// Effects tabs share it.
#[derive(Clone, PartialEq)]
pub(crate) enum NavItem<T> {
    Dir(PathBuf),
    Item(T),
}

/// The Insts or Effects tab's selection: one plugin row, or one folder
/// row of its "Browse for more" section, never both.
pub(crate) type PluginTabSelection = Option<NavItem<AnyPluginInfo>>;

/// Tallest the Samples tab's Project list grows before it scrolls.
const PROJECT_SAMPLES_MAX_HEIGHT: f32 = 140.0;

/// What each Browser tab has selected; a click or Up/Down moves it,
/// double-click or Enter acts.
#[derive(Default)]
pub(crate) struct BrowserSelection {
    pub(crate) sample: Option<PathBuf>,
    pub(crate) instrument: PluginTabSelection,
    pub(crate) effect: PluginTabSelection,
    /// The Clips tab: a MIDI clip, an automation clip, or a row of MIDI's
    /// "Browse for more" section (one at a time).
    pub(crate) midi_clip: Option<u64>,
    pub(crate) automation_clip: Option<u64>,
    pub(crate) midi_browse: Option<PathBuf>,
    /// A `Generators` template row (nothing to open: Enter shows a hint).
    pub(crate) generator_template: Option<GeneratorTemplate>,
    /// One-frame flag after Up/Down moved the sample selection: scroll it
    /// into view. Not set on clicks.
    pub(crate) scroll_to_selection: bool,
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
                        self.status_message = Some("That name (and every auto-numbered variant of it) is already taken — pick something else.".to_string())
                    }
                }
            }
            return;
        }

        ui.horizontal(|ui| {
            let (dot_rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
            let dot_color = placed_clip_color(ui, &self.tracks, |t| t.midi_instances.iter().any(|i| i.midi_id == midi_id));
            // A generator clip's dot is the ▦ glyph in the same colour, in the dot's own
            // slot, so every row's name starts at the same x.
            if generated {
                generated_glyph_in_slot(ui, dot_rect, dot_color);
            } else {
                ui.painter().rect_filled(dot_rect, 2.0, dot_color);
            }
            let label = name.clone();
            let is_selected = self.browser_selection.midi_clip == Some(midi_id);
            let response = selectable_row(ui, is_selected, self.browser_active, |ui| {
                truncating_label(ui, label, egui::Sense::click_and_drag())
                    .on_hover_text(format!("Click: select. Double-click, Enter or a second click: open its editor. Drag onto a track: place an instance. {}: rename. Right-click: rename/clone/delete.", rename_hint()))
            });

            if response.drag_started() {
                self.dragging = Some(DragPayload::MidiFromLibrary(midi_id));
            }
            let click = list_click(ui, egui::Id::new(("midi_clip_row", midi_id)), &response);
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
            response.context_menu(|ui| {
                // not a pill: menu entry
                if ui.button("Clone").clicked() {
                    rows.clone = Some(midi_id);
                    ui.close_menu();
                }
                // not a pill: menu entry
                if ui.button("Rename").clicked() {
                    self.renames.midi_rename.start(midi_id, name.clone());
                    ui.close_menu();
                }
                // not a pill: menu entry
                if ui.button("Delete").clicked() {
                    rows.delete = Some(midi_id);
                    ui.close_menu();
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
                    format!(
                        "{TEMPLATE_HINT}: a new {} clip is made where you drop it.",
                        kind.name()
                    ),
                )
            });
            if response.drag_started() {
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
}

/// Up/Down moves `*selected` through `order` (rebuilt every frame),
/// clamped at the ends; no valid selection picks the first item.
/// Returns `(enter_pressed, moved)`: Enter means "activate the
/// selection" (same as double-click); `moved` can only be acted on next
/// frame, see `BrowserSelection::scroll_to_selection`. `active == false` is a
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

/// The selected-row fill: a subtle grey while the Browser is active, a
/// fainter one once the user clicked elsewhere. The selection itself stays.
pub(crate) fn selected_row_fill(ui: &egui::Ui, active: bool) -> egui::Color32 {
    // A grey just above the panel's (Bram, 2026-10-31: the blue cursor was too loud):
    // the panes' grey with the keyboard, halfway to the panel without it.
    let pane = crate::theme::palette().pane_fill;
    if active {
        pane
    } else {
        ui.visuals().panel_fill.lerp_to_gamma(pane, 0.5)
    }
}

/// A Browser row drawn by `add`, with the selected-row fill behind it
/// while `selected` (`selected_row_fill`'s `active` look while the
/// Browser has the keyboard). The fill is painted under the row,
/// through a placeholder shape, since the row's rect is only known once
/// it's drawn.
pub(super) fn selectable_row(
    ui: &mut egui::Ui,
    selected: bool,
    active: bool,
    add: impl FnOnce(&mut egui::Ui) -> egui::Response,
) -> egui::Response {
    let background = ui.painter().add(egui::Shape::Noop);
    let response = add(ui);
    if selected {
        let fill = selected_row_fill(ui, active);
        ui.painter().set(
            background,
            egui::Shape::rect_filled(response.rect.expand(1.0), 2.0, fill),
        );
    }
    response
}

/// A query only filters from this many characters: a single character
/// matches too broadly and made the first keystroke feel laggy.
const MIN_SEARCH_CHARS: usize = 2;

/// Whether `query` is long enough to filter (see `MIN_SEARCH_CHARS`).
pub(super) fn search_active(query: &str) -> bool {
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
    prefix.sort_by(|a, b| crate::natural_order::natural_cmp(name_of(a), name_of(b)));
    contains.sort_by(|a, b| crate::natural_order::natural_cmp(name_of(a), name_of(b)));
    prefix.into_iter().chain(contains).collect()
}

/// Test-only: filter and rank tests.
#[cfg(test)]
mod filter_and_rank_tests;

/// Test-only: browser filters tests.
#[cfg(test)]
mod browser_filters_tests;

/// Test-only: search skips collapsing header tests.
#[cfg(test)]
mod search_skips_collapsing_header_tests;

/// Test-only: handle list navigation tests.
#[cfg(test)]
mod handle_list_navigation_tests;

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
        crate::natural_order::sort_paths(&mut dirs);
        crate::natural_order::sort_paths(&mut plugins);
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
        crate::natural_order::sort_paths(&mut dirs);
        crate::natural_order::sort_paths(&mut midis);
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
                dirs.push(path);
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

/// Whether `path`'s extension is one `symphonia` can decode; this list
/// and the features in `Cargo.toml` must stay in sync. Also the Drum
/// Kit's "Browse for sample" filter.
pub(crate) fn is_supported_audio_file(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()),
        Some(ext) if ["wav", "aiff", "aif", "flac", "mp3", "m4a", "aac", "ogg"].iter().any(|s| ext.eq_ignore_ascii_case(s))
    )
}

/// The default folder a standalone sample picker (`draw_sample_picker`)
/// should start in: the first configured sample library, else home.
/// Never `assets/drumkits` (kit definitions, which would show as empty
/// here) — the Drum Kit's own "Browse for a Drum Kit…" button, a
/// different picker entirely, is what starts there.
pub(crate) fn default_sample_browse_dir() -> PathBuf {
    settings::load_sample_libraries()
        .into_iter()
        .next()
        .map(|lib| lib.path)
        .filter(|p| p.is_dir())
        .unwrap_or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."))
        })
}

/// A minimal, standalone sample picker: the same configured library
/// roots and format filter as the Samples tab itself (`settings::
/// load_sample_libraries`, `is_supported_audio_file`), walked one
/// directory at a time — driven by purely local state (`current_dir`,
/// the caller's own, first seeded from `default_sample_browse_dir`)
/// rather than `&mut SlimphonicApp`, which the real Samples tab's own
/// tree/search/rename/drag machinery is inseparably tied to and which
/// isn't available from inside a plugin editor's own separate viewport.
/// The Drum Kit's "Browse for sample N" button opens it, so it follows
/// whatever `is_supported_audio_file` supports and whichever sample
/// libraries are actually configured, instead of hand-rolling its own
/// directory walk from a guessed starting folder (the bug this replaced:
/// the old per-pad browser started at the *first* library root with no
/// way to reach any other one). A thin wrapper
/// over `draw_file_picker` — its own two call sites are untouched by
/// that genericization (`plans/20260922.PresetManagement.md` section
/// 4/8 phase 1: the preset browser needs this exact shape too, and this
/// is the one piece of the sample browser cheap enough to genericize
/// directly rather than build a parallel copy of). Returns the file
/// picked this frame, if any.
pub(crate) fn draw_sample_picker(
    ui: &mut egui::Ui,
    current_dir: &mut PathBuf,
    id_salt: impl std::hash::Hash,
) -> Option<PathBuf> {
    let libraries: Vec<(String, PathBuf)> = settings::load_sample_libraries()
        .into_iter()
        .map(|e| (e.name, e.path))
        .collect();
    // `pick_on_double_click: false` (every click picks immediately, same
    // as always) means the selection this tracks is never actually read
    // by anything -- a plain scratch local, not backed by `ui.memory`.
    let mut selected = None;
    draw_file_picker(
        ui,
        current_dir,
        id_salt,
        &libraries,
        is_supported_audio_file,
        icons::SAMPLE,
        "No supported audio files here.",
        false,
        false,
        &mut selected,
    )
}

/// A folder browser's header row: an up-one-directory button and the
/// folder's name (its full path on hover).
fn dir_up_header(ui: &mut egui::Ui, dir: &mut PathBuf) {
    ui.horizontal(|ui| {
        if super::widgets::pill_button(ui, icons::UP_DIR)
            .on_hover_text("Up one directory")
            .clicked()
        {
            if let Some(parent) = dir.parent() {
                *dir = parent.to_path_buf();
            }
        }
        let dir_name = dir
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| dir.display().to_string());
        truncating_label(ui, dir_name, egui::Sense::hover())
            .on_hover_text(dir.display().to_string());
    });
}

/// The generic form `draw_sample_picker` wraps: a named-library-root row,
/// an up-one-directory / current-folder row, then a scrollable folder
/// tree filtered by `is_supported` — every bit of behavior `draw_sample_
/// picker`'s own doc comment describes, minus which libraries/file types
/// it's for. `libraries` is `(name, root)` pairs rather than a named
/// type: the sample and preset library-entry shapes are both already
/// exactly this (`settings::SampleLibraryEntry`, and the equivalent
/// preset type), so a plain tuple avoids a third, redundant shape purely
/// for this one call boundary. `file_icon`/`empty_message` are the only
/// other caller-visible differences (folders always show 📁 regardless
/// of kind). `strip_file_extension`: whether a listed *file*'s own
/// extension is hidden from its displayed name (directories never show
/// one regardless) — `false` for `draw_sample_picker` (a sample's
/// extension, `.wav` vs `.aiff`, is real information), `true` for a
/// per-plugin preset picker (`presets::preset_extension`'s own value is
/// implied by which plugin's browser this is, so showing it on every
/// row is just noise — requested live, "never show the extension, just
/// the file name before the dot, for a clean look"). `pick_on_double_
/// click`: `false` (the Sample picker) keeps a single click picking
/// immediately, as always; `true` (TriadicSynth's own Load dialog, for
/// its metadata preview column) makes a single click only update
/// `selected` (highlighted the same way `plugin_row_ui`/`draw_plugin_
/// list_section` already highlight a selected plugin row), and a
/// double click is what actually picks — so the caller can show a
/// preset's own details before committing to loading it. In that mode
/// Up/Down also move `selected` through the listed files (unless a text
/// field has focus), so a caller that acts on the selection (the preset
/// Load dialog loads it) can be browsed from the keyboard. Returns the
/// file picked (activated) this frame, if any.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_file_picker(
    ui: &mut egui::Ui,
    current_dir: &mut PathBuf,
    id_salt: impl std::hash::Hash,
    libraries: &[(String, PathBuf)],
    is_supported: impl Fn(&Path) -> bool,
    file_icon: &str,
    empty_message: &str,
    strip_file_extension: bool,
    pick_on_double_click: bool,
    selected: &mut Option<PathBuf>,
) -> Option<PathBuf> {
    if !libraries.is_empty() {
        ui.horizontal_wrapped(|ui| {
            for (name, path) in libraries {
                let at_this_library = current_dir == path || current_dir.starts_with(path);
                if ui.selectable_label(at_this_library, name).clicked() {
                    *current_dir = path.clone();
                }
            }
        });
    }
    dir_up_header(ui, current_dir);
    ui.separator();

    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut files: Vec<PathBuf> = Vec::new();
    // A supported entry is a file even when it is a directory on disk (a .vst3 bundle).
    for (entry_path, is_dir) in cached_listing(ui, &id_salt, current_dir).iter() {
        if is_supported(entry_path) {
            files.push(entry_path.clone());
        } else if *is_dir {
            dirs.push(entry_path.clone());
        }
    }
    crate::natural_order::sort_paths(&mut dirs);
    crate::natural_order::sort_paths(&mut files);

    let mut keyboard_moved = false;
    if pick_on_double_click && !files.is_empty() && ui.memory(|m| m.focused().is_none()) {
        let (down, up) = ui.input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown),
                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp),
            )
        });
        if down != up {
            *selected = step_file_selection(&files, selected.as_deref(), down);
            keyboard_moved = true;
        }
    }

    let mut picked = None;
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .id_salt(id_salt)
        .show(ui, |ui| {
            for dir in &dirs {
                let name = dir
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string();
                if truncating_label(
                    ui,
                    format!("{} {name}", icons::FOLDER),
                    egui::Sense::click(),
                )
                .clicked()
                {
                    *current_dir = dir.clone();
                }
            }
            if dirs.is_empty() && files.is_empty() {
                ui.weak(empty_message);
            }
            for file in &files {
                let shown = if strip_file_extension {
                    file.file_stem()
                } else {
                    file.file_name()
                };
                let name = shown.unwrap_or_default().to_string_lossy().to_string();
                let is_selected =
                    pick_on_double_click && selected.as_deref() == Some(file.as_path());
                let response = selectable_row(ui, is_selected, true, |ui| {
                    truncating_label(ui, format!("{file_icon} {name}"), egui::Sense::click())
                });
                if is_selected && keyboard_moved {
                    response.scroll_to_me(None);
                }
                if pick_on_double_click {
                    match list_click(ui, egui::Id::new(("file_picker", file)), &response) {
                        ListClick::Double => picked = Some(file.clone()),
                        ListClick::Single => *selected = Some(file.clone()),
                        ListClick::None => {}
                    }
                } else if response.clicked() {
                    picked = Some(file.clone());
                }
            }
        });
    picked
}

/// How long one folder listing is kept before the folder is read again.
const LISTING_TTL_SECS: f64 = 2.0;

#[derive(Clone)]
struct Listing {
    dir: PathBuf,
    read_at: f64,
    entries: std::sync::Arc<Vec<(PathBuf, bool)>>,
}

/// The entries of `dir` with whether each is a directory, read at most every
/// `LISTING_TTL_SECS` per picker, not on every frame (a read and a stat per entry).
fn cached_listing(
    ui: &egui::Ui,
    id_salt: &impl std::hash::Hash,
    dir: &Path,
) -> std::sync::Arc<Vec<(PathBuf, bool)>> {
    let id = egui::Id::new(("file_picker_listing", id_salt));
    let now = ui.input(|i| i.time);
    if let Some(l) = ui.data(|d| d.get_temp::<Listing>(id)) {
        if l.dir == dir && now - l.read_at < LISTING_TTL_SECS {
            return l.entries;
        }
    }
    let entries: Vec<(PathBuf, bool)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| {
            let path = e.path();
            let is_dir = path.is_dir();
            (path, is_dir)
        })
        .collect();
    let entries = std::sync::Arc::new(entries);
    ui.data_mut(|d| {
        d.insert_temp(
            id,
            Listing {
                dir: dir.to_path_buf(),
                read_at: now,
                entries: entries.clone(),
            },
        )
    });
    entries
}

/// The file one step down (or up) from `selected` in `files`, stopping at
/// either end; the first (or last) when nothing listed is selected.
fn step_file_selection(files: &[PathBuf], selected: Option<&Path>, down: bool) -> Option<PathBuf> {
    let last = files.len().checked_sub(1)?;
    let index = match selected.and_then(|s| files.iter().position(|f| f == s)) {
        Some(i) if down => (i + 1).min(last),
        Some(i) => i.saturating_sub(1),
        None if down => 0,
        None => last,
    };
    Some(files[index].clone())
}

/// Test-only: step file selection tests.
#[cfg(test)]
mod step_file_selection_tests;

/// The outcome of one frame's interaction with [`draw_folder_browser`].
#[derive(Debug)]
pub(crate) enum FolderPick {
    None,
    /// Navigate into (or up out of) a folder; the caller re-draws next
    /// frame with this as the new `dir`.
    BrowseInto(PathBuf),
    /// A pickable folder was clicked: the caller highlights it.
    Select(PathBuf),
    /// The confirm button was clicked (for the highlighted folder if
    /// any, else the one being shown), or a pickable folder was
    /// double-clicked.
    Confirmed(PathBuf),
    Cancel,
}

/// A folder-only browser for picking a directory to use as a new
/// library root: up-one-level, navigate into a subfolder, create a new
/// subfolder, "Use This Folder"/"Cancel". Originally the Samples
/// browser's own "Manage sample libraries" -> "+ Add Library…" flow;
/// factored out here so TriadicSynth's own preset-library "+ Add
/// library…" flow and the New/Open Project folder picker
/// (`top_bar.rs`'s `draw_folder_picker_window`, previously its own
/// third hand-rolled copy) all reuse the exact same widget instead of
/// three near-identical implementations (requested live: "re-use that
/// library browser... make it a generic ui element" — and, once the
/// New/Open picker's own "Create new folder" field surfaced during that
/// merge, "ensure that all browsers will get that button thanks to
/// making things more generic", which is why it's built into this
/// function unconditionally rather than an opt-in flag one caller could
/// forget to pass). Purely a function of `dir` and `new_folder_name` —
/// the caller owns all persisted state (which directory is currently
/// shown, the in-progress new-folder name, whether the picker is even
/// open) and decides what a `Confirmed` pick means.
///
/// `entry_suffix` is the one deliberate escape hatch, for a caller-
/// specific annotation next to a subfolder's own name — the New/Open
/// picker's own "(project)" marker on a folder that already has a
/// `project.json`, which this shared widget has no business knowing
/// about by itself (that's a project-browser concept, not a generic
/// folder-browsing one). Callers with nothing to add just pass `|_| None`.
///
/// `pickable` marks folders that are chosen as a whole rather than
/// browsed into (a project, for Open): like a file in a file dialog, a
/// click highlights one (`Select`, shown via `selected`) and a
/// double-click confirms it. The confirm button acts on `selected` if
/// set, else on `dir`, and is enabled per `confirm_enabled`. Callers
/// that only pick plain folders pass `|_| false`, `None`, `true`.
/// `dismiss_label` names the button beside it that answers `Cancel`
/// ("Cancel" for a picker, "Close" where it closes a whole dialog).
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_folder_browser(
    ui: &mut egui::Ui,
    dir: &Path,
    scroll_id: impl std::hash::Hash,
    new_folder_name: &mut String,
    entry_suffix: impl Fn(&Path) -> Option<String>,
    pickable: impl Fn(&Path) -> bool,
    selected: Option<&Path>,
    confirm_label: &str,
    confirm_enabled: bool,
    dismiss_label: &str,
) -> FolderPick {
    let mut result = FolderPick::None;
    ui.horizontal(|ui| {
        if super::widgets::pill_button(ui, icons::UP_DIR)
            .on_hover_text("Up one directory")
            .clicked()
        {
            if let Some(parent) = dir.parent() {
                result = FolderPick::BrowseInto(parent.to_path_buf());
            }
        }
        ui.add(egui::Label::new(dir.display().to_string()).truncate());
    });
    ui.separator();
    egui::ScrollArea::vertical()
        .id_salt(scroll_id)
        .max_height(220.0)
        .show(ui, |ui| {
            if let Ok(read_dir) = std::fs::read_dir(dir) {
                let mut dirs: Vec<PathBuf> = read_dir
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.is_dir())
                    .collect();
                crate::natural_order::sort_paths(&mut dirs);
                for d in dirs {
                    let name = d
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_string();
                    let label = match entry_suffix(&d) {
                        Some(suffix) => format!("{} {name}  {suffix}", icons::FOLDER),
                        None => format!("{} {name}", icons::FOLDER),
                    };
                    if pickable(&d) {
                        let row = ui.selectable_label(selected == Some(d.as_path()), label);
                        match list_click(ui, egui::Id::new(("folder_browser", &d)), &row) {
                            ListClick::Double => result = FolderPick::Confirmed(d),
                            ListClick::Single => result = FolderPick::Select(d),
                            ListClick::None => {}
                        }
                    } else if ui.selectable_label(false, label).clicked() {
                        result = FolderPick::BrowseInto(d);
                    }
                }
            }
        });
    ui.separator();
    ui.horizontal(|ui| {
        ui.label("New folder:");
        crate::ui::widgets::flat_field(ui, |ui| ui.text_edit_singleline(new_folder_name));
        if crate::ui::widgets::pill_button(ui, "Create").clicked()
            && !new_folder_name.trim().is_empty()
        {
            let new_dir = dir.join(new_folder_name.trim());
            if std::fs::create_dir_all(&new_dir).is_ok() {
                result = FolderPick::BrowseInto(new_dir);
                new_folder_name.clear();
            }
        }
    });
    ui.separator();
    ui.horizontal(|ui| {
        let confirm = crate::ui::widgets::pill_button_enabled(ui, confirm_label, confirm_enabled);
        if confirm.clicked() {
            result = FolderPick::Confirmed(selected.unwrap_or(dir).to_path_buf());
        }
        if crate::ui::widgets::pill_button(ui, dismiss_label).clicked() {
            result = FolderPick::Cancel;
        }
    });
    result
}

/// Whether `path`'s extension is one a format lists here (`FormatSpec::browse_extensions`).
fn is_supported_plugin_file(path: &Path) -> bool {
    PluginFormat::for_browse_file(path).is_some()
}

/// Whether `path`'s extension is a Standard MIDI File format `midi_file`
/// (this project's own hand-rolled SMF reader) can load.
fn is_supported_midi_file(path: &Path) -> bool {
    matches!(path.extension().and_then(|e| e.to_str()), Some(ext) if ext.eq_ignore_ascii_case("mid") || ext.eq_ignore_ascii_case("midi"))
}

/// Every plugin exported by one file, through the `plugins_in_file` of the format its
/// extension names.
fn any_plugins_in_file(path: &Path) -> Vec<AnyPluginInfo> {
    PluginFormat::for_browse_file(path)
        .and_then(|format| (format.spec().plugins_in_file)(path).ok())
        .unwrap_or_default()
}

/// The "Browser" heading, then the tab strip with its top level with the separator line the
/// Tracks pane draws under its own heading. Returns the heading's rect (tests) and the strip.
fn browser_heading_and_tabs(
    ui: &mut egui::Ui,
    selected: usize,
) -> (egui::Rect, super::widgets::TabStrip) {
    // The strip's top is the Tracks pane's separator line, not directly under the heading.
    ui.add_space(super::widgets::MAIN_PANE_HEADER_TOP_PAD);
    let line_offset = super::widgets::main_pane_header_line_offset(ui);
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        let heading = ui.strong("Browser").rect;
        ui.add_space(line_offset);
        let strip = ui
            .horizontal(|ui| {
                tab_strip(
                    ui,
                    &BROWSER_TAB_LABELS,
                    selected,
                    TAB_STRIP_HEIGHT,
                    Some(crate::theme::palette().daw_accent),
                )
            })
            .inner;
        (heading, strip)
    })
    .inner
}

/// Gap from the strip to the Filter box and from the box to the separator line under it
/// (item spacing plus the half separator), the box itself drawing 2 pt inside its allocation:
/// measured 8 pt visible on both sides.
const FILTER_BOX_PADDING: f32 = 6.0;

/// The Filter box with `FILTER_BOX_PADDING` above it (under the tab strip) and the same below,
/// up to the separator line that closes it. Returns the box and the separator.
fn browser_filter_box(ui: &mut egui::Ui, text: &mut String) -> (egui::Response, egui::Response) {
    ui.add_space(FILTER_BOX_PADDING - ui.spacing().item_spacing.y);
    let filter = crate::ui::widgets::flat_field(ui, |ui| {
        ui.add(
            egui::TextEdit::singleline(text)
                .hint_text("Filter…")
                .desired_width(f32::INFINITY),
        )
    });
    let separator = ui.separator();
    (filter, separator)
}

/// The Browser's tab labels, left to right (the order of the tabs array in `draw_file_browser`).
pub(crate) const BROWSER_TAB_LABELS: [&str; 5] = ["Samples", "Insts", "Effects", "Clips", "Web"];

/// The Browser's narrowest width: the tab strip squeezed to one space of padding each side
/// (223 pt measured by `widgets/tabs.rs`, plus 4 pt of margin).
pub(crate) const BROWSER_MIN_WIDTH: f32 = 227.0;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum LeftTab {
    Samples,
    Instruments,
    Effects,
    /// "Clips": anything droppable on a track, grouped by kind.
    Clips,
    /// "Web": the catalogue of installable plugins (`web_tab.rs`).
    Web,
}

/// One filter/search string per Browser tab — a plain, single-key
/// switch to each field, not a `HashMap` (no need for `LeftTab` to be
/// `Hash`, and every tab's slot always exists, so `get`/`get_mut` never
/// need an `Option`). Was a single `browser_filter: String` shared
/// across every tab, which meant switching tabs mid-search carried an
/// unrelated query over (an Instruments search for "synth" landing on
/// the Samples tab, say) — reported live, since a query only ever makes
/// sense in the tab the user typed it into.
#[derive(Default)]
pub(crate) struct BrowserFilters {
    samples: String,
    instruments: String,
    effects: String,
    clips: String,
    web: String,
}

impl BrowserFilters {
    pub(super) fn get(&self, tab: LeftTab) -> &str {
        match tab {
            LeftTab::Samples => &self.samples,
            LeftTab::Instruments => &self.instruments,
            LeftTab::Effects => &self.effects,
            LeftTab::Clips => &self.clips,
            LeftTab::Web => &self.web,
        }
    }

    pub(super) fn get_mut(&mut self, tab: LeftTab) -> &mut String {
        match tab {
            LeftTab::Samples => &mut self.samples,
            LeftTab::Instruments => &mut self.instruments,
            LeftTab::Effects => &mut self.effects,
            LeftTab::Clips => &mut self.clips,
            LeftTab::Web => &mut self.web,
        }
    }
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

/// A width-truncating, non-text-selectable row label whose *only*
/// tooltip is the caller's own `.on_hover_text(...)` — unlike a plain
/// `ui.add(egui::Label::new(text).truncate())`, which shows *two*
/// stacked tooltip boxes on an actually-truncated row: `egui::Label`'s
/// own `Widget::ui` silently calls `response.on_hover_text(galley.
/// text())` whenever the layout elided anything (egui's built-in
/// "reveal what got truncated" behavior), and each `on_hover_text` call
/// gets its own separate floating tooltip `Area` (`egui::Response::
/// on_hover_text`'s own `next_tooltip_id`), so a caller's later, richer
/// `.on_hover_text(...)` stacks a second box under the first rather than
/// replacing it. This was reported live on the Samples tab specifically
/// — but the *code* wasn't actually different there: every row here that
/// pairs `.truncate()` with its own `.on_hover_text(...)` (Samples,
/// Instruments/Effects, and the Clips tab's MIDI/Automation rows) had
/// this exact same latent double-tooltip, and Samples was simply where
/// filenames are long/common enough to elide and surface it first.
/// `egui::Label` gives no way to opt out of its own auto-tooltip in this
/// egui version, so this bypasses `Widget::ui` via the same public
/// `layout_in_ui` it's built from and paints the result itself — the
/// exact `selectable(false)` paint-only path `Label::ui` already takes
/// (every call site this replaces already passes that), just without
/// the extra tooltip call. Not a fit for a row that still wants text
/// selection (`selectable_labels` defaults to `true`, and a few
/// directory-breadcrumb rows elsewhere in this file rely on that
/// default) — this is only for rows that already opted out of it.
pub(crate) fn truncating_label(
    ui: &mut egui::Ui,
    text: impl Into<egui::WidgetText>,
    sense: egui::Sense,
) -> egui::Response {
    let (pos, galley, response) = egui::Label::new(text)
        .sense(sense)
        .selectable(false)
        .truncate()
        .layout_in_ui(ui);
    if ui.is_rect_visible(response.rect) {
        let color = if sense != egui::Sense::hover() {
            ui.style().interact(&response).text_color()
        } else {
            ui.style().visuals.text_color()
        };
        ui.painter().galley(pos, galley, color);
    }
    response
}

/// Opens a plugin's web page in the system browser through egui's own
/// `open_url` (egui-winit's `webbrowser`, already compiled in), so there
/// is no process to spawn here. Only http(s): the URL comes from a
/// foreign descriptor. egui reports a failed launch to the log only.
pub(super) fn open_url(ctx: &egui::Context, url: &str) -> Result<(), String> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err(format!("Not opening {url}: only http(s) links are opened."));
    }
    ctx.open_url(egui::OpenUrl::new_tab(url));
    Ok(())
}

/// Starts the plugin drag (onto a track, the Filters & Effects pane or the track area) when
/// `response` begins one; shared by the Instruments/Effects rows and the Web tab's.
pub(super) fn begin_plugin_drag(
    response: &egui::Response,
    plugin: &AnyPluginInfo,
    dragging: &mut Option<DragPayload>,
) {
    if response.drag_started() {
        *dragging = Some(DragPayload::Plugin(plugin.clone()));
    }
}

/// What a plugin row's right-click menu asked for, applied by `draw_plugin_tab` after the
/// rows are drawn (StyleGuideAndTips section 16: no `&mut self` inside the row closure).
#[derive(Default)]
struct PluginRowActions {
    /// Hide (`true`) or Unhide (`false`) the plugin with this key.
    hide: Option<(PluginKey, bool)>,
    /// The Web catalogue entry whose files a row's Uninstall removes.
    uninstall: Option<String>,
    /// File the plugin with this key under a category, or (`None`) back under its default.
    category: Option<(PluginKey, Option<PluginCategory>)>,
}

/// A bundled "Slim <Name>" plugin: the "Native" section, flat and curated, so its rows have
/// no Category menu. Known by where it is loaded from (`AnyPluginInfo::is_bundled`), never by
/// its name, which any plugin could take.
fn is_native(plugin: &AnyPluginInfo) -> bool {
    plugin.is_bundled()
}

/// What a plugin row reads (the visibility lists, the install records) and where its menu
/// clicks go.
struct PluginRowEnv<'a> {
    catalog: &'a WebCatalog,
    actions: &'a mut PluginRowActions,
    /// Every plugin library a track or chain holds this frame: no Uninstall for those.
    in_use: &'a [PathBuf],
}

/// Whether a Web-installed plugin's files are held by the project: a track's instrument
/// or an effect slot inside the record's files (a VST3 `.so` sits inside its bundle).
fn record_in_use(record: &crate::settings::Record, in_use: &[PathBuf]) -> bool {
    in_use
        .iter()
        .any(|used| record.files.iter().any(|(_, file)| used.starts_with(file)))
}

/// A row's hover text: the plugin's own, and who hid it if someone did.
fn plugin_row_hover(plugin: &AnyPluginInfo, hidden_by: Option<HiddenBy>) -> String {
    match hidden_by {
        Some(by) => format!("{}\n{}", plugin.hover_text(), by.hover_note()),
        None => plugin.hover_text(),
    }
}

/// One draggable, selectable plugin row, shared by "Discovered" and
/// "Browse for more". A click selects (the caller updates its state);
/// the caller classifies the click with `list_click` for the tab's own
/// double-click action. The right-click menu is Hide/Unhide, a Category submenu for a
/// non-bundled instrument, plus Uninstall for a plugin the Web tab installed; the
/// Manual/Website/Support links live in the Web tab's inspector.
fn plugin_row_ui(
    ui: &mut egui::Ui,
    plugin: &AnyPluginInfo,
    selected: bool,
    active: bool,
    dragging: &mut Option<DragPayload>,
    env: &mut PluginRowEnv<'_>,
) -> egui::Response {
    let hidden_by = env.catalog.prefs.hidden_by(plugin);
    let icon = if plugin.is_instrument() {
        icons::INSTRUMENT
    } else {
        icons::EFFECT
    };
    let response = selectable_row(ui, selected, active, |ui| {
        truncating_label(
            ui,
            format!("{icon} {}", plugin.name()),
            egui::Sense::click_and_drag(),
        )
        .on_hover_text(plugin_row_hover(plugin, hidden_by))
    });
    begin_plugin_drag(&response, plugin, dragging);
    response.context_menu(|ui| {
        let hide = hidden_by.is_none();
        // not a pill: menu entry
        if ui.button(if hide { "Hide" } else { "Unhide" }).clicked() {
            env.actions.hide = Some((plugin.key(), hide));
            ui.close_menu();
        }
        if plugin.is_instrument() && !is_native(plugin) {
            category_menu(ui, plugin, env);
        }
        // A plugin the project uses is not offered for removal (Bram, 2026-10-10).
        if let Some(record) = env.catalog.record_for_path(plugin.path()) {
            // not a pill: menu entry
            if !record_in_use(record, env.in_use)
                && ui
                    .button("Uninstall")
                    .on_hover_text(
                        env.catalog
                            .uninstall_note(&record.catalog_id)
                            .unwrap_or_else(|| "Removes the files its download placed".into()),
                    )
                    .clicked()
            {
                env.actions.uninstall = Some(record.catalog_id.clone());
                ui.close_menu();
            }
        }
    });
    response
}

/// What every plugin-list helper below shares: the selection it draws, where it records
/// rows and clicks, and the row environment.
struct PluginListCtx<'a, 'e> {
    selected: Option<&'a AnyPluginInfo>,
    active: bool,
    dragging: &'a mut Option<DragPayload>,
    /// Every drawn row in visual sequence, for keyboard navigation.
    order: &'a mut Vec<NavItem<AnyPluginInfo>>,
    select: &'a mut Option<AnyPluginInfo>,
    activate: &'a mut Option<AnyPluginInfo>,
    env: &'a mut PluginRowEnv<'e>,
}

/// One "Native"/"Discovered" section of a plugin tab.
struct PluginSection<'a> {
    title: &'a str,
    plugins: &'a [AnyPluginInfo],
    /// Listed under collapsible groups (`Grouping`) rather than as one flat list.
    grouped: bool,
}

/// How a tab splits a section into groups: the group labels in listed order, and each
/// plugin's index into them (an index past the end lands in the last group).
struct Grouping<'a> {
    labels: &'a [&'a str],
    group_of: &'a dyn Fn(&AnyPluginInfo) -> usize,
}

/// The Effects tab's groups: each plugin's `effect_group` in `CATEGORY_GROUPS`, "Other" last.
/// Only CLAP descriptors name a category.
fn effect_group_of(plugin: &AnyPluginInfo) -> usize {
    let groups = crate::clap_host::CATEGORY_GROUPS;
    groups
        .iter()
        .position(|g| *g == plugin.effect_group())
        .unwrap_or(groups.len() - 1)
}

/// The rows of one plugin list, each appended to `order` in visual sequence.
fn draw_plugin_rows(
    ui: &mut egui::Ui,
    plugins: Vec<AnyPluginInfo>,
    cx: &mut PluginListCtx<'_, '_>,
) {
    for plugin in plugins {
        cx.order.push(NavItem::Item(plugin.clone()));
        let is_selected = cx.selected == Some(&plugin);
        let response = plugin_row_ui(ui, &plugin, is_selected, cx.active, cx.dragging, cx.env);
        match list_click(ui, egui::Id::new(("plugin_row", &plugin)), &response) {
            ListClick::Double => *cx.activate = Some(plugin),
            ListClick::Single => *cx.select = Some(plugin),
            ListClick::None => {}
        }
    }
}

/// The Category submenu: every category with the current one checked, and "Use default
/// (<label>)" while the user's own choice is set. Recorded, applied after the rows.
fn category_menu(ui: &mut egui::Ui, plugin: &AnyPluginInfo, env: &mut PluginRowEnv<'_>) {
    let prefs = &env.catalog.prefs;
    let current = prefs.category_of(plugin);
    let chosen = prefs.category_override(plugin);
    let default = prefs.default_category_of(plugin);
    ui.menu_button("Category", |ui| {
        for category in PluginCategory::ALL {
            // not a pill: Category submenu entry
            if ui.radio(category == current, category.label()).clicked() {
                env.actions.category = Some((plugin.key(), Some(category)));
                ui.close_menu();
            }
        }
        if chosen.is_some() {
            ui.separator();
            // not a pill: Category submenu entry
            if ui
                .button(format!("Use default ({})", default.label()))
                .clicked()
            {
                env.actions.category = Some((plugin.key(), None));
                ui.close_menu();
            }
        }
    });
}

/// One plugin-list section drawn flat (a header and a filtered, ranked list in its own
/// scroll area): every section of a tab while a query is typed, or when the tab lists
/// nothing. Every row is appended to `order` in visual sequence for keyboard nav.
fn draw_plugin_list_section(
    ui: &mut egui::Ui,
    id_salt: &str,
    section: &PluginSection<'_>,
    filter: &str,
    draw_empty: impl FnOnce(&mut egui::Ui),
    cx: &mut PluginListCtx<'_, '_>,
) {
    let filtered: Vec<AnyPluginInfo> = filter_and_rank(section.plugins, filter, |p| p.name())
        .into_iter()
        .cloned()
        .collect();
    if filtered.is_empty() {
        // `draw_empty` decides whether to draw anything, header included:
        // an empty "Native" heading would read as a bug.
        draw_empty(ui);
        return;
    }
    ui.label(egui::RichText::new(section.title).weak());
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
        .show(ui, |ui| draw_plugin_rows(ui, filtered, cx));
}

/// The "Hidden" section after "Native" and "Discovered": one flat list under a header that
/// is collapsed by default, the hidden plugins and then the files the scan could not load.
/// While a query is typed the header is a plain label instead (a collapsed one would hide
/// matches) and its saved open/closed state is left alone, as the Samples tab does. Draws
/// nothing when nothing matches. The caller supplies the scroll area.
fn draw_hidden_section(
    ui: &mut egui::Ui,
    id_salt: &str,
    hidden: &HiddenRows<'_>,
    filter: &str,
    cx: &mut PluginListCtx<'_, '_>,
) {
    let shown: Vec<AnyPluginInfo> = filter_and_rank(hidden.plugins, filter, |p| p.name())
        .into_iter()
        .cloned()
        .collect();
    let failed = filter_and_rank(hidden.unloadable, filter, |p| &p.name);
    if shown.is_empty() && failed.is_empty() {
        return;
    }
    let rows = |ui: &mut egui::Ui| {
        draw_plugin_rows(ui, shown, cx);
        draw_unloadable_rows(ui, &failed);
    };
    if search_active(filter) {
        ui.label(egui::RichText::new("Hidden").weak());
        rows(ui);
    } else {
        egui::CollapsingHeader::new("Hidden")
            .id_salt((id_salt, "hidden"))
            .default_open(false)
            .show(ui, rows);
    }
}

/// What a tab's "Hidden" section lists.
struct HiddenRows<'a> {
    /// The plugins the user or the Editor hid.
    plugins: &'a [AnyPluginInfo],
    /// The library files the scan could not load (both tabs list them all: whether a file
    /// that failed held instruments or effects is unknown).
    unloadable: &'a [UnloadablePlugin],
}

impl HiddenRows<'_> {
    fn is_empty(&self) -> bool {
        self.plugins.is_empty() && self.unloadable.is_empty()
    }
}

/// A library file the scan could not load: greyed, not selectable, draggable or reachable by
/// keyboard (there is nothing to load), why it failed on hover.
fn draw_unloadable_rows(ui: &mut egui::Ui, unloadable: &[&UnloadablePlugin]) {
    for plugin in unloadable {
        super::widgets::widget_state_scope_why(
            ui,
            super::widgets::WidgetState::Inactive,
            &plugin.hover_text(),
            |ui| {
                truncating_label(
                    ui,
                    format!("{} {}", icons::WARNING, plugin.name),
                    egui::Sense::hover(),
                );
            },
        );
    }
}

/// `plugins` split into `grouping`'s groups in one pass: listed order, empty groups left
/// out, each plugin keeping its place in `plugins` within its group.
fn plugins_by_group<'l>(
    plugins: &[AnyPluginInfo],
    grouping: &Grouping<'l>,
) -> Vec<(&'l str, Vec<AnyPluginInfo>)> {
    let last = grouping.labels.len().saturating_sub(1);
    let mut buckets: Vec<Vec<AnyPluginInfo>> = vec![Vec::new(); grouping.labels.len()];
    for plugin in plugins {
        if let Some(bucket) = buckets.get_mut((grouping.group_of)(plugin).min(last)) {
            bucket.push(plugin.clone());
        }
    }
    grouping
        .labels
        .iter()
        .zip(buckets)
        .filter(|(_, members)| !members.is_empty())
        .map(|(label, members)| (*label, members))
        .collect()
}

/// A tab's "Native" and "Discovered" sections in one scroll area, each either flat or split
/// into collapsible groups (`section.grouped`). A group header's open/closed state is egui's
/// persistent `CollapsingState` under an id salted per tab and section, like a sample
/// library's; a collapsed group draws no rows, so keyboard navigation skips them. The flat
/// "Hidden" section closes the same scroll area.
fn draw_grouped_plugin_sections(
    ui: &mut egui::Ui,
    tab_salt: &str,
    sections: &[PluginSection<'_>],
    grouping: &Grouping<'_>,
    hidden: &HiddenRows<'_>,
    cx: &mut PluginListCtx<'_, '_>,
) {
    egui::ScrollArea::vertical()
        .id_salt(format!("{tab_salt}_scroll"))
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for section in sections {
                if section.plugins.is_empty() {
                    continue;
                }
                ui.label(egui::RichText::new(section.title).weak());
                if !section.grouped {
                    draw_plugin_rows(ui, section.plugins.to_vec(), cx);
                    continue;
                }
                for (group, members) in plugins_by_group(section.plugins, grouping) {
                    egui::CollapsingHeader::new(group)
                        .id_salt(category_header_id(tab_salt, section.title, group))
                        .default_open(true)
                        .show(ui, |ui| draw_plugin_rows(ui, members, cx));
                }
            }
            draw_hidden_section(ui, tab_salt, hidden, "", cx);
        });
}

/// A group header's id salt: per tab, so the Instruments and Effects tabs never share a
/// group's open/closed state.
fn category_header_id<'a>(tab_salt: &'a str, section: &'a str, group: &'a str) -> egui::Id {
    egui::Id::new(("plugin_category", tab_salt, section, group))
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
            self.browser_selection.sample = Some(first);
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
                self.browser_selection.sample = Some(parent.to_path_buf());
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
        // Taken out of `self` for the `&mut self` walk.
        let mut expanded = std::mem::take(&mut self.sample_libraries[library_index].expanded);
        self.draw_sample_folder_body(ui, &root, &mut expanded, order, scroll_to_selection);
        self.sample_libraries[library_index].expanded = expanded;
    }

    /// The body of any library folder, a user's library or an Online libraries service:
    /// its tree with `expanded` open, or the search results under it.
    pub(super) fn draw_sample_folder_body(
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
    fn draw_sample_library_rename(&mut self, ui: &mut egui::Ui, i: usize) {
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

    /// The Insts (`instruments`) or Effects tab: the "Native" and
    /// "Discovered" lists, "Browse for more", and keyboard navigation
    /// across all three. Returns the plugin a double-click or Enter
    /// activated (the selection is then cleared, so the Enter doesn't
    /// stay pending and re-add on the next press); adding it is the
    /// caller's.
    fn draw_plugin_tab(&mut self, ui: &mut egui::Ui, instruments: bool) -> Option<AnyPluginInfo> {
        let mut selection = std::mem::take(if instruments {
            &mut self.browser_selection.instrument
        } else {
            &mut self.browser_selection.effect
        });
        let mut order: Vec<NavItem<AnyPluginInfo>> = Vec::new();
        let mut select: Option<AnyPluginInfo> = None;
        let mut select_dir: Option<PathBuf> = None;
        let mut activate: Option<AnyPluginInfo> = None;
        let selected_item = match &selection {
            Some(NavItem::Item(p)) => Some(p.clone()),
            _ => None,
        };
        let selected_dir = match &selection {
            Some(NavItem::Dir(d)) => Some(d.clone()),
            _ => None,
        };

        // "Native": every bundled "Slim <Name>" plugin ahead of the
        // alphabetical "Discovered" list (`is_native`).
        let (listed, hidden) = self
            .web_catalog
            .prefs
            .partition_hidden(&self.available_plugins);
        let (native, discovered): (Vec<AnyPluginInfo>, Vec<AnyPluginInfo>) = listed
            .iter()
            .filter(|p| p.is_instrument() == instruments)
            .cloned()
            .partition(is_native);
        let hidden: Vec<AnyPluginInfo> = hidden
            .into_iter()
            .map(|(p, _)| p)
            .filter(|p| p.is_instrument() == instruments)
            .collect();
        let mut row_actions = PluginRowActions::default();
        let in_use = self.plugin_paths_in_use();
        let mut env = PluginRowEnv {
            catalog: &self.web_catalog,
            actions: &mut row_actions,
            in_use: &in_use,
        };
        let filter = self.browser_filters.get(self.left_tab).to_string();
        let salt = if instruments { "insts" } else { "effects" };
        // Effects group both sections by CLAP category; instruments group "Discovered" by
        // `PluginCategory` and keep the bundled "Native" ones flat. A query flattens every
        // section (a collapsed group would hide matches), as the Samples tab does.
        let prefs = &self.web_catalog.prefs;
        let instrument_group_of = |p: &AnyPluginInfo| prefs.category_of(p).index();
        let grouping = if instruments {
            Grouping {
                labels: &PluginCategory::LABELS,
                group_of: &instrument_group_of,
            }
        } else {
            Grouping {
                labels: crate::clap_host::CATEGORY_GROUPS,
                group_of: &effect_group_of,
            }
        };
        let sections = [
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
        let mut cx = PluginListCtx {
            selected: selected_item.as_ref(),
            active: self.browser_active,
            dragging: &mut self.dragging,
            order: &mut order,
            select: &mut select,
            activate: &mut activate,
            env: &mut env,
        };
        let hidden = HiddenRows {
            plugins: &hidden,
            unloadable: &self.unloadable_plugins,
        };
        if !search_active(&filter) && !(native.is_empty() && discovered.is_empty()) {
            draw_grouped_plugin_sections(ui, salt, &sections, &grouping, &hidden, &mut cx);
        } else {
            let [native_section, discovered_section] = &sections;
            draw_plugin_list_section(
                ui,
                &format!("{salt}_native_scroll"),
                native_section,
                &filter,
                |_ui| {},
                &mut cx,
            );
            draw_plugin_list_section(
                ui,
                &format!("{salt}_discovered_scroll"),
                discovered_section,
                &filter,
                |ui| {
                    ui.label(egui::RichText::new("Discovered").weak());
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
            if !hidden.is_empty() {
                egui::ScrollArea::vertical()
                    .id_salt(format!("{salt}_hidden_scroll"))
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        draw_hidden_section(ui, salt, &hidden, &filter, &mut cx)
                    });
            }
        }

        // Browse for more is the Effects tab's: the Instruments tab lists what is installed.
        let browse = !instruments;
        if browse {
            ui.separator();
            ui.label(egui::RichText::new("Browse for more").weak());
            self.draw_plugin_browser(
                ui,
                instruments,
                selected_item.as_ref(),
                selected_dir.as_deref(),
                &mut order,
                &mut select,
                &mut select_dir,
                &mut activate,
                &mut row_actions,
            );
        }
        if let Some((key, hide)) = row_actions.hide.take() {
            if let Err(e) = self.web_catalog.prefs.set_hidden(&key, hide) {
                self.status_message = Some(format!("Could not save the plugin visibility: {e}"));
            }
        }
        if let Some((key, category)) = row_actions.category.take() {
            if let Err(e) = self.web_catalog.prefs.set_category(&key, category) {
                self.status_message = Some(format!("Could not save the plugin category: {e}"));
            }
        }
        if let Some(catalog_id) = row_actions.uninstall.take() {
            self.web_uninstall(&catalog_id);
        }
        if let Some(plugin) = select {
            selection = Some(NavItem::Item(plugin));
        }
        if let Some(dir) = select_dir {
            selection = Some(NavItem::Dir(dir));
        }

        let (enter_pressed, _moved) =
            handle_list_navigation(ui.ctx(), &order, &mut selection, self.browser_active);
        let (left_pressed, right_pressed) = if self.browser_active && browse {
            ui.ctx().input(|i| {
                (
                    i.key_pressed(egui::Key::ArrowLeft),
                    i.key_pressed(egui::Key::ArrowRight),
                )
            })
        } else {
            (false, false)
        };
        match selection.clone() {
            Some(NavItem::Dir(dir)) if browse && (enter_pressed || right_pressed) => {
                self.plugin_browser.current_dir = dir;
                // Land on the entered folder's first row.
                selection = self.first_item_in_current_plugin_dir(instruments);
            }
            Some(NavItem::Item(plugin)) if enter_pressed => activate = Some(plugin),
            _ => {}
        }
        if left_pressed {
            // Step back out onto the folder just left.
            let previous_dir = self.plugin_browser.current_dir.clone();
            if let Some(parent) = previous_dir.parent() {
                self.plugin_browser.current_dir = parent.to_path_buf();
                selection = Some(NavItem::Dir(previous_dir));
            }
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
        row_actions: &mut PluginRowActions,
    ) {
        let in_use = self.plugin_paths_in_use();
        dir_up_header(ui, &mut self.plugin_browser.current_dir);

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
            filter_and_rank(&matching, self.browser_filters.get(self.left_tab), |p| {
                p.name()
            })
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
                    let label = format!("{} {name}", icons::FOLDER);
                    let is_selected = selected_dir == Some(dir.as_path());
                    let response = selectable_row(ui, is_selected, self.browser_active, |ui| {
                        truncating_label(ui, label, egui::Sense::click()).on_hover_text(name)
                    });
                    if response.clicked() {
                        self.plugin_browser.current_dir = dir.clone();
                        *select_dir = Some(dir.clone());
                    }
                }
                if matching.is_empty() && dirs.is_empty() {
                    ui.weak("Nothing here.");
                }
                let mut env = PluginRowEnv {
                    catalog: &self.web_catalog,
                    actions: row_actions,
                    in_use: &in_use,
                };
                for plugin in matching {
                    order.push(NavItem::Item(plugin.clone()));
                    let is_selected = selected == Some(&plugin);
                    let response = plugin_row_ui(
                        ui,
                        &plugin,
                        is_selected,
                        self.browser_active,
                        &mut self.dragging,
                        &mut env,
                    );
                    match list_click(ui, egui::Id::new(("plugin_folder_row", &plugin)), &response) {
                        ListClick::Double => *activate = Some(plugin),
                        ListClick::Single => *select = Some(plugin),
                        ListClick::None => {}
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
                    let label = format!("{} {name}", icons::FOLDER);
                    let is_selected = selected == Some(dir.as_path());
                    let response = selectable_row(ui, is_selected, self.browser_active, |ui| {
                        truncating_label(ui, label, egui::Sense::click()).on_hover_text(name)
                    });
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
                    let label = format!("{} {name}", icons::MIDI_FILE);
                    let is_selected = selected == Some(file.as_path());
                    let response = selectable_row(ui, is_selected, self.browser_active, |ui| {
                        truncating_label(ui, label, egui::Sense::click_and_drag()).on_hover_text(
                            "Click to import into the MIDI library and open its piano roll. \
                             Drag onto an Instrument or Group lane: import it and place it there.",
                        )
                    });
                    if response.drag_started() {
                        self.dragging = Some(DragPayload::MidiFile(file.clone()));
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
            .width_range(BROWSER_MIN_WIDTH..=400.0)
            .frame(side_panel_frame)
            .show(ctx, |ui| {
                let tabs = [
                    LeftTab::Samples,
                    LeftTab::Instruments,
                    LeftTab::Effects,
                    LeftTab::Clips,
                    LeftTab::Web,
                ];
                let selected = tabs.iter().position(|t| *t == self.left_tab).unwrap_or(0);
                let (_, strip) = browser_heading_and_tabs(ui, selected);
                strip.responses[0].clone().context_menu(|ui| {
                    // not a pill: menu entry
                    if ui.button(SAMPLE_LIBRARIES_MENU_ENTRY).clicked() {
                        self.open_sample_libraries_managing();
                        ui.close_menu();
                    }
                });
                if let Some(i) = strip.clicked {
                    self.left_tab = tabs[i];
                }
                // Its own filter box per tab (`BrowserFilters`), focused the
                // instant a tab is switched.
                let tab_just_switched = self.left_tab != self.left_tab_prev;
                self.left_tab_prev = self.left_tab;
                // The Samples tab's Project rows sit above its filter box:
                // the filter is for the libraries browser below, not this
                // short list.
                if self.left_tab == LeftTab::Samples {
                    self.draw_project_samples(ui);
                }
                let active_filter = self.browser_filters.get_mut(self.left_tab);
                let filter_was_empty = active_filter.is_empty();
                let (filter_response, _) = browser_filter_box(ui, active_filter);
                if tab_just_switched {
                    filter_response.request_focus();
                }
                // A leading Space in an empty filter box is dropped and falls
                // through to the global Play/Stop; only the very first keystroke.
                if filter_was_empty && self.browser_filters.get(self.left_tab) == " " {
                    self.browser_filters.get_mut(self.left_tab).clear();
                    self.toggle_playback();
                }

                match self.left_tab {
                    LeftTab::Samples => self.draw_samples_tab(ui),

                    LeftTab::Instruments => self.draw_instruments_tab(ui),

                    LeftTab::Effects => self.draw_effects_tab(ui),

                    LeftTab::Clips => self.draw_clips_tab(ui),

                    LeftTab::Web => super::web_tab::draw_web_tab(ui, self),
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

    /// The Samples tab below its Project section and filter box (both drawn by
    /// `draw_file_browser`): every configured library as a collapsible tree (a plain
    /// heading while searching), keyboard navigation with previews, and the
    /// "Add sample libraries" button.
    fn draw_samples_tab(&mut self, ui: &mut egui::Ui) {
        // Consumed one frame after `handle_list_navigation` set
        // it; see `BrowserSelection::scroll_to_selection`.
        let scroll_to_selection = std::mem::take(&mut self.browser_selection.scroll_to_selection);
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
                    if crate::ui::widgets::pill_button(ui, SAMPLE_LIBRARIES_BUTTON).clicked() {
                        self.open_sample_libraries_adding();
                    }
                });
                ui.add_space(4.0);
            });

        egui::CentralPanel::default()
            .frame(egui::Frame::none())
            .show_inside(ui, |ui| {
                if self.sample_libraries.is_empty() && self.online().recipes.is_empty() {
                    // An empty Samples tab shows only the button.
                    return;
                }

                if let Some(dir) = self.save.project_dir.clone() {
                    ui.add(egui::Label::new(dir.display().to_string()).truncate())
                        .on_hover_text(dir.display().to_string());
                    let label = format!("{} Clean Up Unused WAVs", icons::BROOM_SLOT);
                    let size = egui::vec2(
                        super::widgets::pill_width(ui, &label),
                        ui.spacing().interact_size.y,
                    );
                    let em = ui.text_style_height(&egui::TextStyle::Button);
                    let accent = crate::theme::palette().daw_accent;
                    let clean_up = super::widgets::pill_painted(
                        ui,
                        size,
                        false,
                        accent,
                        true,
                        |p, rect, color| {
                            let font = egui::FontId::proportional(crate::UI_FONT_SIZE);
                            let galley = p.layout_no_wrap(label.clone(), font, color);
                            let at = egui::Align2::CENTER_CENTER
                                .anchor_size(rect.center(), galley.size());
                            // The broom goes over the em space the label starts with.
                            let slot = egui::Rect::from_min_size(
                                egui::pos2(at.min.x, rect.center().y - em / 2.0),
                                egui::vec2(em, em),
                            );
                            p.galley(at.min, galley, color);
                            icons::paint_broom(p, slot, icons::line_art_stroke(em, color));
                        },
                    );
                    if clean_up
                        .on_hover_text("Deletes samples/ files no track references anymore")
                        .clicked()
                    {
                        let removed = self.cleanup_unused_samples();
                        self.sample_dir_cache.clear();
                        self.preview_decoder.clear();
                        self.status_message =
                            Some(format!("Removed {removed} unused sample file(s)."));
                    }
                    ui.separator();
                }

                let mut order: Vec<PathBuf> = Vec::new();
                // The one scrollbar for every library. Not animated: a
                // keyboard step should land instantly, not slide.
                // `auto_shrink([false, true])`: see the sibling
                // comment on the Insts/Effects list's own
                // `ScrollArea` for why this matters.
                // While a query is active, each library's
                // `CollapsingHeader` is skipped, not forced open: its
                // body never runs while collapsed, so a collapsed
                // library would drop out of the results, and forcing
                // it open would overwrite its remembered state. Skipped,
                // that state is untouched and back once the query
                // clears (sub-folders work the same way, see
                // `draw_sample_library_body`).
                let searching = search_active(self.browser_filters.get(self.left_tab));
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
                            let header = if self.renames.sample_library_rename.is(&root) {
                                self.draw_sample_library_rename(ui, i);
                                // The body stays as it was, open or not.
                                let open = searching
                                    || egui::collapsing_header::CollapsingState::load(
                                        ui.ctx(),
                                        header_id,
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
                                let header = ui.add(
                                    egui::Label::new(egui::RichText::new(&name).strong())
                                        .sense(egui::Sense::click()),
                                );
                                self.draw_sample_library_body(
                                    ui,
                                    i,
                                    &mut order,
                                    scroll_to_selection,
                                );
                                Some(header)
                            } else {
                                let shown = egui::CollapsingHeader::new(&name)
                                    .id_salt(("sample_library", i))
                                    .default_open(true)
                                    .show(ui, |ui| {
                                        self.draw_sample_library_body(
                                            ui,
                                            i,
                                            &mut order,
                                            scroll_to_selection,
                                        );
                                    });
                                Some(shown.header_response)
                            };
                            // A library's name is its display name, as in
                            // the Manage dialog; the folder keeps its own.
                            if let Some(header) = header {
                                let header = header.on_hover_text(format!(
                                    "{}\n\n{} or right-click: rename this library.",
                                    root.display(),
                                    rename_hint()
                                ));
                                header.context_menu(|ui| {
                                    // not a pill: menu entry
                                    if ui.button("Rename").clicked() {
                                        self.renames
                                            .sample_library_rename
                                            .start(root.clone(), name.clone());
                                        ui.close_menu();
                                    }
                                });
                                if rename_click(ui, ListClick::of(&header), &header) {
                                    self.renames
                                        .sample_library_rename
                                        .start(root.clone(), name.clone());
                                }
                            }
                        }
                    });

                // Up/Down walk the flattened order across every
                // library, previewing each sample; Enter/Right expands
                // a folder, Left collapses. Space deliberately does not
                // preview: it's the transport's Play/Stop.
                let had_selection = self.browser_selection.sample.clone();
                let (enter_pressed, moved) = handle_list_navigation(
                    ui.ctx(),
                    &order,
                    &mut self.browser_selection.sample,
                    self.browser_active,
                );
                if moved {
                    self.browser_selection.scroll_to_selection = true;
                }
                // Gated on `browser_active` like `handle_list_navigation`.
                let (left_pressed, right_pressed) = if self.browser_active {
                    ui.ctx().input(|i| {
                        (
                            i.key_pressed(egui::Key::ArrowLeft),
                            i.key_pressed(egui::Key::ArrowRight),
                        )
                    })
                } else {
                    (false, false)
                };
                if let Some(path) = self.browser_selection.sample.clone() {
                    if path.is_dir() {
                        if enter_pressed || right_pressed {
                            self.expand_sample_dir(&path);
                        }
                    } else if enter_pressed {
                        self.add_instrument_track_with_sample(&path);
                        // Otherwise the Enter stays pending and would
                        // re-add on the next press.
                        self.browser_selection.sample = None;
                    } else if self.browser_selection.sample != had_selection {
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
                        self.browser_selection.sample.as_deref(),
                        |p| !self.sample_dir_cache.is_folder_row(p),
                    );
                    self.preview_decoder.set_window(window, sample_rate);
                }
            });
    }

    /// The Insts tab: `draw_plugin_tab` for instruments; activating one adds
    /// a track with it.
    fn draw_instruments_tab(&mut self, ui: &mut egui::Ui) {
        // Instruments only (Bus/Sample quick-adds live in the
        // track menus). A click selects; double-click or Enter adds
        // a track. Up/Down walk "Discovered" + "Browse for more".
        if let Some(plugin) = self.draw_plugin_tab(ui, true) {
            if plugin.is_instrument() {
                self.add_track_with_plugin(&plugin.source(), plugin.name());
            }
        }
    }

    /// The Effects tab: `draw_plugin_tab` for effects; activating one adds it
    /// to the current chain.
    fn draw_effects_tab(&mut self, ui: &mut egui::Ui) {
        if let Some(plugin) = self.draw_plugin_tab(ui, false) {
            self.add_effect_to_current_chain(&plugin);
        }
    }

    /// The Clips tab: the MIDI and Automation libraries, then MIDI's "Browse
    /// for more", with one keyboard pass over all of them. The project's
    /// sample clips live on the Samples tab, next to the files they came from.
    fn draw_clips_tab(&mut self, ui: &mut egui::Ui) {
        // Grouped: MIDI (configured Schrittmacher clips too, marked with the ▦
        // glyph), Generators (the templates), Automation, then "Browse for more"
        // (MIDI only).
        ui.strong("MIDI");

        // No "+ New MIDI" here: MIDI is created in the context of
        // a track.
        let filter = self.browser_filters.get(self.left_tab).to_string();
        let mut library_entries: Vec<(u64, String)> = self
            .midi_library
            .iter()
            .map(|c| (c.id, c.name.clone()))
            .collect();
        library_entries.sort_by(|(_, a), (_, b)| crate::natural_order::natural_cmp(a, b));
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
        // comment on the Insts/Effects list's own
        // `ScrollArea` for why this matters.
        egui::ScrollArea::vertical()
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for midi_id in sorted_ids {
                    order.push(ClipsNavItem::Midi(midi_id));
                    self.draw_midi_clip_row(ui, midi_id, &mut rows);
                }
            });

        ui.add_space(8.0);
        ui.separator();
        ui.strong("Generators");
        // A template is never filtered out: it is the only way to make a first clip.
        for kind in GeneratorTemplate::ALL {
            order.push(ClipsNavItem::GeneratorTemplate(kind));
            self.draw_generator_template_row(ui, kind);
        }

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
        ui.strong("Automation");

        // No "+ New" here either; created from a track's lane.
        let mut automation_entries: Vec<(u64, String)> = self
            .automation_library
            .iter()
            .map(|c| (c.id, c.name.clone()))
            .collect();
        automation_entries.sort_by(|(_, a), (_, b)| crate::natural_order::natural_cmp(a, b));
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
        // A "Change color" pick on a sample or automation
        // clip, applied once the rows are drawn.
        let mut color_pick: Option<(ClipRef, ColorPick)> = None;

        for clip_id in sorted_automation_ids {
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
                            self.status_message = Some("That name (and every auto-numbered variant of it) is already taken — pick something else.".to_string())
                        }
                    }
                }
                continue;
            }

            ui.horizontal(|ui| {
                let (dot_rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                // An Automation clip keeps its own name-derived
                // color (its placed instances are drawn in it too),
                // unlike a MIDI clip, which takes its track's.
                let dot_color = self
                    .automation_library
                    .iter()
                    .find(|c| c.id == clip_id)
                    .map(ClipColor::color)
                    .unwrap_or_else(|| name_color::color_for_name(&name));
                // A generated clip's dot is the ▦ glyph, as a generated MIDI clip's.
                if self.automation_clip_is_generated(clip_id) {
                    generated_glyph_in_slot(ui, dot_rect, dot_color);
                } else {
                    ui.painter().rect_filled(dot_rect, 2.0, dot_color);
                }

                let is_selected = self.browser_selection.automation_clip == Some(clip_id);
                let response = selectable_row(ui, is_selected, self.browser_active, |ui| {
                    truncating_label(ui, &name, egui::Sense::click_and_drag())
                        .on_hover_text(format!("Click: select. Double-click, Enter or a second click: open its curve editor. Drag onto an Automation track: place an instance. Right-click: change color, rename, delete. {}: rename.", rename_hint()))
                });

                if response.drag_started() {
                    self.dragging = Some(DragPayload::AutomationFromLibrary(clip_id));
                }
                let click = list_click(ui, egui::Id::new(("automation_clip_row", clip_id)), &response);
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
                let color_menu = clip_color_menu(&self.clip_libraries(), ClipRef::Automation(clip_id));
                response.context_menu(|ui| {
                    if let Some(menu) = color_menu {
                        if let Some(pick) = change_color_menu(ui, menu) {
                            color_pick = Some((ClipRef::Automation(clip_id), pick));
                        }
                        ui.separator();
                    }
                    // not a pill: menu entry
                    if ui.button("Rename").clicked() {
                        self.renames.automation_rename.start(clip_id, name.clone());
                        ui.close_menu();
                    }
                    // not a pill: menu entry
                    if ui.button("Delete").clicked() {
                        delete_automation_id = Some(clip_id);
                        ui.close_menu();
                    }
                });

            });
        }

        ui.add_space(8.0);
        ui.separator();
        ui.label(egui::RichText::new("Browse for more").weak());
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
        let (enter_pressed, _moved) =
            handle_list_navigation(ui.ctx(), &order, &mut combined, self.browser_active);
        let (left_pressed, right_pressed) = if self.browser_active {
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
                    if let Err(e) = self.import_midi_file(&file) {
                        self.status_message = Some(e);
                    }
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
                    self.status_message = Some(TEMPLATE_HINT.to_string());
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

    /// The Samples tab's "Project" section, above the filter box: every
    /// sample clip in the project's library, in its own colour, unfiltered
    /// (the filter is for the libraries below). The one place a sample
    /// clip's own menu lives (a right-click on a placement removes that
    /// placement), so "Change color" and "Rename" act on the library clip
    /// and every placement follows. Dragging a row places it like a
    /// library file. Scrolls past a fixed height so a big project can't
    /// push the libraries off the pane.
    fn draw_project_samples(&mut self, ui: &mut egui::Ui) {
        ui.strong("Project");
        let mut color_pick: Option<(ClipRef, ColorPick)> = None;
        if self.sample_library.is_empty() {
            ui.weak("no project samples yet");
        } else {
            egui::ScrollArea::vertical()
                .id_salt("project_samples")
                .max_height(PROJECT_SAMPLES_MAX_HEIGHT)
                .auto_shrink([false, true])
                .show(ui, |ui| self.draw_sample_clip_rows(ui, &mut color_pick));
        }
        if let Some((clip, pick)) = color_pick {
            self.set_clip_color(clip, pick.as_override());
        }
        ui.add_space(4.0);
    }

    /// The rows of `draw_project_samples`.
    fn draw_sample_clip_rows(
        &mut self,
        ui: &mut egui::Ui,
        color_pick: &mut Option<(ClipRef, ColorPick)>,
    ) {
        let mut entries: Vec<(u64, String)> = self
            .sample_library
            .iter()
            .map(|c| (c.id, c.name.clone()))
            .collect();
        entries.sort_by(|(_, a), (_, b)| crate::natural_order::natural_cmp(a, b));
        for (sample_id, _) in entries {
            let Some(clip) = self.sample_library.iter().find(|c| c.id == sample_id) else {
                continue;
            };
            let (name, path, dot_color) = (clip.name.clone(), clip.path.clone(), clip.color());
            let clip_ref = ClipRef::Sample(sample_id);
            let color_menu = clip_color_menu(&self.clip_libraries(), clip_ref);
            ui.horizontal(|ui| {
                let (dot_rect, _) =
                    ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                ui.painter().rect_filled(dot_rect, 2.0, dot_color);
                // Selected and previewed on a click, as a library file is.
                let is_selected = self.browser_selection.sample.as_deref() == Some(path.as_path());
                let response = selectable_row(ui, is_selected, self.browser_active, |ui| {
                    truncating_label(ui, &name, egui::Sense::click_and_drag()).on_hover_text(
                        format!(
                            "Click: select and preview. Drag onto a track: place it. \
                             Right-click: change color, rename. {}: rename.",
                            rename_hint()
                        ),
                    )
                });
                if response.drag_started() {
                    self.dragging = Some(DragPayload::Wav(path.clone()));
                    self.stop_sample_preview();
                }
                response.context_menu(|ui| {
                    if let Some(menu) = color_menu {
                        if let Some(pick) = change_color_menu(ui, menu) {
                            *color_pick = Some((clip_ref, pick));
                        }
                        ui.separator();
                    }
                    // not a pill: menu entry
                    if ui.button("Rename").clicked() {
                        // The same floating dialog as a placement's rename,
                        // above this row.
                        self.start_clip_rename(clip_ref, name.clone(), Some(response.rect));
                        ui.close_menu();
                    }
                });
                let click = list_click(
                    ui,
                    egui::Id::new(("project_sample_row", sample_id)),
                    &response,
                );
                if rename_click(ui, click, &response) {
                    self.start_clip_rename(clip_ref, name.clone(), Some(response.rect));
                } else if click.is_single() {
                    self.browser_selection.sample = Some(path.clone());
                    self.preview_sample(&path);
                }
            });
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
        let (edits, close) = super::library_dialog::show_window(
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
        edits: Vec<super::library_dialog::LibraryEdit>,
    ) {
        use super::library_dialog::LibraryEdit;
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
    fn open_sample_libraries_adding(&mut self) {
        self.sample_library_manager = Some(LibraryDialog::new_adding(self.library_dialog_start()));
    }

    /// The Samples tab's right-click entry: the dialog on its Manage tab.
    fn open_sample_libraries_managing(&mut self) {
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

/// Test-only: truncating label tests.
#[cfg(test)]
mod truncating_label_tests;

/// Test-only: folder browser pick tests.
#[cfg(test)]
mod folder_browser_pick_tests;

/// Test-only: clip context menu tests.
#[cfg(test)]
mod clip_context_menu_tests;

/// The Insts and Effects tabs share `draw_plugin_tab`; these drive it
/// through the real Browser.
/// The Effects tab lists "Discovered" plugins under category groups, and
/// flat while a query is typed; the Instruments tab is always flat.
#[cfg(test)]
mod effects_grouping_tests;

#[cfg(test)]
mod instrument_grouping_tests;

/// Test-only: plugin tab tests.
#[cfg(test)]
mod plugin_tab_tests;

/// The scheme's rename gesture for hover texts ("Shift+click, F2 or Ctrl+R").
fn rename_hint() -> String {
    crate::controls::current().describe(crate::controls::Intention::Rename)
}

/// One rename rule in the Browser: the scheme's rename click (Shift+click by
/// default), F2 and Ctrl/Cmd+R rename; folders rename on disk with every
/// reference.
#[cfg(test)]
mod rename_tests;

/// The Samples tab's Project section and its place above the filter box.
#[cfg(test)]
mod project_section_tests;

/// Test-only: heading tests.
#[cfg(test)]
mod heading_tests;

/// Plugin visibility tiers in the real Browser: the Hidden header, the row menu, and
/// "Browse for more" on the Effects tab only.
#[cfg(test)]
mod plugin_visibility_tests;

/// Test-only: library dialog tests.
#[cfg(test)]
mod library_dialog_tests;
