//! The preset bar every bundled instrument panel with presets draws at
//! its top (arrows, name box, Init, Save) and its Save dialog: one
//! implementation, so a fix reaches every synth at once. The name box opens
//! the picker (`preset_picker.rs`). Panels hand it a `PickerSource`, which
//! for presets alone is the `PresetTarget` (plugin id, controls and the
//! editor window's `PresetHost`); the file format lives in `presets.rs`.
//!
//! A plugin whose presets carry its `clap.state` (`presets::preset_
//! carries_state`) gets it saved beside the params, and on load the
//! state goes in first and the params after, so the readable params win
//! wherever a hand-edited file disagrees with its blob. A preset of such
//! a plugin without a state starts from the Init state instead, so the
//! result never depends on what was loaded before. Every state load runs
//! through the plugin's main-thread half, never an audio lock, and the
//! state it replaced goes to the window's undo (`PresetHost::state_
//! replaced`), so one load stays one undo step.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui;

use super::file_browser::{cached_listing, FileTest};
use super::icons;
use super::library_dialog::{folder_name, LibraryEdit};
use super::preset_picker::{self, Details, Libraries, More, PickerSource, Place};
use super::widgets::{callout, callout_size, dialog_popup_with, CalloutKind, PILL_HEIGHT};
use crate::load_safety::LoadWarnings;
use crate::param_undo::{load_state_as_user_edit, StateAccess};
use crate::{effects, parameters, presets, settings};

/// What the preset bar reads and writes: one plugin instance's id and
/// controls, and the editor window hosting it.
pub(crate) struct PresetTarget<'a> {
    pub(crate) plugin_id: &'a str,
    pub(crate) controls: &'a [effects::EffectControl],
    /// `None` outside an editor window (a layout probe): presets then
    /// load and save their params only.
    pub(crate) host: Option<&'a dyn PresetHost>,
}

/// The editor window's side of the preset bar: the plugin's `clap.state`
/// through its main-thread half, and where the bar reports.
pub(crate) trait PresetHost: StateAccess {
    /// The plugin's state as instantiated (`ClapMainThread::remember_
    /// init_state`), for Init.
    fn init_state(&self) -> Option<Vec<u8>>;
    /// A state load replaced `before`: the window's undo restores it.
    fn state_replaced(&self, before: Vec<u8>);
    /// A load or Init changed the bar's own state (the loaded preset's file
    /// and fields) from `before`: the same undo step restores it.
    fn bar_replaced(&self, before: BarSnapshot);
    /// A message for the status bar.
    fn report(&self, message: String);
    /// The files the last state load referred to but couldn't load (the
    /// Drum Kit's pad samples), as "what: path"; empty for most plugins.
    fn missing_files(&self) -> Vec<String>;
    /// Reads the parameters' names and values anew, after a state load and before values are
    /// saved by name (the SoundFont Player renames its knobs per file). `false` while they are
    /// not the state's and none may be saved.
    fn params_current(&self, _controls: &[effects::EffectControl]) -> bool {
        true
    }
}

/// Loads `bytes` as the plugin's state, handing the state it replaces to
/// the window's undo. `false` if the plugin rejected it.
fn load_state(target: &PresetTarget<'_>, host: &dyn PresetHost, bytes: &[u8]) -> bool {
    let before = host.save_state();
    if !load_state_as_user_edit(host, bytes, target.controls) {
        return false;
    }
    if let Some(before) = before {
        host.state_replaced(before);
    }
    true
}

// Preset load/save: `plans/20260922.PresetManagement.md` (gitignored
// local plan notes, not in this tree). A menu bar above the plugin
// content, matching Drum Kit's own "buttons first, content below"
// convention (`drumkit_ui.rs::draw_panel`) rather than a separate
// `TopBottomPanel` -- Init/Load/Save are just the first row drawn.

/// What is loaded: the preset last loaded or saved, or Init. The bar shows
/// its name, the Save shortcut pre-fills the dialog from it instead of
/// opening blank, and Save knows from its folder whether to target Factory
/// (`presets::save_target_dir`). The song saves the file alone.
#[derive(Clone, Default, PartialEq, Debug)]
struct LastPreset {
    /// The file; `None` after Init.
    path: Option<PathBuf>,
    author: String,
    category: String,
    comment: String,
}

impl LastPreset {
    fn name(&self) -> String {
        match &self.path {
            Some(path) => file_name_of(path),
            None => "Init".to_string(),
        }
    }

    /// The bar's line of info.
    fn info(&self) -> String {
        [&self.category, &self.author]
            .into_iter()
            .filter(|field| !field.is_empty())
            .cloned()
            .collect::<Vec<_>>()
            .join(" · ")
    }
}

/// A preset's or kit's name: its file's, without the extension.
fn file_name_of(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default()
}

/// The preset bar's state, `None` with nothing loaded. It lives with the instrument or
/// generator clip it names (`InstrumentHandle::bar`, `MidiClip::bar`), so it goes where
/// their parameters go; a window's undo keeps what a load replaced. Opaque to everything
/// but this file.
#[derive(Clone, Default, PartialEq, Debug)]
pub(crate) struct BarSnapshot(Option<Box<LastPreset>>);

impl BarSnapshot {
    /// The file `path` as what is loaded, with a preset's line of info read from it. A kit,
    /// or a file that is gone, has a name alone.
    pub(crate) fn of_file(path: &Path, plugin_id: &str) -> Self {
        let mut loaded = LastPreset {
            path: Some(path.to_path_buf()),
            ..Default::default()
        };
        // A song may name any path: only a preset that is a plain file is read.
        let preset = (presets::is_preset_file(plugin_id, path) && path.is_file())
            .then(|| presets::load_preset(path, plugin_id));
        if let Some(preset) = preset.flatten() {
            loaded.author = preset.author;
            loaded.category = preset.category;
            loaded.comment = preset.comment;
        }
        BarSnapshot(Some(Box::new(loaded)))
    }

    /// The loaded file, `None` with nothing loaded or after Init.
    pub(crate) fn path(&self) -> Option<&Path> {
        self.0.as_ref()?.path.as_deref()
    }

    /// As the song in `dir` stores it: the file, relative inside the song; "" after Init.
    pub(crate) fn to_stored(&self, dir: &Path) -> Option<String> {
        let path = self.0.as_ref()?.path.as_deref();
        Some(path.map_or_else(String::new, |path| crate::project::relative_to(dir, path)))
    }

    /// `to_stored` back, a path that leaves the song's folder reported under `owner`.
    pub(crate) fn from_stored(
        stored: Option<&str>,
        dir: &Path,
        plugin_id: &str,
        owner: &str,
        warnings: &mut LoadWarnings,
    ) -> Self {
        match stored {
            None => BarSnapshot(None),
            Some("") => BarSnapshot(Some(Box::default())),
            Some(stored) => {
                crate::load_safety::project_file_path(dir, stored, true, owner, warnings)
                    .map_or_else(Self::default, |path| Self::of_file(&path, plugin_id))
            }
        }
    }

    /// The shown preset name ("" with none).
    #[cfg(test)]
    pub(crate) fn name(&self) -> String {
        self.0.as_ref().map_or_else(String::new, |last| last.name())
    }
}

/// What the bar of `target` shows.
fn shown(target: &PresetTarget<'_>) -> BarSnapshot {
    let shown = target.host.map(|host| host.bar_snapshot());
    shown.unwrap_or_default()
}

/// The loaded file of `target`'s bar, `None` with none loaded and after Init.
pub(super) fn loaded_path(target: &PresetTarget<'_>) -> Option<PathBuf> {
    shown(target).0?.path
}

