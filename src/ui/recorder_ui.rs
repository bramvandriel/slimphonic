//! The bundled Recorder's dedicated editor panel: a header strip (view
//! tabs, Snap, the unsaved dot, the take's name), the take display with
//! the input meter at its right, then two rows of titled panes, RECORD |
//! PUNCH | CAPTURE and EDIT | TAKE | SLICE | SEND. The display is built
//! from `ui/widgets/`'s shared pieces around a real
//! `sample_asset::SampleAsset` for the take (so zero-crossing snap is a
//! function call). The panel is one size with or without a take: what
//! can't act is inactive, never hidden. Edits (region ops, hitpoints,
//! spectrogram) act on an in-memory destructive copy with a linear undo
//! stack, not `SampleEdits` (a take is a one-shot cleanup, never played
//! live while edited); Save writes back, and every export saves first if
//! dirty. Library/track/slice actions return a `RecorderPanelAction`
//! since this panel has no `&mut SlimphonicApp`.

use crate::lock::LockIgnorePoison;
use crate::ui::icons;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use eframe::egui;

use crate::effects::find_control;

use super::panel_probe::{
    invisible_probe, measure_once, probe_controls_from, probe_effect_slot,
    MEASURED_SIZE_SAFETY_MARGIN, PROBE_SALT,
};
use super::widgets::{
    button_pill, compute_waveform_peaks_rms_with, control_drag_value, control_pill_row, db_format,
    heat_color, knob_ui, pill_width_for, push_to_floor, stretch_last, tab_strip, text_width,
    titled_pane, titled_pane_in_state, toggle_pill, waveform_peaks_ui, waveform_region_ui,
    waveform_rms_ui, waveform_scrollbar, widget_state_scope, KnobFormat, KnobSize, PillSpec,
    WaveView, WidgetState, KNOB_SPACING, PANEL_ROW_GAP, PILL_HEIGHT, PILL_SPACING,
    PUSH_TO_FLOOR_SLACK, TAB_STRIP_HEIGHT, WAVEFORM_EDITOR_HEIGHT, WAVEFORM_MIN_VISIBLE_SECS,
};
use crate::{effects, theme};

const WAVEFORM_BUCKET_COUNT: usize = 512;
/// How far a selection must sit from the full range before "Selection"
/// differs from "Sample"; below this the button stays disabled.
const FULL_RANGE_EPS: f32 = 0.001;
/// Zero-crossing search radius in frames, as in `sampler_ui`.
const ZERO_CROSSING_SEARCH_RADIUS: usize = 2000;
/// Bounded undo; each entry is a full copy of the take.
const MAX_UNDO_STATES: usize = 20;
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
    /// Each bucket's RMS, drawn as a brighter core inside `peaks`.
    rms: Vec<f32>,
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
    hitpoint_sensitivity: f32,
    view_mode: ViewMode,
    /// `[column][bin]` in dB, computed on demand.
    spectrogram: Option<Vec<Vec<f32>>>,
}

/// One global cache, not per slot: two open Recorder panels would share
/// state. Acceptable for now; a per-slot field would be mechanical.
static TAKE_VIEW: Mutex<Option<TakeView>> = Mutex::new(None);

/// Tests that draw the whole panel read and write `TAKE_VIEW`; they hold
/// this for their whole run and set the view they need first.
#[cfg(test)]
static TAKE_VIEW_TESTS: Mutex<()> = Mutex::new(());

