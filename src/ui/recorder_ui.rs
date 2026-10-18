//! The bundled Recorder's dedicated editor panel: a state/controls row,
//! then a waveform view built from `ui/widgets/`'s shared pieces and a
//! real `sample_asset::SampleAsset` for the take (so zero-crossing snap
//! is a function call). The waveform section is drawn at a fixed height
//! before the first take too. Edits (region ops, hitpoints, spectrogram)
//! act on an in-memory destructive copy with a linear undo stack, not
//! `SampleEdits` (a take is a one-shot cleanup, never played live while
//! edited); "Save Edited Take" writes back, and every export saves first
//! if dirty. Library/track/slice actions return a `RecorderPanelAction`
//! since this panel has no `&mut SlimphonicApp`.

use crate::lock::LockIgnorePoison;
use crate::ui::icons;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use eframe::egui;

use crate::effects::find_control;

use super::widgets::{
    button_pill, compute_waveform_peaks_with, heat_color, pill_width_padded, toggle_pill,
    waveform_peaks_ui, waveform_region_ui, widget_state_scope, WidgetState,
};
use super::widgets::{
    control_combo, control_drag_value, tab_strip, waveform_scrollbar, WaveView, TAB_STRIP_HEIGHT,
    WAVEFORM_MIN_VISIBLE_SECS,
};
use crate::{effects, theme};

const INPUT_MODE_LABELS: [&str; 4] = ["Stereo", "Mono (Sum)", "Mono (Left)", "Mono (Right)"];

/// A pill just wide enough for the widest of `labels` with a button's
/// padding: the toolbar rows hold many and must fit the window.
fn pill_width(ui: &egui::Ui, labels: &[&str]) -> f32 {
    let font = egui::FontId::proportional(crate::UI_FONT_SIZE);
    pill_width_padded(ui, labels, &font, 2.0 * ui.spacing().button_padding.x, 0.0)
}

/// The standard borderless pill for an action button, sized to `label`;
/// inactive (greyed like a bypassed slot, ignoring clicks) unless `active`.
fn action_pill(ui: &mut egui::Ui, label: &str, active: bool) -> egui::Response {
    widget_state_scope(ui, WidgetState::active_if(active), |ui| {
        let width = pill_width(ui, &[label]);
        button_pill(ui, label, false, width)
    })
}
const WAVEFORM_BUCKET_COUNT: usize = 512;
/// How far a selection must sit from the full range before "Selection"
/// differs from "Sample"; below this the button stays disabled.
const FULL_RANGE_EPS: f32 = 0.001;
/// Zero-crossing search radius in frames, as in `sampler_ui`.
const ZERO_CROSSING_SEARCH_RADIUS: usize = 2000;
/// Bounded undo; each entry is a full copy of the take.
const MAX_UNDO_STATES: usize = 20;
/// Onset-detector frame size: ~10ms localization, meaningful RMS.
const HITPOINT_FRAME: usize = 512;
/// Minimum spacing between hitpoints, in frames, as a debounce.
const HITPOINT_MIN_SPACING_FRAMES: usize = 4;
const SPECTROGRAM_FFT_SIZE: usize = 1024;
/// Fixed spectrogram column count independent of zoom, computed once
/// per take and cropped for display.
const SPECTROGRAM_COLUMNS: usize = 300;
const SPECTROGRAM_MIN_DB: f32 = -80.0;
const SPECTROGRAM_MAX_DB: f32 = 0.0;

#[derive(Clone, Copy, PartialEq)]
enum ViewMode {
    Waveform,
    Spectrogram,
}

#[derive(Clone, Copy)]
enum EditOp {
    Trim,
    Delete,
    Silence,
    FadeIn,
    FadeOut,
    Reverse,
    Gain(f32),
}

/// A decoded take's peaks, zoom/pan/selection state and editable copy,
/// the Recorder's `WaveformCache`, around a real `SampleAsset`. Peaks
/// are re-bucketed over the visible window.
struct TakeView {
    path: PathBuf,
    /// Decoded at native rate: a save round trip must never resample.
    asset: sample_asset::SampleAsset,
    total_secs: f32,
    peaks: Vec<(f32, f32)>,
    /// `(scroll_secs, visible_secs)` the peaks above were last bucketed
    /// for — recomputed whenever either changes.
    applied_view: Option<(f32, f32)>,
    scroll_secs: f32,
    visible_secs: f32,
    /// Trim markers, normalized across the whole take; default the full
    /// take, reset whenever an edit changes the length.
    selection: (f32, f32),
    snap_to_zero_crossing: bool,
    /// Snapshots of `asset`'s raw data from before each destructive
    /// edit, oldest first, capped at `MAX_UNDO_STATES`.
    undo_stack: Vec<Vec<f32>>,
    /// Unsaved edits; every export saves first.
    dirty: bool,
    /// Normalized, sorted; cleared when an edit changes the length.
    hitpoints: Vec<f32>,
    hitpoint_threshold_db: f32,
    view_mode: ViewMode,
    /// `[column][bin]` in dB, computed on demand.
    spectrogram: Option<Vec<Vec<f32>>>,
}

/// One global cache, not per slot: two open Recorder panels would share
/// state. Acceptable for now; a per-slot field would be mechanical.
static TAKE_VIEW: Mutex<Option<TakeView>> = Mutex::new(None);

