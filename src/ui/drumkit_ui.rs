//! The bundled Drum Kit's own dedicated editor panel (`plans/
//! N.DrumKit.md`) — reached via `effects_ui::draw_instrument_panel`'s
//! plugin-id dispatch, same pattern `triadic_synth_ui`/`sampler_ui` use.
//!
//! A 4x4 pad grid (`plugins/slimphony_drumkit`'s own MIDI notes
//! 36..=51, pad 1 = note 36), each colored by its own choke group via
//! `name_color::choke_group_color` — pads sharing a group read as "the
//! same color" at a glance, an ungrouped pad stays a quiet neutral
//! gray, so the routing ("this pad chokes that pad") is visible without
//! opening anything. Click-and-hold a pad to preview it; click once to
//! select it and show its own settings in the middle pane (see below).
//!
//! Three columns, left to right (the user's own explicit redesign — the
//! panel used to be a wide top knob row plus a grid-and-one-options-pane
//! row, together far wider than any of this app's other panels): the
//! 4x4 pad grid itself (untouched — dark per-group coloring, no frame of
//! its own); a `styled_pane` box holding the *selected* pad's own
//! settings (`draw_pad_settings_pane`); and a second, narrower
//! `styled_pane` box holding the kit's own output-bus effects, **Glue**
//! (a parallel bus compressor summing all 16 pads, `crates/compressor`)
//! and **Warmth** (tape-style saturation, `crates/saturation`) —
//! `draw_output_pane`, applied in that order inside the plugin's own
//! `process()` (saturate first, then glue-compress the now-textured
//! result — the order real drum-bus mixing guidance uses, see
//! `plugins/slimphony_drumkit`'s own doc comment). Every knob in both
//! side panes is the same size and the same "label left, knob right"
//! row shape (`widgets::right_aligned_knob`) — no more Glue-gets-the-
//! big-knob special-casing — reading as one consistent settings list
//! down each pane rather than a mix of row/grid shapes.
//!
//! Click a pad to select it (and preview its sample) — its own settings
//! (sample path, Volume/Pan/Tune, Choke Group, note-off behavior) show
//! in the middle pane, not a right-click popup — the 4x4 grid's own
//! look (size, dark per-group coloring) stays untouched by this.
//!
//! **Drag-and-drop** a sample file from your OS file manager directly
//! onto a pad to load it there — *not* this app's own internal
//! `DragPayload` system (Tracks-region-local state that isn't threaded
//! through to a plugin editor window's own separate OS viewport), but
//! egui/eframe's own native OS file-drop mechanism
//! (`RawInput::hovered_files`/`dropped_files`), which is viewport-
//! independent and needed no new plumbing to reach here. A pad
//! brightens while a file is dragged over it, and drops the moment it
//! lands. "Browse for a Drum Kit…" (below) covers importing a *whole*
//! kit at once; this covers a single pad.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui;

use super::widgets::{right_aligned_knob, styled_pane, KnobFormat, KnobSize};
use crate::{name_color, truncate_label, ClapInstrumentHandle};

const PAD_COUNT: usize = 16;
/// Must match `plugins/slimphony_drumkit/src/lib.rs`'s own
/// `FIRST_PAD_NOTE` exactly.
const FIRST_PAD_NOTE: u8 = 36;
const PAD_SIZE: f32 = 56.0;
const PAD_SPACING: f32 = 6.0;
/// Mirrors the plugin's own `SLOTS_PER_PAD`/`GLUE_PARAM_ID`/
/// `WARMTH_PARAM_ID`/`CHOKE_ON_RELEASE_BASE_ID` param-id layout
/// (`plugins/slimphony_drumkit/src/lib.rs`) — `handle.controls` is
/// indexed by param id directly (`params_get_info`'s own `index ==
/// id`), so this host-side panel needs the same arithmetic to know
/// which control is which.
const SLOTS_PER_PAD: usize = 4;
const CHOKE_ON_RELEASE_BASE_ID: usize = PAD_COUNT * SLOTS_PER_PAD + 2;

fn choke_group_of(handle: &Arc<ClapInstrumentHandle>, pad: usize) -> u8 {
    handle.controls[pad * SLOTS_PER_PAD + 3].value.get().round().clamp(0.0, 255.0) as u8
}

