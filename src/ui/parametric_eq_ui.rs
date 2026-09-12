//! The Parametric EQ's own dedicated editor panel (`plans/F.ParametricEq.md`
//! phase 3) — reached via `effects_ui::draw_effect_editor_window`'s
//! plugin-id dispatch, the same pattern `triwave_ui` uses on the
//! instrument side. A frequency-response graph with one draggable token
//! per band, a numeric readout for whichever band is selected, and the
//! two global gain knobs.
//!
//! Deliberately drawn as an ordinary egui panel inside Slimphony's own
//! process, not the plugin's own native window (`clap.gui`/
//! `embedded_gui.rs`'s X11 embedding) — that machinery exists for
//! hosting a *third-party* plugin's own rendering, which this app has no
//! control over. For a bundled plugin we author ourselves, there's
//! nothing to embed: this panel reads/writes the exact same
//! `effects::EffectControl` atomics `draw_effect_editor_window`'s
//! generic slider fallback already does, so it's really just a richer
//! view over the same live state, no different in kind from
//! `triwave_ui`'s own dedicated instrument panel.
//!
//! Every band's own (type, freq, gain, Q, slope) lives at a fixed
//! `slot.controls` index (`band * 5 + <0..5>`) — this mirrors, but
//! deliberately doesn't import, the plugin's own `SLOT_*`/
//! `FILTER_KIND_ORDER` layout (`plugins/slimphony_parametric_eq/src/
//! lib.rs`): a cdylib isn't meant to be depended on as an `rlib`, so the
//! two sides agree on this fixed layout by convention, the same way the
//! plugin's own `clap.params` ids and this app's `clap_host.rs` already
//! agree on the wider CLAP ABI without sharing source. Never reorder
//! `FILTER_KIND_ORDER` here without reordering it there too.

use std::sync::Arc;

use eframe::egui;

use crate::effects::{EffectControl, SpectrumRing, SpectrumTap};
use crate::{name_color, theme};
use biquad::{BiquadCoeffs, FilterKind, FilterParams};

use super::widgets::{labeled_knob_control, KnobFormat, KnobSize};

const BAND_COUNT: usize = 7;
const SLOT_TYPE: usize = 0;
const SLOT_FREQ: usize = 1;
const SLOT_GAIN: usize = 2;
const SLOT_Q: usize = 3;
const SLOT_SLOPE: usize = 4;
const SLOTS_PER_BAND: usize = 5;

const FREQ_MIN_HZ: f32 = 20.0;
const FREQ_MAX_HZ: f32 = 20_000.0;
const GAIN_MIN_DB: f32 = -24.0;
const GAIN_MAX_DB: f32 = 24.0;
const Q_MIN: f32 = 0.1;
const Q_MAX: f32 = 18.0;

/// FFT size for the spectrum analyzer (`plans/F.ParametricEq.md` phase
/// 4) — inside the plan's own 2048–4096 range; 2048 keeps the per-frame
/// FFT cheap since this runs on the GUI thread once per redraw, not on
/// a fixed STFT hop.
const SPECTRUM_FFT_SIZE: usize = 2048;
/// A fixed visual gain applied only to the spectrum analyzer's own
/// display, never to the underlying audio: broadband program material
/// spreads its total energy across hundreds of bins, so its per-bin
/// level reads tens of dB quieter than a single full-scale sine's own
/// bin — which is what 0dB means on this axis, per `fft::
/// magnitude_spectrum_db`'s own normalization. This just re-centers
/// typical material within the same ±24dB axis the EQ curve already
/// uses, rather than giving the analyzer a second, differently-scaled
/// axis of its own.
const SPECTRUM_DISPLAY_GAIN_DB: f32 = 36.0;
/// Bounded, asymmetric ballistics for the displayed spectrum — instant
/// attack (a new peak shows immediately), timed release (this many dB
/// per second) so the trace doesn't flicker frame to frame. Same order
/// of magnitude as `metering::VU_DECAY_DB_PER_SECOND`.
const SPECTRUM_DECAY_DB_PER_SECOND: f32 = 20.0;

