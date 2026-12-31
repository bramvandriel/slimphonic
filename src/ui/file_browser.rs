//! The left navigation panel — Samples/Instruments/Effects/Clips tabs — plus the
//! directory-browsing state and plugin-discovery helpers it's built on.

use crate::file_kind::FileKind;
use crate::texts;
use crate::ui::icons;
use crate::ui::widgets::MenuUntilClosedExt;
use std::path::{Path, PathBuf};

use eframe::egui;

use super::library_dialog::LibraryDialog;
use super::list_click::{list_click, rename_click, ListClick};
use super::widgets::{tab_strip_styled, RenameEvent, TabStyle, BRIGHT_LABEL, TAB_STRIP_HEIGHT};
use crate::app_web_catalog::WebCatalog;
use crate::midi_generator::GeneratorTemplate;
use crate::plugin_category::{EffectGroup, PluginCategory};
use crate::plugin_format::UnloadablePlugin;
use crate::plugin_key::PluginKey;
use crate::plugin_prefs::HiddenBy;
use crate::{settings, AnyPluginInfo, ClipRef, DragPayload, SlimphonicApp};

mod clips_tab;
mod navigation;
mod pickers;
mod plugin_rows;
mod plugin_tabs;
mod sample_libraries;
mod sample_search;
mod samples_tab;
mod sound_fonts;

pub(super) use clips_tab::placed_clip_color;
use clips_tab::*;
use navigation::*;
pub(super) use navigation::{search_active, selectable_row, TreeNav};
pub(crate) use navigation::{BrowserKeys, BrowserSelection, NavItem, NavRow};
use pickers::*;
pub(crate) use pickers::{
    cached_listing, default_sample_browse_dir, dir_up_header, draw_confirm_row, draw_file_picker,
    draw_folder_browser, draw_folder_list, draw_sample_picker, forget_dir_entries,
    forget_new_folder_dialog, is_drive_list, FolderPick,
};
use plugin_rows::*;
pub(super) use plugin_rows::{
    begin_plugin_drag, draw_plugin_type_menu, forget_type_menu_selection, open_url,
};
pub(super) use sample_libraries::register_heading;
pub(crate) use sample_libraries::{
    queue_sample_library_edits, remap_path, SampleDirCache, SampleLibrary, SAMPLE_LIBRARIES_BUTTON,
    SAMPLE_LIBRARIES_MENU_ENTRY,
};
pub(crate) use sample_search::{sound_fonts_under, FileTest, SampleSearch, SearchResult};
pub(crate) use sound_fonts::{
    first_preset, fragment_reason, is_drum, read_sound_font, sf2_presets, top_reaching,
};

/// Browses the real filesystem from the launch directory, for the Clips tab's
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

    /// (subdirectories, MIDI files) in the current directory, sorted.
    fn midi_entries(&self) -> (Vec<PathBuf>, Vec<PathBuf>) {
        let mut dirs = Vec::new();
        let mut midis = Vec::new();
        for (path, is_dir) in browse_entries(&self.current_dir) {
            if is_dir {
                dirs.push(path);
            } else if FileKind::Midi.is(&path) {
                midis.push(path);
            }
        }
        crate::natural_order::sort_paths(&mut dirs);
        crate::natural_order::sort_paths(&mut midis);
        (dirs, midis)
    }
}

/// Whether a Browser row's drag began: the primary button only, so a right- or middle-button
/// drag over a row never picks it up (every row that starts a `DragPayload` asks this).
fn row_drag_started(response: &egui::Response) -> bool {
    response.drag_started_by(egui::PointerButton::Primary)
}

/// A pane's section heading with its "Sort" pill at the top right; `before_sort` draws what
/// sits left of the pill. True on the frame the pill is pressed: the caller reorders its
/// libraries then, and nothing sorts otherwise.
fn heading_with_sort(
    ui: &mut egui::Ui,
    title: &str,
    before_sort: impl FnOnce(&mut egui::Ui),
) -> bool {
    ui.horizontal(|ui| {
        ui.strong(title);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let sort = super::widgets::pill_button(ui, "Sort")
                .on_hover_text(texts::text("browser.sort"))
                .clicked();
            before_sort(ui);
            sort
        })
        .inner
    })
    .inner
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
                let row = ui.available_rect_before_wrap().x_range();
                let accent = Some(crate::theme::palette().daw_accent);
                // What a new user looks for first: every name as bright as the open tab's.
                let style = TabStyle {
                    other: BRIGHT_LABEL,
                    ..TabStyle::plain(ui, accent, row)
                };
                tab_strip_styled(ui, &BROWSER_TAB_LABELS, selected, TAB_STRIP_HEIGHT, style)
            })
            .inner;
        (heading, strip)
    })
    .inner
}

