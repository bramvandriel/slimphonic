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

use super::effects_ui::AppDrag;
use super::widgets::{
    checkbox_ui, pan_right_aligned_knob, right_aligned_knob, titled_pane, KnobFormat, KnobSize,
    PILL_HEIGHT,
};
use crate::load_safety::LoadWarnings;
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
/// drumkit.pad` extension (`clap_host::ClapMainThread::load_drum_pad`).
fn load_pad(track: &Arc<crate::audio::TrackHandle>, pad: usize, path: &str) -> bool {
    track
        .with_clap_main_thread(|main| main.load_drum_pad(pad as u32, path))
        .unwrap_or(false)
}

/// Overrides `pad`'s own display name — see `crates/clap_abi`'s own
/// `set_pad_name` doc comment.
fn set_pad_name(track: &Arc<crate::audio::TrackHandle>, pad: usize, name: &str) -> bool {
    track
        .with_clap_main_thread(|main| main.set_drum_pad_name(pad as u32, name))
        .unwrap_or(false)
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
/// file was clicked. Returns a status message. `load_guarded`-wrapped:
/// a genuinely unexpected panic while parsing/loading becomes a clean
/// status message instead of taking the process down.
fn import_kit_from_dir(track: &Arc<crate::audio::TrackHandle>, picked: &Path) -> String {
    match crate::load_safety::load_guarded(|| Ok(import_kit_from_dir_impl(track, picked))) {
        Ok(msg) => msg,
        Err(e) => e,
    }
}

fn import_kit_from_dir_impl(track: &Arc<crate::audio::TrackHandle>, picked: &Path) -> String {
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
    let mut warnings = LoadWarnings::default();

    let names = match idf_path.as_deref().map(idf::parse_file) {
        Some(Ok(names)) => names,
        Some(Err(e)) => {
            warnings.push(format!("couldn't read the .idf ({e}), pads left unnamed"));
            Vec::new()
        }
        None => Vec::new(),
    };

    // `parse_file` resolves `#include`/`#define` first.
    let regions = match sfz::parse_file(&sfz_path) {
        Ok(regions) => regions,
        Err(e) => {
            return format!("Couldn't read {}: {e}", sfz_path.display());
        }
    };

    // One pad per distinct key, keeping the highest-velocity region.
    // A region skipped here is never individually named in the final
    // message (the user only wants category-level insight, not a
    // per-region skip log) -- just counted, one warning per category.
    let mut regions_without_sample = 0;
    let mut regions_without_key = 0;
    let mut by_key: Vec<(i32, sfz::SfzRegion)> = Vec::new();
    for region in regions {
        if region.sample.is_empty() {
            regions_without_sample += 1;
            continue;
        }
        let Some(key) = region.key.or(region.lokey) else {
            regions_without_key += 1;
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
    if regions_without_sample > 0 {
        warnings.push("one or more regions had no sample assigned");
    }
    if regions_without_key > 0 {
        warnings.push("one or more regions had no key assigned, so couldn't be placed on a pad");
    }
    if by_key.len() > PAD_COUNT {
        warnings.push(format!(
            "kit has more than {PAD_COUNT} pads — extras were not imported"
        ));
    }

    let mut loaded = 0;
    let mut named = 0;
    let mut samples_not_found = 0;
    for (pad, (key, region)) in by_key.into_iter().take(PAD_COUNT).enumerate() {
        let sample_path = dir.join(&region.sample);
        if !load_pad(track, pad, &sample_path.display().to_string()) {
            samples_not_found += 1;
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
    if samples_not_found > 0 {
        warnings.push("one or more sample files were not found or couldn't be loaded");
    }

    let idf_note = if idf_path.is_some() {
        format!(", {named} named from the .idf")
    } else {
        String::new()
    };
    let base = format!(
        "Loaded {loaded} pad(s) from {}{idf_note}",
        sfz_path.file_name().unwrap_or_default().to_string_lossy()
    );
    warnings
        .into_status_message(&base)
        .unwrap_or_else(|| format!("{base}."))
}

#[cfg(test)]
mod import_kit_warning_tests {
    use super::*;

    fn temp_kit_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "slimphonic_drumkit_import_{name}_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A bare `TrackHandle` (no drum kit plugin actually loaded) makes
    /// `load_pad` fail for every region -- exercising the "sample not
    /// found" category alongside the two purely-parse-level categories
    /// in one pass, without needing a real CLAP instrument or WAV file.
    #[test]
    fn reports_one_category_warning_per_kind_of_skipped_region() {
        let dir = temp_kit_dir("categories");
        std::fs::write(
            dir.join("full_kit.sfz"),
            "<region> sample=kick.wav key=36\n\
             <region> key=38\n\
             <region> sample=snare.wav\n",
        )
        .unwrap();
        let track = crate::audio::TrackHandle::new(1);

        let msg = import_kit_from_dir(&track, &dir.join("full_kit.sfz"));

        assert!(
            msg.contains("no sample assigned"),
            "expected a warning for the region missing sample=, got: {msg:?}"
        );
        assert!(
            msg.contains("no key assigned"),
            "expected a warning for the region missing key=/lokey=, got: {msg:?}"
        );
        assert!(
            msg.contains("not found or couldn't be loaded"),
            "expected a warning for the region that failed to load (no plugin on this bare track), got: {msg:?}"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn reports_extra_pads_beyond_pad_count_dropped() {
        let dir = temp_kit_dir("overflow");
        let mut sfz = String::new();
        for key in 0..(PAD_COUNT + 1) {
            sfz.push_str(&format!("<region> sample=s{key}.wav key={key}\n"));
        }
        std::fs::write(dir.join("full_kit.sfz"), sfz).unwrap();
        let track = crate::audio::TrackHandle::new(1);

        let msg = import_kit_from_dir(&track, &dir.join("full_kit.sfz"));

        assert!(
            msg.contains("more than 16 pads"),
            "expected a warning that extra pads beyond PAD_COUNT were dropped, got: {msg:?}"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_well_formed_kit_with_no_issues_produces_no_warning_category() {
        // Every region here is missing a sample file and a real
        // instrument (same bare-track limitation as above), so this
        // still can't reach "loaded N pad(s)" > 0 -- it only proves the
        // two purely-parse-level categories (no sample / no key) stay
        // silent when every region is well-formed at the parse level.
        let dir = temp_kit_dir("clean");
        std::fs::write(
            dir.join("full_kit.sfz"),
            "<region> sample=kick.wav key=36\n<region> sample=snare.wav key=38\n",
        )
        .unwrap();
        let track = crate::audio::TrackHandle::new(1);

        let msg = import_kit_from_dir(&track, &dir.join("full_kit.sfz"));

        assert!(!msg.contains("no sample assigned"), "{msg:?}");
        assert!(!msg.contains("no key assigned"), "{msg:?}");
        assert!(!msg.contains("more than 16 pads"), "{msg:?}");

        std::fs::remove_dir_all(&dir).ok();
    }
}

/// This frame's drag-and-drop state (OS file drag *or* the app's own
/// Browser-pane sample drag), captured once and handed to every pad.
struct DragState {
    /// Pointer position while dragging or on the drop frame.
    pos: Option<egui::Pos2>,
    /// A file is currently hovering over the window (dragged, not yet
    /// released) — drives the "brighten while hovering" cue.
    hovering: bool,
    /// The dropped file's path, if one was released onto this window
    /// this frame — either an OS file drop, or the app's own drag
    /// resolving here (see `app_drag_resolved`'s own doc comment).
    dropped_path: Option<PathBuf>,
    /// Whether the app's own Browser-pane drag (not an OS file drop)
    /// ended this frame, over this window, regardless of whether it
    /// landed on a pad — the caller (`SlimphonicApp::draw_instrument_
    /// windows`) needs this to clear its own `dragging` field, since an
    /// OS file drop clears itself (`i.raw.dropped_files` is a one-frame
    /// edge egui manages), but the app-level drag has no such per-
    /// viewport mechanism of its own — it's driven by `AppDrag::
    /// released`, itself the ROOT window's own release state.
    app_drag_resolved: bool,
    /// Whether `pos` is trustworthy for per-pad hit-testing. `true` for
    /// the app's own Browser-pane drag (`pos` is the ROOT-authoritative,
    /// continuously-updated position `AppDrag` hands down). `false` for
    /// an OS-level file drag: confirmed against winit's own X11 XDND
    /// handling (`platform_impl/linux/x11/event_processor.rs`) that
    /// neither `XdndPosition` (delivered on every real move) nor
    /// `XdndDrop` carries any position at all -- `HoveredFile`/
    /// `DroppedFile` are position-less by construction (`egui::
    /// HoveredFile`/`DroppedFile` themselves have no position field
    /// either), and winit doesn't synthesize `CursorMoved` for XDND
    /// motion. So `pos` for an OS drag is just whatever `hover_pos()`
    /// happened to hold from ordinary mouse motion *before* the OS drag
    /// began — real, but meaningless for picking one pad out of sixteen.
    precise: bool,
}

impl DragState {
    fn capture(ctx: &egui::Context, app_drag: Option<AppDrag<'_>>) -> Self {
        let (ctx_pos, os_hovering, os_dropped_path) = ctx.input(|i| {
            (
                i.pointer.hover_pos(),
                !i.raw.hovered_files.is_empty(),
                i.raw.dropped_files.first().and_then(|f| f.path.clone()),
            )
        });
        let app_local_pos = app_drag.as_ref().and_then(|d| d.local_pos);
        let app_hovering = app_local_pos.is_some();
        let app_drag_resolved = app_drag.as_ref().is_some_and(|d| d.released);
        let app_dropped_path = app_drag_resolved
            .then(|| app_drag.as_ref().map(|d| d.path.to_path_buf()))
            .flatten();
        Self {
            pos: app_local_pos.or(ctx_pos),
            hovering: os_hovering || app_hovering,
            dropped_path: os_dropped_path.or(app_dropped_path),
            app_drag_resolved,
            precise: app_hovering,
        }
    }
}

/// Rebuilt from a bare skeleton after an unresolved egui rendering bug
/// in the previous Pad Settings pane: a "Browse for a Drum Kit…" row,
/// then the pad grid, the "Pad settings" pane and the "Output" pane.
/// `app_drag`: the app's own in-flight Browser-pane sample drag, if any
/// — see `AppDrag`'s own doc comment for why this needs to be
/// reconstructed and handed down by the caller rather than read
/// locally. Returns whether that drag was resolved (ended, over this
/// window) this frame, regardless of whether it landed on a pad: the
/// caller clears `SlimphonicApp::dragging` when this is `true`, since
/// this window may be the only place that ever observes the drag
/// ending.
pub(crate) fn draw_panel(
    ui: &mut egui::Ui,
    handle: &Arc<ClapInstrumentHandle>,
    track: &Arc<crate::audio::TrackHandle>,
    app_drag: Option<AppDrag<'_>>,
) -> bool {
    // Which pad the middle pane shows, in `ui.memory()`; defaults to pad
    // 1 so the pane is never empty. Read up front (rather than where it
    // used to be, just above the grid) since `draw_sample_browser_button`
    // needs to know which pad "Browse for sample…" loads onto.
    let selected_id = ui.id().with("drumkit_selected_pad");
    let mut selected_pad = ui
        .memory(|m| m.data.get_temp::<usize>(selected_id))
        .unwrap_or(0);

    ui.horizontal(|ui| {
        draw_kit_browser_button(ui, track);
        draw_sample_browser_button(ui, track, selected_pad);
    });
    ui.add_space(4.0);

    // The same ghost-label-plus-cursor feedback the main window already
    // shows for any in-flight app-level drag (`ui::draw_drag_ghost`) —
    // this window is a valid cross-window drop target for one, so it
    // needs the same visual confirmation the drag is still alive, not a
    // silent "did that work?" once the pointer leaves the Browser pane.
    // Gated on the translated position actually landing inside this
    // window's own visible bounds, not just being known at all: `app_
    // drag.local_pos` is computed (and non-`None`) from the very first
    // frame of the drag, well before the cursor has physically reached
    // this window, since it only depends on both windows' outer rects
    // being known -- drawing the ghost unconditionally on that showed it
    // here immediately, before the drag had actually arrived.
    let ghost_text = app_drag
        .as_ref()
        .filter(|d| {
            d.local_pos
                .is_some_and(|p| ui.ctx().input(|i| i.screen_rect()).contains(p))
        })
        .map(|d| {
            format!(
                "🎵 {}",
                d.path.file_name().unwrap_or_default().to_string_lossy()
            )
        });
    let drag = DragState::capture(ui.ctx(), app_drag);
    if let Some(text) = ghost_text {
        super::widgets::draw_drag_ghost(ui.ctx(), drag.pos, text);
    }
    // Fetched once for the whole grid; every pad's tooltip reads it.
    let names = track.note_names_cached();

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
    drag.app_drag_resolved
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

/// Whether the Choke Group picker's "next new group" square should be
/// clickable for `pad`: only once the group right before it (`used`'s
/// own last entry) already has a member *besides* `pad`. Without this,
/// clicking "next" when `pad` was the sole member of that last group
/// just moves its membership over: the old group vanishes from `used`
/// (nobody else was in it) and the "new" one takes its place one slot
/// to the right, which reads to the user as the last two groups
/// swapping places rather than a new group actually being created.
/// Always selectable when nothing is in use yet (`used` empty) — there's
/// no prior group to be abandoning then.
fn next_choke_group_selectable(
    handle: &Arc<ClapInstrumentHandle>,
    pad: usize,
    used: &[u8],
) -> bool {
    match used.last() {
        None => true,
        Some(&last) => (0..PAD_COUNT).any(|p| p != pad && choke_group_of(handle, p) == last),
    }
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
    titled_pane(
        ui,
        &pad_settings_title(pad),
        SIDE_PANE_HEIGHT,
        Some(OPTIONS_PANE_WIDTH),
        |ui| pad_settings_contents(ui, handle, track, pad, names),
    );
}

fn pad_settings_title(pad: usize) -> String {
    format!("Pad {} settings", pad + 1)
}

/// Split out so the height probe measures this exact content.
fn pad_settings_contents(
    ui: &mut egui::Ui,
    handle: &Arc<ClapInstrumentHandle>,
    track: &Arc<crate::audio::TrackHandle>,
    pad: usize,
    names: &[crate::clap_host::ClapNoteNameEntry],
) {
    right_aligned_knob(
        ui,
        "volume",
        ("drumkit_pad_vol", pad),
        &handle.controls[pad * SLOTS_PER_PAD],
        KnobSize::M,
        KnobFormat::Raw {
            decimals: 1,
            suffix: " dB",
        },
    );
    pan_right_aligned_knob(
        ui,
        "pan",
        ("drumkit_pad_pan", pad),
        &handle.controls[pad * SLOTS_PER_PAD + 1],
        KnobSize::M,
        KnobFormat::Raw {
            decimals: 2,
            suffix: "",
        },
    );
    // `pan_right_aligned_knob`, not the plain one: -24..24 semitones,
    // symmetric around a 0 = "no tuning" default, the same reasoning
    // as Pan itself -- an untouched pad should show an empty ring,
    // not a misleading half-swept arc.
    pan_right_aligned_knob(
        ui,
        "tune",
        ("drumkit_pad_tune", pad),
        &handle.controls[pad * SLOTS_PER_PAD + 2],
        KnobSize::M,
        KnobFormat::Raw {
            decimals: 0,
            suffix: " st",
        },
    );
    ui.separator();

    let choke_group = choke_group_of(handle, pad);
    ui.label("choke group");
    // None, then the groups in use, then one square for the next unused
    // letter (clicking it mints a new group); not all 16 slots.
    let mut used: Vec<u8> = (0..PAD_COUNT)
        .map(|p| choke_group_of(handle, p))
        .filter(|&g| g > 0)
        .collect();
    used.sort_unstable();
    used.dedup();
    let next_enabled = next_choke_group_selectable(handle, pad, &used);
    ui.horizontal_wrapped(|ui| {
        if choke_group_button(ui, name_color::choke_group_color(0), 'X', choke_group == 0)
            .on_hover_text("None")
            .clicked()
        {
            crate::parameters::apply_user_edit(&handle.controls[pad * SLOTS_PER_PAD + 3], 0.0);
        }
        for g in &used {
            if choke_group_button(
                ui,
                name_color::choke_group_color(*g),
                name_color::choke_group_letter(*g),
                choke_group == *g,
            )
            .on_hover_text(name_color::choke_group_label(*g))
            .clicked()
            {
                crate::parameters::apply_user_edit(
                    &handle.controls[pad * SLOTS_PER_PAD + 3],
                    *g as f32,
                );
            }
        }
        if let Some(next) = (1u8..=name_color::MAX_CHOKE_GROUPS).find(|g| !used.contains(g)) {
            let hover = if next_enabled {
                format!("New: {}", name_color::choke_group_label(next))
            } else {
                format!(
                    "{} needs another pad in it before a new group can start",
                    used.last()
                        .map(|&g| name_color::choke_group_label(g))
                        .unwrap_or_default()
                )
            };
            ui.add_enabled_ui(next_enabled, |ui| {
                if choke_group_button(
                    ui,
                    name_color::choke_group_color(next),
                    name_color::choke_group_letter(next),
                    false,
                )
                .on_hover_text(hover)
                .clicked()
                {
                    crate::parameters::apply_user_edit(
                        &handle.controls[pad * SLOTS_PER_PAD + 3],
                        next as f32,
                    );
                }
            });
        }
    });
    ui.separator();

    let choke_on_release = choke_on_release_of(handle, pad);
    if checkbox_ui(ui, &mut { choke_on_release }, "Note-off stops sample").on_hover_text("Off (default): the pad always plays the full sample, like a real drum machine one-shot.\nOn: releasing the key stops it immediately — useful for a hi-hat/cymbal you want to choke by hand.").changed() {
        crate::parameters::apply_user_edit(&handle.controls[CHOKE_ON_RELEASE_BASE_ID + pad], if choke_on_release { 0.0 } else { 1.0 });
    }
    ui.separator();

    let sample_name = pad_name(pad, names).unwrap_or("(empty)");
    draw_pad_sample_loader(ui, track, pad, sample_name);
}

/// "Load Sample…" and its file-browser dialog, a separate window like
/// `draw_kit_browser_button` (a same-window popup can't grow past this
/// short editor window) — the picker itself (`file_browser::draw_sample_
/// picker`) is the exact same one the top-level "Browse for sample…"
/// button (below) opens, so both stay automatically in sync with
/// whatever `is_supported_audio_file` supports and whichever sample
/// libraries are configured.
fn draw_pad_sample_loader(
    ui: &mut egui::Ui,
    track: &Arc<crate::audio::TrackHandle>,
    pad: usize,
    current_name: &str,
) {
    let open_id = ui.id().with(("drumkit_pad_load_open", pad));
    let dir_id = ui.id().with(("drumkit_pad_load_dir", pad));
    let status_id = ui.id().with(("drumkit_pad_load_status", pad));
    let pos_id = ui.id().with(("drumkit_pad_load_pos", pad));
    let mut open = ui
        .memory(|m| m.data.get_temp::<bool>(open_id))
        .unwrap_or(false);

    ui.horizontal(|ui| {
        if ui.button("Load Sample…").clicked() {
            open = !open;
            if open {
                if let Some(pos) = cursor_pos_in_screen_space(ui) {
                    ui.memory_mut(|m| m.data.insert_temp(pos_id, pos));
                }
            }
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
    let mut builder = egui::ViewportBuilder::default()
        .with_title(format!("Load Sample — Pad {}", pad + 1))
        .with_inner_size([380.0, 520.0])
        .with_window_level(egui::WindowLevel::AlwaysOnTop);
    if let Some(pos) = ui.memory(|m| m.data.get_temp::<egui::Pos2>(pos_id)) {
        builder = builder.with_position(pos);
    }
    let mut current_dir = ui
        .memory(|m| m.data.get_temp::<PathBuf>(dir_id))
        .unwrap_or_else(super::file_browser::default_sample_browse_dir);
    let mut picked: Option<PathBuf> = None;
    let mut close_requested = false;

    ui.ctx()
        .show_viewport_immediate(viewport_id, builder, |ctx, _class| {
            egui::CentralPanel::default().show(ctx, |ui| {
                picked = super::file_browser::draw_sample_picker(
                    ui,
                    &mut current_dir,
                    ("drumkit_sample_browse_scroll", pad),
                );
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

/// The screen-space point a newly opened dialog viewport should appear
/// near: the mouse cursor's position at the moment its own button was
/// clicked, converted from this window's own local coordinates to
/// global screen coordinates (`ViewportBuilder::with_position` is always
/// screen space, but `ui.ctx().input(|i| i.pointer...)` inside a plugin
/// editor's own separate OS viewport is local to *that* window). Without
/// this, a dialog opened from a plugin editor's own window landed
/// wherever the window manager felt like -- often far from the button
/// that opened it, since neither viewport's placement has anything to
/// do with the other's. `None` on the rare frame either isn't known yet.
fn cursor_pos_in_screen_space(ui: &egui::Ui) -> Option<egui::Pos2> {
    let local = ui
        .ctx()
        .input(|i| i.pointer.interact_pos().or_else(|| i.pointer.hover_pos()))?;
    let origin = ui.ctx().input(|i| i.viewport().outer_rect)?.min;
    Some(origin + local.to_vec2())
}

/// The "Browse for a Drum Kit…" button and its directory browser, as a
/// separate dialog window: a same-window `popup_below_widget` can only
/// grow as tall as the short editor window, so it stayed cramped. State
/// lives in `ui.memory()` since there's no app-level state here.
/// `AlwaysOnTop` and a position near the click fix two real, reported
/// UX bugs: the dialog could open behind the Drum Kit's own window
/// (both are separate OS windows, and nothing kept this one above the
/// other), and could land far from the button that opened it (the
/// window manager's own placement guess, uninformed by either window's
/// actual position).
/// A borderless "Browse for..." button at the standard pill height
/// (`PILL_HEIGHT`, same as TriadicSynth's own pill buttons) with plain
/// light-grey text rather than the plugin's own accent -- an ordinary
/// `egui::Button`'s text reads `inactive.fg_stroke.color`, the field the
/// accent takeover repurposes for knob rings/pill borders, so it picked
/// up the accent as an unwanted side effect. The no-border look itself
/// (egui's own default `inactive.bg_stroke` is already zero-width) is
/// unchanged and was explicitly liked as-is.
fn plain_pill_button(ui: &mut egui::Ui, text: &str, min_width: f32) -> egui::Response {
    let neutral = ui.visuals().widgets.noninteractive.fg_stroke.color;
    ui.add(
        egui::Button::new(egui::RichText::new(text).color(neutral))
            .min_size(egui::vec2(min_width, PILL_HEIGHT)),
    )
}

fn draw_kit_browser_button(ui: &mut egui::Ui, track: &Arc<crate::audio::TrackHandle>) {
    let open_id = ui.id().with("drumkit_browser_open");
    let dir_id = ui.id().with("drumkit_browser_dir");
    let status_id = ui.id().with("drumkit_browser_status");
    let pos_id = ui.id().with("drumkit_browser_pos");
    let mut open = ui
        .memory(|m| m.data.get_temp::<bool>(open_id))
        .unwrap_or(false);

    ui.horizontal(|ui| {
        if plain_pill_button(ui, "Browse for drum kit", 140.0).clicked() {
            open = !open;
            if open {
                if let Some(pos) = cursor_pos_in_screen_space(ui) {
                    ui.memory_mut(|m| m.data.insert_temp(pos_id, pos));
                }
            }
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
    let mut builder = egui::ViewportBuilder::default()
        .with_title("Browse for a Drum Kit")
        .with_inner_size([380.0, 520.0])
        .with_window_level(egui::WindowLevel::AlwaysOnTop);
    if let Some(pos) = ui.memory(|m| m.data.get_temp::<egui::Pos2>(pos_id)) {
        builder = builder.with_position(pos);
    }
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

/// The "Browse for sample…" button, next to "Browse for a Drum Kit…":
/// the same standalone picker (`file_browser::draw_sample_picker`) the
/// per-pad "Load Sample…" dialog opens, loading onto whichever pad is
/// currently selected in the grid rather than a specific one — so this
/// is the fast path for loading several samples in a row without
/// re-opening a per-pad dialog each time, just reselect the next pad
/// first.
fn draw_sample_browser_button(
    ui: &mut egui::Ui,
    track: &Arc<crate::audio::TrackHandle>,
    selected_pad: usize,
) {
    let open_id = ui.id().with("drumkit_sample_browser_open");
    let dir_id = ui.id().with("drumkit_sample_browser_dir");
    let status_id = ui.id().with("drumkit_sample_browser_status");
    let pos_id = ui.id().with("drumkit_sample_browser_pos");
    let mut open = ui
        .memory(|m| m.data.get_temp::<bool>(open_id))
        .unwrap_or(false);

    if plain_pill_button(ui, "Browse for sample", 120.0).clicked() {
        open = !open;
        if open {
            if let Some(pos) = cursor_pos_in_screen_space(ui) {
                ui.memory_mut(|m| m.data.insert_temp(pos_id, pos));
            }
        }
    }
    ui.memory_mut(|m| m.data.insert_temp(open_id, open));
    if let Some(status) = ui.memory(|m| m.data.get_temp::<String>(status_id)) {
        ui.weak(status);
    }
    if !open {
        return;
    }

    // Salted with `track`'s pointer: two editors can each have this open.
    let viewport_id =
        egui::ViewportId::from_hash_of(("drumkit_sample_browser", Arc::as_ptr(track) as usize));
    let mut builder = egui::ViewportBuilder::default()
        .with_title(format!("Browse for sample — Pad {}", selected_pad + 1))
        .with_inner_size([380.0, 520.0])
        .with_window_level(egui::WindowLevel::AlwaysOnTop);
    if let Some(pos) = ui.memory(|m| m.data.get_temp::<egui::Pos2>(pos_id)) {
        builder = builder.with_position(pos);
    }
    let mut current_dir = ui
        .memory(|m| m.data.get_temp::<PathBuf>(dir_id))
        .unwrap_or_else(super::file_browser::default_sample_browse_dir);
    let mut picked: Option<PathBuf> = None;
    let mut close_requested = false;

    ui.ctx()
        .show_viewport_immediate(viewport_id, builder, |ctx, _class| {
            egui::CentralPanel::default().show(ctx, |ui| {
                picked = super::file_browser::draw_sample_picker(
                    ui,
                    &mut current_dir,
                    "drumkit_sample_browser_scroll",
                );
            });
            if ctx.input(|i| i.viewport().close_requested()) {
                close_requested = true;
            }
        });

    ui.memory_mut(|m| m.data.insert_temp(dir_id, current_dir));
    if let Some(path) = picked {
        let status = if load_pad(track, selected_pad, &path.display().to_string()) {
            format!(
                "Loaded {} onto pad {}.",
                path.file_name().unwrap_or_default().to_string_lossy(),
                selected_pad + 1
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

/// `pad`'s name from the kit's `clap.note-name` list, looked up by its
/// trigger key: the kit lists only pads with a sample or a name of their
/// own, so an empty, unrenamed pad has none.
fn pad_name(pad: usize, names: &[crate::clap_host::ClapNoteNameEntry]) -> Option<&str> {
    crate::midi_clip::note_name_override(FIRST_PAD_NOTE + pad as u8, names)
}

/// The grid tile's label for `pad`: its name truncated hard, else a plain
/// number. Pure, for a direct test.
fn pad_grid_label(pad: usize, names: &[crate::clap_host::ClapNoteNameEntry]) -> String {
    match pad_name(pad, names) {
        Some(name) => truncate_label(name, 6),
        None => (pad + 1).to_string(),
    }
}

/// Draws pad `pad`'s grid cell (color, press-preview, drag target,
/// selection ring, tooltip); returns `true` the frame it's clicked.
/// Which pad (if any) a shift-click is currently renaming, and its
/// in-progress text -- one shared slot, `ui.memory()`-backed like every
/// other bit of state in this file (there's no `&mut SlimphonicApp`
/// reachable from a free function here), and deliberately *not* salted
/// by `pad`: only one pad can be renamed at a time, the same shape
/// `draw_panel`'s own `drumkit_selected_pad` already uses.
fn renaming_pad_id(ui: &egui::Ui) -> egui::Id {
    ui.id().with("drumkit_renaming_pad")
}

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

    // Shift-click to rename, reusing exactly the shift-click-to-rename
    // convention `ui/tracks.rs`'s own track name button uses -- while
    // renaming, this pad draws an in-place, centered `TextEdit` instead
    // of its usual static label (`horizontal_align`/`vertical_align`:
    // without both, the text would jump top-left the moment editing
    // starts, the exact bug the track name button's own rename already
    // fixed once).
    let renaming_id = renaming_pad_id(ui);
    if ui.memory(|m| m.data.get_temp::<usize>(renaming_id)) == Some(pad) {
        let buffer_id = ui.id().with("drumkit_rename_buffer");
        let focus_id = ui.id().with("drumkit_rename_needs_focus");
        let mut buffer = ui
            .memory(|m| m.data.get_temp::<String>(buffer_id))
            .unwrap_or_default();
        ui.painter().rect_filled(rect, 4.0, color);
        let text_response = ui.put(
            rect,
            egui::TextEdit::singleline(&mut buffer)
                .horizontal_align(egui::Align::Center)
                .vertical_align(egui::Align::Center)
                .font(egui::FontId::proportional(11.0)),
        );
        if ui
            .memory(|m| m.data.get_temp::<bool>(focus_id))
            .unwrap_or(false)
        {
            text_response.request_focus();
            ui.memory_mut(|m| m.data.insert_temp(focus_id, false));
        }
        let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
        let escape = ui.input(|i| i.key_pressed(egui::Key::Escape));
        if text_response.lost_focus() && enter {
            let candidate = buffer.trim().to_string();
            if crate::is_reasonable_name(&candidate) {
                set_pad_name(track, pad, &candidate);
            }
            ui.memory_mut(|m| m.data.remove::<usize>(renaming_id));
        } else if escape || (text_response.lost_focus() && !enter) {
            ui.memory_mut(|m| m.data.remove::<usize>(renaming_id));
        } else {
            ui.memory_mut(|m| m.data.insert_temp(buffer_id, buffer));
        }
        // No note preview, no selection-change signal while renaming.
        return false;
    }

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

    // This pad is the drop target exactly when the pointer is inside it
    // -- for the app's own precisely-tracked Browser-pane drag. An OS
    // file drag can't be pinned to one pad this way at all (`drag.
    // precise`'s own doc comment): X11 never reports where over the
    // window it actually is, at any point during the gesture, so the
    // best honest target is whichever pad is already selected -- the
    // same one "Browse for sample…" already loads onto.
    let is_drag_target = if drag.precise {
        drag.pos.is_some_and(|p| rect.contains(p))
    } else {
        is_selected
    };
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
    let sample_hint = pad_name(pad, names).unwrap_or("(empty)");
    let response = response.on_hover_text(format!(
        "Pad {} — {sample_hint}\nClick to select, Shift-click to rename. Drag a sample file here to load it.",
        pad + 1
    ));

    let shift_clicked = response.clicked() && ui.input(|i| i.modifiers.shift);
    if shift_clicked {
        let buffer_id = ui.id().with("drumkit_rename_buffer");
        let focus_id = ui.id().with("drumkit_rename_needs_focus");
        // The pad's real current name, not `sample_hint` -- that falls
        // back to the literal string "(empty)" for an unloaded pad, which
        // would otherwise seed the rename field with text to delete.
        let current_name = pad_name(pad, names).unwrap_or_default().to_string();
        ui.memory_mut(|m| {
            m.data.insert_temp(renaming_id, pad);
            m.data.insert_temp(buffer_id, current_name);
            m.data.insert_temp(focus_id, true);
        });
    }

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
    titled_pane(
        ui,
        "Output",
        SIDE_PANE_HEIGHT,
        Some(OUTPUT_PANE_WIDTH),
        |ui| {
            right_aligned_knob(
                ui,
                "glue",
                "drumkit_glue",
                &handle.controls[64],
                KnobSize::M,
                KnobFormat::Percent {
                    hundred_percent_at: 100.0,
                },
            );
            right_aligned_knob(
                ui,
                "warmth",
                "drumkit_warmth",
                &handle.controls[65],
                KnobSize::M,
                KnobFormat::Percent {
                    hundred_percent_at: 100.0,
                },
            );
        },
    );
}

#[cfg(test)]
mod pad_rename_tests {
    use super::*;
    use crate::{effects, ClapInstrumentHandle};
    use std::path::PathBuf;
    use std::sync::Mutex;

    fn probe_handle() -> Arc<ClapInstrumentHandle> {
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
        Arc::new(ClapInstrumentHandle {
            plugin_path: PathBuf::new(),
            plugin_id: "probe".to_string(),
            display_name: "probe".to_string(),
            controls,
            sample_path: Mutex::new(None),
        })
    }

    fn no_drag() -> DragState {
        DragState {
            pos: None,
            hovering: false,
            dropped_path: None,
            app_drag_resolved: false,
            precise: false,
        }
    }

    /// Regression test for the feature this whole module adds: shift-
    /// click a pad (the same convention `ui/tracks.rs`'s track name
    /// button already uses) must enter rename mode, seeded with the
    /// pad's *real* current name -- not the hover tooltip's "(empty)"
    /// placeholder text for an unloaded pad, which would otherwise leave
    /// the field pre-filled with text to delete first.
    #[test]
    fn shift_click_enters_rename_mode_seeded_with_the_pads_current_name() {
        let handle = probe_handle();
        let track = crate::audio::TrackHandle::new(1);
        let names = [crate::clap_host::ClapNoteNameEntry {
            name: "Kick".to_string(),
            port: -1,
            key: FIRST_PAD_NOTE as i16,
            channel: -1,
        }];
        let drag = no_drag();
        let ctx = egui::Context::default();
        let mut pad_origin = egui::Pos2::ZERO;
        let mut renaming_id = egui::Id::NULL;
        let mut buffer_id = egui::Id::NULL;

        // Frame 1: lay out with no input -- learn pad 0's own rect (its
        // top-left is wherever the fresh `CentralPanel`'s cursor starts)
        // and the shared "who's renaming"/"rename buffer" memory ids.
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                pad_origin = ui.cursor().min;
                renaming_id = renaming_pad_id(ui);
                buffer_id = ui.id().with("drumkit_rename_buffer");
                draw_pad(ui, &handle, &track, 0, &drag, &names, false);
            });
        });
        let pad_center =
            egui::Rect::from_min_size(pad_origin, egui::vec2(PAD_SIZE, PAD_SIZE)).center();

        // Frame 2: press, Shift held, at the pad's center. `ui.input(|i|
        // i.modifiers)` reads `RawInput`'s own top-level `modifiers`
        // field, not a per-event one -- an individual `PointerButton`
        // event's own `modifiers` is for its own record only.
        let shift = egui::Modifiers {
            shift: true,
            ..Default::default()
        };
        let press = egui::RawInput {
            modifiers: shift,
            events: vec![
                egui::Event::PointerMoved(pad_center),
                egui::Event::PointerButton {
                    pos: pad_center,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: shift,
                },
            ],
            ..Default::default()
        };
        let _ = ctx.run(press, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                draw_pad(ui, &handle, &track, 0, &drag, &names, false);
            });
        });
        // Frame 3: release, still hovering, still Shift held -- egui's
        // own click detection needs the press and release on separate
        // frames, the same as a real press-then-release gesture would
        // naturally land.
        let release = egui::RawInput {
            modifiers: shift,
            events: vec![egui::Event::PointerButton {
                pos: pad_center,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: shift,
            }],
            ..Default::default()
        };
        let _ = ctx.run(release, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                draw_pad(ui, &handle, &track, 0, &drag, &names, false);
            });
        });

        assert_eq!(
            ctx.memory(|m| m.data.get_temp::<usize>(renaming_id)),
            Some(0),
            "shift-clicking pad 0 must enter rename mode for pad 0"
        );
        assert_eq!(
            ctx.memory(|m| m.data.get_temp::<String>(buffer_id)),
            Some("Kick".to_string()),
            "the rename field must seed from the pad's real current name"
        );
    }

    /// A plain click (no Shift) must never enter rename mode.
    #[test]
    fn a_plain_click_does_not_enter_rename_mode() {
        let handle = probe_handle();
        let track = crate::audio::TrackHandle::new(1);
        let drag = no_drag();
        let ctx = egui::Context::default();
        let mut pad_origin = egui::Pos2::ZERO;
        let mut renaming_id = egui::Id::NULL;

        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                pad_origin = ui.cursor().min;
                renaming_id = renaming_pad_id(ui);
                draw_pad(ui, &handle, &track, 0, &drag, &[], false);
            });
        });
        let pad_center =
            egui::Rect::from_min_size(pad_origin, egui::vec2(PAD_SIZE, PAD_SIZE)).center();

        let press = egui::RawInput {
            events: vec![
                egui::Event::PointerMoved(pad_center),
                egui::Event::PointerButton {
                    pos: pad_center,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::default(),
                },
            ],
            ..Default::default()
        };
        let _ = ctx.run(press, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                draw_pad(ui, &handle, &track, 0, &drag, &[], false);
            });
        });
        let release = egui::RawInput {
            events: vec![egui::Event::PointerButton {
                pos: pad_center,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            }],
            ..Default::default()
        };
        let _ = ctx.run(release, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                draw_pad(ui, &handle, &track, 0, &drag, &[], false);
            });
        });

        assert_eq!(
            ctx.memory(|m| m.data.get_temp::<usize>(renaming_id)),
            None,
            "a plain click must never enter rename mode"
        );
    }

    #[test]
    fn every_heading_rule_fits_inside_its_pane() {
        let handle = probe_handle();
        let track = crate::audio::TrackHandle::new(1);
        let ctx = egui::Context::default();
        let out = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                draw_panel(ui, &handle, &track, None);
            });
        });
        let accent = ctx.style().visuals.selection.bg_fill;
        let rules = crate::ui::widgets::assert_heading_rules_fit_their_panes(&out.shapes, accent);
        assert_eq!(rules, 2);
    }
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
                let (r, ()) = titled_pane(
                    &mut probe,
                    &pad_settings_title(0),
                    0.0,
                    Some(OPTIONS_PANE_WIDTH),
                    |ui| pad_settings_contents(ui, &handle, &track, 0, &[]),
                );
                rect = r;
            });
        });
        assert!(rect.height() <= SIDE_PANE_HEIGHT, "Pad settings content ({}) no longer fits within SIDE_PANE_HEIGHT ({SIDE_PANE_HEIGHT}) — it'll render taller than the Output pane/pad grid next to it", rect.height());
    }
}

