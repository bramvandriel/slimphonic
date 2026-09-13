//! The bundled Sampler's own dedicated editor panel (`plans/
//! G.BetterSampler.md` phase 5) — reached via `effects_ui::draw_
//! instrument_panel`'s plugin-id dispatch, the same pattern `triwave_ui`
//! and `parametric_eq_ui` use. A waveform view with draggable loop
//! markers, the shared AHDSR knob cluster, and plain controls for
//! everything else — built from as much of the existing widget library
//! (`ui/widgets.rs`) as fits, with only the waveform+marker view itself
//! genuinely new (and put in `widgets.rs`, not here, specifically so a
//! future Recorder panel can reuse it too — see that plan's own section
//! 8).
//!
//! Every control here reads/writes the exact same `effects::
//! EffectControl` atomics the generic fallback panel
//! (`draw_generic_instrument_panel`) already does — this is a richer
//! *view* over the same live state, not a different mechanism. Looked
//! up by exact param name (same "opt-in by name match" convention
//! `ADSR_PARAM_NAMES`/`draw_adsr_knob_cluster` already use), so a
//! missing/renamed control just makes that one row disappear rather
//! than panicking.
//!
//! No zoom/scroll on the waveform, and no zero-crossing-snap buttons in
//! this pass (both listed in `plans/G.BetterSampler.md` section 5) —
//! deferred rather than half-built; the peaks-based static full view
//! and draggable loop markers are the load-bearing part of "see the
//! loop and drag it," which this delivers completely.

use std::sync::Arc;

use eframe::egui;

use crate::{effects, theme, ClapInstrumentHandle};
use super::widgets::{compute_waveform_peaks, draw_adsr_knob_cluster, waveform_marker_ui, waveform_plot_ui, waveform_region_ui, AdsrLabels, ADSR_PARAM_NAMES};

/// GUI-side decoded copy of whatever `handle.sample_path` currently
/// names, kept only for drawing the waveform (peaks) — entirely separate
/// from the plugin's own internal `SampleAsset`; re-decoded only when
/// the path actually changes. Lives on `Track` (one per instrument
/// editor, same lifetime as `test_note_held`).
#[derive(Default)]
pub(crate) struct WaveformCache {
    path: Option<std::path::PathBuf>,
    peaks: Vec<(f32, f32)>,
}

/// Peaks are computed once per loaded file at this many buckets —
/// enough detail for a full-width panel at typical window sizes without
/// recomputing (or storing) one bucket per sample for a multi-minute
/// file.
const WAVEFORM_BUCKET_COUNT: usize = 512;
const WAVEFORM_HEIGHT: f32 = 110.0;
/// A resample target used purely so `audio::load_audio_file_resampled`
/// has one to work with — the waveform is a visual peaks plot, so the
/// exact rate doesn't affect what it looks like, only how many raw
/// samples get decoded before bucketing.
const WAVEFORM_DECODE_SAMPLE_RATE: u32 = 48_000;

fn control_by_name<'a>(handle: &'a ClapInstrumentHandle, name: &str) -> Option<&'a effects::EffectControl> {
    handle.controls.iter().find(|c| c.name == name)
}

fn ensure_waveform_cache(cache: &mut WaveformCache, sample_path: &Option<std::path::PathBuf>) {
    if &cache.path == sample_path {
        return;
    }
    cache.path = sample_path.clone();
    cache.peaks = match sample_path {
        Some(path) => match crate::audio::load_audio_file_resampled(path, WAVEFORM_DECODE_SAMPLE_RATE) {
            Ok(buffer) => compute_waveform_peaks(&buffer.samples, 2, WAVEFORM_BUCKET_COUNT),
            Err(_) => Vec::new(),
        },
        None => Vec::new(),
    };
}