const BAND_ZONE_NAMES: [&str; BAND_COUNT] = ["Sub", "Bass", "Low Mid", "Mid", "High Mid", "Presence", "Air"];
/// Must match `FILTER_KIND_ORDER` in `plugins/slimphony_parametric_eq/
/// src/lib.rs` exactly — see this module's own doc comment.
const FILTER_KIND_ORDER: [FilterKind; 7] =
    [FilterKind::LowPass, FilterKind::HighPass, FilterKind::BandPass, FilterKind::Notch, FilterKind::Peaking, FilterKind::LowShelf, FilterKind::HighShelf];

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
            BandType::Filter(kind) => 1.0 + FILTER_KIND_ORDER.iter().position(|&k| k == kind).unwrap_or(0) as f32,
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
    /// Peaking/Low/High Shelf are the only types `biquad::FilterParams
    /// ::gain_db` actually uses — every other type's own curve never
    /// moves with gain at all, so a token of that type is drawn pinned
    /// to the 0dB line rather than at whatever its (musically
    /// meaningless) stored gain value happens to be.
    fn uses_gain(self) -> bool {
        matches!(self, BandType::Filter(FilterKind::Peaking) | BandType::Filter(FilterKind::LowShelf) | BandType::Filter(FilterKind::HighShelf))
    }
    fn uses_slope(self) -> bool {
        matches!(self, BandType::Filter(FilterKind::LowPass) | BandType::Filter(FilterKind::HighPass))
    }
}

/// One band's own current values, read fresh from `slot.controls` every
/// frame — plain data, no `Arc`s of its own, so the drawing/interaction
/// code below can freely compute with it without re-reading atomics
/// mid-calculation.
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
        slope_stages: band_control(controls, band, SLOT_SLOPE).value.get().round().clamp(1.0, biquad::MAX_CASCADE_STAGES as f32) as usize,
    }
}

fn band_color(band: usize) -> egui::Color32 {
    name_color::color_for_name(&format!("EQ Band {}", band + 1))
}

// --- graph coordinate mapping ---

fn freq_to_x(freq_hz: f32, rect: egui::Rect) -> f32 {
    let t = (freq_hz.max(FREQ_MIN_HZ).log10() - FREQ_MIN_HZ.log10()) / (FREQ_MAX_HZ.log10() - FREQ_MIN_HZ.log10());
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

/// The combined (summed) response of every active band at `freq_hz`, in
/// dB — bands are in series, and dB is already logarithmic, so summing
/// each active band's own analytical response is equivalent to
/// multiplying their linear gains together. `Off` bands contribute
/// nothing, the same as the plugin's own `process()` simply skipping
/// them.
fn combined_response_db(bands: &[BandValues; BAND_COUNT], freq_hz: f32, sample_rate: f32) -> f32 {
    bands
        .iter()
        .filter_map(|b| match b.kind {
            BandType::Off => None,
            BandType::Filter(kind) => {
                let coeffs = BiquadCoeffs::from_params(&FilterParams { kind, freq_hz: b.freq_hz, gain_db: b.gain_db, q: b.q }, sample_rate);
                // A cascaded Low/High Pass slope multiplies its own
                // stopband attenuation by however many stages it has —
                // see `biquad`'s own `cascaded_stages_multiply_
                // attenuation_in_the_stopband` test — so the graph sums
                // that many copies of one stage's response, the same
                // total this band's own running `BiquadCascade` produces.
                let stages = if b.kind.uses_slope() { b.slope_stages } else { 1 };
                Some(coeffs.magnitude_response_db(freq_hz, sample_rate) * stages as f32)
            }
        })
        .sum()
}

/// Which band (if any) this panel's own graph currently has selected —
/// purely local UI state, persisted in `ui.memory()` keyed by the
/// effect slot's own id, the same way any other transient, per-widget
/// interaction state in this app is kept (see e.g. `ui/tracks.rs`'s own
/// drag-state).
fn selected_band_id(slot_id: u64) -> egui::Id {
    egui::Id::new(("parametric_eq_selected_band", slot_id))
}

/// The spectrum analyzer's I/O monitor selector (`plans/F.ParametricEq.md`
/// phase 4) — matches Parametric EQ 2's own off/pre/post toggle.
#[derive(Clone, Copy, PartialEq, Default)]
enum MonitorMode {
    #[default]
    Off,
    Pre,
    Post,
}

fn monitor_mode_id(slot_id: u64) -> egui::Id {
    egui::Id::new(("parametric_eq_monitor_mode", slot_id))
}
fn smoothed_spectrum_id(slot_id: u64) -> egui::Id {
    egui::Id::new(("parametric_eq_smoothed_spectrum", slot_id))
}

/// The Hann window used for every STFT frame, computed once rather than
/// every redraw — cheap either way at this size, but there's no reason
/// to redo it.
fn spectrum_window() -> &'static [f32] {
    static WINDOW: std::sync::OnceLock<Vec<f32>> = std::sync::OnceLock::new();
    WINDOW.get_or_init(|| fft::hann_window(SPECTRUM_FFT_SIZE)).as_slice()
}

