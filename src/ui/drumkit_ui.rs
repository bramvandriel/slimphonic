//! The bundled Drum Kit's own dedicated editor panel (`plans/
//! N.DrumKit.md`) — reached via `effects_ui::draw_instrument_panel`'s
//! plugin-id dispatch, same pattern `triwave_ui`/`sampler_ui` use.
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
//! **v1 scope cut, named explicitly**: sample assignment (per pad, and
//! for "Import SFZ Kit") is a plain text field + "Load" button, not
//! drag-and-drop from the main window's Browser — this panel lives in
//! its own separate OS viewport (same as every other CLAP instrument
//! editor), and this app's own `DragPayload` drag system is Tracks-
//! region-local state that isn't threaded through to a plugin editor
//! window. A real drag-and-drop target here is a legitimate, natural
//! follow-up, not attempted this pass.

use std::sync::Arc;

use eframe::egui;

use super::widgets::{labeled_knob_control_sized, KnobFormat, KnobSize};
use crate::{name_color, ClapInstrumentHandle};

const PAD_COUNT: usize = 16;
/// Must match `plugins/slimphony_drumkit/src/lib.rs`'s own
/// `FIRST_PAD_NOTE` exactly.
const FIRST_PAD_NOTE: u8 = 36;
const PAD_SIZE: f32 = 56.0;
const PAD_SPACING: f32 = 6.0;

fn choke_group_of(handle: &Arc<ClapInstrumentHandle>, pad: usize) -> u8 {
    handle.controls[pad * 4 + 3].value.get().round().clamp(0.0, 255.0) as u8
}

/// Loads `path` onto `pad`, via the plugin's own `com.slimphony.
/// drumkit.pad` extension (`clap_host::ClapInstrument::load_drum_pad`).
fn load_pad(track: &Arc<crate::audio::TrackHandle>, pad: usize, path: &str) -> bool {
    track.with_clap_instrument_mut(|inst| inst.load_drum_pad(pad as u32, path)).unwrap_or(false)
}

/// Parses `sfz_path` (via `sfz::parse`) and best-effort auto-assigns
/// its own regions onto pads 1..16, in file order — one pad per
/// distinct key/key-range found; if a key has more than one velocity-
/// layered region, only the *highest*-velocity one is used (this
/// plugin's own "one sample per pad" scope cut, same reasoning as its
/// own top-of-file doc comment). Sample paths are resolved relative to
/// the `.sfz` file's own directory, SFZ's own convention. Returns how
/// many pads actually got a sample loaded.
fn import_sfz_kit(track: &Arc<crate::audio::TrackHandle>, sfz_path: &str) -> usize {
    let sfz_path = std::path::Path::new(sfz_path);
    let base_dir = sfz_path.parent().map(|p| p.to_path_buf()).unwrap_or_default();
    // `parse_file`, not `parse` — resolves `#include`/`#define` first,
    // both confirmed real, common conventions by testing against the
    // real Tchimera Drum Kit (`crates/sfz`'s own doc comment).
    let regions = sfz::parse_file(sfz_path);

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
    for (pad, (_, region)) in by_key.into_iter().take(PAD_COUNT).enumerate() {
        let sample_path = base_dir.join(&region.sample);
        if load_pad(track, pad, &sample_path.display().to_string()) {
            loaded += 1;
        }
    }
    loaded
}

