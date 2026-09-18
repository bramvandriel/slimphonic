//! The bundled Drum Kit's dedicated editor panel. A 4x4 pad grid (MIDI
//! notes 36..=51), each pad colored by its choke group via
//! `name_color::choke_group_color`; click-and-hold previews, click
//! selects and shows the pad's settings in the middle pane; the third
//! pane holds the kit's output-bus Glue and Warmth. A sample file can be
//! dragged from the OS file manager straight onto a pad
//! (`RawInput::hovered_files`/`dropped_files`, which reaches a plugin
//! editor's separate viewport unlike the app's own `DragPayload`).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui;

use super::widgets::{right_aligned_knob, styled_pane, KnobFormat, KnobSize};
use crate::{name_color, truncate_label, ClapInstrumentHandle};

const PAD_COUNT: usize = 16;
/// Must match `plugins/slimphonic_drumkit/src/lib.rs`'s own
/// `FIRST_PAD_NOTE` exactly.
const FIRST_PAD_NOTE: u8 = 36;
const PAD_SIZE: f32 = 56.0;
const PAD_SPACING: f32 = 6.0;
/// Mirrors the plugin's param-id layout; `handle.controls` is indexed
/// by param id directly.
const SLOTS_PER_PAD: usize = 4;
const CHOKE_ON_RELEASE_BASE_ID: usize = PAD_COUNT * SLOTS_PER_PAD + 2;

fn choke_group_of(handle: &Arc<ClapInstrumentHandle>, pad: usize) -> u8 {
    handle.controls[pad * SLOTS_PER_PAD + 3]
        .value
        .get()
        .round()
        .clamp(0.0, 255.0) as u8
}

fn choke_on_release_of(handle: &Arc<ClapInstrumentHandle>, pad: usize) -> bool {
    handle.controls[CHOKE_ON_RELEASE_BASE_ID + pad].value.get() >= 0.5
}

/// Loads `path` onto `pad`, via the plugin's own `com.slimphonic.
/// drumkit.pad` extension (`clap_host::ClapInstrument::load_drum_pad`).
fn load_pad(track: &Arc<crate::audio::TrackHandle>, pad: usize, path: &str) -> bool {
    let ok = track
        .with_clap_instrument_mut(|inst| inst.load_drum_pad(pad as u32, path))
        .unwrap_or(false);
    if ok {
        track.invalidate_note_names();
    }
    ok
}

/// Overrides `pad`'s own display name — see `crates/clap_abi`'s own
/// `set_pad_name` doc comment.
fn set_pad_name(track: &Arc<crate::audio::TrackHandle>, pad: usize, name: &str) -> bool {
    let ok = track
        .with_clap_instrument_mut(|inst| inst.set_drum_pad_name(pad as u32, name))
        .unwrap_or(false);
    if ok {
        track.invalidate_note_names();
    }
    ok
}

