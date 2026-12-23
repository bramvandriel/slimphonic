//! The standalone pickers: the sample picker, the file picker with its cached listing, the folder
//! browser and its `FolderPick` outcome.

use super::*;
use crate::lock::LockIgnorePoison;
use crate::platform::fs::drives;
use crate::polled_cache::{read_dir_entries, DirEntries, PolledCache};
use crate::ui::library_dialog::folder_name;
use crate::ui::widgets::icon_label;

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
        .or_else(dirs::home_dir)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Where "up" leads from `dir`: its parent or, from the root of one of several `drives`, the
/// drive list, which every picker holds as an empty current folder (`is_drive_list`).
pub(super) fn up_from(dir: &Path, drives: &[PathBuf]) -> Option<PathBuf> {
    let at_drive = !dir.as_os_str().is_empty() && !drives.is_empty();
    dir.parent()
        .map(Path::to_path_buf)
        .or_else(|| at_drive.then(PathBuf::new))
}

/// Whether a picker at `dir` shows the drives: no folder to confirm, write into or leave upward.
pub(crate) fn is_drive_list(dir: &Path) -> bool {
    dir.as_os_str().is_empty() && !drives().is_empty()
}

/// What a picker at `dir` lists: the drives, or the folder's entries.
pub(super) fn browse_entries(dir: &Path) -> DirEntries {
    if is_drive_list(dir) {
        drives().into_iter().map(|drive| (drive, true)).collect()
    } else {
        read_dir_entries(dir)
    }
}

/// A minimal, standalone sample picker: the same configured library
/// roots and format filter as the Samples tab itself (`settings::
/// load_sample_libraries`, `FileKind::Audio`), walked one
/// directory at a time — driven by purely local state (`current_dir`,
/// the caller's own, first seeded from `default_sample_browse_dir`)
/// rather than `&mut SlimphonicApp`, which the real Samples tab's own
/// tree/search/rename/drag machinery is inseparably tied to and which
/// isn't available from inside a plugin editor's own separate viewport.
/// The Drum Kit's "Browse for sample N" button opens it, so it follows
/// whatever `FileKind::Audio` lists and whichever sample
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
        |p: &Path| FileKind::Audio.is(p),
        icons::SAMPLE,
        "No supported audio files here.",
        false,
        false,
        &mut selected,
    )
}