/// Pulls the latest `SPECTRUM_FFT_SIZE` samples out of `ring`, runs the
/// FFT, and folds the result into `smoothed` with instant-attack/timed-
/// release ballistics (`SPECTRUM_DECAY_DB_PER_SECOND`). Leaves
/// `smoothed` untouched if the ring hasn't filled that far yet — only
/// possible in the first fraction of a second after the tap is created.
fn update_smoothed_spectrum(ring: &std::sync::Mutex<SpectrumRing>, smoothed: &mut Vec<f32>, dt: f32) {
    let mut samples = vec![0.0_f32; SPECTRUM_FFT_SIZE];
    let n = ring.lock().map(|r| r.copy_latest(&mut samples)).unwrap_or(0);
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

/// The pre/post spectrum analyzer overlay: a translucent filled area
/// chart (each bin's magnitude down to the graph floor, same "quad per
/// segment" mesh technique as the mixer's own Master loudness chart)
/// plus a thin outline on top, drawn under the EQ curve so the curve
/// stays readable over it.
fn draw_spectrum(painter: &egui::Painter, rect: egui::Rect, spectrum_db: &[f32], sample_rate: f32) {
    if spectrum_db.len() < 2 {
        return;
    }
    let bin_hz = sample_rate / SPECTRUM_FFT_SIZE as f32;
    let fill = theme::palette().waveform_selected.gamma_multiply(0.35);
    let stroke_color = theme::palette().waveform_selected.gamma_multiply(0.8);

    // Bin 0 (DC) is skipped — it has no meaningful frequency to plot on
    // a log axis.
    let points: Vec<egui::Pos2> = (1..spectrum_db.len())
        .map(|bin| {
            let freq = bin as f32 * bin_hz;
            egui::pos2(freq_to_x(freq, rect), db_to_y(spectrum_db[bin] + SPECTRUM_DISPLAY_GAIN_DB, rect))
        })
        .collect();

    let mut mesh = egui::epaint::Mesh::default();
    for pair in points.windows(2) {
        let base = mesh.vertices.len() as u32;
        mesh.colored_vertex(pair[0], fill);
        mesh.colored_vertex(pair[1], fill);
        mesh.colored_vertex(egui::pos2(pair[1].x, rect.bottom()), fill);
        mesh.colored_vertex(egui::pos2(pair[0].x, rect.bottom()), fill);
        mesh.indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    painter.add(egui::Shape::mesh(mesh));
    painter.add(egui::Shape::line(points, egui::Stroke::new(1.0_f32, stroke_color)));
}

/// `controls` indices past the 7 bands' own — Input Gain, Output Gain,
/// then phase 6's Mode/Precision, matching `lib.rs`'s own
/// `GLOBAL_PARAM_IDS` order.
const PARAM_INPUT_GAIN_INDEX: usize = BAND_COUNT * SLOTS_PER_BAND;
const PARAM_OUTPUT_GAIN_INDEX: usize = BAND_COUNT * SLOTS_PER_BAND + 1;
const PARAM_MODE_INDEX: usize = BAND_COUNT * SLOTS_PER_BAND + 2;
const PARAM_PRECISION_INDEX: usize = BAND_COUNT * SLOTS_PER_BAND + 3;
const PRECISION_LABELS: [&str; 3] = ["Low", "Med", "High"];

pub(crate) fn draw_panel(ui: &mut egui::Ui, slot_id: u64, controls: &[EffectControl], sample_rate: u32, spectrum_tap: Option<&Arc<SpectrumTap>>) {
    if controls.len() < BAND_COUNT * SLOTS_PER_BAND + 4 {
        // A generic slider window's own fallback would look
        // ungracefully empty here too — this only happens if the
        // hosted plugin's own param list ever drifts from what this
        // panel assumes, which `clap_host.rs`'s own tests already guard
        // against for the real, shipped plugin.
        ui.weak("This plugin's parameter list doesn't match what this panel expects.");
        return;
    }
    let sample_rate = sample_rate.max(1) as f32;
    let bands: [BandValues; BAND_COUNT] = std::array::from_fn(|i| read_band(controls, i));

    let mut selected: usize = ui.memory(|m| m.data.get_temp(selected_band_id(slot_id))).unwrap_or(0);

    // --- spectrum analyzer: I/O monitor selector + ballistics update ---
    let mut spectrum_to_draw: Option<Vec<f32>> = None;
    if let Some(tap) = spectrum_tap {
        let mut monitor_mode: MonitorMode = ui.memory(|m| m.data.get_temp(monitor_mode_id(slot_id))).unwrap_or_default();
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.add_space(8.0);
            ui.label("Analyzer:");
            for (mode, label) in [(MonitorMode::Off, "Off"), (MonitorMode::Pre, "Pre"), (MonitorMode::Post, "Post")] {
                if ui.selectable_label(monitor_mode == mode, label).clicked() {
                    monitor_mode = mode;
                }
            }
        });
        ui.memory_mut(|m| m.data.insert_temp(monitor_mode_id(slot_id), monitor_mode));

        if monitor_mode != MonitorMode::Off {
            let dt = ui.input(|i| i.stable_dt).min(0.05);
            let mut smoothed: Vec<f32> = ui.memory(|m| m.data.get_temp(smoothed_spectrum_id(slot_id))).unwrap_or_default();
            let ring = if monitor_mode == MonitorMode::Pre { &tap.pre } else { &tap.post };
            update_smoothed_spectrum(ring, &mut smoothed, dt);
            ui.memory_mut(|m| m.data.insert_temp(smoothed_spectrum_id(slot_id), smoothed.clone()));
            // Keep repainting continuously while the analyzer is on, so
            // its ballistics animate even with no other input driving a
            // redraw — same pattern as a hosted native GUI's own
            // `clap.timer-support` heartbeat (`ui/effects_ui.rs`).
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(16));
            spectrum_to_draw = Some(smoothed);
        }
    }

    ui.add_space(4.0);
    let (graph_rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 360.0), egui::Sense::hover());
    draw_graph(ui, graph_rect, &bands, sample_rate, &mut selected, controls, spectrum_to_draw.as_deref());
    ui.memory_mut(|m| m.data.insert_temp(selected_band_id(slot_id), selected));

    ui.add_space(8.0);
    ui.separator();
    draw_band_readout(ui, controls, selected, bands[selected]);

    ui.separator();
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        labeled_knob_control(ui, "Input Gain", ("eq_input_gain", slot_id), &controls[PARAM_INPUT_GAIN_INDEX], KnobSize::M, KnobFormat::Raw { decimals: 1, suffix: " dB" });
        ui.add_space(16.0);
        labeled_knob_control(ui, "Output Gain", ("eq_output_gain", slot_id), &controls[PARAM_OUTPUT_GAIN_INDEX], KnobSize::M, KnobFormat::Raw { decimals: 1, suffix: " dB" });
        ui.add_space(24.0);
        ui.separator();
        ui.add_space(8.0);

        // Standard/Linear Phase (`plans/F.ParametricEq.md` phase 6) —
        // deliberately deferred here rather than added alongside phases
        // 2/3's own global controls, per the plan's own scope note.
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

        // The precision/window-size sub-setting only means anything
        // once Linear Phase is actually selected — hidden otherwise
        // rather than shown disabled, since Standard mode has no
        // concept of it at all.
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
fn draw_graph(ui: &mut egui::Ui, rect: egui::Rect, bands: &[BandValues; BAND_COUNT], sample_rate: f32, selected: &mut usize, controls: &[EffectControl], spectrum_db: Option<&[f32]>) {
    let painter = ui.painter_at(rect);
    let visuals = ui.visuals().clone();
    painter.rect_filled(rect, 2.0, visuals.extreme_bg_color);

    // Log-frequency gridlines + zone labels along the top, purely
    // cosmetic reference points — bands stay freely draggable to any
    // frequency regardless of which zone they start closest to (see
    // `plans/F.ParametricEq.md`'s own "don't lock a band to its zone").
    for &f in &[20.0, 50.0, 100.0, 200.0, 500.0, 1_000.0, 2_000.0, 5_000.0, 10_000.0, 20_000.0] {
        let x = freq_to_x(f, rect);
        painter.line_segment([egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())], egui::Stroke::new(1.0_f32, visuals.weak_text_color().gamma_multiply(0.5)));
        let label = if f >= 1000.0 { format!("{:.0}k", f / 1000.0) } else { format!("{f:.0}") };
        painter.text(egui::pos2(x + 2.0, rect.bottom() - 2.0), egui::Align2::LEFT_BOTTOM, label, egui::FontId::proportional(9.0), visuals.weak_text_color());
    }
    // The 0dB line reads as the graph's own horizon — every other gain
    // gridline is a lighter, unlabeled reference.
    for db in [-24.0, -12.0, 0.0, 12.0, 24.0] {
        let y = db_to_y(db, rect);
        let stroke = if db == 0.0 { egui::Stroke::new(1.2_f32, visuals.weak_text_color()) } else { egui::Stroke::new(1.0_f32, visuals.weak_text_color().gamma_multiply(0.35)) };
        painter.line_segment([egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)], stroke);
        painter.text(egui::pos2(rect.left() + 2.0, y), egui::Align2::LEFT_BOTTOM, format!("{db:+.0}"), egui::FontId::proportional(9.0), visuals.weak_text_color());
    }

    if let Some(spectrum_db) = spectrum_db {
        draw_spectrum(&painter, rect, spectrum_db, sample_rate);
    }

    // The combined response curve, one polyline sampled evenly across
    // the graph's own pixel width (log-frequency spacing, not linear —
    // sampling in x directly is what makes the curve's own screen-space
    // resolution roughly constant everywhere, unlike sampling evenly in
    // Hz, which would waste most of its points above a few kHz).
    const CURVE_SAMPLES: usize = 240;
    let points: Vec<egui::Pos2> = (0..CURVE_SAMPLES)
        .map(|i| {
            let x = rect.left() + i as f32 / (CURVE_SAMPLES - 1) as f32 * rect.width();
            let freq = x_to_freq(x, rect);
            let db = combined_response_db(bands, freq, sample_rate).clamp(GAIN_MIN_DB - 4.0, GAIN_MAX_DB + 4.0);
            egui::pos2(x, db_to_y(db, rect))
        })
        .collect();
    painter.add(egui::Shape::line(points, egui::Stroke::new(2.0_f32, theme::palette().clip_fill)));

    painter.rect_stroke(rect, 2.0, egui::Stroke::new(1.0_f32, visuals.weak_text_color()));

    // One draggable token per band, drawn after the curve so tokens
    // always sit on top of it.
    let pointer_pos = ui.ctx().input(|i| i.pointer.interact_pos());
    for (band, &b) in bands.iter().enumerate() {
        let x = freq_to_x(b.freq_hz, rect);
        let y = if b.kind.uses_gain() { db_to_y(b.gain_db, rect) } else { db_to_y(0.0, rect) };
        let is_off = b.kind == BandType::Off;
        let color = band_color(band);
        let token_size = if *selected == band { 16.0 } else { 12.0 };
        let token_rect = egui::Rect::from_center_size(egui::pos2(x, y), egui::Vec2::splat(token_size + 10.0));
        let id = ui.id().with(("eq_band_token", band));
        let response = ui.interact(token_rect, id, egui::Sense::click_and_drag());

        if response.dragged() {
            let delta = response.drag_delta();
            let new_x = (x + delta.x).clamp(rect.left(), rect.right());
            band_control(controls, band, SLOT_FREQ).value.set(x_to_freq(new_x, rect).clamp(FREQ_MIN_HZ, FREQ_MAX_HZ));
            if b.kind.uses_gain() {
                let new_y = (y + delta.y).clamp(rect.top(), rect.bottom());
                band_control(controls, band, SLOT_GAIN).value.set(y_to_db(new_y, rect).clamp(GAIN_MIN_DB, GAIN_MAX_DB));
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

        let fill = if is_off { visuals.widgets.inactive.bg_fill } else { color };
        painter.circle_filled(egui::pos2(x, y), token_size / 2.0, fill);
        painter.circle_stroke(egui::pos2(x, y), token_size / 2.0, egui::Stroke::new(if *selected == band { 2.5_f32 } else { 1.0_f32 }, visuals.text_color()));
        painter.text(egui::pos2(x, y), egui::Align2::CENTER_CENTER, format!("{}", band + 1), egui::FontId::proportional(9.0), visuals.text_color());

        if let Some(pos) = pointer_pos {
            if response.hovered() && !response.dragged() {
                let text = format!("Band {}: {} — {:.0} Hz, {:+.1} dB, Q {:.2}", band + 1, b.kind.label(), b.freq_hz, b.gain_db, b.q);
                painter.text(pos + egui::vec2(12.0, 12.0), egui::Align2::LEFT_TOP, text, egui::FontId::proportional(11.0), visuals.strong_text_color());
            }
        }
    }
}

/// Right-click (or double-click — dragging already owns plain
/// click-and-hold) a token: type selection, plus a Slope submenu once
/// Low/High Pass is picked. `egui::Response::context_menu` already only
/// opens on a right-click/long-press by its own convention, matching
/// every other right-click menu in this app (e.g. `ui/tracks.rs`'s own
/// track menus).
fn draw_type_menu(response: &egui::Response, band: usize, current: BandType, controls: &[EffectControl]) {
    response.context_menu(|ui| {
        ui.set_min_width(140.0);
        if ui.selectable_label(current == BandType::Off, "Off").clicked() {
            band_control(controls, band, SLOT_TYPE).value.set(BandType::Off.to_param_value());
        }
        ui.separator();
        for &kind in &FILTER_KIND_ORDER {
            let t = BandType::Filter(kind);
            if ui.selectable_label(current == t, t.label()).clicked() {
                band_control(controls, band, SLOT_TYPE).value.set(t.to_param_value());
            }
        }
        if current.uses_slope() {
            ui.separator();
            ui.weak("Slope");
            let current_stages = band_control(controls, band, SLOT_SLOPE).value.get().round().clamp(1.0, biquad::MAX_CASCADE_STAGES as f32) as usize;
            for stages in 1..=biquad::MAX_CASCADE_STAGES {
                if ui.selectable_label(current_stages == stages, format!("{} dB/oct", stages * 12)).clicked() {
                    band_control(controls, band, SLOT_SLOPE).value.set(stages as f32);
                }
            }
        }
    });
}

/// The selected band's own numeric readout — editable independent of
/// dragging, per `plans/F.ParametricEq.md`'s own "shown/editable in a
/// small readout ... not only via dragging".
fn draw_band_readout(ui: &mut egui::Ui, controls: &[EffectControl], band: usize, values: BandValues) {
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        ui.strong(format!("Band {} — {}", band + 1, BAND_ZONE_NAMES[band]));
        ui.add_space(12.0);
        labeled_knob_control(ui, "Freq", ("eq_band_freq", band), band_control(controls, band, SLOT_FREQ), KnobSize::S, KnobFormat::Raw { decimals: 0, suffix: " Hz" });
        ui.add_enabled_ui(values.kind.uses_gain(), |ui| {
            labeled_knob_control(ui, "Gain", ("eq_band_gain", band), band_control(controls, band, SLOT_GAIN), KnobSize::S, KnobFormat::Raw { decimals: 1, suffix: " dB" });
        });
        labeled_knob_control(ui, "Q", ("eq_band_q", band), band_control(controls, band, SLOT_Q), KnobSize::S, KnobFormat::Raw { decimals: 2, suffix: "" });
        ui.add_space(8.0);
        ui.label(format!("Type: {}", values.kind.label())).on_hover_text("Right-click a band's token on the graph to change its type or slope.");
    });
}
