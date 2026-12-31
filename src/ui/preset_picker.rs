//! The picker under the preset bar's name box: "Where" (folders), a filter field over the list,
//! and the details of the pick. It knows no plugin: a [`PickerSource`] says which folders and
//! files it lists, how one loads and whose libraries "Manage libraries…" edits. The bar's arrows
//! step through the list as it stands here ([`step`]).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use eframe::egui;

use super::file_browser::{
    cached_listing, dir_up_header, forget_dir_entries, selectable_row, sf2_presets,
    truncating_label, BrowserKeys, FileTest, SampleSearch, SearchResult, TreeNav,
};
use super::icons;
use super::library_dialog::{self, LibraryDialog, LibraryEdit};
use super::list_click::{list_click, ListClick};
use super::preset_ui::{loaded_path, PresetTarget};
use super::widgets::{dialog_popup_with, filter_field, icon_label, pill_button, CalloutKind};
use crate::file_kind::has_extension;
use crate::lock::LockIgnorePoison;
use crate::{natural_order, presets};

#[cfg(test)]
mod tests;

const WHERE_WIDTH: f32 = 130.0;
const LIST_WIDTH: f32 = 240.0;
const DETAILS_WIDTH: f32 = 190.0;
/// Sized so the whole picker fits inside the synth window (`the_picker_fits_the_synth_panel`).
const LIST_HEIGHT: f32 = 267.0;

/// One row of "Where".
pub(crate) struct Place {
    pub(crate) name: String,
    pub(crate) root: PathBuf,
    /// Listed only once its index shows something for this picker.
    pub(crate) only_with_files: bool,
}

/// The libraries "Manage libraries…" edits.
pub(crate) struct Libraries {
    pub(crate) title: &'static str,
    /// What the dialog says is managed ("preset", "sample").
    pub(crate) noun: &'static str,
    pub(crate) rows: Vec<(String, PathBuf)>,
}