fn choke_on_release_of(handle: &Arc<ClapInstrumentHandle>, pad: usize) -> bool {
    handle.controls[CHOKE_ON_RELEASE_BASE_ID + pad].value.get() >= 0.5
}

/// Loads `path` onto `pad`, via the plugin's own `com.slimphony.
/// drumkit.pad` extension (`clap_host::ClapInstrument::load_drum_pad`).
fn load_pad(track: &Arc<crate::audio::TrackHandle>, pad: usize, path: &str) -> bool {
    track.with_clap_instrument_mut(|inst| inst.load_drum_pad(pad as u32, path)).unwrap_or(false)
}

/// Overrides `pad`'s own display name — see `crates/clap_abi`'s own
/// `set_pad_name` doc comment.
fn set_pad_name(track: &Arc<crate::audio::TrackHandle>, pad: usize, name: &str) -> bool {
    track.with_clap_instrument_mut(|inst| inst.set_drum_pad_name(pad as u32, name)).unwrap_or(false)
}

/// The default starting folder for "Browse for a Drum Kit…" — this
/// project's own `assets/drumkits` (where this session's own real test
/// kit, `assets/drumkits/tchimera-drum-kit`, was saved), if it exists;
/// falls back to the user's home directory, then `.`, so the browser
/// always opens somewhere real rather than an empty/missing folder.
fn default_drumkit_browse_dir() -> PathBuf {
    let project_default = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/drumkits"));
    if project_default.is_dir() {
        return project_default;
    }
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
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
            } else if matches!(path.extension().and_then(|e| e.to_str()), Some("sfz") | Some("idf")) {
                files.push(path);
            }
        }
    }
    dirs.sort();
    files.sort();
    (dirs, files)
}

/// Imports a kit from whichever directory `picked` (an `.sfz` or
/// `.idf` file the user just clicked in the browser) lives in: finds
/// *some* `.sfz` file in that same directory for samples (preferring
/// one whose name contains "full_kit", the common "the whole kit in
/// one file" convention this session's own real test kit uses, else
/// just the first found) and *some* `.idf` file for nicer names —
/// independent of which of the two the user actually clicked, so
/// clicking either one imports the same real kit. Returns a status
/// message ready to show the user.
fn import_kit_from_dir(track: &Arc<crate::audio::TrackHandle>, picked: &Path) -> String {
    let Some(dir) = picked.parent() else { return "Couldn't resolve that file's own folder.".to_string() };
    let (_, files) = drumkit_browse_entries(dir);
    let sfz_files: Vec<&PathBuf> = files.iter().filter(|p| p.extension().and_then(|e| e.to_str()) == Some("sfz")).collect();
    let sfz_path = sfz_files.iter().find(|p| p.file_stem().and_then(|s| s.to_str()).is_some_and(|s| s.to_lowercase().contains("full_kit"))).or(sfz_files.first()).map(|p| (*p).clone());
    let idf_path = files.iter().find(|p| p.extension().and_then(|e| e.to_str()) == Some("idf")).cloned();

    let Some(sfz_path) = sfz_path else { return "No .sfz file found in that folder — nothing to import.".to_string() };
    let names = idf_path.as_deref().map(idf::parse_file).unwrap_or_default();

    // `parse_file`, not `parse` — resolves `#include`/`#define` first,
    // both confirmed real, common conventions by testing against the
    // real Tchimera Drum Kit (`crates/sfz`'s own doc comment).
    let regions = sfz::parse_file(&sfz_path);

    // Group by key (falling back to lokey if `key` itself wasn't set) —
    // one pad per distinct key, keeping only the highest-velocity
    // region for that key.
    let mut by_key: Vec<(i32, sfz::SfzRegion)> = Vec::new();
    for region in regions {
        if region.sample.is_empty() {
            continue;
        }
        let Some(key) = region.key.or(region.lokey) else { continue };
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
        // A `.idf` name, if one exists for this exact note — overrides
        // `load_pad`'s own filename-derived default (see `crates/
        // clap_abi`'s own `set_pad_name` doc comment).
        if let Some(entry) = names.iter().find(|e| e.note == key) {
            if set_pad_name(track, pad, &entry.name) {
                named += 1;
            }
        }
    }

    let idf_note = if idf_path.is_some() { format!(", {named} named from the .idf") } else { String::new() };
    format!("Loaded {loaded} pad(s) from {}{idf_note}.", sfz_path.file_name().unwrap_or_default().to_string_lossy())
}

