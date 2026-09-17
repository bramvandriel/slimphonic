//! The bundled Recorder's own dedicated editor panel — reached via
//! `effects_ui::draw_effect_editor_window`'s plugin-id dispatch, the
//! same pattern the Parametric EQ uses. Laid out in the same spirit as
//! `ui/sampler_ui.rs` (a state/controls row up top, a waveform view
//! below) and built from the same shared pieces wherever they fit:
//! `ui/widgets.rs`'s `waveform_frame_ui`/`waveform_peaks_ui`/
//! `waveform_region_ui`/`waveform_marker_ui`/`draw_tempo_grid`/
//! `whole_frac_to_visible_frac`/`visible_frac_to_whole_frac`/
//! `heat_color`, `ui/timeline.rs`'s zoom/pan/scrollbar trio, and —
//! since a finished take is exactly what `plans/G.BetterSampler.md`
//! section 8 always said it should be — a real `sample_asset::
//! SampleAsset` for the take itself, which is what makes reusing
//! `sample_asset::snap_to_zero_crossing` for the selection markers a
//! plain function call instead of a reimplementation.
//!
//! The waveform section (label, plot, scrollbar row) is drawn at the
//! same fixed height whether or not a take exists yet — an empty frame
//! with a "Nothing recorded yet" placeholder before the first take,
//! never a layout that only grows into existence once one is captured.
//!
//! Everything past "load a take" (region edits, hitpoint slicing,
//! spectrogram) works against an in-memory, destructively-editable copy
//! of the take (`TakeView::asset` + `undo_stack`) — deliberately *not*
//! folded into `SampleEdits`'s own non-destructive, read-time-applied
//! model (`crates/sample_asset`'s own doc comment on why: a Recorder
//! take is a one-shot cleanup job, never played back live through a
//! voice while being edited, so a plain destructive edit plus a linear
//! undo stack is simpler and just as correct — and sidesteps the much
//! harder problem a non-destructive *length-changing* op list would
//! raise). Edits stay in memory until "Save Edited Take" writes them
//! back to the take's own file; every export action (Send to Library,
//! Load onto a Sample track, Slice at Hitpoints) saves first if dirty,
//! so the library never sees a stale on-disk copy.
//!
//! "Send to library", "load onto a Sample track", and "slice at
//! hitpoints" all resolve to a `crate::RecorderPanelAction` handed back
//! up to `main.rs` — this panel is reached through a chain of `&self`/
//! free functions with no `&mut SlimphonyApp` of its own, so it can't
//! register a library entry or load the cursor directly; see that
//! enum's own doc comment (including why this reuses "load into the
//! cursor" rather than a real cross-window drag).

use crate::lock::LockIgnorePoison;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use eframe::egui;

use super::timeline::{apply_span_pan_gesture, apply_span_zoom_gesture, draw_span_scrollbar};
use super::widgets::{
    compute_waveform_peaks_with, draw_tempo_grid, heat_color, visible_frac_to_whole_frac,
    waveform_frame_ui, waveform_marker_ui, waveform_peaks_ui, waveform_region_ui,
    whole_frac_to_visible_frac,
};
use crate::{effects, theme};

const INPUT_MODE_LABELS: [&str; 4] = ["Stereo", "Mono (Sum)", "Mono (Left)", "Mono (Right)"];
const WAVEFORM_HEIGHT: f32 = 110.0;
const WAVEFORM_BUCKET_COUNT: usize = 512;
/// Same reasoning as `ui/sampler_ui.rs::WAVEFORM_MIN_VISIBLE_SECS` —
/// small enough to zoom into individual ripples, not so small any
/// downstream division collapses to zero.
const WAVEFORM_MIN_VISIBLE_SECS: f32 = 0.01;
const WAVEFORM_SCROLLBAR_HEIGHT: f32 = 10.0;
/// How far a selection's edges must sit from the full `(0.0, 1.0)`
/// range before "Selection" stops meaning the same thing as "Sample" —
/// below this, sending it separately would just create a duplicate
/// file with identical content, so the button stays disabled instead.
const FULL_RANGE_EPS: f32 = 0.001;
/// Same value `ui/sampler_ui.rs::ZERO_CROSSING_SEARCH_RADIUS` uses for
/// its own loop markers — how far outward (in frames) to search for a
/// zero crossing near a dragged marker.
const ZERO_CROSSING_SEARCH_RADIUS: usize = 2000;
/// Bounded linear undo — enough for a real cleanup session without
/// letting a long recording's own edit history grow unbounded (each
/// entry is a full copy of the take's interleaved data).
const MAX_UNDO_STATES: usize = 20;
/// Onset-detector frame size, in samples per channel — small enough to
/// localize a transient to within ~10ms at typical rates, large enough
/// that RMS-per-frame is a meaningful energy estimate rather than noise.
const HITPOINT_FRAME: usize = 512;
/// Minimum spacing between two accepted hitpoints, in multiples of
/// `HITPOINT_FRAME` — the debounce that keeps one transient's own
/// attack from registering as a cluster of markers.
const HITPOINT_MIN_SPACING_FRAMES: usize = 4;
const SPECTROGRAM_FFT_SIZE: usize = 1024;
/// Fixed column count for the static spectrogram, independent of zoom —
/// computed once per take (cheap: `SPECTROGRAM_COLUMNS` FFTs of size
/// `SPECTROGRAM_FFT_SIZE`, not per-frame), then the currently visible
/// zoom window just crops/re-tiles into whichever columns fall inside
/// it, the same "compute once, crop for display" idea `ui/sampler_
/// ui.rs::WAVEFORM_PEAK_POINTS` uses for its own overview peaks.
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