pub(crate) fn draw_panel(ui: &mut egui::Ui, handle: &Arc<ClapInstrumentHandle>, track: &Arc<crate::audio::TrackHandle>) {
    ui.horizontal(|ui| {
        labeled_knob_control_sized(ui, "Glue", "drumkit_glue", &handle.controls[64], KnobSize::L, KnobFormat::Percent { hundred_percent_at: 100.0 }, 50.0);
        labeled_knob_control_sized(ui, "Warmth", "drumkit_warmth", &handle.controls[65], KnobSize::M, KnobFormat::Percent { hundred_percent_at: 100.0 }, 60.0);
    });
    ui.separator();

    ui.horizontal(|ui| {
        ui.label("Import SFZ Kit:");
        let path_id = ui.id().with("drumkit_sfz_path");
        let mut path = ui.memory(|m| m.data.get_temp::<String>(path_id)).unwrap_or_default();
        ui.add(egui::TextEdit::singleline(&mut path).desired_width(220.0).hint_text("/path/to/kit.sfz"));
        let import_clicked = ui.button("Import").clicked();
        ui.memory_mut(|m| m.data.insert_temp(path_id, path.clone()));
        if import_clicked && !path.is_empty() {
            let loaded = import_sfz_kit(track, &path);
            ui.memory_mut(|m| m.data.insert_temp(ui.id().with("drumkit_sfz_status"), format!("Loaded {loaded} pad(s) from this kit.")));
        }
        if let Some(status) = ui.memory(|m| m.data.get_temp::<String>(ui.id().with("drumkit_sfz_status"))) {
            ui.weak(status);
        }
    });
    ui.separator();

    egui::Grid::new(("drumkit_grid", Arc::as_ptr(handle) as usize)).spacing([PAD_SPACING, PAD_SPACING]).show(ui, |ui| {
        for row in 0..4 {
            for col in 0..4 {
                draw_pad(ui, handle, track, row * 4 + col);
            }
            ui.end_row();
        }
    });
}

fn draw_pad(ui: &mut egui::Ui, handle: &Arc<ClapInstrumentHandle>, track: &Arc<crate::audio::TrackHandle>, pad: usize) {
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

    let painter = ui.painter();
    painter.rect_filled(rect, 4.0, fill);
    painter.rect_stroke(rect, 4.0, egui::Stroke::new(1.0_f32, egui::Color32::from_gray(20)));
    painter.text(rect.center(), egui::Align2::CENTER_CENTER, (pad + 1).to_string(), egui::FontId::proportional(15.0), egui::Color32::WHITE);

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
    let note = FIRST_PAD_NOTE + pad as u8;
    if is_pressed {
        if !was_held {
            track.note_on(note, 100);
        }
        ui.memory_mut(|m| m.data.insert_temp(held_id, true));
    } else if was_held {
        track.note_off(note);
        ui.memory_mut(|m| m.data.insert_temp(held_id, false));
    }

    let popup_id = ui.make_persistent_id(("drumkit_pad_popup", pad));
    if response.secondary_clicked() {
        ui.memory_mut(|m| m.toggle_popup(popup_id));
    }
    egui::popup::popup_below_widget(ui, popup_id, &response, egui::popup::PopupCloseBehavior::CloseOnClickOutside, |ui| {
        ui.set_min_width(220.0);
        ui.strong(format!("Pad {}", pad + 1));
        ui.separator();

        let path_id = ui.id().with(("drumkit_pad_path", pad));
        let mut path = ui.memory(|m| m.data.get_temp::<String>(path_id)).unwrap_or_default();
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut path).desired_width(150.0).hint_text("/path/to/sample.wav"));
            if ui.button("Load").clicked() && !path.is_empty() {
                load_pad(track, pad, &path);
            }
        });
        ui.memory_mut(|m| m.data.insert_temp(path_id, path));
        ui.separator();

        ui.horizontal(|ui| {
            labeled_knob_control_sized(ui, "Vol", ("drumkit_pad_vol", pad), &handle.controls[pad * 4], KnobSize::S, KnobFormat::Raw { decimals: 1, suffix: " dB" }, 40.0);
            labeled_knob_control_sized(ui, "Pan", ("drumkit_pad_pan", pad), &handle.controls[pad * 4 + 1], KnobSize::S, KnobFormat::Raw { decimals: 2, suffix: "" }, 40.0);
            labeled_knob_control_sized(ui, "Tune", ("drumkit_pad_tune", pad), &handle.controls[pad * 4 + 2], KnobSize::S, KnobFormat::Raw { decimals: 0, suffix: " st" }, 40.0);
        });
        ui.separator();

        ui.label("Choke Group");
        ui.horizontal_wrapped(|ui| {
            for g in 0u8..=8u8 {
                let text = if g == 0 { "None".to_string() } else { g.to_string() };
                if ui.selectable_label(choke_group == g, text).clicked() {
                    handle.controls[pad * 4 + 3].value.set(g as f32);
                }
            }
        });
    });
}