/// Records a load the bar does not read itself (a kit) as what is loaded.
pub(super) fn show_loaded(target: &PresetTarget<'_>, path: &Path) {
    replace_bar(target, BarSnapshot::of_file(path, target.plugin_id));
}

/// Sets the bar state to `after`, handing what it replaced to the window's
/// undo when it differs.
fn replace_bar(target: &PresetTarget<'_>, after: BarSnapshot) {
    let Some(host) = target.host else {
        return;
    };
    let before = host.bar_snapshot();
    if before != after {
        host.set_bar(&after);
        host.bar_replaced(before);
    }
}

/// The Save dialog's own in-progress field values, kept in `ui.memory`
/// between frames while the popup is open. No library/folder fields any
/// more (removed on request, "it is confusing") -- `target_dir` is
/// resolved once, when Save is opened (`presets::save_target_dir`), and
/// shown as a plain caption rather than something to choose.
#[derive(Clone, Default)]
struct SaveDraft {
    target_dir: PathBuf,
    name: String,
    author: String,
    category: String,
    comment: String,
    error: Option<String>,
    /// `Some(path)` once Save has found a same-name preset already
    /// there (case-insensitively) and is waiting for Overwrite/Cancel;
    /// `path` is the *actual* on-disk file, which may differ in case
    /// from what was typed -- confirming overwrites that exact file,
    /// never creates a second, differently-cased one next to it (ext4
    /// is case-sensitive; NTFS/APFS aren't, so this can't be skipped
    /// just because Linux alone would tolerate it).
    confirm_overwrite: Option<PathBuf>,
}

/// Resets every control to the plugin's own declared default
/// (`EffectControl::default`, the same value a knob's own double-click
/// reset already uses), replacing "browse to the
/// bundled Init preset and load it" ("I do not want people to Load the
/// init state of our Synth"). Reads straight off each control rather
/// than applying the bundled `Init.<ext>` file, so it works identically
/// even if that file were ever missing from a checkout; `Init.<ext>`'s
/// own content is written to match these same defaults, but is no
/// longer the mechanism this button uses. A plugin whose presets carry
/// its state loads its Init state instead, which also resets what its
/// params can't express; not the SoundFont Player's, whose file Init keeps
/// (`presets::init_loads_state`).
fn reset_to_init(ui: &egui::Ui, target: &PresetTarget<'_>, last_id: egui::Id) {
    // The panel's own state (a browse dialog's status line) can't be reached
    // from here: it takes this flag (`take_init_done`) on its next draw.
    ui.memory_mut(|m| m.data.insert_temp(init_done_id(last_id), true));
    // Init is no preset: the box says so, with the undo step that restores the name.
    replace_bar(target, BarSnapshot(Some(Box::default())));
    if presets::init_loads_state(target.plugin_id) {
        if let Some(host) = target.host {
            if let Some(init) = host.init_state() {
                if load_state(target, host, &init) {
                    return;
                }
                host.report("Init: the plugin rejected its own start-up state.".to_string());
            }
        }
    }
    for control in target.controls {
        parameters::apply_user_edit(control, control.default());
    }
}

fn init_done_id(last_id: egui::Id) -> egui::Id {
    last_id.with("init_done")
}

/// Whether Init ran since the last call, for the bar `salt`: a panel clears
/// what Init should leave blank (the Drum Kit's browse status lines).
pub(crate) fn take_init_done(ui: &egui::Ui, salt: usize) -> bool {
    let id = init_done_id(egui::Id::new((salt, "preset_last")));
    ui.memory_mut(|m| m.data.remove_temp::<bool>(id))
        .unwrap_or(false)
}

/// The size of the picker or Save dialog open under the bar `salt`: what a window smaller
/// than they are has to make room for.
pub(super) fn popup_size(ui: &egui::Ui, salt: usize) -> Option<egui::Vec2> {
    let last_id = egui::Id::new((salt, "preset_last"));
    let save_id = egui::Id::new((salt, "preset_save_open"));
    let save_open = ui.memory(|m| m.data.get_temp::<bool>(save_id)) == Some(true);
    let area = if preset_picker::is_open(ui, last_id) {
        preset_picker::area_id(last_id)
    } else if save_open {
        save_id.with("area")
    } else {
        return None;
    };
    ui.memory(|m| m.area_rect(area)).map(|rect| rect.size())
}

/// The bar itself: arrows around the name box, a line of info, Init and
/// Save. Returns the row's own rect so the panel can add its height back
/// into its total measured size (it's drawn outside the `ScrollArea` whose
/// own `content_size` that measurement otherwise relies on).
///
/// `extra` draws a panel's own button right after Save, one ordinary
/// item spacing away (on the Drum Kit, "Export kit…").
pub(crate) fn preset_bar(
    ui: &mut egui::Ui,
    source: &dyn PickerSource,
    salt: usize,
    extra: Option<&mut dyn FnMut(&mut egui::Ui)>,
) -> egui::Rect {
    let target = source.target();
    let plugin_id = target.plugin_id;
    // A plain `ui.memory().data` boolean, not `egui::Memory`'s own
    // single-slot `open_popup`/`is_popup_open`/`close_popup` -- see
    // `widgets::dialog_popup_with`'s own doc comment for why: a
    // `ComboBox` opened inside a dialog built on that single slot (the
    // Save dialog's own Category dropdown) steals it and closes the
    // whole dialog, reported live.
    let save_open_id = egui::Id::new((salt, "preset_save_open"));
    let draft_id = egui::Id::new((salt, "preset_save_draft"));
    let last_id = egui::Id::new((salt, "preset_last"));

    source.settle(ui);

    ui.horizontal(|ui| {
        let spacing = ui.spacing().item_spacing.x;
        ui.spacing_mut().item_spacing.x = BAR_GAP;
        // The glyph is centred in half a cell, so the padding (wider than that with the
        // breathing room) is dropped for the arrows alone.
        let arrow = (BAR_CELL - BAR_GAP) / 2.0;
        let padding = ui.spacing().button_padding.x;
        ui.spacing_mut().button_padding.x = 0.0;
        let previous = cell_button(ui, PREVIOUS_GLYPH, arrow)
            .on_hover_text(crate::texts::text("preset.previous"));
        ui.spacing_mut().button_padding.x = padding;
        let loaded = shown(target).0;
        let status = source.status(ui);
        let name = loaded.as_ref().map(|last| last.name());
        let name = name.or(status.unloaded_name);
        let filling = loading_share(ui, last_id, status.loading).map(|share| {
            let shade = super::tracks::dark(ui.visuals().selection.bg_fill);
            (share, shade)
        });
        let mut name_box = super::widgets::pill_filling(
            ui,
            name.as_deref().unwrap_or("No preset"),
            egui::vec2(NAME_WIDTH, PILL_HEIGHT),
            preset_picker::is_open(ui, last_id),
            crate::theme::palette().daw_accent,
            filling,
        );
        if let Some(name) = name {
            name_box = name_box.on_hover_text(name); // not a text: the preset's own name
        }
        ui.spacing_mut().button_padding.x = 0.0;
        let next =
            cell_button(ui, NEXT_GLYPH, arrow).on_hover_text(crate::texts::text("preset.next"));
        ui.spacing_mut().button_padding.x = padding;
        let nothing_to_step = (previous.clicked() || next.clicked())
            && !preset_picker::step(ui, source, last_id, next.clicked());
        if name_box.clicked() {
            if preset_picker::is_open(ui, last_id) {
                preset_picker::close(ui, last_id);
            } else {
                preset_picker::open(ui, source, last_id);
            }
        }
        preset_picker::draw(ui, &name_box, source, last_id);
        // Opened after the draw: the arrow's own click would close it as one outside.
        if nothing_to_step {
            preset_picker::open(ui, source, last_id);
        }
        let info = status
            .info
            .unwrap_or_else(|| loaded.map(|loaded| loaded.info()).unwrap_or_default());
        info_slot(ui, info, status.mark, salt);
        if cell_button(ui, "Init", BAR_CELL)
            .on_hover_text(crate::texts::text("preset.reset_all"))
            .clicked()
        {
            reset_to_init(ui, target, last_id);
        }

        let save_resp = cell_button(ui, "Save", BAR_CELL);
        // egui's own platform-abstracted primary modifier: Cmd+S on Mac,
        // Ctrl+S on Windows/Linux, no hand-rolled per-OS branching.
        // Scoped to this viewport automatically -- `ui.input_mut` here
        // only ever sees this plugin editor's own separate OS window's
        // key events, never the main window's.
        let shortcut = ui.input_mut(|i| {
            i.consume_shortcut(&egui::KeyboardShortcut::new(
                egui::Modifiers::COMMAND,
                egui::Key::S,
            ))
        });
        if save_resp.clicked() || shortcut {
            preset_picker::close(ui, last_id);
            let last = shown(target).0.unwrap_or_default();
            let author = if last.author.is_empty() {
                settings::load_default_preset_author().unwrap_or_default()
            } else {
                last.author.clone()
            };
            let loaded_from = last.path.as_deref().and_then(Path::parent);
            let draft = SaveDraft {
                target_dir: presets::save_target_dir(plugin_id, loaded_from),
                name: last.path.as_deref().map(file_name_of).unwrap_or_default(),
                author,
                category: last.category.clone(),
                comment: last.comment.clone(),
                error: None,
                confirm_overwrite: None,
            };
            ui.memory_mut(|m| {
                m.data.insert_temp(draft_id, draft);
                m.data.insert_temp(save_open_id, true);
            });
        }
        draw_save_popup(ui, &save_resp, source, save_open_id, draft_id, last_id);
        ui.spacing_mut().item_spacing.x = spacing;
        if let Some(extra) = extra {
            extra(ui);
        }
    })
    .response
    .rect
}

