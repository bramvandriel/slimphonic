//! The Parametric EQ's dedicated editor panel: a frequency-response
//! graph with a draggable token per band, a readout for the selected
//! band, and the Output Gain knob. An ordinary egui panel over the
//! same `EffectControl` atomics as the generic panel. Each band's (type,
//! freq, gain, Q, slope, channel) lives at `band * 6 + <0..6>`, then Output, Mid and Side Gain, mirroring the
//! plugin's layout by convention (a cdylib can't be imported); never
//! reorder `FILTER_KIND_ORDER` here without reordering it there.

use crate::lock::LockIgnorePoison;
use crate::ui::widgets::MenuUntilClosedExt;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use eframe::egui;

use crate::effects::{EffectControl, SpectrumTap, TapLayout};
use crate::{name_color, theme};
use biquad::{FilterKind, FilterParams};

use super::panel_probe::{probe_controls_from, PerScale, MEASURED_SIZE_SAFETY_MARGIN};
use super::widgets::db_format;
use super::widgets::{
    button_pill, drag_axis_value, heat_color, knob_column, knob_control_ui,
    knob_control_ui_in_range, labeled_knob_control_sized, pill_width_padded, widget_state_scope,
    KnobFormat, KnobSize, WidgetState,
};

pub(crate) const BAND_COUNT: usize = 7;
pub(crate) const SLOT_TYPE: usize = 0;
pub(crate) const SLOT_FREQ: usize = 1;
pub(crate) const SLOT_GAIN: usize = 2;
pub(crate) const SLOT_Q: usize = 3;
pub(crate) const SLOT_SLOPE: usize = 4;
/// Stereo, Mid or Side.
pub(crate) const SLOT_CHANNEL: usize = 5;
pub(crate) const SLOTS_PER_BAND: usize = SLOT_CHANNEL + 1;

/// Column width for the selected band's Freq/Gain/Q/Out knobs ("Freq"/
/// "Gain" at `KnobSize::L`, measured).
const BAND_KNOB_WIDTH_FACTOR: f32 = 1.3;
/// Column width for the Type and Slope knobs, whose titles are the
/// current setting ("High Shelf", "-48 dB/oct").
const NAMED_KNOB_WIDTH_FACTOR: f32 = 2.6;
/// Column width for the Channel knob ("Channel" over "Stereo", measured).
const CHANNEL_KNOB_WIDTH_FACTOR: f32 = 2.0;
/// `KnobFormat::StepLabels` tables for the Type knob (indexed by the
/// param value: 0 = Off, then `FILTER_KIND_ORDER`) and the Slope knob
/// (indexed by stage count, so index 0 is never shown).
const TYPE_LABELS: [&str; 8] = [
    "Off",
    "Low Pass",
    "High Pass",
    "Band Pass",
    "Notch",
    "Peaking",
    "Low Shelf",
    "High Shelf",
];
/// The Channel knob's steps (the parameter's values 0, 1, 2).
const CHANNEL_LABELS: [&str; 3] = ["Stereo", "Mid", "Side"];
const SLOPE_LABELS: [&str; 5] = ["", "-12 dB/oct", "-24 dB/oct", "-36 dB/oct", "-48 dB/oct"];

const FREQ_MIN_HZ: f32 = 20.0;
const FREQ_MAX_HZ: f32 = 20_000.0;
/// The graph's gain axis; the plugin clamps every gain param to it.
const GAIN_MIN_DB: f32 = -16.0;
const GAIN_MAX_DB: f32 = 16.0;
/// Labeled, brighter frequency gridlines.
const MAJOR_GRID_HZ: [f32; 10] = [
    20.0, 50.0, 100.0, 200.0, 500.0, 1_000.0, 2_000.0, 5_000.0, 10_000.0, 20_000.0,
];
/// Unlabeled, fainter gridlines at the in-between decade steps.
const MINOR_GRID_HZ: [f32; 18] = [
    30.0, 40.0, 60.0, 70.0, 80.0, 90.0, 300.0, 400.0, 600.0, 700.0, 800.0, 900.0, 3_000.0, 4_000.0,
    6_000.0, 7_000.0, 8_000.0, 9_000.0,
];
/// The named frequency zones written along the graph's top edge (name,
/// lower bound in Hz); each runs to the next one's bound, the last to
/// `FREQ_MAX_HZ`. Cosmetic: nothing snaps to them.
const FREQ_ZONES: [(&str, f32); 6] = [
    ("Sub", FREQ_MIN_HZ),
    ("Bass", 60.0),
    ("Low mid", 250.0),
    ("Mid", 500.0),
    ("High mid", 2_000.0),
    ("Treble", 6_000.0),
];
/// The control row's height: a title line over an `L` knob, measured.
const TOKEN_OFF_GREY: egui::Color32 = egui::Color32::from_gray(110);
const READOUT_ROW_HEIGHT: f32 = 50.0;
/// The zone pills' height, and the gap each keeps to its range's ends
/// (see `FREQ_ZONES`).
const ZONE_PILL_HEIGHT: f32 = 14.0;
const ZONE_PILL_GAP: f32 = 3.0;
/// The zone names' size, and how far the faux-bold second pass is
/// shifted (see `draw_graph`).
const ZONE_FONT_SIZE: f32 = 10.0;
const ZONE_FAUX_BOLD_OFFSET: f32 = 0.6;
/// The least space between two frequency axis labels.
const AXIS_LABEL_GAP: f32 = 4.0;
/// A band's token diameter, and the selected band's.
const TOKEN_SIZE: f32 = 16.0;
const SELECTED_TOKEN_SIZE: f32 = 20.0;

/// The analyzer runs two FFTs per frame over the same ring of recent
/// samples, the way multi-resolution analyzers do: a short one, fine
/// enough above the crossover and quick to react, and a long one for the
/// bass, where the short FFT's bins are too coarse for a 1/24-octave
/// column. Both feed `DISPLAY_COLUMNS` log-spaced columns as band powers
/// (`BandPowers`), which is what every display mode draws.
///
/// The two are cross-faded in power over `CROSSOVER_LOW_HZ`..
/// `CROSSOVER_HIGH_HZ` rather than switched at one frequency: the long
/// window moves four times slower and averages four times as many
/// independent values per band, so a hard switch (it used to sit at
/// 250 Hz) drew a visible seam in movement and, through the instant-
/// attack ballistics, in height. The fade starts where the short FFT can
/// resolve a column on its own (`MIN_BAND_BINS` bins).
const SPECTRUM_FFT_SIZE: usize = 8192;
const SPECTRUM_LOW_FFT_SIZE: usize = 32_768;
const CROSSOVER_LOW_HZ: f32 = 300.0;
const CROSSOVER_HIGH_HZ: f32 = 800.0;
const _: () = assert!(SPECTRUM_LOW_FFT_SIZE <= crate::effects::SPECTRUM_RING_CAPACITY);
/// Log-spaced display columns across the graph, the analyzer's own
/// resolution: one every ~1.5 px at the panel width.
const DISPLAY_COLUMNS: usize = 512;
/// Each column shows the power in this band around its frequency (a
/// Pro-Q-style 1/24-octave smoothing).
const DISPLAY_SMOOTHING_OCTAVES: f32 = 1.0 / 24.0;
/// The narrowest band a column integrates, in bins, where 1/24 octave
/// is narrower than the FFT can resolve: wide enough to take in a tone's
/// whole Hann main lobe wherever it falls between bins, so a tone reads
/// its true level there too, not one bin's scalloped share of it.
const MIN_BAND_BINS: f32 = 3.0;
/// The Histogram's bars sit on semitones tuned to this A4. The DAW has no
/// tuning setting yet; this is the one place to plug it in.
const A4_HZ: f32 = 440.0;
/// The analyzer's own vertical scale, independent of the EQ's gain axis:
/// a full-scale sine (0 dBFS of band power, `BandPowers`) sits at the
/// top of the graph, `ANALYZER_BOTTOM_DB` at the bottom. Not an offset
/// onto the ±dB gain axis: a kick's fundamental is nearly a sine and
/// would shoot off the top.
const ANALYZER_TOP_DB: f32 = 0.0;
const ANALYZER_BOTTOM_DB: f32 = -84.0;
/// Music falls with frequency even per 1/24-octave band (pink noise is
/// flat per band, most mixes fall ~1.5 dB/oct faster); tilting the
/// display up by this much around 1 kHz makes music read roughly level
/// across the graph. 1.5 dB/oct on band power is the familiar 4.5 dB/oct
/// of a per-bin analyzer (SPAN, Pro-Q), whose bins don't widen with
/// frequency the way a band does (+3 dB/oct).
const ANALYZER_TILT_DB_PER_OCT: f32 = 1.5;
const ANALYZER_TILT_PIVOT_HZ: f32 = 1_000.0;
/// Instant attack, timed release for the displayed spectrum.
const SPECTRUM_DECAY_DB_PER_SECOND: f32 = 20.0;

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
    /// The Q knob's span (`biquad::eq_q_range`); an Off band keeps the
    /// param's whole range.
    fn q_range(self) -> (f32, f32) {
        match self {
            BandType::Off => (biquad::EQ_Q_MIN, biquad::EQ_Q_MAX),
            BandType::Filter(kind) => biquad::eq_q_range(kind),
        }
    }
    fn default_q(self) -> f32 {
        match self {
            BandType::Off => 1.0,
            BandType::Filter(kind) => biquad::eq_default_q(kind),
        }
    }
    /// Where the token sits relative to the gain: on the curve at the
    /// band's frequency. A bell peaks at its gain there; a shelf's
    /// frequency is its midpoint, half the gain in dB (a token at the full
    /// gain floated off the curve, far from where it bends); the rest are
    /// pinned to the 0 dB line.
    fn token_gain_factor(self) -> f32 {
        match self {
            BandType::Filter(FilterKind::Peaking) => 1.0,
            BandType::Filter(FilterKind::LowShelf) | BandType::Filter(FilterKind::HighShelf) => 0.5,
            _ => 0.0,
        }
    }
}

/// A band's Q after its type changes from `old` to `new`. Q means a
/// different thing per family (resonance for Low/High Pass, slope for the
/// shelves, bandwidth for the rest; each family has its own
/// `biquad::eq_q_range`): within a family it carries over, clamped;
/// across families it restarts at the new type's default, so a Peaking
/// band's narrow Q doesn't turn into a screaming resonant cut. Off is
/// no family: going to or from it keeps the Q.
fn q_after_type_change(old: BandType, new: BandType, q: f32) -> f32 {
    let (lo, hi) = new.q_range();
    if old == BandType::Off || new == BandType::Off || old.q_range() == new.q_range() {
        q.clamp(lo, hi)
    } else {
        new.default_q()
    }
}

/// Sets band `band`'s type, reseeding its Q per `q_after_type_change`.
fn set_band_type(controls: &[EffectControl], band: usize, old: BandType, new: BandType) {
    crate::parameters::apply_user_edit(
        band_control(controls, band, SLOT_TYPE),
        new.to_param_value(),
    );
    reseed_q_after_type_change(controls, band, old, new);
}

