//! TriadicSynth's dedicated editor panel. Left column: one wider pane per
//! oscillator (`draw_osc_row`/`osc_row_contents`) — the 2x3 waveform
//! grid, the Lvl/Pan/Step/Fine 2x2 knob matrix, a vertical separator,
//! then that row's own "extra" section inline in the same pane: Osc 1
//! and 2 get "Mod -> Osc 2"/"Mod -> Osc 3", Osc 3 gets Unison. This used
//! to be a second column of its own (one Mod/Unison pane per row,
//! `MOD_COLUMN_WIDTH` wide); merged into the Osc pane on request, since
//! the two-column shape read as more separate concepts than it actually
//! was. Right column, untouched by that merge: the Amp Envelope beside
//! row 1 and one Filter pane spanning rows 2 and 3 (type pills, Cut/Res/
//! Key, the LFO row, and the cutoff Fade in/out rows). Every pane uses
//! `widgets::styled_pane`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui;

use super::effects_ui::WAVEFORM_ICONS;
use super::file_browser::{draw_file_picker, draw_folder_browser, FolderPick};
use super::widgets::{
    daw_toggle_button, dialog_popup_with, draw_adsr_knob_cluster, knob_control_ui, labeled_knob,
    pan_knob_control_ui, pane_heading, pane_heading_width, percent_of_control, push_to_floor,
    right_aligned_knob, step_fine_knobs, styled_pane, AdsrLabels, KnobFormat, KnobSize,
    PaneHeading, KNOB_SPACING, PANE_LEFT_MARGIN, PANE_MARGIN, PILL_HEIGHT, PILL_SPACING,
    PILL_WIDTH,
};
use crate::{effects, parameters, presets, settings, ClapInstrumentHandle};

/// `ADSR_PARAM_NAMES`; `draw_adsr_knob_cluster` only cares about order.
const AMP_ADSR_PARAM_NAMES: [&str; 8] = [
    "Attack",
    "Attack Tension",
    "Hold",
    "Decay",
    "Decay Tension",
    "Sustain",
    "Release",
    "Release Tension",
];

const MOD_TYPE_LABELS: [&str; 4] = ["Off", "FM", "AM", "RM"];
const FILTER_TYPE_LABELS: [&str; 4] = ["Off", "LP", "HP", "BP"];
const ROW_GAP: f32 = 4.0;
/// Deliberate extra room added to the *measured* Amp Envelope/Filter
/// column width (see `envelope_width` in `draw_triadic_synth_panel`) —
/// a plain requested widening, not derived from any measurement.
const RIGHT_COLUMN_EXTRA_WIDTH: f32 = 20.0;
/// `PILL_SPACING` (`widgets.rs`, shared by every plugin's pill rows)
/// plus a bit more, for just the Mod-type and Filter-type pill rows —
/// kept as a local, TriadicSynth-only addition (`wide_pill_row`) rather
/// than changing the shared constant, so every other plugin's pill
/// spacing is untouched.
const WIDE_PILL_SPACING: f32 = PILL_SPACING + 2.0;

/// Extra room between the name strip and the waveform grid in an Osc
/// row; `KNOB_SPACING` alone read as cramped.
const OSC_COLUMN_GAP: f32 = 10.0;
/// Extra room between the waveform grid and the knob grid specifically
/// — wider than `OSC_COLUMN_GAP` on request, once the knob labels below
/// spelled out ("level" rather than "lvl") needed the extra clearance
/// to read as their own column rather than crowding the waveform icons.
const OSC_KNOB_GAP: f32 = 16.0;
/// The waveform-icon grid's own spacing (horizontal, vertical) — shared
/// with `mod_type_grid`'s 2x2 layout so both grids' gaps match exactly
/// (requested live), rather than each keeping its own independent
/// spacing constant.
const OSC_GRID_SPACING: egui::Vec2 = egui::vec2(2.0, 3.0);
/// Salts for the invisible measurement passes, so their widget ids never
/// collide with the real draws of the same content.
const WIDTH_PROBE_SALT: usize = 0x8542_79C1;
const OSC_MOD_PROBE_SALT: usize = 0xC2B2_AE35;
const OSC_UNISON_PROBE_SALT: usize = 0x9E37_79B9;
/// The Osc row's forced width over its own measured natural content
/// width (waveform grid + knob matrix + separator + Mod/Unison content)
/// — requested live once the wider pane margins made it read a little
/// cramped.
const OSC_ROW_WIDTH_EXTRA_FRACTION: f32 = 0.10;
/// Mod's own pill width for its 2x2 type matrix. Went from the shared
/// `PILL_WIDTH` down to 60% (too small to fit "Off"/"FM"/"AM"/"RM") and
/// back up to the full size once — this is a middle ground, pulled in
/// again once the full size read as needing the buttons "closer
/// together" (requested live). `mod_pill_width_fits_every_label`
/// guards the actual failure mode (text no longer fitting), so this
/// can be tuned by eye without silently regressing into that again.
const MOD_PILL_WIDTH: f32 = 24.0;
/// `mod_type_grid`'s own gap — no longer shared with the waveform
/// grid's `OSC_GRID_SPACING`: the horizontal gap specifically was asked
/// to shrink (twice now — "pulled closer together"), without asking to
/// also tighten the (unrelated) waveform grid. Vertical gap is still
/// shared: only the horizontal one was ever asked to change.
const MOD_GRID_SPACING: egui::Vec2 = egui::vec2(0.0, OSC_GRID_SPACING.y);
/// The mod-wheel toggle sitting above the Amount knob (`mod_contents`)
/// — deliberately smaller than `daw_toggle_button`'s usual size (few
/// users will ever touch it, per the live request that added it) but
/// still needs to fit "wheel" at a small font.
const MOD_WHEEL_TOGGLE_SIZE: egui::Vec2 = egui::vec2(32.0, PILL_HEIGHT);
const MOD_WHEEL_TOGGLE_FONT_SIZE: f32 = 9.0;
/// Mod's 2x2 type matrix plus its Amount knob column beside it — the
/// pure content width, no margins. Two `MOD_PILL_WIDTH` columns, the
/// grid's own horizontal gap between them, a small gap, then the width
/// of that column's own widest occupant: the mod-wheel toggle sitting
/// above the knob (`MOD_WHEEL_TOGGLE_SIZE.x`, 32px), wider than the
/// knob itself (`KnobSize::M`'s `20.0`) so it's what this uses — not a
/// runtime `max()` of the two, just the known-wider one picked by
/// inspection. Feeds `mod_unison_column_width`'s own content-side
/// budget (the title text usually wins, but this is the floor).
const MOD_CONTENT_WIDTH: f32 =
    MOD_PILL_WIDTH * 2.0 + MOD_GRID_SPACING.x + KNOB_SPACING + MOD_WHEEL_TOGGLE_SIZE.x;

fn find<'a>(
    controls: &'a [effects::EffectControl],
    name: &str,
) -> Option<&'a effects::EffectControl> {
    controls.iter().find(|c| c.name == name)
}

/// All 8 names must resolve, in order, or `None` (nothing drawn rather
/// than a partial cluster).
fn adsr_indices(controls: &[effects::EffectControl], names: &[&str; 8]) -> Option<Vec<usize>> {
    names
        .iter()
        .map(|want| controls.iter().position(|c| &c.name == want))
        .collect()
}

