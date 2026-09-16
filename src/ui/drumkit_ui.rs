//! The bundled Drum Kit's own dedicated editor panel (`plans/
//! N.DrumKit.md`) — reached via `effects_ui::draw_instrument_panel`'s
//! plugin-id dispatch, same pattern `triadic_synth_ui`/`sampler_ui` use.
//!
//! A 4x4 pad grid (`plugins/slimphony_drumkit`'s own MIDI notes
//! 36..=51, pad 1 = note 36), each colored by its own choke group via
//! `name_color::choke_group_color` — pads sharing a group read as "the
//! same color" at a glance, an ungrouped pad stays a quiet neutral
//! gray, so the routing ("this pad chokes that pad") is visible without
//! opening anything. Click-and-hold a pad to preview it; right-click
//! for its own settings (Volume/Pan/Tune/Choke Group, and loading a
//! sample onto it).
//!
//! Below the grid: **Glue** (a parallel bus compressor summing all 16
//! pads, `crates/compressor`) and **Warmth** (tape-style saturation,
//! `crates/saturation`) — applied in that order inside the plugin's own
//! `process()` (saturate first, then glue-compress the now-textured
//! result — the order real drum-bus mixing guidance uses, see
//! `plugins/slimphony_drumkit`'s own doc comment). Glue gets the larger,
//! more prominent knob; it's the one control this feature was built
//! around.
//!
//! Click a pad to select it (and preview its sample) — its own settings
//! (sample path, Volume/Pan/Tune, Choke Group, note-off behavior) show
//! in the gradient options pane to the right of the grid
//! (`draw_pad_options_pane`, `ui/widgets.rs::styled_pane` — the same
//! "boxes with a barely-visible top-left-lit gradient" language
//! `triadic_synth_ui`/`delay_ui` already use, per `plans/J.
//! StyleGuideAndTips.md`), not a right-click popup — the 4x4 grid's own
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

use super::widgets::{labeled_knob_control_sized, styled_pane, KnobFormat, KnobSize};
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
    let sfz_path = sfz_files
        .iter()
        .find(|p| p.file_stem().and_then(|s| s.to_str()).is_some_and(|s| s.to_lowercase().contains("full_kit")))
        .or(sfz_files.first())
        .map(|p| (*p).clone());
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

pub(crate) fn draw_panel(ui: &mut egui::Ui, handle: &Arc<ClapInstrumentHandle>, track: &Arc<crate::audio::TrackHandle>) {
    ui.horizontal(|ui| {
        labeled_knob_control_sized(ui, "Glue", "drumkit_glue", &handle.controls[64], KnobSize::L, KnobFormat::Percent { hundred_percent_at: 100.0 }, 50.0);
        labeled_knob_control_sized(ui, "Warmth", "drumkit_warmth", &handle.controls[65], KnobSize::M, KnobFormat::Percent { hundred_percent_at: 100.0 }, 60.0);
    });
    ui.separator();

    draw_kit_browser_button(ui, track);
    ui.separator();

    let drag = DragState::capture(ui.ctx());
    // Fetched once for the whole grid (not once per pad) — a real
    // `clap.note-name` FFI round trip, but cheap enough to call every
    // frame (`ClapInstrument::note_names`'s own doc comment), and this
    // is the same data every pad's own hover tooltip below reads.
    let names = track.with_clap_instrument_mut(|inst| inst.note_names()).unwrap_or_default();

    // Which pad the options pane on the right shows — `ui.memory()`
    // continuous state (`plans/J.StyleGuideAndTips.md` section 4),
    // same as every other per-panel flag in this file. Defaults to pad
    // 1 rather than "none" so the pane is never empty on first open.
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
        draw_pad_options_pane(ui, handle, track, selected_pad);
    });
    ui.memory_mut(|m| m.data.insert_temp(selected_id, selected_pad));
}

/// The "Browse for a Drum Kit…" button and the in-app directory
/// browser popup it opens — the same "navigate real folders, no native
/// OS dialog" shape the main Browser's own "Browse for more" already
/// uses (`ui/file_browser.rs::draw_midi_file_browser`), kept entirely
/// local to this panel (`ui.memory()`) since this function has no
/// `&mut SlimphonyApp` to keep app-level browser state on the way that
/// one does.
fn draw_kit_browser_button(ui: &mut egui::Ui, track: &Arc<crate::audio::TrackHandle>) {
    let popup_id = ui.make_persistent_id("drumkit_browser_popup");
    let dir_id = ui.id().with("drumkit_browser_dir");
    let status_id = ui.id().with("drumkit_browser_status");

    ui.horizontal(|ui| {
        let button = ui.button("Browse for a Drum Kit…");
        if button.clicked() {
            ui.memory_mut(|m| m.toggle_popup(popup_id));
        }
        if let Some(status) = ui.memory(|m| m.data.get_temp::<String>(status_id)) {
            ui.weak(status);
        }

        egui::popup::popup_below_widget(ui, popup_id, &button, egui::popup::PopupCloseBehavior::CloseOnClickOutside, |ui| {
            ui.set_min_width(260.0);
            let mut current_dir = ui.memory(|m| m.data.get_temp::<PathBuf>(dir_id)).unwrap_or_else(default_drumkit_browse_dir);

            ui.horizontal(|ui| {
                if ui.button("⬆").on_hover_text("Up one directory").clicked() {
                    if let Some(parent) = current_dir.parent() {
                        current_dir = parent.to_path_buf();
                    }
                }
                let dir_name = current_dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| current_dir.display().to_string());
                ui.add(egui::Label::new(dir_name).truncate()).on_hover_text(current_dir.display().to_string());
            });

            let (dirs, files) = drumkit_browse_entries(&current_dir);
            // Reported twice now: a guessed pixel constant (240px, then
            // 420px) kept undershooting how tall a `SelectableLabel`
            // row here actually renders. Computed directly from egui's
            // own row-height metrics instead — `interact_size.y` is the
            // same minimum height `SelectableLabel` itself clamps to
            // (see its own `Widget` impl), so this can't drift out of
            // sync with the real rows again — fixed at 16 of them, per
            // the user's own explicit choice between that and a
            // dynamically-growing popup.
            let row_height = ui.spacing().interact_size.y + ui.spacing().item_spacing.y;
            egui::ScrollArea::vertical().max_height(row_height * 16.0).id_salt("drumkit_browse_scroll").show(ui, |ui| {
                for dir in &dirs {
                    let name = dir.file_name().unwrap_or_default().to_string_lossy().to_string();
                    if ui.selectable_label(false, format!("📁 {}", truncate_label(&name, 26))).on_hover_text(&name).clicked() {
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
                    if ui.selectable_label(false, format!("🥁 {}", truncate_label(&name, 26))).on_hover_text("Click to import the kit this file belongs to").clicked() {
                        let status = import_kit_from_dir(track, file);
                        ui.memory_mut(|m| m.data.insert_temp(status_id, status));
                        ui.memory_mut(|m| m.toggle_popup(popup_id));
                    }
                }
            });

            ui.memory_mut(|m| m.data.insert_temp(dir_id, current_dir));
        });
    });
}