fn reseed_q_after_type_change(
    controls: &[EffectControl],
    band: usize,
    old: BandType,
    new: BandType,
) {
    let q_control = band_control(controls, band, SLOT_Q);
    let q = q_control.value.get();
    let reseeded = q_after_type_change(old, new, q);
    if reseeded != q {
        crate::parameters::apply_user_edit(q_control, reseeded);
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

/// The `controls` index of a band's parameter.
pub(crate) const fn control_index(band: usize, slot: usize) -> usize {
    band * SLOTS_PER_BAND + slot
}

fn band_control(controls: &[EffectControl], band: usize, slot: usize) -> &EffectControl {
    &controls[control_index(band, slot)]
}

/// What the graph and readout draw: the heard values while an Add or Multiply lane moves
/// a control (`EffectControl::shown_value`). Edits start from `value`, not from this.
fn read_band(controls: &[EffectControl], band: usize) -> BandValues {
    let shown = |slot| band_control(controls, band, slot).shown_value();
    BandValues {
        kind: BandType::from_param_value(shown(SLOT_TYPE)),
        freq_hz: shown(SLOT_FREQ),
        gain_db: shown(SLOT_GAIN),
        q: shown(SLOT_Q),
        slope_stages: shown(SLOT_SLOPE)
            .round()
            .clamp(1.0, biquad::MAX_CASCADE_STAGES as f32) as usize,
    }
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

/// A raw per-bin level at `freq_hz` as the analyzer shows it: tilted
/// (`ANALYZER_TILT_DB_PER_OCT`) so the display reads level for natural
/// material.
fn analyzer_display_db(raw_db: f32, freq_hz: f32) -> f32 {
    raw_db + ANALYZER_TILT_DB_PER_OCT * (freq_hz.max(1.0) / ANALYZER_TILT_PIVOT_HZ).log2()
}

/// Where a display level lands on the analyzer's own scale, `0..=1`
/// bottom to top.
fn analyzer_norm(display_db: f32) -> f32 {
    ((display_db - ANALYZER_BOTTOM_DB) / (ANALYZER_TOP_DB - ANALYZER_BOTTOM_DB)).clamp(0.0, 1.0)
}

fn analyzer_db_to_y(display_db: f32, rect: egui::Rect) -> f32 {
    rect.bottom() - analyzer_norm(display_db) * rect.height()
}

/// The active bands as `biquad::eq_curve_db` takes them; `Off` bands
/// contribute nothing.
fn curve_bands(bands: &[BandValues; BAND_COUNT]) -> Vec<biquad::EqCurveBand> {
    bands
        .iter()
        .filter_map(|b| match b.kind {
            BandType::Off => None,
            BandType::Filter(kind) => Some(biquad::EqCurveBand {
                params: FilterParams {
                    kind,
                    freq_hz: b.freq_hz,
                    gain_db: b.gain_db,
                    q: b.q,
                },
                slope_stages: b.slope_stages,
            }),
        })
        .collect()
}

/// The summed response of every active band at `freq_hz`, in dB, from
/// the same `biquad::eq_curve_db` (and so the same sections the plugin
/// runs) that draws the whole curve.
#[cfg(test)]
fn combined_response_db(bands: &[BandValues; BAND_COUNT], freq_hz: f32, sample_rate: f32) -> f32 {
    let mut db = [0.0];
    biquad::eq_curve_db(&curve_bands(bands), sample_rate, &[freq_hz], &mut db);
    db[0]
}

/// The total response the EQ's `controls` describe (every band plus the
/// Output Gain) at each of `freqs_hz`, in dB: what its mini curve shows.
#[cfg(test)]
pub(crate) fn response_from_controls(
    controls: &[EffectControl],
    sample_rate: f32,
    freqs_hz: &[f32],
) -> Vec<f32> {
    let bands: [BandValues; BAND_COUNT] = std::array::from_fn(|band| read_band(controls, band));
    let mut db = vec![0.0; freqs_hz.len()];
    biquad::eq_curve_db(&curve_bands(&bands), sample_rate, freqs_hz, &mut db);
    let output_gain = controls[PARAM_OUTPUT_GAIN_INDEX].value.get();
    db.iter().map(|d| d + output_gain).collect()
}

/// The selected band, local UI state in `ui.memory()` keyed by slot id.
fn selected_band_id(slot_id: u64) -> egui::Id {
    egui::Id::new(("parametric_eq_selected_band", slot_id))
}

/// The analyzer's Pre/Post toggles, independent so both can show at once.
#[derive(Clone, Copy, PartialEq)]
struct AnalyzerToggles {
    pre: bool,
    post: bool,
}

/// A freshly opened EQ shows both, so the EQ's effect reads at a glance.
impl Default for AnalyzerToggles {
    fn default() -> Self {
        Self {
            pre: true,
            post: true,
        }
    }
}

impl AnalyzerToggles {
    fn any(self) -> bool {
        self.pre || self.post
    }
}

fn analyzer_toggles_id(slot_id: u64) -> egui::Id {
    egui::Id::new(("parametric_eq_analyzer_toggles", slot_id))
}
/// One graph's share of a slot's memory (smoothing, heatmap): (slot id, lane), `LANES` per slot.
/// Lane 0 is the single graph or the Mid half, lane 1 the Side half.
type LaneKey = (u64, usize);
const LANES: usize = 2;

/// Pre and Post animate independently, so each has its own smoothed
/// state.
fn smoothed_spectrum_id(key: LaneKey, pre: bool) -> egui::Id {
    egui::Id::new(("parametric_eq_smoothed_spectrum", key, pre))
}

/// How the analyzer renders; defaults to `Curve`.
#[derive(Clone, Copy, PartialEq, Default)]
enum DisplayMode {
    #[default]
    Curve,
    Histogram,
    Heatmap,
}

fn display_mode_id(slot_id: u64) -> egui::Id {
    egui::Id::new(("parametric_eq_display_mode", slot_id))
}

/// A window and twiddles for one FFT length, computed once.
struct FftPlan {
    window: Vec<f32>,
    twiddles: Vec<(f32, f32)>,
    enbw_bins: f32,
}

impl FftPlan {
    fn new(n: usize) -> Self {
        let window = fft::hann_window(n);
        Self {
            enbw_bins: fft::equivalent_noise_bandwidth_bins(&window),
            twiddles: fft::precompute_twiddles(n),
            window,
        }
    }

    fn band_powers(&self, samples: &[f32], sample_rate: f32) -> BandPowers {
        let power = fft::power_spectrum_with_twiddles(samples, &self.window, &self.twiddles);
        let mut cumulative = Vec::with_capacity(power.len() + 1);
        let mut sum = 0.0f64;
        cumulative.push(0.0);
        for &p in &power {
            sum += p as f64;
            cumulative.push(sum);
        }
        BandPowers {
            cumulative,
            bin_hz: sample_rate / samples.len() as f32,
            enbw_bins: self.enbw_bins,
        }
    }
}

/// One FFT's power spectrum, ready to read the power in any band in
/// O(1). A band's power is its bins' summed power over the window's
/// ENBW: the same number for a tone (whose power spreads over ENBW bins)
/// and for noise (whose per-bin power grows with bin width), so both FFT
/// sizes agree on any material and pink noise reads flat.
struct BandPowers {
    /// Running sum of bin powers, `f64` so a quiet treble band isn't lost
    /// subtracting two large sums that include a loud bass.
    cumulative: Vec<f64>,
    bin_hz: f32,
    enbw_bins: f32,
}

impl BandPowers {
    /// The summed power up to `bin` (fractional; bin `k` spans
    /// `k - 0.5..k + 0.5`), linear within a bin so a band edge sliding
    /// across one changes the total smoothly.
    fn cumulative_at(&self, bin: f32) -> f64 {
        let bins = self.cumulative.len() - 1;
        let u = (bin + 0.5).clamp(0.0, bins as f32);
        let k = (u.floor() as usize).min(bins - 1);
        let below = self.cumulative[k];
        below + (self.cumulative[k + 1] - below) * (u - k as f32) as f64
    }

    /// The power in the `DISPLAY_SMOOTHING_OCTAVES` band around
    /// `freq_hz`, widened evenly to `MIN_BAND_BINS` where it's narrower.
    fn around(&self, freq_hz: f32) -> f32 {
        let half = 2f32.powf(DISPLAY_SMOOTHING_OCTAVES / 2.0);
        let mut lo = freq_hz / half / self.bin_hz;
        let mut hi = freq_hz * half / self.bin_hz;
        let pad = (MIN_BAND_BINS - (hi - lo)) / 2.0;
        if pad > 0.0 {
            lo -= pad;
            hi += pad;
        }
        ((self.cumulative_at(hi) - self.cumulative_at(lo)) / self.enbw_bins as f64) as f32
    }
}

/// How much of a column at `freq_hz` comes from the short FFT: none
/// below the crossover, all above, a smoothstep in log frequency between.
fn short_fft_weight(freq_hz: f32) -> f32 {
    let t = ((freq_hz / CROSSOVER_LOW_HZ).log2() / (CROSSOVER_HIGH_HZ / CROSSOVER_LOW_HZ).log2())
        .clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn fft_plan() -> &'static FftPlan {
    static PLAN: std::sync::OnceLock<FftPlan> = std::sync::OnceLock::new();
    PLAN.get_or_init(|| FftPlan::new(SPECTRUM_FFT_SIZE))
}

fn low_fft_plan() -> &'static FftPlan {
    static PLAN: std::sync::OnceLock<FftPlan> = std::sync::OnceLock::new();
    PLAN.get_or_init(|| FftPlan::new(SPECTRUM_LOW_FFT_SIZE))
}

/// Display column `i`'s frequency, log-spaced over the graph's range.
fn column_freq(i: usize) -> f32 {
    let t = (i as f32 + 0.5) / DISPLAY_COLUMNS as f32;
    10f32.powf(FREQ_MIN_HZ.log10() + t * (FREQ_MAX_HZ.log10() - FREQ_MIN_HZ.log10()))
}

/// The fractional column at `freq_hz`; the inverse of `column_freq`.
fn column_index_for(freq_hz: f32) -> f32 {
    let t = (freq_hz.max(FREQ_MIN_HZ).log10() - FREQ_MIN_HZ.log10())
        / (FREQ_MAX_HZ.log10() - FREQ_MIN_HZ.log10());
    t * DISPLAY_COLUMNS as f32 - 0.5
}

fn column_x(i: usize, rect: egui::Rect) -> f32 {
    rect.left() + (i as f32 + 0.5) / DISPLAY_COLUMNS as f32 * rect.width()
}

/// `columns` at an arbitrary frequency, linearly between neighbours.
fn column_value_at(columns: &[f32], freq_hz: f32) -> f32 {
    let pos = column_index_for(freq_hz).clamp(0.0, (columns.len() - 1) as f32);
    let lo = pos.floor() as usize;
    let hi = (lo + 1).min(columns.len() - 1);
    let frac = pos - lo as f32;
    columns[lo] * (1.0 - frac) + columns[hi] * frac
}

/// One frame's display spectrum from the first `n` of `samples` (a
/// `SPECTRUM_LOW_FFT_SIZE` buffer `SpectrumTap::copy_latest` fills
/// oldest-first from the start): both FFTs' band powers, cross-faded,
/// then tilted (`analyzer_display_db`). `None` until a short FFT's worth
/// has arrived; the long FFT joins in once the buffer is full, the short
/// one covering the bass until then.
fn compute_display_spectrum(samples: &[f32], n: usize, sample_rate: f32) -> Option<Vec<f32>> {
    if n < SPECTRUM_FFT_SIZE {
        return None;
    }
    // The newest `SPECTRUM_FFT_SIZE` samples end at `n`, not at the
    // buffer's end, until the tap has filled it.
    let short = fft_plan().band_powers(&samples[n - SPECTRUM_FFT_SIZE..n], sample_rate);
    let long =
        (n >= SPECTRUM_LOW_FFT_SIZE).then(|| low_fft_plan().band_powers(samples, sample_rate));
    Some(
        (0..DISPLAY_COLUMNS)
            .map(|i| {
                let f = column_freq(i);
                let w = if long.is_some() {
                    short_fft_weight(f)
                } else {
                    1.0
                };
                let mut power = 0.0;
                if w > 0.0 {
                    power += w * short.around(f);
                }
                if let Some(long) = long.as_ref().filter(|_| w < 1.0) {
                    power += (1.0 - w) * long.around(f);
                }
                analyzer_display_db(10.0 * power.max(1e-12).log10(), f)
            })
            .collect(),
    )
}

/// Folds this frame's display spectrum into `smoothed` with the
/// ballistics (instant attack, `SPECTRUM_DECAY_DB_PER_SECOND` release);
/// untouched until there is a spectrum.
fn update_smoothed_spectrum(
    samples: &[f32],
    n: usize,
    smoothed: &mut Vec<f32>,
    dt: f32,
    sample_rate: f32,
) {
    if let Some(raw) = compute_display_spectrum(samples, n, sample_rate) {
        apply_ballistics(smoothed, raw, dt);
    }
}

/// One frame of the display ballistics, the same for every column.
fn apply_ballistics(smoothed: &mut Vec<f32>, raw: Vec<f32>, dt: f32) {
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
    columns: &[f32],
    base_color: egui::Color32,
) {
    if columns.len() < 2 {
        return;
    }
    let fill = base_color.gamma_multiply(0.35);
    let stroke_color = base_color.gamma_multiply(0.8);
    let points: Vec<egui::Pos2> = columns
        .iter()
        .enumerate()
        .map(|(i, &db)| egui::pos2(column_x(i, rect), analyzer_db_to_y(db, rect)))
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

/// Just `draw_curve_spectrum`'s outline, for a trace laid over the
/// Heatmap.
fn draw_spectrum_outline(
    painter: &egui::Painter,
    rect: egui::Rect,
    columns: &[f32],
    color: egui::Color32,
) {
    let points: Vec<egui::Pos2> = columns
        .iter()
        .enumerate()
        .map(|(i, &db)| egui::pos2(column_x(i, rect), analyzer_db_to_y(db, rect)))
        .collect();
    painter.add(egui::Shape::line(
        points,
        egui::Stroke::new(1.0_f32, color.gamma_multiply(0.7)),
    ));
}

/// The Heatmap's layers from the Pre/Post spectra (each `None` while its
/// toggle is off): the waterfall is only ever Post, what the EQ outputs;
/// Pre rides on top as an outline to compare against. Never Pre as the
/// waterfall, even with Post off: it would read as the EQ's output.
fn heatmap_layers<'a>(
    pre: Option<&'a [f32]>,
    post: Option<&'a [f32]>,
) -> (Option<&'a [f32]>, Option<&'a [f32]>) {
    (post, pre)
}

/// The Histogram mode: one bar per semitone, centred on the note's own
/// frequency (`A4_HZ` tuning) and a quarter tone wide either side, so a
/// bar sits where the note is rather than on an arbitrary pixel grid.
fn draw_histogram(
    painter: &egui::Painter,
    rect: egui::Rect,
    columns: &[f32],
    base_color: egui::Color32,
) {
    let fill = base_color.gamma_multiply(0.55);
    let quarter_tone = 2f32.powf(1.0 / 24.0);
    for note in 0..=140 {
        let f = A4_HZ * 2f32.powf((note as f32 - 69.0) / 12.0);
        if !(FREQ_MIN_HZ..=FREQ_MAX_HZ).contains(&f) {
            continue;
        }
        let x0 = freq_to_x(f / quarter_tone, rect);
        let x1 = freq_to_x(f * quarter_tone, rect);
        // A small gap between bars (80% fill) so they read as discrete
        // bars rather than a solid block.
        let gap = (x1 - x0) * 0.1;
        let y = analyzer_db_to_y(column_value_at(columns, f), rect);
        painter.rect_filled(
            egui::Rect::from_min_max(egui::pos2(x0 + gap, y), egui::pos2(x1 - gap, rect.bottom())),
            0.0,
            fill,
        );
    }
}

/// Heatmap history rows and the push interval; together the seconds of
/// scrolling history.
const HEATMAP_HISTORY_ROWS: usize = 64;
const HEATMAP_ROW_INTERVAL_SECONDS: f32 = 0.05;
/// Rows dim toward the background as they age upward, `(1 - age)` to
/// this power: the newest row burns at the bottom and the oldest have
/// all but faded at the top, so the waterfall reads as a flame.
const HEATMAP_FADE_EXPONENT: f32 = 1.7;
/// Scales the level before the colormap so a hot mix doesn't wash the
/// whole map out at the brightest stop.
const HEATMAP_INTENSITY: f32 = 0.85;

/// The Heatmap mode's scrolling history, newest last; `Arc<Mutex>` so
/// `ui.memory`'s clone-on-read only bumps a refcount.
#[derive(Clone)]
struct HeatmapHistory(Arc<Mutex<HeatmapHistoryInner>>);

struct HeatmapHistoryInner {
    /// One `DISPLAY_COLUMNS`-long row per entry.
    rows: VecDeque<Vec<f32>>,
    seconds_since_last_row: f32,
    /// The rows as one image, rewritten only when a row arrives (every
    /// `HEATMAP_ROW_INTERVAL_SECONDS`, not every frame); freed with the history.
    texture: Option<egui::TextureHandle>,
}

// Where an image is built: the tests assert it happens per row, not per frame.
#[cfg(test)]
thread_local! {
    static HEATMAP_IMAGES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl HeatmapHistory {
    fn new() -> Self {
        Self(Arc::new(Mutex::new(HeatmapHistoryInner {
            rows: VecDeque::with_capacity(HEATMAP_HISTORY_ROWS),
            seconds_since_last_row: HEATMAP_ROW_INTERVAL_SECONDS,
            texture: None,
        })))
    }

    /// Pushes a row if enough time has passed, dropping the oldest, and uploads the new
    /// image of the whole history (its fade shifts with every row).
    fn maybe_push_row(
        &self,
        ctx: &egui::Context,
        columns: &[f32],
        dt: f32,
        background: egui::Color32,
    ) {
        let mut inner = self.0.lock_ignore_poison();
        inner.seconds_since_last_row += dt;
        if inner.seconds_since_last_row < HEATMAP_ROW_INTERVAL_SECONDS {
            return;
        }
        inner.seconds_since_last_row = 0.0;
        if inner.rows.len() >= HEATMAP_HISTORY_ROWS {
            inner.rows.pop_front();
        }
        inner.rows.push_back(columns.to_vec());
        #[cfg(test)]
        HEATMAP_IMAGES.with(|n| n.set(n.get() + 1));
        let image = heatmap_image(&inner.rows, background);
        let options = egui::TextureOptions::NEAREST;
        match &mut inner.texture {
            Some(texture) => texture.set(image, options),
            none => *none = Some(ctx.load_texture("parametric_eq_heatmap", image, options)),
        }
    }
}

fn heatmap_history_id(key: LaneKey) -> egui::Id {
    egui::Id::new(("parametric_eq_heatmap_history", key))
}

/// The EQ slots whose memory exists, so the sweep can tell which have left every chain
/// (egui memory cannot be listed by key).
type ShownSlots = std::collections::BTreeSet<u64>;

fn shown_slots_id() -> egui::Id {
    egui::Id::new("parametric_eq_shown_slots")
}

/// Everything the panel keeps in egui memory for the EQ slot `slot_id`, including the
/// heatmap's texture.
fn forget_slot(ctx: &egui::Context, slot_id: u64) {
    ctx.memory_mut(|m| {
        m.data.remove::<usize>(selected_band_id(slot_id));
        m.data
            .remove::<AnalyzerToggles>(analyzer_toggles_id(slot_id));
        m.data.remove::<DisplayMode>(display_mode_id(slot_id));
        for lane in (0..LANES).map(|lane| (slot_id, lane)) {
            for pre in [true, false] {
                m.data.remove::<Vec<f32>>(smoothed_spectrum_id(lane, pre));
            }
            m.data.remove::<HeatmapHistory>(heatmap_history_id(lane));
        }
        m.data
            .get_temp_mut_or_default::<ShownSlots>(shown_slots_id())
            .remove(&slot_id);
    });
}

/// Frees the memory of every EQ slot that is no longer in `live()`, whichever way it left
/// (chain pane, track delete, routing, replace, project load). `live` is only asked when an
/// EQ has been shown.
pub(crate) fn forget_removed_slots(ctx: &egui::Context, live: impl FnOnce() -> Vec<u64>) {
    let shown = ctx
        .memory(|m| m.data.get_temp::<ShownSlots>(shown_slots_id()))
        .unwrap_or_default();
    if shown.is_empty() {
        return;
    }
    let live = live();
    for slot_id in shown.into_iter().filter(|id| !live.contains(id)) {
        forget_slot(ctx, slot_id);
    }
}

/// The waterfall as one `DISPLAY_COLUMNS` by `HEATMAP_HISTORY_ROWS` image, newest row at
/// the bottom, each row fading toward `background` as it climbs (`HEATMAP_FADE_EXPONENT`).
/// A row not yet pushed stays transparent. A fixed per-row height, so rows don't stretch as
/// the history fills.
fn heatmap_image(rows: &VecDeque<Vec<f32>>, background: egui::Color32) -> egui::ColorImage {
    let background = egui::Rgba::from(background);
    let mut image = egui::ColorImage::filled(
        [DISPLAY_COLUMNS, HEATMAP_HISTORY_ROWS],
        egui::Color32::TRANSPARENT,
    );
    for (age, row) in rows.iter().rev().take(HEATMAP_HISTORY_ROWS).enumerate() {
        let y = HEATMAP_HISTORY_ROWS - 1 - age;
        let keep = (1.0 - age as f32 / HEATMAP_HISTORY_ROWS as f32).powf(HEATMAP_FADE_EXPONENT);
        for (col, &db) in row.iter().take(DISPLAY_COLUMNS).enumerate() {
            let hot = egui::Rgba::from(heat_color(analyzer_norm(db) * HEATMAP_INTENSITY));
            image.pixels[y * DISPLAY_COLUMNS + col] =
                egui::Color32::from(hot * keep + background * (1.0 - keep));
        }
    }
    image
}

/// The Heatmap mode: the waterfall image stretched over `rect`.
fn draw_heatmap(painter: &egui::Painter, rect: egui::Rect, history: &HeatmapHistoryInner) {
    if let Some(texture) = &history.texture {
        let whole = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        painter.image(texture.id(), rect, whole, egui::Color32::WHITE);
    }
}

/// `controls` indices past the bands: the plugin's three global params.
pub(crate) const PARAM_OUTPUT_GAIN_INDEX: usize = control_index(BAND_COUNT, 0);
pub(crate) const PARAM_MID_GAIN_INDEX: usize = PARAM_OUTPUT_GAIN_INDEX + 1;
pub(crate) const PARAM_SIDE_GAIN_INDEX: usize = PARAM_MID_GAIN_INDEX + 1;
/// How many parameters the plugin lists.
pub(crate) const PARAM_COUNT: usize = PARAM_SIDE_GAIN_INDEX + 1;

/// Whether the graph shows Mid and Side apart: any band's Channel base value (an Off band
/// counts) is not Stereo, or Mid or Side Gain's is not 0, or an Absolute automation lane
/// covers one of those controls (it writes the value itself; Add and Multiply leave the base
/// alone). Reads bases and lane coverage only, never the heard value, so automation moving a
/// control never flips the layout mid-pass.
pub(crate) fn graph_is_split(controls: &[EffectControl]) -> bool {
    let channels = (0..BAND_COUNT).map(|band| band_control(controls, band, SLOT_CHANNEL));
    let gains = [PARAM_MID_GAIN_INDEX, PARAM_SIDE_GAIN_INDEX].map(|i| &controls[i]);
    channels.clone().any(|c| c.value.get().round() != 0.0)
        || gains.iter().any(|g| g.value.get() != 0.0)
        || channels
            .chain(gains)
            .any(|c| c.heard.lanes() & crate::atomic_value::LANE_ABSOLUTE != 0)
}

/// Returns the content height actually laid out (how far the cursor
/// advanced: a panel's `min_rect` is the whole panel), which
/// `measure_panel_height` sizes the editor window from.
pub(crate) fn draw_panel(
    ui: &mut egui::Ui,
    slot_id: u64,
    controls: &[EffectControl],
    sample_rate: u32,
    spectrum_tap: Option<&Arc<SpectrumTap>>,
) -> f32 {
    let top = ui.cursor().top();
    if controls.len() < PARAM_COUNT {
        // Only if the plugin's param list drifts from this panel; the host
        // tests guard the shipped plugin.
        ui.weak("This plugin's parameter list doesn't match what this panel expects.");
        return ui.cursor().top() - top;
    }
    let sample_rate = sample_rate.max(1) as f32;
    let bands: [BandValues; BAND_COUNT] = std::array::from_fn(|i| read_band(controls, i));
    // Nothing else repaints this window for a lane moving a control.
    if controls.iter().any(EffectControl::is_adjusted) {
        ui.ctx().request_repaint();
    }

    ui.memory_mut(|m| {
        m.data
            .get_temp_mut_or_default::<ShownSlots>(shown_slots_id())
            .insert(slot_id)
    });
    let mut selected: usize = ui
        .memory(|m| m.data.get_temp(selected_band_id(slot_id)))
        .unwrap_or(0);

    // --- spectrum analyzer: I/O monitor + display-mode selectors, ballistics update ---
    let split = graph_is_split(controls);
    let lane_count = if split { LANES } else { 1 };
    // Per lane: the Pre and Post spectra, and the waterfall history.
    let mut spectra: [[Option<Vec<f32>>; 2]; LANES] = Default::default();
    let mut display_mode = DisplayMode::default();
    let mut heatmaps: [Option<HeatmapHistory>; LANES] = Default::default();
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
            if analyzer_pill(ui, "Pre", toggles.pre).clicked() {
                toggles.pre = !toggles.pre;
            }
            if analyzer_pill(ui, "Post", toggles.post).clicked() {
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
                    if analyzer_pill(ui, label, display_mode == mode).clicked() {
                        display_mode = mode;
                    }
                }
                ui.memory_mut(|m| m.data.insert_temp(display_mode_id(slot_id), display_mode));
            }
        });
        ui.memory_mut(|m| m.data.insert_temp(analyzer_toggles_id(slot_id), toggles));

        if toggles.any() {
            // One read of every signal over the same span of time, so Pre and Post can
            // only differ by what the EQ did. Per lane: pre, post (Mid, or the whole
            // signal in the single graph), then Side's pre and post.
            let mut buffers = vec![vec![0.0_f32; SPECTRUM_LOW_FFT_SIZE]; lane_count * 2];
            let n = match &mut buffers[..] {
                [pre, post, pre_side, post_side] => {
                    tap.copy_latest_mid_side(pre, post, pre_side, post_side)
                }
                [pre, post] => tap.copy_latest(pre, post),
                _ => unreachable!("one or two lanes"),
            };
            for lane in 0..lane_count {
                for (i, on) in [toggles.pre, toggles.post].into_iter().enumerate() {
                    if !on {
                        continue;
                    }
                    let id = smoothed_spectrum_id((slot_id, lane), i == 0);
                    let mut smoothed: Vec<f32> =
                        ui.memory(|m| m.data.get_temp(id)).unwrap_or_default();
                    update_smoothed_spectrum(
                        &buffers[lane * 2 + i],
                        n,
                        &mut smoothed,
                        dt,
                        sample_rate,
                    );
                    ui.memory_mut(|m| m.data.insert_temp(id, smoothed.clone()));
                    spectra[lane][i] = Some(smoothed);
                }
            }
            // Keep repainting while the analyzer is on so it animates.
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(16));

            if display_mode == DisplayMode::Heatmap {
                for (lane, slot) in heatmaps.iter_mut().enumerate().take(lane_count) {
                    let id = heatmap_history_id((slot_id, lane));
                    let history: HeatmapHistory = ui
                        .memory(|m| m.data.get_temp(id))
                        .unwrap_or_else(HeatmapHistory::new);
                    ui.memory_mut(|m| m.data.insert_temp(id, history.clone()));
                    *slot = Some(history);
                }
            }
        }
    }

    ui.add_space(4.0);
    let (graph_rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), 360.0),
        egui::Sense::hover(),
    );
    let rects = if split {
        half_rects(graph_rect).to_vec()
    } else {
        vec![graph_rect]
    };
    for (index, rect) in rects.into_iter().enumerate() {
        let lane = GraphLane {
            spectrum_pre: spectra[index][0].as_deref(),
            spectrum_post: spectra[index][1].as_deref(),
            heatmap: heatmaps[index].as_ref(),
            ..if split {
                GraphLane::half(&bands, controls, index)
            } else {
                GraphLane::whole(&bands)
            }
        };
        draw_graph(
            ui,
            rect,
            &lane,
            sample_rate,
            &mut selected,
            controls,
            display_mode,
            dt,
        );
    }
    ui.memory_mut(|m| m.data.insert_temp(selected_band_id(slot_id), selected));

    ui.add_space(8.0);
    draw_band_readout(ui, slot_id, controls, selected, bands[selected]);
    ui.add_space(6.0);
    ui.cursor().top() - top
}