/// What the details column says about one file.
pub(crate) struct Details {
    /// "label value" rows.
    pub(crate) rows: Vec<(&'static str, String)>,
    pub(crate) more: More,
}

/// What follows the rows.
pub(crate) enum More {
    Comment(String),
    /// A hover text on the last row.
    RowHover(String),
    Unreadable,
}

/// What a source's bar says beyond the loaded file's own fields.
#[derive(Default)]
pub(crate) struct BarStatus {
    /// The name box with nothing loaded through the bar, instead of "No preset".
    pub(crate) unloaded_name: Option<String>,
    /// The line of info, instead of the loaded preset's own.
    pub(crate) info: Option<String>,
    /// The mark after the info, with its text.
    pub(crate) mark: Option<(CalloutKind, String)>,
    /// How far a load is, 0 to 1, while one runs.
    pub(crate) loading: Option<f32>,
}

/// What a panel hands the picker.
pub(crate) trait PickerSource {
    /// The plugin instance Init and Save act on.
    fn target(&self) -> &PresetTarget<'_>;
    fn places(&self, ui: &egui::Ui) -> Vec<Place>;
    /// Which files are listed; asked on the index worker too.
    fn file_test(&self) -> FileTest;
    /// The folder shown before anything is loaded or browsed.
    fn start_dir(&self) -> PathBuf;
    /// Loads `path`.
    fn load(&self, ui: &egui::Ui, path: &Path);
    /// Takes in a load that finished since the last frame.
    fn settle(&self, _ui: &egui::Ui) {}
    fn status(&self, _ui: &egui::Ui) -> BarStatus {
        BarStatus::default()
    }
    /// What the details column says of `path`, found in the place `library`.
    fn details(&self, path: &Path, library: &str) -> Details;
    fn icon(&self) -> &'static str;
    fn libraries(&self) -> Libraries;
    fn edit_libraries(&self, ctx: &egui::Context, edits: Vec<LibraryEdit>);
}

/// What the picker keeps between frames, open or closed.
#[derive(Clone, Default)]
struct State {
    /// The folder shown; `None` until it was opened.
    dir: Option<PathBuf>,
    filter: String,
    nav: TreeNav<PathBuf>,
    search: Option<Arc<Mutex<SampleSearch>>>,
    /// The file last tried, loaded or not: the arrows step from it, so a broken one does not
    /// stop them.
    tried: Option<PathBuf>,
    /// What was loaded when last looked: a change from outside (undo, a drop) moves the
    /// selection along.
    loaded: Option<PathBuf>,
    /// The details of one file, read when the selection comes to it.
    details: Option<(PathBuf, Arc<Details>)>,
}

fn state_id(last_id: egui::Id) -> egui::Id {
    last_id.with("picker")
}

fn open_id(last_id: egui::Id) -> egui::Id {
    last_id.with("picker_open")
}

fn state_of(
    ui: &egui::Ui,
    source: &dyn PickerSource,
    last_id: egui::Id,
) -> (State, Arc<Mutex<SampleSearch>>) {
    let mut state: State = ui
        .memory(|m| m.data.get_temp(state_id(last_id)))
        .unwrap_or_default();
    let loaded = loaded_path(source.target());
    if loaded != state.loaded {
        state.loaded = loaded.clone();
        state.tried = loaded.clone();
        state.nav.selected = loaded;
    }
    let search = state
        .search
        .get_or_insert_with(|| Arc::new(Mutex::new(SampleSearch::new(source.file_test()))))
        .clone();
    (state, search)
}

fn keep(ui: &egui::Ui, last_id: egui::Id, state: State) {
    ui.memory_mut(|m| m.data.insert_temp(state_id(last_id), state));
}

/// The loaded preset's folder while it exists, else the source's first.
fn home_dir(source: &dyn PickerSource) -> PathBuf {
    loaded_path(source.target())
        .and_then(|path| path.parent().map(Path::to_path_buf))
        // An `.sf2` holding the loaded preset counts as its folder.
        .filter(|dir| dir.exists())
        .unwrap_or_else(|| source.start_dir())
}

/// Whether the picker of the bar `last_id` is open.
pub(super) fn is_open(ui: &egui::Ui, last_id: egui::Id) -> bool {
    ui.memory(|m| m.data.get_temp(open_id(last_id)))
        .unwrap_or(false)
}

/// The area the open picker of the bar `last_id` is drawn in.
pub(super) fn area_id(last_id: egui::Id) -> egui::Id {
    open_id(last_id).with("area")
}

/// Opens the picker on what was last tried.
pub(super) fn open(ui: &egui::Ui, source: &dyn PickerSource, last_id: egui::Id) {
    let (mut state, search) = state_of(ui, source, last_id);
    // Files may have come or gone since it was last open.
    search.lock_ignore_poison().mark_all_stale();
    state.details = None;
    state.dir.get_or_insert_with(|| home_dir(source));
    state.nav.selected = state.tried.clone();
    keep(ui, last_id, state);
    ui.memory_mut(|m| m.data.insert_temp(open_id(last_id), true));
    ui.ctx().request_repaint();
}

pub(super) fn close(ui: &egui::Ui, last_id: egui::Id) {
    ui.memory_mut(|m| m.data.insert_temp(open_id(last_id), false));
}

/// The app wrote a file into `dir`: it is listed, found and read again.
pub(super) fn forget(ui: &egui::Ui, source: &dyn PickerSource, last_id: egui::Id, dir: &Path) {
    forget_dir_entries(ui, dir);
    let (mut state, search) = state_of(ui, source, last_id);
    search.lock_ignore_poison().mark_stale_under(dir);
    state.details = None;
    keep(ui, last_id, state);
}

/// What the middle column shows: subfolders, then files, each hit of a filtered list with the
/// folder it is in.
struct Listing {
    folders: Vec<PathBuf>,
    files: Vec<(PathBuf, Option<String>)>,
}

fn listing(
    ui: &egui::Ui,
    search: &mut SampleSearch,
    places: &[Place],
    dir: &Path,
    filter: &str,
) -> Listing {
    let mut folders = Vec::new();
    let is_sf2 = |path: &Path| has_extension(path, &["sf2"]);
    if filter.is_empty() {
        let mut files = Vec::new();
        // An `.sf2` opens like a folder of its presets, by bank and number.
        if is_sf2(dir) && !dir.is_dir() {
            files = sf2_presets(dir).to_vec();
        }
        for (path, is_dir) in cached_listing(ui, dir).iter() {
            if *is_dir || (is_sf2(path) && search.takes(path)) {
                folders.push(path.clone());
            } else if search.takes(path) && !search.is_fragment(path) {
                files.push(path.clone());
            }
        }
        natural_order::sort_paths(&mut folders);
        if !is_sf2(dir) || dir.is_dir() {
            natural_order::sort_paths(&mut files);
        }
        let files = files.into_iter().map(|file| (file, None)).collect();
        return Listing { folders, files };
    }
    // All of "Where"; a file under two of its folders is one hit.
    let mut files = Vec::new();
    let mut seen = HashSet::new();
    for place in places {
        let SearchResult::Hits(hits) = search.search(&place.root, filter) else {
            continue;
        };
        for hit in hits.iter().filter(|hit| seen.insert(hit.path.clone())) {
            // A folder here too: it stands for its first preset, which has its own row.
            if is_sf2(&hit.path) {
                folders.push(hit.path.clone());
                continue;
            }
            let under = Path::new(&hit.display).parent().unwrap_or(Path::new(""));
            let folder = if under.as_os_str().is_empty() {
                place.name.clone()
            } else {
                Path::new(&place.name).join(under).display().to_string()
            };
            files.push((hit.path.clone(), Some(folder)));
        }
    }
    Listing { folders, files }
}

/// One arrow click: loads the previous or next file of the list as it stands in the picker,
/// filter included; before it was ever opened, of the loaded preset's folder. `false` with
/// nothing to step to.
pub(super) fn step(
    ui: &egui::Ui,
    source: &dyn PickerSource,
    last_id: egui::Id,
    forward: bool,
) -> bool {
    let (mut state, search) = state_of(ui, source, last_id);
    let dir = state.dir.clone().unwrap_or_else(|| home_dir(source));
    // A click is rare: list afresh, so a file added or removed meanwhile is stepped right.
    forget_dir_entries(ui, &dir);
    let list: Vec<PathBuf> = listing(
        ui,
        &mut search.lock_ignore_poison(),
        &source.places(ui),
        &dir,
        &state.filter,
    )
    .files
    .into_iter()
    .map(|(path, _)| path)
    .collect();
    let Some(path) = presets::step_preset(&list, state.tried.as_deref(), forward) else {
        return false;
    };
    state.tried = Some(path.clone());
    state.nav.selected = Some(path.clone());
    keep(ui, last_id, state);
    source.load(ui, &path);
    true
}

/// The place `path` lies under, the deepest one.
fn place_of<'a>(places: &'a [Place], path: &Path) -> Option<&'a Place> {
    places
        .iter()
        .filter(|place| path.starts_with(&place.root))
        .max_by_key(|place| place.root.as_os_str().len())
}