/// (Re)decodes `path` if it names a different take (discarding edits),
/// then re-buckets peaks if the view changed.
fn ensure_take_view(view: &mut Option<TakeView>, path: &Path) {
    if view.as_ref().map(|v| v.path.as_path()) != Some(path) {
        let (samples, sample_rate) = crate::audio::decode_audio_file(path)
            .map_or((Vec::new(), 48_000), |d| (d.samples, d.sample_rate));
        let asset = sample_asset::SampleAsset::new(2, sample_rate, samples);
        let total_secs = asset.frame_count() as f32 / sample_rate.max(1) as f32;
        *view = Some(TakeView {
            path: path.to_path_buf(),
            asset,
            total_secs,
            peaks: Vec::new(),
            applied_view: None,
            visible_secs: total_secs.max(0.001),
            scroll_secs: 0.0,
            selection: (0.0, 1.0),
            snap_to_zero_crossing: false,
            undo_stack: Vec::new(),
            dirty: false,
            hitpoints: Vec::new(),
            hitpoint_threshold_db: 12.0,
            view_mode: ViewMode::Waveform,
            spectrogram: None,
        });
    }

    let Some(tv) = view.as_mut() else { return };
    let current_view = (tv.scroll_secs, tv.visible_secs);
    if tv.applied_view == Some(current_view) {
        return;
    }
    let sr = tv.asset.sample_rate as f32;
    let frame_count = tv.asset.frame_count() as i64;
    let start_frame = ((tv.scroll_secs * sr).round() as i64).clamp(0, frame_count);
    let end_frame =
        (((tv.scroll_secs + tv.visible_secs) * sr).round() as i64).clamp(start_frame, frame_count);
    let visible_frame_count = (end_frame - start_frame).max(0) as usize;
    let channels = tv.asset.channels;
    let raw = tv.asset.raw_data();
    tv.peaks = compute_waveform_peaks_with(
        visible_frame_count,
        channels,
        WAVEFORM_BUCKET_COUNT,
        |ch, frame| {
            let idx = (frame + start_frame) as usize * channels.max(1) as usize + ch;
            raw.get(idx).copied().unwrap_or(0.0)
        },
    );
    tv.applied_view = Some(current_view);
}

/// The frame range `tv.selection` covers, clamped to the asset.
fn selection_frame_range(tv: &TakeView) -> (usize, usize) {
    let total = tv.asset.frame_count();
    let (lo, hi) = (
        tv.selection.0.min(tv.selection.1).clamp(0.0, 1.0),
        tv.selection.0.max(tv.selection.1).clamp(0.0, 1.0),
    );
    let start = (lo as f64 * total as f64).round() as usize;
    let end = ((hi as f64 * total as f64).round() as usize).clamp(start, total);
    (start, end)
}

fn push_undo(tv: &mut TakeView) {
    tv.undo_stack.push(tv.asset.raw_data().to_vec());
    if tv.undo_stack.len() > MAX_UNDO_STATES {
        tv.undo_stack.remove(0);
    }
}

/// Rebuilds `tv.asset` from `new_data` and resets stale caches: peaks
/// and spectrogram always, selection/hitpoints only if the length
/// changed.
fn replace_data(tv: &mut TakeView, new_data: Vec<f32>, length_changed: bool) {
    let channels = tv.asset.channels;
    let sample_rate = tv.asset.sample_rate;
    tv.asset = sample_asset::SampleAsset::new(channels, sample_rate, new_data);
    tv.total_secs = tv.asset.frame_count() as f32 / sample_rate.max(1) as f32;
    tv.dirty = true;
    tv.spectrogram = None;
    tv.applied_view = None;
    tv.scroll_secs = tv.scroll_secs.min(tv.total_secs);
    tv.visible_secs = tv.visible_secs.clamp(
        WAVEFORM_MIN_VISIBLE_SECS,
        tv.total_secs.max(WAVEFORM_MIN_VISIBLE_SECS),
    );
    if length_changed {
        tv.selection = (0.0, 1.0);
        tv.hitpoints.clear();
    }
}

fn apply_edit(tv: &mut TakeView, op: EditOp) {
    let (start, end) = selection_frame_range(tv);
    if end <= start {
        return;
    }
    push_undo(tv);
    let channels = tv.asset.channels;
    let mut data = tv.asset.raw_data().to_vec();
    let length_changed = matches!(op, EditOp::Trim | EditOp::Delete);
    match op {
        EditOp::Trim => sample_asset::trim_to_range(&mut data, channels, start, end),
        EditOp::Delete => sample_asset::delete_range(&mut data, channels, start, end),
        EditOp::Silence => sample_asset::silence_range(&mut data, channels, start, end),
        EditOp::FadeIn => sample_asset::apply_fade_range(
            &mut data,
            channels,
            start,
            end,
            sample_asset::FadeDirection::In,
        ),
        EditOp::FadeOut => sample_asset::apply_fade_range(
            &mut data,
            channels,
            start,
            end,
            sample_asset::FadeDirection::Out,
        ),
        EditOp::Reverse => sample_asset::reverse_range(&mut data, channels, start, end),
        EditOp::Gain(db) => sample_asset::apply_gain_range(&mut data, channels, start, end, db),
    }
    replace_data(tv, data, length_changed);
}

fn undo(tv: &mut TakeView) {
    if let Some(prev) = tv.undo_stack.pop() {
        // An undo can cross a length change either way: always reset.
        replace_data(tv, prev, true);
    }
}

/// Writes `tv.asset` back to `tv.path`, clearing `dirty`.
fn save_take(tv: &mut TakeView) -> Result<(), String> {
    wav_writer::write_wav_f32(&tv.path, 2, tv.asset.sample_rate, tv.asset.raw_data())
        .map_err(|e| format!("Couldn't save {}: {e}", tv.path.display()))?;
    tv.dirty = false;
    Ok(())
}

fn ensure_saved(tv: &mut TakeView) -> Result<(), String> {
    if tv.dirty {
        save_take(tv)
    } else {
        Ok(())
    }
}

/// Writes the selection out to a fresh uniquely named file under
/// `out_dir`; shared by the library, Sample-track and slice actions.
fn export_selection(
    asset: &sample_asset::SampleAsset,
    selection: (f32, f32),
    out_dir: &Path,
    name_hint: &str,
) -> Result<PathBuf, String> {
    let total = asset.frame_count();
    let (lo, hi) = (
        selection.0.min(selection.1).clamp(0.0, 1.0),
        selection.0.max(selection.1).clamp(0.0, 1.0),
    );
    let start = (lo as f64 * total as f64).round() as usize;
    let end = ((hi as f64 * total as f64).round() as usize).clamp(start, total);
    if end <= start {
        return Err("Selection is empty".to_string());
    }
    let channels = asset.channels.max(1) as usize;
    let raw = asset.raw_data();
    std::fs::create_dir_all(out_dir)
        .map_err(|e| format!("Couldn't create {}: {e}", out_dir.display()))?;
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let out_path = out_dir.join(format!("{name_hint} {timestamp}.wav"));
    wav_writer::write_wav_f32(
        &out_path,
        2,
        asset.sample_rate,
        &raw[start * channels..end * channels],
    )
    .map_err(|e| format!("Couldn't write {}: {e}", out_path.display()))?;
    Ok(out_path)
}