/// The editor window's content width; the graph stretches to it.
pub(crate) const PANEL_WIDTH: f32 = 760.0;

/// This panel's real content height, laid out once headlessly against
/// `probe_controls` (with an analyzer tap, so the Analyzer row counts)
/// and cached; the effect editor's default height.
pub(crate) fn measure_panel_height() -> f32 {
    static MEASURED: PerScale<f32> = PerScale::new();
    MEASURED.measure(|ui| {
        let controls = probe_controls();
        let tap = SpectrumTap::new(TapLayout::Stereo);
        ui.set_width(PANEL_WIDTH);
        draw_panel(ui, 0, &controls, 48_000, Some(&tap)) + MEASURED_SIZE_SAFETY_MARGIN
    })
}

/// The panel's non-linear knobs by control index (each band's Freq and
/// Q), for `effects_ui::panel_knob_formats`; `tapered_knobs_match_the_
/// panel` checks it against the knobs drawn. Automation spans Q's whole
/// range: the knob's narrower per-type span depends on the band's Type,
/// which the automation pass doesn't know.
pub(crate) fn tapered_knob_format(index: usize) -> Option<KnobFormat> {
    if index >= PARAM_OUTPUT_GAIN_INDEX {
        return None;
    }
    match index % SLOTS_PER_BAND {
        SLOT_FREQ => Some(KnobFormat::Frequency),
        SLOT_Q => Some(Q_KNOB_FORMAT),
        _ => None,
    }
}