#[cfg(test)]
fn lock_take_view_tests() -> std::sync::MutexGuard<'static, ()> {
    let guard = TAKE_VIEW_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    *TAKE_VIEW.lock_ignore_poison() = None;
    guard
}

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
            rms: Vec::new(),
            applied_view: None,
            visible_secs: total_secs.max(0.001),
            scroll_secs: 0.0,
            selection: (0.0, 1.0),
            snap_to_zero_crossing: false,
            undo_stack: Vec::new(),
            dirty: false,
            hitpoints: Vec::new(),
            hitpoint_sensitivity: SENS_DEFAULT,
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
    (tv.peaks, tv.rms) = compute_waveform_peaks_rms_with(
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

/// The take's onsets as fractions of its length, found on its mono mix.
fn detect_hitpoints(asset: &sample_asset::SampleAsset, sensitivity: f32) -> Vec<f32> {
    let total = asset.frame_count();
    if total == 0 {
        return Vec::new();
    }
    let mono = onsets::mono_of(asset.raw_data(), asset.channels.max(1) as usize);
    let config = onsets::Config {
        sensitivity,
        ..onsets::Config::DEFAULT
    };
    onsets::detect(&mono, asset.sample_rate, &config)
        .into_iter()
        .map(|frame| frame as f32 / total as f32)
        .collect()
}

/// Exports every inter-hitpoint span as its own file.
fn slice_at_hitpoints(tv: &TakeView, out_dir: &Path) -> Result<Vec<PathBuf>, String> {
    if tv.hitpoints.is_empty() {
        return Err("No hitpoints detected yet — click \"Detect\" first.".to_string());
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

/// The input level meter at the take display's right.
const METER_WIDTH: f32 = 12.0;
/// The header strip: the tab strip's height, reserved with or without a
/// take.
const HEADER_HEIGHT: f32 = TAB_STRIP_HEIGHT;
/// The unsaved-edits dot's slot in the header, and the dot's radius.
const UNSAVED_SLOT_WIDTH: f32 = 14.0;
const UNSAVED_DOT_RADIUS: f32 = 4.0;
const SNAP_LABEL: &str = "Snap 0×";
/// The recording states, by `RecorderReadout::state`; the state slot is as
/// wide as the widest, so the pane never changes size.
const STATE_IDLE: &str = "Idle";
const STATE_ARMED: &str = "Waiting for playback";
/// A punch beat's widest text, sizing its fixed slot.
const BEAT_SAMPLE: &str = "99999.75 beat";
/// The hitpoint count's widest text, sizing its fixed slot.
const FOUND_SAMPLE: &str = "999 found";
/// The Gain knob's range, in dB.
const GAIN_DB_RANGE: (f32, f32) = (-24.0, 24.0);
/// The hitpoint sensitivity knob's range and default, in dB.
const SENS_RANGE: (f32, f32) = (0.0, 1.0);
const SENS_DEFAULT: f32 = 0.5;

const INPUT_MODE_PILLS: [PillSpec<'static>; 4] = [
    PillSpec::new(0, "Stereo").with_hover(
        "Input Mode: Stereo. What gets written to the take file; the output passed on to the \
         rest of the chain is always the untouched stereo input.",
    ),
    PillSpec::new(1, "Sum").with_hover(
        "Input Mode: Mono (Sum). What gets written to the take file; the output passed on to \
         the rest of the chain is always the untouched stereo input.",
    ),
    PillSpec::new(2, "Left").with_hover(
        "Input Mode: Mono (Left). What gets written to the take file; the output passed on to \
         the rest of the chain is always the untouched stereo input.",
    ),
    PillSpec::new(3, "Right").with_hover(
        "Input Mode: Mono (Right). What gets written to the take file; the output passed on \
         to the rest of the chain is always the untouched stereo input.",
    ),
];

/// The Edit pane's grid, row by row: label, op, hover.
const EDIT_OPS: [(&str, EditOp, &str); 6] = [
    (
        "Trim",
        EditOp::Trim,
        "Keep only the selection, discard the rest.",
    ),
    (
        "Delete",
        EditOp::Delete,
        "Remove the selection, splicing the remainder together.",
    ),
    ("Silence", EditOp::Silence, "Silence the selection."),
    ("Fade in", EditOp::FadeIn, "Fade the selection in."),
    ("Fade out", EditOp::FadeOut, "Fade the selection out."),
    ("Rev.", EditOp::Reverse, "Reverse the selection."),
];

/// The standard borderless pill `width` wide, inactive (greyed like a
/// bypassed slot, ignoring clicks) unless `active`.
fn state_pill(ui: &mut egui::Ui, label: &str, active: bool, width: f32) -> egui::Response {
    widget_state_scope(ui, WidgetState::active_if(active), |ui| {
        button_pill(ui, label, false, width)
    })
}

/// The Capture pill's label for a pre-roll of `seconds`.
fn capture_label(seconds: f32) -> String {
    format!("{} Last {seconds:.0} s", icons::RECORD)
}

pub(crate) fn draw_panel(
    ui: &mut egui::Ui,
    slot: &Arc<effects::EffectSlot>,
    project_dir: Option<&Path>,
    map: &crate::tempo_map::TempoMap,
    meter: crate::time_signature::TimeSignature,
    playhead_beats: f32,
    _is_playing: bool,
) -> (Option<crate::RecorderPanelAction>, egui::Vec2) {
    // Tell the plugin where to write once a project dir exists; else the
    // plugin's temp default, the same fallback used for exports below.
    let output_dir = match project_dir {
        Some(dir) => dir.join("samples"),
        None => std::env::temp_dir().join("slimphonic_recordings"),
    };
    // Only reaches the plugin when the folder changed.
    slot.with_clap_main_thread(|main| main.set_recorder_output_dir(&output_dir));
    let last_take = slot
        .with_clap_main_thread(|main| main.recorder_last_take_path())
        .flatten();
    let inputs = PanelInputs {
        slot,
        status: slot.readouts.recorder(),
        last_take: last_take.as_ref(),
        output_dir: &output_dir,
        map,
        meter,
        playhead_beats,
    };
    let mut action = None;
    // The panes act on the take through this one guard: locking
    // `TAKE_VIEW` again while it is held would deadlock.
    let mut guard = TAKE_VIEW.lock_ignore_poison();
    if let Some(path) = &last_take {
        ensure_take_view(&mut guard, path);
    }
    let size = draw_panes(ui, &inputs, &mut guard, &mut action).size;
    (action, size)
}

/// What `draw_panel` reads once per frame and hands the panes.
struct PanelInputs<'a> {
    slot: &'a Arc<effects::EffectSlot>,
    status: Option<crate::plugin_readouts::RecorderReadout>,
    last_take: Option<&'a PathBuf>,
    output_dir: &'a Path,
    map: &'a crate::tempo_map::TempoMap,
    meter: crate::time_signature::TimeSignature,
    playhead_beats: f32,
}

/// What the take view leaves for the panes under it.
#[derive(Clone, Copy, Default)]
struct TakeFacts {
    has_take: bool,
    /// A selection narrower than the whole take: what the edit ops and
    /// "Selection" act on.
    narrowed: bool,
    has_undo: bool,
    dirty: bool,
    hitpoints: usize,
    selection: (f32, f32),
}

impl TakeFacts {
    fn of(take: Option<&TakeView>) -> Self {
        let Some(tv) = take else {
            return Self {
                selection: (0.0, 1.0),
                ..Self::default()
            };
        };
        let (lo, hi) = (
            tv.selection.0.min(tv.selection.1),
            tv.selection.0.max(tv.selection.1),
        );
        Self {
            has_take: true,
            narrowed: hi > lo
                && ((lo - 0.0).abs() > FULL_RANGE_EPS || (hi - 1.0).abs() > FULL_RANGE_EPS),
            has_undo: !tv.undo_stack.is_empty(),
            dirty: tv.dirty,
            hitpoints: tv.hitpoints.len(),
            selection: tv.selection,
        }
    }
}

/// Everything a pane reads. The layout probe draws the panes with the
/// probe controls and no slot, take or status (never live state:
/// `docs/ui-lessons.md` lesson 14).
struct PaneCtx<'a> {
    controls: &'a [effects::EffectControl],
    /// The slot Capture asks; `None` in the layout probe.
    slot: Option<&'a effects::EffectSlot>,
    salt: usize,
    status: Option<crate::plugin_readouts::RecorderReadout>,
    playhead_beats: f32,
    facts: TakeFacts,
    last_take: Option<&'a PathBuf>,
    output_dir: &'a Path,
}

impl PaneCtx<'_> {
    fn recording(&self) -> bool {
        self.status.is_some_and(|s| s.state == 2)
    }
}

/// The two pane rows' outer widths and heights, and the panel's width:
/// each row's last pane widened so both rows end level.
struct PanesLayout {
    width: f32,
    row1: [f32; 3],
    row2: [f32; 4],
    row1_height: f32,
    row2_height: f32,
}

/// Lays both rows out at their natural size in an invisible probe of
/// `ui` (the probe controls, no take, salted: lesson 3), then fits them
/// to one width.
fn panes_layout(ui: &mut egui::Ui, salt: usize) -> PanesLayout {
    let controls = probe_controls();
    let cx = PaneCtx {
        controls: &controls,
        slot: None,
        salt: salt.wrapping_add(PROBE_SALT),
        status: None,
        playhead_beats: 0.0,
        facts: TakeFacts::of(None),
        last_take: None,
        output_dir: Path::new(""),
    };
    let mut probe = invisible_probe(ui, ("recorder_layout", salt));
    let mut take = None;
    let mut action = None;
    let r1 = probe
        .horizontal(|ui| draw_row1(ui, &cx, &mut action, 0.0, None))
        .inner;
    let r2 = probe
        .horizontal(|ui| draw_row2(ui, &cx, &mut take, &mut action, 0.0, None))
        .inner;
    let gap = ui.spacing().item_spacing.x;
    let span = |rects: &[egui::Rect]| rects[rects.len() - 1].right() - rects[0].left();
    let width = span(&r1).max(span(&r2)).ceil();
    let tallest = |rects: &[egui::Rect]| rects.iter().map(|r| r.height()).fold(0.0, f32::max);
    let widths = |rects: &[egui::Rect]| {
        let natural: Vec<f32> = rects.iter().map(|r| r.width()).collect();
        stretch_last(&natural, width, gap)
    };
    PanesLayout {
        width,
        row1: widths(&r1).try_into().expect("three panes"),
        row2: widths(&r2).try_into().expect("four panes"),
        row1_height: tallest(&r1) + PUSH_TO_FLOOR_SLACK,
        row2_height: tallest(&r2) + PUSH_TO_FLOOR_SLACK,
    }
}

