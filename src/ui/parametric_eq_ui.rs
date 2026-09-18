//! The Parametric EQ's dedicated editor panel: a frequency-response
//! graph with a draggable token per band, a readout for the selected
//! band, and the two global gain knobs. An ordinary egui panel over the
//! same `EffectControl` atomics as the generic panel. Each band's (type,
//! freq, gain, Q, slope) lives at `band * 5 + <0..5>`, mirroring the
//! plugin's layout by convention (a cdylib can't be imported); never
//! reorder `FILTER_KIND_ORDER` here without reordering it there.

use crate::lock::LockIgnorePoison;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use eframe::egui;

use crate::effects::{EffectControl, SpectrumRing, SpectrumTap};
use crate::{name_color, theme};
use biquad::{BiquadCoeffs, FilterKind, FilterParams};

use super::widgets::{
    drag_axis_value, heat_color, labeled_knob_control_sized, KnobFormat, KnobSize,
};

const BAND_COUNT: usize = 7;
const SLOT_TYPE: usize = 0;
const SLOT_FREQ: usize = 1;
const SLOT_GAIN: usize = 2;
const SLOT_Q: usize = 3;
const SLOT_SLOPE: usize = 4;
const SLOTS_PER_BAND: usize = 5;

/// Column width for the selected band's Freq/Gain/Q row ("Freq"/"Gain"
/// at `KnobSize::L`, measured).
const BAND_KNOB_WIDTH_FACTOR: f32 = 1.3;
/// For Input/Output Gain ("Output Gain" measured), shared so both line
/// up.
const GLOBAL_KNOB_WIDTH_FACTOR: f32 = 3.0;

const FREQ_MIN_HZ: f32 = 20.0;
const FREQ_MAX_HZ: f32 = 20_000.0;
const GAIN_MIN_DB: f32 = -24.0;
const GAIN_MAX_DB: f32 = 24.0;
const Q_MIN: f32 = 0.1;
const Q_MAX: f32 = 18.0;

/// Analyzer FFT size; the top of the 2048–4096 range for finer
/// resolution, still cheap once per redraw.
const SPECTRUM_FFT_SIZE: usize = 4096;
/// A display-only gain for the analyzer: broadband material's per-bin
/// level reads tens of dB below a full-scale sine's, so this re-centers
/// it within the EQ curve's ±24dB axis.
const SPECTRUM_DISPLAY_GAIN_DB: f32 = 36.0;
/// Instant attack, timed release for the displayed spectrum.
const SPECTRUM_DECAY_DB_PER_SECOND: f32 = 20.0;

const BAND_ZONE_NAMES: [&str; BAND_COUNT] = [
    "Sub", "Bass", "Low Mid", "Mid", "High Mid", "Presence", "Air",
];
/// Must match `FILTER_KIND_ORDER` in `plugins/slimphonic_parametric_eq/
/// src/lib.rs` exactly — see this module's own doc comment.
const FILTER_KIND_ORDER: [FilterKind; 7] = [
    FilterKind::LowPass,
    FilterKind::HighPass,
    FilterKind::BandPass,
    FilterKind::Notch,
    FilterKind::Peaking,
    FilterKind::LowShelf,
    FilterKind::HighShelf,
];

#[derive(Clone, Copy, PartialEq)]
enum BandType {
    Off,
    Filter(FilterKind),
}

impl BandType {
    fn from_param_value(v: f32) -> Self {
        let step = v.round() as i64;
        if step <= 0 {
            BandType::Off
        } else {
            match FILTER_KIND_ORDER.get((step - 1) as usize) {
                Some(&kind) => BandType::Filter(kind),
                None => BandType::Filter(*FILTER_KIND_ORDER.last().unwrap()),
            }
        }
    }
    fn to_param_value(self) -> f32 {
        match self {
            BandType::Off => 0.0,
            BandType::Filter(kind) => {
                1.0 + FILTER_KIND_ORDER
                    .iter()
                    .position(|&k| k == kind)
                    .unwrap_or(0) as f32
            }
        }
    }
    fn label(self) -> &'static str {
        match self {
            BandType::Off => "Off",
            BandType::Filter(FilterKind::LowPass) => "Low Pass",
            BandType::Filter(FilterKind::HighPass) => "High Pass",
            BandType::Filter(FilterKind::BandPass) => "Band Pass",
            BandType::Filter(FilterKind::Notch) => "Notch",
            BandType::Filter(FilterKind::Peaking) => "Peaking",
            BandType::Filter(FilterKind::LowShelf) => "Low Shelf",
            BandType::Filter(FilterKind::HighShelf) => "High Shelf",
        }
    }
    /// Only Peaking/Low/High Shelf use gain; other tokens are pinned to
    /// the 0dB line.
    fn uses_gain(self) -> bool {
        matches!(
            self,
            BandType::Filter(FilterKind::Peaking)
                | BandType::Filter(FilterKind::LowShelf)
                | BandType::Filter(FilterKind::HighShelf)
        )
    }
    fn uses_slope(self) -> bool {
        matches!(
            self,
            BandType::Filter(FilterKind::LowPass) | BandType::Filter(FilterKind::HighPass)
        )
    }
}

