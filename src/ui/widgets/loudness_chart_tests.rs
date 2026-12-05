use super::*;

const CHART: egui::Rect = egui::Rect::from_min_max(egui::pos2(20.0, 20.0), egui::pos2(220.0, 60.0));

fn silent() -> LoudnessReadings {
    reading_of(f32::NEG_INFINITY)
}

/// Every measure reads `db`.
fn reading_of(db: f32) -> LoudnessReadings {
    LoudnessReadings {
        lufs: db,
        db,
        dba: db,
    }
}

thread_local! {
    /// One context per test thread: a click needs the pointer and the widgets of the frames
    /// before it.
    static CTX: egui::Context = crate::fonts::context();
}

/// One frame of the chart over `CHART`, with `events`.
fn frame(
    state: &mut LoudnessChartState,
    readings: LoudnessReadings,
    time: f64,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    let ctx = CTX.with(|c| c.clone());
    let input = egui::RawInput {
        time: Some(time),
        events,
        ..Default::default()
    };
    crate::headless_frame::run_frame(&ctx, input, |ui| {
        loudness_chart(
            ui,
            CHART,
            state,
            0.016,
            time,
            readings,
            egui::Color32::LIGHT_BLUE,
            &[],
        );
    })
}

fn text_rect(out: &egui::FullOutput, text: &str) -> egui::Rect {
    crate::ui::panel_probe::find_text(&out.shapes, text)
        .unwrap_or_else(|| panic!("no text {text:?} drawn"))
}

/// The unit's rect once the chart reads `db` in LUFS.
fn unit_after(db: f32) -> egui::Rect {
    let mut state = LoudnessChartState::new(LoudnessMode::Lufs);
    text_rect(&frame(&mut state, reading_of(db), 0.0, Vec::new()), "LUFS")
}

fn click_chart(state: &mut LoudnessChartState, time: f64) {
    let at = CHART.center();
    let button = |pressed| egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    // The pointer arrives a frame before it presses, the widget is known from the frame before.
    for events in [
        Vec::new(),
        vec![egui::Event::PointerMoved(at)],
        vec![button(true)],
        vec![button(false)],
    ] {
        frame(state, silent(), time, events);
    }
}

/// Feeds `seconds` of `db` in 16 ms frames from `*now`; the last reading.
fn feed(state: &mut LoudnessChartState, db: f32, seconds: f32, now: &mut f64) -> f32 {
    let mut reading = f32::NEG_INFINITY;
    for _ in 0..(seconds / 0.016).round() as usize {
        reading = state.song.update(db, 0.016, *now);
        *now += 0.016;
    }
    reading
}

#[test]
fn the_readout_reads_value_then_unit_inside_the_canvas_top_left() {
    let mut state = LoudnessChartState::new(LoudnessMode::Lufs);
    let out = frame(&mut state, reading_of(-16.0), 0.0, Vec::new());
    let (value, unit) = (text_rect(&out, "-16"), text_rect(&out, "LUFS"));
    assert!(CHART.contains_rect(value) && CHART.contains_rect(unit));
    assert!(value.max.x < unit.min.x, "value, then unit");
    assert!(
        value.min.x - CHART.min.x < 12.0 && unit.min.y - CHART.min.y < 8.0,
        "top left: {value:?} {unit:?}"
    );
}

#[test]
fn the_unit_does_not_move_when_the_value_changes_or_goes_to_minus_infinity() {
    let at = unit_after(-3.0).min.x;
    for db in [-16.0, -60.0, f32::NEG_INFINITY, -100.0] {
        assert_eq!(unit_after(db).min.x, at, "{db} dB");
    }
}

#[test]
fn values_are_whole_numbers_right_aligned() {
    let right_edge = |db: f32, text: &str| {
        let mut state = LoudnessChartState::new(LoudnessMode::Lufs);
        text_rect(&frame(&mut state, reading_of(db), 0.0, Vec::new()), text)
            .max
            .x
    };
    assert_eq!(right_edge(-16.4, "-16"), right_edge(-3.6, "-4"));
    assert_eq!(right_edge(-60.0, "-60"), right_edge(-3.0, "-3"));
    assert_eq!(
        right_edge(-60.0, "-60"),
        right_edge(f32::NEG_INFINITY, "-∞")
    );
    assert_eq!(value_text(-0.4), "0", "no minus zero");
}