/// A simple energy-based onset detector: per-frame mono RMS in dB, a
/// hitpoint wherever it jumps by `threshold_db`, debounced.
fn detect_hitpoints(asset: &sample_asset::SampleAsset, threshold_db: f32) -> Vec<f32> {
    let total = asset.frame_count();
    if total == 0 {
        return Vec::new();
    }
    let channels = asset.channels.max(1) as usize;
    let raw = asset.raw_data();
    let min_spacing = HITPOINT_FRAME * HITPOINT_MIN_SPACING_FRAMES;
    let mut prev_db = -120.0f32;
    let mut hits = Vec::new();
    let mut last_hit: Option<usize> = None;
    let mut frame = 0usize;
    while frame < total {
        let end = (frame + HITPOINT_FRAME).min(total);
        let mut sum_sq = 0.0f32;
        let mut n = 0usize;
        for f in frame..end {
            for c in 0..channels {
                let s = raw[f * channels + c];
                sum_sq += s * s;
                n += 1;
            }
        }
        let rms = if n > 0 {
            (sum_sq / n as f32).sqrt()
        } else {
            0.0
        };
        let db = 20.0 * rms.max(1e-6).log10();
        if frame > 0 && db - prev_db > threshold_db && db > -50.0 {
            let spaced_ok = last_hit.is_none_or(|lh| frame - lh >= min_spacing);
            if spaced_ok {
                hits.push(frame as f32 / total as f32);
                last_hit = Some(frame);
            }
        }
        prev_db = db;
        frame += HITPOINT_FRAME;
    }
    hits
}

/// Exports every inter-hitpoint span as its own file.
fn slice_at_hitpoints(tv: &TakeView, out_dir: &Path) -> Result<Vec<PathBuf>, String> {
    if tv.hitpoints.is_empty() {
        return Err("No hitpoints detected yet — click \"Detect Hitpoints\" first.".to_string());
    }
    let mut bounds = vec![0.0f32];
    bounds.extend(tv.hitpoints.iter().copied());
    bounds.push(1.0);
    let mut paths = Vec::with_capacity(bounds.len().saturating_sub(1));
    for w in bounds.windows(2) {
        paths.push(export_selection(&tv.asset, (w[0], w[1]), out_dir, "Slice")?);
    }
    Ok(paths)
}

/// Mono STFT magnitude across the whole take at a fixed column count.
fn compute_spectrogram(asset: &sample_asset::SampleAsset) -> Vec<Vec<f32>> {
    let total = asset.frame_count();
    if total < 64 {
        return Vec::new();
    }
    let channels = asset.channels.max(1) as usize;
    let raw = asset.raw_data();
    let window = fft::hann_window(SPECTROGRAM_FFT_SIZE);
    let mut columns = Vec::with_capacity(SPECTROGRAM_COLUMNS);
    for col in 0..SPECTROGRAM_COLUMNS {
        let center = (col as f64 + 0.5) / SPECTROGRAM_COLUMNS as f64 * total as f64;
        let start = (center - SPECTROGRAM_FFT_SIZE as f64 / 2.0).max(0.0) as usize;
        let mut buf = vec![0.0f32; SPECTROGRAM_FFT_SIZE];
        for (i, sample) in buf.iter_mut().enumerate() {
            let frame = start + i;
            if frame < total {
                let mut v = 0.0f32;
                for c in 0..channels {
                    v += raw[frame * channels + c];
                }
                *sample = v / channels as f32;
            }
        }
        columns.push(fft::magnitude_spectrum_db(&buf, &window));
    }
    columns
}