/// A bar button's width: the Drum Kit's pad side, which every panel's bar
/// shares.
pub(crate) const BAR_CELL: f32 = 56.0 * 1.1;
/// The gap between bar buttons, the Drum Kit's pad spacing.
pub(crate) const BAR_GAP: f32 = 6.0;
/// The name box, the same in every panel; a longer name is cut.
const NAME_WIDTH: f32 = 220.0;
/// The line of info, a longer one cut; its place is kept while there is none, so Init and
/// Save never move.
const INFO_WIDTH: f32 = 130.0;
/// The whole bar: the arrows around the name box, the info, Init and Save.
pub(crate) const BAR_WIDTH: f32 = 3.0 * BAR_CELL + 4.0 * BAR_GAP + NAME_WIDTH + INFO_WIDTH;

/// A load shows in the name box only once it takes this long, seconds.
const LOADING_AFTER: f64 = 0.2;

/// The share of the name box to fill for a load `share` of the way.
fn loading_share(ui: &egui::Ui, last_id: egui::Id, share: Option<f32>) -> Option<f32> {
    let since_id = last_id.with("loading_since");
    let Some(share) = share else {
        ui.memory_mut(|m| m.data.remove::<f64>(since_id));
        return None;
    };
    let now = ui.input(|i| i.time);
    let since = ui.memory_mut(|m| *m.data.get_temp_mut_or_insert_with(since_id, || now));
    crate::ui::pace::keep_moving(ui.ctx(), crate::ui::pace::Pace::Motion);
    (now - since >= LOADING_AFTER).then_some(share)
}

fn info_slot(ui: &mut egui::Ui, info: String, mark: Option<(CalloutKind, String)>, salt: usize) {
    let size = egui::vec2(INFO_WIDTH, PILL_HEIGHT);
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let mut room = INFO_WIDTH;
    if let Some((kind, text)) = mark {
        let width = callout_size(ui, kind).x;
        room -= width + BAR_GAP;
        let cell = egui::Rect::from_min_max(egui::pos2(rect.right() - width, rect.top()), rect.max);
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(cell));
        callout(&mut child, (salt, "bar_mark"), kind, &text);
    }
    if info.is_empty() {
        return;
    }
    let font = egui::TextStyle::Body.resolve(ui.style());
    let color = ui.visuals().weak_text_color();
    let mut job = egui::text::LayoutJob::simple_singleline(info.clone(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(room);
    let galley = ui.painter().layout_job(job);
    let at = egui::pos2(rect.left(), rect.center().y - galley.size().y / 2.0);
    ui.painter().galley(at, galley, color);
    let text = egui::Rect::from_min_size(rect.min, egui::vec2(room, rect.height()));
    ui.interact(text, ui.id().with("bar_info"), egui::Sense::hover())
        .on_hover_text(info); // not a text: what the line itself says
}

/// A bar button exactly `width` wide.
fn cell_button(ui: &mut egui::Ui, label: &str, width: f32) -> egui::Response {
    super::widgets::button_pill(ui, label, false, width)
}

/// The arrow buttons' glyphs (checked present in egui's bundled fonts by
/// `step_glyphs_are_in_the_font`).
const PREVIOUS_GLYPH: &str = "\u{25C2}";
const NEXT_GLYPH: &str = "\u{25B8}";

/// A row of "Where" that is always listed.
fn listed_place(name: &str, root: PathBuf) -> Place {
    Place {
        name: name.to_string(),
        root,
        only_with_files: false,
    }
}

/// The sample libraries and the online download folders, each listed once it holds a file the
/// picker takes.
pub(super) fn library_places(ui: &egui::Ui) -> Vec<Place> {
    let place = |name, root| Place {
        name,
        root,
        only_with_files: true,
    };
    let libraries = settings::load_sample_libraries().into_iter();
    let mut places: Vec<Place> = libraries.map(|lib| place(lib.name, lib.path)).collect();
    // A folder per service; the half-downloaded ones lie in a hidden folder.
    let downloads = crate::online_libraries::default_download_root();
    let mut services: Vec<PathBuf> = cached_listing(ui, &downloads)
        .iter()
        .filter(|(_, is_dir)| *is_dir)
        .map(|(path, _)| path.clone())
        .collect();
    crate::natural_order::sort_paths(&mut services);
    places.extend(services.into_iter().map(|at| place(folder_name(&at), at)));
    places
}

/// The sample libraries, as "Manage libraries…" edits them.
pub(super) fn sample_libraries() -> Libraries {
    Libraries {
        title: "Sample Libraries",
        noun: "sample",
        rows: settings::load_sample_libraries()
            .into_iter()
            .map(|l| (l.name, l.path))
            .collect(),
    }
}

/// The SoundFonts `takes` accepts beside `target`'s own presets.
pub(super) fn sound_font_test(target: &PresetTarget<'_>, takes: fn(&Path) -> bool) -> FileTest {
    let preset = target.file_test();
    Arc::new(move |path| takes(path) || preset(path))
}

/// Factory (when it exists) and the always-present User folder.
pub(super) fn own_places(plugin_id: &str) -> Vec<Place> {
    let factory = presets::factory_preset_dir(plugin_id);
    let mut places: Vec<Place> = factory
        .map(|dir| listed_place("Factory", dir))
        .into_iter()
        .collect();
    places.push(listed_place("User", presets::user_preset_dir(plugin_id)));
    places
}

/// Presets alone: their own folders and every configured library. The bundled
/// "Init" template is not listed: the Init button stands in for it.
impl PickerSource for PresetTarget<'_> {
    fn target(&self) -> &PresetTarget<'_> {
        self
    }

    fn places(&self, _ui: &egui::Ui) -> Vec<Place> {
        let mut places = own_places(self.plugin_id);
        let libraries = settings::load_preset_libraries(self.plugin_id).into_iter();
        places.extend(libraries.map(|lib| listed_place(&lib.name, lib.path)));
        places
    }

    fn file_test(&self) -> FileTest {
        let plugin_id = self.plugin_id.to_string();
        Arc::new(move |path| presets::is_listed_preset(&plugin_id, path))
    }

    fn start_dir(&self) -> PathBuf {
        presets::default_load_dir(self.plugin_id)
    }

    fn load(&self, _ui: &egui::Ui, path: &Path) {
        load_preset_file(path, self);
    }

    fn details(&self, path: &Path, library: &str) -> Details {
        let mut rows = vec![
            ("Name", file_name_of(path)),
            ("Library", library.to_string()),
        ];
        let more = match presets::load_preset(path, self.plugin_id) {
            Some(preset) => {
                rows.push(("Category", preset.category));
                rows.push(("Author", preset.author));
                More::Comment(preset.comment)
            }
            None => More::Unreadable,
        };
        Details { rows, more }
    }

    fn icon(&self) -> &'static str {
        icons::INSTRUMENT
    }

    fn libraries(&self) -> Libraries {
        Libraries {
            title: "Preset Libraries",
            noun: "preset",
            rows: settings::load_preset_libraries(self.plugin_id)
                .into_iter()
                .map(|l| (l.name, l.path))
                .collect(),
        }
    }

    fn edit_libraries(&self, _ctx: &egui::Context, edits: Vec<LibraryEdit>) {
        apply_preset_library_edits(self.plugin_id, edits);
    }
}