/// What `draw_panes` drew: its size, the take display's rect (plot and
/// meter) and each row's pane rects.
struct PanesOutput {
    size: egui::Vec2,
    #[cfg_attr(not(test), allow(dead_code))]
    display: egui::Rect,
    #[cfg_attr(not(test), allow(dead_code))]
    row1: [egui::Rect; 3],
    #[cfg_attr(not(test), allow(dead_code))]
    row2: [egui::Rect; 4],
}

/// The header strip, the take display with its meter and scrollbar, then
/// RECORD | PUNCH | CAPTURE and EDIT | TAKE | SLICE | SEND, every pane in
/// a row as tall as the row's tallest and both rows as wide as the
/// display. The size never depends on the take, the selection or the
/// recording state.
fn draw_panes(
    ui: &mut egui::Ui,
    inputs: &PanelInputs,
    take: &mut Option<TakeView>,
    action: &mut Option<crate::RecorderPanelAction>,
) -> PanesOutput {
    let salt = Arc::as_ptr(inputs.slot) as usize;
    let colors = theme::palette();
    let mut display = egui::Rect::NOTHING;
    let mut row1 = [egui::Rect::NOTHING; 3];
    let mut row2 = [egui::Rect::NOTHING; 4];
    let size = ui
        .scope(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);
            let layout = panes_layout(ui, salt);
            let gap = ui.spacing().item_spacing.x;
            let plot_width = layout.width - METER_WIDTH - gap;

            draw_header(ui, take.as_mut(), layout.width, colors);
            display = ui
                .horizontal(|ui| {
                    draw_plot(ui, inputs, salt, take.as_mut(), plot_width, colors);
                    draw_level_meter(ui, inputs.status, colors);
                })
                .response
                .rect;
            match take.as_mut() {
                Some(tv) => waveform_scrollbar(
                    ui,
                    plot_width,
                    (salt, "recorder_waveform_scrollbar"),
                    tv.total_secs,
                    tv.visible_secs,
                    &mut tv.scroll_secs,
                ),
                None => waveform_scrollbar(
                    ui,
                    plot_width,
                    (salt, "recorder_no_take_scrollbar"),
                    0.0,
                    0.0,
                    &mut 0.0,
                ),
            }

            let cx = PaneCtx {
                controls: &inputs.slot.controls,
                slot: Some(inputs.slot),
                salt,
                status: inputs.status,
                playhead_beats: inputs.playhead_beats,
                facts: TakeFacts::of(take.as_ref()),
                last_take: inputs.last_take,
                output_dir: inputs.output_dir,
            };
            row1 = ui
                .horizontal(|ui| draw_row1(ui, &cx, action, layout.row1_height, Some(layout.row1)))
                .inner;
            row2 = ui
                .horizontal(|ui| {
                    draw_row2(ui, &cx, take, action, layout.row2_height, Some(layout.row2))
                })
                .inner;
        })
        .response
        .rect
        .size();
    PanesOutput {
        size,
        display,
        row1,
        row2,
    }
}

/// The Waveform/Spectrogram tabs, the Snap pill, the unsaved dot and the
/// take's file name (its full path on hover), `width` wide; reserved and
/// inactive without a take.
fn draw_header(
    ui: &mut egui::Ui,
    mut take: Option<&mut TakeView>,
    width: f32,
    colors: &theme::Palette,
) {
    widget_state_scope(ui, WidgetState::active_if(take.is_some()), |ui| {
        let (rect, _) =
            ui.allocate_exact_size(egui::vec2(width, HEADER_HEIGHT), egui::Sense::hover());
        let mut row = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        let ui = &mut row;
        let selected = match take.as_deref().map(|tv| tv.view_mode) {
            Some(ViewMode::Spectrogram) => 1,
            _ => 0,
        };
        let tabs = &["Waveform", "Spectrogram"];
        if let Some(i) = tab_strip(ui, tabs, selected, TAB_STRIP_HEIGHT, None).clicked {
            if let Some(tv) = take.as_deref_mut() {
                tv.view_mode = [ViewMode::Waveform, ViewMode::Spectrogram][i];
            }
        }
        let snap_on = take.as_deref().is_some_and(|tv| tv.snap_to_zero_crossing);
        let snap_width = pill_width_for(ui, &[SNAP_LABEL]);
        if button_pill(ui, SNAP_LABEL, snap_on, snap_width)
            .on_hover_text("Snap to zero crossing")
            .clicked()
        {
            if let Some(tv) = take.as_deref_mut() {
                tv.snap_to_zero_crossing = !tv.snap_to_zero_crossing;
            }
        }
        let (dot, dot_response) = ui.allocate_exact_size(
            egui::vec2(UNSAVED_SLOT_WIDTH, PILL_HEIGHT),
            egui::Sense::hover(),
        );
        if take.as_deref().is_some_and(|tv| tv.dirty) {
            ui.painter()
                .circle_filled(dot.center(), UNSAVED_DOT_RADIUS, colors.status_error);
            dot_response.on_hover_text("Unsaved edits: Save writes them to the take file");
        }
        match take.as_deref() {
            Some(tv) => {
                let name = tv.path.file_name().map_or_else(
                    || tv.path.display().to_string(),
                    |n| n.to_string_lossy().into_owned(),
                );
                ui.add(egui::Label::new(name).truncate())
                    .on_hover_text(tv.path.display().to_string());
            }
            None => {
                ui.add(egui::Label::new("No take yet").truncate());
            }
        }
    });
}