/// A decoded take's waveform preview, its own zoom/pan/selection state,
/// and its in-memory editable copy — the Recorder panel's equivalent of
/// `ui/sampler_ui.rs`'s `WaveformCache`, built around a real
/// `sample_asset::SampleAsset` instead of a bare sample buffer
/// specifically so zero-crossing snapping is a direct function call,
/// not a reimplementation. Peaks are re-bucketed over just the
/// *currently visible* zoom window on any scroll/zoom change, same as
/// `WaveformCache::raw_peaks`.
struct TakeView {
    path: PathBuf,
    /// Decoded at its *native* sample rate (`crate::audio::decode_audio_
    /// file`, no resampling) — an edit-and-save round trip should never
    /// silently change the take's own sample rate.
    asset: sample_asset::SampleAsset,
    total_secs: f32,
    peaks: Vec<(f32, f32)>,
    /// `(scroll_secs, visible_secs)` the peaks above were last bucketed
    /// for — recomputed whenever either changes.
    applied_view: Option<(f32, f32)>,
    scroll_secs: f32,
    visible_secs: f32,
    /// Trim markers, normalized `0.0..=1.0` across the *whole* take.
    /// Defaults to the full take, so "Selection" starts out meaning the
    /// same thing as "Sample" until narrowed. Reset to full range
    /// whenever an edit changes the take's own length (trim/delete) —
    /// a fraction computed against the *old* length has no meaning
    /// against the new one.
    selection: (f32, f32),
    snap_to_zero_crossing: bool,
    /// Snapshots of `asset`'s raw data from before each destructive
    /// edit, oldest first, capped at `MAX_UNDO_STATES`.
    undo_stack: Vec<Vec<f32>>,
    /// Whether `asset` has edits not yet written back to `path` — every
    /// export action saves first if this is set, so the library never
    /// sees a stale on-disk copy of what's on screen.
    dirty: bool,
    /// Normalized `0.0..=1.0` positions across the whole take, sorted —
    /// cleared whenever an edit changes the take's own length, same
    /// reasoning as `selection`.
    hitpoints: Vec<f32>,
    hitpoint_threshold_db: f32,
    view_mode: ViewMode,
    /// `[column][bin]`, in dB — computed once per take (or on-demand
    /// after an edit invalidates it), not per frame; `None` until first
    /// needed.
    spectrogram: Option<Vec<Vec<f32>>>,
}

/// One global cache, not per-slot — a first-pass simplification (see
/// `RecorderPanelAction`'s own doc comment on this panel's general
/// `&mut self`-less constraints): two Recorder panels open at once
/// would fight over the same zoom/selection/edit state. Acceptable for
/// now; promoting this to a per-slot field on `Track` if that ever
/// matters is a mechanical follow-up, not a design change.
static TAKE_VIEW: Mutex<Option<TakeView>> = Mutex::new(None);

fn marker_visible(visible_frac: f32) -> bool {
    (-0.02..=1.02).contains(&visible_frac)
}