/// One band's current values, read fresh each frame; plain data.
#[derive(Clone, Copy)]
struct BandValues {
    kind: BandType,
    freq_hz: f32,
    gain_db: f32,
    q: f32,
    slope_stages: usize,
}

fn band_control(controls: &[EffectControl], band: usize, slot: usize) -> &EffectControl {
    &controls[band * SLOTS_PER_BAND + slot]
}

fn read_band(controls: &[EffectControl], band: usize) -> BandValues {
    BandValues {
        kind: BandType::from_param_value(band_control(controls, band, SLOT_TYPE).value.get()),
        freq_hz: band_control(controls, band, SLOT_FREQ).value.get(),
        gain_db: band_control(controls, band, SLOT_GAIN).value.get(),
        q: band_control(controls, band, SLOT_Q).value.get(),
        slope_stages: band_control(controls, band, SLOT_SLOPE)
            .value
            .get()
            .round()
            .clamp(1.0, biquad::MAX_CASCADE_STAGES as f32) as usize,
    }
}

fn band_color(band: usize) -> egui::Color32 {
    name_color::color_for_name(&format!("EQ Band {}", band + 1))
}

// --- graph coordinate mapping ---

fn freq_to_x(freq_hz: f32, rect: egui::Rect) -> f32 {
    let t = (freq_hz.max(FREQ_MIN_HZ).log10() - FREQ_MIN_HZ.log10())
        / (FREQ_MAX_HZ.log10() - FREQ_MIN_HZ.log10());
    rect.left() + t.clamp(0.0, 1.0) * rect.width()
}
fn x_to_freq(x: f32, rect: egui::Rect) -> f32 {
    let t = ((x - rect.left()) / rect.width()).clamp(0.0, 1.0);
    10f32.powf(FREQ_MIN_HZ.log10() + t * (FREQ_MAX_HZ.log10() - FREQ_MIN_HZ.log10()))
}
fn db_to_y(db: f32, rect: egui::Rect) -> f32 {
    let t = (db - GAIN_MIN_DB) / (GAIN_MAX_DB - GAIN_MIN_DB);
    rect.bottom() - t.clamp(0.0, 1.0) * rect.height()
}
fn y_to_db(y: f32, rect: egui::Rect) -> f32 {
    let t = ((rect.bottom() - y) / rect.height()).clamp(0.0, 1.0);
    GAIN_MIN_DB + t * (GAIN_MAX_DB - GAIN_MIN_DB)
}

/// The summed response of every active band at `freq_hz`, in dB (series
/// bands multiply, so dB sums); `Off` bands contribute nothing.
fn combined_response_db(bands: &[BandValues; BAND_COUNT], freq_hz: f32, sample_rate: f32) -> f32 {
    bands
        .iter()
        .filter_map(|b| match b.kind {
            BandType::Off => None,
            BandType::Filter(kind) => {
                let coeffs = BiquadCoeffs::from_params(
                    &FilterParams {
                        kind,
                        freq_hz: b.freq_hz,
                        gain_db: b.gain_db,
                        q: b.q,
                    },
                    sample_rate,
                );
                // A cascaded slope multiplies its stopband attenuation per
                // stage, so sum that many copies.
                let stages = if b.kind.uses_slope() {
                    b.slope_stages
                } else {
                    1
                };
                Some(coeffs.magnitude_response_db(freq_hz, sample_rate) * stages as f32)
            }
        })
        .sum()
}

/// The selected band, local UI state in `ui.memory()` keyed by slot id.
fn selected_band_id(slot_id: u64) -> egui::Id {
    egui::Id::new(("parametric_eq_selected_band", slot_id))
}

/// The analyzer's Pre/Post toggles, independent so both can show at once.
#[derive(Clone, Copy, PartialEq, Default)]
struct AnalyzerToggles {
    pre: bool,
    post: bool,
}

impl AnalyzerToggles {
    fn any(self) -> bool {
        self.pre || self.post
    }
}

fn analyzer_toggles_id(slot_id: u64) -> egui::Id {
    egui::Id::new(("parametric_eq_analyzer_toggles", slot_id))
}
/// Pre and Post animate independently, so each has its own smoothed
/// state.
fn smoothed_spectrum_id(slot_id: u64, pre: bool) -> egui::Id {
    egui::Id::new(("parametric_eq_smoothed_spectrum", slot_id, pre))
}

