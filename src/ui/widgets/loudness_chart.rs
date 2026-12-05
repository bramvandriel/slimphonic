//! The loudness chart the Master row and the Recording dialog's Level row share, drawing and
//! behaviour in one place: a filled dB curve over the last few seconds with its reading
//! ("<value> <unit>") inside the canvas, top left. A click cycles the measure (LUFS, dB,
//! dB(A)) and restarts the curve. What is measured, and how fast the reading and the line
//! follow it, is fixed per measure here, so every chart behaves alike.

use std::collections::VecDeque;

use crate::metering;
use eframe::egui;

use super::{paint_filled_curve, paint_filled_curve_with_width};

/// How far back the chart's window reaches.
pub(crate) const LOUDNESS_CHART_WINDOW_SECONDS: f64 = 5.0;
/// The chart's vertical dB range; quieter reads as a flat floor.
pub(crate) const LOUDNESS_CHART_DB_FLOOR: f32 = -60.0;
pub(crate) const LOUDNESS_CHART_DB_CEIL: f32 = 6.0;

/// Momentary measures (dB, dB(A)): the reading follows the newest level with the Mixer VU's
/// ballistics, the plotted line falls with this release (rises at once).
const MOMENTARY_LINE_RELEASE_SECONDS: f32 = 0.15;
// Short-term LUFS is already a 3 s average (`metering::LevelMeter`): reading and line show it
// as it is, with no further hold or smoothing.

/// A Reference's line, thinner than the song's.
const EXTRA_LINE_WIDTH: f32 = 0.75;

const READOUT_FONT_SIZE: f32 = 10.0;
const READOUT_INSET: egui::Vec2 = egui::vec2(4.0, 3.0);
/// Between the value slot and the unit.
const READOUT_UNIT_GAP: f32 = 3.0;

/// What the chart measures; a click moves to the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LoudnessMode {
    /// Short-term (3 s) K-weighted loudness, EBU R128.
    Lufs,
    /// The newest sample peak.
    Db,
    /// A-weighted level over 400 ms.
    DbA,
}

impl LoudnessMode {
    fn next(self) -> Self {
        match self {
            Self::Lufs => Self::Db,
            Self::Db => Self::DbA,
            Self::DbA => Self::Lufs,
        }
    }

    fn unit(self) -> &'static str {
        match self {
            Self::Lufs => "LUFS",
            Self::Db => "dB",
            Self::DbA => "dB(A)",
        }
    }

    fn hover(self) -> &'static str {
        match self {
            Self::Lufs => {
                "Short-term loudness (LUFS): K-weighted, averaged over 3 seconds, slow and steady. \
                 Click for the peak level (dB), then the A-weighted level (dB(A)); the curve restarts."
            }
            Self::Db => {
                "Peak level (dB): the loudest sample, reading the newest moment. \
                 Click for the A-weighted level (dB(A)), then LUFS; the curve restarts."
            }
            Self::DbA => {
                "A-weighted level (dB(A)): ear-weighted RMS over 400 ms. \
                 Click for loudness (LUFS), then the peak level (dB); the curve restarts."
            }
        }
    }

    /// The readout's ballistics: `(hold seconds, decay dB per second)`, `None` for the reading
    /// as measured.
    fn reading_ballistics(self) -> Option<(f32, f32)> {
        match self {
            Self::Lufs => None,
            Self::Db | Self::DbA => {
                Some((metering::VU_HOLD_SECONDS, metering::VU_DECAY_DB_PER_SECOND))
            }
        }
    }

    /// The plotted line's release time constant, `None` for the line as measured.
    fn line_release_seconds(self) -> Option<f32> {
        match self {
            Self::Lufs => None,
            Self::Db | Self::DbA => Some(MOMENTARY_LINE_RELEASE_SECONDS),
        }
    }
}

/// The three readings a chart can show, in dB, taken once per frame by its caller.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LoudnessReadings {
    pub(crate) lufs: f32,
    pub(crate) db: f32,
    pub(crate) dba: f32,
}