/// Q's knob: equal travel per ratio.
const Q_KNOB_FORMAT: KnobFormat = KnobFormat::LogRaw {
    decimals: 2,
    suffix: "",
};

/// A synthetic control list in the plugin's own layout (7 bands x Type/
/// Freq/Gain/Q/Slope/Channel, then Output, Mid and Side Gain), for the headless measure.
fn probe_controls() -> Vec<EffectControl> {
    // The plugin's own per-band seeds (`slimphonic_parametric_eq`'s
    // `DEFAULT_BAND_FREQS_HZ`/`DEFAULT_BAND_KINDS`/`DEFAULT_BAND_ON`/`DEFAULT_BAND_SLOPES`).
    const FREQS: [f32; BAND_COUNT] = [20.0, 150.0, 350.0, 1000.0, 3000.0, 5000.0, 20_000.0];
    const ON: [bool; BAND_COUNT] = [false, true, true, true, true, true, false];
    const SLOPES: [f32; BAND_COUNT] = [2.0, 1.0, 1.0, 1.0, 1.0, 1.0, 2.0];
    const KINDS: [FilterKind; BAND_COUNT] = [
        FilterKind::HighPass,
        FilterKind::Peaking,
        FilterKind::Peaking,
        FilterKind::Peaking,
        FilterKind::Peaking,
        FilterKind::HighShelf,
        FilterKind::LowPass,
    ];
    let mut specs = Vec::new();
    for (i, (&freq, &kind)) in FREQS.iter().zip(&KINDS).enumerate() {
        let band = i + 1;
        let kind_value = if ON[i] {
            BandType::Filter(kind).to_param_value()
        } else {
            BandType::Off.to_param_value()
        };
        specs.push((format!("Band {band} Type"), 0.0, 7.0, kind_value));
        specs.push((format!("Band {band} Freq"), FREQ_MIN_HZ, FREQ_MAX_HZ, freq));
        specs.push((format!("Band {band} Gain"), GAIN_MIN_DB, GAIN_MAX_DB, 0.0));
        specs.push((
            format!("Band {band} Q"),
            biquad::EQ_Q_MIN,
            biquad::EQ_Q_MAX,
            biquad::eq_default_q(kind),
        ));
        specs.push((format!("Band {band} Slope"), 1.0, 4.0, SLOPES[i]));
        specs.push((format!("Band {band} Channel"), 0.0, 2.0, 0.0));
    }
    specs.push(("Output Gain".to_string(), GAIN_MIN_DB, GAIN_MAX_DB, 0.0));
    for name in ["Mid Gain", "Side Gain"] {
        specs.push((name.to_string(), -16.0, 16.0, 0.0));
    }
    probe_controls_from(specs)
}