/// Applies `edits` to this plugin's preset libraries and saves them.
pub(crate) fn apply_preset_library_edits(plugin_id: &str, edits: Vec<LibraryEdit>) {
    if edits.is_empty() {
        return;
    }
    let mut libs = settings::load_preset_libraries(plugin_id);
    for edit in edits {
        match edit {
            LibraryEdit::Add { name, path } => {
                libs.push(settings::PresetLibraryEntry { name, path })
            }
            LibraryEdit::Rename { index, name } => {
                if let Some(lib) = libs.get_mut(index) {
                    lib.name = name;
                }
            }
            LibraryEdit::Remove(index) => {
                if index < libs.len() {
                    libs.remove(index);
                }
            }
        }
    }
    let _ = settings::save_preset_libraries(plugin_id, &libs);
}

/// Applies the preset at `path` to the synth (its state through the
/// plugin's main-thread half, then its params as plain atomic writes the
/// audio thread picks up, nothing locked) and records it as `LastPreset`.
/// `false` if the file couldn't be read as this plugin's preset; that,
/// and a state the plugin can't take, is reported to the status bar.
fn load_preset_file(path: &Path, target: &PresetTarget<'_>) -> bool {
    let name = file_name_of(path);
    let preset = match presets::read_preset(path, target.plugin_id) {
        Ok(preset) => preset,
        Err(reason) => {
            if let Some(host) = target.host {
                host.report(format!("Couldn't load preset \"{name}\": {reason}."));
            }
            return false;
        }
    };
    let mut warnings = LoadWarnings::default();
    let mut missing = LoadWarnings::default();
    apply_preset_state(target, &preset, &mut warnings, &mut missing);
    if let Some(host) = target.host {
        host.params_current(target.controls);
    }
    presets::apply_preset(&preset, target.controls);
    let messages: Vec<String> = [
        warnings.into_status_message(&format!("Preset \"{name}\" loaded its parameters only")),
        missing.into_status_message(&format!("Preset \"{name}\" is missing samples")),
    ]
    .into_iter()
    .flatten()
    .collect();
    if let (Some(host), false) = (target.host, messages.is_empty()) {
        host.report(messages.join(". "));
    }
    let last = LastPreset {
        path: Some(path.to_path_buf()),
        author: preset.author,
        category: preset.category,
        comment: preset.comment,
    };
    replace_bar(target, BarSnapshot(Some(Box::new(last))));
    true
}

/// Loads the preset file `path`, dropped on an editor window, as picking it in the window's
/// preset bar does (`load_preset_file`: the same reader, undo step and Status lines, and the
/// name the bar shows).
pub(crate) fn load_dropped_preset(path: &Path, target: &PresetTarget<'_>) {
    load_preset_file(path, target);
}

/// The state half of a preset load, before its params: the preset's own
/// state, or for a plugin whose presets carry one but this file has none
/// (or an unusable one), the Init state. A problem goes to `warnings`, a
/// file the state names but which couldn't be loaded to `missing`.
fn apply_preset_state(
    target: &PresetTarget<'_>,
    preset: &presets::PresetFile,
    warnings: &mut LoadWarnings,
    missing: &mut LoadWarnings,
) {
    let Some(host) = target.host else {
        return;
    };
    let state = preset.decoded_state().unwrap_or_else(|reason| {
        warnings.push(reason);
        None
    });
    if let Some(bytes) = state {
        if load_state(target, host, &bytes) {
            for file in host.missing_files() {
                missing.push(file);
            }
            return;
        }
        warnings.push("the plugin rejected its state");
    }
    if presets::init_loads_state(target.plugin_id) {
        if let Some(init) = host.init_state() {
            load_state(target, host, &init);
        }
    }
}

/// `Ok(None)`: the name is valid and nothing collides in `draft.target_
/// dir`, safe to save directly. `Ok(Some(path))`: a same-name preset
/// already exists there (case-insensitively, section 5/9 of the plan),
/// a confirm is needed before overwriting it. `Err`: the name itself is
/// invalid.
fn validate_and_check_save(draft: &SaveDraft, plugin_id: &str) -> Result<Option<PathBuf>, String> {
    presets::validate_preset_name(&draft.name)?;
    if !draft.target_dir.is_dir() {
        // Doesn't exist yet -- `save_preset` creates it, so there's
        // nothing it could already collide with.
        return Ok(None);
    }
    Ok(presets::find_existing_preset_case_insensitive(
        plugin_id,
        &draft.target_dir,
        draft.name.trim(),
    ))
}

/// Actually writes the preset: to `draft.confirm_overwrite`'s exact
/// path if a collision was already found and confirmed (so an
/// overwrite lands on the real, possibly differently-cased, existing
/// file rather than creating a second one beside it), else `draft.
/// target_dir` joined with the typed name. A plugin whose presets carry
/// its state has it read through its main-thread half; failing that, the
/// save fails rather than writing an incomplete preset.
fn perform_save(draft: &SaveDraft, target: &PresetTarget<'_>) -> Result<PathBuf, String> {
    let plugin_id = target.plugin_id;
    let path = match &draft.confirm_overwrite {
        Some(existing) => existing.clone(),
        None => draft.target_dir.join(format!(
            "{}.{}",
            draft.name.trim(),
            presets::preset_extension(plugin_id)
        )),
    };
    let state = if presets::preset_carries_state(plugin_id) {
        let host = target
            .host
            .ok_or("This window can't read the plugin's state.")?;
        let bytes = host
            .save_state()
            .ok_or("Couldn't read the plugin's state.")?;
        Some(presets::encode_state(&bytes))
    } else {
        None
    };
    // Beside a state, a file still coming in takes no values: they are the last one's.
    let current = target
        .host
        .is_none_or(|host| host.params_current(target.controls));
    let controls = if current { target.controls } else { &[] };
    let mut preset = presets::PresetFile::new(
        plugin_id.to_string(),
        draft.author.trim().to_string(),
        draft.category.clone(),
        draft.comment.trim().to_string(),
        presets::capture_params(controls),
    );
    preset.state = state;
    presets::save_preset(&path, &preset).map(|()| path)
}