/// Draws the panel's three rows and returns the real measured size (the
/// union of what was drawn, not `ui`'s available space), which
/// `measure_panel_size` uses to size the wrapper window.
pub(crate) fn draw_triadic_synth_panel(
    ui: &mut egui::Ui,
    handle: &Arc<ClapInstrumentHandle>,
    _track: &Arc<crate::audio::TrackHandle>,
    _test_note_held: &mut bool,
) -> egui::Vec2 {
    let c = &handle.controls;
    let salt = Arc::as_ptr(handle) as usize;

    ui.spacing_mut().item_spacing = egui::vec2(ROW_GAP, ROW_GAP);

    let bar_rect = preset_bar(ui, handle, salt);
    ui.add_space(ROW_GAP);

    // Every pane is forced to one shared height and one shared width,
    // measured up front (invisible layout, zero paint). The Osc rows'
    // own height/width both come from whichever of the two distinct
    // "extra" sections (Mod, on rows 1-2; Unison, on row 3) makes for
    // the taller/wider combined row — they must share one size even
    // though their extra content differs in shape.
    let (osc_row_width, pane_height) = {
        let mut mod_probe = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(ui.available_rect_before_wrap())
                .invisible(),
        );
        let (mod_rect, ()) = styled_pane(&mut mod_probe, 0.0, None, |ui| {
            osc_row_contents(ui, c, 1, salt.wrapping_add(OSC_MOD_PROBE_SALT));
        });
        let mut unison_probe = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(ui.available_rect_before_wrap())
                .invisible(),
        );
        let (unison_rect, ()) = styled_pane(&mut unison_probe, 0.0, None, |ui| {
            osc_row_contents(ui, c, 3, salt.wrapping_add(OSC_UNISON_PROBE_SALT));
        });
        let width =
            mod_rect.width().max(unison_rect.width()) * (1.0 + OSC_ROW_WIDTH_EXTRA_FRACTION);
        // Unison's own height alone, not the taller of the two --
        // requested live once the Mod/Unison merge and the name-strip
        // move made the rows noticeably more compact and Unison stayed
        // the taller of the two. `styled_pane` only ever treats its own
        // `min_height` as a floor, never a clip, so if Mod's content
        // ever needed more room than this on some future change, that
        // row would just grow a little taller rather than losing
        // anything.
        let height = unison_rect.height();
        (width, height)
    };
    let envelope_width = {
        let mut probe = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(ui.available_rect_before_wrap())
                .invisible(),
        );
        let (rect, ()) = styled_pane(&mut probe, 0.0, None, |ui| {
            envelope_contents(
                ui,
                handle,
                "Amp Envelope",
                &AMP_ADSR_PARAM_NAMES,
                salt.wrapping_add(WIDTH_PROBE_SALT),
            );
        });
        rect.width() + RIGHT_COLUMN_EXTRA_WIDTH
    };

    let scroll_size = egui::ScrollArea::both()
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(ROW_GAP, ROW_GAP);
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    draw_osc_row(ui, c, 1, salt, pane_height, Some(osc_row_width));
                    draw_osc_row(ui, c, 2, salt, pane_height, Some(osc_row_width));
                    draw_osc_row(ui, c, 3, salt, pane_height, Some(osc_row_width));
                });
                // Doubled from the ambient `ROW_GAP` `item_spacing` alone,
                // so the gap to the Output pane reads as wider than the
                // gaps between the three Osc rows themselves -- this pane
                // works on their combined output, not just another row.
                ui.add_space(ROW_GAP);
                // One merged pane now (used to be Envelope and Filter as
                // two separate panes): same total height as the three Osc
                // rows combined, including the two gaps between them.
                draw_output_box(
                    ui,
                    handle,
                    c,
                    salt,
                    pane_height * 3.0 + ROW_GAP * 2.0,
                    envelope_width,
                    pane_height,
                );
            });
        })
        .content_size;

    // `content_size` only covers the ScrollArea drawn above -- the
    // preset bar sits outside it (drawn before, per Drum Kit's own
    // "buttons first, content below" convention), so its own height
    // must be added back in or the wrapper window is sized a bar's
    // worth too short.
    egui::vec2(
        scroll_size.x.max(bar_rect.width()),
        scroll_size.y + bar_rect.height() + ROW_GAP,
    )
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
#[derive(Clone, Default)]
struct LastPreset {
    /// The exact directory this preset was loaded from or last saved
    /// to -- `None` until something's happened this session.
    source_dir: Option<PathBuf>,
    name: String,
    author: String,
    category: String,
    comment: String,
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
/// longer the mechanism this button uses.
fn reset_to_init(handle: &Arc<ClapInstrumentHandle>) {
    for control in &handle.controls {
        parameters::apply_user_edit(control, control.default());
    }
}

/// The Init/Load/Save bar itself. Returns the row's own rect so
/// `draw_triadic_synth_panel` can add its height back into the
/// panel's total measured size (it's drawn outside the `ScrollArea`
/// whose own `content_size` that measurement otherwise relies on).
fn preset_bar(ui: &mut egui::Ui, handle: &Arc<ClapInstrumentHandle>, salt: usize) -> egui::Rect {
    let plugin_id = handle.plugin_id.clone();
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

    ui.horizontal(|ui| {
        if ui
            .button("Init")
            .on_hover_text("Reset every parameter to its default")
            .clicked()
        {
            reset_to_init(handle);
        }

        let load_resp = ui.button("Load");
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
        draw_load_popup(ui, &load_resp, &plugin_id, handle, load_open_id, last_id);

        let save_resp = ui.button("Save");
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
                target_dir: presets::save_target_dir(&plugin_id, last.source_dir.as_deref()),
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
        draw_save_popup(
            ui,
            &save_resp,
            &plugin_id,
            handle,
            save_open_id,
            draft_id,
            last_id,
        );
    })
    .response
    .rect
}

/// Which of `libraries` `path` lives under, by name -- for the Load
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

fn draw_load_popup(
    ui: &mut egui::Ui,
    anchor: &egui::Response,
    plugin_id: &str,
    handle: &Arc<ClapInstrumentHandle>,
    open_id: egui::Id,
    last_id: egui::Id,
) {
    let mut open: bool = ui.memory(|m| m.data.get_temp(open_id)).unwrap_or(false);
    if !open {
        return;
    }

    let dir_id = open_id.with("dir");
    let selected_id = open_id.with("selected");
    let add_lib_open_id = open_id.with("add_lib_open");
    // `true` while showing the folder browser itself; `false` once a
    // folder's been picked and only the name is left to confirm.
    let add_lib_browsing_id = open_id.with("add_lib_browsing");
    let add_lib_dir_id = open_id.with("add_lib_dir");
    let add_lib_name_id = open_id.with("add_lib_name");
    let add_lib_new_folder_name_id = open_id.with("add_lib_new_folder_name");

    let factory = presets::factory_preset_dir(plugin_id);
    // The bundled "Init" template is deliberately not offered here any
    // more -- reset to it via the dedicated Init button left of Load
    // instead ("I do not want people to Load the init state").
    let factory_init_path = factory
        .as_ref()
        .map(|dir| dir.join(format!("Init.{}", presets::preset_extension(plugin_id))));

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
        .unwrap_or_else(|| {
            libraries
                .first()
                .map(|(_, path)| path.clone())
                .unwrap_or_else(|| presets::user_preset_dir(plugin_id))
        });
    let mut selected: Option<PathBuf> = ui.memory(|m| m.data.get_temp(selected_id)).flatten();
    let selected_before = selected.clone();
    let mut add_lib_open: bool = ui
        .memory(|m| m.data.get_temp(add_lib_open_id))
        .unwrap_or(false);
    let mut add_lib_browsing: bool = ui
        .memory(|m| m.data.get_temp(add_lib_browsing_id))
        .unwrap_or(true);
    let mut add_lib_dir: PathBuf = ui
        .memory(|m| m.data.get_temp::<PathBuf>(add_lib_dir_id))
        .unwrap_or_else(|| current_dir.clone());
    let mut add_lib_name: String = ui
        .memory(|m| m.data.get_temp(add_lib_name_id))
        .unwrap_or_default();
    let mut add_lib_new_folder_name: String = ui
        .memory(|m| m.data.get_temp(add_lib_new_folder_name_id))
        .unwrap_or_default();
    let mut new_library: Option<settings::PresetLibraryEntry> = None;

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
                                        |path| {
                                            presets::is_preset_file(plugin_id, path)
                                                && factory_init_path.as_deref() != Some(path)
                                        },
                                        "🎛",
                                        "No presets here.",
                                        true,
                                        true,
                                        &mut selected,
                                    )
                                },
                            )
                            .inner;
                        ui.separator();
                        // The exact same folder-browser widget the
                        // Samples browser's own "Manage sample
                        // libraries" -> "+ Add Library…" flow uses
                        // (`draw_folder_browser`, factored out of that
                        // dialog for this) instead of a bare typed-path
                        // text field -- requested live ("re-use that
                        // library browser"). Two steps: browse to a
                        // folder, then confirm/edit its name (TriadicSynth's
                        // own libraries keep the editable name the old
                        // flow already had; the Samples browser's own
                        // version skips this step and just uses the
                        // folder's own name, since it has no separate
                        // per-library display name).
                        if add_lib_open {
                            ui.group(|ui| {
                                if add_lib_browsing {
                                    match draw_folder_browser(
                                        ui,
                                        &add_lib_dir,
                                        open_id.with("add_lib_browse_scroll"),
                                        &mut add_lib_new_folder_name,
                                        |_| None,
                                        |_| false,
                                        None,
                                        "Use This Folder",
                                        true,
                                    ) {
                                        FolderPick::None => {}
                                        FolderPick::Select(_) => {}
                                        FolderPick::BrowseInto(d) => add_lib_dir = d,
                                        FolderPick::Confirmed(d) => {
                                            if add_lib_name.trim().is_empty() {
                                                add_lib_name = d
                                                    .file_name()
                                                    .map(|n| n.to_string_lossy().to_string())
                                                    .unwrap_or_default();
                                            }
                                            add_lib_dir = d;
                                            add_lib_browsing = false;
                                        }
                                        FolderPick::Cancel => {
                                            add_lib_open = false;
                                            add_lib_name.clear();
                                        }
                                    }
                                } else {
                                    ui.label(format!("Adding: {}", add_lib_dir.display()));
                                    ui.horizontal(|ui| {
                                        ui.label("Name");
                                        ui.text_edit_singleline(&mut add_lib_name);
                                    });
                                    ui.horizontal(|ui| {
                                        if ui
                                            .add_enabled(
                                                !add_lib_name.trim().is_empty(),
                                                egui::Button::new("Add"),
                                            )
                                            .clicked()
                                        {
                                            new_library = Some(settings::PresetLibraryEntry {
                                                name: add_lib_name.trim().to_string(),
                                                path: add_lib_dir.clone(),
                                            });
                                            add_lib_open = false;
                                            add_lib_name.clear();
                                        }
                                        if ui.button("Change folder…").clicked() {
                                            add_lib_browsing = true;
                                        }
                                        if ui.button("Cancel").clicked() {
                                            add_lib_open = false;
                                            add_lib_name.clear();
                                        }
                                    });
                                }
                            });
                        } else if ui.button("+ Add library…").clicked() {
                            add_lib_open = true;
                            add_lib_browsing = true;
                            add_lib_dir = current_dir.clone();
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
        m.data.insert_temp(add_lib_browsing_id, add_lib_browsing);
        m.data.insert_temp(add_lib_dir_id, add_lib_dir.clone());
        m.data.insert_temp(selected_id, selected.clone());
        m.data.insert_temp(add_lib_open_id, add_lib_open);
        m.data.insert_temp(add_lib_name_id, add_lib_name);
        m.data
            .insert_temp(add_lib_new_folder_name_id, add_lib_new_folder_name);
    });

    if let Some(new_lib) = new_library {
        let mut libs = settings::load_preset_libraries(plugin_id);
        libs.push(new_lib);
        let _ = settings::save_preset_libraries(plugin_id, &libs);
    }

    // Selecting a preset (click or Up/Down) loads it, so browsing is
    // auditioning; a double click loads it and closes the dialog.
    if selected != selected_before {
        if let Some(path) = &selected {
            load_preset_file(ui, path, plugin_id, handle, last_id);
        }
    }
    if let Some(Some(picked_path)) = result {
        if load_preset_file(ui, &picked_path, plugin_id, handle, last_id) {
            open = false;
        }
    }

    ui.memory_mut(|m| m.data.insert_temp(open_id, open));
}