/// The default folder for "Browse for a Drum Kit…": `assets/drumkits`
/// if it exists, else home, else `.`.
fn default_drumkit_browse_dir() -> PathBuf {
    let project_default = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/drumkits"));
    if project_default.is_dir() {
        return project_default;
    }
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Subdirectories and `.sfz`/`.idf` files directly inside `dir`,
/// alphabetically — the browser's own one-directory-at-a-time listing.
fn drumkit_browse_entries(dir: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    if let Ok(read_dir) = std::fs::read_dir(dir) {
        for entry in read_dir.flatten() {
            let path = entry.path();
            if path.is_dir() {
                dirs.push(path);
            } else if matches!(
                path.extension().and_then(|e| e.to_str()),
                Some("sfz") | Some("idf")
            ) {
                files.push(path);
            }
        }
    }
    dirs.sort();
    files.sort();
    (dirs, files)
}

/// Imports a kit from `picked`'s directory: an `.sfz` for samples
/// (preferring one named "full_kit") and an `.idf` for names, whichever
/// file was clicked. Returns a status message.
fn import_kit_from_dir(track: &Arc<crate::audio::TrackHandle>, picked: &Path) -> String {
    let Some(dir) = picked.parent() else {
        return "Couldn't resolve that file's own folder.".to_string();
    };
    let (_, files) = drumkit_browse_entries(dir);
    let sfz_files: Vec<&PathBuf> = files
        .iter()
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("sfz"))
        .collect();
    let sfz_path = sfz_files
        .iter()
        .find(|p| {
            p.file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.to_lowercase().contains("full_kit"))
        })
        .or(sfz_files.first())
        .map(|p| (*p).clone());
    let idf_path = files
        .iter()
        .find(|p| p.extension().and_then(|e| e.to_str()) == Some("idf"))
        .cloned();

    let Some(sfz_path) = sfz_path else {
        return "No .sfz file found in that folder — nothing to import.".to_string();
    };
    let names = idf_path.as_deref().map(idf::parse_file).unwrap_or_default();

    // `parse_file` resolves `#include`/`#define` first.
    let regions = sfz::parse_file(&sfz_path);

    // One pad per distinct key, keeping the highest-velocity region.
    let mut by_key: Vec<(i32, sfz::SfzRegion)> = Vec::new();
    for region in regions {
        if region.sample.is_empty() {
            continue;
        }
        let Some(key) = region.key.or(region.lokey) else {
            continue;
        };
        let this_vel = region.hivel.unwrap_or(127);
        match by_key.iter_mut().find(|(k, _)| *k == key) {
            Some((_, existing)) => {
                if this_vel > existing.hivel.unwrap_or(127) {
                    *existing = region;
                }
            }
            None => by_key.push((key, region)),
        }
    }
    by_key.sort_by_key(|(key, _)| *key);

    let mut loaded = 0;
    let mut named = 0;
    for (pad, (key, region)) in by_key.into_iter().take(PAD_COUNT).enumerate() {
        let sample_path = dir.join(&region.sample);
        if !load_pad(track, pad, &sample_path.display().to_string()) {
            continue;
        }
        loaded += 1;
        // A `.idf` name for this note overrides the filename default.
        if let Some(entry) = names.iter().find(|e| e.note == key) {
            if set_pad_name(track, pad, &entry.name) {
                named += 1;
            }
        }
    }

    let idf_note = if idf_path.is_some() {
        format!(", {named} named from the .idf")
    } else {
        String::new()
    };
    format!(
        "Loaded {loaded} pad(s) from {}{idf_note}.",
        sfz_path.file_name().unwrap_or_default().to_string_lossy()
    )
}

/// This frame's OS file drag-and-drop state, captured once and handed to
/// every pad.
struct DragState {
    /// Pointer position while dragging or on the drop frame.
    pos: Option<egui::Pos2>,
    /// A file is currently hovering over the window (dragged, not yet
    /// released) — drives the "brighten while hovering" cue.
    hovering: bool,
    /// The first dropped file's path, if a file was released this frame.
    dropped_path: Option<PathBuf>,
}

impl DragState {
    fn capture(ctx: &egui::Context) -> Self {
        ctx.input(|i| Self {
            pos: i.pointer.hover_pos(),
            hovering: !i.raw.hovered_files.is_empty(),
            dropped_path: i.raw.dropped_files.first().and_then(|f| f.path.clone()),
        })
    }
}

