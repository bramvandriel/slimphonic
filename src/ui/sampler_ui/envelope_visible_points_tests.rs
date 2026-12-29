use super::*;

fn params_with(
    attack_secs: f32,
    hold_secs: f32,
    decay_secs: f32,
    sustain_level: f32,
    release_secs: f32,
) -> resampling::AdsrParams {
    resampling::AdsrParams {
        delay_secs: 0.0,
        fall: resampling::Fall::Linear,
        attack_secs,
        attack_tension: 0.0,
        hold_secs,
        decay_secs,
        decay_tension: 0.0,
        sustain_level,
        release_secs,
        release_tension: 0.0,
        ..Default::default()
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

/// An exponential Release set under its 10 ms minimum plays 10 ms: the
/// curve keeps that shape and reaches silence, never cut off early.
#[test]
fn a_release_under_the_exponential_minimum_is_drawn_whole() {
    let mut short = params_with(0.0, 0.0, 0.002, 1.0, 0.002);
    short.fall = resampling::Fall::Exponential;
    let mut floor = short;
    floor.release_secs = 0.01;
    let a = envelope_visible_points(short, 0.0, 0.1, 200);
    let b = envelope_visible_points(floor, 0.0, 0.1, 200);
    assert_eq!(a.len(), b.len());
    for (p, q) in a.iter().zip(&b) {
        assert!((p.x - q.x).abs() < 1e-6 && (p.level - q.level).abs() < 1e-6);
    }
    let last = a.last().unwrap();
    assert!(last.level < 1e-3, "ends in silence: {}", last.level);
    // The 2 ms Decay and Release each last their 10 ms minimum.
    assert!((last.x - 0.2).abs() < 1e-3, "after 20 ms: x={}", last.x);
}

#[test]
fn the_peak_is_drawn_where_it_is_heard_from_the_note_start_at_the_note_speed() {
    // A 0.1 s Attack over a 4 s picture: (origin s, picture s per heard s, peak at x).
    let params = params_with(0.1, 0.0, 0.05, 0.7, 0.05);
    let cases = [
        (0.0, 1.0, 0.025),
        (2.0, 1.0, 0.525),
        (0.0, 2.0, 0.05),
        (2.0, 0.5, 0.5125),
        (2.0, -1.0, 0.475),
    ];
    for (origin, speed, peak_x) in cases {
        let (scroll, visible) = envelope_window(origin, speed, 0.0, 4.0);
        let points = envelope_visible_points(params, scroll, visible, 400);
        let peak = points.iter().find(|p| p.level >= 1.0).unwrap();
        assert!(
            (peak.x - peak_x).abs() < 0.005,
            "{origin} {speed}: {}",
            peak.x
        );
    }
}

#[test]
fn a_note_starts_where_it_plays_and_runs_at_the_speed_it_is_heard() {
    let slice = |pitch: f32, reverse: bool| crate::clap_host::SamplerSlice {
        slice: sample_asset::Slice {
            start: 0.3,
            end: 0.5,
            key: Some(60),
            gain_db: 0.0,
            pitch,
            reverse,
            manual: false,
            active: true,
        },
        played_start: 0.29,
    };
    // (Stretch's ratio, Step, selected slice) -> (start fraction, picture seconds per second).
    let cases = [
        (None, 12.0, None, (0.25, 2.0)),
        (Some(0.5), 7.0, None, (0.25, 2.0)),
        (Some(1.0), 0.0, Some(slice(12.0, false)), (0.29, 2.0)),
        (None, 0.0, Some(slice(-12.0, true)), (0.5, -0.5)),
    ];
    for (ratio, step, selected, want) in cases {
        let got = envelope_placement(ratio, step, 0.25, selected.as_ref());
        assert_eq!(got, want, "{ratio:?} {step}");
    }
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