/// Gap from the strip to the Filter box and from the box to what follows it, the box itself
/// drawing 2 pt inside its allocation.
const FILTER_BOX_PADDING: f32 = 6.0;

/// The Filter box with `FILTER_BOX_PADDING` above it (under the tab strip) and the same below.
fn browser_filter_box(
    ui: &mut egui::Ui,
    text: &mut String,
) -> crate::ui::widgets::FilterFieldResponse {
    ui.add_space(FILTER_BOX_PADDING - ui.spacing().item_spacing.y);
    let filter = crate::ui::widgets::filter_field(ui, text, "Filter…", f32::INFINITY);
    ui.add_space(FILTER_BOX_PADDING - ui.spacing().item_spacing.y);
    filter
}

/// The Browser's tab labels, left to right (the order of the tabs array in `draw_file_browser`).
pub(crate) const BROWSER_TAB_LABELS: [&str; 4] = ["Samples", "Instruments", "Effects", "Clips"];

/// The Browser's narrowest width: the tab strip squeezed to one space of padding each side
/// (234 pt measured by `widgets/tabs.rs`, plus 4 pt of margin).
pub(crate) const BROWSER_MIN_WIDTH: f32 = 238.0;
pub(crate) const BROWSER_DEFAULT_WIDTH: f32 = 310.0;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum LeftTab {
    Samples,
    Instruments,
    Effects,
    /// "Clips": anything droppable on a track, grouped by kind.
    Clips,
}

impl LeftTab {
    /// The tabs left to right, as the strip draws them (`BROWSER_TAB_LABELS` in step).
    pub(crate) const ALL: [LeftTab; 4] = [
        LeftTab::Samples,
        LeftTab::Instruments,
        LeftTab::Effects,
        LeftTab::Clips,
    ];

    /// The tab `steps` places along `ALL` (negative: back), wrapping at the ends.
    pub(crate) fn stepped(self, steps: isize) -> LeftTab {
        let at = Self::ALL.iter().position(|t| *t == self).unwrap_or(0) as isize;
        Self::ALL[(at + steps).rem_euclid(Self::ALL.len() as isize) as usize]
    }
}

