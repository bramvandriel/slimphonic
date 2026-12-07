//! The head stage (Time, Shadow): each guarantee of the model as a measurement.

use super::*;
use stereo::image_gains;

const RATE: f32 = 48_000.0;

/// `input` through a chain standing at `s` (nothing gliding).
fn run(s: &Settings, input: (&[f32], &[f32])) -> (Vec<f32>, Vec<f32>) {
    let mut chain = Chain::new(RATE, s);
    input
        .0
        .iter()
        .zip(input.1)
        .map(|(&l, &r)| chain.tick(l, r))
        .unzip()
}

/// The level law alone, in the expression the pan stage uses.
fn level_law(s: &Settings, input: (&[f32], &[f32])) -> (Vec<f32>, Vec<f32>) {
    let (ll, lr, rl, rr) = image_gains(s.pan, s.positions[0], s.positions[1]);
    input
        .0
        .iter()
        .zip(input.1)
        .map(|(&l, &r)| (l * ll + r * rl, l * lr + r * rr))
        .unzip()
}

fn head(pan: f32, positions: [f32; 2], time: f32, shadow: f32) -> Settings {
    Settings {
        pan,
        positions,
        time,
        shadow,
        ..Settings::default()
    }
}

fn max_diff(a: &[f32], b: &[f32]) -> f32 {
    a.iter()
        .zip(b)
        .map(|(x, y)| (x - y).abs())
        .fold(0.0, f32::max)
}

#[test]
fn at_time_and_shadow_zero_the_output_is_the_level_law_bit_for_bit() {
    let (l, r) = (noise(4000, 70), noise(4000, 71));
    for (pan, positions) in [
        (0.0, [-1.0, 1.0]),
        (0.4, [-1.0, 1.0]),
        (-0.7, [-0.3, 0.8]),
        (0.0, [0.5, 0.5]),
    ] {
        let s = head(pan, positions, 0.0, 0.0);
        let (out, law) = (run(&s, (&l, &r)), level_law(&s, (&l, &r)));
        assert_eq!(bits(&out.0), bits(&law.0), "left, pan {pan} {positions:?}");
        assert_eq!(bits(&out.1), bits(&law.1), "right, pan {pan} {positions:?}");
    }
}

#[test]
fn a_centred_pair_is_unchanged_whatever_shadow_and_time() {
    let (l, r) = (noise(6000, 72), noise(6000, 73));
    for (time, shadow) in [(0.0, 1.0), (1.0, 0.0), (1.0, 1.0), (0.5, 0.3)] {
        let s = head(0.0, [0.0, 0.0], time, shadow);
        let (out, law) = (run(&s, (&l, &r)), level_law(&s, (&l, &r)));
        assert!(max_diff(&out.0, &law.0) < 1e-6, "left {time} {shadow}");
        assert!(max_diff(&out.1, &law.1) < 1e-6, "right {time} {shadow}");
    }
}

#[test]
fn shadow_alone_keeps_the_mono_sum() {
    let (l, r) = (noise(6000, 74), noise(6000, 75));
    for shadow in [0.25, 0.5, 1.0] {
        for (pan, positions) in [(0.0, [-1.0, 1.0]), (0.3, [-0.6, 0.2]), (0.0, [0.5, 0.5])] {
            let s = head(pan, positions, 0.0, shadow);
            let (out, law) = (run(&s, (&l, &r)), level_law(&s, (&l, &r)));
            let worst = (0..l.len())
                .map(|i| ((out.0[i] + out.1[i]) - (law.0[i] + law.1[i])).abs())
                .fold(0.0, f32::max);
            assert!(
                worst < 1e-5,
                "shadow {shadow} pan {pan} {positions:?}: {worst}"
            );
        }
    }
}

#[test]
fn the_output_is_linear_in_shadow() {
    let (l, r) = (noise(6000, 76), noise(6000, 77));
    let at = |shadow| run(&head(0.2, [-0.5, 0.9], 0.0, shadow), (&l, &r));
    let (zero, half, full) = (at(0.0), at(0.5), at(1.0));
    for (h, a, b) in [(&half.0, &zero.0, &full.0), (&half.1, &zero.1, &full.1)] {
        let mean: Vec<f32> = a.iter().zip(b).map(|(x, y)| (x + y) * 0.5).collect();
        assert!(max_diff(h, &mean) < 1e-6);
    }
}

