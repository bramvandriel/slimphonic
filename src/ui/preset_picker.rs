//! The picker under the preset bar's name box: "Where" (folders), a filter field over the list,
//! and the details of the pick. It knows no plugin: a [`PickerSource`] says which folders and
//! files it lists, how one loads and whose libraries "Manage libraries…" edits. The bar's arrows
//! step through the list as it stands here ([`step`]).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use eframe::egui;

use super::file_browser::{
    cached_listing, dir_up_header, forget_dir_entries, selectable_row, truncating_label,
    BrowserKeys, FileTest, SampleSearch, SearchResult, TreeNav,
};
use super::icons;
use super::library_dialog::{self, LibraryDialog, LibraryEdit};
use super::list_click::{list_click, ListClick};
use super::preset_ui::{loaded_path, PresetTarget};
use super::widgets::{dialog_popup_with, filter_field, icon_label, pill_button};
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

/// What a panel hands the picker.
pub(crate) trait PickerSource {
    /// The plugin instance Init and Save act on.
    fn target(&self) -> &PresetTarget<'_>;
    fn places(&self) -> Vec<Place>;
    /// Which files are listed; asked on the index worker too.
    fn file_test(&self) -> FileTest;
    /// The folder shown before anything is loaded or browsed.
    fn start_dir(&self) -> PathBuf;
    /// Loads `path` for the bar keyed `last_id`; `false` if it could not.
    fn load(&self, ui: &egui::Ui, path: &Path, last_id: egui::Id) -> bool;
    /// The details column's rows for `path`, found in the place `library`.
    fn details(&self, ui: &mut egui::Ui, path: &Path, library: &str);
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
    let search = state
        .search
        .get_or_insert_with(|| Arc::new(Mutex::new(SampleSearch::new(source.file_test()))))
        .clone();
    (state, search)
}

fn keep(ui: &egui::Ui, last_id: egui::Id, state: State) {
    ui.memory_mut(|m| m.data.insert_temp(state_id(last_id), state));
}

/// The loaded preset's folder, else the source's first.
fn home_dir(ui: &egui::Ui, source: &dyn PickerSource, last_id: egui::Id) -> PathBuf {
    loaded_path(ui, last_id)
        .and_then(|path| path.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| source.start_dir())
}

/// Whether the picker of the bar `last_id` is open.
pub(super) fn is_open(ui: &egui::Ui, last_id: egui::Id) -> bool {
    ui.memory(|m| m.data.get_temp(open_id(last_id)))
        .unwrap_or(false)
}

/// The name box was clicked: opens the picker on what is loaded, or closes it.
pub(super) fn toggle(ui: &egui::Ui, source: &dyn PickerSource, last_id: egui::Id) {
    let open = !is_open(ui, last_id);
    if open {
        let (mut state, search) = state_of(ui, source, last_id);
        // Files may have come or gone since it was last open.
        search.lock_ignore_poison().mark_all_stale();
        state
            .dir
            .get_or_insert_with(|| home_dir(ui, source, last_id));
        state.nav.selected = loaded_path(ui, last_id);
        keep(ui, last_id, state);
    }
    ui.memory_mut(|m| m.data.insert_temp(open_id(last_id), open));
}

