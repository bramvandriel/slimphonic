use super::*;
use xorshift::XorShift64Star;

const SR: f32 = 48_000.0;
/// An impulse small enough that the soft clip in the loop stays linear.
const AMP: f32 = 1e-3;
/// Long enough for a 90 % loop through 12 stages to fall 130 dB.
const IR_LEN: usize = 60_000;

fn noise(seed: u64, frames: usize, amp: f32) -> Vec<f32> {
    let mut rng = XorShift64Star::new(seed);
    (0..frames)
        .map(|_| amp * rng.next_bipolar() as f32)
        .collect()
}

fn sine(hz: f32, frames: usize, amp: f32) -> Vec<f32> {
    let w = std::f32::consts::TAU * hz / SR;
    (0..frames).map(|n| amp * (w * n as f32).sin()).collect()
}

/// A static phaser at Mix 50, Feedback 0, Centre 1 kHz, 4 stages.
fn base() -> PhaserSettings {
    PhaserSettings {
        centre_hz: 1000.0,
        depth: 0.0,
        feedback: 0.0,
        ..PhaserSettings::default()
    }
}

/// `input` on both channels; the left output.
fn run(p: &mut Phaser, input: &[f32]) -> Vec<f32> {
    let (mut l, mut r) = (input.to_vec(), input.to_vec());
    p.process_stereo(&mut l, &mut r);
    l
}

fn impulse_response(s: &PhaserSettings) -> Vec<f32> {
    let mut p = Phaser::new(SR);
    p.set(s);
    let mut input = vec![0.0; IR_LEN];
    input[0] = AMP;
    run(&mut p, &input).iter().map(|v| v / AMP).collect()
}

/// The size of the DFT of `x` at `hz`, in dB.
fn gain_db(x: &[f32], hz: f32) -> f64 {
    let w = std::f64::consts::TAU * f64::from(hz) / f64::from(SR);
    let (re, im) = x.iter().enumerate().fold((0.0, 0.0), |(re, im), (n, v)| {
        let (s, c) = (w * n as f64).sin_cos();
        (re + f64::from(*v) * c, im - f64::from(*v) * s)
    });
    20.0 * re.hypot(im).log10()
}

fn response_db(s: &PhaserSettings, hz: f32) -> f64 {
    20.0 * f64::from(response(s.centre_hz, s.stages, s.feedback, SR, hz)).log10()
}

/// Notch `k` of `stages` stages at 1 kHz: `tan(pi f / fs) = g tan(pi (2k+1) / 2N)`.
fn notch_hz(stages: usize, k: usize) -> f64 {
    let pi = std::f64::consts::PI;
    let g = (pi * 1000.0 / f64::from(SR)).tan();
    (g * (pi * (2 * k + 1) as f64 / (2 * stages) as f64).tan()).atan() * f64::from(SR) / pi
}

#[test]
fn notches_sit_where_the_formula_says_and_stay_full_at_every_feedback_at_mix_50() {
    let rows = [
        (2, 0.0),
        (4, 0.0),
        (12, 0.0),
        (4, -0.9),
        (4, -0.5),
        (4, 0.5),
        (4, 0.9),
    ];
    for (stages, feedback) in rows {
        let ir = impulse_response(&PhaserSettings {
            stages,
            feedback,
            ..base()
        });
        for k in 0..stages / 2 {
            let hz = notch_hz(stages, k);
            let at = |f: f64| gain_db(&ir, f as f32);
            let why = format!("{stages} stages, fb {feedback}, notch {k} at {hz:.1} Hz");
            assert!(at(hz) < -60.0, "{why}");
            assert!(at(hz) < at(hz * 0.98) && at(hz) < at(hz * 1.02), "{why}");
        }
    }
}