/// How the analyzer renders; defaults to `Histogram`.
#[derive(Clone, Copy, PartialEq, Default)]
enum DisplayMode {
    Curve,
    #[default]
    Histogram,
    Heatmap,
}

fn display_mode_id(slot_id: u64) -> egui::Id {
    egui::Id::new(("parametric_eq_display_mode", slot_id))
}

/// The Hann window, computed once.
fn spectrum_window() -> &'static [f32] {
    static WINDOW: std::sync::OnceLock<Vec<f32>> = std::sync::OnceLock::new();
    WINDOW
        .get_or_init(|| fft::hann_window(SPECTRUM_FFT_SIZE))
        .as_slice()
}

/// Pulls the latest `SPECTRUM_FFT_SIZE` samples from `ring`, runs the
/// FFT and folds it into `smoothed` with the ballistics; untouched until
/// the ring has filled.
fn update_smoothed_spectrum(
    ring: &std::sync::Mutex<SpectrumRing>,
    smoothed: &mut Vec<f32>,
    dt: f32,
) {
    let mut samples = vec![0.0_f32; SPECTRUM_FFT_SIZE];
    let n = ring.lock_ignore_poison().copy_latest(&mut samples);
    if n < SPECTRUM_FFT_SIZE {
        return;
    }
    let raw = fft::magnitude_spectrum_db(&samples, spectrum_window());
    if smoothed.len() != raw.len() {
        *smoothed = raw;
        return;
    }
    let decay = (SPECTRUM_DECAY_DB_PER_SECOND * dt).max(0.0);
    for (s, r) in smoothed.iter_mut().zip(raw.iter()) {
        *s = if *r > *s { *r } else { (*s - decay).max(*r) };
    }
}