/// This frame's own OS-level file drag-and-drop state, captured once
/// (reading `egui::RawInput` is cheap, but there's no reason to repeat
/// it 16 times) and handed to every pad so each can check whether *it
/// specifically* is the one being hovered/dropped on.
struct DragState {
    /// Where the pointer is right now, while a drag is in progress or a
    /// drop just landed this frame — `None` means neither is
    /// happening.
    pos: Option<egui::Pos2>,
    /// A file is currently hovering over the window (dragged, not yet
    /// released) — drives the "brighten while hovering" cue.
    hovering: bool,
    /// The first dropped file's own real filesystem path, if a file
    /// was actually released this frame. Native (non-web) builds
    /// always have a real path for a dropped file.
    dropped_path: Option<PathBuf>,
}

impl DragState {
    fn capture(ctx: &egui::Context) -> Self {
        ctx.input(|i| Self { pos: i.pointer.hover_pos(), hovering: !i.raw.hovered_files.is_empty(), dropped_path: i.raw.dropped_files.first().and_then(|f| f.path.clone()) })
    }
}

/// Rebuilt from the ground up (bare skeleton, verified visually one
/// piece at a time) after the previous version's Pad Settings pane hit
/// a real, unresolved egui rendering bug. Current shape: a top row with
/// just the "Browse for a Drum Kit…" button, then 3 columns — the pad
/// grid (unchanged), a "Pad settings" pane (title + separator only, no
/// content yet), and an "Output" pane (title + separator + Glue/Warmth
/// as label-left/knob-right rows).
pub(crate) fn draw_panel(ui: &mut egui::Ui, handle: &Arc<ClapInstrumentHandle>, track: &Arc<crate::audio::TrackHandle>) {
    draw_kit_browser_button(ui, track);
    ui.add_space(4.0);

    let drag = DragState::capture(ui.ctx());
    // Fetched once for the whole grid (not once per pad) — a real
    // `clap.note-name` FFI round trip, but cheap enough to call every
    // frame (`ClapInstrument::note_names`'s own doc comment), and this
    // is the same data every pad's own hover tooltip below reads.
    let names = track.with_clap_instrument_mut(|inst| inst.note_names()).unwrap_or_default();

    // Which pad the middle pane shows — `ui.memory()` continuous state
    // (`plans/J.StyleGuideAndTips.md` section 4), same as every other
    // per-panel flag in this file. Defaults to pad 1 rather than "none"
    // so the pane is never empty on first open.
    let selected_id = ui.id().with("drumkit_selected_pad");
    let mut selected_pad = ui.memory(|m| m.data.get_temp::<usize>(selected_id)).unwrap_or(0);

    ui.horizontal(|ui| {
        egui::Grid::new(("drumkit_grid", Arc::as_ptr(handle) as usize)).spacing([PAD_SPACING, PAD_SPACING]).show(ui, |ui| {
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
        draw_pad_settings_pane(ui, handle, track, selected_pad);
        draw_output_pane(ui, handle);
    });
    ui.memory_mut(|m| m.data.insert_temp(selected_id, selected_pad));
}

/// One Choke Group picker option: a small rounded square, filled with
/// that group's own color (`name_color::choke_group_color`) and
/// centered on a single letter — same "colored box + centered label"
/// language `draw_pad` already paints the 4x4 grid's own pads with, so
/// a choke group reads consistently whether you're looking at the grid
/// or this picker. `selected` draws a brighter border, same treatment
/// `draw_pad`'s own selection ring uses.
const CHOKE_GROUP_BUTTON_SIZE: f32 = 22.0;

fn choke_group_button(ui: &mut egui::Ui, color: egui::Color32, letter: char, selected: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(CHOKE_GROUP_BUTTON_SIZE, CHOKE_GROUP_BUTTON_SIZE), egui::Sense::click());
    let border = if selected { egui::Stroke::new(2.0_f32, egui::Color32::from_gray(230)) } else { egui::Stroke::new(1.0_f32, egui::Color32::from_gray(20)) };
    let painter = ui.painter();
    painter.rect_filled(rect, 4.0, color);
    painter.rect_stroke(rect, 4.0, border);
    painter.text(rect.center(), egui::Align2::CENTER_CENTER, letter.to_string(), egui::FontId::proportional(12.0), egui::Color32::WHITE);
    response
}

/// The middle pane: everything about whichever pad is currently
/// selected — its sample path, Volume/Pan/Tune, Choke Group, and
/// note-off behavior — one `right_aligned_knob` row per knob, all
/// stacked top-to-bottom as a list. Replaces what used to be a per-pad
/// right-click popup; the grid itself (`draw_pad`) no longer owns any
/// of this.
fn draw_pad_settings_pane(ui: &mut egui::Ui, handle: &Arc<ClapInstrumentHandle>, track: &Arc<crate::audio::TrackHandle>, pad: usize) {
    styled_pane(ui, SIDE_PANE_HEIGHT, Some(OPTIONS_PANE_WIDTH), |ui| pad_settings_contents(ui, handle, track, pad));
}

/// This pane's actual content, split out from `draw_pad_settings_pane`
/// so `measure_panel_size`'s own up-front height probe (see its own doc
/// comment) can measure this exact function instead of a second,
/// possibly-drifting copy — same shape `triadic_synth_ui.rs`'s own
/// `unison_contents`/`envelope_contents` use for the identical reason.
fn pad_settings_contents(ui: &mut egui::Ui, handle: &Arc<ClapInstrumentHandle>, track: &Arc<crate::audio::TrackHandle>, pad: usize) {
    // `ui.vertical` is load-bearing, not decorative: `styled_pane`'s
    // content `Ui` inherits its *layout direction* from whichever `Ui`
    // called it (`UiBuilder::layout`'s own doc comment — it's only ever
    // overridden explicitly, otherwise inherited), and this pane is
    // built from inside `draw_panel`'s `ui.horizontal(|ui| { grid;
    // pane; pane })`. Without forcing it back to top-down here, every
    // widget below stacks left-to-right instead of top-to-bottom — same
    // convention `triadic_synth_ui.rs`'s own `styled_pane` calls all
    // already follow (e.g. `unison_contents` wraps itself in `ui.
    // vertical` for the identical reason), just missing here until now.
    // See `StyleGuideAndTips.md` section 6 for the write-up.
    ui.vertical(|ui| {
        ui.strong(format!("Pad {} settings", pad + 1));
        ui.separator();

        let path_id = ui.id().with(("drumkit_pad_path", pad));
        let mut path = ui.memory(|m| m.data.get_temp::<String>(path_id)).unwrap_or_default();
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut path).desired_width(110.0).hint_text("/path/to/sample.wav"));
            if ui.button("Load").clicked() && !path.is_empty() {
                load_pad(track, pad, &path);
            }
        });
        ui.memory_mut(|m| m.data.insert_temp(path_id, path));
        ui.separator();

        right_aligned_knob(ui, "Vol", ("drumkit_pad_vol", pad), &handle.controls[pad * SLOTS_PER_PAD], KnobSize::M, KnobFormat::Raw { decimals: 1, suffix: " dB" });
        right_aligned_knob(ui, "Pan", ("drumkit_pad_pan", pad), &handle.controls[pad * SLOTS_PER_PAD + 1], KnobSize::M, KnobFormat::Raw { decimals: 2, suffix: "" });
        right_aligned_knob(ui, "Tune", ("drumkit_pad_tune", pad), &handle.controls[pad * SLOTS_PER_PAD + 2], KnobSize::M, KnobFormat::Raw { decimals: 0, suffix: " st" });
        ui.separator();

        let choke_group = choke_group_of(handle, pad);
        ui.label("Choke Group");
        // None first (always present), then existing groups in use
        // (each its own small color+letter square, same visual
        // language the pad grid itself already uses for these exact
        // colors), then one more square for the next unused letter —
        // clicking *that* one is what mints a new group; there's no
        // separate "+ New" control. Not a flat 0..=N scan of every
        // possible group: with `MAX_CHOKE_GROUPS` now 16, showing
        // every slot regardless of use would be sixteen squares deep
        // for a kit that's actually only using two.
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
    });
}