/// The app wrote a file into `dir`: it is listed and found again.
pub(super) fn forget(ui: &egui::Ui, source: &dyn PickerSource, last_id: egui::Id, dir: &Path) {
    forget_dir_entries(ui, dir);
    let (_, search) = state_of(ui, source, last_id);
    search.lock_ignore_poison().mark_stale_under(dir);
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
    if filter.is_empty() {
        let mut files = Vec::new();
        for (path, is_dir) in cached_listing(ui, dir).iter() {
            if *is_dir {
                folders.push(path.clone());
            } else if search.takes(path) {
                files.push(path.clone());
            }
        }
        natural_order::sort_paths(&mut folders);
        natural_order::sort_paths(&mut files);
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
/// filter included; before it was ever opened, of the loaded preset's folder.
pub(super) fn step(
    ui: &egui::Ui,
    source: &dyn PickerSource,
    last_id: egui::Id,
    forward: bool,
) -> bool {
    let (mut state, search) = state_of(ui, source, last_id);
    let dir = state
        .dir
        .clone()
        .unwrap_or_else(|| home_dir(ui, source, last_id));
    // A click is rare: list afresh, so a file added or removed meanwhile is stepped right.
    forget_dir_entries(ui, &dir);
    let list: Vec<PathBuf> = listing(
        ui,
        &mut search.lock_ignore_poison(),
        &source.places(),
        &dir,
        &state.filter,
    )
    .files
    .into_iter()
    .map(|(path, _)| path)
    .collect();
    let current = loaded_path(ui, last_id);
    let Some(path) = presets::step_preset(&list, current.as_deref(), forward) else {
        return false;
    };
    state.nav.selected = Some(path.clone());
    keep(ui, last_id, state);
    source.load(ui, &path, last_id)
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
    let places = source.places();
    for place in &places {
        search.index(&place.root);
    }
    let mut dir = state
        .dir
        .clone()
        .unwrap_or_else(|| home_dir(ui, source, last_id));
    let mut picked = Picked::default();
    let mut manage = false;
    let mut open = true;
    let width = WHERE_WIDTH + LIST_WIDTH + DETAILS_WIDTH + 36.0;
    dialog_popup_with(
        ui,
        open_id(last_id).with("area"),
        &mut open,
        anchor,
        width,
        |ui| {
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
                    picked = draw_list(ui, source, last_id, &mut state.nav, &list, &search);
                });
                ui.separator();
                ui.vertical(|ui| {
                    ui.set_width(DETAILS_WIDTH);
                    ui.strong("Details");
                    match state.nav.selected.as_deref().filter(|p| search.takes(p)) {
                        Some(path) => {
                            let library = place_of(&places, path).map_or("—", |p| &p.name);
                            source.details(ui, path, library);
                        }
                        None => {
                            ui.weak("Select a preset to see its details.");
                        }
                    }
                });
            });
        },
    );
    if search.is_indexing() {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(100));
    }
    drop(search);

    state.dir = Some(picked.into.unwrap_or(dir));
    keep(ui, last_id, state.clone());
    if manage {
        let start = state.dir.unwrap_or_default();
        ui.memory_mut(|m| {
            m.data
                .insert_temp(manage_id, LibraryDialog::new_adding(start))
        });
    }
    if let Some(path) = picked.load {
        source.load(ui, &path, last_id);
    }
    if picked.close || !open {
        ui.memory_mut(|m| m.data.insert_temp(open_id(last_id), false));
    }
}

/// The folder and file rows, and what a click or a key on them asks for.
fn draw_list(
    ui: &mut egui::Ui,
    source: &dyn PickerSource,
    last_id: egui::Id,
    nav: &mut TreeNav<PathBuf>,
    list: &Listing,
    search: &SampleSearch,
) -> Picked {
    let mut picked = Picked::default();
    nav.begin();
    ui.allocate_ui(egui::vec2(LIST_WIDTH, LIST_HEIGHT), |ui| {
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .id_salt((last_id, "list"))
            .show(ui, |ui| {
                let active = nav.active;
                for folder in &list.folders {
                    let name = library_dialog::folder_name(folder);
                    let row = nav.row(folder.clone(), 0, None, |selected| {
                        selectable_row(ui, selected, active, |ui| {
                            let icon = icons::PaintedIcon::Folder;
                            icon_label(ui, icon, &name, egui::Sense::click())
                        })
                    });
                    if row.clicked() {
                        picked.into = Some(folder.clone());
                    }
                }
                for (file, folder) in &list.files {
                    let name = file.file_stem().unwrap_or_default().to_string_lossy();
                    let row = nav.row(file.clone(), 0, None, |selected| {
                        selectable_row(ui, selected, active, |ui| {
                            ui.horizontal(|ui| {
                                let row =
                                    icon_label(ui, source.icon(), &name, egui::Sense::click());
                                if let Some(folder) = folder {
                                    let folder = egui::RichText::new(folder).weak();
                                    truncating_label(ui, folder, egui::Sense::hover());
                                }
                                row
                            })
                            .inner
                        })
                    });
                    match list_click(ui, egui::Id::new(("preset_picker", file)), &row) {
                        ListClick::Single => picked.load = Some(file.clone()),
                        ListClick::Double => picked.close = true,
                        ListClick::None => {}
                    }
                }
                if list.folders.is_empty() && list.files.is_empty() {
                    ui.weak(if search.is_indexing() {
                        "Indexing…"
                    } else {
                        "Nothing found"
                    });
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
        // Already loaded when Up/Down or a click got here.
        if loaded_path(ui, last_id).as_ref() != Some(&path) {
            picked.load = Some(path);
        }
        picked.close = true;
    } else if out.moved {
        picked.load = Some(path);
    }
    picked
}
