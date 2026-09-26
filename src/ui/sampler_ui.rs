//! The bundled Sampler's dedicated editor panel: the Envelope toggle and
//! AHDSR cluster, the waveform view (dim original trace, edit-applied
//! trace on top, loop markers, playhead, envelope overlay, tempo grid)
//! and plain controls for everything else. Every control reads/writes
//! the same `EffectControl` atomics as the generic panel, looked up by
//! exact param name, so a missing control just hides its row. Zoom/pan
//! reuse `ui/timeline.rs`'s helpers with seconds as the unit.

use crate::lock::LockIgnorePoison;
use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui;

use super::timeline::{apply_span_pan_gesture, apply_span_zoom_gesture, draw_span_scrollbar};
use super::widgets::{
    checkbox_ui, compute_waveform_peaks_with, draw_adsr_knob_cluster, draw_tempo_grid,
    envelope_curve_overlay_ui, envelope_curve_points, labeled_knob_control_sized, pan_knob_ui,
    visible_frac_to_whole_frac, waveform_frame_ui, waveform_marker_ui, waveform_peaks_ui,
    waveform_playhead_ui, waveform_region_ui, whole_frac_to_visible_frac, AdsrLabels, KnobFormat,
    KnobSize, ADSR_PARAM_NAMES,
};
use crate::{effects, name_color, theme, ClapInstrumentHandle};

/// GUI-side decoded copy of `handle.sample_path`, for drawing only;
/// re-decoded when the path changes, effective peaks recomputed when the
/// edit controls change. One per instrument editor, on `Track`.
#[derive(Default)]
pub(crate) struct WaveformCache {
    path: Option<PathBuf>,
    asset: Option<sample_asset::SampleAsset>,
    /// The untouched file's peaks, drawn as a dim background trace.
    /// Bucketed over the visible window only, so zooming reveals detail.
    raw_peaks: Vec<(f32, f32)>,
    edited_peaks: Vec<(f32, f32)>,
    applied_edits: Option<EditsSnapshot>,
    /// The zoom/pan window in seconds, not beats: scrolling through audio
    /// shouldn't jump when the tempo changes.
    visible_secs: f32,
    scroll_secs: f32,
    /// `(applied_edits, (scroll_secs, visible_secs))` the peaks were last
    /// computed for.
    applied_view: Option<(f32, f32)>,
    /// Whether a dragged loop marker snaps to the tempo grid; independent
    /// of the transport's `snap_enabled`. Off by default, since most
    /// samples aren't tempo-locked.
    snap_to_grid: bool,
}

/// Peak buckets per view; enough for a full-width panel.
const WAVEFORM_BUCKET_COUNT: usize = 512;
const WAVEFORM_HEIGHT: f32 = 110.0;
/// The zoom floor in seconds: individual ripples visible, no division
/// by zero downstream.
const WAVEFORM_MIN_VISIBLE_SECS: f32 = 0.01;
const WAVEFORM_SCROLLBAR_HEIGHT: f32 = 10.0;
/// How far (in frames, both directions) zero-crossing snap searches;
/// about 40ms at typical rates.
const ZERO_CROSSING_SEARCH_RADIUS: usize = 2000;
/// A decode target for the waveform only; the exact rate doesn't affect
/// the plot.
const WAVEFORM_DECODE_SAMPLE_RATE: u32 = 48_000;
/// The Envelope/AHDSR row's fixed height, whether or not the cluster is
/// drawn, so toggling it never reflows the rows below.
const ADSR_ROW_HEIGHT: f32 = 56.0;
/// Column width per knob for the full-word labels ("Sustain", "Gain"),
/// passed explicitly: widening the shared default once grew
/// TriadicSynth's measured window.
const SAMPLER_KNOB_WIDTH_FACTOR: f32 = 1.8;
/// The 5-slot cluster's width (`5 * L * factor + 4 * 3px`), for
/// right-aligning via a spacer; a `right_to_left` wrapper reordered the
/// cluster's own knobs.
const ADSR_CLUSTER_WIDTH: f32 = 264.0;
/// The single Gain knob's width at `KnobSize::L`.
const GAIN_KNOB_WIDTH: f32 = 50.4;

fn control_by_name<'a>(
    handle: &'a ClapInstrumentHandle,
    name: &str,
) -> Option<&'a effects::EffectControl> {
    handle.controls.iter().find(|c| c.name == name)
}