impl LoudnessReadings {
    fn of(self, mode: LoudnessMode) -> f32 {
        match mode {
            LoudnessMode::Lufs => self.lufs,
            LoudnessMode::Db => self.db,
            LoudnessMode::DbA => self.dba,
        }
    }
}

/// One plotted curve's memory: its history and the ballistics of its line and reading. The
/// song and each extra series are one of these.
struct Series {
    /// The plotted readings, oldest first, as `(time, dB)`.
    history: VecDeque<(f64, f32)>,
    /// The numeric readout's ballistics (`LoudnessMode::reading_ballistics`).
    reading_hold: Option<metering::PeakHold>,
    /// The plotted line (`LoudnessMode::line_release_seconds`).
    smoother: Option<metering::AsymmetricSmoother>,
}

impl Series {
    fn new(mode: LoudnessMode) -> Self {
        Self {
            history: VecDeque::new(),
            reading_hold: mode
                .reading_ballistics()
                .map(|(hold, decay)| metering::PeakHold::new(hold, decay)),
            smoother: mode
                .line_release_seconds()
                .map(metering::AsymmetricSmoother::new),
        }
    }

    /// Feeds one frame's reading: the plotted point, the window trimmed;
    /// returns the reading for the readout.
    fn update(&mut self, current_db: f32, dt_seconds: f32, now: f64) -> f32 {
        let plotted = match &mut self.smoother {
            Some(smoother) => smoother.update(current_db, dt_seconds),
            None => current_db,
        };
        self.history.push_back((now, plotted));
        while self
            .history
            .front()
            .is_some_and(|&(t, _)| now - t > LOUDNESS_CHART_WINDOW_SECONDS)
        {
            self.history.pop_front();
        }
        match &mut self.reading_hold {
            Some(hold) => hold.update(current_db, dt_seconds),
            None => current_db,
        }
    }

    /// The history as points in the canvas.
    fn points(
        &self,
        time_to_x: impl Fn(f64) -> f32,
        db_to_y: impl Fn(f32) -> f32,
    ) -> Vec<egui::Pos2> {
        self.history
            .iter()
            .map(|&(t, db)| {
                let db = if db.is_finite() {
                    db
                } else {
                    LOUDNESS_CHART_DB_FLOOR
                };
                egui::pos2(time_to_x(t), db_to_y(db))
            })
            .collect()
    }
}

/// One extra curve beside the song's: a key that stays with its source (a Reference track's
/// id), its readings this frame and its colour.
pub(crate) type ExtraSeries = (u64, LoudnessReadings, egui::Color32);

/// What the chart keeps across frames.
pub(crate) struct LoudnessChartState {
    mode: LoudnessMode,
    /// The song's curve.
    song: Series,
    /// The extra curves by key, in the order they were first seen; a key no longer passed is
    /// dropped, so a deleted source's history goes and a new one starts empty.
    extras: Vec<(u64, Series)>,
}

impl LoudnessChartState {
    pub(crate) fn new(mode: LoudnessMode) -> Self {
        Self {
            mode,
            song: Series::new(mode),
            extras: Vec::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn mode(&self) -> LoudnessMode {
        self.mode
    }

    #[cfg(test)]
    pub(crate) fn plotted_points(&self) -> usize {
        self.song.history.len()
    }

    #[cfg(test)]
    pub(crate) fn extra_points(&self, key: u64) -> Option<usize> {
        self.extras
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, s)| s.history.len())
    }

    /// Forgets everything shown (a new source); the mode stays.
    pub(crate) fn reset(&mut self) {
        *self = Self::new(self.mode);
    }

    /// Feeds each extra series its reading, dropping those not passed.
    fn update_extras(&mut self, extra: &[ExtraSeries], dt_seconds: f32, now: f64) {
        self.extras.retain(|(k, _)| extra.iter().any(|e| e.0 == *k));
        for &(key, readings, _) in extra {
            let at = match self.extras.iter().position(|(k, _)| *k == key) {
                Some(at) => at,
                None => {
                    self.extras.push((key, Series::new(self.mode)));
                    self.extras.len() - 1
                }
            };
            self.extras[at]
                .1
                .update(readings.of(self.mode), dt_seconds, now);
        }
    }
}