/// The lag in samples at which `a` best matches `b` (parabolic around the peak).
fn lag_of(a: &[f32], b: &[f32]) -> f32 {
    let corr = |lag: usize| -> f64 {
        (lag..b.len())
            .map(|i| a[i] as f64 * b[i - lag] as f64)
            .sum()
    };
    let scores: Vec<f64> = (0..200).map(corr).collect();
    let best = (1..199)
        .max_by(|&x, &y| scores[x].total_cmp(&scores[y]))
        .unwrap();
    let (m, c, p) = (scores[best - 1], scores[best], scores[best + 1]);
    best as f32 + (0.5 * (m - p) / (m - 2.0 * c + p)) as f32
}

#[test]
fn the_far_side_settles_on_the_woodworth_delay() {
    // Left input only, both channels at the hard right: the left output is the far ear.
    let mut impulse = vec![0.0f32; 600];
    impulse[10] = 1.0;
    let silent = vec![0.0f32; 600];
    let response = |time| {
        let mut chain = Chain::new(RATE, &head(0.0, [1.0, 1.0], 0.0, 1.0));
        chain.set_targets(&head(0.0, [1.0, 1.0], time, 1.0));
        // Past the glide: the delay moves at most 0.005 samples per sample.
        for _ in 0..8000 {
            chain.tick(0.0, 0.0);
        }
        let mut out = Vec::new();
        for i in 0..600 {
            out.push(chain.tick(impulse[i], silent[i]).0);
        }
        out
    };
    let lag = lag_of(&response(1.0), &response(0.0));
    let want = 0.000_656 * RATE;
    assert!(
        (lag - want).abs() < 1.0,
        "measured {lag} samples, want {want}"
    );
}

#[test]
fn a_pan_sweep_through_the_centre_has_no_step() {
    // 220 Hz at 0.5 steps at most 0.0144 per sample; two channels at up to sqrt 2 each.
    let frames = 24_000;
    let x: Vec<f32> = (0..frames)
        .map(|i| 0.5 * (i as f32 * 220.0 * std::f32::consts::TAU / RATE).sin())
        .collect();
    let natural = x
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max);
    // The channels' own pan (Balance's law at Dual pan 0) and Position's pair at Spread 60.
    let at: [fn(f32) -> Settings; 2] = [
        |pan| head(pan, [0.0, 0.0], 1.0, 1.0),
        |pan| head(0.0, stereo::pair_positions(pan, 60.0), 1.0, 1.0),
    ];
    for settings in at {
        let mut chain = Chain::new(RATE, &settings(-1.0));
        let mut step = 0.0f32;
        let mut last = (0.0, 0.0);
        for (i, &v) in x.iter().enumerate() {
            if i % 64 == 0 {
                chain.set_targets(&settings(-1.0 + 2.0 * i as f32 / frames as f32));
            }
            let out = chain.tick(v, v);
            if i > 0 {
                step = step.max((out.0 - last.0).abs()).max((out.1 - last.1).abs());
            }
            last = out;
        }
        let bound = 2.0 * std::f32::consts::SQRT_2 * natural;
        assert!(
            step < bound,
            "step {step}, bound {bound} (the sine's own {natural})"
        );
    }
}

#[test]
fn time_automated_in_one_block_moves_the_delay_five_thousandths_of_a_sample_per_sample() {
    // A ramp reads back its own delay: out = gain * (n - delay) * slope.
    let slope = 1e-4f32;
    let s = head(0.0, [0.5, 0.5], 0.0, 0.0);
    let mut chain = Chain::new(RATE, &s);
    chain.set_targets(&head(0.0, [0.5, 0.5], 1.0, 0.0));
    let (gain, ..) = image_gains(0.0, 0.5, 0.5);
    let mut last = 0.0f32;
    let mut moved = 0.0f32;
    for n in 0..6000 {
        let out = chain.tick(slope * n as f32, 0.0).0;
        let delay = n as f32 - out / (gain * slope);
        // Frame 0 already holds the first step, which the ramp cannot show.
        if n > 1 {
            moved = moved.max((delay - last).abs());
        }
        last = delay;
    }
    assert!(moved <= 0.005 + 1e-3, "moved {moved} samples in one");
    let want = stereo::head::time_difference(0.5) * RATE;
    assert!((last - want).abs() < 0.01, "ends on {last}, want {want}");
}

#[test]
fn a_block_cut_gives_the_same_bits_with_time_and_shadow_up() {
    let (l, r) = (noise(20_000, 78), noise(20_000, 79));
    let events = [
        set(PARAM_MODE, 2.0),
        set(PARAM_TIME, 100.0),
        set(PARAM_SHADOW, 100.0),
        TimedEvent::Param(3000, PARAM_POSITION_PAN, 50.0),
        TimedEvent::Param(5000, PARAM_POSITION_PAN, -80.0),
        TimedEvent::Param(6100, PARAM_TIME, 40.0),
        TimedEvent::Param(9000, PARAM_SHADOW, 30.0),
        TimedEvent::Param(12_000, PARAM_POSITION_PAN, 0.0),
        TimedEvent::Param(13_000, PARAM_TIME, 0.0),
    ];
    let whole = render(&plugin(), (&l, &r), &events, 20_000);
    for block in [1, 7, 64] {
        let cut = render(&plugin(), (&l, &r), &events, block);
        assert_eq!(bits(&whole.0), bits(&cut.0), "left, blocks of {block}");
        assert_eq!(bits(&whole.1), bits(&cut.1), "right, blocks of {block}");
    }
}