/// The edit-control values that change the effective trace, so it's only
/// re-read through `SampleAsset::read_edited` when one changes. Output
/// Gain is deliberately not one of these: unlike Reverse/Swap Stereo/
/// Remove DC/Normalize (which change what `SampleAsset::edits` actually
/// reads back, non-destructively), the plugin applies it as a final
/// output multiply after a voice already renders
/// (`plugins/slimphonic_sampler/src/lib.rs`'s own `out_l[i] *= gain`) --
/// a playback-loudness control, not a sample edit. Baking it into this
/// trace used to redraw the whole waveform on every knob tick and made
/// the displayed shape visually shrink/grow with loudness, which isn't
/// what the sample itself does.
#[derive(Clone, Copy, PartialEq)]
struct EditsSnapshot {
    reverse: bool,
    swap_stereo: bool,
    remove_dc: bool,
    normalize_mode: i32,
}

fn current_edits_snapshot(handle: &ClapInstrumentHandle) -> EditsSnapshot {
    let flag = |name: &str| control_by_name(handle, name).is_some_and(|c| c.value.get() >= 0.5);
    EditsSnapshot {
        reverse: flag("Reverse"),
        swap_stereo: flag("Swap Stereo"),
        remove_dc: flag("Remove DC Offset"),
        normalize_mode: control_by_name(handle, "Normalize")
            .map(|c| c.value.get().round() as i32)
            .unwrap_or(0),
    }
}

/// Must match the plugin's `normalize_mode_from_param` exactly, targets
/// included: this previews the plugin's own edit stack.
fn normalize_mode_from_index(i: i32) -> Option<sample_asset::NormalizeMode> {
    match i {
        1 => Some(sample_asset::NormalizeMode::Peak { target_dbfs: -0.1 }),
        2 => Some(sample_asset::NormalizeMode::Rms { target_dbfs: -18.0 }),
        _ => None,
    }
}

/// Whole-sample length in seconds — `0.0` with no asset loaded.
fn cache_total_secs(cache: &WaveformCache) -> f32 {
    cache
        .asset
        .as_ref()
        .map(|a| a.frame_count() as f32 / a.sample_rate as f32)
        .unwrap_or(0.0)
}

fn ensure_waveform_cache(
    cache: &mut WaveformCache,
    handle: &ClapInstrumentHandle,
    sample_path: &Option<PathBuf>,
) {
    if &cache.path != sample_path {
        cache.path = sample_path.clone();
        cache.asset = sample_path.as_ref().and_then(|path| {
            match crate::audio::load_audio_file_resampled(path, WAVEFORM_DECODE_SAMPLE_RATE) {
                Ok(buffer) => Some(sample_asset::SampleAsset::new(
                    2,
                    WAVEFORM_DECODE_SAMPLE_RATE,
                    buffer.samples.clone(),
                )),
                Err(_) => None,
            }
        });
        // A (re)loaded sample opens fully zoomed out.
        cache.visible_secs = cache_total_secs(cache).max(0.001);
        cache.scroll_secs = 0.0;
        cache.raw_peaks.clear();
        cache.edited_peaks.clear();
        cache.applied_edits = None;
        cache.applied_view = None;
    }

    let Some(asset) = cache.asset.as_mut() else {
        return;
    };
    let snapshot = current_edits_snapshot(handle);
    let view = (cache.scroll_secs, cache.visible_secs);
    if cache.applied_edits == Some(snapshot) && cache.applied_view == Some(view) {
        return;
    }
    asset.edits.reverse = snapshot.reverse;
    asset.edits.swap_stereo = snapshot.swap_stereo;
    asset.edits.remove_dc_offset = snapshot.remove_dc;
    asset.edits.normalize = normalize_mode_from_index(snapshot.normalize_mode);
    asset.recompute_caches();

    // Bucket both traces over the visible range, clamped to the asset's
    // bounds so a stale view can't panic.
    let sr = asset.sample_rate as f32;
    let frame_count = asset.frame_count() as i64;
    let start_frame = ((cache.scroll_secs * sr).round() as i64).clamp(0, frame_count);
    let end_frame = (((cache.scroll_secs + cache.visible_secs) * sr).round() as i64)
        .clamp(start_frame, frame_count);
    let visible_frame_count = (end_frame - start_frame).max(0) as usize;

    let raw_channels = asset.channels.max(1) as usize;
    let raw_data = asset.raw_data();
    cache.raw_peaks = compute_waveform_peaks_with(
        visible_frame_count,
        asset.channels,
        WAVEFORM_BUCKET_COUNT,
        |ch, frame| {
            let idx = (frame + start_frame) as usize * raw_channels + ch;
            raw_data.get(idx).copied().unwrap_or(0.0)
        },
    );
    cache.edited_peaks = compute_waveform_peaks_with(
        visible_frame_count,
        asset.channels,
        WAVEFORM_BUCKET_COUNT,
        |ch, frame| asset.read_edited(ch, frame + start_frame),
    );
    cache.applied_edits = Some(snapshot);
    cache.applied_view = Some(view);
}