/// A top-row toggle as a plugin-panel pill, as wide as its label plus padding (measured).
fn analyzer_pill(ui: &mut egui::Ui, label: &str, on: bool) -> egui::Response {
    let font = egui::FontId::proportional(crate::UI_FONT_SIZE);
    let width = pill_width_padded(ui, &[label], &font, 16.0, 0.0);
    button_pill(ui, label, on, width)
}

/// The gap between the Mid and Side halves of a split graph.
const HALF_GAP: f32 = 6.0;

/// The graph's rect as two equal halves with `HALF_GAP` between: Mid left, Side right.
fn half_rects(rect: egui::Rect) -> [egui::Rect; 2] {
    let width = (rect.width() - HALF_GAP) / 2.0;
    let left = egui::Rect::from_min_size(rect.min, egui::vec2(width, rect.height()));
    [left, left.translate(egui::vec2(width + HALF_GAP, 0.0))]
}

/// What one graph draws of its own: bands, Pre and Post spectra, waterfall history, and
/// what it hears of the bands: the single graph all of them, a split half those whose
/// Channel reaches it (Stereo, and Mid or Side) plus its own Mid or Side Gain.
struct GraphLane<'a> {
    bands: &'a [BandValues; BAND_COUNT],
    spectrum_pre: Option<&'a [f32]>,
    spectrum_post: Option<&'a [f32]>,
    heatmap: Option<&'a HeatmapHistory>,
    /// 0 for the single graph and the Mid half, 1 for the Side half (keys the token ids).
    index: usize,
    /// "Mid" or "Side" over a half; `None` is the single graph, the one with zone pills.
    title: Option<&'static str>,
    /// The bands in this graph: a band outside it has no token and no curve.
    hears: [bool; BAND_COUNT],
    /// Added to the curve, dB.
    gain_db: f32,
}

impl<'a> GraphLane<'a> {
    /// The single graph: every band, no extra gain, no analyzer data yet.
    fn whole(bands: &'a [BandValues; BAND_COUNT]) -> Self {
        Self {
            bands,
            spectrum_pre: None,
            spectrum_post: None,
            heatmap: None,
            index: 0,
            title: None,
            hears: [true; BAND_COUNT],
            gain_db: 0.0,
        }
    }

    /// Half `index` of a split graph (0 Mid, 1 Side), as the plugin's lanes hear: every
    /// band whose Channel is Stereo or this half's, plus this half's gain.
    fn half(bands: &'a [BandValues; BAND_COUNT], controls: &[EffectControl], index: usize) -> Self {
        let own_channel = (index + 1) as f32;
        Self {
            index,
            title: Some(["Mid", "Side"][index]),
            hears: std::array::from_fn(|band| {
                let channel = band_control(controls, band, SLOT_CHANNEL)
                    .shown_value()
                    .round();
                channel == 0.0 || channel == own_channel
            }),
            gain_db: controls[[PARAM_MID_GAIN_INDEX, PARAM_SIDE_GAIN_INDEX][index]].shown_value(),
            ..Self::whole(bands)
        }
    }
}