#[test]
fn the_stage_releases_when_both_amounts_return_and_re_engages_clean() {
    let frames = 30_000;
    let mut l = noise(frames, 80);
    // Noise through the release, then silence long enough to show a stale line.
    l[20_000..].fill(0.0);
    let r = l.clone();
    let on = [
        set(PARAM_MODE, 2.0),
        set(PARAM_POSITION_PAN, 40.0),
        set(PARAM_TIME, 100.0),
        set(PARAM_SHADOW, 100.0),
    ];
    let mut events = on.to_vec();
    events.push(TimedEvent::Param(4000, PARAM_TIME, 0.0));
    events.push(TimedEvent::Param(4000, PARAM_SHADOW, 0.0));
    let plain = render(
        &plugin(),
        (&l, &r),
        &[set(PARAM_MODE, 2.0), set(PARAM_POSITION_PAN, 40.0)],
        480,
    );
    let out = render(&plugin(), (&l, &r), &events, 480);
    let from = exact_from_here(&out, &plain);
    assert!(
        from < 4000 + 9000,
        "bit-exact with the level law from {from}"
    );

    // Engage again on silence: a line that kept its old audio would let a burst through.
    events.extend(on.map(|e| match e {
        TimedEvent::Param(_, id, v) => TimedEvent::Param(24_000, id, v),
        e => e,
    }));
    let out = render(&plugin(), (&l, &r), &events, 480);
    assert!(
        out.0[24_000..]
            .iter()
            .chain(&out.1[24_000..])
            .all(|x| *x == 0.0),
        "no stale filter state after re-engaging"
    );
}

/// The first frame from which `a` equals `b` bit for bit to the end.
fn exact_from_here(a: &(Vec<f32>, Vec<f32>), b: &(Vec<f32>, Vec<f32>)) -> usize {
    (0..a.0.len())
        .rev()
        .find(|&i| a.0[i].to_bits() != b.0[i].to_bits() || a.1[i].to_bits() != b.1[i].to_bits())
        .map_or(0, |i| i + 1)
}

#[test]
fn width_zero_with_mirrored_positions_is_mono_at_any_time_and_shadow() {
    let (l, r) = (noise(8000, 81), noise(8000, 82));
    // Positions whose level-law gains are exact mirrors in f32 (0.25 / 0.75, 0 / 1).
    for positions in [[-0.5, 0.5], [-1.0, 1.0]] {
        for (time, shadow) in [(0.3, 0.8), (1.0, 1.0), (0.0, 1.0), (1.0, 0.0)] {
            let s = Settings {
                width: 0.0,
                ..head(0.0, positions, time, shadow)
            };
            let (a, b) = run(&s, (&l, &r));
            assert_eq!(
                bits(&a),
                bits(&b),
                "{positions:?} time {time} shadow {shadow}"
            );
        }
    }
}

#[test]
fn the_mono_sum_dips_where_the_head_model_says() {
    // The left input alone at 0.5 on both channels: the sum is one channel's, over 96 log
    // points from 100 Hz to 10 kHz as `mono_dip` reads them.
    let mut impulse = vec![0.0f32; 4000];
    impulse[0] = 1.0;
    let silent = vec![0.0f32; 4000];
    for positions in [[0.5, 0.5], stereo::pair_positions(0.0, 60.0)] {
        mono_sum_dips_where_the_model_says(positions, &impulse, &silent);
    }
}