pub(crate) fn draw_sampler_panel(
    ui: &mut egui::Ui,
    handle: &Arc<ClapInstrumentHandle>,
    track: &Arc<crate::audio::TrackHandle>,
    waveform_cache: &mut WaveformCache,
    tempo_bpm: f32,
    beats_per_bar: u32,
) {
    let sample_path = handle.sample_path.lock_ignore_poison().clone();
    ensure_waveform_cache(waveform_cache, handle, &sample_path);

    let adsr_indices: Option<Vec<usize>> = ADSR_PARAM_NAMES
        .iter()
        .map(|want| handle.controls.iter().position(|c| c.name == *want))
        .collect();
    let salt = Arc::as_ptr(handle) as usize;

    let gain = control_by_name(handle, "Output Gain");
    if let Some(envelope_active) = control_by_name(handle, "Envelope") {
        let mut active = envelope_active.value.get() >= 0.5;
        // A fixed-height row reserved without a visible frame, so toggling
        // Envelope can't reflow anything below.
        ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), ADSR_ROW_HEIGHT), egui::Layout::left_to_right(egui::Align::TOP), |ui| {
        // Manual gaps: ambient `item_spacing.x` pushed Gain past the edge.
            ui.spacing_mut().item_spacing.x = 0.0;

        // The standard themed toggle fill.
            let button = egui::Button::new("Envelope").fill(if active { ui.visuals().selection.bg_fill } else { ui.visuals().widgets.inactive.bg_fill });
            if ui.add(button).on_hover_text("Shows and enables AHDSR envelope shaping; off plays the entire sample at full level regardless of the AHDSR knobs, ignoring note-off (a MIDI note stopping never chokes it early)").clicked() {
                active = !active;
                crate::parameters::apply_user_edit(envelope_active, if active { 1.0 } else { 0.0 });
            }

        // Gain flush right; the cluster centered in the space left. Plain
        // spacers, see `ADSR_CLUSTER_WIDTH`.
            let remaining = ui.available_width();
            if active {
                let middle = (remaining - GAIN_KNOB_WIDTH).max(0.0);
                let side_gap = ((middle - ADSR_CLUSTER_WIDTH) / 2.0).max(0.0);
                ui.add_space(side_gap);
                if let Some(indices) = &adsr_indices {
                    draw_adsr_knob_cluster(ui, handle, indices, salt, AdsrLabels::Full, SAMPLER_KNOB_WIDTH_FACTOR);
                }
                ui.add_space(side_gap);
            } else {
                ui.add_space((remaining - GAIN_KNOB_WIDTH).max(0.0));
            }
            if let Some(gain) = gain {
                labeled_knob_control_sized(ui, "Gain", (Arc::as_ptr(handle), "gain_top"), gain, KnobSize::L, KnobFormat::Raw { decimals: 1, suffix: " dB" }, SAMPLER_KNOB_WIDTH_FACTOR);
            }
        });
        ui.separator();
    } else {
        // No "Envelope" control: always show the cluster.
        ui.horizontal(|ui| {
            if let Some(indices) = &adsr_indices {
                draw_adsr_knob_cluster(
                    ui,
                    handle,
                    indices,
                    salt,
                    AdsrLabels::Full,
                    SAMPLER_KNOB_WIDTH_FACTOR,
                );
            }
            if let Some(gain) = gain {
                labeled_knob_control_sized(
                    ui,
                    "Gain",
                    (Arc::as_ptr(handle), "gain_top"),
                    gain,
                    KnobSize::L,
                    KnobFormat::Raw {
                        decimals: 1,
                        suffix: " dB",
                    },
                    SAMPLER_KNOB_WIDTH_FACTOR,
                );
            }
        });
        ui.separator();
    }

    draw_waveform_and_loop_section(ui, handle, track, waveform_cache, tempo_bpm, beats_per_bar);
    ui.separator();

    egui::ScrollArea::vertical().show(ui, |ui| {
        draw_pitch_and_voice_controls(ui, handle);
    });
}

