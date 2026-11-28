//! The loudness-history chart the Master row and the Recording dialog's
//! Level row share: a filled dB curve over the last few seconds, the
//! plotted line instant up and eased down, with a slowly decaying numeric
//! reading. The caller owns what is measured (mode, source) and what a
//! click means.

use std::collections::VecDeque;

use crate::metering;
use eframe::egui;

use super::paint_filled_curve;

/// How far back the chart's window reaches.
pub(crate) const LOUDNESS_CHART_WINDOW_SECONDS: f64 = 5.0;
/// The chart's vertical dB range; quieter reads as a flat floor.
pub(crate) const LOUDNESS_CHART_DB_FLOOR: f32 = -60.0;
pub(crate) const LOUDNESS_CHART_DB_CEIL: f32 = 6.0;

/// What the chart keeps across frames.
pub(crate) struct LoudnessChartState {
    /// The plotted readings, oldest first, as `(time, dB)`.
    history: VecDeque<(f64, f32)>,
    /// Slow-decaying peak hold for the numeric readout, so it can be read
    /// at a glance.
    reading_hold: metering::PeakHold,
    /// The plotted line (`metering::AsymmetricSmoother`).
    smoother: metering::AsymmetricSmoother,
    /// The readout's last held value, which the Recording dialog's light reads too.
    held: f32,
}

impl LoudnessChartState {
    /// The Master row's chart: a slow readout, readable at a glance.
    pub(crate) fn new() -> Self {
        Self::with_reading(
            metering::MASTER_CHART_READING_HOLD_SECONDS,
            metering::MASTER_CHART_READING_DECAY_DB_PER_SECOND,
        )
    }

    /// A chart whose numeric readout holds `hold_seconds`, then falls `decay_db_per_second`.
    pub(crate) fn with_reading(hold_seconds: f32, decay_db_per_second: f32) -> Self {
        Self {
            history: VecDeque::new(),
            reading_hold: metering::PeakHold::new(hold_seconds, decay_db_per_second),
            smoother: metering::AsymmetricSmoother::new(metering::MASTER_CHART_RELEASE_SECONDS),
            held: f32::NEG_INFINITY,
        }
    }

    /// The held reading as of the last frame, in dB.
    pub(crate) fn held_reading(&self) -> f32 {
        self.held
    }

    #[cfg(test)]
    pub(crate) fn plotted_points(&self) -> usize {
        self.history.len()
    }

    /// Forgets everything shown (a new scale or a new source); the readout keeps its ballistics.
    pub(crate) fn reset(&mut self) {
        self.history.clear();
        self.reading_hold.reset();
        self.held = f32::NEG_INFINITY;
        self.smoother = metering::AsymmetricSmoother::new(metering::MASTER_CHART_RELEASE_SECONDS);
    }

    /// Feeds one frame's reading: the plotted point, the window trimmed;
    /// returns the held reading for the readout.
    fn update(&mut self, current_db: f32, dt_seconds: f32, now: f64) -> f32 {
        let plotted = self.smoother.update(current_db, dt_seconds);
        self.history.push_back((now, plotted));
        while self
            .history
            .front()
            .is_some_and(|&(t, _)| now - t > LOUDNESS_CHART_WINDOW_SECONDS)
        {
            self.history.pop_front();
        }
        self.held = self.reading_hold.update(current_db, dt_seconds);
        self.held
    }
}

/// Draws the chart in `rect` (allocated here, click-sensitive), fed
/// `current_db` for this frame. `label` sits top left, the held reading
/// top centre at `readout_x`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn loudness_chart(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    state: &mut LoudnessChartState,
    dt_seconds: f32,
    now: f64,
    current_db: f32,
    color: egui::Color32,
    label: &str,
    readout_x: f32,
) -> egui::Response {
    let held_reading = state.update(current_db, dt_seconds, now);
    let response = ui.allocate_rect(rect, egui::Sense::click());

    let painter = ui.painter();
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

    let points: Vec<egui::Pos2> = state
        .history
        .iter()
        .map(|&(t, db)| {
            egui::pos2(
                time_to_x(t),
                db_to_y(if db.is_finite() {
                    db
                } else {
                    LOUDNESS_CHART_DB_FLOOR
                }),
            )
        })
        .collect();
    paint_filled_curve(painter, &points, rect.max.y, color);

    painter.text(
        rect.min + egui::vec2(4.0, 3.0),
        egui::Align2::LEFT_TOP,
        label,
        egui::FontId::proportional(10.0),
        color,
    );

    // Anything this quiet (or truly silent, `NEG_INFINITY`) just reads
    // as "-∞" rather than a meaninglessly precise very-negative number.
    let reading_text = if held_reading <= metering::VU_SILENT_AT_DBFS {
        "-∞".to_string()
    } else {
        format!("{:.0}", held_reading)
    };
    painter.text(
        egui::pos2(readout_x, rect.min.y + 3.0),
        egui::Align2::CENTER_TOP,
        reading_text,
        egui::FontId::proportional(10.0),
        color,
    );
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_history_keeps_only_the_window() {
        let mut state = LoudnessChartState::new();
        for step in 0..200 {
            state.update(-20.0, 0.1, step as f64 * 0.1);
        }
        let first = state.history.front().unwrap().0;
        let last = state.history.back().unwrap().0;
        assert!(last - first <= LOUDNESS_CHART_WINDOW_SECONDS);
        assert!(state.history.len() < 200);
    }

    /// The reading after a loud second and `quiet_seconds` of a quiet level, frame by frame.
    fn reading_after_a_loud_moment(mut state: LoudnessChartState, quiet_seconds: f32) -> f32 {
        let dt = 0.016;
        let mut now = 0.0;
        for _ in 0..60 {
            state.update(-6.0, dt, now);
            now += dt as f64;
        }
        let mut reading = 0.0;
        for _ in 0..(quiet_seconds / dt) as usize {
            reading = state.update(-36.0, dt, now);
            now += dt as f64;
        }
        reading
    }

    #[test]
    fn the_input_readout_follows_the_newest_level_within_a_second_and_a_half() {
        let state = LoudnessChartState::with_reading(
            metering::VU_HOLD_SECONDS,
            metering::VU_DECAY_DB_PER_SECOND,
        );
        let reading = reading_after_a_loud_moment(state, 1.5);
        assert!((reading - -36.0).abs() < 3.0, "reads {reading} dB");
    }

    #[test]
    fn the_master_readout_keeps_its_slow_ballistics() {
        // 1 s hold then 6 dB/s: 1.5 s after the loud moment it is still near -6 dB.
        let reading = reading_after_a_loud_moment(LoudnessChartState::new(), 1.5);
        assert!(reading > -12.0, "reads {reading} dB");
    }

    #[test]
    fn a_reset_keeps_the_readout_ballistics() {
        let mut state = LoudnessChartState::with_reading(0.0, 24.0);
        state.update(-6.0, 0.016, 0.0);
        state.reset();
        let reading = reading_after_a_loud_moment(state, 1.5);
        assert!((reading - -36.0).abs() < 3.0, "reads {reading} dB");
    }

    #[test]
    fn a_reading_is_eased_down_not_up() {
        let mut state = LoudnessChartState::new();
        state.update(-40.0, 0.016, 0.0);
        state.update(-6.0, 0.016, 0.016);
        assert_eq!(
            state.history.back().unwrap().1,
            -6.0,
            "a rise lands at once"
        );
        state.update(-40.0, 0.016, 0.032);
        let eased = state.history.back().unwrap().1;
        assert!(eased < -6.0 && eased > -40.0, "a drop eases: {eased}");
    }
}