/// Draws the columns within the zoom window stretched across `rect`,
/// using `heat_color`.
fn draw_spectrogram(
    painter: &egui::Painter,
    rect: egui::Rect,
    columns: &[Vec<f32>],
    visible_lo: f32,
    visible_hi: f32,
) {
    if columns.is_empty() {
        return;
    }
    let total_cols = columns.len();
    let col0 = ((visible_lo.clamp(0.0, 1.0) * total_cols as f32).floor() as usize)
        .min(total_cols.saturating_sub(1));
    let col1 = ((visible_hi.clamp(0.0, 1.0) * total_cols as f32).ceil() as usize)
        .clamp(col0 + 1, total_cols);
    let visible_count = col1 - col0;
    let bins = columns[0].len();
    if bins == 0 || visible_count == 0 {
        return;
    }
    let col_w = rect.width() / visible_count as f32;
    let bin_h = rect.height() / bins as f32;
    let mut mesh = egui::epaint::Mesh::default();
    for (vi, col_idx) in (col0..col1).enumerate() {
        let x0 = rect.left() + vi as f32 * col_w;
        let x1 = x0 + col_w;
        for (bin, &db) in columns[col_idx].iter().enumerate() {
            let norm = (db - SPECTROGRAM_MIN_DB) / (SPECTROGRAM_MAX_DB - SPECTROGRAM_MIN_DB);
            let color = heat_color(norm);
            let y1 = rect.bottom() - bin as f32 * bin_h;
            let y0 = y1 - bin_h;
            let base = mesh.vertices.len() as u32;
            mesh.colored_vertex(egui::pos2(x0, y0), color);
            mesh.colored_vertex(egui::pos2(x1, y0), color);
            mesh.colored_vertex(egui::pos2(x1, y1), color);
            mesh.colored_vertex(egui::pos2(x0, y1), color);
            mesh.indices
                .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
    }
    painter.add(egui::Shape::mesh(mesh));
}

pub(crate) fn draw_panel(
    ui: &mut egui::Ui,
    slot: &Arc<effects::EffectSlot>,
    project_dir: Option<&Path>,
    tempo_bpm: f32,
    meter: crate::time_signature::TimeSignature,
    playhead_beats: f32,
    _is_playing: bool,
) -> Option<crate::RecorderPanelAction> {
    // Tell the plugin where to write once a project dir exists; else the
    // plugin's temp default, the same fallback used for exports below.
    let output_dir = match project_dir {
        Some(dir) => dir.join("samples"),
        None => std::env::temp_dir().join("slimphonic_recordings"),
    };
    // Only reaches the plugin when the folder changed.
    slot.with_clap_main_thread(|main| main.set_recorder_output_dir(&output_dir));

    let status = slot.readouts.recorder();
    let colors = theme::palette();
    let mut action = None;

    egui::ScrollArea::vertical().show(ui, |ui| {
        draw_arm_row(ui, slot, status, colors);

        ui.separator();

        draw_level_meter(ui, status, colors);

        ui.separator();

        draw_input_mode(ui, slot);

        ui.separator();

        draw_punch_rows(ui, slot, playhead_beats);
        draw_capture_button(ui, slot, status, &mut action);

        ui.separator();

        // The waveform section always occupies the same space, take or no
        // take.
        let last_take = slot
            .with_clap_main_thread(|main| main.recorder_last_take_path())
            .flatten();
        ui.horizontal(|ui| {
            ui.label("Last take:");
            match &last_take {
                Some(path) => {
                    ui.add(egui::Label::new(path.display().to_string()).truncate());
                }
                None => {
                    ui.weak("Nothing recorded yet this session.");
                }
            }
        });

        {
            let mut guard = TAKE_VIEW.lock_ignore_poison();
            if let Some(path) = &last_take {
                ensure_take_view(&mut guard, path);
            }

            let TakeViewSummary {
                current_selection,
                mut hitpoint_count,
                has_undo,
                is_dirty,
            } = draw_take_view(ui, slot, guard.as_mut(), tempo_bpm, meter, colors);

            let has_take = last_take.is_some();
            let (sel_lo, sel_hi) = (
                current_selection.0.min(current_selection.1),
                current_selection.0.max(current_selection.1),
            );
            let has_narrowed_selection = has_take
                && sel_hi > sel_lo
                && ((sel_lo - 0.0).abs() > FULL_RANGE_EPS || (sel_hi - 1.0).abs() > FULL_RANGE_EPS);

            ui.separator();

            // The rows below act on the take through this same guard:
            // locking `TAKE_VIEW` again while it is held would deadlock.
            draw_edit_toolbar(
                ui,
                slot,
                &mut guard,
                last_take.as_ref(),
                has_narrowed_selection,
                has_undo,
                is_dirty,
                &mut action,
            );

            ui.separator();

            draw_hitpoint_row(
                ui,
                slot,
                &mut guard,
                has_take,
                &mut hitpoint_count,
                &output_dir,
                &mut action,
            );

            ui.separator();

            draw_send_to_library(
                ui,
                &mut guard,
                last_take.as_ref(),
                has_narrowed_selection,
                current_selection,
                &output_dir,
                &mut action,
            );
            draw_load_into_cursor(
                ui,
                &mut guard,
                has_take,
                has_narrowed_selection,
                current_selection,
                &output_dir,
                &mut action,
            );
        }
    });

    action
}

/// The Arm button and the recording state.
fn draw_arm_row(
    ui: &mut egui::Ui,
    slot: &effects::EffectSlot,
    status: Option<crate::plugin_readouts::RecorderReadout>,
    colors: &theme::Palette,
) {
    ui.horizontal(|ui| {
        if let Some(arm) = find_control(&slot.controls, "Arm") {
            // As wide as the wider label, so it doesn't change width when flipped.
            let on = arm.value.get() >= 0.5;
            let width = pill_width(ui, &["Armed", "Arm"]);
            let response = button_pill(ui, if on { "Armed" } else { "Arm" }, on, width);
            if response.clicked() {
                crate::parameters::apply_user_edit(arm, if on { 0.0 } else { 1.0 });
            }
            response.on_hover_text(
                "Arm to record whatever's flowing through this chain slot the next time \
                 playback starts (or immediately, if it's already playing). Stays armed across \
                 multiple play/stop cycles — each one becomes its own take — until you disarm \
                 it.",
            );
        }
        let state = status.map(|s| s.state).unwrap_or(0);
        let recording_label = format!("{} Recording", icons::RECORD);
        let (label, color) = match state {
            2 => (recording_label.as_str(), colors.status_error),
            1 => ("Armed — waiting for playback", colors.playhead),
            _ => ("Idle", ui.visuals().weak_text_color()),
        };
        ui.colored_label(color, label);
    });
}

/// The live level meter, the frames captured and any dropped blocks.
fn draw_level_meter(
    ui: &mut egui::Ui,
    status: Option<crate::plugin_readouts::RecorderReadout>,
    colors: &theme::Palette,
) {
    // A live level meter, computed plugin-side.
    let peak = status.map(|s| s.peak_level).unwrap_or(0.0).clamp(0.0, 1.0);
    let (meter_rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 14.0), egui::Sense::hover());
    ui.painter()
        .rect_filled(meter_rect, 2.0, ui.visuals().extreme_bg_color);
    if peak > 0.0 {
        let fill_rect = egui::Rect::from_min_size(
            meter_rect.min,
            egui::vec2(meter_rect.width() * peak, meter_rect.height()),
        );
        let fill_color = if peak >= 0.98 {
            colors.status_error
        } else {
            colors.waveform_selected
        };
        ui.painter().rect_filled(fill_rect, 2.0, fill_color);
    }
    ui.painter().rect_stroke(
        meter_rect,
        2.0,
        egui::Stroke::new(1.0_f32, ui.visuals().widgets.noninteractive.bg_stroke.color),
    );

    if let Some(status) = status {
        if status.state == 2 {
            ui.label(format!(
                "{} frames captured this take",
                status.frames_captured
            ));
        }
        if status.overrun_count > 0 {
            // Per take, reset at the start of each.
            ui.colored_label(
                colors.status_error,
                format!(
                    "{} dropped block(s) this take — disk fell behind capture",
                    status.overrun_count
                ),
            );
        }
    }
}

/// What the take file records (the pass-through output is always stereo).
fn draw_input_mode(ui: &mut egui::Ui, slot: &Arc<effects::EffectSlot>) {
    if let Some(mode_control) = find_control(&slot.controls, "Input Mode") {
        ui.horizontal(|ui| {
            ui.label("Input Mode:");
            control_combo(
                ui,
                (Arc::as_ptr(slot), "input_mode"),
                mode_control,
                &INPUT_MODE_LABELS,
                None,
            );
        })
        .response
        .on_hover_text("What gets written to the take file — the output passed on to the rest of the chain is always the untouched stereo input, regardless of this setting.");
    }
}