/// (Re)decodes `path` into `view` if it names a different take than
/// whatever's cached (discarding any in-memory edits — a path change
/// only ever happens when the plugin reports a genuinely different
/// take), then re-buckets `peaks` over the current visible window if
/// the view has changed since the last bucketing. Mirrors `ui/sampler_
/// ui.rs::ensure_waveform_cache`'s exact shape.
fn ensure_take_view(view: &mut Option<TakeView>, path: &Path) {
    if view.as_ref().map(|v| v.path.as_path()) != Some(path) {
        let (samples, sample_rate) =
            crate::audio::decode_audio_file(path).unwrap_or((Vec::new(), 48_000));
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

/// Frame range `tv.selection` currently covers, clamped to the asset's
/// real bounds — the common starting point for every region edit and
/// export below.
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

/// Rebuilds `tv.asset` from `new_data`, then resets every cache that's
/// now stale — peaks always (a fresh bucketing at the current view),
/// the spectrogram always (its content just changed), and selection/
/// hitpoints only if the edit changed the take's own frame count (a
/// normalized fraction computed against the *old* length means nothing
/// against a new one; an in-place edit like Gain or Silence leaves
/// both perfectly valid).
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
        // Not `replace_data` (which would push nothing, but also treats
        // "did the length change" as unknown) — an undo can cross a
        // length-changing edit either direction, so always reset
        // selection/hitpoints for safety rather than trying to guess.
        replace_data(tv, prev, true);
    }
}

/// Writes `tv.asset`'s current data back to `tv.path`, clearing `dirty`
/// — called explicitly by "Save Edited Take", and implicitly by
/// `ensure_saved` before any action that exports the take.
fn save_take(tv: &mut TakeView) -> Result<(), String> {
    crate::audio::write_wav_stereo_f32(&tv.path, tv.asset.sample_rate, tv.asset.raw_data())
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

/// Writes `[selection.0, selection.1)` of `asset` out to a fresh,
/// uniquely-named file under `out_dir` — shared by the "Selection"
/// library button, "Load selection onto a Sample track", and "Slice at
/// Hitpoints" (called once per inter-hitpoint span).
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
    crate::audio::write_wav_stereo_f32(
        &out_path,
        asset.sample_rate,
        &raw[start * channels..end * channels],
    )
    .map_err(|e| format!("Couldn't write {}: {e}", out_path.display()))?;
    Ok(out_path)
}

/// A simple energy-based onset detector (`plans/I.RecorderAndWaveEditor.
/// md` decision 4): per fixed-size frame, mono-summed RMS in dB; a
/// hitpoint is wherever that jumps by more than `threshold_db` from the
/// previous frame, gated by a minimum-spacing debounce so one
/// transient's own attack doesn't register as a cluster of markers.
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

/// Trims out every inter-hitpoint span (`[0, h0)`, `[h0, h1)`, ...,
/// `[hn, 1.0]`) as its own file — "treat each marker pair as one
/// playable slice," the plan's own framing for auto-slicing.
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

/// Mono-summed STFT magnitude across the *whole* take, at a fixed
/// `SPECTROGRAM_COLUMNS` resolution independent of zoom — see this
/// module's own `SPECTROGRAM_COLUMNS` doc comment for why a fixed
/// resolution computed once, not recomputed per zoom level.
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

/// Draws whichever of `columns`' own span falls within the current zoom
/// window (`visible_lo..visible_hi`, both `0.0..=1.0` fractions of the
/// whole take) stretched across `rect` — the same "compute once, crop
/// for display" idea the waveform peaks already use, just for a 2D grid
/// instead of a 1D min/max trace. Reuses `heat_color`, the exact
/// colormap the Parametric EQ's own live heatmap uses.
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

fn find_control<'a>(
    slot: &'a effects::EffectSlot,
    name: &str,
) -> Option<&'a effects::EffectControl> {
    slot.controls.iter().find(|c| c.name == name)
}