fn mono_sum_dips_where_the_model_says(positions: [f32; 2], impulse: &[f32], silent: &[f32]) {
    let s = head(0.0, positions, 1.0, 1.0);
    let mut chain = Chain::new(RATE, &s);
    chain.set_targets(&s);
    for _ in 0..8000 {
        chain.tick(0.0, 0.0);
    }
    let sum: Vec<f32> = impulse
        .iter()
        .zip(silent)
        .map(|(&l, &r)| {
            let (a, b) = chain.tick(l, r);
            a + b
        })
        .collect();
    let (gl, gr, ..) = image_gains(0.0, positions[0], positions[1]);
    let mut worst = (0.0f32, 0.0f32);
    for i in 0..96 {
        let hz = 100.0 * 100f32.powf(i as f32 / 95.0);
        let w = std::f64::consts::TAU * hz as f64 / RATE as f64;
        let (re, im) = sum
            .iter()
            .enumerate()
            .fold((0.0f64, 0.0f64), |(re, im), (n, h)| {
                (
                    re + *h as f64 * (w * n as f64).cos(),
                    im - *h as f64 * (w * n as f64).sin(),
                )
            });
        let db = 20.0 * ((re * re + im * im).sqrt() as f32 / (gl + gr)).log10();
        if db < worst.0 {
            worst = (db, hz);
        }
    }
    let (want_db, want_hz) =
        stereo::head::mono_dip(positions[0], positions[1], 1.0, 1.0).expect("a dip");
    assert!(
        (worst.0 - want_db).abs() < 1.5,
        "measured {worst:?}, model {want_db} dB at {want_hz} Hz"
    );
    assert!(
        (worst.1 / want_hz - 1.0).abs() < 0.15,
        "measured {worst:?}, model {want_db} dB at {want_hz} Hz"
    );
}

#[test]
fn state_is_version_3_and_an_older_one_is_refused() {
    let source = plugin();
    let bytes = source.save().expect("the plugin saves state");
    assert_eq!(bytes[4..8], 3u32.to_le_bytes());
    assert!(plugin().load(&bytes));
    let mut old = bytes;
    old[4..8].copy_from_slice(&2u32.to_le_bytes());
    assert!(!plugin().load(&old));
}

#[test]
fn the_mono_sum_holds_while_shadow_and_pan_glide() {
    // The same Pan glide with and without Shadow: Time 0, so the mono sums must agree.
    let (l, r) = (noise(12_000, 90), noise(12_000, 91));
    let mut with = Chain::new(RATE, &head(-0.6, [-1.0, 0.4], 0.0, 0.0));
    let mut without = Chain::new(RATE, &head(-0.6, [-1.0, 0.4], 0.0, 0.0));
    let mut worst = 0.0f32;
    for i in 0..l.len() {
        if i == 3000 {
            with.set_targets(&head(0.7, [-1.0, 0.4], 0.0, 1.0));
            without.set_targets(&head(0.7, [-1.0, 0.4], 0.0, 0.0));
        }
        let (a, b) = (with.tick(l[i], r[i]), without.tick(l[i], r[i]));
        worst = worst.max(((a.0 + a.1) - (b.0 + b.1)).abs());
    }
    println!("mono sum worst difference {worst}");
    assert!(worst < 1e-3, "{worst}");
}

#[test]
fn one_channel_crossing_the_centre_has_no_step() {
    // Positions -0.5 and 0.3 with Pan sweeping so only the left channel passes the centre.
    let frames = 24_000;
    let sine = |i: usize, hz: f32| 0.5 * (i as f32 * hz * std::f32::consts::TAU / RATE).sin();
    let natural = (0..frames - 1)
        .map(|i| (sine(i + 1, 330.0) - sine(i, 330.0)).abs())
        .fold(0.0, f32::max);
    let mut chain = Chain::new(RATE, &head(0.0, [-0.5, 0.3], 1.0, 1.0));
    let (mut step, mut last) = (0.0f32, (0.0, 0.0));
    for i in 0..frames {
        if i % 64 == 0 {
            let pan = 0.6 * i as f32 / frames as f32;
            chain.set_targets(&head(pan, [-0.5, 0.3], 1.0, 1.0));
        }
        let out = chain.tick(sine(i, 220.0), sine(i, 330.0));
        if i > 0 {
            step = step.max((out.0 - last.0).abs()).max((out.1 - last.1).abs());
        }
        last = out;
    }
    let bound = 2.0 * std::f32::consts::SQRT_2 * natural;
    println!("largest step {step}, bound {bound}");
    assert!(step < bound, "step {step}, bound {bound}");
}

#[test]
fn hard_pan_at_192_khz_reads_inside_the_line() {
    let rate = 192_000.0;
    let response = |time| {
        let mut chain = Chain::new(rate, &head(0.0, [1.0, 1.0], 0.0, 1.0));
        chain.set_targets(&head(0.0, [1.0, 1.0], time, 1.0));
        for _ in 0..40_000 {
            chain.tick(0.0, 0.0);
        }
        (0..600)
            .map(|i| chain.tick(if i == 10 { 1.0 } else { 0.0 }, 0.0).0)
            .collect::<Vec<f32>>()
    };
    let lag = lag_of(&response(1.0), &response(0.0));
    let want = 0.000_656 * rate;
    println!("192 kHz: measured {lag} samples, want {want}");
    assert!((lag - want).abs() < 1.0, "measured {lag}, want {want}");
}