/// The Save dialog: Name, Author (pre-filled from the remembered
/// default), Category (the fixed list) and Comment -- no library or
/// folder fields any more ("Let's ... Remove all the library
/// functionality for now from the Save menu; it is confusing"). `draft.
/// target_dir` (resolved once, when Save is opened -- see `preset_bar`)
/// decides where this lands, shown as a plain caption rather than
/// something to choose. Validates the name and checks for a case-
/// insensitive collision before ever confirming an overwrite.
fn draw_save_popup(
    ui: &mut egui::Ui,
    anchor: &egui::Response,
    source: &dyn PickerSource,
    open_id: egui::Id,
    draft_id: egui::Id,
    last_id: egui::Id,
) {
    let target = source.target();
    let plugin_id = target.plugin_id;
    let mut open: bool = ui.memory(|m| m.data.get_temp(open_id)).unwrap_or(false);
    if !open {
        return;
    }
    let mut draft: SaveDraft = ui.memory(|m| m.data.get_temp(draft_id)).unwrap_or_default();

    let mut close = false;
    let mut do_save = false;

    dialog_popup_with(ui, open_id.with("area"), &mut open, anchor, 260.0, |ui| {
        ui.strong("Save preset");
        ui.weak(format!("Saving to: {}", draft.target_dir.display()));
        ui.horizontal(|ui| {
            ui.label("Name");
            crate::ui::widgets::flat_field(ui, |ui| ui.text_edit_singleline(&mut draft.name));
        });
        ui.horizontal(|ui| {
            ui.label("Author");
            crate::ui::widgets::flat_field(ui, |ui| ui.text_edit_singleline(&mut draft.author));
        });
        ui.horizontal(|ui| {
            ui.label("Category");
            crate::ui::widgets::dropdown(
                ui,
                (open_id, "preset_category"),
                crate::ui::widgets::DropdownOpts::new(draft.category.clone()),
                |ui| {
                    for cat in presets::PRESET_CATEGORIES {
                        if ui.selectable_label(draft.category == cat, cat).clicked() {
                            draft.category = cat.to_string();
                        }
                    }
                },
            );
        });
        ui.label("Comment");
        ui.text_edit_multiline(&mut draft.comment);

        if let Some(err) = &draft.error {
            ui.colored_label(ui.visuals().error_fg_color, err);
        }

        if let Some(existing) = draft.confirm_overwrite.clone() {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                format!(
                    "\"{}\" already exists.",
                    existing.file_name().unwrap_or_default().to_string_lossy()
                ),
            );
            ui.horizontal(|ui| {
                if ui.button("Overwrite").clicked() {
                    do_save = true;
                }
                if ui.button("Cancel").clicked() {
                    draft.confirm_overwrite = None;
                }
            });
        } else {
            ui.horizontal(|ui| {
                if ui.button("Save").clicked() {
                    draft.error = None;
                    match validate_and_check_save(&draft, plugin_id) {
                        Ok(None) => do_save = true,
                        Ok(Some(existing)) => draft.confirm_overwrite = Some(existing),
                        Err(e) => draft.error = Some(e),
                    }
                }
                if ui.button("Cancel").clicked() {
                    close = true;
                }
            });
        }
    });

    if do_save {
        match perform_save(&draft, target) {
            Ok(path) => {
                let _ = settings::save_default_preset_author(&draft.author);
                let last = LastPreset {
                    path: Some(path),
                    author: draft.author.clone(),
                    category: draft.category.clone(),
                    comment: draft.comment.clone(),
                };
                if let Some(host) = target.host {
                    host.set_bar(&BarSnapshot(Some(Box::new(last))));
                    // The song saves the name, which no other edit may have marked.
                    crate::edit_history::note_edit();
                }
                preset_picker::forget(ui, source, last_id, &draft.target_dir);
                close = true;
            }
            Err(e) => draft.error = Some(e),
        }
    }

    if close {
        open = false;
    } else {
        ui.memory_mut(|m| m.data.insert_temp(draft_id, draft));
    }
    ui.memory_mut(|m| m.data.insert_temp(open_id, open));
}

/// Every text a frame painted, for checking a panel draws the preset bar.
#[cfg(test)]
pub(crate) fn painted_texts(draw: impl FnMut(&mut egui::Ui)) -> Vec<String> {
    fn collect(shape: &egui::Shape, out: &mut Vec<String>) {
        match shape {
            egui::Shape::Text(text) => out.push(text.galley.text().to_string()),
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| collect(s, out)),
            _ => {}
        }
    }
    let mut draw = draw;
    let ctx = crate::fonts::context();
    let out = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| draw(ui));
    });
    let mut texts = Vec::new();
    for clipped in &out.shapes {
        collect(&clipped.shape, &mut texts);
    }
    texts
}