#[test]
fn feedback_peaks_match_the_prediction() {
    // The highest point of the formula's curve over 20 Hz..20 kHz.
    for (feedback, peak) in [(0.9, 20.0), (0.5, 6.02), (-0.5, -3.52), (-0.9, -5.58)] {
        let s = PhaserSettings { feedback, ..base() };
        let top = (0..2000)
            .map(|i| response_db(&s, 20.0 * 1000f32.powf(i as f32 / 1999.0)))
            .fold(f64::MIN, f64::max);
        assert!((top - peak).abs() < 0.3, "{feedback}: {top:.2} dB");
    }
    let s = PhaserSettings {
        feedback: 0.9,
        ..base()
    };
    assert!(response_db(&s, 20.0) < 1.0);
}

#[test]
fn feedback_0_leaves_a_full_scale_input_unclipped() {
    let input = sine(300.0, 4000, 1.0);
    let mut p = Phaser::new(SR);
    p.set(&PhaserSettings {
        centre_hz: 700.0,
        feedback: 0.0,
        depth: 0.0,
        ..PhaserSettings::default()
    });
    let out = run(&mut p, &input);
    // 0.5 (x + A(x)) by a plain chain of four stages at the same gain.
    let g = stage_gain(700f32.log2().exp2(), SR);
    let mut s = [0.0f32; 4];
    for (x, y) in input.iter().zip(&out) {
        let mut v = *x;
        for st in &mut s {
            let lp = g * (v - *st) + *st;
            *st = 2.0 * lp - *st;
            v = 2.0 * lp - v;
        }
        assert_eq!((0.5 * (x + v)).to_bits(), y.to_bits());
    }
}

#[test]
fn mix_100_is_flat_at_feedback_0_and_peaks_otherwise() {
    let at_mix_1 = |feedback| {
        impulse_response(&PhaserSettings {
            feedback,
            mix: 1.0,
            ..base()
        })
    };
    let flat = at_mix_1(0.0);
    for hz in [100.0, 414.7, 1000.0, 5000.0, 15_000.0] {
        assert!(gain_db(&flat, hz).abs() < 0.05, "{hz} Hz");
    }
    // 1 / (1 - 0.5) where the chain is in phase (1 kHz at 4 stages).
    let peak = gain_db(&at_mix_1(0.5), 1000.0);
    assert!((peak - 6.02).abs() < 0.3, "{peak:.2} dB");
}

#[test]
fn the_response_function_equals_the_measured_response() {
    // 20 Hz is where the loop's high-pass shows: in the loop above 0, out of it below.
    let rows = [
        (500.0, 2, 0.5),
        (1000.0, 4, -0.5),
        (2000.0, 12, 0.9),
        (300.0, 6, -0.9),
        (4000.0, 8, 0.0),
        (1000.0, 4, 0.9),
        (1000.0, 4, -0.9),
    ];
    for (centre_hz, stages, feedback) in rows {
        let s = PhaserSettings {
            centre_hz,
            stages,
            feedback,
            ..base()
        };
        let ir = impulse_response(&s);
        for hz in [20.0, 150.0, 700.0, 1234.0, 3100.0, 7777.0, 14_900.0] {
            let (measured, formula) = (gain_db(&ir, hz), response_db(&s, hz));
            assert!(
                (measured - formula).abs() < 0.5,
                "{stages} stages, {feedback}, {hz} Hz: {measured:.2} {formula:.2}"
            );
        }
    }
}