#[cfg(test)]
mod next_choke_group_selectable_tests {
    use super::*;
    use crate::{effects, ClapInstrumentHandle};
    use std::path::PathBuf;
    use std::sync::Mutex;

    /// `assignments`: `(pad, choke_group)` pairs; every other pad stays
    /// unassigned (group 0, "None").
    fn handle_with_choke_groups(assignments: &[(usize, u8)]) -> Arc<ClapInstrumentHandle> {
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
        for &(pad, group) in assignments {
            controls[pad * SLOTS_PER_PAD + 3].value.set(group as f32);
        }
        Arc::new(ClapInstrumentHandle {
            plugin_path: PathBuf::new(),
            plugin_id: "probe".to_string(),
            display_name: "probe".to_string(),
            controls,
            sample_path: Mutex::new(None),
        })
    }

    /// Regression test for a real, reported bug: with pad 0 the *sole*
    /// member of the highest used group (C, 3), the "next" square (D)
    /// used to be clickable, and clicking it just moved pad 0's own
    /// membership from C to D -- C then vanished from the used-groups
    /// row and D took its place, reading to the user as C and D swapping
    /// rather than a new group being created.
    #[test]
    fn next_group_is_not_selectable_while_the_last_used_group_has_only_this_pad() {
        let handle = handle_with_choke_groups(&[(0, 1), (1, 2), (2, 3)]); // A, B, C
        let used = [1u8, 2, 3];
        // Pad 2 is C's only member: minting D from pad 2 would swap C/D.
        assert!(!next_choke_group_selectable(&handle, 2, &used));
    }