/// Applies the preset at `path` to the synth's controls (plain atomic
/// writes the audio thread picks up, nothing locked) and records it as
/// `LastPreset`. `false` if the file couldn't be read as this plugin's
/// preset.
fn load_preset_file(
    ui: &egui::Ui,
    path: &Path,
    plugin_id: &str,
    handle: &Arc<ClapInstrumentHandle>,
    last_id: egui::Id,
) -> bool {
    let Some(preset) = presets::load_preset(path, plugin_id) else {
        return false;
    };
    presets::apply_preset(&preset, &handle.controls);
    let last = LastPreset {
        source_dir: path.parent().map(|p| p.to_path_buf()),
        name: path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default(),
        author: preset.author,
        category: preset.category,
        comment: preset.comment,
    };
    ui.memory_mut(|m| m.data.insert_temp(last_id, last));
    true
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
/// target_dir` joined with the typed name.
fn perform_save(
    draft: &SaveDraft,
    plugin_id: &str,
    controls: &[effects::EffectControl],
) -> Result<(), String> {
    let path = match &draft.confirm_overwrite {
        Some(existing) => existing.clone(),
        None => draft.target_dir.join(format!(
            "{}.{}",
            draft.name.trim(),
            presets::preset_extension(plugin_id)
        )),
    };
    let preset = crate::presets::PresetFile::new(
        plugin_id.to_string(),
        draft.author.trim().to_string(),
        draft.category.clone(),
        draft.comment.trim().to_string(),
        presets::capture_params(controls),
    );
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
    plugin_id: &str,
    handle: &Arc<ClapInstrumentHandle>,
    open_id: egui::Id,
    draft_id: egui::Id,
    last_id: egui::Id,
) {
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
            ui.text_edit_singleline(&mut draft.name);
        });
        ui.horizontal(|ui| {
            ui.label("Author");
            ui.text_edit_singleline(&mut draft.author);
        });
        // Not `egui::ComboBox` (its own dropdown popup hardcodes `egui::
        // Order::Foreground`, with no public override -- confirmed by
        // reading egui's own source): once `dialog_popup_with` moved to
        // `Order::Tooltip` (to win against the Mixer's cable painter,
        // itself `Order::Foreground`), a *nested* ComboBox popup landed
        // *underneath* this dialog's own surface instead of above it,
        // so a click meant for a category option fell through to
        // whatever was actually on top -- unusable, and read as "the
        // whole dialog closes" (reported live). Same fix as the Root
        // note/Scale picker's own list, which hit the identical
        // problem: an inline `selectable_label` row, no nested popup at
        // all, so there is no second surface to misorder.
        ui.horizontal_wrapped(|ui| {
            ui.label("Category:");
            for cat in presets::PRESET_CATEGORIES {
                if ui.selectable_label(draft.category == cat, cat).clicked() {
                    draft.category = cat.to_string();
                }
            }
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
        match perform_save(&draft, plugin_id, &handle.controls) {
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

/// A small pad on the measured size: egui's float slack could otherwise
/// leave the window a fraction short and trigger scrollbars.
const MEASURED_SIZE_SAFETY_MARGIN: f32 = 4.0;

/// The panel's non-linear knobs outside the amp envelope (which follows
/// `widgets::adsr_cluster_format`), by param name, for
/// `effects_ui::panel_knob_formats`; `tapered_knobs_match_the_panel`
/// checks it against the knobs drawn.
pub(crate) fn tapered_knob_format(name: &str) -> Option<KnobFormat> {
    match name {
        "Filter Cutoff" => Some(KnobFormat::Frequency),
        "Filter Fade In Time" | "Filter Fade Out Time" => Some(KnobFormat::SecondsFromMs),
        _ => None,
    }
}

/// This panel's real content size, laid out once headlessly and cached;
/// the layout depends only on which named controls exist.
pub(crate) fn measure_panel_size(
    handle: &Arc<ClapInstrumentHandle>,
    track: &Arc<crate::audio::TrackHandle>,
) -> egui::Vec2 {
    static MEASURED: std::sync::OnceLock<egui::Vec2> = std::sync::OnceLock::new();
    *MEASURED.get_or_init(|| {
        let ctx = egui::Context::default();
        let mut size = egui::Vec2::ZERO;
        let mut test_note_held = false;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                size = draw_triadic_synth_panel(ui, handle, track, &mut test_note_held);
            });
        });
        size + egui::Vec2::splat(MEASURED_SIZE_SAFETY_MARGIN)
    })
}