/// A stepped integer param as an `egui::ComboBox` over `labels`; `width`
/// overrides the closed button's width.
fn control_combo(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    control: &effects::EffectControl,
    labels: &[&str],
    width: Option<f32>,
) {
    let mut current = control.value.get().round() as usize;
    let text = labels.get(current).copied().unwrap_or("?");
    let mut combo = egui::ComboBox::from_id_salt(id_salt).selected_text(text);
    if let Some(width) = width {
        combo = combo.width(width);
    }
    combo.show_ui(ui, |ui| {
        for (i, label) in labels.iter().enumerate() {
            if ui.selectable_value(&mut current, i, *label).changed() {
                crate::parameters::apply_user_edit(control, i as f32);
            }
        }
    });
}

fn control_checkbox(ui: &mut egui::Ui, label: &str, control: &effects::EffectControl) {
    let mut on = control.value.get() >= 0.5;
    if checkbox_ui(ui, &mut on, label).changed() {
        crate::parameters::apply_user_edit(control, if on { 1.0 } else { 0.0 });
    }
}

/// A labeled knob whose column is as wide as the label or the knob,
/// unlike `labeled_knob_control`'s knob-bound column. Safe here because
/// it always sits in a width-bounded row. Always the bipolar/centered
/// arc (`pan_knob_ui`), not a flag: its only two callers are Coarse/
/// Fine Tune, both symmetric around a 0 = "no tuning" default the same
/// way Pan is symmetric around 0 = center, so an untouched knob reads
/// as genuinely untouched (an empty ring) rather than showing a
/// misleading half-swept arc at its default value.
fn auto_width_knob(
    ui: &mut egui::Ui,
    label: &str,
    salt: impl std::hash::Hash,
    control: &effects::EffectControl,
    size: KnobSize,
    format: KnobFormat,
) {
    // Plain `ui.vertical`, not `vertical_centered`: `Align::Center` in an
    // unbounded column made egui report the whole row as used, so each
    // knob floated oddly. `Align::Min` needs no frame.
    ui.vertical(|ui| {
        ui.label(label);
        let mut value = control.value.get();
        if pan_knob_ui(
            ui,
            egui::Id::new(salt),
            &mut value,
            control.min(),
            control.max(),
            size,
            control.default(),
            format,
            Some(egui::Color32::BLACK),
            ui.visuals().selection.bg_fill,
        )
        .changed()
        {
            crate::parameters::apply_user_edit(control, value);
        }
    });
}

/// Whether a whole-sample marker is at least partly in the zoom window;
/// scrolled-out markers are skipped rather than pinned to an edge.
fn marker_is_visible(visible_frac: f32) -> bool {
    (-0.02..=1.02).contains(&visible_frac)
}

/// Rounds a whole-sample position to the nearest tempo-grid beat;
/// unchanged with nothing loaded or a non-positive tempo.
fn snap_frac_to_grid(whole_frac: f32, total_secs: f32, tempo_bpm: f32) -> f32 {
    if total_secs <= 0.0 || tempo_bpm <= 0.0 {
        return whole_frac;
    }
    let secs_per_beat = 60.0 / tempo_bpm;
    let time_secs = whole_frac * total_secs;
    let snapped_secs = (time_secs / secs_per_beat).round() * secs_per_beat;
    (snapped_secs / total_secs).clamp(0.0, 1.0)
}