/// The zoomable plot, `width` wide: the waveform with its selection
/// markers and hitpoint ticks, or the spectrogram; the empty plot, same
/// size, without a take.
fn draw_plot(
    ui: &mut egui::Ui,
    inputs: &PanelInputs,
    salt: usize,
    take: Option<&mut TakeView>,
    width: f32,
    colors: &theme::Palette,
) {
    let Some(tv) = take else {
        let view = WaveView::begin(ui, width, 0.0, &mut 0.0, &mut 0.0);
        view.empty_text(ui, "Nothing recorded yet this session");
        return;
    };
    let view = WaveView::begin(
        ui,
        width,
        tv.total_secs,
        &mut tv.scroll_secs,
        &mut tv.visible_secs,
    );
    let plot_rect = view.rect;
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
        return;
    }
    if tv.view_mode == ViewMode::Spectrogram {
        if tv.spectrogram.is_none() {
            tv.spectrogram = Some(compute_spectrogram(&tv.asset));
        }
        let visible_lo = (scroll_secs / total_secs.max(0.0001)).clamp(0.0, 1.0);
        let visible_hi = ((scroll_secs + visible_secs) / total_secs.max(0.0001)).clamp(0.0, 1.0);
        if let Some(spec) = &tv.spectrogram {
            draw_spectrogram(ui.painter(), plot_rect, spec, visible_lo, visible_hi);
        }
        return;
    }
    view.tempo_grid(ui, inputs.map, inputs.meter);
    // The whole take dimmed, the selection brighter on top. Plain grey,
    // not the plugin's accent, as in the Sampler:
    // `noninteractive.fg_stroke`, which the accent takeover leaves alone
    // (it repurposes `inactive`).
    let grey = ui.visuals().widgets.noninteractive.fg_stroke.color;
    waveform_peaks_ui(ui, plot_rect, &tv.peaks, grey.gamma_multiply(0.45));
    let core = crate::name_color::lighten_toward_white(grey, 0.35);
    waveform_rms_ui(ui, plot_rect, &tv.peaks, &tv.rms, core.gamma_multiply(0.6));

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
        let start_b = ((sel_vis_lo * tv.peaks.len() as f32).floor() as usize).min(tv.peaks.len());
        let end_b =
            ((sel_vis_hi * tv.peaks.len() as f32).ceil() as usize).clamp(start_b, tv.peaks.len());
        waveform_peaks_ui(ui, sub_rect, &tv.peaks[start_b..end_b], grey);
        let rms_end = end_b.min(tv.rms.len());
        waveform_rms_ui(
            ui,
            sub_rect,
            &tv.peaks[start_b..end_b],
            &tv.rms[start_b.min(rms_end)..rms_end],
            core,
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
                egui::Stroke::new(1.0_f32, colors.onset_tick),
            );
        }
    }

    let new_start = view.marker(
        ui,
        egui::Id::new((salt, "sel_start")),
        sel_start,
        colors.playhead,
        "Selection start — drag to trim",
    );
    let new_end = view.marker(
        ui,
        egui::Id::new((salt, "sel_end")),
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

/// The live input level, computed plugin-side: a vertical bar as tall as
/// the plot, filling from the bottom.
fn draw_level_meter(
    ui: &mut egui::Ui,
    status: Option<crate::plugin_readouts::RecorderReadout>,
    colors: &theme::Palette,
) {
    let peak = status.map_or(0.0, |s| s.peak_level).clamp(0.0, 1.0);
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(METER_WIDTH, WAVEFORM_EDITOR_HEIGHT),
        egui::Sense::hover(),
    );
    let painter = ui.painter();
    painter.rect_filled(rect, 2.0, ui.visuals().extreme_bg_color);
    if peak > 0.0 {
        let fill = egui::Rect::from_min_max(
            egui::pos2(rect.left(), rect.bottom() - rect.height() * peak),
            rect.max,
        );
        let color = if peak >= 0.98 {
            colors.status_error
        } else {
            colors.waveform_selected
        };
        painter.rect_filled(fill, 2.0, color);
    }
    painter.rect_stroke(
        rect,
        2.0,
        egui::Stroke::new(1.0_f32, ui.visuals().widgets.noninteractive.bg_stroke.color),
    );
}

/// RECORD | PUNCH | CAPTURE, each `height` tall and `widths` wide (`None`:
/// their natural widths, for the layout probe).
fn draw_row1(
    ui: &mut egui::Ui,
    cx: &PaneCtx,
    action: &mut Option<crate::RecorderPanelAction>,
    height: f32,
    widths: Option<[f32; 3]>,
) -> [egui::Rect; 3] {
    let w = |i: usize| widths.map(|w| w[i]);
    [
        draw_record_pane(ui, cx, height, w(0)),
        draw_punch_pane(ui, cx, height, w(1)),
        draw_capture_pane(ui, cx, action, height, w(2)),
    ]
}

/// EDIT | TAKE | SLICE | SEND, as [`draw_row1`].
fn draw_row2(
    ui: &mut egui::Ui,
    cx: &PaneCtx,
    take: &mut Option<TakeView>,
    action: &mut Option<crate::RecorderPanelAction>,
    height: f32,
    widths: Option<[f32; 4]>,
) -> [egui::Rect; 4] {
    let w = |i: usize| widths.map(|w| w[i]);
    [
        draw_edit_pane(ui, cx, take, height, w(0)),
        draw_take_pane(ui, cx, take, action, height, w(1)),
        draw_slice_pane(ui, cx, take, action, height, w(2)),
        draw_send_pane(ui, cx, take, action, height, w(3)),
    ]
}

/// Arm and the recording state, the Input Mode pills, and on the floor
/// the frames captured and any dropped blocks.
fn draw_record_pane(
    ui: &mut egui::Ui,
    cx: &PaneCtx,
    height: f32,
    width: Option<f32>,
) -> egui::Rect {
    let colors = theme::palette();
    titled_pane(ui, "Record", height, width, |ui| {
        let arm_width = pill_width_for(ui, &["Armed", "Arm"]);
        let recording_label = format!("{} Recording", icons::RECORD);
        let state_width = [STATE_IDLE, STATE_ARMED, recording_label.as_str()]
            .iter()
            .map(|t| text_width(ui, t, egui::TextStyle::Body))
            .fold(0.0, f32::max)
            .ceil();
        let mode_width = pill_width_for(ui, &INPUT_MODE_PILLS.map(|p| p.label));
        let content_width =
            (arm_width + KNOB_SPACING + state_width).max(4.0 * mode_width + 3.0 * PILL_SPACING);
        ui.horizontal(|ui| {
            if let Some(arm) = find_control(cx.controls, "Arm") {
                let on = arm.value.get() >= 0.5;
                let response = button_pill(ui, if on { "Armed" } else { "Arm" }, on, arm_width);
                if response.clicked() {
                    crate::parameters::apply_user_edit(arm, if on { 0.0 } else { 1.0 });
                }
                response.on_hover_text(
                    "Arm to record whatever's flowing through this chain slot the next time \
                     playback starts (or immediately, if it's already playing). Stays armed \
                     across multiple play/stop cycles — each one becomes its own take — until \
                     you disarm it.",
                );
            }
            let (label, color) = match cx.status.map_or(0, |s| s.state) {
                2 => (recording_label.as_str(), colors.status_error),
                1 => (STATE_ARMED, colors.playhead),
                _ => (STATE_IDLE, ui.visuals().weak_text_color()),
            };
            let (rect, _) =
                ui.allocate_exact_size(egui::vec2(state_width, PILL_HEIGHT), egui::Sense::hover());
            ui.painter().text(
                rect.left_center(),
                egui::Align2::LEFT_CENTER,
                label,
                egui::TextStyle::Body.resolve(ui.style()),
                color,
            );
        });
        if let Some(mode) = find_control(cx.controls, "Input Mode") {
            // The take's channel count is fixed when it starts.
            widget_state_scope(ui, WidgetState::active_if(!cx.recording()), |ui| {
                control_pill_row(ui, mode, &INPUT_MODE_PILLS, mode_width, PILL_SPACING);
            });
        }
        push_to_floor(ui, PILL_HEIGHT, |ui| {
            draw_capture_status(ui, cx.status, content_width, colors);
        });
    })
    .0
}

/// One line `width` wide: the frames captured while recording and the
/// blocks dropped this take, the full text on hover.
fn draw_capture_status(
    ui: &mut egui::Ui,
    status: Option<crate::plugin_readouts::RecorderReadout>,
    width: f32,
    colors: &theme::Palette,
) {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(width, PILL_HEIGHT), egui::Sense::hover());
    let Some(status) = status else { return };
    let mut short = Vec::new();
    let mut full = Vec::new();
    if status.state == 2 {
        short.push(format!("{} frames", status.frames_captured));
        full.push(format!(
            "{} frames captured this take",
            status.frames_captured
        ));
    }
    // Per take, reset at the start of each.
    if status.overrun_count > 0 {
        short.push(format!("{} dropped", status.overrun_count));
        full.push(format!(
            "{} dropped block(s) this take — disk fell behind capture",
            status.overrun_count
        ));
    }
    if short.is_empty() {
        return;
    }
    let color = if status.overrun_count > 0 {
        colors.status_error
    } else {
        ui.visuals().weak_text_color()
    };
    ui.painter().with_clip_rect(rect).text(
        rect.left_center(),
        egui::Align2::LEFT_CENTER,
        short.join(", "),
        egui::TextStyle::Body.resolve(ui.style()),
        color,
    );
    response.on_hover_text(full.join("\n"));
}