pub(crate) fn draw_sampler_panel(ui: &mut egui::Ui, handle: &Arc<ClapInstrumentHandle>, track: &Arc<crate::audio::TrackHandle>, test_note_held: &mut bool, waveform_cache: &mut WaveformCache) {
    let sample_path = handle.sample_path.lock().unwrap().clone();
    ensure_waveform_cache(waveform_cache, &sample_path);

    ui.horizontal(|ui| {
        match &sample_path {
            Some(path) => {
                ui.label(format!("Sample: {}", path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()));
            }
            None => {
                ui.weak("No sample loaded — drop one on this track from the Browser's Samples tab");
            }
        }
        let test_btn = ui.button("Test Note (hold)");
        if test_btn.is_pointer_button_down_on() {
            if !*test_note_held {
                track.note_on(super::effects_ui::TEST_NOTE, 100);
                *test_note_held = true;
            }
        } else if *test_note_held {
            track.note_off(super::effects_ui::TEST_NOTE);
            *test_note_held = false;
        }
    });
    ui.separator();

    draw_waveform_and_loop_section(ui, handle, &waveform_cache.peaks);
    ui.separator();

    let adsr_indices: Option<Vec<usize>> = ADSR_PARAM_NAMES.iter().map(|want| handle.controls.iter().position(|c| c.name == *want)).collect();
    let salt = Arc::as_ptr(handle) as usize;
    if let Some(indices) = &adsr_indices {
        draw_adsr_knob_cluster(ui, handle, indices, salt, AdsrLabels::Full);
        ui.separator();
    }

    egui::ScrollArea::vertical().show(ui, |ui| {
        draw_pitch_and_voice_controls(ui, handle);
        ui.separator();
        draw_edit_toggles(ui, handle);
    });
}

/// A stepped param (`min..=max`, integer values) shown as an
/// `egui::ComboBox` with `labels[value as usize]` as each entry — the
/// established pattern for a small fixed set of named choices elsewhere
/// in this app (`ui/top_bar.rs`'s time-signature/sample-rate/buffer-size
/// combos), reused here for the Sampler's own Loop Mode/Interpolation/
/// Normalize choices rather than a raw 0..N slider a user would have to
/// guess the meaning of.
fn control_combo(ui: &mut egui::Ui, id_salt: impl std::hash::Hash, control: &effects::EffectControl, labels: &[&str]) {
    let mut current = control.value.get().round() as usize;
    let text = labels.get(current).copied().unwrap_or("?");
    egui::ComboBox::from_id_salt(id_salt).selected_text(text).show_ui(ui, |ui| {
        for (i, label) in labels.iter().enumerate() {
            if ui.selectable_value(&mut current, i, *label).changed() {
                control.value.set(i as f32);
            }
        }
    });
}

fn control_checkbox(ui: &mut egui::Ui, label: &str, control: &effects::EffectControl) {
    let mut on = control.value.get() >= 0.5;
    if ui.checkbox(&mut on, label).changed() {
        control.value.set(if on { 1.0 } else { 0.0 });
    }
}

fn control_slider(ui: &mut egui::Ui, label: &str, control: &effects::EffectControl) {
    ui.horizontal(|ui| {
        ui.add(egui::Label::new(label).truncate());
        let mut value = control.value.get();
        if ui.add(egui::Slider::new(&mut value, control.min..=control.max)).changed() {
            control.value.set(value);
        }
    });
}