#[test]
fn nothing_is_drawn_outside_the_charts_rect() {
    let mut state = LoudnessChartState::new(LoudnessMode::Db);
    let mut now = 0.0;
    feed(&mut state, -6.0, 1.0, &mut now);
    let out = frame(&mut state, reading_of(-6.0), now, Vec::new());
    for clipped in &out.shapes {
        assert!(
            CHART.contains_rect(clipped.clip_rect),
            "{:?}",
            clipped.clip_rect
        );
    }
}

#[test]
fn a_click_cycles_lufs_db_dba_and_restarts_the_curve() {
    let mut state = LoudnessChartState::new(LoudnessMode::Lufs);
    let mut now = 0.0;
    feed(&mut state, -20.0, 1.0, &mut now);
    assert!(state.plotted_points() > 30);
    for (expected, unit) in [
        (LoudnessMode::Db, "dB"),
        (LoudnessMode::DbA, "dB(A)"),
        (LoudnessMode::Lufs, "LUFS"),
    ] {
        feed(&mut state, -20.0, 0.3, &mut now);
        click_chart(&mut state, now);
        assert_eq!(state.mode(), expected);
        assert_eq!(state.plotted_points(), 0, "the curve restarts");
        now += 0.5;
        let out = frame(&mut state, reading_of(-20.0), now, Vec::new());
        text_rect(&out, unit);
    }
}

#[test]
fn every_chart_uses_the_same_timings_per_mode() {
    // No constructor takes ballistics: two charts of a mode answer the same input alike.
    for mode in [LoudnessMode::Lufs, LoudnessMode::Db, LoudnessMode::DbA] {
        let (mut a, mut b) = (LoudnessChartState::new(mode), LoudnessChartState::new(mode));
        let (mut now_a, mut now_b) = (0.0, 0.0);
        for db in [-6.0, -36.0, -20.0] {
            assert_eq!(
                feed(&mut a, db, 0.5, &mut now_a),
                feed(&mut b, db, 0.5, &mut now_b)
            );
        }
        assert_eq!(a.song.history, b.song.history, "{mode:?}");
    }
}

#[test]
fn db_mode_follows_the_newest_peak_within_a_second() {
    // The Mixer VU's ballistics, no hold and 24 dB/s: a 24 dB fall (-6 to -30) takes one second.
    let mut state = LoudnessChartState::new(LoudnessMode::Db);
    let mut now = 0.0;
    feed(&mut state, -6.0, 1.0, &mut now);
    let reading = feed(&mut state, -30.0, 1.1, &mut now);
    assert!((reading - -30.0).abs() < 3.0, "reads {reading} dB");
    assert_eq!(
        feed(&mut state, -6.0, 0.016, &mut now),
        -6.0,
        "a rise lands at once"
    );
}

#[test]
fn lufs_mode_shows_the_short_term_value_as_it_is() {
    // The 3 s averaging is the meter's (`short_term_loudness_*` in `metering`): the chart adds
    // no hold and no smoothing, the readout and the plotted line both are the measure.
    let mut state = LoudnessChartState::new(LoudnessMode::Lufs);
    let mut now = 0.0;
    for db in [-40.0, -20.0, -35.0] {
        assert_eq!(feed(&mut state, db, 0.032, &mut now), db);
        assert_eq!(state.song.history.back().unwrap().1, db);
    }
}

#[test]
fn a_reset_keeps_the_mode() {
    let mut state = LoudnessChartState::new(LoudnessMode::DbA);
    state.song.update(-6.0, 0.016, 0.0);
    state.reset();
    assert_eq!(state.mode(), LoudnessMode::DbA);
    assert_eq!(state.plotted_points(), 0);
}

#[test]
fn the_history_keeps_only_the_window() {
    let mut state = LoudnessChartState::new(LoudnessMode::Db);
    for step in 0..200 {
        state.song.update(-20.0, 0.1, step as f64 * 0.1);
    }
    let first = state.song.history.front().unwrap().0;
    let last = state.song.history.back().unwrap().0;
    assert!(last - first <= LOUDNESS_CHART_WINDOW_SECONDS);
    assert!(state.song.history.len() < 200);
}