/// Rebuilt from a bare skeleton after an unresolved egui rendering bug
/// in the previous Pad Settings pane: a "Browse for a Drum Kit…" row,
/// then the pad grid, the "Pad settings" pane and the "Output" pane.
pub(crate) fn draw_panel(
    ui: &mut egui::Ui,
    handle: &Arc<ClapInstrumentHandle>,
    track: &Arc<crate::audio::TrackHandle>,
) {
    draw_kit_browser_button(ui, track);
    ui.add_space(4.0);

    let drag = DragState::capture(ui.ctx());
    // Fetched once for the whole grid; every pad's tooltip reads it.
    let names = track.note_names_cached();

    // Which pad the middle pane shows, in `ui.memory()`; defaults to pad
    // 1 so the pane is never empty.
    let selected_id = ui.id().with("drumkit_selected_pad");
    let mut selected_pad = ui
        .memory(|m| m.data.get_temp::<usize>(selected_id))
        .unwrap_or(0);

    ui.horizontal(|ui| {
        egui::Grid::new(("drumkit_grid", Arc::as_ptr(handle) as usize))
            .spacing([PAD_SPACING, PAD_SPACING])
            .show(ui, |ui| {
                for row in 0..4 {
                    for col in 0..4 {
                        let pad = row * 4 + col;
                        if draw_pad(ui, handle, track, pad, &drag, &names, selected_pad == pad) {
                            selected_pad = pad;
                        }
                    }
                    ui.end_row();
                }
            });
        draw_pad_settings_pane(ui, handle, track, selected_pad, &names);
        draw_output_pane(ui, handle);
    });
    ui.memory_mut(|m| m.data.insert_temp(selected_id, selected_pad));
}

/// One Choke Group picker option: a small square in the group's color
/// with a centered letter, the same language as the pad grid; `selected`
/// draws a brighter border.
const CHOKE_GROUP_BUTTON_SIZE: f32 = 22.0;

fn choke_group_button(
    ui: &mut egui::Ui,
    color: egui::Color32,
    letter: char,
    selected: bool,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(CHOKE_GROUP_BUTTON_SIZE, CHOKE_GROUP_BUTTON_SIZE),
        egui::Sense::click(),
    );
    let border = if selected {
        egui::Stroke::new(2.0_f32, egui::Color32::from_gray(230))
    } else {
        egui::Stroke::new(1.0_f32, egui::Color32::from_gray(20))
    };
    let painter = ui.painter();
    painter.rect_filled(rect, 4.0, color);
    painter.rect_stroke(rect, 4.0, border);
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        letter.to_string(),
        egui::FontId::proportional(12.0),
        egui::Color32::WHITE,
    );
    response
}

/// The middle pane: the selected pad's sample path, Volume/Pan/Tune,
/// Choke Group and note-off behavior, one row per knob.
fn draw_pad_settings_pane(
    ui: &mut egui::Ui,
    handle: &Arc<ClapInstrumentHandle>,
    track: &Arc<crate::audio::TrackHandle>,
    pad: usize,
    names: &[crate::clap_host::ClapNoteNameEntry],
) {
    styled_pane(ui, SIDE_PANE_HEIGHT, Some(OPTIONS_PANE_WIDTH), |ui| {
        pad_settings_contents(ui, handle, track, pad, names)
    });
}