/// The analyzer overlay: a translucent filled area plus an outline,
/// drawn under the EQ curve. `base_color` is Pre's or Post's tint.
fn draw_curve_spectrum(
    painter: &egui::Painter,
    rect: egui::Rect,
    spectrum_db: &[f32],
    sample_rate: f32,
    base_color: egui::Color32,
) {
    if spectrum_db.len() < 2 {
        return;
    }
    let bin_hz = sample_rate / SPECTRUM_FFT_SIZE as f32;
    let fill = base_color.gamma_multiply(0.35);
    let stroke_color = base_color.gamma_multiply(0.8);

    // Bin 0 (DC) is skipped — it has no meaningful frequency to plot on
    // a log axis.
    let points: Vec<egui::Pos2> = (1..spectrum_db.len())
        .map(|bin| {
            let freq = bin as f32 * bin_hz;
            egui::pos2(
                freq_to_x(freq, rect),
                db_to_y(spectrum_db[bin] + SPECTRUM_DISPLAY_GAIN_DB, rect),
            )
        })
        .collect();

    let mut mesh = egui::epaint::Mesh::default();
    for pair in points.windows(2) {
        let base = mesh.vertices.len() as u32;
        mesh.colored_vertex(pair[0], fill);
        mesh.colored_vertex(pair[1], fill);
        mesh.colored_vertex(egui::pos2(pair[1].x, rect.bottom()), fill);
        mesh.colored_vertex(egui::pos2(pair[0].x, rect.bottom()), fill);
        mesh.indices
            .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    painter.add(egui::Shape::mesh(mesh));
    painter.add(egui::Shape::line(
        points,
        egui::Stroke::new(1.0_f32, stroke_color),
    ));
}

/// `spectrum_db` at an arbitrary `freq_hz` by linear interpolation
/// between bins, so log-spaced resampling stays smooth in the bass.
fn spectrum_db_at(spectrum_db: &[f32], sample_rate: f32, freq_hz: f32) -> f32 {
    if spectrum_db.len() < 2 {
        return spectrum_db.first().copied().unwrap_or(f32::NEG_INFINITY);
    }
    let bin_hz = sample_rate / SPECTRUM_FFT_SIZE as f32;
    let pos = (freq_hz / bin_hz).clamp(0.0, (spectrum_db.len() - 1) as f32);
    let lo = pos.floor() as usize;
    let hi = (lo + 1).min(spectrum_db.len() - 1);
    let frac = pos - lo as f32;
    spectrum_db[lo] * (1.0 - frac) + spectrum_db[hi] * frac
}

/// Log-spaced buckets for the Histogram and Heatmap modes.
const DISPLAY_BUCKET_COUNT: usize = 144;

/// Resamples `spectrum_db` onto `DISPLAY_BUCKET_COUNT` buckets evenly
/// spaced in x.
fn bucket_spectrum_for_display(
    spectrum_db: &[f32],
    sample_rate: f32,
    rect: egui::Rect,
    out: &mut [f32; DISPLAY_BUCKET_COUNT],
) {
    for (i, o) in out.iter_mut().enumerate() {
        let x = rect.left() + (i as f32 + 0.5) / DISPLAY_BUCKET_COUNT as f32 * rect.width();
        let freq = x_to_freq(x, rect);
        *o = spectrum_db_at(spectrum_db, sample_rate, freq);
    }
}

/// The Histogram mode: log-spaced bars.
fn draw_histogram(
    painter: &egui::Painter,
    rect: egui::Rect,
    buckets: &[f32; DISPLAY_BUCKET_COUNT],
    base_color: egui::Color32,
) {
    let fill = base_color.gamma_multiply(0.55);
    let bar_width = rect.width() / DISPLAY_BUCKET_COUNT as f32;
    for (i, &db) in buckets.iter().enumerate() {
        let x0 = rect.left() + i as f32 * bar_width;
        // A small gap between bars (80% fill) so they read as discrete
        // bars rather than a solid block.
        let x1 = x0 + bar_width * 0.8;
        let y = db_to_y(db + SPECTRUM_DISPLAY_GAIN_DB, rect);
        painter.rect_filled(
            egui::Rect::from_min_max(egui::pos2(x0, y), egui::pos2(x1, rect.bottom())),
            0.0,
            fill,
        );
    }
}

/// Heatmap history rows and the push interval; together the seconds of
/// scrolling history.
const HEATMAP_HISTORY_ROWS: usize = 64;
const HEATMAP_ROW_INTERVAL_SECONDS: f32 = 0.05;

/// The Heatmap mode's scrolling history, newest last; `Arc<Mutex>` so
/// `ui.memory`'s clone-on-read only bumps a refcount.
#[derive(Clone)]
struct HeatmapHistory(Arc<Mutex<HeatmapHistoryInner>>);

struct HeatmapHistoryInner {
    rows: VecDeque<[f32; DISPLAY_BUCKET_COUNT]>,
    seconds_since_last_row: f32,
}

impl HeatmapHistory {
    fn new() -> Self {
        Self(Arc::new(Mutex::new(HeatmapHistoryInner {
            rows: VecDeque::with_capacity(HEATMAP_HISTORY_ROWS),
            seconds_since_last_row: HEATMAP_ROW_INTERVAL_SECONDS,
        })))
    }

    /// Pushes a row if enough time has passed, dropping the oldest.
    fn maybe_push_row(&self, buckets: [f32; DISPLAY_BUCKET_COUNT], dt: f32) {
        let mut inner = self.0.lock_ignore_poison();
        inner.seconds_since_last_row += dt;
        if inner.seconds_since_last_row < HEATMAP_ROW_INTERVAL_SECONDS {
            return;
        }
        inner.seconds_since_last_row = 0.0;
        if inner.rows.len() >= HEATMAP_HISTORY_ROWS {
            inner.rows.pop_front();
        }
        inner.rows.push_back(buckets);
    }
}

fn heatmap_history_id(slot_id: u64) -> egui::Id {
    egui::Id::new(("parametric_eq_heatmap_history", slot_id))
}

/// The Heatmap mode: a waterfall, oldest at the top, one quad per cell.
fn draw_heatmap(painter: &egui::Painter, rect: egui::Rect, history: &HeatmapHistoryInner) {
    if history.rows.is_empty() {
        return;
    }
    let row_h = rect.height() / HEATMAP_HISTORY_ROWS as f32;
    let col_w = rect.width() / DISPLAY_BUCKET_COUNT as f32;
    let mut mesh = egui::epaint::Mesh::default();
    // Newest row at the bottom, a fixed per-row height so rows don't
    // stretch as the history fills.
    for (age, row) in history.rows.iter().rev().enumerate() {
        let row_from_bottom = age as f32;
        if row_from_bottom >= HEATMAP_HISTORY_ROWS as f32 {
            break;
        }
        let y1 = rect.bottom() - row_from_bottom * row_h;
        let y0 = y1 - row_h;
        for (col, &db) in row.iter().enumerate() {
            let x0 = rect.left() + col as f32 * col_w;
            let x1 = x0 + col_w;
            let norm =
                ((db + SPECTRUM_DISPLAY_GAIN_DB) - GAIN_MIN_DB) / (GAIN_MAX_DB - GAIN_MIN_DB);
            let color = heat_color(norm);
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

/// `controls` indices past the bands: Input Gain, Output Gain, Mode,
/// Precision, in the plugin's `GLOBAL_PARAM_IDS` order.
const PARAM_INPUT_GAIN_INDEX: usize = BAND_COUNT * SLOTS_PER_BAND;
const PARAM_OUTPUT_GAIN_INDEX: usize = BAND_COUNT * SLOTS_PER_BAND + 1;
const PARAM_MODE_INDEX: usize = BAND_COUNT * SLOTS_PER_BAND + 2;
const PARAM_PRECISION_INDEX: usize = BAND_COUNT * SLOTS_PER_BAND + 3;
const PRECISION_LABELS: [&str; 3] = ["Low", "Med", "High"];

pub(crate) fn draw_panel(
    ui: &mut egui::Ui,
    slot_id: u64,
    controls: &[EffectControl],
    sample_rate: u32,
    spectrum_tap: Option<&Arc<SpectrumTap>>,
) {
    if controls.len() < BAND_COUNT * SLOTS_PER_BAND + 4 {
        // Only if the plugin's param list drifts from this panel; the host
        // tests guard the shipped plugin.
        ui.weak("This plugin's parameter list doesn't match what this panel expects.");
        return;
    }
    let sample_rate = sample_rate.max(1) as f32;
    let bands: [BandValues; BAND_COUNT] = std::array::from_fn(|i| read_band(controls, i));

    let mut selected: usize = ui
        .memory(|m| m.data.get_temp(selected_band_id(slot_id)))
        .unwrap_or(0);

    // --- spectrum analyzer: I/O monitor + display-mode selectors, ballistics update ---
    let mut spectrum_pre: Option<Vec<f32>> = None;
    let mut spectrum_post: Option<Vec<f32>> = None;
    let mut display_mode = DisplayMode::default();
    let mut heatmap: Option<HeatmapHistory> = None;
    let dt = ui.input(|i| i.stable_dt).min(0.05);
    if let Some(tap) = spectrum_tap {
        let mut toggles: AnalyzerToggles = ui
            .memory(|m| m.data.get_temp(analyzer_toggles_id(slot_id)))
            .unwrap_or_default();
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.add_space(8.0);
            ui.label("Analyzer:");
            // Independent toggles: Pre as a grey background layer, Post in
            // blue on top.
            if ui.selectable_label(toggles.pre, "Pre").clicked() {
                toggles.pre = !toggles.pre;
            }
            if ui.selectable_label(toggles.post, "Post").clicked() {
                toggles.post = !toggles.post;
            }
            if toggles.any() {
                ui.add_space(16.0);
                ui.label("Display:");
                display_mode = ui
                    .memory(|m| m.data.get_temp(display_mode_id(slot_id)))
                    .unwrap_or_default();
                for (mode, label) in [
                    (DisplayMode::Curve, "Curve"),
                    (DisplayMode::Histogram, "Histogram"),
                    (DisplayMode::Heatmap, "Heatmap"),
                ] {
                    if ui.selectable_label(display_mode == mode, label).clicked() {
                        display_mode = mode;
                    }
                }
                ui.memory_mut(|m| m.data.insert_temp(display_mode_id(slot_id), display_mode));
            }
        });
        ui.memory_mut(|m| m.data.insert_temp(analyzer_toggles_id(slot_id), toggles));

        if toggles.any() {
            if toggles.pre {
                let mut smoothed: Vec<f32> = ui
                    .memory(|m| m.data.get_temp(smoothed_spectrum_id(slot_id, true)))
                    .unwrap_or_default();
                update_smoothed_spectrum(&tap.pre, &mut smoothed, dt);
                ui.memory_mut(|m| {
                    m.data
                        .insert_temp(smoothed_spectrum_id(slot_id, true), smoothed.clone())
                });
                spectrum_pre = Some(smoothed);
            }
            if toggles.post {
                let mut smoothed: Vec<f32> = ui
                    .memory(|m| m.data.get_temp(smoothed_spectrum_id(slot_id, false)))
                    .unwrap_or_default();
                update_smoothed_spectrum(&tap.post, &mut smoothed, dt);
                ui.memory_mut(|m| {
                    m.data
                        .insert_temp(smoothed_spectrum_id(slot_id, false), smoothed.clone())
                });
                spectrum_post = Some(smoothed);
            }
            // Keep repainting while the analyzer is on so it animates.
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(16));

            if display_mode == DisplayMode::Heatmap {
                let history: HeatmapHistory = ui
                    .memory(|m| m.data.get_temp(heatmap_history_id(slot_id)))
                    .unwrap_or_else(HeatmapHistory::new);
                ui.memory_mut(|m| {
                    m.data
                        .insert_temp(heatmap_history_id(slot_id), history.clone())
                });
                heatmap = Some(history);
            }
        }
    }

    ui.add_space(4.0);
    let (graph_rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), 360.0),
        egui::Sense::hover(),
    );
    draw_graph(
        ui,
        graph_rect,
        &bands,
        sample_rate,
        &mut selected,
        controls,
        spectrum_pre.as_deref(),
        spectrum_post.as_deref(),
        display_mode,
        heatmap.as_ref(),
        dt,
    );
    ui.memory_mut(|m| m.data.insert_temp(selected_band_id(slot_id), selected));

    ui.add_space(8.0);
    ui.separator();
    draw_band_readout(ui, controls, selected, bands[selected]);

    ui.separator();
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        labeled_knob_control_sized(ui, "Input Gain", ("eq_input_gain", slot_id), &controls[PARAM_INPUT_GAIN_INDEX], KnobSize::L, KnobFormat::Raw { decimals: 1, suffix: " dB" }, GLOBAL_KNOB_WIDTH_FACTOR);
        ui.add_space(16.0);
        labeled_knob_control_sized(ui, "Output Gain", ("eq_output_gain", slot_id), &controls[PARAM_OUTPUT_GAIN_INDEX], KnobSize::L, KnobFormat::Raw { decimals: 1, suffix: " dB" }, GLOBAL_KNOB_WIDTH_FACTOR);
        ui.add_space(24.0);
        ui.separator();
        ui.add_space(8.0);

        // Standard/Linear Phase.
        let mode_control = &controls[PARAM_MODE_INDEX];
        let is_linear_phase = mode_control.value.get() >= 0.5;
        ui.vertical(|ui| {
            ui.label("Mode");
            ui.horizontal(|ui| {
                if ui.selectable_label(!is_linear_phase, "Standard").clicked() {
                    mode_control.value.set(0.0);
                }
                if ui.selectable_label(is_linear_phase, "Linear Phase").on_hover_text("FFT block convolution — zero phase distortion, at the cost of added latency and a tendency toward pre-ringing on steep settings.").clicked() {
                    mode_control.value.set(1.0);
                }
            });
        });

        // Precision only means anything in Linear Phase mode.
        if is_linear_phase {
            ui.add_space(16.0);
            let precision_control = &controls[PARAM_PRECISION_INDEX];
            let current_precision = precision_control.value.get().round() as i32;
            ui.vertical(|ui| {
                ui.label("Precision").on_hover_text("Longer = lower latency's opposite: better low-frequency accuracy, at the cost of more added latency.");
                ui.horizontal(|ui| {
                    for (i, &label) in PRECISION_LABELS.iter().enumerate() {
                        if ui.selectable_label(current_precision == i as i32, label).clicked() {
                            precision_control.value.set(i as f32);
                        }
                    }
                });
            });
        }
    });
    ui.add_space(6.0);
}