/// The oscillator's own name, stacked one letter per line ("O"/"S"/"C"/
/// its number) in the current font and the instrument's own accent
/// color, in a narrow strip to the left of the row's waveform/knob/mod
/// content -- replaces the old horizontal "Osc N" heading that used to
/// sit above the whole row (moved on request, so the row reads as one
/// wide strip rather than a heading-topped card).
fn osc_name_strip(ui: &mut egui::Ui, osc_num: usize) {
    let accent = ui.visuals().selection.bg_fill;
    let chars = [
        'O',
        'S',
        'C',
        char::from_digit(osc_num as u32, 10).unwrap_or('?'),
    ];
    // An explicit, bounded column width (the widest glyph's own measured
    // width), not `ui.vertical_centered` -- centering needs a known
    // width to center *within*, and during the invisible width-
    // measuring probe this row's own width is unbounded (`fixed_width:
    // None`), so centering inflated this strip to egui's ~10,000pt
    // fallback and ballooned the whole row -- the exact crash class
    // `measured_size_is_finite_and_sane` exists to catch.
    let width = chars
        .iter()
        .map(|ch| {
            ui.painter()
                .layout_no_wrap(
                    ch.to_string(),
                    egui::FontId::proportional(crate::UI_FONT_SIZE),
                    accent,
                )
                .size()
                .x
        })
        .fold(0.0_f32, f32::max);
    ui.allocate_ui_with_layout(
        egui::vec2(width, ui.available_height()),
        egui::Layout::top_down(egui::Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for ch in chars {
                ui.label(
                    egui::RichText::new(ch)
                        .strong()
                        .size(crate::UI_FONT_SIZE)
                        .color(accent),
                );
            }
        },
    );
}

/// One oscillator's row: the 2x3 waveform-icon grid, a 2x2 grid of
/// mid-sized knobs (Lvl/Pan, Step/Fine) bottom-aligned, a vertical
/// separator, then that row's own "extra" section inline in the same
/// pane -- Mod for oscillators 1 and 2, Unison for oscillator 3 (see
/// `osc_row_contents`). `fixed_width`: forced to `osc_row_width`
/// (measured + widened 10%, see `draw_triadic_synth_panel`) at every
/// real call site; `None` only from the width-measuring probe itself,
/// which needs the row's own natural (unforced) width.
fn draw_osc_row(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    osc_num: usize,
    salt: usize,
    min_height: f32,
    fixed_width: Option<f32>,
) {
    styled_pane(ui, min_height, fixed_width, |ui| {
        osc_row_contents(ui, c, osc_num, salt);
    });
}

/// Split out so the width/height probes measure this exact content, same
/// reasoning as `unison_contents`. Oscillators 1 and 2 get "Mod -> Osc
/// {osc_num + 1}" as their own extra section; oscillator 3 gets Unison
/// instead -- this used to be a second pane of its own next to the Osc
/// card, merged into one pane on request (a vertical separator, not a
/// second `styled_pane`, marks the boundary between the two sections
/// now).
fn osc_row_contents(ui: &mut egui::Ui, c: &[effects::EffectControl], osc_num: usize, salt: usize) {
    ui.horizontal(|ui| {
        osc_name_strip(ui, osc_num);
        ui.add_space((OSC_COLUMN_GAP - KNOB_SPACING).max(0.0));
        if let Some(wf) = find(c, &format!("Osc {osc_num} Waveform")) {
            let current = wf.value.get().round() as u8;
            // Deliberately accent-colored, even unselected: an old
            // oscilloscope-screen look (a dark "screen" behind an
            // accent-colored trace), requested live after trying
            // the neutral-gray version. The selected icon's own
            // solid accent fill (`selection.bg_fill`, read by
            // `waveform_icon_button` itself) is what still marks
            // the current waveform.
            // `Grid` defaults `min_col_width` to `interact_size.x`
            // (~40px), which padded the 24px icon columns apart.
            egui::Grid::new((salt, "wfgrid", osc_num))
                .min_col_width(24.0)
                .spacing(OSC_GRID_SPACING)
                .show(ui, |ui| {
                    for chunk in WAVEFORM_ICONS.chunks(2) {
                        for (name, val) in chunk {
                            if super::effects_ui::waveform_icon_button(ui, *val, current == *val)
                                .on_hover_text(*name)
                                .clicked()
                            {
                                crate::parameters::apply_user_edit(wf, *val as f32);
                            }
                        }
                        ui.end_row();
                    }
                });
        }
        // Top the ambient 4px spacing up to `OSC_KNOB_GAP` -- wider than
        // the name-strip/waveform gap, so the knob column (spelled-out
        // labels now) reads as clearly its own column.
        ui.add_space((OSC_KNOB_GAP - KNOB_SPACING).max(0.0));
        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
            // Bottom-up stacking flips add order: Step/Fine (lower)
            // is added first, Level/Pan (upper) after.
            ui.horizontal(|ui| {
                step_fine_knobs(
                    ui,
                    (salt, "tune", osc_num),
                    find(c, &format!("Osc {osc_num} Coarse")),
                    find(c, &format!("Osc {osc_num} Fine")),
                    KnobSize::M,
                );
            });
            ui.horizontal(|ui| {
                if let Some(ctrl) = find(c, &format!("Osc {osc_num} Level")) {
                    labeled_knob(
                        ui,
                        "level",
                        (salt, "lvl", osc_num),
                        ctrl,
                        percent_of_control(ctrl),
                        false,
                    );
                }
                if let Some(ctrl) = find(c, &format!("Osc {osc_num} Pan")) {
                    labeled_knob(
                        ui,
                        "pan",
                        (salt, "pan", osc_num),
                        ctrl,
                        percent_of_control(ctrl),
                        true,
                    );
                }
            });
        });
        // Perpendicular to this horizontal row, so a plain vertical
        // line spanning the row's height -- the boundary between
        // this row's own osc content and its Mod/Unison section.
        ui.separator();
        if osc_num < 3 {
            mod_contents(ui, c, osc_num, osc_num + 1, salt);
        } else {
            unison_contents(ui, c, osc_num, salt);
        }
    });
}

/// The Mod/Unison column's shared width: wide enough for the pills+
/// knob content (`MOD_CONTENT_WIDTH`) *or* the wider of the two "Mod ->
/// Osc N" titles, whichever needs more room, plus the pane's own
/// margins. A compile-time const (the old `MOD_UNISON_COLUMN_WIDTH`)
/// had no way to know the title's own measured width, so it wrapped
/// once the pills grew back to a legible size — resolved at runtime
/// instead, the same way `envelope_width` already is elsewhere in this
/// file.
fn mod_unison_column_width(ui: &egui::Ui) -> f32 {
    let title_width =
        pane_heading_width(ui, "Mod -> Osc 2").max(pane_heading_width(ui, "Mod -> Osc 3"));
    MOD_CONTENT_WIDTH.max(title_width) + PANE_LEFT_MARGIN + PANE_MARGIN
}