/// A punch beat's drag value: quarter-beat steps, in beats.
fn beat_drag_value(drag: egui::DragValue<'_>) -> egui::DragValue<'_> {
    drag.speed(0.25)
        .range(0.0..=100_000.0)
        .max_decimals(2)
        .suffix(" beat")
}

/// Punch In and Punch Out, each an enable, a beat and Now; the beat and
/// Now inactive while their punch is off.
fn draw_punch_pane(ui: &mut egui::Ui, cx: &PaneCtx, height: f32, width: Option<f32>) -> egui::Rect {
    const ROWS: [(&str, &str, &str, &str); 2] = [
        (
            "Punch In Enabled",
            "Punch In Beat",
            "Punch In",
            "Recording won't start before this song position, even while armed and playing.",
        ),
        (
            "Punch Out Enabled",
            "Punch Out Beat",
            "Punch Out",
            "Recording ends at this song position, even if still armed and playing.",
        ),
    ];
    titled_pane(ui, "Punch", height, width, |ui| {
        let toggle_width = pill_width_for(ui, &["Punch In", "Punch Out"]);
        let beat_width = (text_width(ui, BEAT_SAMPLE, egui::TextStyle::Button)
            + 2.0 * ui.spacing().button_padding.x)
            .ceil();
        let now_width = pill_width_for(ui, &["Now"]);
        for (enabled, beat, label, hover) in ROWS {
            let (Some(enabled), Some(beat)) = (
                find_control(cx.controls, enabled),
                find_control(cx.controls, beat),
            ) else {
                continue;
            };
            ui.horizontal(|ui| {
                toggle_pill(ui, enabled, label, toggle_width);
                let on = enabled.value.get() >= 0.5;
                // A fixed slot: the value's text changes width.
                ui.allocate_ui_with_layout(
                    egui::vec2(beat_width, PILL_HEIGHT),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.set_min_width(beat_width);
                        control_drag_value(ui, beat, on, beat_drag_value);
                    },
                );
                if state_pill(ui, "Now", on, now_width)
                    .on_hover_text("Set to the current playhead position")
                    .clicked()
                {
                    crate::parameters::apply_user_edit(beat, cx.playhead_beats);
                }
            })
            .response
            .on_hover_text(hover);
        }
    })
    .0
}

/// The retroactive capture: the plugin keeps a rolling pre-roll whatever
/// the arm state, so this grabs audio already played. Inactive while a
/// take is recording.
fn draw_capture_pane(
    ui: &mut egui::Ui,
    cx: &PaneCtx,
    action: &mut Option<crate::RecorderPanelAction>,
    height: f32,
    width: Option<f32>,
) -> egui::Rect {
    titled_pane(ui, "Capture", height, width, |ui| {
        let seconds = cx.status.map_or(0.0, |s| s.pre_roll_seconds);
        let label = capture_label(seconds);
        let pill_width = pill_width_for(ui, &[&label, &capture_label(88.0)]);
        if state_pill(ui, &label, !cx.recording(), pill_width)
            .on_hover_text(
                "Grab whatever's already flowed through this slot in the last several seconds, \
                 right now — no need to have armed beforehand.",
            )
            .clicked()
        {
            let ok = cx
                .slot
                .and_then(|slot| slot.with_clap_main_thread(|main| main.capture_now()))
                .unwrap_or(false);
            if !ok {
                *action = Some(crate::RecorderPanelAction::ShowError(
                    "Can't capture right now — a normal take is already recording.".to_string(),
                ));
            }
        }
    })
    .0
}

/// The destructive edits as a 3x2 grid of one width, and Gain (its dB in
/// egui memory) with Apply on the floor; inactive without a take, the
/// ops and Gain inactive without a narrowed selection.
fn draw_edit_pane(
    ui: &mut egui::Ui,
    cx: &PaneCtx,
    take: &mut Option<TakeView>,
    height: f32,
    width: Option<f32>,
) -> egui::Rect {
    let state = WidgetState::active_if(cx.facts.has_take);
    titled_pane_in_state(ui, "Edit", state, height, width, |ui| {
        let op_width = pill_width_for(ui, &EDIT_OPS.map(|(label, _, _)| label));
        let apply_width = pill_width_for(ui, &["Apply"]);
        let mut op = None;
        widget_state_scope(ui, WidgetState::active_if(cx.facts.narrowed), |ui| {
            for row in EDIT_OPS.chunks(3) {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = PILL_SPACING;
                    for &(label, edit, hover) in row {
                        if button_pill(ui, label, false, op_width)
                            .on_hover_text(hover)
                            .clicked()
                        {
                            op = Some(edit);
                        }
                    }
                });
            }
            push_to_floor(ui, PILL_HEIGHT, |ui| {
                ui.horizontal(|ui| {
                    let id = egui::Id::new((cx.salt, "recorder_gain_db"));
                    let mut gain_db = ui.data(|d| d.get_temp::<f32>(id)).unwrap_or(0.0);
                    ui.label("Gain");
                    let accent = ui.visuals().selection.bg_fill;
                    knob_ui(
                        ui,
                        id.with("knob"),
                        &mut gain_db,
                        GAIN_DB_RANGE.0,
                        GAIN_DB_RANGE.1,
                        KnobSize::M,
                        0.0,
                        db_format(1),
                        Some(egui::Color32::BLACK),
                        Some(accent),
                    )
                    .on_hover_text("The gain Apply adds to the selection");
                    ui.data_mut(|d| d.insert_temp(id, gain_db));
                    if button_pill(ui, "Apply", false, apply_width).clicked() {
                        op = Some(EditOp::Gain(gain_db));
                    }
                });
            });
        });
        if let (Some(op), Some(tv)) = (op, take.as_mut()) {
            apply_edit(tv, op);
        }
    })
    .0
}

/// Undo, Save and Revert, each active only when it can act.
fn draw_take_pane(
    ui: &mut egui::Ui,
    cx: &PaneCtx,
    take: &mut Option<TakeView>,
    action: &mut Option<crate::RecorderPanelAction>,
    height: f32,
    width: Option<f32>,
) -> egui::Rect {
    let state = WidgetState::active_if(cx.facts.has_take);
    titled_pane_in_state(ui, "Take", state, height, width, |ui| {
        let pill_width = pill_width_for(ui, &["Undo", "Save", "Revert"]);
        let facts = cx.facts;
        if state_pill(ui, "Undo", facts.has_undo, pill_width).clicked() {
            if let Some(tv) = take.as_mut() {
                undo(tv);
            }
        }
        if state_pill(ui, "Save", facts.dirty, pill_width)
            .on_hover_text("Save Edited Take")
            .clicked()
        {
            if let Some(tv) = take.as_mut() {
                if let Err(e) = save_take(tv) {
                    *action = Some(crate::RecorderPanelAction::ShowError(e));
                }
            }
        }
        if state_pill(ui, "Revert", facts.dirty || facts.has_undo, pill_width)
            .on_hover_text("Discard all in-memory edits, reloading the take fresh from disk.")
            .clicked()
        {
            let path = cx
                .last_take
                .cloned()
                .or_else(|| take.as_ref().map(|tv| tv.path.clone()));
            if let Some(path) = path {
                *take = None;
                ensure_take_view(take, &path);
            }
        }
    })
    .0
}