/// The text of a reading's value: a whole number, "-∞" when silent.
fn value_text(reading_db: f32) -> String {
    // Anything this quiet (or truly silent, `NEG_INFINITY`) just reads
    // as "-∞" rather than a meaninglessly precise very-negative number.
    if reading_db <= metering::VU_SILENT_AT_DBFS {
        "-∞".to_string()
    } else {
        format!("{}", reading_db.round() as i32)
    }
}

/// Draws the chart in `rect` (allocated here, click-sensitive), fed this frame's `readings`;
/// a click cycles the mode and restarts the curve (the response says it was clicked). The
/// readout "<value> <unit>" sits top left inside the canvas, the value right-aligned in a
/// slot as wide as "-88" or "-∞", so the unit never moves. `extra` curves (one per Reference
/// track) are drawn first, thinner, in their own colour; the song's curve and the readout,
/// which stays the song's, come last and on top.
#[allow(clippy::too_many_arguments)]
pub(crate) fn loudness_chart(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    state: &mut LoudnessChartState,
    dt_seconds: f32,
    now: f64,
    readings: LoudnessReadings,
    color: egui::Color32,
    extra: &[ExtraSeries],
) -> egui::Response {
    let reading = state.song.update(readings.of(state.mode), dt_seconds, now);
    state.update_extras(extra, dt_seconds, now);
    let response = ui.allocate_rect(rect, egui::Sense::click());
    let response = response.on_hover_text(state.mode.hover());
    if response.clicked() {
        *state = LoudnessChartState::new(state.mode.next());
    }

    let painter = ui.painter().with_clip_rect(rect);
    painter.rect_filled(rect, 2.0, ui.visuals().extreme_bg_color);
    painter.rect_stroke(
        rect,
        2.0,
        egui::Stroke::new(1.0_f32, egui::Color32::from_gray(90)),
        egui::StrokeKind::Inside,
    );

    let db_to_y = |db: f32| -> f32 {
        let t = ((db - LOUDNESS_CHART_DB_FLOOR)
            / (LOUDNESS_CHART_DB_CEIL - LOUDNESS_CHART_DB_FLOOR))
            .clamp(0.0, 1.0);
        rect.max.y - t * rect.height()
    };
    let time_to_x = |t: f64| -> f32 {
        rect.max.x - ((now - t) / LOUDNESS_CHART_WINDOW_SECONDS) as f32 * rect.width()
    };

    for (key, series) in &state.extras {
        if let Some(&(_, _, extra_color)) = extra.iter().find(|e| e.0 == *key) {
            let points = series.points(time_to_x, db_to_y);
            paint_filled_curve_with_width(
                &painter,
                &points,
                rect.max.y,
                extra_color,
                EXTRA_LINE_WIDTH,
            );
        }
    }
    let points = state.song.points(time_to_x, db_to_y);
    paint_filled_curve(&painter, &points, rect.max.y, color);

    let font = egui::FontId::proportional(READOUT_FONT_SIZE);
    let slot_width = ["-88", "-∞"]
        .iter()
        .map(|widest| {
            painter
                .layout_no_wrap(widest.to_string(), font.clone(), color)
                .size()
                .x
        })
        .fold(0.0, f32::max);
    let top = rect.min + READOUT_INSET;
    let value_right = top.x + slot_width;
    painter.text(
        egui::pos2(value_right, top.y),
        egui::Align2::RIGHT_TOP,
        value_text(reading),
        font.clone(),
        color,
    );
    painter.text(
        egui::pos2(value_right + READOUT_UNIT_GAP, top.y),
        egui::Align2::LEFT_TOP,
        state.mode.unit(),
        font,
        color,
    );
    response
}

#[cfg(test)]
#[path = "loudness_chart_tests.rs"]
mod tests;