/// The waveform itself plus its Loop Mode selector, its two draggable
/// loop markers, and the crossfade region between them — all but the
/// mode selector bound directly to controls whose own values are
/// already normalized `0.0..=1.0` fractions of the sample's length
/// (`plugins/slimphony_sampler`'s own `PARAM_LOOP_START`/`_END`/
/// `_CROSSFADE` doc comments), exactly the plot's own x-axis, so no
/// unit conversion is needed between "where the user dragged" and "what
/// the param means."
fn draw_waveform_and_loop_section(ui: &mut egui::Ui, handle: &Arc<ClapInstrumentHandle>, peaks: &[(f32, f32)]) {
    let response = waveform_plot_ui(ui, WAVEFORM_HEIGHT, peaks);
    let plot_rect = response.rect;

    let (Some(loop_start), Some(loop_end), Some(crossfade)) = (control_by_name(handle, "Loop Start"), control_by_name(handle, "Loop End"), control_by_name(handle, "Loop Crossfade")) else { return };

    let mut start = loop_start.value.get().clamp(0.0, 1.0);
    let mut end = loop_end.value.get().clamp(0.0, 1.0);
    let loop_len = (end - start).max(0.0);
    let crossfade_frac = crossfade.value.get().clamp(0.0, 1.0) * loop_len;

    let colors = theme::palette();
    if loop_len > 0.0 && crossfade_frac > 0.0 {
        waveform_region_ui(ui, plot_rect, end - crossfade_frac, end, colors.waveform_selected.gamma_multiply(0.5));
    }
    let start_id = egui::Id::new((Arc::as_ptr(handle), "loop_start_marker"));
    let end_id = egui::Id::new((Arc::as_ptr(handle), "loop_end_marker"));
    if waveform_marker_ui(ui, start_id, plot_rect, &mut start, colors.loop_point, "Loop Start (drag)") {
        loop_start.value.set(start.min(end));
    }
    if waveform_marker_ui(ui, end_id, plot_rect, &mut end, colors.loop_point, "Loop End (drag)") {
        loop_end.value.set(end.max(start));
    }

    ui.horizontal(|ui| {
        if let Some(loop_mode) = control_by_name(handle, "Loop Mode") {
            ui.label("Loop:");
            control_combo(ui, (Arc::as_ptr(handle), "loop_mode"), loop_mode, &["Off", "Forward", "Ping-Pong", "Until Release"]);
        }
        ui.add_space(12.0);
        ui.label("Crossfade:");
        let mut v = crossfade.value.get();
        if ui.add(egui::Slider::new(&mut v, 0.0..=1.0).show_value(true)).changed() {
            crossfade.value.set(v);
        }
    });
}

fn draw_pitch_and_voice_controls(ui: &mut egui::Ui, handle: &Arc<ClapInstrumentHandle>) {
    ui.horizontal(|ui| {
        if let Some(c) = control_by_name(handle, "Root Key") {
            control_slider(ui, "Root Key", c);
        }
        if let Some(c) = control_by_name(handle, "Keyboard Tracking") {
            control_checkbox(ui, "Keyboard Tracking", c);
        }
    });
    ui.horizontal(|ui| {
        if let Some(c) = control_by_name(handle, "Coarse Tune") {
            control_slider(ui, "Coarse Tune", c);
        }
        if let Some(c) = control_by_name(handle, "Fine Tune") {
            control_slider(ui, "Fine Tune", c);
        }
    });
    ui.horizontal(|ui| {
        if let Some(c) = control_by_name(handle, "Interpolation") {
            ui.label("Interpolation:");
            control_combo(ui, (Arc::as_ptr(handle), "interp"), c, &["None", "Cubic", "Sinc"]);
        }
        ui.add_space(12.0);
        if let Some(c) = control_by_name(handle, "Polyphony") {
            control_slider(ui, "Polyphony", c);
        }
    });
}

fn draw_edit_toggles(ui: &mut egui::Ui, handle: &Arc<ClapInstrumentHandle>) {
    ui.horizontal(|ui| {
        if let Some(c) = control_by_name(handle, "Reverse") {
            control_checkbox(ui, "Reverse", c);
        }
        if let Some(c) = control_by_name(handle, "Swap Stereo") {
            control_checkbox(ui, "Swap Stereo", c);
        }
        if let Some(c) = control_by_name(handle, "Remove DC Offset") {
            control_checkbox(ui, "Remove DC Offset", c);
        }
    });
    ui.horizontal(|ui| {
        if let Some(c) = control_by_name(handle, "Normalize") {
            ui.label("Normalize:");
            control_combo(ui, (Arc::as_ptr(handle), "normalize"), c, &["Off", "Peak", "RMS"]);
        }
        ui.add_space(12.0);
        if let Some(c) = control_by_name(handle, "Output Gain") {
            control_slider(ui, "Output Gain", c);
        }
    });
}