#[allow(clippy::too_many_arguments)]
fn draw_graph(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    bands: &[BandValues; BAND_COUNT],
    sample_rate: f32,
    selected: &mut usize,
    controls: &[EffectControl],
    spectrum_pre: Option<&[f32]>,
    spectrum_post: Option<&[f32]>,
    display_mode: DisplayMode,
    heatmap: Option<&HeatmapHistory>,
    dt: f32,
) {
    let painter = ui.painter_at(rect);
    let visuals = ui.visuals().clone();
    painter.rect_filled(rect, 2.0, visuals.extreme_bg_color);
    // Post keeps its blue; Pre reuses the Sampler's dim-background grey,
    // the same "reference behind the live trace" role.
    let post_color = theme::palette().waveform_selected;
    let pre_color = name_color::lighten_toward_white(visuals.panel_fill, 0.2);

    // Log-frequency gridlines and zone labels, cosmetic only; bands drag
    // freely across zones.
    for &f in &[
        20.0, 50.0, 100.0, 200.0, 500.0, 1_000.0, 2_000.0, 5_000.0, 10_000.0, 20_000.0,
    ] {
        let x = freq_to_x(f, rect);
        painter.line_segment(
            [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
            egui::Stroke::new(1.0_f32, visuals.weak_text_color().gamma_multiply(0.5)),
        );
        let label = if f >= 1000.0 {
            format!("{:.0}k", f / 1000.0)
        } else {
            format!("{f:.0}")
        };
        painter.text(
            egui::pos2(x + 2.0, rect.bottom() - 2.0),
            egui::Align2::LEFT_BOTTOM,
            label,
            egui::FontId::proportional(9.0),
            visuals.weak_text_color(),
        );
    }
    // The 0dB line reads as the graph's own horizon — every other gain
    // gridline is a lighter, unlabeled reference.
    for db in [-24.0, -12.0, 0.0, 12.0, 24.0] {
        let y = db_to_y(db, rect);
        let stroke = if db == 0.0 {
            egui::Stroke::new(1.2_f32, visuals.weak_text_color())
        } else {
            egui::Stroke::new(1.0_f32, visuals.weak_text_color().gamma_multiply(0.35))
        };
        painter.line_segment(
            [egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)],
            stroke,
        );
        painter.text(
            egui::pos2(rect.left() + 2.0, y),
            egui::Align2::LEFT_BOTTOM,
            format!("{db:+.0}"),
            egui::FontId::proportional(9.0),
            visuals.weak_text_color(),
        );
    }

    match display_mode {
        // Pre first (background), Post on top.
        DisplayMode::Curve => {
            if let Some(spectrum_db) = spectrum_pre {
                draw_curve_spectrum(&painter, rect, spectrum_db, sample_rate, pre_color);
            }
            if let Some(spectrum_db) = spectrum_post {
                draw_curve_spectrum(&painter, rect, spectrum_db, sample_rate, post_color);
            }
        }
        DisplayMode::Histogram => {
            if let Some(spectrum_db) = spectrum_pre {
                let mut buckets = [0.0_f32; DISPLAY_BUCKET_COUNT];
                bucket_spectrum_for_display(spectrum_db, sample_rate, rect, &mut buckets);
                draw_histogram(&painter, rect, &buckets, pre_color);
            }
            if let Some(spectrum_db) = spectrum_post {
                let mut buckets = [0.0_f32; DISPLAY_BUCKET_COUNT];
                bucket_spectrum_for_display(spectrum_db, sample_rate, rect, &mut buckets);
                draw_histogram(&painter, rect, &buckets, post_color);
            }
        }
        DisplayMode::Heatmap => {
            // Two overlaid heatmaps would be noise: Post wins when both are
            // on.
            if let (Some(spectrum_db), Some(history)) = (spectrum_post.or(spectrum_pre), heatmap) {
                let mut buckets = [0.0_f32; DISPLAY_BUCKET_COUNT];
                bucket_spectrum_for_display(spectrum_db, sample_rate, rect, &mut buckets);
                history.maybe_push_row(buckets, dt);
                {
                    let inner = history.0.lock_ignore_poison();
                    draw_heatmap(&painter, rect, &inner);
                }
            }
        }
    }

    // The combined response, sampled evenly in x (log frequency) so the
    // screen-space resolution is constant; cheap even at 480.
    const CURVE_SAMPLES: usize = 480;
    let points: Vec<egui::Pos2> = (0..CURVE_SAMPLES)
        .map(|i| {
            let x = rect.left() + i as f32 / (CURVE_SAMPLES - 1) as f32 * rect.width();
            let freq = x_to_freq(x, rect);
            let db = combined_response_db(bands, freq, sample_rate)
                .clamp(GAIN_MIN_DB - 4.0, GAIN_MAX_DB + 4.0);
            egui::pos2(x, db_to_y(db, rect))
        })
        .collect();
    painter.add(egui::Shape::line(
        points,
        egui::Stroke::new(2.0_f32, theme::palette().clip_fill),
    ));

    painter.rect_stroke(
        rect,
        2.0,
        egui::Stroke::new(1.0_f32, visuals.weak_text_color()),
    );

    // One draggable token per band, drawn after the curve so tokens
    // always sit on top of it.
    let pointer_pos = ui.ctx().input(|i| i.pointer.interact_pos());
    for (band, &b) in bands.iter().enumerate() {
        let x = freq_to_x(b.freq_hz, rect);
        let y = if b.kind.uses_gain() {
            db_to_y(b.gain_db, rect)
        } else {
            db_to_y(0.0, rect)
        };
        let is_off = b.kind == BandType::Off;
        let color = band_color(band);
        let token_size = if *selected == band { 16.0 } else { 12.0 };
        let token_rect =
            egui::Rect::from_center_size(egui::pos2(x, y), egui::Vec2::splat(token_size + 10.0));
        let id = ui.id().with(("eq_band_token", band));
        let response = ui.interact(token_rect, id, egui::Sense::click_and_drag());

        if response.dragged() {
            let delta = response.drag_delta();
            let new_freq = drag_axis_value(x, delta.x, rect.left()..=rect.right(), |sx| {
                x_to_freq(sx, rect)
            })
            .clamp(FREQ_MIN_HZ, FREQ_MAX_HZ);
            band_control(controls, band, SLOT_FREQ).value.set(new_freq);
            if b.kind.uses_gain() {
                let new_gain = drag_axis_value(y, delta.y, rect.top()..=rect.bottom(), |sy| {
                    y_to_db(sy, rect)
                })
                .clamp(GAIN_MIN_DB, GAIN_MAX_DB);
                band_control(controls, band, SLOT_GAIN).value.set(new_gain);
            }
        }
        if response.hovered() {
            let scroll = ui.ctx().input(|i| i.smooth_scroll_delta.y);
            if scroll.abs() > 0.0 {
                let new_q = (b.q * (1.0 + scroll * 0.01)).clamp(Q_MIN, Q_MAX);
                band_control(controls, band, SLOT_Q).value.set(new_q);
            }
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }
        if response.clicked() {
            *selected = band;
        }
        draw_type_menu(&response, band, b.kind, controls);

        let fill = if is_off {
            visuals.widgets.inactive.bg_fill
        } else {
            color
        };
        painter.circle_filled(egui::pos2(x, y), token_size / 2.0, fill);
        painter.circle_stroke(
            egui::pos2(x, y),
            token_size / 2.0,
            egui::Stroke::new(
                if *selected == band { 2.5_f32 } else { 1.0_f32 },
                visuals.text_color(),
            ),
        );
        painter.text(
            egui::pos2(x, y),
            egui::Align2::CENTER_CENTER,
            format!("{}", band + 1),
            egui::FontId::proportional(9.0),
            visuals.text_color(),
        );

        if let Some(pos) = pointer_pos {
            if response.hovered() && !response.dragged() {
                let text = format!(
                    "Band {}: {} — {:.0} Hz, {:+.1} dB, Q {:.2}",
                    band + 1,
                    b.kind.label(),
                    b.freq_hz,
                    b.gain_db,
                    b.q
                );
                painter.text(
                    pos + egui::vec2(12.0, 12.0),
                    egui::Align2::LEFT_TOP,
                    text,
                    egui::FontId::proportional(11.0),
                    visuals.strong_text_color(),
                );
            }
        }
    }
}