/// The "Mod `source` -> Osc `target`" section: an Off/FM/AM/RM pill row
/// and a right-aligned Amount knob, inline inside oscillators 1 and 2's
/// own row now (used to be a separate pane of its own). Plain ASCII
/// `->`: the arrow glyph didn't render.
fn mod_contents(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    source: usize,
    target: usize,
    salt: usize,
) {
    let ty = find(c, &format!("Mod Osc {source} -> Osc {target} Type"));
    let amount = find(c, &format!("Mod Osc {source} -> Osc {target} Amount"));
    let mod_wheel = find(c, &format!("Mod Osc {source} -> Osc {target} Mod Wheel"));
    let (Some(ty), Some(amount)) = (ty, amount) else {
        return;
    };
    ui.vertical(|ui| {
        ui.set_width(mod_unison_column_width(ui));
        // Ruled across the column exactly like `unison_contents`' heading
        // (same shared column width), so the two accent rules are the
        // same width (requested live: they read as different widths).
        pane_heading(ui, format!("Mod -> Osc {target}")).finish(ui, ui.max_rect().right());
        // Off/FM/AM/RM as a 2x2 matrix (was a single row of four) so it
        // lines up with the waveform grid's own lowest two rows.
        // `egui::Grid`'s own real height lands a shade taller than this
        // estimate; see the small slack in `mod_contents_height_never_
        // exceeds_its_target_min_height` rather than chasing an exact
        // match here.
        let content_height = 2.0 * PILL_HEIGHT + MOD_GRID_SPACING.y;
        push_to_floor(ui, content_height, |ui| {
            ui.horizontal(|ui| {
                mod_type_grid(ui, ty, (salt, "modgrid", source));
                // The mod-wheel toggle (`MOD_WHEEL_TOGGLE_SIZE`, see its
                // own doc comment) sits above the Amount knob, top-
                // aligned with Off/FM; the knob's own bottom lands flush
                // with the grid's (AM/RM's) bottom, closer to where
                // Unison's own last knob sits in its row (requested
                // live).
                ui.vertical(|ui| {
                    if let Some(mod_wheel) = mod_wheel {
                        let on = mod_wheel.value.get() >= 0.5;
                        if daw_toggle_button(
                            ui,
                            MOD_WHEEL_TOGGLE_SIZE,
                            on,
                            "wheel",
                            Some(MOD_WHEEL_TOGGLE_FONT_SIZE),
                            ui.visuals().selection.bg_fill,
                        )
                        .on_hover_text("Connect to mod wheel of midi keyboard")
                        .clicked()
                        {
                            parameters::apply_user_edit(mod_wheel, if on { 0.0 } else { 1.0 });
                        }
                    } else {
                        ui.add_space(PILL_HEIGHT + MOD_GRID_SPACING.y);
                    }
                    // A little narrower than the toggle above it --
                    // nudged right to sit roughly centered under it
                    // rather than sharing its left edge (`ui.vertical`'s
                    // own default alignment). Not `vertical_centered`:
                    // this column has no explicit width of its own, and
                    // that widget needs one during the invisible
                    // measurement pass or it balloons (the same crash
                    // class `osc_name_strip` was fixed for earlier).
                    ui.horizontal(|ui| {
                        ui.add_space((MOD_WHEEL_TOGGLE_SIZE.x - KnobSize::M.px()) / 2.0);
                        knob_control_ui(
                            ui,
                            egui::Id::new((salt, "modamt", source)),
                            amount,
                            KnobSize::M,
                            percent_of_control(amount),
                        )
                        .on_hover_text("Amount");
                    });
                });
            });
        });
    });
}

/// Off/FM/AM/RM as 2 columns x 2 rows (top-left Off, top-right FM,
/// bottom-left AM, bottom-right RM) instead of `wide_pill_row`'s single
/// row of four -- same selection/click logic, `egui::Grid` laid out the
/// same way the waveform-icon grid already is.
fn mod_type_grid(ui: &mut egui::Ui, control: &effects::EffectControl, salt: impl std::hash::Hash) {
    let current = control.value.get().round() as i32;
    egui::Grid::new(salt)
        .spacing(MOD_GRID_SPACING)
        .show(ui, |ui| {
            for (row, chunk) in MOD_TYPE_LABELS.chunks(2).enumerate() {
                for (col, label) in chunk.iter().enumerate() {
                    let i = row * 2 + col;
                    if neutral_pill(ui, label, current == i as i32, MOD_PILL_WIDTH).clicked() {
                        parameters::apply_user_edit(control, i as f32);
                    }
                }
                ui.end_row();
            }
        });
}

/// [`widgets::pill_row`], but with a caller-supplied inter-button
/// spacing instead of the shared `PILL_SPACING` default — kept local to
/// this panel (see `WIDE_PILL_SPACING`'s own doc comment) rather than
/// adding a parameter to the shared function, since only this panel
/// wants it right now.
fn wide_pill_row(
    ui: &mut egui::Ui,
    control: &effects::EffectControl,
    labels: &[&str],
    spacing: f32,
) {
    let current = control.value.get().round() as i32;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = spacing;
        for (i, label) in labels.iter().enumerate() {
            if neutral_pill(ui, label, current == i as i32, PILL_WIDTH).clicked() {
                parameters::apply_user_edit(control, i as f32);
            }
        }
    });
}

/// [`widgets::pill_button`], but the border is always the theme's plain
/// neutral text gray (`noninteractive.fg_stroke`, never touched by the
/// accent takeover) rather than this instrument's own accent — with a
/// Mod and a Filter pill row both on screen (each 4 pills), an accent
/// border on every one read as "too green" once seen running (reported
/// live). Kept local rather than adding a parameter to the shared
/// function, same reasoning as `wide_pill_row` itself. The fill logic is
/// otherwise identical: still accent when selected, so the current
/// selection still stands out.
fn neutral_pill(ui: &mut egui::Ui, text: &str, selected: bool, width: f32) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(width, PILL_HEIGHT), egui::Sense::click());
    let visuals = ui.visuals().clone();
    let bg = if selected {
        visuals.selection.bg_fill
    } else if response.hovered() {
        visuals.widgets.hovered.bg_fill
    } else {
        visuals.extreme_bg_color
    };
    // Black on the bright accent fill when selected -- requested live as
    // a test, since the fill itself is now full-brightness accent rather
    // than the pale-blue `selection.stroke.color` default.
    let text_color = if selected {
        egui::Color32::BLACK
    } else {
        visuals.text_color()
    };
    let painter = ui.painter();
    painter.rect_filled(rect, 2.0, bg);
    // No border at all -- reconsidered live: "these buttons have no line
    // and look more like the grey pill buttons ... in the Drum kit"
    // (Drum Kit's own borderless-button look, `plain_pill_button` in
    // drumkit_ui.rs). Selection is shown by the fill alone.
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        text,
        egui::FontId::proportional(crate::UI_FONT_SIZE),
        text_color,
    );
    response
}

/// Osc 3's Unison (Voices/Detune/Width), the only place unison is
/// user-adjustable -- inline inside oscillator 3's own row now (used to
/// be a separate pane of its own, like Mod on rows 1-2).
fn unison_contents(ui: &mut egui::Ui, c: &[effects::EffectControl], osc_num: usize, salt: usize) {
    ui.vertical(|ui| {
        ui.set_width(mod_unison_column_width(ui));
        pane_heading(ui, "Unison").finish(ui, ui.max_rect().right());
        if let Some(ctrl) = find(c, &format!("Osc {osc_num} Unison Voices")) {
            right_aligned_knob(
                ui,
                "voices",
                (salt, "univ", osc_num),
                ctrl,
                KnobSize::M,
                KnobFormat::Steps { suffix: "" },
            );
        }
        if let Some(ctrl) = find(c, &format!("Osc {osc_num} Unison Detune")) {
            right_aligned_knob(
                ui,
                "detune",
                (salt, "unid", osc_num),
                ctrl,
                KnobSize::M,
                KnobFormat::Raw {
                    decimals: 0,
                    suffix: "\u{a2}",
                },
            );
        }
        if let Some(ctrl) = find(c, &format!("Osc {osc_num} Unison Width")) {
            right_aligned_knob(
                ui,
                "width",
                (salt, "uniw", osc_num),
                ctrl,
                KnobSize::M,
                percent_of_control(ctrl),
            );
        }
    });
}

/// The merged Output pane: Amp Envelope and Filter as two subsections of
/// one card (used to be two separate panes) so the card itself reads as
/// "this works on the combined output of all three Osc rows," per its
/// own doubled left-hand gap from the Osc column (`draw_triadic_synth_
/// panel`). `envelope_height` bounds the Envelope subsection to its own
/// budget (an `allocate_ui_with_layout` child, same technique `styled_
/// pane` itself uses to bound a whole pane) so its own `push_to_floor`
/// lands at the Envelope subsection's own floor, not the merged card's
/// -- without that bound, the Envelope's cluster would push almost all
/// the way to the bottom of the whole (now much taller) card, leaving
/// Filter almost no room. Filter gets whatever's left after the
/// separator, unbounded like it always was, since it already ends in
/// its own `push_to_floor` calls (`fade_row`'s knobs) that only need
/// `ui`'s own remaining height, not a second nested budget.
fn draw_output_box(
    ui: &mut egui::Ui,
    handle: &Arc<ClapInstrumentHandle>,
    c: &[effects::EffectControl],
    salt: usize,
    min_height: f32,
    fixed_width: f32,
    envelope_height: f32,
) {
    let (rect, headings) = styled_pane(ui, min_height, Some(fixed_width), |ui| {
        // `styled_pane`'s own `content_ui` inherits the *layout
        // direction* of whatever `Ui` built it, never resets to a fresh
        // top-down default (`StyleGuideAndTips.md`'s own documented
        // pitfall) -- here that's the horizontal row
        // `draw_triadic_synth_panel` lays the Osc column and this pane
        // out in. Wrapping the whole body in `ui.vertical` (the guide's
        // own fix, same shape `unison_contents` already uses) forces it
        // back, so the bare `ui.separator()` between Amp Envelope and
        // Filter draws as the horizontal rule it should be, not a
        // stray vertical one.
        ui.vertical(|ui| {
            let envelope = ui
                .allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), envelope_height),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| envelope_contents(ui, handle, "Amp Envelope", &AMP_ADSR_PARAM_NAMES, salt),
                )
                .inner;
            ui.separator();
            [envelope, filter_contents(ui, c, salt)]
        })
        .inner
    });
    for heading in headings {
        heading.finish_in_pane(ui, rect);
    }
}