/// Split out so the height probe measures this exact content.
fn pad_settings_contents(
    ui: &mut egui::Ui,
    handle: &Arc<ClapInstrumentHandle>,
    track: &Arc<crate::audio::TrackHandle>,
    pad: usize,
    names: &[crate::clap_host::ClapNoteNameEntry],
) {
    // `ui.vertical` is load-bearing: `styled_pane`'s content `Ui` inherits
    // the caller's layout direction, and this pane is built inside a
    // `ui.horizontal`, so without it every row stacks left-to-right.
    ui.vertical(|ui| {
        ui.strong(format!("Pad {} settings", pad + 1));
        ui.separator();

        right_aligned_knob(ui, "Vol", ("drumkit_pad_vol", pad), &handle.controls[pad * SLOTS_PER_PAD], KnobSize::M, KnobFormat::Raw { decimals: 1, suffix: " dB" });
        right_aligned_knob(ui, "Pan", ("drumkit_pad_pan", pad), &handle.controls[pad * SLOTS_PER_PAD + 1], KnobSize::M, KnobFormat::Raw { decimals: 2, suffix: "" });
        right_aligned_knob(ui, "Tune", ("drumkit_pad_tune", pad), &handle.controls[pad * SLOTS_PER_PAD + 2], KnobSize::M, KnobFormat::Raw { decimals: 0, suffix: " st" });
        ui.separator();

        let choke_group = choke_group_of(handle, pad);
        ui.label("Choke Group");
        // None, then the groups in use, then one square for the next unused
        // letter (clicking it mints a new group); not all 16 slots.
        let mut used: Vec<u8> = (0..PAD_COUNT).map(|p| choke_group_of(handle, p)).filter(|&g| g > 0).collect();
        used.sort_unstable();
        used.dedup();
        ui.horizontal_wrapped(|ui| {
            if choke_group_button(ui, name_color::choke_group_color(0), 'X', choke_group == 0).on_hover_text("None").clicked() {
                handle.controls[pad * SLOTS_PER_PAD + 3].value.set(0.0);
            }
            for g in &used {
                if choke_group_button(ui, name_color::choke_group_color(*g), name_color::choke_group_letter(*g), choke_group == *g).on_hover_text(name_color::choke_group_label(*g)).clicked() {
                    handle.controls[pad * SLOTS_PER_PAD + 3].value.set(*g as f32);
                }
            }
            if let Some(next) = (1u8..=name_color::MAX_CHOKE_GROUPS).find(|g| !used.contains(g)) {
                if choke_group_button(ui, name_color::choke_group_color(next), name_color::choke_group_letter(next), false).on_hover_text(format!("New: {}", name_color::choke_group_label(next))).clicked() {
                    handle.controls[pad * SLOTS_PER_PAD + 3].value.set(next as f32);
                }
            }
        });
        ui.separator();

        let choke_on_release = choke_on_release_of(handle, pad);
        if ui.checkbox(&mut { choke_on_release }, "Note-off stops sample").on_hover_text("Off (default): the pad always plays the full sample, like a real drum machine one-shot.\nOn: releasing the key stops it immediately — useful for a hi-hat/cymbal you want to choke by hand.").changed() {
            handle.controls[CHOKE_ON_RELEASE_BASE_ID + pad].value.set(if choke_on_release { 0.0 } else { 1.0 });
        }
        ui.separator();

        let sample_name = names.get(pad).map(|e| e.name.as_str()).unwrap_or("(empty)");
        draw_pad_sample_loader(ui, track, pad, sample_name);
    });
}

