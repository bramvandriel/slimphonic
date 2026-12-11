//! The preset bar every bundled instrument panel with presets draws at
//! its top (Init / Load / Save) and its two dialogs: one implementation,
//! so a fix reaches every synth at once. Panels hand it a `PresetTarget`
//! (plugin id, controls and the editor window's `PresetHost`); the file
//! format lives in `presets.rs`.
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

use crate::ui::icons;
use std::path::{Path, PathBuf};

use eframe::egui;

use super::file_browser::{draw_file_picker, forget_dir_entries, shared_cache};
use super::library_dialog::{self, LibraryDialog, LibraryEdit};
use super::widgets::dialog_popup_with;
use crate::load_safety::LoadWarnings;
use crate::lock::LockIgnorePoison;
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
    /// A load or Init changed the bar's own state (the loaded preset's name,
    /// folder and fields) from `before`: the same undo step restores it.
    fn bar_replaced(&self, before: BarSnapshot);
    /// A message for the status bar.
    fn report(&self, message: String);
    /// The files the last state load referred to but couldn't load (the
    /// Drum Kit's pad samples), as "what: path"; empty for most plugins.
    fn missing_files(&self) -> Vec<String>;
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

/// Info about the preset last loaded or saved this session, so the Save
/// shortcut pre-fills the dialog with it instead of opening blank, and
/// so Save knows whether to target the Factory folder directly (see
/// `presets::save_target_dir`). Never persisted to the project file:
/// reloading a project only needs the current param values (already
/// saved in full), not which preset it started from.
#[derive(Clone, Default, PartialEq, Debug)]
struct LastPreset {
    /// The exact directory this preset was loaded from or last saved
    /// to -- `None` until something's happened this session.
    source_dir: Option<PathBuf>,
    name: String,
    author: String,
    category: String,
    comment: String,
}

/// The preset bar's state as the editor window's undo keeps it: what a
/// load or Init replaced, so undo and redo bring back the name shown, the
/// folder the arrows step from and the Save dialog's pre-fill with the
/// params. Opaque to everything but this file.
#[derive(Clone, Default, PartialEq, Debug)]
pub(crate) struct BarSnapshot(Option<LastPreset>);

#[cfg(test)]
impl BarSnapshot {
    /// The shown preset name ("" with none).
    pub(crate) fn name(&self) -> &str {
        self.0.as_ref().map_or("", |last| last.name.as_str())
    }
}

/// Where this viewport's bar keeps its `LastPreset` id: one bar per editor
/// window, so the undo can reach the state without knowing the panel's salt.
fn bar_key(ctx: &egui::Context) -> egui::Id {
    egui::Id::new(("preset_bar_last_id", ctx.viewport_id()))
}

/// The bar state of the editor window `ctx` draws.
pub(crate) fn bar_snapshot(ctx: &egui::Context) -> BarSnapshot {
    let key = bar_key(ctx);
    BarSnapshot(ctx.memory(|m| {
        let id = m.data.get_temp::<egui::Id>(key)?;
        m.data.get_temp::<LastPreset>(id)
    }))
}

/// Puts `snapshot` back as the bar state of the window `ctx` draws.
pub(crate) fn restore_bar(ctx: &egui::Context, snapshot: &BarSnapshot) {
    let key = bar_key(ctx);
    ctx.memory_mut(|m| {
        let Some(id) = m.data.get_temp::<egui::Id>(key) else {
            return;
        };
        match &snapshot.0 {
            Some(last) => {
                m.data.insert_temp(id, last.clone());
            }
            None => {
                m.data.remove::<LastPreset>(id);
            }
        }
    });
}