/// The wrapper window's own default size (`effects_ui.rs`) — computed
/// directly from this panel's own layout constants (see `draw_panel`'s
/// own doc comment for why this isn't measured via a real layout pass
/// the way `triadic_synth_ui::measure_panel_size` does it), plus a
/// generous margin for the browse-kit row, item spacing between the 3
/// columns, and `styled_pane`'s own border/margin — comfortably enough
/// rather than pixel-tight, same spirit as the Sampler's own hand-typed
/// entry in `effects_ui.rs`.
pub(crate) fn measure_panel_size() -> egui::Vec2 {
    let grid_size = PAD_SIZE * 4.0 + PAD_SPACING * 3.0;
    let width = grid_size + OPTIONS_PANE_WIDTH + OUTPUT_PANE_WIDTH + 40.0;
    let height = grid_size + 50.0;
    egui::vec2(width, height)
}

/// The "Browse for a Drum Kit…" button and the directory browser it
/// opens — same "navigate real folders, no native OS dialog" shape and
/// row content the main Browser's own "Browse for more"
/// (`ui/file_browser.rs`) uses, but as its own separate dialog
/// *window* (`ctx.show_viewport_immediate`, the same technique `top_
/// bar.rs::draw_folder_picker_window` already uses for New/Open)
/// rather than a same-window popup. A same-window popup used to be
/// tried first — real bug hit live: `egui::popup::popup_below_widget`
/// can only ever grow as tall as the *parent* viewport has room for,
/// and the Drum Kit editor's own window is short, so the popup stayed
/// visibly cramped (a handful of rows) no matter how generous a
/// `ScrollArea` height it was given internally. A real, separate
/// window has no such ceiling. State (open/closed, current directory,
/// last status message) lives in `ui.memory()` rather than `&mut
/// SlimphonyApp` fields, since this function has no app-level state to
/// reach for the way `top_bar.rs`'s own picker does.
fn draw_kit_browser_button(ui: &mut egui::Ui, track: &Arc<crate::audio::TrackHandle>) {
    let open_id = ui.id().with("drumkit_browser_open");
    let dir_id = ui.id().with("drumkit_browser_dir");
    let status_id = ui.id().with("drumkit_browser_status");
    let mut open = ui.memory(|m| m.data.get_temp::<bool>(open_id)).unwrap_or(false);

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

    // Salted with `track`'s own pointer — two different Drum Kit
    // tracks' editors can each have this dialog open at once, and each
    // needs its own independent viewport, not one shared/colliding id.
    let viewport_id = egui::ViewportId::from_hash_of(("drumkit_kit_browser", Arc::as_ptr(track) as usize));
    let builder = egui::ViewportBuilder::default().with_title("Browse for a Drum Kit").with_inner_size([380.0, 520.0]);
    let mut current_dir = ui.memory(|m| m.data.get_temp::<PathBuf>(dir_id)).unwrap_or_else(default_drumkit_browse_dir);
    let mut new_status: Option<String> = None;
    let mut close_requested = false;

    ui.ctx().show_viewport_immediate(viewport_id, builder, |ctx, _class| {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.horizontal(|ui| {
                if ui.button("⬆").on_hover_text("Up one directory").clicked() {
                    if let Some(parent) = current_dir.parent() {
                        current_dir = parent.to_path_buf();
                    }
                }
                let dir_name = current_dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| current_dir.display().to_string());
                ui.add(egui::Label::new(dir_name).truncate()).on_hover_text(current_dir.display().to_string());
            });
            ui.separator();

            let (dirs, files) = drumkit_browse_entries(&current_dir);
            egui::ScrollArea::vertical().auto_shrink([false, false]).id_salt("drumkit_browse_scroll").show(ui, |ui| {
                for dir in &dirs {
                    let name = dir.file_name().unwrap_or_default().to_string_lossy().to_string();
                    if ui.selectable_label(false, format!("📁 {}", truncate_label(&name, 40))).on_hover_text(&name).clicked() {
                        current_dir = dir.clone();
                    }
                }
                if dirs.is_empty() && files.is_empty() {
                    ui.weak("Nothing here.");
                }
                for file in &files {
                    let name = file.file_name().unwrap_or_default().to_string_lossy().to_string();
                    // Clicking either an .sfz or an .idf imports the
                    // same kit — `import_kit_from_dir` resolves both
                    // from whichever file's own directory was clicked,
                    // see that function's own doc comment.
                    if ui.selectable_label(false, format!("🥁 {}", truncate_label(&name, 40))).on_hover_text("Click to import the kit this file belongs to").clicked() {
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

/// Draws pad `pad`'s own grid cell — returns `true` exactly the frame
/// it's clicked, so `draw_panel` knows to switch the options pane on
/// the right over to this pad. Settings themselves live entirely in
/// `draw_pad_settings_pane` now; this function only draws the cell
/// itself (color, press-preview, drag target, selection ring) and the
/// hover tooltip.
fn draw_pad(ui: &mut egui::Ui, handle: &Arc<ClapInstrumentHandle>, track: &Arc<crate::audio::TrackHandle>, pad: usize, drag: &DragState, names: &[crate::clap_host::ClapNoteNameEntry], is_selected: bool) -> bool {
    let choke_group = choke_group_of(handle, pad);
    let color = name_color::choke_group_color(choke_group);
    let (rect, response) = ui.allocate_exact_size(egui::vec2(PAD_SIZE, PAD_SIZE), egui::Sense::click());

    // Darken while actually pressed — the same `gamma_multiply` dimming
    // `piano_roll.rs` already uses for its own active-key highlight —
    // so a click reads as "the pad registered" at a glance, not just
    // via the sound itself. `is_pointer_button_down_on()` is already
    // recomputed fresh every frame, so this needs no extra state beyond
    // what the press-and-hold logic below already tracks for triggering.
    let is_pressed = response.is_pointer_button_down_on();
    let fill = if is_pressed { color.gamma_multiply(0.55) } else { color };

    // Drag-and-drop: this pad is the *target* exactly when the pointer
    // (mid-drag, or right at the moment of drop) sits inside its own
    // rect — `DragState` is captured once for the whole grid, each pad
    // just checks its own bounds against it, so at most one pad is ever
    // highlighted/targeted in a given frame.
    let note = FIRST_PAD_NOTE + pad as u8;
    let is_drag_target = drag.pos.is_some_and(|p| rect.contains(p));
    let border = if is_drag_target && drag.hovering {
        // Thicker, bright — a clear "drop here" cue, deliberately more
        // visually distinct than the press-darkening above and the
        // selection ring below so none of the three states are ever
        // confused with each other.
        egui::Stroke::new(3.0_f32, egui::Color32::WHITE)
    } else if is_selected {
        egui::Stroke::new(2.0_f32, egui::Color32::from_gray(220))
    } else {
        egui::Stroke::new(1.0_f32, egui::Color32::from_gray(20))
    };

    let painter = ui.painter();
    painter.rect_filled(rect, 4.0, fill);
    painter.rect_stroke(rect, 4.0, border);
    painter.text(rect.center(), egui::Align2::CENTER_CENTER, (pad + 1).to_string(), egui::FontId::proportional(15.0), egui::Color32::WHITE);

    if is_drag_target {
        if let Some(path) = &drag.dropped_path {
            load_pad(track, pad, &path.display().to_string());
        }
    }
    let sample_hint = names.get(pad).map(|e| e.name.as_str()).unwrap_or("(empty)");
    let response = response.on_hover_text(format!("Pad {} — {sample_hint}\nClick to select. Drag a sample file here to load it.", pad + 1));

    // Press-and-hold preview — same shape every other bundled
    // instrument's own Test Note button already uses, just per-pad and
    // keyed through `ui.memory()` (continuous per-widget UI state,
    // this app's own established mechanism — `plans/J.
    // StyleGuideAndTips.md` section 4) rather than a threaded-through
    // `&mut bool`, since this panel needs 16 independent held flags,
    // not the one `draw_instrument_panel`'s own callers pass everyone
    // else.
    let held_id = ui.id().with(("drumkit_pad_held", pad));
    let was_held = ui.memory(|m| m.data.get_temp::<bool>(held_id)).unwrap_or(false);
    if is_pressed {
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

/// Shared by both side panes (`draw_pad_settings_pane`/`draw_output_pane`)
/// so they read as one consistent-height row down the panel regardless
/// of which is actually tallest — same "measure the grid, match every
/// pane to it" reasoning `triadic_synth_ui`'s own panes use, just off a
/// fixed constant here rather than a probed height, since the pad grid's
/// own size never varies.
const SIDE_PANE_HEIGHT: f32 = PAD_SIZE * 4.0 + PAD_SPACING * 3.0;
const OPTIONS_PANE_WIDTH: f32 = 190.0;

const OUTPUT_PANE_WIDTH: f32 = 110.0;

/// The third column: the kit's own output-bus effects, Glue and Warmth
/// (see this file's own top doc comment for what each does and why
/// that order) — a `right_aligned_knob` row each, label left, knob
/// right, no size distinction between the two.
fn draw_output_pane(ui: &mut egui::Ui, handle: &Arc<ClapInstrumentHandle>) {
    styled_pane(ui, SIDE_PANE_HEIGHT, Some(OUTPUT_PANE_WIDTH), |ui| {
        // `ui.vertical` here is load-bearing — see `draw_pad_settings_
        // pane`'s own doc comment for why (this pane's content `Ui`
        // would otherwise inherit `draw_panel`'s ambient horizontal
        // layout and lay Glue/Warmth out left-to-right on one line
        // instead of stacking them as two rows).
        ui.vertical(|ui| {
            ui.strong("Output");
            ui.separator();
            right_aligned_knob(ui, "Glue", "drumkit_glue", &handle.controls[64], KnobSize::M, KnobFormat::Percent { hundred_percent_at: 100.0 });
            right_aligned_knob(ui, "Warmth", "drumkit_warmth", &handle.controls[65], KnobSize::M, KnobFormat::Percent { hundred_percent_at: 100.0 });
        });
    });
}

#[cfg(test)]
mod pad_settings_height_check {
    use super::*;
    use crate::{effects, ClapInstrumentHandle};
    use std::path::PathBuf;
    use std::sync::Mutex;

    /// Pad Settings and Output are both handed the same `SIDE_PANE_
    /// HEIGHT` as their `min_height` (`draw_panel`) so they read as one
    /// even row alongside the pad grid — that only actually holds if
    /// Pad Settings' own *real* content never needs more room than
    /// that (`styled_pane` grows a pane taller than `min_height` if its
    /// content doesn't fit, which would make it taller than Output and
    /// the grid next to it). This pins that headroom with a realistic
    /// (not worst-case) amount of content: a couple of choke groups
    /// already in use, not all 16.
    #[test]
    fn pad_settings_content_fits_within_side_pane_height() {
        let controls: Vec<effects::EffectControl> = (0..82).map(|i| effects::EffectControl { name: format!("c{i}"), value: Arc::new(crate::atomic_value::AtomicF32::new(0.0)), min: 0.0, max: 1.0, default: 0.0 }).collect();
        controls[3].value.set(1.0); // pad 0 -> choke group 1 ("A")
        controls[SLOTS_PER_PAD + 3].value.set(1.0); // pad 1 -> choke group 1 ("A")
        controls[2 * SLOTS_PER_PAD + 3].value.set(2.0); // pad 2 -> choke group 2 ("B")
        let handle = Arc::new(ClapInstrumentHandle { plugin_path: PathBuf::new(), plugin_id: "probe".to_string(), display_name: "probe".to_string(), controls, sample_path: Mutex::new(None) });
        let track = crate::audio::TrackHandle::new(1);
        let ctx = egui::Context::default();
        let mut rect = egui::Rect::NOTHING;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut probe = ui.new_child(egui::UiBuilder::new().max_rect(ui.available_rect_before_wrap()).invisible());
                let (r, ()) = styled_pane(&mut probe, 0.0, Some(OPTIONS_PANE_WIDTH), |ui| pad_settings_contents(ui, &handle, &track, 0));
                rect = r;
            });
        });
        assert!(rect.height() <= SIDE_PANE_HEIGHT, "Pad settings content ({}) no longer fits within SIDE_PANE_HEIGHT ({SIDE_PANE_HEIGHT}) — it'll render taller than the Output pane/pad grid next to it", rect.height());
    }
}