/// The waveform (original dimmed, edited on top), Loop Mode, the two
/// loop markers and crossfade region, a playhead and the envelope
/// overlay. Loop params are already `0.0..=1.0` fractions of the sample,
/// the plot's own x-axis.
#[allow(clippy::too_many_arguments)]
fn draw_waveform_and_loop_section(
    ui: &mut egui::Ui,
    handle: &Arc<ClapInstrumentHandle>,
    track: &Arc<crate::audio::TrackHandle>,
    cache: &mut WaveformCache,
    tempo_bpm: f32,
    beats_per_bar: u32,
) {
    let total_secs = cache_total_secs(cache);

    let frame_response = waveform_frame_ui(ui, WAVEFORM_HEIGHT);
    let plot_rect = frame_response.rect;

    // Ctrl+scroll to zoom, middle-drag to pan, in seconds.
    if total_secs > 0.0 {
        apply_span_zoom_gesture(
            ui.ctx(),
            plot_rect,
            total_secs,
            WAVEFORM_MIN_VISIBLE_SECS,
            &mut cache.visible_secs,
            &mut cache.scroll_secs,
        );
        apply_span_pan_gesture(
            ui.ctx(),
            plot_rect,
            total_secs,
            cache.visible_secs,
            &mut cache.scroll_secs,
        );
    }
    let (scroll_secs, visible_secs) = (cache.scroll_secs, cache.visible_secs);

    if cache.raw_peaks.is_empty() {
        let visuals = ui.visuals();
        ui.painter().text(
            plot_rect.center(),
            egui::Align2::CENTER_CENTER,
            "No sample loaded",
            egui::FontId::default(),
            visuals.weak_text_color(),
        );
    } else {
        // The tempo grid behind the waveform, from the live tempo every frame.
        draw_tempo_grid(
            ui,
            plot_rect,
            tempo_bpm,
            beats_per_bar,
            scroll_secs,
            visible_secs,
        );
        waveform_peaks_ui(
            ui,
            plot_rect,
            &cache.raw_peaks,
            name_color::lighten_toward_white(ui.visuals().panel_fill, 0.2),
        );
        waveform_peaks_ui(
            ui,
            plot_rect,
            &cache.edited_peaks,
            // Plain light grey, not the plugin's own accent -- `inactive.
            // fg_stroke` is the exact field the accent takeover
            // repurposes for knob rings/pill borders, so this picked up
            // the accent as an unwanted side effect. `noninteractive.
            // fg_stroke` is never touched by that takeover.
            ui.visuals().widgets.noninteractive.fg_stroke.color,
        );
    }

    // The scrollbar/zoom indicator under the waveform.
    if total_secs > 0.0 {
        let scrollbar_rect = ui
            .allocate_exact_size(
                egui::vec2(ui.available_width(), WAVEFORM_SCROLLBAR_HEIGHT),
                egui::Sense::hover(),
            )
            .0;
        draw_span_scrollbar(
            ui,
            (Arc::as_ptr(handle), "waveform_scrollbar"),
            scrollbar_rect,
            total_secs,
            cache.visible_secs,
            &mut cache.scroll_secs,
        );
    }

    let (Some(loop_start), Some(loop_end), Some(crossfade)) = (
        control_by_name(handle, "Loop Start"),
        control_by_name(handle, "Loop End"),
        control_by_name(handle, "Loop Crossfade"),
    ) else {
        return;
    };

    let mut start = loop_start.value.get().clamp(0.0, 1.0);
    let mut end = loop_end.value.get().clamp(0.0, 1.0);
    let loop_len = (end - start).max(0.0);
    let crossfade_frac = crossfade.value.get().clamp(0.0, 1.0) * loop_len;

    let colors = theme::palette();
    if loop_len > 0.0 && crossfade_frac > 0.0 {
        let region_start =
            whole_frac_to_visible_frac(end - crossfade_frac, total_secs, scroll_secs, visible_secs);
        let region_end = whole_frac_to_visible_frac(end, total_secs, scroll_secs, visible_secs);
        waveform_region_ui(
            ui,
            plot_rect,
            region_start,
            region_end,
            colors.waveform_selected.gamma_multiply(0.5),
        );
    }

    // The envelope at its real configured duration (A+H+D+R seconds),
    // not stretched to the sample; Release starts as Decay ends since a
    // static preview has no note-off. Anchored at the sample's start and
    // mapped like the grid, so zoom/pan move it in step.
    let envelope_on = control_by_name(handle, "Envelope").is_none_or(|c| c.value.get() >= 0.5);
    if envelope_on && total_secs > 0.0 {
        if let Some(params) = read_adsr_params(handle) {
            let visible_points =
                envelope_visible_points(params, scroll_secs, visible_secs, WAVEFORM_BUCKET_COUNT);
            envelope_curve_overlay_ui(
                ui,
                plot_rect,
                &visible_points,
                colors.playhead.gamma_multiply(0.8),
            );
        }
    }

    let start_visible = whole_frac_to_visible_frac(start, total_secs, scroll_secs, visible_secs);
    let end_visible = whole_frac_to_visible_frac(end, total_secs, scroll_secs, visible_secs);
    let start_id = egui::Id::new((Arc::as_ptr(handle), "loop_start_marker"));
    let end_id = egui::Id::new((Arc::as_ptr(handle), "loop_end_marker"));
    if marker_is_visible(start_visible) {
        let mut v = start_visible;
        if waveform_marker_ui(
            ui,
            start_id,
            plot_rect,
            &mut v,
            colors.loop_point,
            "Loop Start (drag)",
        ) {
            start = visible_frac_to_whole_frac(v, total_secs, scroll_secs, visible_secs);
            if cache.snap_to_grid {
                start = snap_frac_to_grid(start, total_secs, tempo_bpm);
            }
            crate::parameters::apply_user_edit(loop_start, start.min(end));
        }
    }
    if marker_is_visible(end_visible) {
        let mut v = end_visible;
        if waveform_marker_ui(
            ui,
            end_id,
            plot_rect,
            &mut v,
            colors.loop_point,
            "Loop End (drag)",
        ) {
            end = visible_frac_to_whole_frac(v, total_secs, scroll_secs, visible_secs);
            if cache.snap_to_grid {
                end = snap_frac_to_grid(end, total_secs, tempo_bpm);
            }
            crate::parameters::apply_user_edit(loop_end, end.max(start));
        }
    }

    // A live playhead from the plugin's playhead extension; repaint
    // continuously while a voice is active.
    if let Some(position) = track.sampler_playhead() {
        let position_visible =
            whole_frac_to_visible_frac(position, total_secs, scroll_secs, visible_secs);
        if marker_is_visible(position_visible) {
            waveform_playhead_ui(ui, plot_rect, position_visible, colors.playhead);
        }
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(33));
    }

    ui.horizontal(|ui| {
        if let Some(loop_mode) = control_by_name(handle, "Loop Mode") {
            ui.label("Loop:");
            control_combo(ui, (Arc::as_ptr(handle), "loop_mode"), loop_mode, &["Off", "Forward", "Ping-Pong", "Until Release"], None);
        }
        ui.add_space(12.0);
        ui.label("Crossfade:");
        let mut v = crossfade.value.get();
        if ui.add(egui::Slider::new(&mut v, 0.0..=1.0).show_value(true)).changed() {
            crate::parameters::apply_user_edit(crossfade, v);
        }
        ui.add_space(12.0);
        // The Sampler's own snap toggle, independent of the transport's.
        checkbox_ui(ui, &mut cache.snap_to_grid, "Snap to Grid").on_hover_text("Snap dragged loop markers to the nearest beat of the tempo grid above — independent of the main window's own Snap to Grid");
    });

    // Zero-crossing snap per loop marker, through the edit-applied view.
    if let Some(asset) = &cache.asset {
        let frame_count = asset.frame_count();
        if frame_count > 0 {
            ui.horizontal(|ui| {
                if ui.small_button("Snap Start to Zero-Crossing").clicked() {
                    let from = (start * frame_count as f32).round() as usize;
                    let snapped = sample_asset::snap_to_zero_crossing(
                        asset,
                        0,
                        from,
                        ZERO_CROSSING_SEARCH_RADIUS,
                    );
                    crate::parameters::apply_user_edit(
                        loop_start,
                        (snapped as f32 / frame_count as f32)
                            .clamp(0.0, 1.0)
                            .min(end),
                    );
                }
                if ui.small_button("Snap End to Zero-Crossing").clicked() {
                    let from = (end * frame_count as f32).round() as usize;
                    let snapped = sample_asset::snap_to_zero_crossing(
                        asset,
                        0,
                        from,
                        ZERO_CROSSING_SEARCH_RADIUS,
                    );
                    crate::parameters::apply_user_edit(
                        loop_end,
                        (snapped as f32 / frame_count as f32)
                            .clamp(0.0, 1.0)
                            .max(start),
                    );
                }
            });
        }
    }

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
        if let Some(c) = control_by_name(handle, "Normalize") {
            // A plain on/off toggle: RMS is hidden; "on" means Peak, and a
            // stored RMS reads as on until toggled.
            let mut on = c.value.get() >= 0.5;
            if checkbox_ui(ui, &mut on, "Normalize").changed() {
                crate::parameters::apply_user_edit(c, if on { 1.0 } else { 0.0 });
            }
        }
    });
}