/// How long the Samples query rests after the last keystroke before the search runs on it.
pub(crate) const SEARCH_DEBOUNCE_SECS: f64 = 0.2;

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
    /// The Samples query the search runs on: `samples` once it has rested
    /// (`SEARCH_DEBOUNCE_SECS`), so the field itself never lags.
    samples_applied: String,
    /// What `samples` read last frame, and when it last changed (`ui.input` time).
    samples_seen: String,
    samples_changed_at: f64,
    instruments: String,
    effects: String,
    clips: String,
    /// The selected row was stepped to by an arrow key in the Filter box since its text last
    /// changed and since it gained focus: only then does Enter in the box act on the row
    /// (`BrowserKeys::for_frame`). Cleared on a text change, on focus gained, on a tab switch.
    chosen_from_box: bool,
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

    /// The query the tab's list is filtered by: the Samples tab's lags its typed text by the
    /// debounce, every other tab filters by what is typed.
    pub(super) fn applied(&self, tab: LeftTab) -> &str {
        match tab {
            LeftTab::Samples => &self.samples_applied,
            _ => self.get(tab),
        }
    }

    /// Once per frame: applies the typed Samples query when it has rested for
    /// `SEARCH_DEBOUNCE_SECS`, or at once with `at_once` (Enter, Up, Down).
    pub(super) fn settle_samples(&mut self, ctx: &egui::Context, now: f64, at_once: bool) {
        if self.samples != self.samples_seen {
            self.samples_seen.clone_from(&self.samples);
            self.samples_changed_at = now;
        }
        if self.samples == self.samples_applied {
            return;
        }
        let wait = SEARCH_DEBOUNCE_SECS - (now - self.samples_changed_at);
        if at_once || wait <= 0.0 {
            self.samples_applied.clone_from(&self.samples);
        } else {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(wait));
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
/// `layout_in_ui` it's built from and paints the result itself, without
/// the extra tooltip call. Labels are not selectable app-wide
/// (`fonts::apply_text_style_sizes`), so the paint-only path is the one
/// `Label::ui` takes here too.
pub(crate) fn truncating_label(
    ui: &mut egui::Ui,
    text: impl Into<egui::WidgetText>,
    sense: egui::Sense,
) -> egui::Response {
    let (pos, galley, response) = egui::Label::new(text)
        .sense(sense)
        .truncate()
        .layout_in_ui(ui);
    if ui.is_rect_visible(response.rect) {
        ui.painter()
            .galley(pos, galley, row_text_color(ui, &response, sense));
    }
    response
}

/// The colour `truncating_label` paints its text in, for whatever is drawn beside it.
pub(crate) fn row_text_color(
    ui: &egui::Ui,
    response: &egui::Response,
    sense: egui::Sense,
) -> egui::Color32 {
    if sense != egui::Sense::hover() {
        ui.style().interact(response).text_color()
    } else {
        ui.style().visuals.text_color()
    }
}

impl SlimphonicApp {
    /// The Browser: Samples/Instruments/Effects/Clips tabs.
    pub(crate) fn draw_file_browser(&mut self, ui: &mut egui::Ui) {
        let ctx = &ui.ctx().clone();
        let side_panel_frame =
            egui::Frame::side_top_panel(&ctx.global_style()).inner_margin(egui::Margin::same(8));

        let browser_panel_response = egui::Panel::left("file_browser")
            .resizable(true)
            .default_size(BROWSER_DEFAULT_WIDTH)
            .size_range(BROWSER_MIN_WIDTH..=400.0)
            .frame(side_panel_frame)
            .show_inside(ui, |ui| {
                let tabs = LeftTab::ALL;
                let selected = tabs.iter().position(|t| *t == self.left_tab).unwrap_or(0);
                let (_, strip) = browser_heading_and_tabs(ui, selected);
                strip.responses[0].clone().context_menu_until_closed(|ui| {
                    // not a pill: menu entry
                    if ui.button(SAMPLE_LIBRARIES_MENU_ENTRY).clicked() {
                        self.open_sample_libraries_managing();
                        ui.close();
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
                    ui.separator();
                    ui.strong("Libraries");
                }
                let active_filter = self.browser_filters.get_mut(self.left_tab);
                let filter_was_empty = active_filter.is_empty();
                let filter = browser_filter_box(ui, active_filter);
                let filter_response = filter.response;
                if tab_just_switched {
                    filter_response.request_focus();
                }
                let (now, enter, step) = ui.input(|i| {
                    (
                        i.time,
                        i.key_pressed(egui::Key::Enter),
                        i.key_pressed(egui::Key::ArrowUp) || i.key_pressed(egui::Key::ArrowDown),
                    )
                });
                if self.left_tab == LeftTab::Samples {
                    self.browser_filters.settle_samples(
                        ui.ctx(),
                        now,
                        enter || step || filter.cleared,
                    );
                }
                // A leading Space in an empty filter box is dropped and falls
                // through to the global Play/Stop; only the very first keystroke.
                let space_to_play =
                    filter_was_empty && self.browser_filters.get(self.left_tab) == " ";
                if space_to_play {
                    self.browser_filters.get_mut(self.left_tab).clear();
                    self.toggle_playback();
                }
                // A selection made before the query changed is stale: Enter must never add it.
                if filter_response.changed() && !space_to_play {
                    self.clear_browser_selection(self.left_tab);
                    self.browser_filters.chosen_from_box = false;
                }
                if tab_just_switched || filter_response.gained_focus() {
                    self.browser_filters.chosen_from_box = false;
                }
                let in_filter_box =
                    self.computer_keys.text_field_at_frame_start == Some(filter_response.id);
                let keys = BrowserKeys::for_frame(
                    self.browser_active && !super::window_placement::modal_dialog_showing(ui.ctx()),
                    self.computer_keys.text_field_at_frame_start,
                    filter_response.id,
                    self.browser_filters.chosen_from_box,
                );
                if in_filter_box && keys.arrows && step {
                    self.browser_filters.chosen_from_box = true;
                }
                // Enter that adds nothing leaves the user typing in the box, which egui's
                // single-line field let go of on Enter.
                if in_filter_box && enter && !keys.enter {
                    filter_response.request_focus();
                }

                // The tab draws in an unallocated child pinned to the rest of the panel: a
                // list running past it (the Effects tab's "Browse for more" under a full
                // height list) is clipped there, instead of growing the Browser's rect, which
                // `Panel::show_inside` adds to the window's root `Ui`, pushing every pane laid
                // out after it below the window.
                let body = ui.available_rect_before_wrap();
                let ui = &mut ui.new_child(egui::UiBuilder::new().max_rect(body));
                match self.left_tab {
                    LeftTab::Samples => self.draw_samples_tab(ui, keys),

                    LeftTab::Instruments => self.draw_instruments_tab(ui, keys),

                    LeftTab::Effects => self.draw_effects_tab(ui, keys),

                    LeftTab::Clips => self.draw_clips_tab(ui, keys),
                }
            });

        self.browser_selection.rect = Some(browser_panel_response.response.rect);
        // A click in the Browser unloads the clip cursor (see `loaded_clip`), except a click on a
        // project clip's row while Paint is the tool: that clip becomes the brush. A drag past
        // the click threshold isn't a click.
        let clicked_clip = self.browser_selection.clicked_clip.take();
        if browser_panel_response.response.contains_pointer()
            && ctx.input(|i| i.pointer.any_click())
        {
            let paint = self.tracks_view.tool == crate::ui::widgets::EditTool::Paint;
            self.loaded_clip = clicked_clip
                .filter(|_| paint)
                .map(crate::app_clips::LoadedClip::new);
        }

        // A click inside the Browser activates it, elsewhere deactivates
        // it; read one frame behind, which is never visible for the bug
        // this fixes.
        if ctx.input(|i| i.pointer.any_click()) {
            self.browser_active = browser_panel_response.response.contains_pointer();
        }
        if self.browser_active {
            // The panel's separator line is the last pixel column of its rect; the frame ends
            // where the line begins.
            let mut visible = browser_panel_response.response.rect;
            visible.max.x -= ui.visuals().widgets.noninteractive.bg_stroke.width;
            crate::ui::widgets::keyboard_frame(ui, visible);
        }
    }

    /// Drops `tab`'s Browser selection (every kind of row it lists).
    fn clear_browser_selection(&mut self, tab: LeftTab) {
        let selection = &mut self.browser_selection;
        match tab {
            LeftTab::Samples => selection.sample = None,
            LeftTab::Instruments => selection.instrument.selected = None,
            LeftTab::Effects => selection.effect.selected = None,
            LeftTab::Clips => {
                selection.midi_clip = None;
                selection.automation_clip = None;
                selection.midi_browse = None;
                selection.generator_template = None;
            }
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
                // A search lists files only; a folder's field wouldn't show. A preset is no
                // file of its own to rename.
                if crate::file_kind::sf2_preset(&path).is_some()
                    || path.is_dir() && search_active(self.browser_filters.applied(self.left_tab))
                {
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

/// The scheme's rename gesture for hover texts ("Shift+click, F2 or Ctrl+R").
fn rename_hint() -> String {
    crate::controls::current().describe(crate::controls::Intention::Rename)
}

/// The entry every Browser folder row's right-click menu has.
pub(crate) const OPEN_FOLDER_ENTRY: &str = "Open Folder";

/// A folder row's "Open Folder" menu entry: shows `dir` in the system's file manager
/// (`tools::show_folder`), a failure on the Status bar. Inactive while the folder does not
/// exist (gone, or an online library with nothing downloaded yet).
pub(in crate::ui) fn open_folder_entry(
    ui: &mut egui::Ui,
    dir: &Path,
    status: &mut crate::app_state::StatusLine,
) {
    // not a pill: menu entry
    let entry = ui
        .add_enabled(dir.is_dir(), egui::Button::new(OPEN_FOLDER_ENTRY))
        .on_hover_text(texts::text("browser.open_folder"))
        .on_disabled_hover_text(texts::text("browser.open_folder_missing"));
    if entry.clicked() {
        if let Err(e) = crate::web_catalog::tools::show_folder(dir) {
            status.error(format!("Could not open {}: {e}.", dir.display()));
        }
        ui.close();
    }
}

#[cfg(test)]
mod clips_tab_tests;

#[cfg(test)]
mod enter_in_fields_tests;

#[cfg(test)]
mod file_browser_tests;

#[cfg(test)]
mod navigation_tests;

#[cfg(test)]
mod open_folder_tests;

// A test build has a wastebasket on Linux only (`platform::trash`).
#[cfg(all(test, target_os = "linux"))]
mod sample_delete_tests;

#[cfg(test)]
mod pickers_tests;

#[cfg(test)]
mod plugin_tabs_tests;

#[cfg(test)]
mod sample_libraries_tests;

#[cfg(test)]
mod sample_search_tests;
#[cfg(test)]
mod sound_fonts_tests;

#[cfg(test)]
mod samples_tab_tests;