/// One AHDSR cluster's contents, shared by the real boxes and the width
/// probe; its heading's rule is the pane's to finish.
fn envelope_contents(
    ui: &mut egui::Ui,
    handle: &Arc<ClapInstrumentHandle>,
    title: &str,
    names: &[&str; 8],
    salt: usize,
) -> PaneHeading {
    ui.vertical(|ui| {
        let heading = pane_heading(ui, title);
        if let Some(indices) = adsr_indices(&handle.controls, names) {
            // No more floor-push: that anchored the knobs to the bottom
            // of a short, standalone Envelope pane so they lined up with
            // an Osc row's own bottom-aligned knobs beside it. Now that
            // Envelope sits above Filter in one taller merged pane
            // instead, the knobs read more naturally right under the
            // title, with the ordinary pane spacing between them.
            draw_adsr_knob_cluster(ui, handle, &indices, salt, AdsrLabels::Short, 1.0);
        }
        heading
    })
    .inner
}

/// Filter controls: the title, the Off/LP/HP/BP pills under it, the
/// Cut/Res/Key knobs, then the LFO row set off by separators, then the
/// cutoff Fade in / Fade out rows -- the last three all `knob_row`s.
/// Content only (no pane wrapper), same shape as `envelope_contents`,
/// shared by the real Output pane and the width probe.
fn filter_contents(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) -> PaneHeading {
    ui.vertical(|ui| {
        let heading = pane_heading(ui, "Filter");
        if let Some(ty) = find(c, "Filter Type") {
            wide_pill_row(ui, ty, &FILTER_TYPE_LABELS, WIDE_PILL_SPACING);
        }
        ui.horizontal(|ui| {
            if let Some(ctrl) = find(c, "Filter Cutoff") {
                labeled_knob_m(ui, "cut", (salt, "cut"), ctrl, KnobFormat::Frequency);
            }
            if let Some(ctrl) = find(c, "Filter Resonance") {
                labeled_knob_m(ui, "res", (salt, "res"), ctrl, percent_of_control(ctrl));
            }
            if let Some(ctrl) = find(c, "Filter Keytrack") {
                labeled_knob_m(ui, "key", (salt, "fkey"), ctrl, percent_of_control(ctrl));
            }
        });
        ui.separator();
        let lfo: Vec<RowKnob> = [
            ("LFO Rate", "lrate", "Rate"),
            ("LFO Pitch Depth", "lpit", "Pitch depth"),
            ("LFO Filter Depth", "lflt", "Filter depth"),
            ("LFO Amp Depth", "lamp", "Amp depth"),
        ]
        .into_iter()
        .filter_map(|(name, tag, hover)| {
            let control = find(c, name)?;
            let format = if name == "LFO Rate" {
                KnobFormat::Raw {
                    decimals: 1,
                    suffix: " Hz",
                }
            } else {
                percent_of_control(control)
            };
            Some(RowKnob {
                tag,
                control,
                format,
                hover: hover.to_string(),
                centered: false,
            })
        })
        .collect();
        knob_row(ui, "LFO", salt, &lfo);
        ui.separator();
        fade_row(ui, c, salt, "fade in", "In");
        fade_row(ui, c, salt, "fade out", "Out");
        heading
    })
    .inner
}

/// One unlabeled mid-sized knob in a `knob_row`. `centered`: a bipolar
/// knob drawn like Pan (`pan_knob_control_ui`), no arc at its midpoint.
struct RowKnob<'a> {
    tag: &'static str,
    control: &'a effects::EffectControl,
    format: KnobFormat,
    hover: String,
    centered: bool,
}

/// A row with its one word on the left and `knobs` right-aligned, in
/// the order given (added right-to-left, so reversed on the way in).
fn knob_row(ui: &mut egui::Ui, label: &str, salt: usize, knobs: &[RowKnob<'_>]) {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            for knob in knobs.iter().rev() {
                let id = egui::Id::new((salt, knob.tag));
                let response = if knob.centered {
                    pan_knob_control_ui(ui, id, knob.control, KnobSize::M, knob.format)
                } else {
                    knob_control_ui(ui, id, knob.control, KnobSize::M, knob.format)
                };
                response.on_hover_text(&knob.hover);
            }
        });
    });
}

/// One cutoff-fade row: the time knob (the amp Attack knob's own 0-32 s
/// curve via `KnobFormat::SecondsFromMs`, with no tension knob on it)
/// and the bipolar amount knob, which rests at the top (0%): left of it
/// the cutoff starts below the set value (-100% = 0 Hz) and rises to
/// it, right of it starts above (+100% = 22 kHz) and drops. Fade out is
/// the same, for where the cutoff heads after release. `which` is
/// "In"/"Out", the param names' own middle word.
fn fade_row(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    label: &str,
    which: &str,
) {
    let time = find(c, &format!("Filter Fade {which} Time"));
    let amount = find(c, &format!("Filter Fade {which} Amount"));
    let (Some(time), Some(amount)) = (time, amount) else {
        return;
    };
    let (time_tag, amount_tag) = if which == "In" {
        ("fadet_in", "fadea_in")
    } else {
        ("fadet_out", "fadea_out")
    };
    let knobs = [
        RowKnob {
            tag: time_tag,
            control: time,
            format: KnobFormat::SecondsFromMs,
            hover: format!("{label} time"),
            centered: false,
        },
        RowKnob {
            tag: amount_tag,
            control: amount,
            format: percent_of_control(amount),
            hover: format!(
                "{label}: how far below (left) or above (right) the set cutoff it starts"
            ),
            centered: true,
        },
    ];
    knob_row(ui, label, salt, &knobs);
}

fn labeled_knob_m(
    ui: &mut egui::Ui,
    label: &str,
    salt: impl std::hash::Hash,
    control: &effects::EffectControl,
    format: KnobFormat,
) {
    ui.vertical(|ui| {
        ui.label(label);
        knob_control_ui(ui, egui::Id::new(salt), control, KnobSize::M, format);
    });
}

#[cfg(test)]
mod osc_row_width_regression_probe {
    use super::*;

    fn osc1_controls() -> Vec<effects::EffectControl> {
        [
            ("Osc 1 Waveform", 0.0, 5.0, 0.0),
            ("Osc 1 Coarse", -24.0, 24.0, 0.0),
            ("Osc 1 Fine", -100.0, 100.0, 0.0),
            ("Osc 1 Level", 0.0, 1.0, 1.0),
            ("Osc 1 Pan", -1.0, 1.0, 0.0),
        ]
        .into_iter()
        .map(|(name, min, max, default)| {
            effects::EffectControl::new(
                name.to_string(),
                Arc::new(crate::atomic_value::AtomicF32::new(default)),
                min,
                max,
                default,
            )
        })
        .collect()
    }