/// Detect (with the count found) and Slice, and the sensitivity knob (0..1
/// in egui memory) on the floor.
fn draw_slice_pane(
    ui: &mut egui::Ui,
    cx: &PaneCtx,
    take: &mut Option<TakeView>,
    action: &mut Option<crate::RecorderPanelAction>,
    height: f32,
    width: Option<f32>,
) -> egui::Rect {
    let state = WidgetState::active_if(cx.facts.has_take);
    titled_pane_in_state(ui, "Slice", state, height, width, |ui| {
        let pill_width = pill_width_for(ui, &["Detect", "Slice"]);
        let found_width = text_width(ui, FOUND_SAMPLE, egui::TextStyle::Body).ceil();
        let thresh_id = egui::Id::new((cx.salt, "recorder_hitpoint_thresh"));
        let mut threshold = ui
            .data(|d| d.get_temp::<f32>(thresh_id))
            .unwrap_or(SENS_DEFAULT);
        let mut found = cx.facts.hitpoints;
        ui.horizontal(|ui| {
            if button_pill(ui, "Detect", false, pill_width)
                .on_hover_text(
                    "Find transients (attack onsets) in the take, marked on the waveform.",
                )
                .clicked()
            {
                if let Some(tv) = take.as_mut() {
                    tv.hitpoint_sensitivity = threshold;
                    tv.hitpoints = detect_hitpoints(&tv.asset, threshold);
                    found = tv.hitpoints.len();
                }
            }
            let (rect, _) =
                ui.allocate_exact_size(egui::vec2(found_width, PILL_HEIGHT), egui::Sense::hover());
            ui.painter().text(
                rect.left_center(),
                egui::Align2::LEFT_CENTER,
                format!("{found} found"),
                egui::TextStyle::Body.resolve(ui.style()),
                ui.visuals().text_color(),
            );
        });
        if state_pill(ui, "Slice", found > 0, pill_width)
            .on_hover_text("Add every inter-hitpoint span to the sample library as its own slice.")
            .clicked()
        {
            if let Some(tv) = take.as_mut() {
                *action = Some(
                    match ensure_saved(tv).and_then(|_| slice_at_hitpoints(tv, cx.output_dir)) {
                        Ok(paths) => crate::RecorderPanelAction::SliceToLibrary(paths),
                        Err(e) => crate::RecorderPanelAction::ShowError(e),
                    },
                );
            }
        }
        push_to_floor(ui, PILL_HEIGHT, |ui| {
            ui.horizontal(|ui| {
                ui.label("Sens");
                let accent = ui.visuals().selection.bg_fill;
                knob_ui(
                    ui,
                    thresh_id.with("knob"),
                    &mut threshold,
                    SENS_RANGE.0,
                    SENS_RANGE.1,
                    KnobSize::M,
                    SENS_DEFAULT,
                    KnobFormat::Percent {
                        hundred_percent_at: 1.0,
                    },
                    Some(egui::Color32::BLACK),
                    Some(accent),
                )
                .on_hover_text("Hitpoint sensitivity: how readily a change counts as an onset");
            });
        });
        ui.data_mut(|d| d.insert_temp(thresh_id, threshold));
    })
    .0
}

/// Send to the sample library (the take, or the selection) or load the
/// take or selection onto a Sample track through the cursor.
fn draw_send_pane(
    ui: &mut egui::Ui,
    cx: &PaneCtx,
    take: &mut Option<TakeView>,
    action: &mut Option<crate::RecorderPanelAction>,
    height: f32,
    width: Option<f32>,
) -> egui::Rect {
    let state = WidgetState::active_if(cx.facts.has_take);
    titled_pane_in_state(ui, "Send", state, height, width, |ui| {
        let facts = cx.facts;
        let pill_width = pill_width_for(ui, &["Take", "Selection"]);
        let load_width =
            pill_width_for(ui, &["Load onto track"]).max(2.0 * pill_width + PILL_SPACING);
        ui.label("Library");
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = PILL_SPACING;
            if button_pill(ui, "Take", false, pill_width)
                .on_hover_text("Add the whole take to the sample library.")
                .clicked()
            {
                if let Some(tv) = take.as_mut() {
                    *action = Some(match ensure_saved(tv) {
                        Ok(()) => crate::RecorderPanelAction::AddToLibrary(tv.path.clone()),
                        Err(e) => crate::RecorderPanelAction::ShowError(e),
                    });
                }
            }
            if state_pill(ui, "Selection", facts.narrowed, pill_width)
                .on_hover_text(
                    "Trim to the selected region (drag the markers above) and add just that \
                     part to the sample library.",
                )
                .clicked()
            {
                if let Some(tv) = take.as_ref() {
                    *action = Some(
                        match export_selection(
                            &tv.asset,
                            facts.selection,
                            cx.output_dir,
                            "Recording selection",
                        ) {
                            Ok(path) => crate::RecorderPanelAction::AddToLibrary(path),
                            Err(e) => crate::RecorderPanelAction::ShowError(e),
                        },
                    );
                }
            }
        });
        // Not a real drag-and-drop: a drag can't cross from this OS window
        // into another, so this loads the clip into the cursor
        // (`loaded_clip`) for a click on a Sample track's lane.
        let hover = if facts.narrowed {
            "Loads the selection into the cursor — click any Sample track's lane afterward to \
             place it there (and add it to the sample library)."
        } else {
            "Loads the take into the cursor — click any Sample track's lane afterward to place \
             it there (and add it to the sample library)."
        };
        if button_pill(ui, "Load onto track", false, load_width)
            .on_hover_text(hover)
            .clicked()
        {
            if let Some(tv) = take.as_mut() {
                let result = if facts.narrowed {
                    export_selection(
                        &tv.asset,
                        facts.selection,
                        cx.output_dir,
                        "Recording selection",
                    )
                } else {
                    ensure_saved(tv).map(|_| tv.path.clone())
                };
                *action = Some(match result {
                    Ok(path) => crate::RecorderPanelAction::LoadIntoCursor(path),
                    Err(e) => crate::RecorderPanelAction::ShowError(e),
                });
            }
        }
    })
    .0
}

/// The Recorder panel's size, measured once on the probe controls with no
/// take (the size never depends on one), plus the safety margin.
pub(crate) fn measure_panel_size() -> egui::Vec2 {
    static MEASURED: OnceLock<egui::Vec2> = OnceLock::new();
    measure_once(&MEASURED, |ui| {
        let slot = probe_effect_slot("Recorder", probe_controls());
        let inputs = probe_inputs(&slot);
        draw_panes(ui, &inputs, &mut None, &mut None).size
            + egui::Vec2::splat(MEASURED_SIZE_SAFETY_MARGIN)
    })
}