/// Renders `input` in calls of the given sizes, with the settings changing every 4003 frames
/// (Stages and Feedback's sign among them) and a clock that jumps, set at every cell start
/// that is a multiple of 512.
fn render_cut(input: &[f32], sizes: &[usize]) -> Vec<f32> {
    let first = PhaserSettings {
        depth: 1.0,
        width: 1.0,
        rate_hz: 3.0,
        feedback: 0.7,
        ..PhaserSettings::default()
    };
    let second = PhaserSettings {
        centre_hz: 3000.0,
        stages: 12,
        feedback: -0.6,
        mix: 0.9,
        ..first
    };
    let third = PhaserSettings {
        stages: 6,
        mix: 0.3,
        ..second
    };
    let mut p = Phaser::new(SR);
    let (mut out, per_frame) = (Vec::new(), 2.5 / f64::from(SR));
    for (n, (part, s)) in input.chunks(4003).zip([first, second, third]).enumerate() {
        p.set(&s);
        let (mut l, mut r) = (part.to_vec(), part.to_vec());
        let mut cuts = sizes.iter().cycle();
        let mut at = 0;
        while at < part.len() {
            let frame = n * 4003 + at;
            if frame % 512 == 0 {
                assert_eq!(p.frames_to_next_cell(), CELL);
                p.set_clock(Some(Clock {
                    cycles: per_frame * frame as f64 + if frame >= 6144 { 0.3 } else { 0.0 },
                    cycles_per_frame: per_frame,
                }));
            }
            let end = (at + cuts.next().unwrap().min(&(512 - frame % 512))).min(part.len());
            p.process_stereo(&mut l[at..end], &mut r[at..end]);
            at = end;
        }
        out.extend(l.iter().chain(&r));
    }
    out
}

#[test]
fn block_splits_do_not_change_the_output() {
    let input = noise(3, 12_000, 0.5);
    let whole = render_cut(&input, &[usize::MAX]);
    for sizes in [vec![1], vec![7, 1, 15, 16, 17], vec![33, 5, 250]] {
        let cut = render_cut(&input, &sizes);
        let same = whole
            .iter()
            .zip(&cut)
            .all(|(a, b)| a.to_bits() == b.to_bits());
        assert!(same, "{sizes:?}");
    }
}

#[test]
fn reset_leaves_silence_and_the_same_render_as_a_fresh_instance() {
    let s = PhaserSettings {
        feedback: 0.7,
        ..PhaserSettings::default()
    };
    let input = noise(9, 4000, 0.5);
    let (mut used, mut fresh) = (Phaser::new(SR), Phaser::new(SR));
    used.set(&s);
    fresh.set(&s);
    run(&mut used, &input);
    used.reset();
    assert!(run(&mut used, &[0.0; 512]).iter().all(|v| *v == 0.0));
    used.reset();
    assert_eq!(run(&mut used, &input), run(&mut fresh, &input));
}

#[test]
fn stages_automated_every_block_does_not_click() {
    let input = sine(440.0, 24_000, 0.5);
    let mut p = Phaser::new(SR);
    let s = PhaserSettings {
        feedback: 0.5,
        ..base()
    };
    p.set(&s);
    let mut out = Vec::new();
    for (n, block) in input.chunks(64).enumerate() {
        p.set(&PhaserSettings {
            stages: [4, 12, 2, 8, 6, 10][n % 6],
            ..s
        });
        out.extend(run(&mut p, block));
    }
    // The sine moves 0.029 a frame; a steady output with the peak at +0.5 moves 0.033.
    let step = out.windows(2).map(|w| (w[1] - w[0]).abs());
    assert!(step.fold(0.0, f32::max) < 0.05);
}

#[test]
fn a_fast_deep_sweep_at_12_stages_stays_bounded() {
    // The last row has an upper limit under Centre's top: the clamp must not panic.
    assert!(Phaser::new(60.0).lowest_fc_hz().is_finite());
    for (sample_rate, centre_hz, feedback) in
        [(SR, 700.0, 0.9), (SR, 700.0, -0.9), (16_000.0, 8000.0, 0.9)]
    {
        let mut p = Phaser::new(sample_rate);
        p.set(&PhaserSettings {
            centre_hz,
            rate_hz: 10.0,
            depth: 1.0,
            stages: 12,
            feedback,
            ..PhaserSettings::default()
        });
        let out = run(&mut p, &noise(5, 96_000, 1.0));
        let peak = out.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(
            out.iter().all(|v| v.is_finite()) && peak < 4.0,
            "{sample_rate} Hz, {feedback}: {peak}"
        );
    }
}