/// A pill along the graph's top edge spanning `span` (x) less a gap at each end: a zone's
/// name in the single graph, "Mid" or "Side" over a half. Black text, bold, on a pill in the
/// wrapper bar's own fill with no outline, so it recedes (Bram, 2026-11-10: hard to read is
/// fine). The fonts have no bold face, so the text is drawn twice, a fraction of a pixel apart.
fn draw_top_pill(
    painter: &egui::Painter,
    rect: egui::Rect,
    span: std::ops::RangeInclusive<f32>,
    text: &str,
) {
    let color = egui::Color32::BLACK;
    let galley = painter.layout_no_wrap(
        text.to_string(),
        egui::FontId::proportional(ZONE_FONT_SIZE),
        color,
    );
    let pill = egui::Rect::from_min_max(
        egui::pos2(span.start() + ZONE_PILL_GAP, rect.top() + 4.0),
        egui::pos2(
            span.end() - ZONE_PILL_GAP,
            rect.top() + 4.0 + ZONE_PILL_HEIGHT,
        ),
    );
    painter.rect_filled(
        pill,
        ZONE_PILL_HEIGHT / 2.0,
        crate::theme::wrapper_bar_fill(),
    );
    let text_pos = pill.center() - galley.size() / 2.0;
    painter.galley(text_pos, galley.clone(), color);
    painter.galley(
        text_pos + egui::vec2(ZONE_FAUX_BOLD_OFFSET, 0.0),
        galley,
        color,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_graph(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    lane: &GraphLane,
    sample_rate: f32,
    selected: &mut usize,
    controls: &[EffectControl],
    display_mode: DisplayMode,
    dt: f32,
) {
    let painter = ui.painter_at(rect);
    let visuals = ui.visuals().clone();
    painter.rect_filled(rect, 2.0, visuals.extreme_bg_color);
    // The waterfall sits behind the grid; the Pre outline stays on top.
    if display_mode == DisplayMode::Heatmap {
        let (waterfall, _) = heatmap_layers(lane.spectrum_pre, lane.spectrum_post);
        if let (Some(columns), Some(history)) = (waterfall, lane.heatmap) {
            history.maybe_push_row(ui.ctx(), columns, dt, visuals.extreme_bg_color);
            draw_heatmap(&painter, rect, &history.0.lock_ignore_poison());
        }
    }
    // Post keeps its blue; Pre reuses the Sampler's dim-background grey,
    // the same "reference behind the live trace" role.
    let post_color = theme::palette().waveform_selected;
    let pre_color = name_color::lighten_toward_white(visuals.panel_fill, 0.2);

    // Log-frequency gridlines: the labeled decade steps, plus fainter
    // unlabeled ones between them so the log scale reads at a glance.
    let major_stroke = egui::Stroke::new(1.0_f32, visuals.weak_text_color().gamma_multiply(0.5));
    let minor_stroke = egui::Stroke::new(1.0_f32, visuals.weak_text_color().gamma_multiply(0.22));
    for &f in &MINOR_GRID_HZ {
        let x = freq_to_x(f, rect);
        painter.line_segment(
            [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
            minor_stroke,
        );
    }
    let mut label_end = f32::NEG_INFINITY;
    for &f in &MAJOR_GRID_HZ {
        let x = freq_to_x(f, rect);
        painter.line_segment(
            [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
            major_stroke,
        );
        let label = if f >= 1000.0 {
            format!("{:.0}k", f / 1000.0)
        } else {
            format!("{f:.0}")
        };
        // A label that would touch the previous one is left out (half-width graphs).
        let galley =
            painter.layout_no_wrap(label, crate::fonts::small_font(), visuals.weak_text_color());
        let at = egui::Align2::LEFT_BOTTOM
            .anchor_size(egui::pos2(x + 2.0, rect.bottom() - 2.0), galley.size())
            .min;
        if at.x >= label_end + AXIS_LABEL_GAP {
            label_end = at.x + galley.size().x;
            painter.galley(at, galley, visuals.weak_text_color());
        }
    }
    // Zone names as floating pills along the top edge, each spanning its
    // own range less a gap so neighbours never touch: indicative only, so
    // no boundary lines; the bottom axis keeps the frequency labels.
    // The single graph names its zones; a split half has one heading pill over its width.
    match lane.title {
        None => {
            for (i, &(name, low)) in FREQ_ZONES.iter().enumerate() {
                let high = FREQ_ZONES.get(i + 1).map_or(FREQ_MAX_HZ, |z| z.1);
                let span = freq_to_x(low, rect)..=freq_to_x(high, rect);
                draw_top_pill(&painter, rect, span, name);
            }
        }
        Some(title) => draw_top_pill(&painter, rect, rect.left()..=rect.right(), title),
    }
    // The 0dB line reads as the graph's own horizon — every other gain
    // gridline is a lighter, unlabeled reference.
    for db in [-16.0, -8.0, 0.0, 8.0, 16.0] {
        let y = db_to_y(db, rect);
        let stroke = if db == 0.0 {
            egui::Stroke::new(1.2_f32, visuals.weak_text_color()) // line, not a border: the 0 dB gridline
        } else {
            egui::Stroke::new(1.0_f32, visuals.weak_text_color().gamma_multiply(0.35))
        };
        painter.line_segment(
            [egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)],
            stroke,
        );
        // The top label would sit under the zone names; the axis extent is
        // clear from the ±8 lines.
        if db != GAIN_MAX_DB {
            painter.text(
                egui::pos2(rect.left() + 2.0, y),
                egui::Align2::LEFT_BOTTOM,
                format!("{db:+.0}"),
                crate::fonts::small_font(),
                visuals.weak_text_color(),
            );
        }
    }

    match display_mode {
        // Pre first (background), Post on top.
        DisplayMode::Curve => {
            if let Some(columns) = lane.spectrum_pre {
                draw_curve_spectrum(&painter, rect, columns, pre_color);
            }
            if let Some(columns) = lane.spectrum_post {
                draw_curve_spectrum(&painter, rect, columns, post_color);
            }
        }
        DisplayMode::Histogram => {
            if let Some(columns) = lane.spectrum_pre {
                draw_histogram(&painter, rect, columns, pre_color);
            }
            if let Some(columns) = lane.spectrum_post {
                draw_histogram(&painter, rect, columns, post_color);
            }
        }
        DisplayMode::Heatmap => {
            let (_, outline) = heatmap_layers(lane.spectrum_pre, lane.spectrum_post);
            if let Some(columns) = outline {
                draw_spectrum_outline(&painter, rect, columns, visuals.strong_text_color());
            }
        }
    }

    // The combined response, sampled evenly in x (log frequency) so the
    // screen-space resolution is constant; each band's sections are built
    // once for all 480 points (`biquad::eq_curve_db`).
    const CURVE_SAMPLES: usize = 480;
    let xs: Vec<f32> = (0..CURVE_SAMPLES)
        .map(|i| rect.left() + i as f32 / (CURVE_SAMPLES - 1) as f32 * rect.width())
        .collect();
    let freqs: Vec<f32> = xs.iter().map(|&x| x_to_freq(x, rect)).collect();
    let mut curve_db = vec![0.0; CURVE_SAMPLES];
    let mut audible = *lane.bands;
    for (band, _) in audible.iter_mut().zip(&lane.hears).filter(|(_, &h)| !h) {
        band.kind = BandType::Off;
    }
    biquad::eq_curve_db(&curve_bands(&audible), sample_rate, &freqs, &mut curve_db);
    for db in &mut curve_db {
        *db += lane.gain_db;
    }
    let points: Vec<egui::Pos2> = xs
        .iter()
        .zip(&curve_db)
        .map(|(&x, &db)| {
            let db = db.clamp(GAIN_MIN_DB - 4.0, GAIN_MAX_DB + 4.0);
            egui::pos2(x, db_to_y(db, rect))
        })
        .collect();
    painter.add(egui::Shape::line(
        points,
        egui::Stroke::new(2.0_f32, theme::palette().clip_fill), // line, not a border: the response curve
    ));

    painter.rect_stroke(
        rect,
        2.0,
        egui::Stroke::new(1.0_f32, visuals.weak_text_color()),
        egui::StrokeKind::Inside,
    );

    // One draggable token per band, drawn after the curve so tokens
    // always sit on top of it.
    let pointer_pos = ui.ctx().input(|i| i.pointer.interact_pos());
    for (band, &b) in lane.bands.iter().enumerate() {
        if !lane.hears[band] {
            continue;
        }
        let x = freq_to_x(b.freq_hz, rect);
        let gain_factor = b.kind.token_gain_factor();
        let y = db_to_y(b.gain_db * gain_factor, rect);
        let is_off = b.kind == BandType::Off;
        let token_size = if *selected == band {
            SELECTED_TOKEN_SIZE
        } else {
            TOKEN_SIZE
        };
        let token_rect =
            egui::Rect::from_center_size(egui::pos2(x, y), egui::Vec2::splat(token_size + 10.0));
        // Lane 0 keeps the single graph's id; a Stereo band's second token has its own.
        let id = match lane.index {
            0 => ui.id().with(("eq_band_token", band)),
            lane => ui.id().with(("eq_band_token", band, lane)),
        };
        let response = ui.interact(token_rect, id, egui::Sense::click_and_drag());

        if response.dragged() {
            let delta = response.drag_delta() * super::widgets::fine_scale(ui);
            // The drag edits the base, so it starts from the base's position, not from
            // where a heard value draws the token.
            let base_freq = band_control(controls, band, SLOT_FREQ).value.get();
            let base_gain = band_control(controls, band, SLOT_GAIN).value.get();
            let (x, y) = (
                freq_to_x(base_freq, rect),
                db_to_y(base_gain * gain_factor, rect),
            );
            let new_freq = drag_axis_value(x, delta.x, rect.left()..=rect.right(), |sx| {
                x_to_freq(sx, rect)
            })
            .clamp(FREQ_MIN_HZ, FREQ_MAX_HZ);
            crate::parameters::apply_user_edit(band_control(controls, band, SLOT_FREQ), new_freq);
            if gain_factor > 0.0 {
                let new_gain = drag_axis_value(y, delta.y, rect.top()..=rect.bottom(), |sy| {
                    y_to_db(sy, rect) / gain_factor
                })
                .clamp(GAIN_MIN_DB, GAIN_MAX_DB);
                crate::parameters::apply_user_edit(
                    band_control(controls, band, SLOT_GAIN),
                    new_gain,
                );
            }
        }
        if response.hovered() {
            let scroll =
                ui.ctx().input(super::widgets::wheel_delta) * super::widgets::fine_scale(ui);
            if scroll.abs() > 0.0 {
                let (q_min, q_max) = b.kind.q_range();
                let base_q = band_control(controls, band, SLOT_Q).value.get();
                let new_q =
                    (base_q.clamp(q_min, q_max) * (1.0 + scroll * 0.01)).clamp(q_min, q_max);
                crate::parameters::apply_user_edit(band_control(controls, band, SLOT_Q), new_q);
            }
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }
        // Grabbing a token selects its band, so the readout row below
        // follows the drag live.
        if response.clicked() || response.drag_started() {
            *selected = band;
        }
        draw_type_menu(&response, band, b.kind, controls);

        // Curve blue for a live band, this instance's accent for the selected one,
        // grey for an Off band.
        let fill = token_fill(&visuals, is_off, *selected == band);
        painter.circle_filled(egui::pos2(x, y), token_size / 2.0, fill);
        painter.circle_stroke(
            egui::pos2(x, y),
            token_size / 2.0,
            egui::Stroke::new(theme::BORDER_WIDTH, visuals.extreme_bg_color),
        );
        painter.text(
            egui::pos2(x, y),
            egui::Align2::CENTER_CENTER,
            format!("{}", band + 1),
            egui::FontId::proportional(10.0),
            if is_off {
                visuals.text_color()
            } else {
                visuals.extreme_bg_color
            },
        );

        if let Some(pos) = pointer_pos {
            if response.hovered() || response.dragged() {
                draw_token_readout(ui, pos, b);
            }
        }
    }
}

/// A band token's fill: grey when Off, the panel accent when selected, else the curve's blue.
fn token_fill(visuals: &egui::Visuals, is_off: bool, is_selected: bool) -> egui::Color32 {
    if is_off {
        TOKEN_OFF_GREY
    } else if is_selected {
        visuals.selection.bg_fill
    } else {
        theme::palette().clip_fill
    }
}

/// The hovered/dragged token's frequency (and gain, when its type has
/// one) in a small box just below the cursor; drawn with the panel's
/// unclipped painter so it stays whole at the graph's bottom edge.
fn draw_token_readout(ui: &egui::Ui, pointer: egui::Pos2, b: BandValues) {
    let visuals = ui.visuals();
    let font = egui::FontId::proportional(11.0);
    let mut lines = vec![super::widgets::format_frequency(b.freq_hz)];
    if b.kind.uses_gain() {
        lines.push(format!("{:+.1} dB", b.gain_db));
    }
    let painter = ui.painter();
    let galleys: Vec<_> = lines
        .into_iter()
        .map(|t| painter.layout_no_wrap(t, font.clone(), visuals.strong_text_color()))
        .collect();
    let width = galleys.iter().map(|g| g.size().x).fold(0.0, f32::max) + 12.0;
    let height = galleys.iter().map(|g| g.size().y).sum::<f32>() + 8.0;
    let rect = egui::Rect::from_min_size(
        egui::pos2(pointer.x - width / 2.0, pointer.y + 18.0),
        egui::vec2(width, height),
    );
    painter.rect_filled(rect, 3.0, visuals.extreme_bg_color.gamma_multiply(0.95));
    painter.rect_stroke(
        rect,
        3.0,
        egui::Stroke::new(1.0_f32, visuals.widgets.noninteractive.bg_stroke.color),
        egui::StrokeKind::Inside,
    );
    let mut y = rect.top() + 4.0;
    for galley in galleys {
        let x = rect.center().x - galley.size().x / 2.0;
        let h = galley.size().y;
        painter.galley(egui::pos2(x, y), galley, visuals.strong_text_color());
        y += h;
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
    response.context_menu_until_closed(|ui| {
        ui.set_min_width(140.0);
        if ui
            .selectable_label(current == BandType::Off, "Off")
            .clicked()
        {
            set_band_type(controls, band, current, BandType::Off);
        }
        ui.separator();
        for &kind in &FILTER_KIND_ORDER {
            let t = BandType::Filter(kind);
            if ui.selectable_label(current == t, t.label()).clicked() {
                set_band_type(controls, band, current, t);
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
                    crate::parameters::apply_user_edit(
                        band_control(controls, band, SLOT_SLOPE),
                        stages as f32,
                    );
                }
            }
        }
    });
}

/// `labeled_knob_control_sized`'s title-over-knob column around any knob,
/// returning the knob's response.
fn labeled_column(
    ui: &mut egui::Ui,
    label: &str,
    width_factor: f32,
    knob: impl FnOnce(&mut egui::Ui) -> egui::Response,
) -> egui::Response {
    knob_column(ui, label, KnobSize::L.px() * width_factor, knob)
}

/// "Band N" top-aligned with the band's type beneath it, in a column wide enough for the
/// widest type name (measured).
fn band_label_column(ui: &mut egui::Ui, band: usize, kind: BandType) {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let mut texts: Vec<&str> = TYPE_LABELS.to_vec();
    texts.push("Band 7");
    let width = pill_width_padded(ui, &texts, &font, 8.0, 0.0);
    ui.allocate_ui_with_layout(
        egui::vec2(width, ui.available_height()),
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            ui.strong(format!("Band {}", band + 1));
            ui.label(kind.label());
        },
    );
}

const CHANNEL_HINT: &str = "Stereo: the band filters both sides alike. Mid: only what left and right share. Side: only their difference.";
const MID_GAIN_HINT: &str = "Level of what left and right share.";
const SIDE_GAIN_HINT: &str = "Level of the difference between left and right: the stereo width.";

/// The selected band's control row: "Band N", a Type knob whose title
/// is the current type, a Channel knob (Stereo, Mid, Side), a Slope knob (Low/High Pass only, its column
/// kept so the row doesn't reflow) titled with the current slope, then
/// Freq/Gain/Q, then Mid and Side Gain and the plugin's Output Gain ("Out") on the far right.
/// Every knob reads its control each frame, so a token drag on the graph
/// moves them live; Type and Slope are stepped knobs (`knob_control_ui`).
fn draw_band_readout(
    ui: &mut egui::Ui,
    slot_id: u64,
    controls: &[EffectControl],
    band: usize,
    values: BandValues,
) {
    // A bounded row: `ui.separator()` in a horizontal layout takes the
    // whole available height, which inside the editor window ran to its
    // bottom edge (and to ~10,000 px in the headless measure).
    let row_size = egui::vec2(ui.available_width(), READOUT_ROW_HEIGHT);
    ui.allocate_ui_with_layout(
        row_size,
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.add_space(8.0);
            band_label_column(ui, band, values.kind);
            ui.separator();

            let type_control = band_control(controls, band, SLOT_TYPE);
            let type_resp = labeled_column(ui, "Type", NAMED_KNOB_WIDTH_FACTOR, |ui| {
                knob_control_ui(
                    ui,
                    egui::Id::new(("eq_band_type", band)),
                    type_control,
                    KnobSize::L,
                    KnobFormat::StepLabels(&TYPE_LABELS),
                )
            });
            // Only on the user's own edit, not on automation moving Type.
            let new_kind = BandType::from_param_value(type_control.value.get());
            if type_resp.changed() && new_kind != values.kind {
                reseed_q_after_type_change(controls, band, values.kind, new_kind);
            }

            // Inert for an Off band, like its Gain: the band does nothing to route.
            widget_state_scope(
                ui,
                WidgetState::active_if(values.kind != BandType::Off),
                |ui| {
                    labeled_column(ui, "Channel", CHANNEL_KNOB_WIDTH_FACTOR, |ui| {
                        knob_control_ui(
                            ui,
                            egui::Id::new(("eq_band_channel", band)),
                            band_control(controls, band, SLOT_CHANNEL),
                            KnobSize::L,
                            KnobFormat::StepLabels(&CHANNEL_LABELS),
                        )
                    })
                    .on_hover_text(CHANNEL_HINT);
                },
            );

            let slope_control = band_control(controls, band, SLOT_SLOPE);
            let slope_label = SLOPE_LABELS[values.slope_stages.min(SLOPE_LABELS.len() - 1)];
            let slope_builder = if values.kind.uses_slope() {
                egui::UiBuilder::new()
            } else {
                // Laid out but neither painted nor interactive, so the row
                // keeps its shape when the band has no slope.
                egui::UiBuilder::new().invisible()
            };
            ui.scope_builder(slope_builder, |ui| {
                labeled_knob_control_sized(
                    ui,
                    slope_label,
                    ("eq_band_slope", band),
                    slope_control,
                    KnobSize::L,
                    KnobFormat::StepLabels(&SLOPE_LABELS),
                    NAMED_KNOB_WIDTH_FACTOR,
                );
            });

            ui.separator();
            labeled_knob_control_sized(
                ui,
                "Freq",
                ("eq_band_freq", band),
                band_control(controls, band, SLOT_FREQ),
                KnobSize::L,
                KnobFormat::Frequency,
                BAND_KNOB_WIDTH_FACTOR,
            );
            // Inactive (the bypassed-slot look, no input) for a type
            // without gain.
            let gain_state = WidgetState::active_if(values.kind.uses_gain());
            widget_state_scope(ui, gain_state, |ui| {
                labeled_knob_control_sized(
                    ui,
                    "Gain",
                    ("eq_band_gain", band),
                    band_control(controls, band, SLOT_GAIN),
                    KnobSize::L,
                    db_format(1),
                    BAND_KNOB_WIDTH_FACTOR,
                );
            });
            // Spans only this type's useful Q (`biquad::eq_q_range`), with
            // equal travel per ratio, so the whole sweep reshapes the curve.
            let (q_min, q_max) = values.kind.q_range();
            labeled_column(ui, "Q", BAND_KNOB_WIDTH_FACTOR, |ui| {
                knob_control_ui_in_range(
                    ui,
                    egui::Id::new(("eq_band_q", band)),
                    band_control(controls, band, SLOT_Q),
                    KnobSize::L,
                    Q_KNOB_FORMAT,
                    q_min,
                    q_max,
                    values.kind.default_q(),
                )
            });
            ui.separator();
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(8.0);
                // Right to left: Out sits far right, Mid and Side before it.
                for (label, index, hint) in [
                    ("Out", PARAM_OUTPUT_GAIN_INDEX, None),
                    ("Side", PARAM_SIDE_GAIN_INDEX, Some(SIDE_GAIN_HINT)),
                    ("Mid", PARAM_MID_GAIN_INDEX, Some(MID_GAIN_HINT)),
                ] {
                    let knob = labeled_column(ui, label, BAND_KNOB_WIDTH_FACTOR, |ui| {
                        knob_control_ui(
                            ui,
                            egui::Id::new(("eq_output_gain", slot_id, index)),
                            &controls[index],
                            KnobSize::L,
                            db_format(1),
                        )
                    });
                    if let Some(hint) = hint {
                        knob.on_hover_text(hint);
                    }
                }
            });
        },
    );
}