    /// `widgets::width_ballooning_regression_probe` at the call site
    /// that hit it: a content-sized Osc row handed `Align::Center` an
    /// unbounded frame. `osc1_controls` has no Mod controls, so the
    /// row's own Mod section is absent (a plain no-op guard in
    /// `mod_contents`) -- this only exercises the osc-only portion's own
    /// sizing, which is exactly what this regression is about.
    #[test]
    fn osc_row_does_not_balloon_in_an_ultra_wide_row() {
        let controls = osc1_controls();
        let ctx = egui::Context::default();
        let mut width = 0.0_f32;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_width(3000.0);
                width = ui
                    .horizontal(|ui| draw_osc_row(ui, &controls, 1, 1, 0.0, None))
                    .response
                    .rect
                    .width();
            });
        });
        assert!(
            width < 300.0,
            "Osc row ballooned to the row's width instead of its own content: {width}px"
        );
    }

    /// Bounding the column to the knob's diameter wrapped "step"/"fine";
    /// a single knob+label column must render one text line high.
    #[test]
    fn step_label_does_not_wrap_onto_two_lines() {
        let controls = osc1_controls();
        let ctx = egui::Context::default();
        let mut height = 0.0_f32;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                if let Some(ctrl) = find(&controls, "Osc 1 Coarse") {
                    height = ui
                        .horizontal(|ui| {
                            labeled_knob(
                                ui,
                                "step",
                                (1usize, "probe"),
                                ctrl,
                                KnobFormat::Raw {
                                    decimals: 0,
                                    suffix: " st",
                                },
                                true,
                            )
                        })
                        .response
                        .rect
                        .height();
                }
            });
        });
        assert!(height < 45.0, "\"Step\" label wrapped onto a second line (knob + one text line should be well under 45px): {height}px");
    }
}

#[cfg(test)]
mod pane_height_regression_probe {
    use super::*;

    fn mod_controls() -> Vec<effects::EffectControl> {
        [
            ("Mod Osc 1 -> Osc 2 Type", 0.0, 3.0, 0.0),
            ("Mod Osc 1 -> Osc 2 Amount", 0.0, 1.0, 0.0),
        ]
        .into_iter()
        .map(|(name, min, max, default)| {
            effects::EffectControl::new(
                name.to_string(),
                Arc::new(crate::atomic_value::AtomicF32::new(default)),
                min,
                max,
                default,
            )
        })
        .collect()
    }

    /// `Layout::bottom_up` wrapping a single child reports ~10px more
    /// than its budget, which made the Mod section taller than the row's
    /// own Osc content; `push_to_floor` reports only used space. Wraps
    /// `mod_contents` in its own `styled_pane` here (unlike production,
    /// where it's inline inside the wider Osc row's pane) purely to give
    /// it the same fixed height budget `draw_osc_row` would, so this
    /// still catches the same regression in isolation.
    #[test]
    fn mod_contents_height_never_exceeds_its_target_min_height() {
        let controls = mod_controls();
        let ctx = egui::Context::default();
        let mut height = 0.0_f32;
        let target_min_height = 97.0_f32;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_height(400.0);
                height = ui
                    .horizontal(|ui| {
                        styled_pane(ui, target_min_height, None, |ui| {
                            mod_contents(ui, &controls, 1, 2, 1)
                        })
                        .0
                    })
                    .inner
                    .height();
            });
        });
        // A few px of slack, not an exact match: `target_min_height`
        // here is a stand-in for whatever `pane_height` (Unison-driven,
        // `draw_triadic_synth_panel`) happens to measure as in the real
        // app, and `egui::Grid`'s own real height can land a couple px
        // off a hand-computed budget. This test's real job is catching
        // the historical ballooning-to-thousands-of-px crash class, not
        // pixel-perfect budgeting.
        let slack = 4.0_f32;
        assert!(height <= target_min_height + slack, "Mod contents grew to {height}px, well past its {target_min_height}px target plus slack (an Osc row's own height)");
    }

    /// `MOD_PILL_WIDTH` has been tuned by eye more than once (see its own
    /// doc comment) -- this is the actual failure mode to guard rather
    /// than a specific pixel value: "Off" (the widest of the four
    /// labels) must still fit inside its own pill, with a little
    /// breathing room, at whatever width gets picked.
    #[test]
    fn mod_pill_width_fits_every_label() {
        let ctx = egui::Context::default();
        let mut widest = 0.0_f32;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                for label in MOD_TYPE_LABELS {
                    let w = ui.fonts(|f| {
                        f.layout_no_wrap(
                            label.to_string(),
                            egui::FontId::proportional(crate::UI_FONT_SIZE),
                            egui::Color32::WHITE,
                        )
                        .size()
                        .x
                    });
                    widest = widest.max(w);
                }
            });
        });
        assert!(
            MOD_PILL_WIDTH >= widest + 2.0,
            "MOD_PILL_WIDTH ({MOD_PILL_WIDTH}px) is too narrow for the widest label ({widest}px) plus a little breathing room"
        );
    }

    /// `MOD_PILL_WIDTH` above has its own guard for exactly this failure
    /// mode (a hand-tuned width silently regressing past what its own
    /// label needs); `MOD_WHEEL_TOGGLE_SIZE` picks a width for "wheel"
    /// the same way and had no equivalent guard until an adversarial
    /// review pointed out the inconsistency.
    #[test]
    fn mod_wheel_toggle_width_fits_its_own_label() {
        let ctx = egui::Context::default();
        let mut width = 0.0_f32;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                width = ui.fonts(|f| {
                    f.layout_no_wrap(
                        "wheel".to_string(),
                        egui::FontId::proportional(MOD_WHEEL_TOGGLE_FONT_SIZE),
                        egui::Color32::WHITE,
                    )
                    .size()
                    .x
                });
            });
        });
        assert!(
            MOD_WHEEL_TOGGLE_SIZE.x >= width + 2.0,
            "MOD_WHEEL_TOGGLE_SIZE.x ({}px) is too narrow for \"wheel\" ({width}px) plus a little breathing room",
            MOD_WHEEL_TOGGLE_SIZE.x
        );
    }
}

#[cfg(test)]
mod output_pane_regression_probe {
    use super::*;

    /// Every control both `envelope_contents` and `filter_contents` look
    /// up, at the plugin's own ranges -- one handle for the merged Output
    /// pane, replacing the two separate pre-merge fixtures.
    fn output_controls() -> Vec<effects::EffectControl> {
        let amp_env = AMP_ADSR_PARAM_NAMES.iter().map(|name| {
            effects::EffectControl::new(
                name.to_string(),
                Arc::new(crate::atomic_value::AtomicF32::new(0.0)),
                0.0,
                1.0,
                0.0,
            )
        });
        let filter = [
            ("Filter Type", 0.0, 3.0, 0.0),
            ("Filter Cutoff", 20.0, 20000.0, 20000.0),
            ("Filter Resonance", 0.0, 100.0, 0.0),
            ("Filter Keytrack", 0.0, 100.0, 0.0),
            ("LFO Rate", 0.05, 20.0, 2.0),
            ("LFO Pitch Depth", 0.0, 100.0, 0.0),
            ("LFO Filter Depth", 0.0, 100.0, 0.0),
            ("LFO Amp Depth", 0.0, 100.0, 0.0),
            ("Filter Fade In Time", 0.0, 32000.0, 200.0),
            ("Filter Fade In Amount", -1.0, 1.0, 0.0),
            ("Filter Fade Out Time", 0.0, 32000.0, 200.0),
            ("Filter Fade Out Amount", -1.0, 1.0, 0.0),
        ]
        .into_iter()
        .map(|(name, min, max, default)| {
            effects::EffectControl::new(
                name.to_string(),
                Arc::new(crate::atomic_value::AtomicF32::new(default)),
                min,
                max,
                default,
            )
        });
        amp_env.chain(filter).collect()
    }

    fn synthetic_handle(controls: Vec<effects::EffectControl>) -> Arc<ClapInstrumentHandle> {
        Arc::new(ClapInstrumentHandle {
            plugin_path: std::path::PathBuf::new(),
            plugin_id: "probe".to_string(),
            display_name: "probe".to_string(),
            controls,
            sample_path: std::sync::Mutex::new(None),
        })
    }