/// A folder browser's header row: an up-one-directory button and the
/// folder's name (its full path on hover).
pub(super) fn dir_up_header(ui: &mut egui::Ui, dir: &mut PathBuf) {
    ui.horizontal(|ui| {
        if is_drive_list(dir) {
            return;
        }
        if super::super::widgets::pill_button(ui, icons::UP_DIR)
            .on_hover_text(texts::text("browser.up_one_directory"))
            .clicked()
        {
            if let Some(up) = up_from(dir, &drives()) {
                *dir = up;
            }
        }
        truncating_label(ui, folder_name(dir), egui::Sense::hover())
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
/// Load dialog loads it) can be browsed from the keyboard. In every mode
/// Up/Down walk the folders too, and Enter opens a folder or picks a file.
/// Returns the file picked (activated) this frame, if any.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_file_picker(
    ui: &mut egui::Ui,
    current_dir: &mut PathBuf,
    id_salt: impl std::hash::Hash,
    libraries: &[(String, PathBuf)],
    is_supported: impl Fn(&Path) -> bool,
    file_icon: impl Into<icons::RowIcon>,
    empty_message: &str,
    strip_file_extension: bool,
    pick_on_double_click: bool,
    selected: &mut Option<PathBuf>,
) -> Option<PathBuf> {
    let file_icon = file_icon.into();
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
    let at_drives = is_drive_list(current_dir);
    // A supported entry is a file even when it is a directory on disk (a .vst3 bundle).
    for (entry_path, is_dir) in cached_listing(ui, current_dir).iter() {
        if !at_drives && is_supported(entry_path) {
            files.push(entry_path.clone());
        } else if *is_dir {
            dirs.push(entry_path.clone());
        }
    }
    crate::natural_order::sort_paths(&mut dirs);
    crate::natural_order::sort_paths(&mut files);

    let nav_id = egui::Id::new(("file_picker_nav", &id_salt));
    let mut nav: TreeNav<PathBuf> = ui.data(|d| d.get_temp(nav_id)).unwrap_or_default();
    nav.begin();
    // A file the caller selected (a preset it preloaded) is where the arrows start.
    if pick_on_double_click
        && selected.is_some()
        && !nav.selected.as_ref().is_some_and(|s| dirs.contains(s))
    {
        nav.selected = selected.clone();
    }

    let mut picked = None;
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .id_salt(id_salt)
        .show(ui, |ui| {
            let active = nav.active;
            for dir in &dirs {
                let name = folder_name(dir);
                let row = nav.row(dir.clone(), 0, None, |sel| {
                    selectable_row(ui, sel, active, |ui| {
                        icon_label(ui, icons::PaintedIcon::Folder, &name, egui::Sense::click())
                    })
                });
                if row.clicked() {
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
                let response = nav.row(file.clone(), 0, None, |sel| {
                    selectable_row(ui, sel, active, |ui| {
                        icon_label(ui, file_icon, &name, egui::Sense::click())
                    })
                });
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
    // A text field keeps its own arrows and Enter.
    let free = ui.memory(|m| m.focused().is_none());
    let keys = BrowserKeys {
        arrows: free,
        enter: free,
        sideways: false,
    };
    let out = nav.finish(ui.ctx(), Some(keys));
    match nav.selected.clone() {
        Some(path) if out.enter && dirs.contains(&path) => *current_dir = path,
        Some(path) if out.enter => picked = Some(path),
        Some(path) if out.moved && pick_on_double_click => *selected = Some(path),
        _ => {}
    }
    ui.data_mut(|d| d.insert_temp(nav_id, nav));
    picked
}

/// A polled cache of `V`s that lives in egui memory, one per value type, so the pickers and
/// the preset bar share it without the app owning a field.
pub(crate) fn shared_cache<V: Send + Sync + 'static>(
    ctx: &egui::Context,
) -> std::sync::Arc<std::sync::Mutex<PolledCache<V>>> {
    type Shared<V> = std::sync::Arc<std::sync::Mutex<PolledCache<V>>>;
    ctx.data_mut(|d| {
        d.get_temp_mut_or_insert_with(egui::Id::new("shared_polled_cache"), Shared::<V>::default)
            .clone()
    })
}

/// The entries of `dir`, kept until the folder's mtime moves (a read and a stat per entry
/// otherwise) or no picker is open (`forget_unread_listings`); `forget_dir_entries` after the
/// app writes into it. The drive list has no mtime to watch and is read each time, so a stick
/// plugged in shows.
pub(super) fn cached_listing(ui: &egui::Ui, dir: &Path) -> std::sync::Arc<DirEntries> {
    if is_drive_list(dir) {
        return std::sync::Arc::new(browse_entries(dir));
    }
    ui.data_mut(|d| d.insert_temp(egui::Id::new(LISTING_READ), true));
    let now = ui.input(|i| i.time);
    let cache = shared_cache::<std::sync::Arc<DirEntries>>(ui.ctx());
    let mut cache = cache.lock_ignore_poison();
    cache.sweep(now);
    cache
        .get_or_load(dir, || std::sync::Arc::new(read_dir_entries(dir)))
        .clone()
}

const LISTING_READ: &str = "picker_listing_read";

/// Once a frame: with no listing read since the last call every picker is closed, and the next
/// one opened reads its folder afresh (FAT does not move a folder's mtime for a new file).
pub(crate) fn forget_unread_listings(ctx: &egui::Context) {
    let read = ctx.data_mut(|d| d.remove_temp::<bool>(egui::Id::new(LISTING_READ)));
    if read.is_none() {
        shared_cache::<std::sync::Arc<DirEntries>>(ctx)
            .lock_ignore_poison()
            .clear();
    }
}

/// The app just wrote into `dir` (a saved preset, a new folder): its listing is read again.
pub(crate) fn forget_dir_entries(ui: &egui::Ui, dir: &Path) {
    shared_cache::<std::sync::Arc<DirEntries>>(ui.ctx())
        .lock_ignore_poison()
        .invalidate(dir);
}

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
/// forget to pass). Purely a function of `dir` — the caller owns all persisted state (which
/// directory is currently shown, whether the picker is even open) and decides what a
/// `Confirmed` pick means; the New folder dialog's own state lives in egui memory.
///
/// `entry_label` is the one deliberate escape hatch: it turns a subfolder's own name into the
/// row's text — the New/Open picker's "(project)" marker on a song folder and the song's name
/// without its extension, which this shared widget has no business knowing about (that's a
/// project-browser concept, not a generic folder-browsing one). Callers with nothing to
/// change pass `|_, name| name`.
///
/// `pickable` marks folders that are chosen as a whole rather than
/// browsed into (a project, for Open): like a file in a file dialog, a
/// click highlights one (`Select`, shown via `selected`) and a
/// double-click confirms it; a plain file is listed only if `pickable` takes it (a package, for
/// Open). The confirm button acts on `selected` if
/// set, else on `dir`, and is enabled per `confirm_enabled`. Callers
/// that only pick plain folders pass `|_| false`, `None`, `true`.
/// `dismiss_label` names the button beside it that answers `Cancel`
/// ("Cancel" for a picker, "Close" where it closes a whole dialog).
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_folder_browser(
    ui: &mut egui::Ui,
    dir: &Path,
    scroll_id: impl std::hash::Hash,
    entry_label: impl Fn(&Path, String) -> String,
    pickable: impl Fn(&Path) -> bool,
    selected: Option<&Path>,
    confirm_label: &str,
    confirm_enabled: bool,
    dismiss_label: &str,
) -> FolderPick {
    let listed = draw_folder_list(ui, dir, scroll_id, entry_label, pickable, selected);
    let confirm_enabled = confirm_enabled && !is_drive_list(dir);
    ui.separator();
    match draw_confirm_row(ui, confirm_label, confirm_enabled, dismiss_label) {
        Some(true) => FolderPick::Confirmed(selected.unwrap_or(dir).to_path_buf()),
        Some(false) => FolderPick::Cancel,
        None => listed,
    }
}

/// The confirm button and the one beside it that dismisses: which was clicked.
pub(crate) fn draw_confirm_row(
    ui: &mut egui::Ui,
    confirm_label: &str,
    confirm_enabled: bool,
    dismiss_label: &str,
) -> Option<bool> {
    ui.horizontal(|ui| {
        let confirm = crate::ui::widgets::pill_button_enabled(ui, confirm_label, confirm_enabled);
        let dismiss = crate::ui::widgets::pill_button(ui, dismiss_label);
        (confirm.clicked() || dismiss.clicked()).then(|| confirm.clicked())
    })
    .inner
}

/// `draw_folder_browser` without its buttons: the way up, the folders of `dir` in a list of one
/// height (it scrolls); the New folder button sits at the right end of the way-up line.
pub(crate) fn draw_folder_list(
    ui: &mut egui::Ui,
    dir: &Path,
    scroll_id: impl std::hash::Hash,
    entry_label: impl Fn(&Path, String) -> String,
    pickable: impl Fn(&Path) -> bool,
    selected: Option<&Path>,
) -> FolderPick {
    let mut result = FolderPick::None;
    let modal_id = new_folder_modal_id(&scroll_id);
    // The caller's marks look inside a folder, which on a sleeping drive would stall.
    let at_drives = is_drive_list(dir);
    let pickable = |p: &Path| !at_drives && pickable(p);
    ui.horizontal(|ui| {
        if at_drives {
            return;
        }
        if super::super::widgets::pill_button(ui, icons::UP_DIR)
            .on_hover_text(texts::text("browser.up_one_directory"))
            .clicked()
        {
            if let Some(up) = up_from(dir, &drives()) {
                result = FolderPick::BrowseInto(up);
            }
        }
        let height = ui.spacing().interact_size.y;
        let button_width = height * 1.8;
        let path_width = ui.available_width() - button_width - ui.spacing().item_spacing.x;
        ui.allocate_ui_with_layout(
            egui::vec2(path_width, height),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| ui.add(egui::Label::new(dir.display().to_string()).truncate()),
        );
        if new_folder_button(ui, egui::vec2(button_width, height)).clicked() {
            ui.data_mut(|d| d.insert_temp(modal_id, NewFolderState::default()));
        }
    });
    ui.separator();
    let nav_id = egui::Id::new(("folder_list_nav", &scroll_id));
    let mut nav: TreeNav<PathBuf> = ui.data(|d| d.get_temp(nav_id)).unwrap_or_default();
    nav.begin();
    // The caller's pick is where the arrows start, unless they sit on a folder that only browses.
    if let Some(picked) = selected {
        if nav.selected.as_deref().is_none_or(&pickable) {
            nav.selected = Some(picked.to_path_buf());
        }
    }
    let active = nav.active;
    egui::ScrollArea::vertical()
        .id_salt(&scroll_id)
        .max_height(220.0)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let entries = cached_listing(ui, dir);
            if entries.is_empty() && dir.has_root() && dir.parent().is_none() {
                ui.weak("This drive is empty or cannot be read.");
            }
            let mut dirs: Vec<PathBuf> = entries
                .iter()
                .filter(|(p, is_dir)| *is_dir || pickable(p))
                .map(|(p, _)| p.clone())
                .collect();
            crate::natural_order::sort_paths(&mut dirs);
            for d in dirs {
                let name = folder_name(&d);
                let label = if at_drives {
                    name
                } else {
                    entry_label(&d, name)
                };
                let row = nav.row(d.clone(), 0, None, |sel| {
                    selectable_row(ui, sel, active, |ui| {
                        icon_label(ui, icons::PaintedIcon::Folder, &label, egui::Sense::click())
                    })
                });
                if pickable(&d) {
                    match list_click(ui, egui::Id::new(("folder_browser", &d)), &row) {
                        ListClick::Double => result = FolderPick::Confirmed(d),
                        ListClick::Single => result = FolderPick::Select(d),
                        ListClick::None => {}
                    }
                } else if row.clicked() {
                    result = FolderPick::BrowseInto(d);
                }
            }
        });
    let out = nav.finish(ui.ctx(), None);
    if let Some(d) = nav.selected.clone() {
        match (out.enter, out.moved && pickable(&d)) {
            (true, _) if pickable(&d) => result = FolderPick::Confirmed(d),
            (true, _) => result = FolderPick::BrowseInto(d),
            (_, true) => result = FolderPick::Select(d),
            _ => {}
        }
    }
    ui.data_mut(|d| d.insert_temp(nav_id, nav));
    if let Some(mut state) = ui.data(|d| d.get_temp::<NewFolderState>(modal_id)) {
        match draw_new_folder_modal(ui.ctx(), modal_id, dir, &mut state) {
            None => ui.data_mut(|d| {
                d.insert_temp(modal_id, state);
            }),
            Some(made) => {
                forget_new_folder_dialog(ui.ctx(), &scroll_id);
                if let Some(folder) = made {
                    forget_dir_entries(ui, dir);
                    result = FolderPick::BrowseInto(folder);
                }
            }
        }
    }
    result
}

/// The New folder dialog's state in egui memory: the typed name, whether its field has been
/// focused yet, and why the last OK failed.
#[derive(Clone, Default)]
struct NewFolderState {
    name: String,
    focused: bool,
    error: Option<String>,
}

fn new_folder_modal_id(scroll_id: &impl std::hash::Hash) -> egui::Id {
    egui::Id::new(("new_folder_modal", scroll_id))
}

/// Drops a New folder dialog left open by a browser whose window closed.
pub(crate) fn forget_new_folder_dialog(ctx: &egui::Context, scroll_id: &impl std::hash::Hash) {
    let id = new_folder_modal_id(scroll_id);
    ctx.data_mut(|d| d.remove_temp::<NewFolderState>(id));
}

/// The small pill that opens the New folder dialog: the drawn folder icon and a plus.
fn new_folder_button(ui: &mut egui::Ui, size: egui::Vec2) -> egui::Response {
    let accent = crate::theme::palette().daw_accent;
    crate::ui::widgets::pill_painted(ui, size, false, accent, true, |painter, rect, color| {
        let side = rect.height() * 0.7;
        let icon = egui::Rect::from_center_size(
            rect.center() - egui::vec2(side * 0.4, 0.0),
            egui::Vec2::splat(side),
        );
        icons::paint_icon(painter, icon, icons::PaintedIcon::Folder, color);
        painter.text(
            egui::pos2(icon.right() + 2.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            "+",
            egui::FontId::proportional(crate::UI_FONT_SIZE),
            color,
        );
    })
    .on_hover_text(texts::text("browser.new_folder"))
}

/// Why `name` cannot be a new folder in `dir`; `None` for an empty name (OK stays off, nothing
/// to say yet) and for a usable one.
fn new_folder_refusal(dir: &Path, name: &str) -> Option<String> {
    if name.is_empty() {
        None
    } else if name.contains(['/', '\\']) || name == "." || name == ".." {
        Some(texts::text("browser.new_folder_refused").to_string())
    } else if dir.join(name).exists() {
        Some(format!("\"{name}\" is already there."))
    } else {
        None
    }
}

/// The "Create new folder" modal. `None` while it is open; `Some(Some(folder))` once OK made
/// `folder` (Enter does the same), `Some(None)` after Cancel or Escape.
fn draw_new_folder_modal(
    ctx: &egui::Context,
    id: egui::Id,
    dir: &Path,
    NewFolderState {
        name,
        focused,
        error,
    }: &mut NewFolderState,
) -> Option<Option<PathBuf>> {
    let refusal = new_folder_refusal(dir, name.trim());
    let usable = !name.trim().is_empty() && refusal.is_none();
    let shown = refusal.or_else(|| error.clone());
    let (mut ok, mut cancel) = (false, false);
    crate::ui::widgets::modal_window(ctx, id, "Create new folder").show(ctx, |ui| {
        let field = crate::ui::widgets::flat_field(ui, |ui| ui.text_edit_singleline(name));
        if !std::mem::replace(focused, true) {
            field.request_focus();
        }
        ok = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if field.changed() {
            *error = None;
        }
        if let Some(shown) = shown {
            ui.colored_label(crate::theme::palette().status_error, shown);
        }
        ui.horizontal(|ui| {
            ok |= crate::ui::widgets::pill_button_enabled(ui, "OK", usable).clicked();
            cancel = crate::ui::widgets::pill_button(ui, "Cancel").clicked();
        });
    });
    cancel |= ctx.input(|i| i.key_pressed(egui::Key::Escape));
    if ok && usable {
        let folder = dir.join(name.trim());
        match std::fs::create_dir(&folder) {
            Ok(()) => return Some(Some(folder)),
            Err(e) => {
                let fill = texts::fill(
                    "browser.new_folder_failed",
                    &[("name", &name.trim()), ("error", &e)],
                );
                *error = Some(fill);
            }
        }
    }
    cancel.then_some(None)
}