/// Whether `texts` holds the bar's buttons, the arrows included.
#[cfg(test)]
pub(crate) fn shows_preset_bar(texts: &[String]) -> bool {
    ["Init", "Save", PREVIOUS_GLYPH, NEXT_GLYPH]
        .iter()
        .all(|label| texts.iter().any(|t| t == label))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effects::find_control;
    use crate::param_undo::{EditScope, GestureInput, ParamUndo};
    use crate::ui::effects_ui::InstrumentPresetHost;
    use crate::ui::panel_probe::probe_frame;
    use std::sync::Arc;
    use test_tmp::TestDir;

    type Loaded = (
        crate::SlimphonicApp,
        Arc<crate::InstrumentHandle>,
        Arc<crate::audio::TrackHandle>,
    );

    /// An app with one track playing `plugin_id`, its handle and engine
    /// track.
    fn track_with(plugin_path: &Path, plugin_id: &str) -> Loaded {
        let mut app = crate::SlimphonicApp::new(crate::fonts::context(), None, None);
        let idx = app.add_track_with_clap_plugin(plugin_path, plugin_id, "Probe");
        let crate::InstrumentSlot::Plugin(handle) = &app.tracks[idx].slot else {
            panic!("expected a Clap slot");
        };
        let handle = handle.clone();
        let track = app.tracks[idx].track.clone();
        (app, handle, track)
    }

    fn luthier() -> Loaded {
        track_with(&crate::bundled_luthier_path(), crate::BUNDLED_LUTHIER_ID)
    }

    /// How many Key/Vel sliders the Luthier's state has detached.
    fn detached(state: &[u8]) -> usize {
        let json: serde_json::Value = serde_json::from_slice(state).expect("Luthier state is JSON");
        json["detached"].as_array().expect("a detached list").len()
    }

    /// The preset bar of a Drum Kit in a host child (the user's pref sends a third-party copy
    /// out of process): Init, Load, Save and the editor's undo reach the plugin's state
    /// through `NativeGui`, and a load the user picked leaves the project unsaved.
    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn a_sandboxed_drum_kit_s_preset_bar_inits_loads_saves_and_undoes_its_state() {
        crate::settings::with_temp_config_home(|| {
            let mut rig = crate::plugin_sandbox::Rig::with_drum_kit("preset-bar");
            let idx = rig.track_index();
            let crate::InstrumentSlot::Plugin(handle) = &rig.app.tracks[idx].slot else {
                panic!("expected a plugin slot");
            };
            let handle = handle.clone();
            let controls = &handle.controls;
            let track = rig.app.tracks[idx].track.clone();
            assert!(
                track
                    .with_native_gui_mut(|gui| gui.as_sandboxed_mut().is_some())
                    .unwrap(),
                "the pref sends it out of process"
            );
            let host = InstrumentPresetHost::new(&track, None, Some(&handle));
            let target = PresetTarget {
                plugin_id: handle.plugin_id(),
                controls,
                host: Some(&host),
            };
            let start = host.save_state().expect("a state");
            assert_eq!(
                host.init_state(),
                Some(start.clone()),
                "Init is the start-up"
            );

            // A pad named in an in-process kit, its state loaded into the child's.
            let kick = {
                let mut kit = crate::plugin_source::PluginSource::clap(
                    &crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap"),
                    crate::BUNDLED_DRUMKIT_ID,
                )
                .instantiate_instrument("Drum Kit", 48_000, None, None)
                .unwrap();
                let gui = kit.native_gui.as_deref_mut().unwrap();
                assert!(gui.as_clap_main_mut().unwrap().set_drum_pad_name(0, "Kick"));
                gui.as_clap_main_mut().unwrap().save_state().unwrap()
            };
            assert!(crate::param_undo::StateAccess::load_state(&host, &kick));
            let named = host.save_state().unwrap();
            assert_ne!(named, start);

            let dir = TestDir::new("preset_ui_sandboxed");
            let draft = SaveDraft {
                target_dir: dir.to_path_buf(),
                name: "Kick".to_string(),
                ..Default::default()
            };
            perform_save(&draft, &target).expect("saves");
            let ext = presets::preset_extension(handle.plugin_id());
            let path = dir.join(format!("Kick.{ext}"));

            init(&target);
            assert_eq!(
                host.save_state().unwrap(),
                start,
                "Init restores the start-up"
            );
            host.replaced.take();

            rig.app.save.home = crate::app_state::ProjectHome::Saved(dir.to_path_buf());
            rig.app.mark_saved();
            assert!(!rig.app.has_unsaved_work());
            let epoch = track.instrument_state_dirty_epoch();
            let mut undo = ParamUndo::default();
            undo.bind(controls);
            let scope = EditScope::enter();
            assert!(load(&path, &target));
            undo.record_state_before(host.replaced.take().expect("undo state"), 0.0);
            undo.absorb(scope.finish(), controls, GestureInput::default());
            assert_eq!(
                host.save_state().unwrap(),
                named,
                "Save then Load round-trips"
            );
            assert!(host.status.take().is_none(), "nothing to report");
            assert!(
                track.instrument_state_dirty_epoch() > epoch,
                "the user's load"
            );
            assert!(rig.app.has_unsaved_work());

            assert!(undo.undo(controls, Some(&host)));
            assert_eq!(
                host.save_state().unwrap(),
                start,
                "undo restores the earlier state"
            );
        });
    }

    fn load(path: &Path, target: &PresetTarget<'_>) -> bool {
        load_preset_file(path, target)
    }

    fn init(target: &PresetTarget<'_>) {
        probe_frame(|ui| reset_to_init(ui, target, egui::Id::new("last")))
    }

    /// A Luthier slider detached from its macro lives only in the plugin's
    /// state, not in its param values: the preset carries that state,
    /// Init clears it, a load brings it back as one undo step, and undo
    /// and redo restore it either way.
    #[test]
    fn a_luthier_preset_round_trips_its_state_and_undo_restores_it() {
        let (_app, handle, track) = luthier();
        let host = InstrumentPresetHost::new(&track, None, Some(&handle));
        let target = PresetTarget {
            plugin_id: handle.plugin_id(),
            controls: &handle.controls,
            host: Some(&host),
        };
        let controls = target.controls;
        let slider = find_control(controls, "Protrusion key").expect("a Key/Vel slider");
        assert_eq!(detached(&host.save_state().unwrap()), 0, "fresh instance");
        parameters::apply_user_edit(slider, -0.77);
        assert_eq!(
            detached(&host.save_state().unwrap()),
            1,
            "dragging detaches"
        );

        let dir = TestDir::new("preset_ui_luthier");
        let draft = SaveDraft {
            target_dir: dir.to_path_buf(),
            name: "Detached".to_string(),
            ..Default::default()
        };
        perform_save(&draft, &target).expect("saves");
        let path = dir.join(format!(
            "Detached.{}",
            presets::preset_extension(handle.plugin_id())
        ));
        let preset = presets::read_preset(&path, handle.plugin_id()).unwrap();
        let state = preset
            .decoded_state()
            .unwrap()
            .expect("the state rides along");
        assert_eq!(detached(&state), 1);
        assert_eq!(preset.params.get("Protrusion key"), Some(&-0.77));

        init(&target);
        assert_eq!(slider.value.get(), slider.default(), "Init resets it");
        assert_eq!(
            detached(&host.save_state().unwrap()),
            0,
            "and reattaches it"
        );
        assert!(
            host.replaced.take().is_some(),
            "Init hands its undo state over"
        );

        let mut undo = ParamUndo::default();
        undo.bind(controls);
        let scope = EditScope::enter();
        assert!(load(&path, &target));
        undo.record_state_before(host.replaced.take().expect("undo state"), 0.0);
        undo.absorb(scope.finish(), controls, GestureInput::default());
        assert_eq!(slider.value.get(), -0.77);
        assert_eq!(detached(&host.save_state().unwrap()), 1, "loaded detached");
        assert!(host.status.take().is_none(), "nothing to report");

        assert!(undo.undo(controls, Some(&host)));
        assert_eq!(slider.value.get(), slider.default());
        assert_eq!(detached(&host.save_state().unwrap()), 0, "undo reattaches");
        assert!(!undo.can_undo(), "the load was one step");
        assert!(undo.redo(controls, Some(&host)));
        assert_eq!(slider.value.get(), -0.77);
        assert_eq!(detached(&host.save_state().unwrap()), 1, "redo detaches");
    }

    /// A factory preset is exactly what was designed: loaded over a
    /// detached slider (which Init alone would have reset), every one of
    /// them leaves the plugin saving the state the file carries, byte for
    /// byte, its detached Key/Vel sliders included.
    #[test]
    fn a_factory_preset_loads_its_designed_state() {
        let (_app, handle, track) = luthier();
        let host = InstrumentPresetHost::new(&track, None, Some(&handle));
        let target = PresetTarget {
            plugin_id: handle.plugin_id(),
            controls: &handle.controls,
            host: Some(&host),
        };
        let dir = presets::factory_preset_dir(handle.plugin_id()).expect("factory presets");
        let files = presets::listed_presets(handle.plugin_id(), &dir);
        assert!(files.len() >= 6, "{files:?}");
        let slider = find_control(target.controls, "Protrusion key").unwrap();
        let mut detaching = 0;
        for path in files {
            parameters::apply_user_edit(slider, -0.77);
            let designed = presets::read_preset(&path, handle.plugin_id())
                .unwrap()
                .decoded_state()
                .unwrap()
                .unwrap_or_else(|| panic!("{path:?} carries no state"));
            assert!(load(&path, &target), "{path:?}");
            assert!(host.status.take().is_none(), "{path:?}: nothing to report");
            assert_eq!(
                host.save_state().unwrap(),
                designed,
                "{path:?}: the loaded state is the designed one"
            );
            detaching += usize::from(detached(&designed) > 0);
        }
        assert!(detaching >= 2, "the bowed presets shape their velocity");
    }

    /// Init puts every control of a Triadic Synth (its presets carry no state)
    /// back to its own default, whatever a loaded preset left.
    #[test]
    fn init_puts_every_triadic_param_back_to_its_default() {
        let (_app, handle, track) = track_with(
            &crate::bundled_triadic_synth_path(),
            crate::BUNDLED_TRIADIC_SYNTH_ID,
        );
        let host = InstrumentPresetHost::new(&track, None, Some(&handle));
        let target = PresetTarget {
            plugin_id: handle.plugin_id(),
            controls: &handle.controls,
            host: Some(&host),
        };
        let dir = test_tmp::TestDir::new("triadic_init");
        assert!(load(&presets::triadic_test_preset(&dir, "Lead"), &target));
        let cutoff = find_control(target.controls, "Filter Cutoff").expect("a cutoff");
        assert_eq!(cutoff.value.get(), 800.0, "the preset moved it");
        init(&target);
        for control in target.controls {
            assert_eq!(control.value.get(), control.default(), "{}", control.name());
        }
    }

    /// A preset file the user (or a bug) broke: its params still load,
    /// the state starts from Init, and the status bar says why.
    #[test]
    fn a_corrupt_or_rejected_state_loads_the_params_and_is_reported() {
        let (_app, handle, track) = luthier();
        let host = InstrumentPresetHost::new(&track, None, Some(&handle));
        let target = PresetTarget {
            plugin_id: handle.plugin_id(),
            controls: &handle.controls,
            host: Some(&host),
        };
        let slider = find_control(target.controls, "Protrusion key").unwrap();
        let dir = TestDir::new("preset_ui_corrupt");
        let ext = presets::preset_extension(handle.plugin_id());
        let rejected = presets::encode_state(b"not a Luthier state");
        for (state, expect) in [("%%%", "base64"), (rejected.as_str(), "rejected")] {
            parameters::apply_user_edit(slider, 0.9);
            let mut preset = presets::PresetFile::new(
                handle.plugin_id().to_string(),
                String::new(),
                String::new(),
                String::new(),
                [("Protrusion key".to_string(), -0.5)].into_iter().collect(),
            );
            preset.state = Some(state.to_string());
            let path = dir.join(format!("Broken.{ext}"));
            presets::save_preset(&path, &preset).unwrap();
            assert!(load(&path, &target), "the params still load");
            assert_eq!(slider.value.get(), -0.5);
            let status = host.status.take().expect("reported");
            assert!(
                status.contains("parameters only") && status.contains(expect),
                "{status}"
            );
        }
        std::fs::write(dir.join(format!("Garbage.{ext}")), "not json").unwrap();
        assert!(!load(&dir.join(format!("Garbage.{ext}")), &target));
        let status = host.status.take().expect("reported");
        assert!(status.contains("Couldn't load preset"), "{status}");
    }

    #[test]
    fn step_glyphs_are_in_the_font() {
        let ctx = crate::fonts::context();
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |_| {});
        });
        for glyph in [PREVIOUS_GLYPH, NEXT_GLYPH] {
            let c = glyph.chars().next().unwrap();
            assert!(
                ctx.fonts_mut(|f| f.has_glyph(&egui::FontId::default(), c)),
                "{glyph}"
            );
        }
    }

    /// The arrows walk the folder's presets in the picker's order,
    /// from the first with nothing loaded, wrapping at the end; each step
    /// is one undo entry. An empty folder steps nowhere.
    #[test]
    fn the_arrows_load_the_next_preset_and_wrap() {
        crate::settings::with_temp_config_home(arrows_walk_the_user_folder);
    }

    fn arrows_walk_the_user_folder() {
        let (_app, handle, track) = track_with(
            &crate::bundled_triadic_synth_path(),
            crate::BUNDLED_TRIADIC_SYNTH_ID,
        );
        // A synth without factory presets: the list holds only these.
        let id = "com.slimphonic.test_synth";
        let host = InstrumentPresetHost::new(&track, None, Some(&handle));
        let target = PresetTarget {
            plugin_id: id,
            controls: &handle.controls,
            host: Some(&host),
        };
        let control = &handle.controls[0];
        let at = |t: f32| control.min() + t * (control.max() - control.min());
        let dir = presets::user_preset_dir(id);
        let ext = presets::preset_extension(id);
        for (name, t) in [("B", 0.75), ("A", 0.25)] {
            let preset = presets::PresetFile::new(
                id,
                String::new(),
                String::new(),
                String::new(),
                [(control.name().to_string(), at(t))].into_iter().collect(),
            );
            presets::save_preset(&dir.join(format!("{name}.{ext}")), &preset).unwrap();
        }
        let ctx = crate::fonts::context();
        let last_id = egui::Id::new("arrows_probe");
        let mut undo = ParamUndo::default();
        undo.bind(target.controls);
        let mut step = |forward: bool| {
            let mut loaded = false;
            undo.frame(target.controls, GestureInput::default(), || {
                let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
                    egui::CentralPanel::default().show_inside(ui, |ui| {
                        loaded = preset_picker::step(ui, &target, last_id, forward);
                    });
                });
            });
            loaded
        };
        assert!(step(true));
        assert_eq!(
            control.value.get(),
            at(0.25),
            "nothing loaded: the first, A"
        );
        assert!(step(true));
        assert_eq!(control.value.get(), at(0.75), "then B");
        assert!(step(true));
        assert_eq!(control.value.get(), at(0.25), "wraps to A");
        assert!(step(false));
        assert_eq!(control.value.get(), at(0.75), "back wraps to B");
        assert!(undo.undo(target.controls, None));
        assert_eq!(control.value.get(), at(0.25), "each step is one undo entry");

        std::fs::remove_dir_all(&dir).unwrap();
        let ctx = crate::fonts::context();
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                assert!(!preset_picker::step(ui, &target, last_id, true));
            });
        });
    }

    /// A Drum Kit preset is the whole kit: its pads' samples (by path)
    /// and params. Init empties it, a load brings the sample back, and a
    /// sample gone from disk since is reported, not silently dropped.
    #[test]
    fn a_drum_kit_preset_carries_its_pads_and_reports_a_missing_sample() {
        let path = crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap");
        let (_app, handle, track) = track_with(&path, crate::BUNDLED_DRUMKIT_ID);
        let host = InstrumentPresetHost::new(&track, None, Some(&handle));
        let target = PresetTarget {
            plugin_id: handle.plugin_id(),
            controls: &handle.controls,
            host: Some(&host),
        };
        let dir = TestDir::new("preset_ui_drumkit");
        let wav = dir.join("kick.wav");
        let tone: Vec<f32> = (0..4800).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        wav_writer::write_wav_f32(&wav, 1, 48_000, &tone).unwrap();
        let wav_text = wav.display().to_string();
        let names_kick = |state: &[u8]| {
            state
                .windows(wav_text.len())
                .any(|w| w == wav_text.as_bytes())
        };
        assert!(track
            .with_clap_main_thread(|main| main.load_drum_pad(0, &wav_text))
            .unwrap());
        assert!(names_kick(&host.save_state().unwrap()));

        let draft = SaveDraft {
            target_dir: dir.to_path_buf(),
            name: "Kit".to_string(),
            ..Default::default()
        };
        perform_save(&draft, &target).expect("saves");
        let preset_path = dir.join(format!(
            "Kit.{}",
            presets::preset_extension(handle.plugin_id())
        ));
        assert_eq!(preset_path.extension().unwrap(), "drumkit");

        init(&target);
        assert!(
            !names_kick(&host.save_state().unwrap()),
            "Init empties pad 1"
        );
        assert!(load(&preset_path, &target));
        assert!(
            names_kick(&host.save_state().unwrap()),
            "the load restores it"
        );
        assert!(host.status.take().is_none(), "nothing missing");

        std::fs::remove_file(&wav).unwrap();
        init(&target);
        assert!(load(&preset_path, &target));
        let status = host.status.take().expect("reported");
        assert!(
            status.contains("missing samples")
                && status.contains("pad 1")
                && status.contains("kick.wav"),
            "{status}"
        );
    }

    /// A Triadic preset has no state and needs none: its params load and
    /// no state is touched.
    #[test]
    fn a_triadic_preset_without_state_loads_its_params_only() {
        let (_app, handle, track) = track_with(
            &crate::bundled_triadic_synth_path(),
            crate::BUNDLED_TRIADIC_SYNTH_ID,
        );
        let host = InstrumentPresetHost::new(&track, None, Some(&handle));
        let target = PresetTarget {
            plugin_id: handle.plugin_id(),
            controls: &handle.controls,
            host: Some(&host),
        };
        let control = &handle.controls[0];
        let value = control.min() + 0.3 * (control.max() - control.min());
        let preset = presets::PresetFile::new(
            handle.plugin_id().to_string(),
            String::new(),
            String::new(),
            String::new(),
            [(control.name().to_string(), value)].into_iter().collect(),
        );
        let dir = TestDir::new("preset_ui_triadic");
        let path = dir.join(format!(
            "Plain.{}",
            presets::preset_extension(handle.plugin_id())
        ));
        presets::save_preset(&path, &preset).unwrap();
        assert!(!std::fs::read_to_string(&path).unwrap().contains("state"));
        assert!(load(&path, &target));
        assert_eq!(control.value.get(), value);
        assert!(host.replaced.take().is_none(), "no state loaded");
        assert!(host.status.take().is_none());
    }

    const BAR_SALT: usize = 77;

    fn bar_name(host: &InstrumentPresetHost<'_>) -> String {
        host.bar_snapshot().name()
    }

    /// One editor-window frame the way `draw_instrument_editor_window` runs it: the bar is
    /// drawn, `action` plays the user's click, and what the bar handed the host goes into the
    /// window's undo before the gesture settles.
    fn window_frame(
        ctx: &egui::Context,
        host: &InstrumentPresetHost<'_>,
        undo: &mut ParamUndo,
        controls: &[effects::EffectControl],
        now: f64,
        action: impl FnOnce(&egui::Ui, &PresetTarget<'_>, egui::Id),
    ) {
        let target = PresetTarget {
            plugin_id: crate::BUNDLED_TRIADIC_SYNTH_ID,
            controls,
            host: Some(host),
        };
        let scope = EditScope::enter();
        let mut action = Some(action);
        let _ = crate::headless_frame::run_frame(ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                preset_bar(ui, &target, BAR_SALT, None);
                if let Some(action) = action.take() {
                    action(ui, &target, egui::Id::new((BAR_SALT, "preset_last")));
                }
            });
        });
        if let Some(state) = host.replaced.take() {
            undo.record_state_before(state, now);
        }
        if let Some(bar) = host.bar_replaced.take() {
            undo.record_bar_before(bar, now);
        }
        let input = GestureInput {
            now,
            ..Default::default()
        };
        undo.absorb(scope.finish(), controls, input);
    }

    /// A Triadic Synth preset load and Init each take the bar's name with them on undo
    /// and bring it back on redo (the CLAP-state path); a later param edit's undo leaves
    /// the name alone.
    #[test]
    fn undo_and_redo_of_a_triadic_load_and_init_restore_the_preset_bar() {
        let (_app, handle, track) = track_with(
            &crate::bundled_triadic_synth_path(),
            crate::BUNDLED_TRIADIC_SYNTH_ID,
        );
        let ctx = crate::fonts::context();
        let host = InstrumentPresetHost::new(&track, None, Some(&handle));
        let controls = &handle.controls;
        let mut undo = ParamUndo::default();
        undo.bind(controls);
        let now = std::cell::Cell::new(0.0);
        let step = |undo: &mut ParamUndo,
                    action: &dyn Fn(&egui::Ui, &PresetTarget<'_>, egui::Id)| {
            now.set(now.get() + 1.0);
            window_frame(&ctx, &host, undo, controls, now.get(), |ui, t, id| {
                action(ui, t, id)
            });
            now.set(now.get() + 1.0);
            window_frame(&ctx, &host, undo, controls, now.get(), |_, _, _| {});
        };
        step(&mut undo, &|_, _, _| {});
        assert_eq!(bar_name(&host), "");

        let files = test_tmp::TestDir::new("triadic_undo");
        let warm = presets::triadic_test_preset(&files, "Warm Pad");
        step(&mut undo, &|_, t, _| {
            assert!(load_preset_file(&warm, t));
        });
        assert_eq!(bar_name(&host), "Warm Pad");
        let after_load = host.bar_snapshot();

        // A param edit after the load: its undo is its own, the name stays as loaded.
        let knob = controls
            .iter()
            .find(|c| c.value.get() < c.max())
            .expect("a control with room");
        let was = knob.value.get();
        now.set(now.get() + 1.0);
        let edited = was + (knob.max() - was) * 0.5;
        window_frame(&ctx, &host, &mut undo, controls, now.get(), |_, _, _| {
            parameters::apply_user_edit(knob, edited);
        });
        now.set(now.get() + 1.0);
        window_frame(&ctx, &host, &mut undo, controls, now.get(), |_, _, _| {});
        assert!(undo.undo(controls, Some(&host)));
        assert_eq!(knob.value.get(), was);
        assert_eq!(
            bar_name(&host),
            "Warm Pad",
            "only the load's own undo reverts it"
        );

        // Init: the box says so; undo brings the preset and its bar back.
        step(&mut undo, &|ui, t, id| reset_to_init(ui, t, id));
        assert_eq!(bar_name(&host), "Init");
        assert!(undo.undo(controls, Some(&host)));
        assert_eq!(host.bar_snapshot(), after_load, "Init undone");
        assert!(undo.redo(controls, Some(&host)));
        assert_eq!(bar_name(&host), "Init", "Init redone");
        assert!(undo.undo(controls, Some(&host)));

        // The load itself.
        assert!(undo.undo(controls, Some(&host)));
        assert_eq!(bar_name(&host), "", "load undone");
        assert_eq!(host.bar_snapshot(), BarSnapshot::default());
        assert!(undo.redo(controls, Some(&host)));
        assert_eq!(host.bar_snapshot(), after_load, "load redone");
    }

    #[test]
    fn the_preset_dialog_manages_libraries_per_plugin() {
        crate::settings::with_temp_config_home(|| {
            let add = |plugin: &str, name: &str| {
                apply_preset_library_edits(
                    plugin,
                    vec![LibraryEdit::Add {
                        name: name.into(),
                        path: PathBuf::from("/tmp").join(name),
                    }],
                )
            };
            add("p.one", "A");
            add("p.one", "B");
            add("p.two", "Other");
            apply_preset_library_edits(
                "p.one",
                vec![LibraryEdit::Rename {
                    index: 0,
                    name: "A2".into(),
                }],
            );
            let names = |plugin: &str| -> Vec<String> {
                settings::load_preset_libraries(plugin)
                    .into_iter()
                    .map(|l| l.name)
                    .collect()
            };
            assert_eq!(names("p.one"), ["A2", "B"]);
            apply_preset_library_edits("p.one", vec![LibraryEdit::Remove(0)]);
            assert_eq!(names("p.one"), ["B"]);
            assert_eq!(
                names("p.two"),
                ["Other"],
                "another plugin's list is untouched"
            );
        });
    }
}