#[cfg(test)]
mod band_tests {
    use super::*;

    const HP: BandType = BandType::Filter(FilterKind::HighPass);
    const LP: BandType = BandType::Filter(FilterKind::LowPass);
    const BELL: BandType = BandType::Filter(FilterKind::Peaking);
    const NOTCH: BandType = BandType::Filter(FilterKind::Notch);
    const SHELF: BandType = BandType::Filter(FilterKind::LowShelf);

    /// Across Q families the Q restarts at the new type's default; within
    /// one it carries over, clamped; Off keeps it.
    #[test]
    fn a_type_change_reseeds_q_only_across_families() {
        assert_eq!(q_after_type_change(BELL, HP, 4.0), biquad::BUTTERWORTH_Q);
        assert_eq!(q_after_type_change(HP, SHELF, 3.0), biquad::BUTTERWORTH_Q);
        assert_eq!(q_after_type_change(SHELF, BELL, 1.5), 1.0);
        assert_eq!(q_after_type_change(BELL, NOTCH, 4.0), 4.0);
        assert_eq!(q_after_type_change(HP, LP, 3.0), 3.0);
        assert_eq!(q_after_type_change(HP, BandType::Off, 3.0), 3.0);
        assert_eq!(q_after_type_change(BandType::Off, HP, 3.0), 3.0);
        // Off to a type clamps a Q that type can't take.
        assert_eq!(q_after_type_change(BandType::Off, HP, 18.0), HP.q_range().1);
    }

    /// The token sits on the drawn curve at the band's frequency.
    #[test]
    fn a_token_sits_on_the_curve() {
        let sr = 48_000.0;
        for kind in [BELL, SHELF, BandType::Filter(FilterKind::HighShelf)] {
            let BandType::Filter(k) = kind else {
                unreachable!()
            };
            let mut bands = [BandValues {
                kind: BandType::Off,
                freq_hz: 1000.0,
                gain_db: 0.0,
                q: 1.0,
                slope_stages: 1,
            }; BAND_COUNT];
            bands[0] = BandValues {
                kind,
                freq_hz: 1000.0,
                gain_db: 10.0,
                q: biquad::eq_default_q(k),
                slope_stages: 1,
            };
            let curve = combined_response_db(&bands, 1000.0, sr);
            let token = bands[0].gain_db * kind.token_gain_factor();
            assert!(
                (curve - token).abs() < 0.05,
                "{}: curve {curve}, token {token}",
                kind.label()
            );
        }
    }

    /// Only Post ever feeds the Heatmap's waterfall; Pre is the outline.
    #[test]
    fn the_heatmap_waterfall_is_post() {
        let pre = [1.0f32; 4];
        let post = [2.0f32; 4];
        assert_eq!(
            heatmap_layers(Some(&pre), Some(&post)),
            (Some(&post[..]), Some(&pre[..]))
        );
        assert_eq!(heatmap_layers(Some(&pre), None), (None, Some(&pre[..])));
        assert_eq!(heatmap_layers(None, Some(&post)), (Some(&post[..]), None));
    }

    /// A freshly opened EQ shows Pre and Post as curves.
    #[test]
    fn the_analyzer_opens_with_pre_and_post_as_curves() {
        assert!(matches!(
            AnalyzerToggles::default(),
            AnalyzerToggles {
                pre: true,
                post: true
            }
        ));
        assert!(DisplayMode::default() == DisplayMode::Curve);
    }

    /// Until the tap has filled the long buffer, the short FFT reads the
    /// newest samples (at the start of the buffer), not the empty tail.
    #[test]
    fn the_spectrum_reads_the_newest_samples_before_the_buffer_fills() {
        let sr = 48_000.0;
        let n = SPECTRUM_FFT_SIZE + 100;
        let mut samples = vec![0.0f32; SPECTRUM_LOW_FFT_SIZE];
        for (i, s) in samples.iter_mut().take(n).enumerate() {
            *s = (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / sr).sin() * 0.5;
        }
        let columns = compute_display_spectrum(&samples, n, sr).unwrap();
        let at_1k = column_value_at(&columns, 1000.0);
        assert!(
            at_1k > ANALYZER_BOTTOM_DB + 40.0,
            "1 kHz sine reads {at_1k} dB"
        );
    }
}

#[cfg(test)]
mod analyzer_tests;
#[cfg(test)]
mod channel_tests;

#[cfg(test)]
mod heard_tests;
#[cfg(test)]
mod heatmap_tests;
#[cfg(test)]
mod split_tests;

#[cfg(test)]
mod gain_state_tests {
    use super::*;

    const ACCENT: egui::Color32 = egui::Color32::from_rgb(250, 10, 200);

    /// Every shape one frame of the readout of band 0 paints, after
    /// `events`, with the accent where a plugin panel has it.
    fn readout_frame(
        ctx: &egui::Context,
        controls: &[EffectControl],
        events: Vec<egui::Event>,
    ) -> Vec<egui::Shape> {
        let out = crate::headless_frame::run_frame(
            ctx,
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    ui.visuals_mut().selection.bg_fill = ACCENT;
                    ui.set_width(PANEL_WIDTH);
                    draw_band_readout(ui, 0, controls, 0, read_band(controls, 0));
                });
            },
        );
        let mut flat = Vec::new();
        for s in &out.shapes {
            crate::ui::panel_probe::walk(&s.shape, &mut |shape| flat.push(shape.clone()));
        }
        flat
    }

    /// The Gain column: its title's rect and its knob face's centre.
    fn gain_column(shapes: &[egui::Shape]) -> (egui::Rect, egui::Pos2) {
        let title = shapes
            .iter()
            .find_map(|s| match s {
                egui::Shape::Text(t) if t.galley.text() == "Gain" => Some(t.visual_bounding_rect()),
                _ => None,
            })
            .expect("the Gain title");
        let knob = shapes
            .iter()
            .find_map(|s| match s {
                egui::Shape::Circle(c)
                    if c.fill == egui::Color32::BLACK
                        && (c.center.x - title.center().x).abs() < 3.0
                        && c.center.y > title.bottom() =>
                {
                    Some(c.center)
                }
                _ => None,
            })
            .expect("the Gain knob");
        (title, knob)
    }

    /// Whether anything in the Gain column paints the accent.
    fn gain_column_accented(shapes: &[egui::Shape]) -> bool {
        let (title, knob) = gain_column(shapes);
        let half = KnobSize::L.px();
        let column = egui::Rect::from_x_y_ranges(
            title.center().x - half..=title.center().x + half,
            title.top()..=knob.y + half,
        );
        shapes.iter().any(|shape| {
            let accented = match shape {
                egui::Shape::Path(p) => {
                    matches!(p.stroke.color, egui::epaint::ColorMode::Solid(c) if c == ACCENT)
                }
                egui::Shape::Circle(c) => c.fill == ACCENT || c.stroke.color == ACCENT,
                egui::Shape::LineSegment { stroke, .. } => stroke.color == ACCENT,
                _ => false,
            };
            accented && column.intersects(shape.visual_bounding_rect())
        })
    }

    /// A band type without gain (Low Pass) draws its Gain knob inactive:
    /// no accent, and a drag leaves the gain alone; a Peaking band's
    /// Gain knob is accented and takes the drag.
    #[test]
    fn the_gain_knob_is_inactive_for_a_type_without_gain() {
        for (kind, active) in [
            (BandType::Filter(FilterKind::LowPass), false),
            (BandType::Filter(FilterKind::Peaking), true),
        ] {
            let controls = probe_controls();
            band_control(&controls, 0, SLOT_TYPE)
                .value
                .set(kind.to_param_value());
            band_control(&controls, 0, SLOT_GAIN).value.set(3.0);
            let ctx = crate::fonts::context();
            let shapes = readout_frame(&ctx, &controls, Vec::new());
            assert_eq!(gain_column_accented(&shapes), active, "{}", kind.label());
            let (_, knob) = gain_column(&shapes);
            let up = knob - egui::vec2(0.0, 40.0);
            let button = |pos, pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            for events in [
                vec![egui::Event::PointerMoved(knob)],
                vec![button(knob, true)],
                vec![egui::Event::PointerMoved(up)],
                vec![button(up, false)],
            ] {
                readout_frame(&ctx, &controls, events);
            }
            let moved = band_control(&controls, 0, SLOT_GAIN).value.get() != 3.0;
            assert_eq!(moved, active, "{}: the drag", kind.label());
        }
    }
}

#[cfg(test)]
mod polish_tests {
    use super::*;

    const ACCENT: egui::Color32 = egui::Color32::from_rgb(250, 10, 200);

    fn flatten(out: &egui::FullOutput) -> Vec<egui::Shape> {
        let mut flat = Vec::new();
        for s in &out.shapes {
            crate::ui::panel_probe::walk(&s.shape, &mut |shape| flat.push(shape.clone()));
        }
        flat
    }

