//! The left navigation panel — Samples/Instruments/Effects/Clips tabs — plus the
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

mod clips_tab;
mod navigation;
mod pickers;
mod plugin_rows;
mod plugin_tabs;
mod sample_libraries;
mod samples_tab;

pub(super) use navigation::{search_active, selectable_row};
pub(crate) use navigation::{BrowserSelection, NavItem};
pub(crate) use pickers::{
    default_sample_browse_dir, draw_file_picker, draw_folder_browser, draw_sample_picker,
    FolderPick,
};
pub(super) use plugin_rows::{begin_plugin_drag, open_url};
pub(crate) use sample_libraries::{
    remap_path, SampleDirCache, SampleLibrary, SAMPLE_LIBRARIES_BUTTON, SAMPLE_LIBRARIES_MENU_ENTRY,
};

use clips_tab::*;
use navigation::*;
use pickers::*;
use plugin_rows::*;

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
/// Instruments/Effects "find a plugin anywhere" section and the Clips tab's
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

/// Whether `path`'s extension is one `symphonia` can decode; this list
/// and the features in `Cargo.toml` must stay in sync. Also the Drum
/// Kit's "Browse for sample" filter.
pub(crate) fn is_supported_audio_file(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()),
        Some(ext) if ["wav", "aiff", "aif", "flac", "mp3", "m4a", "aac", "ogg"].iter().any(|s| ext.eq_ignore_ascii_case(s))
    )
}

/// Test-only: step file selection tests.
#[cfg(test)]
mod step_file_selection_tests;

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
pub(crate) const BROWSER_TAB_LABELS: [&str; 4] = ["Samples", "Instruments", "Effects", "Clips"];

/// The Browser's narrowest width: the tab strip squeezed to one space of padding each side
/// (233 pt measured by `widgets/tabs.rs`, plus 4 pt of margin).
pub(crate) const BROWSER_MIN_WIDTH: f32 = 237.0;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum LeftTab {
    Samples,
    Instruments,
    Effects,
    /// "Clips": anything droppable on a track, grouped by kind.
    Clips,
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
}

impl BrowserFilters {
    pub(super) fn get(&self, tab: LeftTab) -> &str {
        match tab {
            LeftTab::Samples => &self.samples,
            LeftTab::Instruments => &self.instruments,
            LeftTab::Effects => &self.effects,
            LeftTab::Clips => &self.clips,
        }
    }

    pub(super) fn get_mut(&mut self, tab: LeftTab) -> &mut String {
        match tab {
            LeftTab::Samples => &mut self.samples,
            LeftTab::Instruments => &mut self.instruments,
            LeftTab::Effects => &mut self.effects,
            LeftTab::Clips => &mut self.clips,
        }
    }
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

impl SlimphonicApp {
    /// The Browser: Samples/Instruments/Effects/Clips tabs.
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
                if self.left_tab == LeftTab::Samples {
                    ui.strong("Libraries");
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
            LeftTab::Instruments | LeftTab::Effects => false,
        }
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

/// The Instruments and Effects tabs share `draw_plugin_tab`; these drive it
/// through the real Browser.
/// The Effects tab lists "Discovered" plugins under category groups, and
/// flat while a query is typed; the Instruments tab is always flat.
#[cfg(test)]
mod effects_grouping_tests;

#[cfg(test)]
mod instrument_grouping_tests;

#[cfg(test)]
mod from_web_tests;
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