/// A punch beat's drag value: quarter-beat steps, in beats.
fn beat_drag_value(drag: egui::DragValue<'_>) -> egui::DragValue<'_> {
    drag.speed(0.25).range(0.0..=100_000.0).suffix(" beat")
}

/// Punch In and Punch Out, each an enable and a beat.
fn draw_punch_rows(ui: &mut egui::Ui, slot: &effects::EffectSlot, playhead_beats: f32) {
    // Punch-in/out: two gates on top of arm+play, plain params.
    if let (Some(pin_en), Some(pin_beat), Some(pout_en), Some(pout_beat)) = (
        find_control(&slot.controls, "Punch In Enabled"),
        find_control(&slot.controls, "Punch In Beat"),
        find_control(&slot.controls, "Punch Out Enabled"),
        find_control(&slot.controls, "Punch Out Beat"),
    ) {
        ui.horizontal(|ui| {
            let width = pill_width(ui, &["Punch Out"]);
            toggle_pill(ui, pin_en, "Punch In", width);
            let on = pin_en.value.get() >= 0.5;
            control_drag_value(ui, pin_beat, on, beat_drag_value);
            if action_pill(ui, "Now", on)
                .on_hover_text("Set to the current playhead position")
                .clicked()
            {
                crate::parameters::apply_user_edit(pin_beat, playhead_beats);
            }
        })
        .response
        .on_hover_text(
            "Recording won't start before this song position, even while armed and playing.",
        );
        ui.horizontal(|ui| {
            let width = pill_width(ui, &["Punch Out"]);
            toggle_pill(ui, pout_en, "Punch Out", width);
            let on = pout_en.value.get() >= 0.5;
            control_drag_value(ui, pout_beat, on, beat_drag_value);
            if action_pill(ui, "Now", on)
                .on_hover_text("Set to the current playhead position")
                .clicked()
            {
                crate::parameters::apply_user_edit(pout_beat, playhead_beats);
            }
        })
        .response
        .on_hover_text("Recording ends at this song position, even if still armed and playing.");
    }
}

/// The retroactive Capture button.
fn draw_capture_button(
    ui: &mut egui::Ui,
    slot: &effects::EffectSlot,
    status: Option<crate::plugin_readouts::RecorderReadout>,
    action: &mut Option<crate::RecorderPanelAction>,
) {
    // "Capture": the plugin keeps a rolling pre-roll regardless of arm
    // state, so this grabs audio retroactively.
    let pre_roll_seconds = status.map(|s| s.pre_roll_seconds).unwrap_or(0.0);
    let label = format!("{} Capture last {pre_roll_seconds:.0}s", icons::RECORD);
    if action_pill(ui, &label, true).on_hover_text("Grab whatever's already flowed through this slot in the last several seconds, right now — no need to have armed beforehand.").clicked() {
        let ok = slot.with_clap_main_thread(|main| main.capture_now()).unwrap_or(false);
        if !ok {
            *action = Some(crate::RecorderPanelAction::ShowError("Can't capture right now — a normal take is already recording.".to_string()));
        }
    }
}

/// What the take view leaves for the rows below it.
struct TakeViewSummary {
    current_selection: (f32, f32),
    hitpoint_count: usize,
    has_undo: bool,
    is_dirty: bool,
}

/// The take view: the Waveform/Spectrogram tab strip, the zoomable plot with its
/// selection markers and hitpoint ticks, and the scrollbar row. `None`
/// when there is no take: the empty plot, same size.
fn draw_take_view(
    ui: &mut egui::Ui,
    slot: &Arc<effects::EffectSlot>,
    mut take: Option<&mut TakeView>,
    tempo_bpm: f32,
    meter: crate::time_signature::TimeSignature,
    colors: &theme::Palette,
) -> TakeViewSummary {
    let mut current_selection = (0.0, 1.0);
    let mut hitpoint_count = 0usize;
    let mut has_undo = false;
    let mut is_dirty = false;
    if let Some(tv) = take.as_deref_mut() {
        ui.horizontal(|ui| {
            let selected = match tv.view_mode {
                ViewMode::Waveform => 0,
                ViewMode::Spectrogram => 1,
            };
            if let Some(i) = tab_strip(
                ui,
                &["Waveform", "Spectrogram"],
                selected,
                TAB_STRIP_HEIGHT,
                None,
            )
            .clicked
            {
                tv.view_mode = [ViewMode::Waveform, ViewMode::Spectrogram][i];
            }
            let snap = "Snap to zero crossing";
            let width = pill_width(ui, &[snap]);
            if button_pill(ui, snap, tv.snap_to_zero_crossing, width).clicked() {
                tv.snap_to_zero_crossing = !tv.snap_to_zero_crossing;
            }
            if tv.dirty {
                ui.colored_label(colors.status_error, "(unsaved edits)");
            }
        });
    }

    let total = take.as_deref().map_or(0.0, |tv| tv.total_secs);
    let mut no_take_window = (0.0, 0.0);
    let (scroll, visible) = match take.as_deref_mut() {
        Some(tv) => (&mut tv.scroll_secs, &mut tv.visible_secs),
        None => (&mut no_take_window.0, &mut no_take_window.1),
    };
    let view = WaveView::begin(ui, ui.available_width(), total, scroll, visible);
    let plot_rect = view.rect;

    if let Some(tv) = take {
        let (scroll_secs, visible_secs, total_secs) =
            (view.scroll_secs, view.visible_secs, view.total_secs);

        if tv.peaks.is_empty() {
            view.empty_text(
                ui,
                if total_secs > 0.0 {
                    "Couldn't read this take back"
                } else {
                    "Nothing recorded yet this session"
                },
            );
        } else if tv.view_mode == ViewMode::Spectrogram {
            if tv.spectrogram.is_none() {
                tv.spectrogram = Some(compute_spectrogram(&tv.asset));
            }
            let visible_lo = (scroll_secs / total_secs.max(0.0001)).clamp(0.0, 1.0);
            let visible_hi =
                ((scroll_secs + visible_secs) / total_secs.max(0.0001)).clamp(0.0, 1.0);
            if let Some(spec) = &tv.spectrogram {
                draw_spectrogram(ui.painter(), plot_rect, spec, visible_lo, visible_hi);
            }
        } else {
            view.tempo_grid(ui, tempo_bpm, meter);
            // The whole take dimmed, the selection brighter on top.
            // Plain grey, not the plugin's accent, as in the
            // Sampler: `noninteractive.fg_stroke`, which the accent
            // takeover leaves alone (it repurposes `inactive`).
            waveform_peaks_ui(
                ui,
                plot_rect,
                &tv.peaks,
                ui.visuals()
                    .widgets
                    .noninteractive
                    .fg_stroke
                    .color
                    .gamma_multiply(0.45),
            );

            let (sel_start, sel_end) = tv.selection;
            let sel_vis_lo = view.visible_frac_of(sel_start.min(sel_end)).clamp(0.0, 1.0);
            let sel_vis_hi = view.visible_frac_of(sel_start.max(sel_end)).clamp(0.0, 1.0);
            if sel_vis_hi > sel_vis_lo {
                waveform_region_ui(
                    ui,
                    plot_rect,
                    sel_vis_lo,
                    sel_vis_hi,
                    colors.waveform_selected.gamma_multiply(0.25),
                );
                let sub_rect = egui::Rect::from_min_max(
                    egui::pos2(
                        plot_rect.left() + sel_vis_lo * plot_rect.width(),
                        plot_rect.top(),
                    ),
                    egui::pos2(
                        plot_rect.left() + sel_vis_hi * plot_rect.width(),
                        plot_rect.bottom(),
                    ),
                );
                let start_b =
                    ((sel_vis_lo * tv.peaks.len() as f32).floor() as usize).min(tv.peaks.len());
                let end_b = ((sel_vis_hi * tv.peaks.len() as f32).ceil() as usize)
                    .clamp(start_b, tv.peaks.len());
                waveform_peaks_ui(
                    ui,
                    sub_rect,
                    &tv.peaks[start_b..end_b],
                    ui.visuals().widgets.noninteractive.fg_stroke.color,
                );
            }

            // Hitpoint ticks, read-only, skipped when out of view.
            for &h in &tv.hitpoints {
                let vis = view.visible_frac_of(h);
                if WaveView::in_view(vis) {
                    let x = plot_rect.left() + vis.clamp(0.0, 1.0) * plot_rect.width();
                    ui.painter().line_segment(
                        [
                            egui::pos2(x, plot_rect.top()),
                            egui::pos2(x, plot_rect.bottom()),
                        ],
                        egui::Stroke::new(1.0_f32, colors.loop_point.gamma_multiply(0.8)),
                    );
                }
            }

            let new_start = view.marker(
                ui,
                egui::Id::new((Arc::as_ptr(slot), "sel_start")),
                sel_start,
                colors.playhead,
                "Selection start — drag to trim",
            );
            let new_end = view.marker(
                ui,
                egui::Id::new((Arc::as_ptr(slot), "sel_end")),
                sel_end,
                colors.waveform_selected,
                "Selection end — drag to trim",
            );
            if new_start.is_some() || new_end.is_some() {
                let mut new_sel = (new_start.unwrap_or(sel_start), new_end.unwrap_or(sel_end));
                if tv.snap_to_zero_crossing {
                    let total_frames = tv.asset.frame_count();
                    let snap_one = |frac: f32| -> f32 {
                        if total_frames == 0 {
                            return frac;
                        }
                        let frame = (frac as f64 * total_frames as f64).round() as usize;
                        let snapped = sample_asset::snap_to_zero_crossing(
                            &tv.asset,
                            0,
                            frame,
                            ZERO_CROSSING_SEARCH_RADIUS,
                        );
                        snapped as f32 / total_frames as f32
                    };
                    new_sel = (snap_one(new_sel.0), snap_one(new_sel.1));
                }
                tv.selection = new_sel;
            }
        }

        // The scrollbar row is always reserved.
        waveform_scrollbar(
            ui,
            ui.available_width(),
            (Arc::as_ptr(slot), "recorder_waveform_scrollbar"),
            tv.total_secs,
            tv.visible_secs,
            &mut tv.scroll_secs,
        );

        current_selection = tv.selection;
        hitpoint_count = tv.hitpoints.len();
        has_undo = !tv.undo_stack.is_empty();
        is_dirty = tv.dirty;
    } else {
        view.empty_text(ui, "Nothing recorded yet this session");
        waveform_scrollbar(
            ui,
            ui.available_width(),
            "recorder_no_take_scrollbar",
            0.0,
            0.0,
            &mut 0.0,
        );
    }
    TakeViewSummary {
        current_selection,
        hitpoint_count,
        has_undo,
        is_dirty,
    }
}

/// The region-edit toolbar: destructive edits with a linear undo stack,
/// Gain (its dB value kept in egui memory), Undo, Save and Revert.
#[allow(clippy::too_many_arguments)]
fn draw_edit_toolbar(
    ui: &mut egui::Ui,
    slot: &Arc<effects::EffectSlot>,
    take: &mut Option<TakeView>,
    last_take: Option<&PathBuf>,
    has_narrowed_selection: bool,
    has_undo: bool,
    is_dirty: bool,
    action: &mut Option<crate::RecorderPanelAction>,
) {
    // Region-edit toolbar: destructive edits with a linear undo
    // stack; "Gain" keeps its dB value in egui memory.
    ui.horizontal(|ui| {
        ui.label("Edit selection:");
        let mut do_op: Option<EditOp> = None;
        if action_pill(ui, "Trim", has_narrowed_selection)
            .on_hover_text("Keep only the selection, discard the rest.")
            .clicked()
        {
            do_op = Some(EditOp::Trim);
        }
        if action_pill(ui, "Delete", has_narrowed_selection)
            .on_hover_text("Remove the selection, splicing the remainder together.")
            .clicked()
        {
            do_op = Some(EditOp::Delete);
        }
        if action_pill(ui, "Silence", has_narrowed_selection).clicked() {
            do_op = Some(EditOp::Silence);
        }
        if action_pill(ui, "Fade In", has_narrowed_selection).clicked() {
            do_op = Some(EditOp::FadeIn);
        }
        if action_pill(ui, "Fade Out", has_narrowed_selection).clicked() {
            do_op = Some(EditOp::FadeOut);
        }
        if action_pill(ui, "Reverse", has_narrowed_selection).clicked() {
            do_op = Some(EditOp::Reverse);
        }
        if let Some(op) = do_op {
            if let Some(tv) = take.as_mut() {
                apply_edit(tv, op);
            }
        }
    });
    ui.horizontal(|ui| {
        let gain_id = egui::Id::new((Arc::as_ptr(slot), "recorder_gain_db"));
        let mut gain_db = ui.data(|d| d.get_temp::<f32>(gain_id)).unwrap_or(0.0);
        widget_state_scope(ui, WidgetState::active_if(has_narrowed_selection), |ui| {
            ui.add(egui::DragValue::new(&mut gain_db).speed(0.5).suffix(" dB"))
        });
        ui.data_mut(|d| d.insert_temp(gain_id, gain_db));
        if action_pill(ui, "Apply Gain", has_narrowed_selection).clicked() {
            if let Some(tv) = take.as_mut() {
                apply_edit(tv, EditOp::Gain(gain_db));
            }
        }
        if action_pill(ui, "Undo", has_undo).clicked() {
            if let Some(tv) = take.as_mut() {
                undo(tv);
            }
        }
        if action_pill(ui, "Save Edited Take", is_dirty).clicked() {
            if let Some(tv) = take.as_mut() {
                if let Err(e) = save_take(tv) {
                    *action = Some(crate::RecorderPanelAction::ShowError(e));
                }
            }
        }
        if action_pill(ui, "Revert", is_dirty || has_undo)
            .on_hover_text("Discard all in-memory edits, reloading the take fresh from disk.")
            .clicked()
        {
            if let Some(path) = last_take {
                *take = None;
                ensure_take_view(take, path);
            }
        }
    });
}

/// Hitpoint detection and slicing at the hitpoints.
fn draw_hitpoint_row(
    ui: &mut egui::Ui,
    slot: &Arc<effects::EffectSlot>,
    take: &mut Option<TakeView>,
    has_take: bool,
    hitpoint_count: &mut usize,
    output_dir: &Path,
    action: &mut Option<crate::RecorderPanelAction>,
) {
    // Hitpoint detection + auto-slicing.
    ui.horizontal(|ui| {
        let thresh_id = egui::Id::new((Arc::as_ptr(slot), "recorder_hitpoint_thresh"));
        let mut threshold = ui.data(|d| d.get_temp::<f32>(thresh_id)).unwrap_or(12.0);
        ui.label("Hitpoint sensitivity:");
        ui.add(
            egui::Slider::new(&mut threshold, 3.0..=30.0)
                .suffix(" dB")
                .text(""),
        );
        ui.data_mut(|d| d.insert_temp(thresh_id, threshold));
        if action_pill(ui, "Detect Hitpoints", has_take)
            .on_hover_text("Find transients (attack onsets) in the take, marked on the waveform.")
            .clicked()
        {
            if let Some(tv) = take.as_mut() {
                tv.hitpoint_threshold_db = threshold;
                tv.hitpoints = detect_hitpoints(&tv.asset, threshold);
                *hitpoint_count = tv.hitpoints.len();
            }
        }
        ui.label(format!("{} found", *hitpoint_count));
        if action_pill(ui, "Slice at Hitpoints", *hitpoint_count > 0)
            .on_hover_text("Add every inter-hitpoint span to the sample library as its own slice.")
            .clicked()
        {
            let guard = &mut *take;
            if let Some(tv) = guard.as_mut() {
                *action = Some(
                    match ensure_saved(tv).and_then(|_| slice_at_hitpoints(tv, output_dir)) {
                        Ok(paths) => crate::RecorderPanelAction::SliceToLibrary(paths),
                        Err(e) => crate::RecorderPanelAction::ShowError(e),
                    },
                );
            }
        }
    });
}

/// "Send to library": the whole take or the selection.
fn draw_send_to_library(
    ui: &mut egui::Ui,
    take: &mut Option<TakeView>,
    last_take: Option<&PathBuf>,
    has_narrowed_selection: bool,
    current_selection: (f32, f32),
    output_dir: &Path,
    action: &mut Option<crate::RecorderPanelAction>,
) {
    let has_take = last_take.is_some();
    ui.horizontal(|ui| {
        ui.label("Send to library:");
        if action_pill(ui, "Sample", has_take).on_hover_text("Add the whole last take to the sample library.").clicked() {
            if let Some(path) = last_take {
                let guard = &mut *take;
                let result = guard.as_mut().map(ensure_saved).unwrap_or(Ok(()));
                *action = Some(match result {
                    Ok(()) => crate::RecorderPanelAction::AddToLibrary(path.clone()),
                    Err(e) => crate::RecorderPanelAction::ShowError(e),
                });
            }
        }
        if action_pill(ui, "Selection", has_narrowed_selection).on_hover_text("Trim to the selected region (drag the markers above) and add just that part to the sample library.").clicked() {
            let guard = &mut *take;
            if let Some(tv) = guard.as_mut() {
                *action = Some(match export_selection(&tv.asset, current_selection, output_dir, "Recording selection") {
                    Ok(new_path) => crate::RecorderPanelAction::AddToLibrary(new_path),
                    Err(e) => crate::RecorderPanelAction::ShowError(e),
                });
            }
        }
    });
}

/// The "Load ... onto a Sample track" button.
fn draw_load_into_cursor(
    ui: &mut egui::Ui,
    take: &mut Option<TakeView>,
    has_take: bool,
    has_narrowed_selection: bool,
    current_selection: (f32, f32),
    output_dir: &Path,
    action: &mut Option<crate::RecorderPanelAction>,
) {
    // Not a real drag-and-drop: a drag can't cross from this OS
    // window into another, so this loads the clip into the cursor
    // (`loaded_clip`) for a click on a Sample track's lane.
    if has_take {
        let label = if has_narrowed_selection {
            "Load selection onto a Sample track"
        } else {
            "Load take onto a Sample track"
        };
        if action_pill(ui, label, true).on_hover_text("Loads it into the cursor — click any Sample track's lane afterward to place it there (and add it to the sample library).").clicked() {
            let guard = &mut *take;
            if let Some(tv) = guard.as_mut() {
                let result = if has_narrowed_selection { export_selection(&tv.asset, current_selection, output_dir, "Recording selection") } else { ensure_saved(tv).map(|_| tv.path.clone()) };
                *action = Some(match result {
                    Ok(path) => crate::RecorderPanelAction::LoadIntoCursor(path),
                    Err(e) => crate::RecorderPanelAction::ShowError(e),
                });
            }
        }
    }
}

/// The rows under the take view act on the take through `draw_panel`'s
/// own `TAKE_VIEW` guard; re-locking it there deadlocked on the first
/// click.
#[cfg(test)]
mod take_toolbar_tests {
    use super::*;

    fn text_rect(shapes: &[egui::epaint::ClippedShape], wanted: &str) -> Option<egui::Rect> {
        fn walk(shape: &egui::Shape, wanted: &str, out: &mut Option<egui::Rect>) {
            match shape {
                egui::Shape::Text(t) if t.galley.text() == wanted => {
                    *out = Some(t.galley.rect.translate(t.pos.to_vec2()));
                }
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, wanted, out)),
                _ => {}
            }
        }
        let mut out = None;
        shapes.iter().for_each(|c| walk(&c.shape, wanted, &mut out));
        out
    }

    fn frame(
        ctx: &egui::Context,
        slot: &Arc<effects::EffectSlot>,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 1400.0),
            )),
            events,
            ..Default::default()
        };
        ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                draw_panel(
                    ui,
                    slot,
                    None,
                    120.0,
                    crate::time_signature::TimeSignature::COMMON,
                    0.0,
                    false,
                );
            });
        })
    }

    #[test]
    fn undo_in_the_take_toolbar_completes_and_undoes() {
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let wav = std::env::temp_dir().join(format!(
                "slimphonic_take_toolbar_{}.wav",
                std::process::id()
            ));
            let samples: Vec<f32> = (0..4800).map(|i| (i as f32 * 0.01).sin() * 0.5).collect();
            wav_writer::write_wav_f32(&wav, 2, 48_000, &samples).unwrap();
            {
                let mut take = TAKE_VIEW.lock_ignore_poison();
                *take = None;
                ensure_take_view(&mut take, &wav);
                apply_edit(take.as_mut().unwrap(), EditOp::Reverse);
                assert_eq!(take.as_ref().unwrap().undo_stack.len(), 1);
            }
            let slot = super::super::panel_probe::probe_effect_slot("Recorder", Vec::new());
            let ctx = crate::fonts::context();
            let shapes = frame(&ctx, &slot, Vec::new()).shapes;
            let undo = text_rect(&shapes, "Undo")
                .expect("the Undo button is drawn")
                .center();
            frame(
                &ctx,
                &slot,
                vec![
                    egui::Event::PointerMoved(undo),
                    egui::Event::PointerButton {
                        pos: undo,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
            frame(
                &ctx,
                &slot,
                vec![egui::Event::PointerButton {
                    pos: undo,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
            let undone = TAKE_VIEW
                .lock_ignore_poison()
                .as_ref()
                .is_some_and(|tv| tv.undo_stack.is_empty());
            *TAKE_VIEW.lock_ignore_poison() = None;
            std::fs::remove_file(&wav).ok();
            let _ = done_tx.send(undone);
        });
        let undone = done_rx
            .recv_timeout(std::time::Duration::from_secs(20))
            .expect("clicking Undo must not hang the panel (TAKE_VIEW re-locked while held)");
        assert!(undone, "the click undid the edit");
    }
}

#[cfg(test)]
mod pill_tests {
    use super::*;

    fn punch_slot() -> Arc<effects::EffectSlot> {
        super::super::panel_probe::probe_effect_slot(
            "Recorder",
            super::super::panel_probe::probe_controls_from([
                ("Arm", 0.0, 1.0, 0.0),
                ("Input Mode", 0.0, 3.0, 0.0),
                ("Punch In Enabled", 0.0, 1.0, 0.0),
                ("Punch In Beat", 0.0, 100_000.0, 0.0),
                ("Punch Out Enabled", 0.0, 1.0, 0.0),
                ("Punch Out Beat", 0.0, 100_000.0, 0.0),
            ]),
        )
    }

    fn draw(ui: &mut egui::Ui, slot: &Arc<effects::EffectSlot>) {
        let meter = crate::time_signature::TimeSignature::COMMON;
        draw_panel(ui, slot, None, 120.0, meter, 8.0, false);
    }

    /// Arm, Punch In, Punch Out, both Nows and Capture are standard
    /// borderless pills.
    #[test]
    fn every_pill_is_borderless() {
        let slot = punch_slot();
        super::super::panel_probe::assert_pills_are_borderless(6, |ui| draw(ui, &slot));
    }

    /// Punch In's "Now" is inactive while Punch In is off: a click sets
    /// nothing; with Punch In on it sets the beat to the playhead.
    #[test]
    fn now_is_inactive_while_its_punch_is_off() {
        for enabled in [false, true] {
            let slot = punch_slot();
            let pin = find_control(&slot.controls, "Punch In Enabled").unwrap();
            pin.value.set(if enabled { 1.0 } else { 0.0 });
            let ctx = crate::fonts::context();
            let frame = |events: Vec<egui::Event>| {
                ctx.run(
                    egui::RawInput {
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| draw(ui, &slot));
                    },
                )
            };
            let out = frame(Vec::new());
            // The first "Now" drawn is Punch In's.
            let mut now = None;
            for s in &out.shapes {
                super::super::panel_probe::walk(&s.shape, &mut |shape| {
                    if let egui::Shape::Text(t) = shape {
                        if t.galley.text() == "Now" && now.is_none() {
                            now = Some(t.visual_bounding_rect().center());
                        }
                    }
                });
            }
            let at = now.expect("Punch In's Now");
            let button = |pressed| egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(vec![egui::Event::PointerMoved(at)]);
            frame(vec![button(true)]);
            frame(vec![button(false)]);
            let beat = find_control(&slot.controls, "Punch In Beat").unwrap();
            let expected = if enabled { 8.0 } else { 0.0 };
            assert_eq!(beat.value.get(), expected, "Punch In on: {enabled}");
        }
    }
}
