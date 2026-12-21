use super::GrainReader;

const PERIOD: f64 = 100.0;

/// A periodic source with an overtone, read anywhere.
fn source(x: f64) -> f32 {
    let t = std::f64::consts::TAU * x / PERIOD;
    (t.sin() + 0.4 * (2.0 * t).sin()) as f32
}

/// `frames` outputs of a reader started at `pos` with its mark `PERIOD` ahead, the source clock
/// at one frame per frame, the pitch at `ratio`.
fn play(ratio: f64, frames: usize) -> Vec<f32> {
    let mut reader = GrainReader::new(PERIOD, 7.5, 7.5 + PERIOD);
    let mut pos = 7.5;
    (0..frames)
        .map(|_| {
            let mut sum = 0.0;
            reader.for_each_tap(|x, window| sum += window * source(x));
            reader.advance(pos, 1.0, ratio, None);
            pos += 1.0;
            sum * ratio.powf(-0.5) as f32
        })
        .collect()
}

#[test]
fn at_ratio_one_the_grains_play_the_source_exactly_on_the_first_frame_and_within_1e_5_after() {
    let out = play(1.0, 2_000);
    assert_eq!(out[0], source(7.5));
    for (i, v) in out.iter().enumerate() {
        assert!((v - source(7.5 + i as f64)).abs() < 1e-5, "frame {i}");
    }
}

#[test]
fn an_octave_up_the_period_halves() {
    let out = play(2.0, 2_000);
    // Rising zero crossings after the first period: 20 periods of 100 frames become 40.
    let crossings = out[200..]
        .windows(2)
        .filter(|w| w[0] < 0.0 && w[1] >= 0.0)
        .count();
    assert!((35..=37).contains(&crossings), "{crossings}");
}