/// Sets the bar state to `after`, handing what it replaced to the window's
/// undo when it differs.
fn replace_bar(
    ui: &egui::Ui,
    target: &PresetTarget<'_>,
    last_id: egui::Id,
    after: Option<LastPreset>,
) {
    let before = ui.memory(|m| m.data.get_temp::<LastPreset>(last_id));
    if before == after {
        return;
    }
    ui.memory_mut(|m| match after {
        Some(last) => {
            m.data.insert_temp(last_id, last);
        }
        None => {
            m.data.remove::<LastPreset>(last_id);
        }
    });
    if let Some(host) = target.host {
        host.bar_replaced(BarSnapshot(before));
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
/// reset already uses) -- left of Load, replacing "browse to the
/// bundled Init preset and load it" ("I do not want people to Load the
/// init state of our Synth"). Reads straight off each control rather
/// than applying the bundled `Init.<ext>` file, so it works identically
/// even if that file were ever missing from a checkout; `Init.<ext>`'s
/// own content is written to match these same defaults, but is no
/// longer the mechanism this button uses. A plugin whose presets carry
/// its state loads its Init state instead, which also resets what its
/// params can't express.
fn reset_to_init(ui: &egui::Ui, target: &PresetTarget<'_>, last_id: egui::Id) {
    // The panel's own state (a browse dialog's status line) can't be reached
    // from here: it takes this flag (`take_init_done`) on its next draw.
    ui.memory_mut(|m| m.data.insert_temp(init_done_id(last_id), true));
    // Init is no preset: the name goes, with the undo step that restores it.
    replace_bar(ui, target, last_id, None);
    if presets::preset_carries_state(target.plugin_id) {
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

/// The Init/Load/Save bar itself. Returns the row's own rect so the
/// panel can add its height back into its total measured size (it's
/// drawn outside the `ScrollArea` whose own `content_size` that
/// measurement otherwise relies on).
///
/// The bar stands on a grid: Init, Load, the arrow pair and Save are
/// one `BAR_CELL` each, `BAR_GAP` apart, so on every panel the buttons
/// line up as the Drum Kit's pads below them do.
///
/// `extra` draws a panel's own button right after Save, one ordinary
/// item spacing away (on the Drum Kit, level with the Pad Settings pane).
pub(crate) fn preset_bar(
    ui: &mut egui::Ui,
    target: &PresetTarget<'_>,
    salt: usize,
    extra: Option<&mut dyn FnMut(&mut egui::Ui)>,
) -> egui::Rect {
    let plugin_id = target.plugin_id;
    // A plain `ui.memory().data` boolean, not `egui::Memory`'s own
    // single-slot `open_popup`/`is_popup_open`/`close_popup` -- see
    // `widgets::dialog_popup_with`'s own doc comment for why: a
    // `ComboBox` opened inside a dialog built on that single slot (the
    // Save dialog's own Category dropdown) steals it and closes the
    // whole dialog, reported live.
    let load_open_id = egui::Id::new((salt, "preset_load_open"));
    let save_open_id = egui::Id::new((salt, "preset_save_open"));
    let draft_id = egui::Id::new((salt, "preset_save_draft"));
    let last_id = egui::Id::new((salt, "preset_last"));

    let key = bar_key(ui.ctx());
    ui.memory_mut(|m| m.data.insert_temp(key, last_id));

    ui.horizontal(|ui| {
        let spacing = ui.spacing().item_spacing.x;
        ui.spacing_mut().item_spacing.x = BAR_GAP;
        if cell_button(ui, "Init", BAR_CELL)
            .on_hover_text(crate::texts::text("preset.reset_all"))
            .clicked()
        {
            reset_to_init(ui, target, last_id);
        }

        let load_resp = cell_button(ui, "Load", BAR_CELL);
        if load_resp.clicked() {
            // Opens with nothing selected: selecting loads, so a stale
            // selection would make re-clicking that same preset (after
            // tweaking knobs) a no-op.
            ui.memory_mut(|m| {
                m.data.insert_temp(load_open_id, true);
                m.data
                    .insert_temp::<Option<PathBuf>>(load_open_id.with("selected"), None);
            });
        }
        draw_load_popup(ui, &load_resp, target, load_open_id, last_id);
        step_buttons(ui, target, load_open_id, last_id);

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
            let last: LastPreset = ui.memory(|m| m.data.get_temp(last_id)).unwrap_or_default();
            let author = if last.author.is_empty() {
                settings::load_default_preset_author().unwrap_or_default()
            } else {
                last.author.clone()
            };
            let draft = SaveDraft {
                target_dir: presets::save_target_dir(plugin_id, last.source_dir.as_deref()),
                name: last.name.clone(),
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
        draw_save_popup(ui, &save_resp, target, save_open_id, draft_id, last_id);
        ui.spacing_mut().item_spacing.x = spacing;
        if let Some(extra) = extra {
            extra(ui);
        }
        // The loaded (or last saved) preset's name.
        let name = ui
            .memory(|m| m.data.get_temp::<LastPreset>(last_id))
            .map(|l| l.name)
            .unwrap_or_default();
        if !name.is_empty() {
            ui.label(egui::RichText::new(name).weak());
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

/// A bar button exactly `width` wide.
fn cell_button(ui: &mut egui::Ui, label: &str, width: f32) -> egui::Response {
    super::widgets::button_pill(ui, label, false, width)
}

/// [`cell_button`] that takes no input and does not light up while `enabled` is false.
fn cell_button_enabled(
    ui: &mut egui::Ui,
    enabled: bool,
    label: &str,
    width: f32,
) -> egui::Response {
    super::widgets::widget_state_scope(ui, super::widgets::WidgetState::active_if(enabled), |ui| {
        cell_button(ui, label, width)
    })
}

/// The folder the arrows step through: the loaded preset's, else the
/// one the Load dialog is (or would open) on.
fn step_dir(ui: &egui::Ui, plugin_id: &str, load_open_id: egui::Id, last_id: egui::Id) -> PathBuf {
    let last: Option<LastPreset> = ui.memory(|m| m.data.get_temp(last_id));
    last.and_then(|l| l.source_dir)
        .or_else(|| ui.memory(|m| m.data.get_temp::<PathBuf>(load_open_id.with("dir"))))
        .unwrap_or_else(|| presets::default_load_dir(plugin_id))
}

/// The loaded preset's file, from `LastPreset`.
fn current_preset_path(ui: &egui::Ui, plugin_id: &str, last_id: egui::Id) -> Option<PathBuf> {
    let last: LastPreset = ui.memory(|m| m.data.get_temp(last_id))?;
    let dir = last.source_dir?;
    Some(dir.join(format!(
        "{}.{}",
        last.name,
        presets::preset_extension(plugin_id)
    )))
}

/// The presets the arrows step through in `dir`, kept until the folder changes: the filter
/// and sort over a big folder never run per frame.
fn step_list(ui: &egui::Ui, plugin_id: &str, dir: &Path) -> std::sync::Arc<Vec<PathBuf>> {
    let now = ui.input(|i| i.time);
    let cache = shared_cache::<std::sync::Arc<Vec<PathBuf>>>(ui);
    let mut cache = cache.lock_ignore_poison();
    cache.sweep(now);
    // One folder can list differently per plugin, so the key names both; the folder is watched.
    let key = dir.join(plugin_id);
    cache
        .get_or_load_watching(
            &key,
            || vec![dir.to_path_buf()],
            || std::sync::Arc::new(presets::listed_presets(plugin_id, dir)),
        )
        .clone()
}

/// The app wrote a preset into `dir`: the arrows' list and the Load dialog's are read again.
fn forget_step_list(ui: &egui::Ui, dir: &Path) {
    shared_cache::<std::sync::Arc<Vec<PathBuf>>>(ui)
        .lock_ignore_poison()
        .invalidate(dir);
    forget_dir_entries(ui, dir);
}

/// The previous / next preset arrows. A
/// step loads at once, like a pick in the Load dialog (one undo entry),
/// through the same list the dialog shows (`presets::step_preset` for the
/// order: wrapping, from either end with nothing loaded). Disabled with
/// no presets in the folder.
fn step_buttons(
    ui: &mut egui::Ui,
    target: &PresetTarget<'_>,
    load_open_id: egui::Id,
    last_id: egui::Id,
) {
    let plugin_id = target.plugin_id;
    let dir = step_dir(ui, plugin_id, load_open_id, last_id);
    let list = step_list(ui, plugin_id, &dir);
    let enabled = !list.is_empty();
    let mut step = None;
    // The pair fills one cell, split by the bar's own gap; the glyph is
    // centred in that width, so the padding (wider than half a cell with
    // the breathing room) is dropped for the arrows alone.
    let arrow = (BAR_CELL - BAR_GAP) / 2.0;
    let padding = ui.spacing().button_padding.x;
    ui.spacing_mut().button_padding.x = 0.0;
    if cell_button_enabled(ui, enabled, PREVIOUS_GLYPH, arrow)
        .on_hover_text(crate::texts::text("preset.previous"))
        .clicked()
    {
        step = Some(false);
    }
    if cell_button_enabled(ui, enabled, NEXT_GLYPH, arrow)
        .on_hover_text(crate::texts::text("preset.next"))
        .clicked()
    {
        step = Some(true);
    }
    ui.spacing_mut().button_padding.x = padding;
    if let Some(forward) = step {
        step_and_load(ui, target, load_open_id, last_id, forward);
    }
}

/// One arrow click: loads the previous or next preset. Lists the folder
/// afresh (a click is rare), so a file added or removed since the last sweep
/// is stepped over correctly.
fn step_and_load(
    ui: &egui::Ui,
    target: &PresetTarget<'_>,
    load_open_id: egui::Id,
    last_id: egui::Id,
    forward: bool,
) -> bool {
    let plugin_id = target.plugin_id;
    let dir = step_dir(ui, plugin_id, load_open_id, last_id);
    forget_step_list(ui, &dir);
    let list = step_list(ui, plugin_id, &dir);
    let current = current_preset_path(ui, plugin_id, last_id);
    presets::step_preset(&list, current.as_deref(), forward)
        .is_some_and(|path| load_preset_file(ui, &path, target, last_id))
}

/// The arrow buttons' glyphs (checked present in egui's bundled fonts by
/// `step_glyphs_are_in_the_font`).
const PREVIOUS_GLYPH: &str = "\u{25C2}";
const NEXT_GLYPH: &str = "\u{25B8}";

/// Which of `libraries` `path` lives under, by name/// Which of `libraries` `path` lives under, by name -- for the Load
/// dialog's own details column, so a previewed preset's "Library" field
/// reads the same name its own tab in the browser above uses.
fn library_containing<'a>(libraries: &'a [(String, PathBuf)], path: &Path) -> Option<&'a str> {
    libraries
        .iter()
        .find(|(_, root)| path.starts_with(root))
        .map(|(name, _)| name.as_str())
}

/// The details column's own "label: value" row, blank fields shown as
/// an em dash rather than an empty gap.
fn detail_row(ui: &mut egui::Ui, label: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(label).weak());
        ui.label(if value.is_empty() { "—" } else { value });
    });
}

/// The Load popup: Factory (when it exists), the always-present User
/// folder, and every configured library, browsed with the same `draw_
/// file_picker` Drum Kit's own sample browsers use, in a left column;
/// a right column shows the selected preset's own Library/Name/
/// Category/Author/Comment. Selecting a preset (a click, or Up/Down via
/// `draw_file_picker`'s `pick_on_double_click` mode) loads it at once,
/// overwriting the current sound, so the list can be auditioned while
/// holding notes; a double click loads it and closes the dialog. There
/// is no revert: Escape or a click outside just closes. Records the
/// applied preset as `LastPreset`. Ends with its own "+ Add
/// library…" flow, matching the Sample browser's own "Add sample
/// libraries" button at the bottom of its picker -- moved here from
/// Save, which no longer has any library concept left to add to (Load
/// is the one place library membership still matters, since it's still
/// the multi-library browser).
const LOAD_LEFT_COLUMN_WIDTH: f32 = 240.0;
const LOAD_RIGHT_COLUMN_WIDTH: f32 = 200.0;
/// A floor for the preset list (it once shrank to a sliver), sized so the
/// whole dialog fits inside the synth window: 400px made it 442px tall
/// against a 358px panel; 267px cuts it by 30% to ~309px (about 13 rows
/// before scrolling). Guarded by `load_dialog_fits_within_the_synth_panel`.
const LOAD_PRESET_LIST_MIN_HEIGHT: f32 = 267.0;

pub(crate) fn draw_load_popup(
    ui: &mut egui::Ui,
    anchor: &egui::Response,
    target: &PresetTarget<'_>,
    open_id: egui::Id,
    last_id: egui::Id,
) {
    let plugin_id = target.plugin_id;
    let manage_id = open_id.with("manage_libraries");
    draw_preset_library_dialog(ui, plugin_id, manage_id);
    let mut open: bool = ui.memory(|m| m.data.get_temp(open_id)).unwrap_or(false);
    if !open {
        return;
    }

    let dir_id = open_id.with("dir");
    let selected_id = open_id.with("selected");
    let factory = presets::factory_preset_dir(plugin_id);
    // The bundled "Init" template is deliberately not offered here any
    // more -- reset to it via the dedicated Init button left of Load
    // instead ("I do not want people to Load the init state").
    let mut libraries: Vec<(String, PathBuf)> = Vec::new();
    if let Some(factory) = factory {
        libraries.push(("Factory".to_string(), factory));
    }
    libraries.push(("User".to_string(), presets::user_preset_dir(plugin_id)));
    for lib in settings::load_preset_libraries(plugin_id) {
        libraries.push((lib.name, lib.path));
    }

    let mut current_dir = ui
        .memory(|m| m.data.get_temp::<PathBuf>(dir_id))
        .unwrap_or_else(|| presets::default_load_dir(plugin_id));
    let mut selected: Option<PathBuf> = ui.memory(|m| m.data.get_temp(selected_id)).flatten();
    let selected_before = selected.clone();
    let mut open_manage = false;
    let dialog_width = LOAD_LEFT_COLUMN_WIDTH + LOAD_RIGHT_COLUMN_WIDTH + 24.0;
    let result = dialog_popup_with(
        ui,
        open_id.with("area"),
        &mut open,
        anchor,
        dialog_width,
        |ui| {
            ui.horizontal(|ui| {
                let picked = ui
                    .vertical(|ui| {
                        ui.set_width(LOAD_LEFT_COLUMN_WIDTH);
                        // Reserves a floor for the preset list
                        // itself, regardless of whatever else (the
                        // library tabs, the Add-library flow below) sits
                        // in this same column -- it had shrunk to a
                        // sliver once that flow grew (reported live).
                        // `draw_file_picker`'s own `ScrollArea` has no
                        // height of its own; without a floor here it just
                        // took whatever was left over.
                        let picked = ui
                            .allocate_ui(
                                egui::vec2(LOAD_LEFT_COLUMN_WIDTH, LOAD_PRESET_LIST_MIN_HEIGHT),
                                |ui| {
                                    draw_file_picker(
                                        ui,
                                        &mut current_dir,
                                        open_id.with("scroll"),
                                        &libraries,
                                        |path| presets::is_listed_preset(plugin_id, path),
                                        icons::INSTRUMENT,
                                        "No presets here.",
                                        true,
                                        true,
                                        &mut selected,
                                    )
                                },
                            )
                            .inner;
                        ui.separator();
                        // The shared libraries dialog opens in its own window,
                        // so no sub-view nests inside this popup.
                        if ui.button("Manage libraries…").clicked() {
                            open_manage = true;
                        }
                        picked
                    })
                    .inner;

                ui.separator();

                ui.vertical(|ui| {
                    ui.set_width(LOAD_RIGHT_COLUMN_WIDTH);
                    ui.strong("Details");
                    match &selected {
                        None => {
                            ui.weak("Select a preset to see its details.");
                        }
                        Some(path) => {
                            let name = path
                                .file_stem()
                                .map(|s| s.to_string_lossy().to_string())
                                .unwrap_or_default();
                            let library = library_containing(&libraries, path).unwrap_or("—");
                            detail_row(ui, "Library", library);
                            detail_row(ui, "Name", &name);
                            match presets::load_preset(path, plugin_id) {
                                Some(preset) => {
                                    detail_row(ui, "Category", &preset.category);
                                    detail_row(ui, "Author", &preset.author);
                                    ui.label(egui::RichText::new("Comment").weak());
                                    ui.label(if preset.comment.is_empty() {
                                        "—"
                                    } else {
                                        &preset.comment
                                    });
                                }
                                None => {
                                    ui.colored_label(
                                        ui.visuals().error_fg_color,
                                        "Couldn't read this preset.",
                                    );
                                }
                            }
                        }
                    }
                });

                picked
            })
            .inner
        },
    );

    ui.memory_mut(|m| {
        m.data.insert_temp(dir_id, current_dir.clone());
        m.data.insert_temp(selected_id, selected.clone());
    });
    if open_manage {
        ui.memory_mut(|m| {
            m.data.insert_temp(
                manage_id,
                Some(LibraryDialog::new_adding(current_dir.clone())),
            )
        });
    }

    // Selecting a preset (click or Up/Down) loads it, so browsing is
    // auditioning; a double click loads it and closes the dialog.
    if selected != selected_before {
        if let Some(path) = &selected {
            load_preset_file(ui, path, target, last_id);
        }
    }
    if let Some(Some(picked_path)) = result {
        if load_preset_file(ui, &picked_path, target, last_id) {
            open = false;
        }
    }

    ui.memory_mut(|m| m.data.insert_temp(open_id, open));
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

/// The shared libraries dialog for this plugin's preset libraries, if open.
fn draw_preset_library_dialog(ui: &egui::Ui, plugin_id: &str, manage_id: egui::Id) {
    let Some(Some(mut dialog)) = ui.memory(|m| m.data.get_temp::<Option<LibraryDialog>>(manage_id))
    else {
        return;
    };
    let rows: Vec<(String, PathBuf)> = settings::load_preset_libraries(plugin_id)
        .into_iter()
        .map(|l| (l.name, l.path))
        .collect();
    let (edits, close) = library_dialog::show_window(
        ui.ctx(),
        manage_id,
        "Preset Libraries",
        "preset",
        &mut dialog,
        &rows,
    );
    apply_preset_library_edits(plugin_id, edits);
    let keep = if close { None } else { Some(dialog) };
    ui.memory_mut(|m| m.data.insert_temp(manage_id, keep));
}

/// Applies the preset at `path` to the synth (its state through the
/// plugin's main-thread half, then its params as plain atomic writes the
/// audio thread picks up, nothing locked) and records it as `LastPreset`.
/// `false` if the file couldn't be read as this plugin's preset; that,
/// and a state the plugin can't take, is reported to the status bar.
fn load_preset_file(
    ui: &egui::Ui,
    path: &Path,
    target: &PresetTarget<'_>,
    last_id: egui::Id,
) -> bool {
    let name = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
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
        source_dir: path.parent().map(|p| p.to_path_buf()),
        name,
        author: preset.author,
        category: preset.category,
        comment: preset.comment,
    };
    replace_bar(ui, target, last_id, Some(last));
    true
}

/// Loads the preset file `path`, dropped on the editor window `ui` draws, as picking it in the
/// window's preset bar does (`load_preset_file`: the same reader, undo step and Status lines,
/// and the name the bar shows). A window whose bar is not showing (the Generic tab) loads it
/// with no name to show.
pub(crate) fn load_dropped_preset(ui: &egui::Ui, path: &Path, target: &PresetTarget<'_>) {
    let key = bar_key(ui.ctx());
    let shown = ui.memory(|m| m.data.get_temp::<egui::Id>(key));
    let last_id = shown.unwrap_or_else(|| egui::Id::new("preset_dropped_without_a_bar"));
    load_preset_file(ui, path, target, last_id);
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
    if presets::preset_carries_state(target.plugin_id) {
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
fn perform_save(draft: &SaveDraft, target: &PresetTarget<'_>) -> Result<(), String> {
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
    let mut preset = presets::PresetFile::new(
        plugin_id.to_string(),
        draft.author.trim().to_string(),
        draft.category.clone(),
        draft.comment.trim().to_string(),
        presets::capture_params(target.controls),
    );
    preset.state = state;
    presets::save_preset(&path, &preset)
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
    target: &PresetTarget<'_>,
    open_id: egui::Id,
    draft_id: egui::Id,
    last_id: egui::Id,
) {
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
            Ok(()) => {
                let _ = settings::save_default_preset_author(&draft.author);
                let last = LastPreset {
                    source_dir: Some(draft.target_dir.clone()),
                    name: draft.name.clone(),
                    author: draft.author.clone(),
                    category: draft.category.clone(),
                    comment: draft.comment.clone(),
                };
                ui.memory_mut(|m| m.data.insert_temp(last_id, last));
                forget_step_list(ui, &draft.target_dir);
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
    ["Init", "Load", "Save", PREVIOUS_GLYPH, NEXT_GLYPH]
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

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "slimphonic_preset_ui_{tag}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The preset bar of a Drum Kit in a host child (the user's pref sends a third-party copy
    /// out of process): Init, Load, Save and the editor's undo reach the plugin's state
    /// through `NativeGui`, and a load the user picked leaves the project unsaved.
    #[test]
    fn a_sandboxed_drum_kit_s_preset_bar_inits_loads_saves_and_undoes_its_state() {
        /// The preset folder, removed however the test ends.
        struct Folder(PathBuf);
        impl Drop for Folder {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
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
            let host = InstrumentPresetHost::new(&track, None, &egui::Context::default());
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

            let dir = Folder(temp_dir("sandboxed"));
            let draft = SaveDraft {
                target_dir: dir.0.clone(),
                name: "Kick".to_string(),
                ..Default::default()
            };
            perform_save(&draft, &target).expect("saves");
            let ext = presets::preset_extension(handle.plugin_id());
            let path = dir.0.join(format!("Kick.{ext}"));

            init(&target);
            assert_eq!(
                host.save_state().unwrap(),
                start,
                "Init restores the start-up"
            );
            host.replaced.take();

            rig.app.save.home = crate::app_state::ProjectHome::Saved(dir.0.clone());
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
        probe_frame(|ui| load_preset_file(ui, path, target, egui::Id::new("last")))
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
        let host = InstrumentPresetHost::new(&track, None, &egui::Context::default());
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

        let dir = temp_dir("luthier");
        let draft = SaveDraft {
            target_dir: dir.clone(),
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
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A factory preset is exactly what was designed: loaded over a
    /// detached slider (which Init alone would have reset), every one of
    /// them leaves the plugin saving the state the file carries, byte for
    /// byte, its detached Key/Vel sliders included.
    #[test]
    fn a_factory_preset_loads_its_designed_state() {
        let (_app, handle, track) = luthier();
        let host = InstrumentPresetHost::new(&track, None, &egui::Context::default());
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

    /// Every Triadic Synth factory preset loads through Load with nothing
    /// to report and sets every control to the value its file holds (each
    /// file names every param, so none keeps what the last one left).
    #[test]
    fn triadic_factory_presets_load_without_warnings() {
        let (_app, handle, track) = track_with(
            &crate::bundled_triadic_synth_path(),
            crate::BUNDLED_TRIADIC_SYNTH_ID,
        );
        let host = InstrumentPresetHost::new(&track, None, &egui::Context::default());
        let target = PresetTarget {
            plugin_id: handle.plugin_id(),
            controls: &handle.controls,
            host: Some(&host),
        };
        let dir = presets::factory_preset_dir(handle.plugin_id()).expect("factory presets");
        let files = presets::listed_presets(handle.plugin_id(), &dir);
        assert!(files.len() >= 14, "{files:?}");
        for path in files {
            let preset = presets::read_preset(&path, handle.plugin_id()).unwrap();
            assert!(load(&path, &target), "{path:?}");
            assert!(host.status.take().is_none(), "{path:?}: nothing to report");
            for control in target.controls {
                let value = preset.params.get(&*control.name());
                assert_eq!(
                    value,
                    Some(&control.value.get()),
                    "{path:?}: {}",
                    control.name()
                );
            }
        }
    }

    /// A preset file the user (or a bug) broke: its params still load,
    /// the state starts from Init, and the status bar says why.
    #[test]
    fn a_corrupt_or_rejected_state_loads_the_params_and_is_reported() {
        let (_app, handle, track) = luthier();
        let host = InstrumentPresetHost::new(&track, None, &egui::Context::default());
        let target = PresetTarget {
            plugin_id: handle.plugin_id(),
            controls: &handle.controls,
            host: Some(&host),
        };
        let slider = find_control(target.controls, "Protrusion key").unwrap();
        let dir = temp_dir("corrupt");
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
        std::fs::remove_dir_all(&dir).ok();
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

    /// The arrows walk the folder's presets in the Load dialog's order,
    /// from the first with nothing loaded, wrapping at the end; each step
    /// is one undo entry. An empty folder steps nowhere.
    #[test]
    fn the_arrows_load_the_next_preset_and_wrap() {
        let (_app, handle, track) = track_with(
            &crate::bundled_triadic_synth_path(),
            crate::BUNDLED_TRIADIC_SYNTH_ID,
        );
        let host = InstrumentPresetHost::new(&track, None, &egui::Context::default());
        let target = PresetTarget {
            plugin_id: handle.plugin_id(),
            controls: &handle.controls,
            host: Some(&host),
        };
        let control = &handle.controls[0];
        let at = |t: f32| control.min() + t * (control.max() - control.min());
        let dir = temp_dir("arrows");
        let ext = presets::preset_extension(handle.plugin_id());
        for (name, t) in [("B", 0.75), ("A", 0.25)] {
            let preset = presets::PresetFile::new(
                handle.plugin_id().to_string(),
                String::new(),
                String::new(),
                String::new(),
                [(control.name().to_string(), at(t))].into_iter().collect(),
            );
            presets::save_preset(&dir.join(format!("{name}.{ext}")), &preset).unwrap();
        }
        let ctx = crate::fonts::context();
        let open_id = egui::Id::new("arrows_probe");
        let last_id = open_id.with("last");
        ctx.memory_mut(|m| m.data.insert_temp(open_id.with("dir"), dir.clone()));
        let mut undo = ParamUndo::default();
        undo.bind(target.controls);
        let mut step = |forward: bool| {
            let mut loaded = false;
            undo.frame(target.controls, GestureInput::default(), || {
                let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
                    egui::CentralPanel::default().show_inside(ui, |ui| {
                        loaded = step_and_load(ui, &target, open_id, last_id, forward);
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

        let empty = temp_dir("arrows_empty");
        let ctx = crate::fonts::context();
        ctx.memory_mut(|m| m.data.insert_temp(open_id.with("dir"), empty.clone()));
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                assert!(!step_and_load(ui, &target, open_id, last_id, true));
            });
        });
        std::fs::remove_dir_all(&dir).ok();
        std::fs::remove_dir_all(&empty).ok();
    }

    /// A Drum Kit preset is the whole kit: its pads' samples (by path)
    /// and params. Init empties it, a load brings the sample back, and a
    /// sample gone from disk since is reported, not silently dropped.
    #[test]
    fn a_drum_kit_preset_carries_its_pads_and_reports_a_missing_sample() {
        let path = crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap");
        let (_app, handle, track) = track_with(&path, crate::BUNDLED_DRUMKIT_ID);
        let host = InstrumentPresetHost::new(&track, None, &egui::Context::default());
        let target = PresetTarget {
            plugin_id: handle.plugin_id(),
            controls: &handle.controls,
            host: Some(&host),
        };
        let dir = temp_dir("drumkit");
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
            target_dir: dir.clone(),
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
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A Triadic preset has no state and needs none: its params load and
    /// no state is touched.
    #[test]
    fn a_triadic_preset_without_state_loads_its_params_only() {
        let (_app, handle, track) = track_with(
            &crate::bundled_triadic_synth_path(),
            crate::BUNDLED_TRIADIC_SYNTH_ID,
        );
        let host = InstrumentPresetHost::new(&track, None, &egui::Context::default());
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
        let dir = temp_dir("triadic");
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
        std::fs::remove_dir_all(&dir).ok();
    }

    const BAR_SALT: usize = 77;

    fn bar_name(ctx: &egui::Context) -> String {
        bar_snapshot(ctx).name().to_string()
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

    fn factory_path(name: &str) -> PathBuf {
        let dir = presets::default_load_dir(crate::BUNDLED_TRIADIC_SYNTH_ID);
        dir.join(format!("{name}.triadic"))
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
        let host = InstrumentPresetHost::new(&track, None, &ctx);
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
        assert_eq!(bar_name(&ctx), "");

        let warm = factory_path("Warm Pad");
        step(&mut undo, &|ui, t, id| {
            assert!(load_preset_file(ui, &warm, t, id));
        });
        assert_eq!(bar_name(&ctx), "Warm Pad");
        let after_load = bar_snapshot(&ctx);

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
            bar_name(&ctx),
            "Warm Pad",
            "only the load's own undo reverts it"
        );

        // Init: the name goes; undo brings the preset and its bar back.
        step(&mut undo, &|ui, t, id| reset_to_init(ui, t, id));
        assert_eq!(bar_name(&ctx), "");
        assert!(undo.undo(controls, Some(&host)));
        assert_eq!(bar_snapshot(&ctx), after_load, "Init undone");
        assert!(undo.redo(controls, Some(&host)));
        assert_eq!(bar_name(&ctx), "", "Init redone");
        assert!(undo.undo(controls, Some(&host)));

        // The load itself.
        assert!(undo.undo(controls, Some(&host)));
        assert_eq!(bar_name(&ctx), "", "load undone");
        assert_eq!(bar_snapshot(&ctx), BarSnapshot::default());
        assert!(undo.redo(controls, Some(&host)));
        assert_eq!(bar_snapshot(&ctx), after_load, "load redone");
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