/// Right-click (or double-click) a token: type selection plus a Slope
/// submenu for Low/High Pass.
fn draw_type_menu(
    response: &egui::Response,
    band: usize,
    current: BandType,
    controls: &[EffectControl],
) {
    response.context_menu(|ui| {
        ui.set_min_width(140.0);
        if ui
            .selectable_label(current == BandType::Off, "Off")
            .clicked()
        {
            band_control(controls, band, SLOT_TYPE)
                .value
                .set(BandType::Off.to_param_value());
        }
        ui.separator();
        for &kind in &FILTER_KIND_ORDER {
            let t = BandType::Filter(kind);
            if ui.selectable_label(current == t, t.label()).clicked() {
                band_control(controls, band, SLOT_TYPE)
                    .value
                    .set(t.to_param_value());
            }
        }
        if current.uses_slope() {
            ui.separator();
            ui.weak("Slope");
            let current_stages = band_control(controls, band, SLOT_SLOPE)
                .value
                .get()
                .round()
                .clamp(1.0, biquad::MAX_CASCADE_STAGES as f32)
                as usize;
            for stages in 1..=biquad::MAX_CASCADE_STAGES {
                if ui
                    .selectable_label(current_stages == stages, format!("{} dB/oct", stages * 12))
                    .clicked()
                {
                    band_control(controls, band, SLOT_SLOPE)
                        .value
                        .set(stages as f32);
                }
            }
        }
    });
}