pub(crate) fn draw_panel(
    ui: &mut egui::Ui,
    slot: &Arc<effects::EffectSlot>,
    project_dir: Option<&Path>,
    tempo_bpm: f32,
    beats_per_bar: u32,
    playhead_beats: f32,
    _is_playing: bool,
) -> Option<crate::RecorderPanelAction> {
    // A CLAP effect has no notion of "the project folder" on its own —
    // tell the plugin where to write once a project directory is
    // available. Falls back to the plugin's own system-temp-directory
    // default when no project has been saved yet — the exact same
    // fallback used below for exported selections/slices, so everything
    // this panel writes lands in the same place.
    let output_dir = match project_dir {
        Some(dir) => dir.join("samples"),
        None => std::env::temp_dir().join("slimphony_recordings"),
    };
    // `try_`: a frame where the audio thread holds the plugin just
    // re-sends the (unchanged) directory next frame.
    let _ = slot.try_with_clap_effect_mut(|effect| effect.set_recorder_output_dir(&output_dir));

    let status = slot.readouts.recorder();
    let colors = theme::palette();
    let mut action = None;

    egui::ScrollArea::vertical().show(ui, |ui| {
        ui.horizontal(|ui| {
            if let Some(arm) = find_control(slot, "Arm") {
                let armed = arm.value.get() >= 0.5;
                let button = egui::Button::new(if armed { "Armed" } else { "Arm" }).fill(if armed { ui.visuals().selection.bg_fill } else { ui.visuals().widgets.inactive.bg_fill });
                if ui
                    .add(button)
                    .on_hover_text(
                        "Arm to record whatever's flowing through this chain slot the next time playback starts (or immediately, if it's already playing). Stays armed across multiple play/stop cycles — each one becomes its own take — until you disarm it.",
                    )
                    .clicked()
                {
                    arm.value.set(if armed { 0.0 } else { 1.0 });
                }
            }
            let state = status.map(|s| s.state).unwrap_or(0);
            let (label, color) = match state {
                2 => ("● Recording", colors.status_error),
                1 => ("Armed — waiting for playback", colors.playhead),
                _ => ("Idle", ui.visuals().weak_text_color()),
            };
            ui.colored_label(color, label);
        });

        ui.separator();

        // Live level meter — a plain horizontal fill, same "instant
        // attack, timed release" ballistics idea every other meter in
        // this app uses, computed plugin-side since it has to run on
        // the audio thread regardless of whether this panel is open.
        let peak = status.map(|s| s.peak_level).unwrap_or(0.0).clamp(0.0, 1.0);
        let (meter_rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 14.0), egui::Sense::hover());
        ui.painter().rect_filled(meter_rect, 2.0, ui.visuals().extreme_bg_color);
        if peak > 0.0 {
            let fill_rect = egui::Rect::from_min_size(meter_rect.min, egui::vec2(meter_rect.width() * peak, meter_rect.height()));
            let fill_color = if peak >= 0.98 { colors.status_error } else { colors.waveform_selected };
            ui.painter().rect_filled(fill_rect, 2.0, fill_color);
        }
        ui.painter().rect_stroke(meter_rect, 2.0, egui::Stroke::new(1.0_f32, ui.visuals().widgets.noninteractive.bg_stroke.color));

        if let Some(status) = status {
            if status.state == 2 {
                ui.label(format!("{} frames captured this take", status.frames_captured));
            }
            if status.overrun_count > 0 {
                // Per-take, not lifetime-of-the-plugin — reset at the
                // start of every take, so a stale hiccup from an
                // earlier take can't sit here warning forever.
                ui.colored_label(colors.status_error, format!("{} dropped block(s) this take — disk fell behind capture", status.overrun_count));
            }
        }

        ui.separator();

        if let Some(mode_control) = find_control(slot, "Input Mode") {
            ui.horizontal(|ui| {
                ui.label("Input Mode:");
                let mut current = mode_control.value.get().round() as usize;
                egui::ComboBox::from_id_salt((Arc::as_ptr(slot), "input_mode"))
                    .selected_text(INPUT_MODE_LABELS.get(current).copied().unwrap_or("?"))
                    .show_ui(ui, |ui| {
                        for (i, label) in INPUT_MODE_LABELS.iter().enumerate() {
                            if ui.selectable_value(&mut current, i, *label).changed() {
                                mode_control.value.set(i as f32);
                            }
                        }
                    });
            })
            .response
            .on_hover_text("What gets written to the take file — the output passed on to the rest of the chain is always the untouched stereo input, regardless of this setting.");
        }

        ui.separator();

        // Punch-in/out (`plans/I.RecorderAndWaveEditor.md` decision 8):
        // two independent gates on top of arm+play, each just an
        // ordinary pair of `clap.params` this plugin already exposes
        // generically — no custom extension needed, unlike Arm state/
        // the level meter/the finished-take path, which have no meaning
        // as a "what's it configured to do" param.
        if let (Some(pin_en), Some(pin_beat), Some(pout_en), Some(pout_beat)) =
            (find_control(slot, "Punch In Enabled"), find_control(slot, "Punch In Beat"), find_control(slot, "Punch Out Enabled"), find_control(slot, "Punch Out Beat"))
        {
            ui.horizontal(|ui| {
                let mut on = pin_en.value.get() >= 0.5;
                if ui.checkbox(&mut on, "Punch In").changed() {
                    pin_en.value.set(if on { 1.0 } else { 0.0 });
                }
                let mut beat = pin_beat.value.get();
                if ui.add_enabled(on, egui::DragValue::new(&mut beat).speed(0.25).range(0.0..=100_000.0).suffix(" beat")).changed() {
                    pin_beat.value.set(beat);
                }
                if ui.add_enabled(on, egui::Button::new("Now")).on_hover_text("Set to the current playhead position").clicked() {
                    pin_beat.value.set(playhead_beats);
                }
            })
            .response
            .on_hover_text("Recording won't start before this song position, even while armed and playing.");
            ui.horizontal(|ui| {
                let mut on = pout_en.value.get() >= 0.5;
                if ui.checkbox(&mut on, "Punch Out").changed() {
                    pout_en.value.set(if on { 1.0 } else { 0.0 });
                }
                let mut beat = pout_beat.value.get();
                if ui.add_enabled(on, egui::DragValue::new(&mut beat).speed(0.25).range(0.0..=100_000.0).suffix(" beat")).changed() {
                    pout_beat.value.set(beat);
                }
                if ui.add_enabled(on, egui::Button::new("Now")).on_hover_text("Set to the current playhead position").clicked() {
                    pout_beat.value.set(playhead_beats);
                }
            })
            .response
            .on_hover_text("Recording ends at this song position, even if still armed and playing.");
        }

        // "Capture" (`plans/I.RecorderAndWaveEditor.md` decision 3) —
        // Ableton's "Capture MIDI," applied to audio: the plugin always
        // keeps a rolling pre-roll buffer regardless of arm state, so
        // this can grab something retroactively even if arming never
        // happened.
        let pre_roll_seconds = status.map(|s| s.pre_roll_seconds).unwrap_or(0.0);
        if ui.button(format!("⏺ Capture last {pre_roll_seconds:.0}s")).on_hover_text("Grab whatever's already flowed through this slot in the last several seconds, right now — no need to have armed beforehand.").clicked() {
            let ok = slot.with_clap_effect_mut(|effect| effect.capture_now()).unwrap_or(false);
            if !ok {
                action = Some(crate::RecorderPanelAction::ShowError("Can't capture right now — a normal take is already recording.".to_string()));
            }
        }

        ui.separator();

        // The waveform/spectrogram section always occupies the same
        // vertical space, take or no take — an empty frame with a
        // placeholder before the first recording, not a panel that only
        // grows into this shape once something's been captured.
        let last_take = slot.try_with_clap_effect_mut(|effect| effect.recorder_last_take_path()).flatten();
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

        let mut current_selection = (0.0, 1.0);
        let mut hitpoint_count = 0usize;
        let mut has_undo = false;
        let mut is_dirty = false;
        {
            let mut guard = TAKE_VIEW.lock_ignore_poison();
            if let Some(path) = &last_take {
                ensure_take_view(&mut guard, path);
            }

            if let Some(tv) = guard.as_mut() {
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut tv.view_mode, ViewMode::Waveform, "Waveform");
                    ui.selectable_value(&mut tv.view_mode, ViewMode::Spectrogram, "Spectrogram");
                    ui.checkbox(&mut tv.snap_to_zero_crossing, "Snap to zero crossing");
                    if tv.dirty {
                        ui.colored_label(colors.status_error, "(unsaved edits)");
                    }
                });
            }

            let frame_response = waveform_frame_ui(ui, WAVEFORM_HEIGHT);
            let plot_rect = frame_response.rect;

            if let Some(tv) = guard.as_mut() {
                if tv.total_secs > 0.0 {
                    apply_span_zoom_gesture(ui.ctx(), plot_rect, tv.total_secs, WAVEFORM_MIN_VISIBLE_SECS, &mut tv.visible_secs, &mut tv.scroll_secs);
                    apply_span_pan_gesture(ui.ctx(), plot_rect, tv.total_secs, tv.visible_secs, &mut tv.scroll_secs);
                }
                let (scroll_secs, visible_secs, total_secs) = (tv.scroll_secs, tv.visible_secs, tv.total_secs);

                if tv.peaks.is_empty() {
                    let msg = if total_secs > 0.0 { "Couldn't read this take back" } else { "Nothing recorded yet this session" };
                    ui.painter().text(plot_rect.center(), egui::Align2::CENTER_CENTER, msg, egui::FontId::default(), ui.visuals().weak_text_color());
                } else if tv.view_mode == ViewMode::Spectrogram {
                    if tv.spectrogram.is_none() {
                        tv.spectrogram = Some(compute_spectrogram(&tv.asset));
                    }
                    let visible_lo = (scroll_secs / total_secs.max(0.0001)).clamp(0.0, 1.0);
                    let visible_hi = ((scroll_secs + visible_secs) / total_secs.max(0.0001)).clamp(0.0, 1.0);
                    if let Some(spec) = &tv.spectrogram {
                        draw_spectrogram(ui.painter(), plot_rect, spec, visible_lo, visible_hi);
                    }
                } else {
                    // Tempo/bar grid behind everything, computed fresh
                    // from the live project tempo every frame — same
                    // shared helper (and the same "never cached"
                    // reason) as the Sampler's own waveform view.
                    draw_tempo_grid(ui, plot_rect, tempo_bpm, beats_per_bar, scroll_secs, visible_secs);
                    // The whole take, dimmed — then the current
                    // selection drawn brighter on top of just its own
                    // span, the same layered "dim background, bright
                    // foreground" trace idea the Sampler's raw/edited
                    // pair uses, just keyed off "selected or not" here.
                    waveform_peaks_ui(ui, plot_rect, &tv.peaks, ui.visuals().widgets.inactive.fg_stroke.color.gamma_multiply(0.45));

                    let (sel_start, sel_end) = tv.selection;
                    let sel_vis_lo = whole_frac_to_visible_frac(sel_start.min(sel_end), total_secs, scroll_secs, visible_secs).clamp(0.0, 1.0);
                    let sel_vis_hi = whole_frac_to_visible_frac(sel_start.max(sel_end), total_secs, scroll_secs, visible_secs).clamp(0.0, 1.0);
                    if sel_vis_hi > sel_vis_lo {
                        waveform_region_ui(ui, plot_rect, sel_vis_lo, sel_vis_hi, colors.waveform_selected.gamma_multiply(0.25));
                        let sub_rect = egui::Rect::from_min_max(egui::pos2(plot_rect.left() + sel_vis_lo * plot_rect.width(), plot_rect.top()), egui::pos2(plot_rect.left() + sel_vis_hi * plot_rect.width(), plot_rect.bottom()));
                        let start_b = ((sel_vis_lo * tv.peaks.len() as f32).floor() as usize).min(tv.peaks.len());
                        let end_b = ((sel_vis_hi * tv.peaks.len() as f32).ceil() as usize).clamp(start_b, tv.peaks.len());
                        waveform_peaks_ui(ui, sub_rect, &tv.peaks[start_b..end_b], ui.visuals().widgets.inactive.fg_stroke.color);
                    }

                    // Hitpoint markers — thin, non-draggable ticks (a
                    // read-only visual aid, unlike the selection
                    // markers below), skipped when scrolled out of the
                    // current zoom window.
                    for &h in &tv.hitpoints {
                        let vis = whole_frac_to_visible_frac(h, total_secs, scroll_secs, visible_secs);
                        if marker_visible(vis) {
                            let x = plot_rect.left() + vis.clamp(0.0, 1.0) * plot_rect.width();
                            ui.painter().line_segment([egui::pos2(x, plot_rect.top()), egui::pos2(x, plot_rect.bottom())], egui::Stroke::new(1.0_f32, colors.loop_point.gamma_multiply(0.8)));
                        }
                    }

                    let mut start_vis = whole_frac_to_visible_frac(sel_start, total_secs, scroll_secs, visible_secs);
                    let mut end_vis = whole_frac_to_visible_frac(sel_end, total_secs, scroll_secs, visible_secs);
                    let mut changed = false;
                    if marker_visible(start_vis) && waveform_marker_ui(ui, egui::Id::new((Arc::as_ptr(slot), "sel_start")), plot_rect, &mut start_vis, colors.playhead, "Selection start — drag to trim") {
                        changed = true;
                    }
                    if marker_visible(end_vis) && waveform_marker_ui(ui, egui::Id::new((Arc::as_ptr(slot), "sel_end")), plot_rect, &mut end_vis, colors.waveform_selected, "Selection end — drag to trim") {
                        changed = true;
                    }
                    if changed {
                        let mut new_sel = (visible_frac_to_whole_frac(start_vis, total_secs, scroll_secs, visible_secs), visible_frac_to_whole_frac(end_vis, total_secs, scroll_secs, visible_secs));
                        if tv.snap_to_zero_crossing {
                            let total_frames = tv.asset.frame_count();
                            let snap_one = |frac: f32| -> f32 {
                                if total_frames == 0 {
                                    return frac;
                                }
                                let frame = (frac as f64 * total_frames as f64).round() as usize;
                                let snapped = sample_asset::snap_to_zero_crossing(&tv.asset, 0, frame, ZERO_CROSSING_SEARCH_RADIUS);
                                snapped as f32 / total_frames as f32
                            };
                            new_sel = (snap_one(new_sel.0), snap_one(new_sel.1));
                        }
                        tv.selection = new_sel;
                    }
                }

                // The scrollbar row is always reserved at the same
                // height, whether or not there's a take to scroll
                // through — only the interactive widget is conditional.
                let scrollbar_rect = ui.allocate_exact_size(egui::vec2(ui.available_width(), WAVEFORM_SCROLLBAR_HEIGHT), egui::Sense::hover()).0;
                if tv.total_secs > 0.0 {
                    draw_span_scrollbar(ui, (Arc::as_ptr(slot), "recorder_waveform_scrollbar"), scrollbar_rect, tv.total_secs, tv.visible_secs, &mut tv.scroll_secs);
                }

                current_selection = tv.selection;
                hitpoint_count = tv.hitpoints.len();
                has_undo = !tv.undo_stack.is_empty();
                is_dirty = tv.dirty;
            } else {
                ui.painter().text(plot_rect.center(), egui::Align2::CENTER_CENTER, "Nothing recorded yet this session", egui::FontId::default(), ui.visuals().weak_text_color());
                let _ = ui.allocate_exact_size(egui::vec2(ui.available_width(), WAVEFORM_SCROLLBAR_HEIGHT), egui::Sense::hover());
            }

            let has_take = last_take.is_some();
            let (sel_lo, sel_hi) = (current_selection.0.min(current_selection.1), current_selection.0.max(current_selection.1));
            let has_narrowed_selection = has_take && sel_hi > sel_lo && ((sel_lo - 0.0).abs() > FULL_RANGE_EPS || (sel_hi - 1.0).abs() > FULL_RANGE_EPS);

            ui.separator();

            // Region-edit toolbar — a plain destructive edit plus this
            // panel's own linear undo stack (see this file's own top
            // doc comment for why, not the Sampler's non-destructive
            // `SampleEdits`). Every button acts on the current
            // selection; "Gain" additionally needs a dB value, kept in
            // per-panel `egui` memory (nothing worth persisting past
            // this session).
            ui.horizontal(|ui| {
                ui.label("Edit selection:");
                let mut do_op: Option<EditOp> = None;
                if ui.add_enabled(has_narrowed_selection, egui::Button::new("Trim")).on_hover_text("Keep only the selection, discard the rest.").clicked() {
                    do_op = Some(EditOp::Trim);
                }
                if ui.add_enabled(has_narrowed_selection, egui::Button::new("Delete")).on_hover_text("Remove the selection, splicing the remainder together.").clicked() {
                    do_op = Some(EditOp::Delete);
                }
                if ui.add_enabled(has_narrowed_selection, egui::Button::new("Silence")).clicked() {
                    do_op = Some(EditOp::Silence);
                }
                if ui.add_enabled(has_narrowed_selection, egui::Button::new("Fade In")).clicked() {
                    do_op = Some(EditOp::FadeIn);
                }
                if ui.add_enabled(has_narrowed_selection, egui::Button::new("Fade Out")).clicked() {
                    do_op = Some(EditOp::FadeOut);
                }
                if ui.add_enabled(has_narrowed_selection, egui::Button::new("Reverse")).clicked() {
                    do_op = Some(EditOp::Reverse);
                }
                if let Some(op) = do_op {
                    if let Some(tv) = TAKE_VIEW.lock_ignore_poison().as_mut() {
                        apply_edit(tv, op);
                    }
                }
            });
            ui.horizontal(|ui| {
                let gain_id = egui::Id::new((Arc::as_ptr(slot), "recorder_gain_db"));
                let mut gain_db = ui.data(|d| d.get_temp::<f32>(gain_id)).unwrap_or(0.0);
                ui.add_enabled(has_narrowed_selection, egui::DragValue::new(&mut gain_db).speed(0.5).suffix(" dB"));
                ui.data_mut(|d| d.insert_temp(gain_id, gain_db));
                if ui.add_enabled(has_narrowed_selection, egui::Button::new("Apply Gain")).clicked() {
                    if let Some(tv) = TAKE_VIEW.lock_ignore_poison().as_mut() {
                        apply_edit(tv, EditOp::Gain(gain_db));
                    }
                }
                if ui.add_enabled(has_undo, egui::Button::new("Undo")).clicked() {
                    if let Some(tv) = TAKE_VIEW.lock_ignore_poison().as_mut() {
                        undo(tv);
                    }
                }
                if ui.add_enabled(is_dirty, egui::Button::new("Save Edited Take")).clicked() {
                    if let Some(tv) = TAKE_VIEW.lock_ignore_poison().as_mut() {
                        if let Err(e) = save_take(tv) {
                            action = Some(crate::RecorderPanelAction::ShowError(e));
                        }
                    }
                }
                if ui.add_enabled(is_dirty || has_undo, egui::Button::new("Revert")).on_hover_text("Discard all in-memory edits, reloading the take fresh from disk.").clicked() {
                    if let Some(path) = &last_take {
                        let mut guard = TAKE_VIEW.lock_ignore_poison();
                        *guard = None;
                        ensure_take_view(&mut guard, path);
                    }
                }
            });

            ui.separator();

            // Hitpoint detection + auto-slicing.
            ui.horizontal(|ui| {
                let thresh_id = egui::Id::new((Arc::as_ptr(slot), "recorder_hitpoint_thresh"));
                let mut threshold = ui.data(|d| d.get_temp::<f32>(thresh_id)).unwrap_or(12.0);
                ui.label("Hitpoint sensitivity:");
                ui.add(egui::Slider::new(&mut threshold, 3.0..=30.0).suffix(" dB").text(""));
                ui.data_mut(|d| d.insert_temp(thresh_id, threshold));
                if ui.add_enabled(has_take, egui::Button::new("Detect Hitpoints")).on_hover_text("Find transients (attack onsets) in the take, marked on the waveform.").clicked() {
                    if let Some(tv) = TAKE_VIEW.lock_ignore_poison().as_mut() {
                        tv.hitpoint_threshold_db = threshold;
                        tv.hitpoints = detect_hitpoints(&tv.asset, threshold);
                        hitpoint_count = tv.hitpoints.len();
                    }
                }
                ui.label(format!("{hitpoint_count} found"));
                if ui.add_enabled(hitpoint_count > 0, egui::Button::new("Slice at Hitpoints")).on_hover_text("Add every inter-hitpoint span to the sample library as its own slice.").clicked() {
                    let mut guard = TAKE_VIEW.lock_ignore_poison();
                    if let Some(tv) = guard.as_mut() {
                        action = Some(match ensure_saved(tv).and_then(|_| slice_at_hitpoints(tv, &output_dir)) {
                            Ok(paths) => crate::RecorderPanelAction::SliceToLibrary(paths),
                            Err(e) => crate::RecorderPanelAction::ShowError(e),
                        });
                    }
                }
            });

            ui.separator();

            ui.horizontal(|ui| {
                ui.label("Send to library:");
                if ui.add_enabled(has_take, egui::Button::new("Sample")).on_hover_text("Add the whole last take to the sample library.").clicked() {
                    if let Some(path) = &last_take {
                        let mut guard = TAKE_VIEW.lock_ignore_poison();
                        let result = guard.as_mut().map(ensure_saved).unwrap_or(Ok(()));
                        action = Some(match result {
                            Ok(()) => crate::RecorderPanelAction::AddToLibrary(path.clone()),
                            Err(e) => crate::RecorderPanelAction::ShowError(e),
                        });
                    }
                }
                if ui.add_enabled(has_narrowed_selection, egui::Button::new("Selection")).on_hover_text("Trim to the selected region (drag the markers above) and add just that part to the sample library.").clicked() {
                    let mut guard = TAKE_VIEW.lock_ignore_poison();
                    if let Some(tv) = guard.as_mut() {
                        action = Some(match export_selection(&tv.asset, current_selection, &output_dir, "Recording selection") {
                            Ok(new_path) => crate::RecorderPanelAction::AddToLibrary(new_path),
                            Err(e) => crate::RecorderPanelAction::ShowError(e),
                        });
                    }
                }
            });

            // Placing this on a track can't be a real drag-and-drop:
            // this editor is its own separate OS window, and a
            // mouse-down-drag-up gesture that starts in one native
            // window can't be dropped in a different one — the OS
            // delivers the button-release back to whichever window
            // still owns the grab. So this reuses the mechanism the app
            // already has for exactly this: "load a clip into the
            // cursor, then a plain click on a Sample track's lane
            // places it" (`SlimphonyApp::loaded_clip`).
            if has_take {
                let label = if has_narrowed_selection { "Load selection onto a Sample track" } else { "Load take onto a Sample track" };
                if ui.button(label).on_hover_text("Loads it into the cursor — click any Sample track's lane afterward to place it there (and add it to the sample library).").clicked() {
                    let mut guard = TAKE_VIEW.lock_ignore_poison();
                    if let Some(tv) = guard.as_mut() {
                        let result = if has_narrowed_selection { export_selection(&tv.asset, current_selection, &output_dir, "Recording selection") } else { ensure_saved(tv).map(|_| tv.path.clone()) };
                        action = Some(match result {
                            Ok(path) => crate::RecorderPanelAction::LoadIntoCursor(path),
                            Err(e) => crate::RecorderPanelAction::ShowError(e),
                        });
                    }
                }
            }
        }
    });

    action
}