/// Draws pad `pad`'s own grid cell — returns `true` exactly the frame
/// it's clicked, so `draw_panel` knows to switch the options pane on
/// the right over to this pad. Settings themselves live entirely in
/// `draw_pad_options_pane` now; this function only draws the cell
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

const OPTIONS_PANE_WIDTH: f32 = 230.0;

/// The gradient options pane to the right of the pad grid (`ui/
/// widgets.rs::styled_pane`, the same look `triadic_synth_ui`/`delay_ui`
/// already use) — everything about whichever pad is currently
/// selected: its sample path, Volume/Pan/Tune, Choke Group, and
/// note-off behavior. Replaces what used to be a per-pad right-click
/// popup; the grid itself (`draw_pad`) no longer owns any of this.
fn draw_pad_options_pane(ui: &mut egui::Ui, handle: &Arc<ClapInstrumentHandle>, track: &Arc<crate::audio::TrackHandle>, pad: usize) {
    let grid_height = PAD_SIZE * 4.0 + PAD_SPACING * 3.0;
    styled_pane(ui, grid_height, Some(OPTIONS_PANE_WIDTH), |ui| {
        ui.strong(format!("Pad {}", pad + 1));
        ui.separator();

        let path_id = ui.id().with(("drumkit_pad_path", pad));
        let mut path = ui.memory(|m| m.data.get_temp::<String>(path_id)).unwrap_or_default();
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut path).desired_width(130.0).hint_text("/path/to/sample.wav"));
            if ui.button("Load").clicked() && !path.is_empty() {
                load_pad(track, pad, &path);
            }
        });
        ui.memory_mut(|m| m.data.insert_temp(path_id, path));
        ui.separator();

        ui.horizontal(|ui| {
            labeled_knob_control_sized(ui, "Vol", ("drumkit_pad_vol", pad), &handle.controls[pad * SLOTS_PER_PAD], KnobSize::S, KnobFormat::Raw { decimals: 1, suffix: " dB" }, 40.0);
            labeled_knob_control_sized(ui, "Pan", ("drumkit_pad_pan", pad), &handle.controls[pad * SLOTS_PER_PAD + 1], KnobSize::S, KnobFormat::Raw { decimals: 2, suffix: "" }, 40.0);
            labeled_knob_control_sized(ui, "Tune", ("drumkit_pad_tune", pad), &handle.controls[pad * SLOTS_PER_PAD + 2], KnobSize::S, KnobFormat::Raw { decimals: 0, suffix: " st" }, 40.0);
        });
        ui.separator();

        let choke_group = choke_group_of(handle, pad);
        ui.label("Choke Group");
        // Existing groups first (each shown as its own color swatch +
        // letter name — `name_color::choke_group_label` — so picking a
        // group reads the same way the pad grid itself already does),
        // then "New Choke Group" to mint the next unused letter. Not a
        // flat 0..=N scan of every possible group: with `MAX_CHOKE_
        // GROUPS` now 16, listing every slot regardless of use would be
        // sixteen buttons deep for a kit that's actually only using two.
        let mut used: Vec<u8> = (0..PAD_COUNT).map(|p| choke_group_of(handle, p)).filter(|&g| g > 0).collect();
        used.sort_unstable();
        used.dedup();
        ui.horizontal_wrapped(|ui| {
            if ui.selectable_label(choke_group == 0, "None").clicked() {
                handle.controls[pad * SLOTS_PER_PAD + 3].value.set(0.0);
            }
            for g in &used {
                let (swatch_rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                ui.painter().rect_filled(swatch_rect, 2.0, name_color::choke_group_color(*g));
                if ui.selectable_label(choke_group == *g, name_color::choke_group_label(*g)).clicked() {
                    handle.controls[pad * SLOTS_PER_PAD + 3].value.set(*g as f32);
                }
            }
            if let Some(next) = (1u8..=name_color::MAX_CHOKE_GROUPS).find(|g| !used.contains(g)) {
                if ui.button(format!("+ New ({})", name_color::choke_group_label(next))).clicked() {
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