    /// One frame of the graph with band 0 selected; band 0 live, band 1 Off, the rest live.
    fn graph_frame(mode: DisplayMode) -> Vec<egui::Shape> {
        let ctx = crate::fonts::context();
        let controls = probe_controls();
        let live = BandValues {
            kind: BandType::Filter(FilterKind::Peaking),
            freq_hz: 1000.0,
            gain_db: 3.0,
            q: 1.0,
            slope_stages: 1,
        };
        let mut bands = [live; BAND_COUNT];
        for (i, b) in bands.iter_mut().enumerate() {
            b.freq_hz = 100.0 * (i as f32 + 1.0) * 3.0;
        }
        bands[1].kind = BandType::Off;
        let history = HeatmapHistory::new();
        let columns = vec![-30.0_f32; DISPLAY_COLUMNS];
        let out = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                ui.visuals_mut().selection.bg_fill = ACCENT;
                let rect =
                    egui::Rect::from_min_size(egui::pos2(10.0, 30.0), egui::vec2(700.0, 300.0));
                let mut selected = 0;
                let lane = GraphLane {
                    bands: &bands,
                    spectrum_pre: Some(&columns),
                    spectrum_post: Some(&columns),
                    heatmap: Some(&history),
                    ..GraphLane::whole(&bands)
                };
                draw_graph(
                    ui,
                    rect,
                    &lane,
                    48_000.0,
                    &mut selected,
                    &controls,
                    mode,
                    1.0,
                );
            });
        });
        flatten(&out)
    }

    /// The fills of the band tokens' circles, by band number (the circle under each digit).
    fn token_fill_of(shapes: &[egui::Shape], band: usize) -> egui::Color32 {
        let digit = format!("{}", band + 1);
        let centre = shapes
            .iter()
            .find_map(|s| match s {
                egui::Shape::Text(t) if t.galley.text() == digit => {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("the token digit");
        shapes
            .iter()
            .find_map(|s| match s {
                egui::Shape::Circle(c)
                    if c.fill != egui::Color32::TRANSPARENT
                        && (c.center - centre).length() < 3.0 =>
                {
                    Some(c.fill)
                }
                _ => None,
            })
            .expect("the token circle")
    }

    /// Band 0's Q after the wheel turns `points` over its token with `held` down.
    fn q_after_wheel(held: egui::Modifiers, points: f32) -> f32 {
        let ctx = crate::fonts::context();
        let controls = probe_controls();
        band_control(&controls, 0, SLOT_Q).value.set(1.0);
        let mut bands = [BandValues {
            kind: BandType::Filter(FilterKind::Peaking),
            freq_hz: 1000.0,
            gain_db: 3.0,
            q: 1.0,
            slope_stages: 1,
        }; BAND_COUNT];
        bands[0].freq_hz = 300.0;
        let rect = egui::Rect::from_min_size(egui::pos2(10.0, 30.0), egui::vec2(700.0, 300.0));
        let token = egui::pos2(freq_to_x(300.0, rect), db_to_y(3.0, rect));
        let frame = |events: Vec<egui::Event>| {
            let input = egui::RawInput {
                modifiers: held,
                events,
                ..Default::default()
            };
            crate::headless_frame::run_frame(&ctx, input, |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    let mut selected = 0;
                    let lane = GraphLane {
                        bands: &bands,
                        spectrum_pre: None,
                        spectrum_post: None,
                        heatmap: None,
                        ..GraphLane::whole(&bands)
                    };
                    let curve = DisplayMode::Curve;
                    draw_graph(
                        ui,
                        rect,
                        &lane,
                        48_000.0,
                        &mut selected,
                        &controls,
                        curve,
                        1.0,
                    );
                });
            });
        };
        frame(vec![egui::Event::PointerMoved(token)]);
        frame(vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, points),
            modifiers: held,
            phase: egui::TouchPhase::Move,
        }]);
        band_control(&controls, 0, SLOT_Q).value.get()
    }

    #[test]
    fn the_precision_key_makes_the_wheel_over_a_band_change_its_q_a_tenth_as_far() {
        let plain = (q_after_wheel(egui::Modifiers::NONE, 20.0) - 1.0).abs();
        let fine = (q_after_wheel(egui::Modifiers::SHIFT, 20.0) - 1.0).abs();
        assert!(plain > 0.01, "the wheel moves Q: {plain}");
        assert!(
            (fine * 10.0 - plain).abs() < plain * 0.15,
            "{fine} vs {plain}"
        );
    }

    #[test]
    fn an_active_band_token_is_drawn_in_the_curve_colour() {
        let shapes = graph_frame(DisplayMode::Curve);
        assert_eq!(token_fill_of(&shapes, 2), theme::palette().clip_fill);
    }

    /// A hash of what the graph paints: every path's points, circle, rect, line and text,
    /// rounded to a hundredth of a pixel, in paint order, for each Display mode.
    fn graph_shape_hash() -> u64 {
        // FNV-1a: stable across Rust versions, unlike `DefaultHasher`.
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        let at = |p: egui::Pos2| format!("{:.2},{:.2}", p.x, p.y);
        for mode in [
            DisplayMode::Curve,
            DisplayMode::Histogram,
            DisplayMode::Heatmap,
        ] {
            for shape in graph_frame(mode) {
                let line = match shape {
                    egui::Shape::Path(p) => p
                        .points
                        .iter()
                        .map(|&q| at(q))
                        .collect::<Vec<_>>()
                        .join(" "),
                    egui::Shape::LineSegment { points, .. } => {
                        format!("{} {}", at(points[0]), at(points[1]))
                    }
                    egui::Shape::Circle(c) => {
                        format!("o {} {} {:?}", at(c.center), c.radius, c.fill)
                    }
                    egui::Shape::Rect(r) => format!("r {} {}", at(r.rect.min), at(r.rect.max)),
                    egui::Shape::Text(t) => format!("t {} {}", at(t.pos), t.galley.text()),
                    _ => String::new(),
                };
                hash = line.bytes().fold(hash, |h, b| {
                    (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
                });
            }
        }
        hash
    }

    #[test]
    fn the_single_graph_draws_the_same_shapes() {
        // Recorded (FNV-1a) against the graph before the GraphLane refactor and again after the
        // split; the single graph's shapes did not change.
        assert_eq!(graph_shape_hash(), 4_548_652_082_801_038_216);
    }

    #[test]
    fn the_selected_band_token_is_drawn_in_the_accent() {
        let shapes = graph_frame(DisplayMode::Curve);
        assert_eq!(token_fill_of(&shapes, 0), ACCENT);
    }

    #[test]
    fn an_off_band_token_is_grey() {
        let shapes = graph_frame(DisplayMode::Curve);
        let fill = token_fill_of(&shapes, 1);
        assert_eq!(fill, TOKEN_OFF_GREY);
        assert!(fill.r() == fill.g() && fill.g() == fill.b());
    }

    #[test]
    fn the_heatmap_is_painted_before_the_grid() {
        let shapes = graph_frame(DisplayMode::Heatmap);
        let mesh = shapes
            .iter()
            .position(|s| matches!(s, egui::Shape::Mesh(_)))
            .expect("the heatmap mesh");
        let grid = shapes
            .iter()
            .position(|s| matches!(s, egui::Shape::LineSegment { .. }))
            .expect("a grid line");
        assert!(mesh < grid, "mesh at {mesh}, first grid line at {grid}");
    }

    #[test]
    fn zone_pill_text_is_black() {
        let shapes = graph_frame(DisplayMode::Curve);
        let zone = FREQ_ZONES[0].0;
        let texts: Vec<_> = shapes
            .iter()
            .filter_map(|s| match s {
                egui::Shape::Text(t) if t.galley.text() == zone => Some(t),
                _ => None,
            })
            .collect();
        assert!(!texts.is_empty());
        for t in texts {
            let colour = t.galley.job.sections[0].format.color;
            assert!(colour == egui::Color32::BLACK || t.fallback_color == egui::Color32::BLACK);
        }
    }

    fn readout_shapes(kind: BandType) -> Vec<egui::Shape> {
        let ctx = crate::fonts::context();
        let controls = probe_controls();
        band_control(&controls, 0, SLOT_TYPE)
            .value
            .set(kind.to_param_value());
        let out = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                ui.set_width(PANEL_WIDTH);
                draw_band_readout(ui, 0, &controls, 0, read_band(&controls, 0));
            });
        });
        flatten(&out)
    }

    fn text_rect(shapes: &[egui::Shape], text: &str) -> Option<egui::Rect> {
        shapes.iter().find_map(|s| match s {
            egui::Shape::Text(t) if t.galley.text() == text => Some(t.visual_bounding_rect()),
            _ => None,
        })
    }

    #[test]
    fn the_type_knob_is_labelled_type() {
        for kind in [BandType::Filter(FilterKind::HighShelf), BandType::Off] {
            let shapes = readout_shapes(kind);
            assert!(text_rect(&shapes, "Type").is_some(), "{}", kind.label());
        }
    }

    #[test]
    fn the_band_label_has_its_type_beneath_it() {
        let kind = BandType::Filter(FilterKind::HighShelf);
        let shapes = readout_shapes(kind);
        let band = text_rect(&shapes, "Band 1").expect("the band label");
        let ty = text_rect(&shapes, kind.label()).expect("the type name");
        assert!(ty.top() >= band.bottom() - 1.0, "{band:?} / {ty:?}");
        assert!((ty.left() - band.left()).abs() < 1.0);
        // Top-aligned: the band label sits at the row's top, above the knob titles.
        let type_title = text_rect(&shapes, "Type").unwrap();
        assert!((band.top() - type_title.top()).abs() < 2.0);
    }
}

#[cfg(test)]
mod panel_height_probe {
    use super::*;

    /// The window used to be a fixed 620px of content; the measured
    /// height must come in well under that and still fit the graph plus
    /// the two control rows.
    #[test]
    fn measured_height_is_tight_but_fits_the_graph_and_rows() {
        let h = measure_panel_height();
        assert!(h > 400.0 && h < 520.0, "measured content height {h}px");
    }
}

#[cfg(test)]
mod taper_tests {
    use super::*;

    /// Every band's knobs, each band selected in turn, against the
    /// declared formats; and every knob the panel draws (every control)
    /// declared its taper, so no knob helper can skip it.
    #[test]
    fn tapered_knobs_match_the_panel() {
        let controls = probe_controls();
        let tap = SpectrumTap::new(TapLayout::Stereo);
        for band in 0..BAND_COUNT {
            crate::ui::effects_ui::assert_drawn_tapers_match_panel_formats(
                crate::BUNDLED_PARAMETRIC_EQ_ID,
                false,
                &controls,
                |ui| {
                    ui.memory_mut(|m| m.data.insert_temp(selected_band_id(0), band));
                    ui.set_width(PANEL_WIDTH);
                    draw_panel(ui, 0, &controls, 48_000, Some(&tap));
                },
            );
        }
        for control in &controls {
            assert!(
                control.range.declared_taper().is_some(),
                "'{}': every control is a knob, and every knob declares its taper",
                control.name()
            );
        }
    }
}

#[cfg(test)]
mod probe_vs_plugin_tests {
    /// `probe_controls` mirrors the real plugin's params.
    #[test]
    fn the_probe_matches_the_bundled_plugin() {
        super::super::panel_probe::assert_probe_matches_bundled_plugin(
            "Slim Parametric EQ",
            &super::probe_controls(),
        );
    }
}