/// The libraries dialog, in its own window so no sub-view nests inside the picker.
fn draw_manage(ui: &egui::Ui, source: &dyn PickerSource, manage_id: egui::Id) {
    let Some(mut dialog) = ui.memory(|m| m.data.get_temp::<LibraryDialog>(manage_id)) else {
        return;
    };
    let libraries = source.libraries();
    let (edits, close) = library_dialog::show_window(
        ui.ctx(),
        manage_id,
        libraries.title,
        libraries.noun,
        &mut dialog,
        &libraries.rows,
    );
    source.edit_libraries(ui.ctx(), edits);
    ui.memory_mut(|m| {
        if close {
            m.data.remove::<LibraryDialog>(manage_id);
        } else {
            m.data.insert_temp(manage_id, dialog);
        }
    });
}

/// What the user did in the list this frame.
#[derive(Default)]
struct Picked {
    load: Option<PathBuf>,
    into: Option<PathBuf>,
    close: bool,
}

/// The picker under `anchor`, while open. A click or Up/Down loads at once; a double click or
/// Enter also closes; Escape clears the filter, then closes.
pub(super) fn draw(
    ui: &mut egui::Ui,
    anchor: &egui::Response,
    source: &dyn PickerSource,
    last_id: egui::Id,
) {
    let manage_id = last_id.with("manage_libraries");
    draw_manage(ui, source, manage_id);
    if !is_open(ui, last_id) {
        return;
    }
    let (mut state, search) = state_of(ui, source, last_id);
    let mut search = search.lock_ignore_poison();
    let places = source.places(ui);
    for place in &places {
        search.index(&place.root);
    }
    let mut dir = state.dir.clone().unwrap_or_else(|| home_dir(source));
    let mut picked = Picked::default();
    let mut manage = false;
    let mut open = true;
    let width = WHERE_WIDTH + LIST_WIDTH + DETAILS_WIDTH + 36.0;
    dialog_popup_with(ui, area_id(last_id), &mut open, anchor, width, |ui| {
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(WHERE_WIDTH);
                ui.strong("Where");
                let here = place_of(&places, &dir).map(|place| place.root.clone());
                egui::ScrollArea::vertical()
                    .id_salt((last_id, "where"))
                    .max_height(LIST_HEIGHT)
                    .min_scrolled_height(LIST_HEIGHT)
                    .show(ui, |ui| {
                        for place in &places {
                            if place.only_with_files && !search.holds(&place.root) {
                                continue;
                            }
                            let selected = state.filter.is_empty()
                                && here.as_deref() == Some(place.root.as_path());
                            let row = selectable_row(ui, selected, true, |ui| {
                                truncating_label(ui, &place.name, egui::Sense::click())
                            });
                            if row.clicked() {
                                dir = place.root.clone();
                                state.filter.clear();
                            }
                        }
                    });
                manage = pill_button(ui, "Manage libraries…").clicked();
            });
            ui.separator();
            ui.vertical(|ui| {
                ui.set_width(LIST_WIDTH);
                filter_field(ui, &mut state.filter, "Filter", LIST_WIDTH);
                // The field takes its own Escape; this is the one pressed outside it.
                if !state.filter.is_empty()
                    && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
                {
                    state.filter.clear();
                }
                let at_root = places.iter().any(|place| place.root == dir);
                if state.filter.is_empty() && !at_root {
                    dir_up_header(ui, &mut dir);
                }
                let list = listing(ui, &mut search, &places, &dir, &state.filter);
                picked = draw_list(ui, source, last_id, &mut state, &list, &search);
            });
            ui.separator();
            ui.vertical(|ui| {
                ui.set_width(DETAILS_WIDTH);
                ui.strong("Details");
                let selected = state.nav.selected.clone();
                match selected.filter(|path| search.takes(path)) {
                    Some(path) => {
                        if state.details.as_ref().is_none_or(|(of, _)| *of != path) {
                            let library = place_of(&places, &path).map_or("—", |p| &p.name);
                            let details = Arc::new(source.details(&path, library));
                            state.details = Some((path, details));
                        }
                        if let Some((_, details)) = &state.details {
                            draw_details(ui, details);
                        }
                    }
                    None => {
                        ui.weak("Select a preset to see its details.");
                    }
                }
            });
        });
    });
    if search.is_indexing() {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(100));
    }
    drop(search);

    if let Some(into) = picked.into {
        dir = into;
        // A filtered list would go on showing its hits.
        state.filter.clear();
    }
    state.dir = Some(dir.clone());
    if let Some(path) = &picked.load {
        state.tried = Some(path.clone());
    }
    keep(ui, last_id, state);
    if manage {
        ui.memory_mut(|m| {
            m.data
                // Shown an `.sf2` as a folder, a library is added from the folder it is in.
                .insert_temp(manage_id, {
                    let real = dir.ancestors().find(|d| d.is_dir()).unwrap_or(&dir);
                    LibraryDialog::new_adding(real.to_path_buf())
                })
        });
    }
    if let Some(path) = picked.load {
        source.load(ui, &path);
    }
    if picked.close || !open {
        close(ui, last_id);
    }
}