    /// The rule only cares about the *last* used group (C, right before
    /// the new one, D): a pad that isn't even in C at all is unaffected
    /// by C's own membership count, and stays free to pick D.
    #[test]
    fn a_pad_outside_the_last_used_group_entirely_is_unaffected_by_it() {
        let handle = handle_with_choke_groups(&[(0, 1), (1, 2), (2, 3)]); // A, B, C
        let used = [1u8, 2, 3];
        assert!(next_choke_group_selectable(&handle, 0, &used));
    }

    #[test]
    fn next_group_is_selectable_once_another_pad_shares_the_last_used_group() {
        // Pads 2 and 3 both in C: pad 2 minting D leaves pad 3 still
        // holding C, so C doesn't disappear -- no swap illusion.
        let handle = handle_with_choke_groups(&[(0, 1), (1, 2), (2, 3), (3, 3)]);
        let used = [1u8, 2, 3];
        assert!(next_choke_group_selectable(&handle, 2, &used));
    }

    #[test]
    fn the_very_first_group_is_always_selectable() {
        let handle = handle_with_choke_groups(&[]);
        assert!(next_choke_group_selectable(&handle, 0, &[]));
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
        // The kit leaves empty, unrenamed pads out of its list.
        let names = [entry(2, "Snare")];
        assert_eq!(pad_grid_label(0, &names), "1");
        assert_eq!(pad_grid_label(1, &names), "2");
    }