/// Converts the envelope's real configured shape into the plot's
/// visible-fraction space; a pure function so the time-axis arithmetic
/// has a direct test. Release begins as Decay ends, so `x` may fall
/// outside `0.0..=1.0`.
fn envelope_visible_points(
    params: resampling::AdsrParams,
    scroll_secs: f32,
    visible_secs: f32,
    bucket_count: usize,
) -> Vec<super::widgets::EnvelopePoint> {
    let envelope_total_secs =
        (params.attack_secs + params.hold_secs + params.decay_secs + params.release_secs)
            .max(0.001);
    let release_at = params.attack_secs + params.hold_secs + params.decay_secs;
    envelope_curve_points(params, envelope_total_secs, release_at, bucket_count)
        .into_iter()
        .map(|p| {
            let abs_secs = p.x * envelope_total_secs;
            super::widgets::EnvelopePoint {
                x: (abs_secs - scroll_secs) / visible_secs.max(0.0001),
                level: p.level,
            }
        })
        .collect()
}

/// The live AHDSR control values as `resampling::AdsrParams`, ms
/// converted to seconds exactly as the plugin does. `None` if any of the
/// 8 controls is missing.
fn read_adsr_params(handle: &ClapInstrumentHandle) -> Option<resampling::AdsrParams> {
    let get = |name: &str| control_by_name(handle, name).map(|c| c.value.get());
    Some(resampling::AdsrParams {
        attack_secs: get("Attack")? / 1000.0,
        attack_tension: get("Attack Tension")?,
        hold_secs: get("Hold")? / 1000.0,
        decay_secs: get("Decay")? / 1000.0,
        decay_tension: get("Decay Tension")?,
        sustain_level: get("Sustain")?.clamp(0.0, 1.0),
        release_secs: get("Release")? / 1000.0,
        release_tension: get("Release Tension")?,
    })
}