/// The selected band's numeric readout, editable independent of
/// dragging.
fn draw_band_readout(
    ui: &mut egui::Ui,
    controls: &[EffectControl],
    band: usize,
    values: BandValues,
) {
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        ui.strong(format!("Band {} — {}", band + 1, BAND_ZONE_NAMES[band]));
        ui.add_space(12.0);
        labeled_knob_control_sized(
            ui,
            "Freq",
            ("eq_band_freq", band),
            band_control(controls, band, SLOT_FREQ),
            KnobSize::L,
            KnobFormat::Raw {
                decimals: 0,
                suffix: " Hz",
            },
            BAND_KNOB_WIDTH_FACTOR,
        );
        ui.add_enabled_ui(values.kind.uses_gain(), |ui| {
            labeled_knob_control_sized(
                ui,
                "Gain",
                ("eq_band_gain", band),
                band_control(controls, band, SLOT_GAIN),
                KnobSize::L,
                KnobFormat::Raw {
                    decimals: 1,
                    suffix: " dB",
                },
                BAND_KNOB_WIDTH_FACTOR,
            );
        });
        labeled_knob_control_sized(
            ui,
            "Q",
            ("eq_band_q", band),
            band_control(controls, band, SLOT_Q),
            KnobSize::L,
            KnobFormat::Raw {
                decimals: 2,
                suffix: "",
            },
            BAND_KNOB_WIDTH_FACTOR,
        );
        ui.add_space(8.0);
        ui.label(format!("Type: {}", values.kind.label()))
            .on_hover_text("Right-click a band's token on the graph to change its type or slope.");
    });
}