/// "Load Sample…" and its file-browser dialog, a separate window like
/// `draw_kit_browser_button` (a same-window popup can't grow past this
/// short editor window), filtered by `is_supported_audio_file`.
/// Starts in the first configured sample-library root, not
/// `assets/drumkits` (kit definitions, which could show as empty), else
/// home.
fn default_sample_browse_dir() -> PathBuf {
    crate::settings::load_sample_libraries()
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

fn draw_pad_sample_loader(
    ui: &mut egui::Ui,
    track: &Arc<crate::audio::TrackHandle>,
    pad: usize,
    current_name: &str,
) {
    let open_id = ui.id().with(("drumkit_pad_load_open", pad));
    let dir_id = ui.id().with(("drumkit_pad_load_dir", pad));
    let status_id = ui.id().with(("drumkit_pad_load_status", pad));
    let mut open = ui
        .memory(|m| m.data.get_temp::<bool>(open_id))
        .unwrap_or(false);

    ui.horizontal(|ui| {
        if ui.button("Load Sample…").clicked() {
            open = !open;
        }
        ui.weak(truncate_label(current_name, 16))
            .on_hover_text(current_name);
    });
    ui.memory_mut(|m| m.data.insert_temp(open_id, open));
    if let Some(status) = ui.memory(|m| m.data.get_temp::<String>(status_id)) {
        ui.weak(status);
    }
    if !open {
        return;
    }

    // Salted with `track`'s pointer and `pad`, so every open dialog has
    // its own viewport.
    let viewport_id = egui::ViewportId::from_hash_of((
        "drumkit_pad_sample_browser",
        Arc::as_ptr(track) as usize,
        pad,
    ));
    let builder = egui::ViewportBuilder::default()
        .with_title(format!("Load Sample — Pad {}", pad + 1))
        .with_inner_size([380.0, 520.0]);
    let mut current_dir = ui
        .memory(|m| m.data.get_temp::<PathBuf>(dir_id))
        .unwrap_or_else(default_sample_browse_dir);
    let mut picked: Option<PathBuf> = None;
    let mut close_requested = false;

    ui.ctx()
        .show_viewport_immediate(viewport_id, builder, |ctx, _class| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if ui.button("⬆").on_hover_text("Up one directory").clicked() {
                        if let Some(parent) = current_dir.parent() {
                            current_dir = parent.to_path_buf();
                        }
                    }
                    let dir_name = current_dir
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| current_dir.display().to_string());
                    ui.add(egui::Label::new(dir_name).truncate())
                        .on_hover_text(current_dir.display().to_string());
                });
                ui.separator();

                let mut dirs: Vec<PathBuf> = Vec::new();
                let mut files: Vec<PathBuf> = Vec::new();
                if let Ok(read_dir) = std::fs::read_dir(&current_dir) {
                    for entry in read_dir.flatten() {
                        let entry_path = entry.path();
                        if entry_path.is_dir() {
                            dirs.push(entry_path);
                        } else if super::file_browser::is_supported_audio_file(&entry_path) {
                            files.push(entry_path);
                        }
                    }
                }
                dirs.sort();
                files.sort();

                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .id_salt(("drumkit_sample_browse_scroll", pad))
                    .show(ui, |ui| {
                        for dir in &dirs {
                            let name = dir
                                .file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .to_string();
                            if ui
                                .selectable_label(
                                    false,
                                    format!("📁 {}", truncate_label(&name, 40)),
                                )
                                .on_hover_text(&name)
                                .clicked()
                            {
                                current_dir = dir.clone();
                            }
                        }
                        if dirs.is_empty() && files.is_empty() {
                            ui.weak("No supported audio files here.");
                        }
                        for file in &files {
                            let name = file
                                .file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .to_string();
                            if ui
                                .selectable_label(
                                    false,
                                    format!("🎵 {}", truncate_label(&name, 40)),
                                )
                                .clicked()
                            {
                                picked = Some(file.clone());
                            }
                        }
                    });
            });
            if ctx.input(|i| i.viewport().close_requested()) {
                close_requested = true;
            }
        });

    ui.memory_mut(|m| m.data.insert_temp(dir_id, current_dir));
    if let Some(path) = picked {
        // Surfaced regardless of outcome; a failure used to look like
        // nothing happened.
        let status = if load_pad(track, pad, &path.display().to_string()) {
            format!(
                "Loaded {}.",
                path.file_name().unwrap_or_default().to_string_lossy()
            )
        } else {
            format!(
                "Failed to load {}.",
                path.file_name().unwrap_or_default().to_string_lossy()
            )
        };
        ui.memory_mut(|m| m.data.insert_temp(status_id, status));
        close_requested = true;
    }
    if close_requested {
        ui.memory_mut(|m| m.data.insert_temp(open_id, false));
    }
}

/// The wrapper window's default size, from this panel's layout constants
/// plus a generous margin.
pub(crate) fn measure_panel_size() -> egui::Vec2 {
    let grid_size = PAD_SIZE * 4.0 + PAD_SPACING * 3.0;
    let width = grid_size + OPTIONS_PANE_WIDTH + OUTPUT_PANE_WIDTH + 40.0;
    let height = grid_size + 50.0;
    egui::vec2(width, height)
}