#[test]
fn a_momentary_line_is_eased_down_not_up() {
    let mut state = LoudnessChartState::new(LoudnessMode::Db);
    state.song.update(-40.0, 0.016, 0.0);
    state.song.update(-6.0, 0.016, 0.016);
    assert_eq!(
        state.song.history.back().unwrap().1,
        -6.0,
        "a rise lands at once"
    );
    state.song.update(-40.0, 0.016, 0.032);
    let eased = state.song.history.back().unwrap().1;
    assert!(eased < -6.0 && eased > -40.0, "a drop eases: {eased}");
}

const REFERENCE_COLOR: egui::Color32 = egui::Color32::from_rgb(200, 60, 60);

/// One frame with `extra` curves, over the same `readings` for the song.
fn frame_with(
    state: &mut LoudnessChartState,
    readings: LoudnessReadings,
    time: f64,
    extra: &[ExtraSeries],
) -> egui::FullOutput {
    let ctx = CTX.with(|c| c.clone());
    let input = egui::RawInput {
        time: Some(time),
        ..Default::default()
    };
    crate::headless_frame::run_frame(&ctx, input, |ui| {
        loudness_chart(
            ui,
            CHART,
            state,
            0.016,
            time,
            readings,
            egui::Color32::LIGHT_BLUE,
            extra,
        );
    })
}

/// The curve lines drawn, in paint order, as `(width, colour)`.
fn curve_lines(out: &egui::FullOutput) -> Vec<(f32, egui::Color32)> {
    out.shapes
        .iter()
        .filter_map(|c| match &c.shape {
            egui::Shape::LineSegment { .. } | egui::Shape::Rect(_) => None,
            egui::Shape::Path(p) => match &p.stroke.color {
                egui::epaint::ColorMode::Solid(color) => Some((p.stroke.width, *color)),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

fn run_frames(state: &mut LoudnessChartState, extra: &[ExtraSeries]) -> egui::FullOutput {
    let mut out = None;
    for step in 0..4 {
        out = Some(frame_with(
            state,
            reading_of(-20.0),
            step as f64 * 0.016,
            extra,
        ));
    }
    out.unwrap()
}

#[test]
fn no_reference_draws_todays_chart() {
    let mut state = LoudnessChartState::new(LoudnessMode::Lufs);
    let out = run_frames(&mut state, &[]);
    assert_eq!(
        curve_lines(&out),
        vec![(1.25, egui::Color32::LIGHT_BLUE)],
        "one curve, the song's, in today's line"
    );
    assert_eq!(state.extra_points(1), None);
}

#[test]
fn a_deleted_references_curve_goes() {
    let mut state = LoudnessChartState::new(LoudnessMode::Lufs);
    let extra = [(7, reading_of(-10.0), REFERENCE_COLOR)];
    run_frames(&mut state, &extra);
    assert_eq!(state.extra_points(7), Some(4));
    let out = run_frames(&mut state, &[]);
    assert_eq!(state.extra_points(7), None);
    assert_eq!(curve_lines(&out).len(), 1);
    run_frames(&mut state, &extra);
    assert_eq!(state.extra_points(7), Some(4), "a new one starts empty");
}

#[test]
fn the_songs_curve_is_drawn_last_in_todays_colour_and_each_reference_thinner_in_its_track_colour() {
    let mut state = LoudnessChartState::new(LoudnessMode::Lufs);
    let other = egui::Color32::from_rgb(60, 200, 60);
    let extra = [
        (7, reading_of(-10.0), REFERENCE_COLOR),
        (8, reading_of(-30.0), other),
    ];
    let lines = curve_lines(&run_frames(&mut state, &extra));
    assert_eq!(
        lines,
        vec![
            (0.75, REFERENCE_COLOR),
            (0.75, other),
            (1.25, egui::Color32::LIGHT_BLUE),
        ]
    );
}

#[test]
fn the_corner_reading_stays_the_songs() {
    let mut state = LoudnessChartState::new(LoudnessMode::Lufs);
    let extra = [(7, reading_of(-6.0), REFERENCE_COLOR)];
    let out = run_frames(&mut state, &extra);
    text_rect(&out, "-20");
    assert!(crate::ui::panel_probe::find_text(&out.shapes, "-6").is_none());
}

#[test]
fn the_recording_input_and_the_bus_window_charts_pass_no_extra() {
    let source = include_str!("../input_source_ui.rs");
    let calls = source.matches("loudness_chart(ui,").count();
    assert!(calls >= 1);
    assert_eq!(source.matches("color, &[]);").count(), calls);
}