    /// The merged Output pane (Amp Envelope + Filter as two subsections
    /// of one card, `draw_output_box`) must fit inside the three-Osc-
    /// rows-combined height it's given, the Envelope subsection bounded
    /// to its own one-row budget so its `push_to_floor` can't eat into
    /// Filter's own space -- replaces the two separate pre-merge probes
    /// (`amp_envelope_box_height_never_exceeds_its_target_min_height`,
    /// `filter_box_fits_the_two_row_height_it_is_given`) now that both
    /// live in one pane.
    #[test]
    fn output_box_fits_the_three_row_height_it_is_given() {
        let handle = synthetic_handle(output_controls());
        let ctx = egui::Context::default();
        let mut height = 0.0_f32;
        let pane_height = 97.0_f32;
        let target_min_height = pane_height * 3.0 + ROW_GAP * 2.0;
        let target_width = 160.0_f32;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_height(600.0);
                height = ui
                    .horizontal(|ui| {
                        draw_output_box(
                            ui,
                            &handle,
                            &handle.controls,
                            1,
                            target_min_height,
                            target_width,
                            pane_height,
                        )
                    })
                    .response
                    .rect
                    .height();
            });
        });
        assert!(height <= target_min_height, "Output box grew to {height}px, taller than the {target_min_height}px target (three Osc rows combined, incl. gaps)");
    }

    /// The amp envelope's and the filter's knobs against
    /// `panel_knob_formats`.
    #[test]
    fn tapered_knobs_match_the_panel() {
        let handle = synthetic_handle(output_controls());
        crate::ui::effects_ui::assert_drawn_tapers_match_panel_formats(
            crate::BUNDLED_TRIADIC_SYNTH_ID,
            true,
            &handle.controls,
            |ui| {
                ui.horizontal(|ui| {
                    draw_output_box(ui, &handle, &handle.controls, 1, 300.0, 160.0, 97.0)
                });
            },
        );
    }
}

#[cfg(test)]
mod measure_panel_size_regression {
    use crate::{InstrumentKind, InstrumentSlot, SlimphonicApp};

    /// Reported live: dragging TriadicSynth onto a track crashed the
    /// whole app (MESA DRI3 `xcb_dri3_pixmap_from_buffer` allocation
    /// failure, then a winit event-loop abort) the very first time this
    /// panel was measured with real controls. Root cause: `mod_contents`/
    /// `unison_contents` both end in a `right_aligned_knob`, whose
    /// `Layout::right_to_left` has no natural width of its own -- it
    /// always stretches to fill whatever it's given. The Osc/Mod merge
    /// (`osc_row_contents`) dropped the fixed `MOD_COLUMN_WIDTH` bound
    /// those sections used to be drawn at and measured them with `fixed_
    /// width: None` instead, so on the *real* `measure_panel_size` path
    /// (a fresh headless `egui::Context` with no `screen_rect` set) they
    /// ballooned out to `egui`'s ~10,000pt fallback screen size instead
    /// of their own small intrinsic width -- a synthetic test fixture
    /// missing the Mod/Unison controls entirely masked this in the
    /// existing `osc_row_width_regression_probe`. Mirrors `effects_ui.
    /// rs`'s real call to `measure_panel_size` on the exact path a
    /// drag-onto-a-track takes (`add_track` -> `open_editor_exclusively`),
    /// with a real loaded TriadicSynth handle rather than a synthetic
    /// fixture, so this exercises the Mod/Unison controls for real.
    #[test]
    fn every_heading_rule_fits_inside_its_pane() {
        let ctx = eframe::egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::TriadicSynth);
        let InstrumentSlot::Clap(handle) = &app.tracks[idx].slot else {
            panic!("expected a Clap slot");
        };
        let track = app.tracks[idx].track.clone();
        let ctx = eframe::egui::Context::default();
        let out = ctx.run(Default::default(), |ctx| {
            eframe::egui::CentralPanel::default().show(ctx, |ui| {
                super::draw_triadic_synth_panel(ui, handle, &track, &mut false);
            });
        });
        let accent = ctx.style().visuals.selection.bg_fill;
        let rules = crate::ui::widgets::assert_heading_rules_fit_their_panes(&out.shapes, accent);
        // Mod -> Osc 2, Mod -> Osc 3, Unison, Amp Envelope, Filter.
        assert_eq!(rules, 5);
    }

    #[test]
    fn measured_size_is_finite_and_sane() {
        let ctx = eframe::egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::TriadicSynth);
        let InstrumentSlot::Clap(handle) = &app.tracks[idx].slot else {
            panic!("expected a Clap slot");
        };
        let handle = handle.clone();
        let track_handle = app.tracks[idx].track.clone();
        let size = super::measure_panel_size(&handle, &track_handle);
        assert!(
            size.x.is_finite() && size.y.is_finite(),
            "measured size is not finite: {size:?}"
        );
        assert!(
            size.x > 0.0 && size.y > 0.0,
            "measured size is not positive: {size:?}"
        );
        assert!(
            size.x < 1000.0 && size.y < 1000.0,
            "measured size is implausibly large -- likely ballooned to \
             egui's unbounded-headless-pass fallback width again: {size:?}"
        );
    }

    /// The Load dialog opens below the Load button at the top of the
    /// synth window, so it must fit within the panel's own height or its
    /// bottom (the Load/Add-library buttons) falls outside the window.
    #[test]
    fn load_dialog_fits_within_the_synth_panel() {
        let ctx = eframe::egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::TriadicSynth);
        let InstrumentSlot::Clap(handle) = &app.tracks[idx].slot else {
            panic!("expected a Clap slot");
        };
        let handle = handle.clone();
        let panel = super::measure_panel_size(&handle, &app.tracks[idx].track);

        let ctx = eframe::egui::Context::default();
        let open_id = eframe::egui::Id::new("load_probe");
        ctx.memory_mut(|m| m.data.insert_temp(open_id, true));
        for _ in 0..2 {
            let _ = ctx.run(Default::default(), |ctx| {
                eframe::egui::CentralPanel::default().show(ctx, |ui| {
                    let anchor = ui.button("Load");
                    super::draw_load_popup(
                        ui,
                        &anchor,
                        &handle.plugin_id,
                        &handle,
                        open_id,
                        open_id.with("last"),
                    );
                });
            });
        }
        let dialog = ctx
            .memory(|m| m.area_rect(open_id.with("area")))
            .expect("the dialog should have been drawn");
        // Bottom edge, not just height: the dialog opens below the Load
        // button, which sits in the panel's top row here as in the app.
        assert!(
            dialog.bottom() <= panel.y,
            "Load dialog ends at {}px ({}px tall), the synth panel is only {}px",
            dialog.bottom(),
            dialog.height(),
            panel.y
        );
    }

    /// Selecting a preset in the Load dialog loads it right away and
    /// leaves the dialog open, so Down, Down auditions two presets.
    #[test]
    fn selecting_a_preset_with_the_arrow_keys_loads_it_and_keeps_browsing() {
        let ctx = eframe::egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::TriadicSynth);
        let InstrumentSlot::Clap(handle) = &app.tracks[idx].slot else {
            panic!("expected a Clap slot");
        };
        let handle = handle.clone();
        let control = &handle.controls[0];
        let ext = crate::presets::preset_extension(&handle.plugin_id);

        let dir = std::env::temp_dir().join(format!(
            "slimphonic_preset_browse_test_{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, t) in [("A", 0.25_f32), ("B", 0.75)] {
            let value = control.min() + t * (control.max() - control.min());
            let params = [(control.name.clone(), value)].into_iter().collect();
            let preset = crate::presets::PresetFile::new(
                handle.plugin_id.clone(),
                String::new(),
                String::new(),
                String::new(),
                params,
            );
            crate::presets::save_preset(&dir.join(format!("{name}.{ext}")), &preset).unwrap();
        }
        let expect = |t: f32| control.min() + t * (control.max() - control.min());

        let ctx = eframe::egui::Context::default();
        let open_id = eframe::egui::Id::new("load_probe");
        ctx.memory_mut(|m| {
            m.data.insert_temp(open_id, true);
            m.data.insert_temp(open_id.with("dir"), dir.clone());
        });
        let frame = |events: Vec<eframe::egui::Event>| {
            let input = eframe::egui::RawInput {
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                eframe::egui::CentralPanel::default().show(ctx, |ui| {
                    let anchor = ui.button("Load");
                    super::draw_load_popup(
                        ui,
                        &anchor,
                        &handle.plugin_id,
                        &handle,
                        open_id,
                        open_id.with("last"),
                    );
                });
            });
        };
        let down = || eframe::egui::Event::Key {
            key: eframe::egui::Key::ArrowDown,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: eframe::egui::Modifiers::NONE,
        };
        frame(vec![]);
        frame(vec![down()]);
        assert_eq!(control.value.get(), expect(0.25), "first preset loaded");
        frame(vec![down()]);
        assert_eq!(control.value.get(), expect(0.75), "second preset loaded");
        let still_open: bool = ctx.memory(|m| m.data.get_temp(open_id)).unwrap_or(false);
        assert!(still_open, "browsing keeps the dialog open");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