fn draw_pitch_and_voice_controls(ui: &mut egui::Ui, handle: &Arc<ClapInstrumentHandle>) {
    // Coarse/Fine Tune on their own row above Root Key, via
    // `auto_width_knob` (labels wider than an `M` knob's column).
    ui.horizontal(|ui| {
        if let Some(c) = control_by_name(handle, "Coarse Tune") {
            auto_width_knob(
                ui,
                "Coarse",
                (Arc::as_ptr(handle), "coarse_tune"),
                c,
                KnobSize::M,
                KnobFormat::Raw {
                    decimals: 0,
                    suffix: " st",
                },
            );
        }
        if let Some(c) = control_by_name(handle, "Fine Tune") {
            auto_width_knob(
                ui,
                "Fine",
                (Arc::as_ptr(handle), "fine_tune"),
                c,
                KnobSize::M,
                KnobFormat::Raw {
                    decimals: 0,
                    suffix: "\u{a2}",
                },
            );
        }
    });
    ui.horizontal(|ui| {
        if let Some(c) = control_by_name(handle, "Root Key") {
            ui.horizontal(|ui| {
                ui.add(egui::Label::new("Root Key").truncate());
                let mut value = c.value.get();
                if super::widgets::note_name_slider_ui(ui, &mut value, c.min(), c.max()).changed() {
                    crate::parameters::apply_user_edit(c, value);
                }
            });
        }
        if let Some(c) = control_by_name(handle, "Keyboard Tracking") {
            control_checkbox(ui, "Keyboard Tracking", c);
        }
    });
    // Polyphony is deliberately not shown: a CPU-safety ceiling, still a
    // real automatable param underneath.
    ui.horizontal(|ui| {
        if let Some(c) = control_by_name(handle, "Interpolation") {
            ui.vertical(|ui| {
                ui.label("Interpolation");
                const INTERPOLATION_COMBO_WIDTH: f32 = 90.0;
                control_combo(
                    ui,
                    (Arc::as_ptr(handle), "interp"),
                    c,
                    &["None", "Cubic", "Sinc"],
                    Some(INTERPOLATION_COMBO_WIDTH),
                );
            });
        }
    });
}