fn draw_details(ui: &mut egui::Ui, details: &Details) {
    for (at, (label, value)) in details.rows.iter().enumerate() {
        let row = ui
            .horizontal(|ui| {
                ui.label(egui::RichText::new(*label).weak());
                ui.label(if value.is_empty() { "—" } else { value })
            })
            .inner;
        if let More::RowHover(hover) = &details.more {
            if at + 1 == details.rows.len() {
                row.on_hover_text(hover); // not a text: the kit's folder
            }
        }
    }
    match &details.more {
        More::Comment(comment) => {
            ui.label(egui::RichText::new("Comment").weak());
            ui.label(if comment.is_empty() { "—" } else { comment });
        }
        More::Unreadable => {
            ui.colored_label(ui.visuals().error_fg_color, "Couldn't read this preset.");
        }
        More::RowHover(_) => {}
    }
}

/// The folder and file rows, and what a click or a key on them asks for. Only the rows in view
/// are drawn; the keys step over all of them.
fn draw_list(
    ui: &mut egui::Ui,
    source: &dyn PickerSource,
    last_id: egui::Id,
    state: &mut State,
    list: &Listing,
    search: &SampleSearch,
) -> Picked {
    let mut picked = Picked::default();
    let nav = &mut state.nav;
    nav.begin();
    let folders = list.folders.len();
    let total = folders + list.files.len();
    let key = |at: usize| {
        if at < folders {
            &list.folders[at]
        } else {
            &list.files[at - folders].0
        }
    };
    let row_height = ui
        .spacing()
        .interact_size
        .y
        .max(ui.text_style_height(&egui::TextStyle::Body));
    ui.allocate_ui(egui::vec2(LIST_WIDTH, LIST_HEIGHT), |ui| {
        let area = egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .id_salt((last_id, "list"));
        area.show_rows(ui, row_height, total, |ui, shown| {
            if total == 0 {
                ui.weak(if search.is_indexing() {
                    "Indexing…"
                } else {
                    "Nothing found"
                });
            }
            // A selection the keys moved out of view is scrolled to by its place.
            let selected = (0..total).find(|&at| Some(key(at)) == nav.selected.as_ref());
            if let Some(at) = selected.filter(|at| !shown.contains(at)) {
                if nav.take_scroll() {
                    let step = row_height + ui.spacing().item_spacing.y;
                    let top = ui.cursor().top() + (at as f32 - shown.start as f32) * step;
                    let min = egui::pos2(ui.cursor().left(), top);
                    let size = egui::vec2(LIST_WIDTH, row_height);
                    ui.scroll_to_rect(egui::Rect::from_min_size(min, size), None);
                }
            }
            let active = nav.active;
            for at in 0..total {
                if !shown.contains(&at) {
                    nav.unseen(key(at).clone());
                    continue;
                }
                let path = key(at).clone();
                let row = nav.row(path.clone(), 0, None, |selected| {
                    selectable_row(ui, selected, active, |ui| {
                        ui.horizontal(|ui| {
                            ui.set_min_height(row_height);
                            if at < folders {
                                let name = library_dialog::folder_name(&path);
                                let icon = icons::PaintedIcon::Folder;
                                return icon_label(ui, icon, &name, egui::Sense::click());
                            }
                            let name = path.file_stem().unwrap_or_default().to_string_lossy();
                            let row = icon_label(ui, source.icon(), &name, egui::Sense::click());
                            if let Some(folder) = &list.files[at - folders].1 {
                                let folder = egui::RichText::new(folder).weak();
                                truncating_label(ui, folder, egui::Sense::hover());
                            }
                            row
                        })
                        .inner
                    })
                });
                if at < folders {
                    if row.clicked() {
                        picked.into = Some(path);
                    }
                    continue;
                }
                match list_click(ui, egui::Id::new(("preset_picker", &path)), &row) {
                    ListClick::Single => picked.load = Some(path),
                    ListClick::Double => picked.close = true,
                    ListClick::None => {}
                }
            }
        });
    });
    // The keys work from the filter field too.
    let keys = BrowserKeys {
        arrows: true,
        enter: true,
        sideways: false,
    };
    let out = nav.finish(ui.ctx(), Some(keys));
    let Some(path) = nav.selected.clone() else {
        return picked;
    };
    if list.folders.contains(&path) {
        if out.enter {
            picked.into = Some(path);
        }
    } else if out.enter {
        // Already tried when Up/Down or a click got here.
        if state.tried.as_ref() != Some(&path) {
            picked.load = Some(path);
        }
        picked.close = true;
    } else if out.moved {
        picked.load = Some(path);
    }
    picked
}