    #[test]
    fn names_are_found_by_key_not_list_position() {
        // A sparse list: only pads 3 and 6 are named.
        let names = [entry(2, "Snare"), entry(5, "Hat")];
        assert_eq!(pad_grid_label(2, &names), "Snare");
        assert_eq!(pad_grid_label(5, &names), "Hat");
        assert_eq!(pad_grid_label(0, &names), "1");
        assert_eq!(pad_name(1, &names), None);
    }

    #[test]
    fn a_pad_renamed_to_a_number_shows_that_number_as_given() {
        let names = [entry(1, "2"), entry(4, "Pad 5")];
        assert_eq!(pad_grid_label(1, &names), "2");
        assert_eq!(pad_grid_label(4, &names), "Pad 5");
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

#[cfg(test)]
mod drag_state_tests {
    use super::*;

    /// While the ROOT window says the drag is still held (`released:
    /// false`), it must not be treated as resolved -- only its arrival
    /// (`hovering`) matters. Deliberately captured against a context
    /// that never saw a press at all (`ctx.run(Default::default(), ..)`)
    /// to prove resolution doesn't come from this window's own pointer
    /// state, which is exactly what a real cross-window drag looks like
    /// from here (see `AppDrag`'s doc comment).
    #[test]
    fn app_drag_stays_unresolved_while_root_has_not_released() {
        let ctx = egui::Context::default();
        let path = PathBuf::from("/tmp/kick.wav");
        let mut captured: Option<DragState> = None;
        let _ = ctx.run(Default::default(), |ctx| {
            captured = Some(DragState::capture(
                ctx,
                Some(AppDrag {
                    path: &path,
                    local_pos: Some(egui::pos2(10.0, 10.0)),
                    released: false,
                }),
            ));
        });
        let drag = captured.unwrap();
        assert!(
            drag.hovering,
            "an in-flight app drag should brighten a pad the same way an OS file drag does"
        );
        assert!(
            !drag.app_drag_resolved,
            "root hasn't released yet: not resolved"
        );
        assert_eq!(drag.dropped_path, None);
    }

    /// This is the cross-window case this whole feature exists for: a
    /// Drum Kit window that never saw the original press (it happened in
    /// the Browser pane's own, different OS window, and X11's implicit
    /// pointer grab keeps every subsequent event routed there for the
    /// whole gesture) must still resolve the drop correctly -- driven
    /// entirely by the ROOT-supplied `released` flag, never by anything
    /// read from this window's own (blind) `ctx.input()`. The context
    /// here never observes a press either, exactly mirroring the real
    /// window, and resolution still fires because `released: true` was
    /// handed down.
    #[test]
    fn app_drag_resolves_only_from_the_root_supplied_released_flag() {
        let ctx = egui::Context::default();
        let path = PathBuf::from("/tmp/snare.wav");
        let mut captured: Option<DragState> = None;
        let _ = ctx.run(Default::default(), |ctx| {
            captured = Some(DragState::capture(
                ctx,
                Some(AppDrag {
                    path: &path,
                    local_pos: Some(egui::pos2(5.0, 5.0)),
                    released: true,
                }),
            ));
        });
        let drag = captured.unwrap();
        assert!(drag.app_drag_resolved);
        assert_eq!(drag.dropped_path, Some(path));
    }

    /// The actual regression this design fixes: the old code resolved a
    /// drag the instant *this window's own* `ctx.input()` read the
    /// primary button as not down -- which, for a context that never
    /// observed the original press at all (exactly what every Drum Kit
    /// window sees for a drag that started in the Browser pane's
    /// separate OS window), is `false` from the very first frame. A
    /// still-in-flight drag (`released: false`) must not resolve just
    /// because this window's own blind pointer state says nothing is
    /// down.
    #[test]
    fn a_blind_context_that_never_saw_the_press_does_not_fabricate_a_resolved_drop() {
        let ctx = egui::Context::default();
        let path = PathBuf::from("/tmp/hat.wav");
        let mut captured: Option<DragState> = None;
        let _ = ctx.run(Default::default(), |ctx| {
            assert!(!ctx.input(|i| i.pointer.primary_down()));
            captured = Some(DragState::capture(
                ctx,
                Some(AppDrag {
                    path: &path,
                    local_pos: Some(egui::pos2(1.0, 1.0)),
                    released: false,
                }),
            ));
        });
        let drag = captured.unwrap();
        assert!(
            !drag.app_drag_resolved,
            "the ROOT window says the drag is still held; this window's own blind state must not override that"
        );
    }

    /// No app-level drag in flight at all: must never fabricate a drop.
    #[test]
    fn no_app_drag_never_resolves_or_drops_anything() {
        let ctx = egui::Context::default();
        let mut captured: Option<DragState> = None;
        let _ = ctx.run(Default::default(), |ctx| {
            captured = Some(DragState::capture(ctx, None));
        });
        let drag = captured.unwrap();
        assert!(!drag.hovering);
        assert!(!drag.app_drag_resolved);
        assert_eq!(drag.dropped_path, None);
    }

    /// The app's own Browser-pane drag carries a ROOT-authoritative,
    /// continuously-updated position, so it's precise enough to target
    /// one specific pad out of sixteen.
    #[test]
    fn app_drag_is_precise() {
        let ctx = egui::Context::default();
        let path = PathBuf::from("/tmp/crash.wav");
        let mut captured: Option<DragState> = None;
        let _ = ctx.run(Default::default(), |ctx| {
            captured = Some(DragState::capture(
                ctx,
                Some(AppDrag {
                    path: &path,
                    local_pos: Some(egui::pos2(20.0, 20.0)),
                    released: false,
                }),
            ));
        });
        assert!(captured.unwrap().precise);
    }

    /// An OS-level file drag is never precise -- X11's XDND protocol
    /// (confirmed via winit's own X11 event processor) never reports a
    /// position, at any point in the gesture, so per-pad hit-testing
    /// would be meaningless.
    #[test]
    fn os_drag_is_not_precise() {
        let ctx = egui::Context::default();
        let mut captured: Option<DragState> = None;
        let _ = ctx.run(
            egui::RawInput {
                hovered_files: vec![egui::HoveredFile {
                    path: Some(PathBuf::from("/tmp/ride.wav")),
                    mime: String::new(),
                }],
                ..Default::default()
            },
            |ctx| {
                captured = Some(DragState::capture(ctx, None));
            },
        );
        let drag = captured.unwrap();
        assert!(
            drag.hovering,
            "an OS file hovering should still brighten the panel"
        );
        assert!(
            !drag.precise,
            "an OS drag's position can't be trusted to pick one pad"
        );
    }
}