#[cfg(test)]
mod panel_edit_tests {
    use super::*;

    /// A non-knob panel edit (a checkbox click, through real pointer
    /// events) is a user edit like any knob: it latches the automation
    /// override, so automation leaves the value alone for the pass.
    #[test]
    fn a_checkbox_click_latches_the_automation_override() {
        let control = effects::EffectControl::new(
            "Reverse".to_string(),
            Arc::new(crate::atomic_value::AtomicF32::new(0.0)),
            0.0,
            1.0,
            0.0,
        );
        let ctx = egui::Context::default();
        let rect = std::cell::Cell::new(egui::Rect::NOTHING);
        let frame = |events: Vec<egui::Event>| {
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let scope = ui.scope(|ui| control_checkbox(ui, "Reverse", &control));
                    rect.set(scope.response.rect);
                });
            });
        };
        frame(Vec::new());
        assert!(!control.is_automation_overridden());
        let at = rect.get().center();
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(vec![egui::Event::PointerMoved(at)]);
        frame(vec![button(true)]);
        frame(vec![button(false)]);
        assert_eq!(control.value.get(), 1.0, "the click toggled it");
        assert!(control.is_automation_overridden());
    }
}

#[cfg(test)]
mod envelope_visible_points_tests {
    use super::*;

    fn params_with(
        attack_secs: f32,
        hold_secs: f32,
        decay_secs: f32,
        sustain_level: f32,
        release_secs: f32,
    ) -> resampling::AdsrParams {
        resampling::AdsrParams {
            attack_secs,
            attack_tension: 0.0,
            hold_secs,
            decay_secs,
            decay_tension: 0.0,
            sustain_level,
            release_secs,
            release_tension: 0.0,
        }
    }

    #[test]
    fn peak_lands_at_the_real_attack_time_not_stretched_to_fill_the_window() {
        // A 0.1s attack in a 1s window peaks near x = 0.1, not x = 1.0.
        let params = params_with(0.1, 0.0, 0.05, 0.7, 0.05);
        let points = envelope_visible_points(params, 0.0, 1.0, 200);
        let peak = points
            .iter()
            .max_by(|a, b| a.level.partial_cmp(&b.level).unwrap())
            .unwrap();
        assert!(
            (peak.x - 0.1).abs() < 0.02,
            "expected the peak near x=0.1 (the real attack time), got x={}",
            peak.x
        );
    }

    #[test]
    fn a_fast_envelope_ends_well_before_a_long_visible_window() {
        // A short envelope in a long window ends near its real duration.
        let params = params_with(0.01, 0.0, 0.01, 0.5, 0.01);
        let points = envelope_visible_points(params, 0.0, 10.0, 200);
        let last = points.last().unwrap();
        assert!(
            last.x < 0.02,
            "a 0.03s-total envelope in a 10s window should end near x=0.003, got x={}",
            last.x
        );
    }

    #[test]
    fn a_slow_envelope_runs_past_a_short_visible_window() {
        // A slow envelope in a short window starts at the origin and may
        // end past x=1.0.
        let params = params_with(2.0, 0.0, 2.0, 0.5, 2.0);
        let points = envelope_visible_points(params, 0.0, 0.2, 200);
        assert!(
            (points.first().unwrap().x).abs() < 1e-4,
            "must still start at the window's own origin"
        );
        assert!(
            points.last().unwrap().x > 1.0,
            "a 6s envelope in a 0.2s window should run well past x=1.0, got x={}",
            points.last().unwrap().x
        );
    }

    #[test]
    fn scrolling_the_window_shifts_the_curve_by_the_same_amount() {
        // Panning by 0.5s shifts every x by exactly -0.5 / visible_secs.
        let params = params_with(0.1, 0.0, 0.1, 0.5, 0.1);
        let unscrolled = envelope_visible_points(params, 0.0, 1.0, 50);
        let scrolled = envelope_visible_points(params, 0.5, 1.0, 50);
        for (a, b) in unscrolled.iter().zip(scrolled.iter()) {
            assert!(
                (a.x - 0.5 - b.x).abs() < 1e-4,
                "expected a rigid -0.5 shift: unscrolled.x={} scrolled.x={}",
                a.x,
                b.x
            );
        }
    }
}