/// The "Browse for a Drum Kit…" button and its directory browser, as a
/// separate dialog window: a same-window `popup_below_widget` can only
/// grow as tall as the short editor window, so it stayed cramped. State
/// lives in `ui.memory()` since there's no app-level state here.
fn draw_kit_browser_button(ui: &mut egui::Ui, track: &Arc<crate::audio::TrackHandle>) {
    let open_id = ui.id().with("drumkit_browser_open");
    let dir_id = ui.id().with("drumkit_browser_dir");
    let status_id = ui.id().with("drumkit_browser_status");
    let mut open = ui
        .memory(|m| m.data.get_temp::<bool>(open_id))
        .unwrap_or(false);

    ui.horizontal(|ui| {
        if ui.button("Browse for a Drum Kit…").clicked() {
            open = !open;
        }
        if let Some(status) = ui.memory(|m| m.data.get_temp::<String>(status_id)) {
            ui.weak(status);
        }
    });
    ui.memory_mut(|m| m.data.insert_temp(open_id, open));
    if !open {
        return;
    }

    // Salted with `track`'s pointer: two editors can each have this open.
    let viewport_id =
        egui::ViewportId::from_hash_of(("drumkit_kit_browser", Arc::as_ptr(track) as usize));
    let builder = egui::ViewportBuilder::default()
        .with_title("Browse for a Drum Kit")
        .with_inner_size([380.0, 520.0]);
    let mut current_dir = ui
        .memory(|m| m.data.get_temp::<PathBuf>(dir_id))
        .unwrap_or_else(default_drumkit_browse_dir);
    let mut new_status: Option<String> = None;
    let mut close_requested = false;

    ui.ctx()
        .show_viewport_immediate(viewport_id, builder, |ctx, _class| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if ui.button("⬆").on_hover_text("Up one directory").clicked() {
                        if let Some(parent) = current_dir.parent() {
                            current_dir = parent.to_path_buf();
                        }
                    }
                    let dir_name = current_dir
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| current_dir.display().to_string());
                    ui.add(egui::Label::new(dir_name).truncate())
                        .on_hover_text(current_dir.display().to_string());
                });
                ui.separator();

                let (dirs, files) = drumkit_browse_entries(&current_dir);
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .id_salt("drumkit_browse_scroll")
                    .show(ui, |ui| {
                        for dir in &dirs {
                            let name = dir
                                .file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .to_string();
                            if ui
                                .selectable_label(
                                    false,
                                    format!("📁 {}", truncate_label(&name, 40)),
                                )
                                .on_hover_text(&name)
                                .clicked()
                            {
                                current_dir = dir.clone();
                            }
                        }
                        if dirs.is_empty() && files.is_empty() {
                            ui.weak("Nothing here.");
                        }
                        for file in &files {
                            let name = file
                                .file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .to_string();
                            // Either an .sfz or an .idf imports the same kit.
                            if ui
                                .selectable_label(
                                    false,
                                    format!("🥁 {}", truncate_label(&name, 40)),
                                )
                                .on_hover_text("Click to import the kit this file belongs to")
                                .clicked()
                            {
                                new_status = Some(import_kit_from_dir(track, file));
                                close_requested = true;
                            }
                        }
                    });
            });
            if ctx.input(|i| i.viewport().close_requested()) {
                close_requested = true;
            }
        });

    ui.memory_mut(|m| m.data.insert_temp(dir_id, current_dir));
    if let Some(status) = new_status {
        ui.memory_mut(|m| m.data.insert_temp(status_id, status));
    }
    if close_requested {
        ui.memory_mut(|m| m.data.insert_temp(open_id, false));
    }
}

/// The grid tile's label for `pad`: a plain number while unconfigured
/// (`note_names` defaults to "Pad N", which is redundant), else the real
/// name truncated hard. Pure, for a direct test.
fn pad_grid_label(pad: usize, names: &[crate::clap_host::ClapNoteNameEntry]) -> String {
    let default_name = format!("Pad {}", pad + 1);
    match names.get(pad).map(|e| e.name.as_str()) {
        Some(name) if name != default_name => truncate_label(name, 6),
        _ => (pad + 1).to_string(),
    }
}