/// A probe slot's inputs: no status, no take, the playhead at 0.
fn probe_inputs(slot: &Arc<effects::EffectSlot>) -> PanelInputs<'_> {
    static MAP: crate::tempo_map::TempoMap = crate::tempo_map::TempoMap::flat(120.0);
    PanelInputs {
        slot,
        status: None,
        last_take: None,
        output_dir: Path::new(""),
        map: &MAP,
        meter: crate::time_signature::TimeSignature::COMMON,
        playhead_beats: 0.0,
    }
}

/// The Recorder's params, as the plugin declares them.
fn probe_controls() -> Vec<effects::EffectControl> {
    probe_controls_from([
        ("Arm", 0.0, 1.0, 0.0),
        ("Input Mode", 0.0, 3.0, 0.0),
        ("Punch In Enabled", 0.0, 1.0, 0.0),
        ("Punch In Beat", 0.0, 100_000.0, 0.0),
        ("Punch Out Enabled", 0.0, 1.0, 0.0),
        ("Punch Out Beat", 0.0, 100_000.0, 0.0),
    ])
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
                    &crate::tempo_map::TempoMap::flat(120.0),
                    crate::time_signature::TimeSignature::COMMON,
                    0.0,
                    false,
                );
            });
        })
    }

    #[test]
    fn undo_in_the_take_toolbar_completes_and_undoes() {
        let _serial = lock_take_view_tests();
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

    fn draw(ui: &mut egui::Ui, slot: &Arc<effects::EffectSlot>) {
        let meter = crate::time_signature::TimeSignature::COMMON;
        draw_panel(
            ui,
            slot,
            None,
            &crate::tempo_map::TempoMap::flat(120.0),
            meter,
            8.0,
            false,
        );
    }

    /// Every pill (Arm, the four Input Modes, both punches and their Nows,
    /// Capture, the six edits, Apply, Undo, Save, Revert, Detect, Slice,
    /// Take, Selection, Load and Snap) is a standard borderless pill.
    #[test]
    fn every_pill_is_borderless() {
        let _serial = lock_take_view_tests();
        let slot = probe_effect_slot("Recorder", probe_controls());
        super::super::panel_probe::assert_pills_are_borderless(26, |ui| draw(ui, &slot));
    }

    /// Punch In's "Now" is inactive while Punch In is off: a click sets
    /// nothing; with Punch In on it sets the beat to the playhead.
    #[test]
    fn now_is_inactive_while_its_punch_is_off() {
        let _serial = lock_take_view_tests();
        for enabled in [false, true] {
            let slot = probe_effect_slot("Recorder", probe_controls());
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

#[cfg(test)]
mod probe_vs_plugin_tests {
    /// `probe_controls` mirrors the real plugin's params.
    #[test]
    fn the_probe_matches_the_bundled_plugin() {
        super::super::panel_probe::assert_probe_matches_bundled_plugin(
            "Slim Recorder",
            &super::probe_controls(),
        );
    }
}

/// The panes drawn through `draw_panes` with a take of their own (never
/// the global `TAKE_VIEW`, which another test fills meanwhile).
#[cfg(test)]
mod pane_tests {
    use super::*;
    use crate::ui::panel_probe::{
        accent_frame, find_text, hover_and_click, shape_colours, PROBE_ACCENT,
    };

    /// A take view of a short sine, decoded from a file only this test
    /// writes.
    fn take_of(name: &str) -> (Option<TakeView>, PathBuf) {
        let wav = std::env::temp_dir().join(format!(
            "slimphonic_recorder_panes_{name}_{}.wav",
            std::process::id()
        ));
        let samples: Vec<f32> = (0..9600).map(|i| (i as f32 * 0.01).sin() * 0.5).collect();
        wav_writer::write_wav_f32(&wav, 2, 48_000, &samples).unwrap();
        let mut take = None;
        ensure_take_view(&mut take, &wav);
        (take, wav)
    }

    struct Panel {
        slot: Arc<effects::EffectSlot>,
        status: Option<crate::plugin_readouts::RecorderReadout>,
        take: Option<TakeView>,
        action: Option<crate::RecorderPanelAction>,
    }

    impl Panel {
        fn new(take: Option<TakeView>) -> Self {
            Self {
                slot: probe_effect_slot("Recorder", probe_controls()),
                status: None,
                take,
                action: None,
            }
        }

        fn draw(&mut self, ui: &mut egui::Ui) -> PanesOutput {
            let mut inputs = probe_inputs(&self.slot);
            inputs.status = self.status;
            draw_panes(ui, &inputs, &mut self.take, &mut self.action)
        }
    }

    fn shapes_of(panel: &mut Panel) -> (Vec<egui::epaint::ClippedShape>, PanesOutput) {
        let ctx = crate::fonts::context();
        let mut output = None;
        let out = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| output = Some(panel.draw(ui)));
        });
        (out.shapes, output.unwrap())
    }

    /// Hovers and clicks `label`'s centre in `panel`; returns whether the
    /// hovered frame painted an active pill's hover tint there (the pane's
    /// own plate is the plain accent, so only the tint tells).
    fn click(panel: &mut Panel, label: &str) -> bool {
        let (shapes, _) = shapes_of(panel);
        let rect = find_text(&shapes, label).unwrap_or_else(|| panic!("{label} is drawn"));
        let ctx = crate::fonts::context();
        let mut draw = |ui: &mut egui::Ui| {
            panel.draw(ui);
        };
        // egui hit-tests against the previous frame's widgets.
        accent_frame(&ctx, Vec::new(), &mut draw);
        let painted = hover_and_click(&ctx, rect.center(), &mut draw);
        let tint = crate::theme::muted_accent(PROBE_ACCENT);
        painted.iter().any(|shape| {
            shape.visual_bounding_rect().intersects(rect) && shape_colours(shape).contains(&tint)
        })
    }

    #[test]
    fn the_panes_read_record_punch_capture_then_edit_take_slice_send() {
        let (take, wav) = take_of("headings");
        let (shapes, out) = shapes_of(&mut Panel::new(take));
        std::fs::remove_file(wav).ok();
        let rows: [&[&str]; 2] = [
            &["RECORD", "PUNCH", "CAPTURE"],
            &["EDIT", "TAKE", "SLICE", "SEND"],
        ];
        let panes: [&[egui::Rect]; 2] = [&out.row1, &out.row2];
        for (headings, panes) in rows.iter().zip(panes) {
            for (heading, pane) in headings.iter().zip(panes) {
                let text = find_text(&shapes, heading).unwrap_or_else(|| panic!("{heading}"));
                assert!(pane.contains_rect(text), "{heading} heads its pane");
            }
        }
    }

    /// Each row's panes are one height and top, and both rows end level
    /// with the take display (plot and meter), with a take and without.
    #[test]
    fn each_rows_panes_are_equally_tall_and_the_rows_end_level_with_the_display() {
        let (take, wav) = take_of("rows");
        for take in [None, take] {
            let (_, out) = shapes_of(&mut Panel::new(take));
            let row1: &[egui::Rect] = &out.row1;
            let row2: &[egui::Rect] = &out.row2;
            for row in [row1, row2] {
                for pane in row {
                    assert!((pane.height() - row[0].height()).abs() < 0.5, "{row:?}");
                    assert!((pane.top() - row[0].top()).abs() < 0.5, "{row:?}");
                }
                let end = row[row.len() - 1].right();
                assert!(
                    (end - out.display.right()).abs() < 0.5,
                    "{end} vs {:?}",
                    out.display
                );
                assert!((row[0].left() - out.display.left()).abs() < 0.5);
            }
        }
        std::fs::remove_file(wav).ok();
    }

    /// Without a take, Trim, Detect and Send's Take are inactive: no hover
    /// tint, and a click asks for nothing.
    #[test]
    fn without_a_take_trim_detect_and_send_do_nothing() {
        let mut panel = Panel::new(None);
        for label in ["Trim", "Detect", "Take", "Load onto track"] {
            assert!(!click(&mut panel, label), "{label} looks inactive");
            assert!(panel.action.is_none(), "{label} asked for nothing");
        }
    }

    /// With the whole take selected the edit ops are inactive: Trim leaves
    /// the take as it is; with a narrowed selection it trims.
    #[test]
    fn without_a_narrowed_selection_trim_is_a_no_op() {
        let (take, wav) = take_of("trim");
        let mut panel = Panel::new(take);
        let frames = panel.take.as_ref().unwrap().asset.frame_count();
        assert!(!click(&mut panel, "Trim"));
        let tv = panel.take.as_ref().unwrap();
        assert!(tv.undo_stack.is_empty() && tv.asset.frame_count() == frames);

        panel.take.as_mut().unwrap().selection = (0.25, 0.75);
        assert!(click(&mut panel, "Trim"));
        let tv = panel.take.as_ref().unwrap();
        assert_eq!(tv.undo_stack.len(), 1);
        assert!(tv.asset.frame_count() < frames);
        std::fs::remove_file(wav).ok();
    }

    /// Save does nothing on a clean take (the deleted file stays gone)
    /// and writes a dirty one back.
    #[test]
    fn save_is_inert_unless_the_take_is_dirty() {
        let (take, wav) = take_of("save");
        let mut panel = Panel::new(take);
        std::fs::remove_file(&wav).unwrap();
        assert!(!click(&mut panel, "Save"));
        assert!(!wav.exists(), "a clean take is not written");

        apply_edit(panel.take.as_mut().unwrap(), EditOp::Reverse);
        assert!(panel.take.as_ref().unwrap().dirty);
        assert!(click(&mut panel, "Save"));
        assert!(wav.exists(), "a dirty take is written back");
        assert!(!panel.take.as_ref().unwrap().dirty);
        std::fs::remove_file(wav).ok();
    }

    /// While a take records, Capture is inactive and a click asks for
    /// nothing; idle, a click reaches the plugin (a probe slot has none,
    /// so it reports that it couldn't capture).
    #[test]
    fn capture_is_inert_while_recording() {
        for recording in [true, false] {
            let mut panel = Panel::new(None);
            panel.status = Some(crate::plugin_readouts::RecorderReadout {
                state: if recording { 2 } else { 0 },
                frames_captured: 0,
                peak_level: 0.0,
                overrun_count: 0,
                pre_roll_seconds: 20.0,
            });
            let label = capture_label(20.0);
            assert_eq!(click(&mut panel, &label), !recording);
            assert_eq!(panel.action.is_some(), !recording, "recording: {recording}");
        }
    }

    /// While a take records the Input Mode pills are inactive (a click
    /// changes nothing); otherwise a click sets the mode.
    #[test]
    fn input_mode_is_inert_while_recording() {
        for recording in [true, false] {
            let mut panel = Panel::new(None);
            panel.status = Some(crate::plugin_readouts::RecorderReadout {
                state: if recording { 2 } else { 0 },
                frames_captured: 0,
                peak_level: 0.0,
                overrun_count: 0,
                pre_roll_seconds: 20.0,
            });
            click(&mut panel, "Sum");
            let mode = find_control(&panel.slot.controls, "Input Mode").unwrap();
            let want = if recording { 0.0 } else { 1.0 };
            assert_eq!(mode.value.get(), want, "recording: {recording}");
        }
    }

    /// `measure_panel_size` is the drawn panel's size (plus the safety
    /// margin), with a take or without, recording or not.
    #[test]
    fn the_measured_size_is_the_drawn_panels_with_and_without_a_take() {
        let measured = measure_panel_size() - egui::Vec2::splat(MEASURED_SIZE_SAFETY_MARGIN);
        let (take, wav) = take_of("size");
        let mut narrowed = take_of("size_narrowed").0;
        if let Some(tv) = narrowed.as_mut() {
            tv.selection = (0.2, 0.4);
            tv.dirty = true;
        }
        for (take, recording) in [(None, false), (take, false), (narrowed, true)] {
            let mut panel = Panel::new(take);
            if recording {
                panel.status = Some(crate::plugin_readouts::RecorderReadout {
                    state: 2,
                    frames_captured: 123_456_789,
                    peak_level: 0.5,
                    overrun_count: 3,
                    pre_roll_seconds: 20.0,
                });
            }
            let (_, out) = shapes_of(&mut panel);
            assert!(
                (out.size - measured).length() < 0.5,
                "{:?} vs {measured:?}",
                out.size
            );
        }
        std::fs::remove_file(wav).ok();
        let narrowed_wav = std::env::temp_dir().join(format!(
            "slimphonic_recorder_panes_size_narrowed_{}.wav",
            std::process::id()
        ));
        std::fs::remove_file(narrowed_wav).ok();
    }

    /// The heading rules fit their panes.
    #[test]
    fn every_heading_rule_fits_inside_its_pane() {
        let (take, wav) = take_of("rules");
        let mut panel = Panel::new(take);
        let rules = crate::ui::panel_probe::heading_rules_in(None, |ui| {
            panel.draw(ui);
        });
        assert!(rules >= 7, "{rules}");
        std::fs::remove_file(wav).ok();
    }
}

#[cfg(test)]
mod hitpoint_tests {
    use super::*;

    #[test]
    fn the_recorder_still_finds_the_four_hits_of_the_click_take() {
        let rate = 48_000u32;
        let mut mono = vec![0.0f32; rate as usize * 3];
        let clicks = [4800usize, 40_000, 80_000, 120_000];
        let mut seed = 3u32;
        for &at in &clicks {
            for k in 0..144 {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let noise = (seed >> 8) as f32 / (1u32 << 23) as f32 - 1.0;
                mono[at + k] = noise * 0.9 * (1.0 - k as f32 / 144.0);
            }
        }
        let interleaved: Vec<f32> = mono.iter().flat_map(|&s| [s, s]).collect();
        let asset = sample_asset::SampleAsset::new(2, rate, interleaved);
        let found = detect_hitpoints(&asset, SENS_DEFAULT);
        assert_eq!(found.len(), 4, "{found:?}");
        for (f, at) in found.iter().zip(clicks) {
            assert!(
                (f * mono.len() as f32 - at as f32).abs() <= 256.0,
                "{f} {at}"
            );
        }
    }
}