/// Draws pad `pad`'s grid cell (color, press-preview, drag target,
/// selection ring, tooltip); returns `true` the frame it's clicked.
fn draw_pad(
    ui: &mut egui::Ui,
    handle: &Arc<ClapInstrumentHandle>,
    track: &Arc<crate::audio::TrackHandle>,
    pad: usize,
    drag: &DragState,
    names: &[crate::clap_host::ClapNoteNameEntry],
    is_selected: bool,
) -> bool {
    let choke_group = choke_group_of(handle, pad);
    let color = name_color::choke_group_color(choke_group);
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(PAD_SIZE, PAD_SIZE), egui::Sense::click());

    let note = FIRST_PAD_NOTE + pad as u8;

    // `mouse_down` alone drives note_on/note_off: folding
    // `is_note_active` into the trigger condition self-latched (the
    // note-off branch never ran), leaving the pad stuck "pressed".
    let mouse_down = response.is_pointer_button_down_on();

    // Darken while pressed, from either the mouse or `is_note_active` (a
    // MIDI keyboard hit darkens the same way). Cosmetic only; never feeds
    // back into the trigger.
    let is_pressed = mouse_down || track.is_note_active(note);
    let fill = if is_pressed {
        color.gamma_multiply(0.55)
    } else {
        color
    };

    // This pad is the drop target exactly when the pointer is inside it.
    let is_drag_target = drag.pos.is_some_and(|p| rect.contains(p));
    let border = if is_drag_target && drag.hovering {
        // A thick bright "drop here" cue, distinct from the other states.
        egui::Stroke::new(3.0_f32, egui::Color32::WHITE)
    } else if is_selected {
        egui::Stroke::new(2.0_f32, egui::Color32::from_gray(220))
    } else {
        egui::Stroke::new(1.0_f32, egui::Color32::from_gray(20))
    };

    let pad_label = pad_grid_label(pad, names);
    let label_font_size = if pad_label.chars().count() <= 2 {
        15.0
    } else {
        11.0
    };

    let painter = ui.painter();
    painter.rect_filled(rect, 4.0, fill);
    painter.rect_stroke(rect, 4.0, border);
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        pad_label,
        egui::FontId::proportional(label_font_size),
        egui::Color32::WHITE,
    );

    if is_drag_target {
        if let Some(path) = &drag.dropped_path {
            load_pad(track, pad, &path.display().to_string());
        }
    }
    let sample_hint = names.get(pad).map(|e| e.name.as_str()).unwrap_or("(empty)");
    let response = response.on_hover_text(format!(
        "Pad {} — {sample_hint}\nClick to select. Drag a sample file here to load it.",
        pad + 1
    ));

    // Press-and-hold preview, keyed through `ui.memory()` since this
    // panel needs 16 independent held flags.
    let held_id = ui.id().with(("drumkit_pad_held", pad));
    let was_held = ui
        .memory(|m| m.data.get_temp::<bool>(held_id))
        .unwrap_or(false);
    if mouse_down {
        if !was_held {
            track.note_on(note, 100);
        }
        ui.memory_mut(|m| m.data.insert_temp(held_id, true));
    } else if was_held {
        track.note_off(note);
        ui.memory_mut(|m| m.data.insert_temp(held_id, false));
    }

    response.clicked() || response.secondary_clicked()
}

/// Shared by both side panes so they read as one row alongside the grid,
/// whose size never varies.
const SIDE_PANE_HEIGHT: f32 = PAD_SIZE * 4.0 + PAD_SPACING * 3.0;
const OPTIONS_PANE_WIDTH: f32 = 190.0;

const OUTPUT_PANE_WIDTH: f32 = 110.0;

/// The third column: Glue and Warmth, one `right_aligned_knob` row each.
fn draw_output_pane(ui: &mut egui::Ui, handle: &Arc<ClapInstrumentHandle>) {
    styled_pane(ui, SIDE_PANE_HEIGHT, Some(OUTPUT_PANE_WIDTH), |ui| {
        // `ui.vertical` is load-bearing; see `pad_settings_contents`.
        ui.vertical(|ui| {
            ui.strong("Output");
            ui.separator();
            right_aligned_knob(
                ui,
                "Glue",
                "drumkit_glue",
                &handle.controls[64],
                KnobSize::M,
                KnobFormat::Percent {
                    hundred_percent_at: 100.0,
                },
            );
            right_aligned_knob(
                ui,
                "Warmth",
                "drumkit_warmth",
                &handle.controls[65],
                KnobSize::M,
                KnobFormat::Percent {
                    hundred_percent_at: 100.0,
                },
            );
        });
    });
}

#[cfg(test)]
mod pad_settings_height_check {
    use super::*;
    use crate::{effects, ClapInstrumentHandle};
    use std::path::PathBuf;
    use std::sync::Mutex;

    /// Pad Settings must fit `SIDE_PANE_HEIGHT` with realistic content (a
    /// couple of choke groups in use), or it grows past Output and the
    /// grid.
    #[test]
    fn pad_settings_content_fits_within_side_pane_height() {
        let controls: Vec<effects::EffectControl> = (0..82)
            .map(|i| {
                effects::EffectControl::new(
                    format!("c{i}"),
                    Arc::new(crate::atomic_value::AtomicF32::new(0.0)),
                    0.0,
                    1.0,
                    0.0,
                )
            })
            .collect();
        controls[3].value.set(1.0); // pad 0 -> choke group 1 ("A")
        controls[SLOTS_PER_PAD + 3].value.set(1.0); // pad 1 -> choke group 1 ("A")
        controls[2 * SLOTS_PER_PAD + 3].value.set(2.0); // pad 2 -> choke group 2 ("B")
        let handle = Arc::new(ClapInstrumentHandle {
            plugin_path: PathBuf::new(),
            plugin_id: "probe".to_string(),
            display_name: "probe".to_string(),
            controls,
            sample_path: Mutex::new(None),
        });
        let track = crate::audio::TrackHandle::new(1);
        let ctx = egui::Context::default();
        let mut rect = egui::Rect::NOTHING;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut probe = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(ui.available_rect_before_wrap())
                        .invisible(),
                );
                let (r, ()) = styled_pane(&mut probe, 0.0, Some(OPTIONS_PANE_WIDTH), |ui| {
                    pad_settings_contents(ui, &handle, &track, 0, &[])
                });
                rect = r;
            });
        });
        assert!(rect.height() <= SIDE_PANE_HEIGHT, "Pad settings content ({}) no longer fits within SIDE_PANE_HEIGHT ({SIDE_PANE_HEIGHT}) — it'll render taller than the Output pane/pad grid next to it", rect.height());
    }
}

#[cfg(test)]
mod pad_grid_label_tests {
    use super::*;
    use crate::clap_host::ClapNoteNameEntry;

    fn entry(pad: usize, name: &str) -> ClapNoteNameEntry {
        ClapNoteNameEntry {
            name: name.to_string(),
            port: -1,
            key: FIRST_PAD_NOTE as i16 + pad as i16,
            channel: -1,
        }
    }

    #[test]
    fn unconfigured_pad_shows_a_plain_number() {
        let names = [entry(0, "Pad 1"), entry(1, "Pad 2")];
        assert_eq!(pad_grid_label(0, &names), "1");
        assert_eq!(pad_grid_label(1, &names), "2");
    }

    #[test]
    fn missing_entry_also_falls_back_to_a_plain_number() {
        // Fewer entries than pads must degrade gracefully.
        let names: [ClapNoteNameEntry; 0] = [];
        assert_eq!(pad_grid_label(5, &names), "6");
    }

    #[test]
    fn a_real_pad_name_replaces_the_number() {
        let names = [entry(0, "Kick")];
        assert_eq!(pad_grid_label(0, &names), "Kick");
    }

    #[test]
    fn a_long_pad_name_gets_truncated_to_fit_the_tile() {
        let names = [entry(0, "Deep808KickDrum")];
        let label = pad_grid_label(0, &names);
        assert!(
            label.chars().count() <= 6,
            "expected a hard-truncated label, got {label:?}"
        );
        assert!(
            label.ends_with('…'),
            "expected the truncated label to end with an ellipsis, got {label:?}"
        );
    }
}
