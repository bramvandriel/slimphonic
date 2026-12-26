use super::*;
use xorshift::XorShift64Star;

const SR: f32 = 48_000.0;
/// An impulse small enough that the soft clip in the loop stays linear.
const AMP: f32 = 1e-3;
/// Long enough for a 95 % loop to fall 120 dB (270 passes of 96 samples).
const IR_LEN: usize = 40_000;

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

/// A static comb at Mix 100 % (dry and wet at full gain): no sweep, no Low cut.
fn base() -> FlangerSettings {
    FlangerSettings {
        depth: 0.0,
        low_cut_hz: None,
        ..FlangerSettings::default()
    }
}

/// A flanger set to `s`, with the mix ramp and the glides run out.
fn settled(s: &FlangerSettings) -> Flanger {
    let mut f = Flanger::new(SR);
    f.set(s);
    run(&mut f, &[0.0; 1000]);
    f
}

/// `input` on both channels; the left output.
fn run(f: &mut Flanger, input: &[f32]) -> Vec<f32> {
    let (mut l, mut r) = (input.to_vec(), input.to_vec());
    f.process_stereo(&mut l, &mut r);
    l
}

/// The size of the DFT of `x` at `hz`.
fn goertzel(x: &[f32], hz: f32) -> f64 {
    let w = std::f64::consts::TAU * f64::from(hz) / f64::from(SR);
    let (re, im) = x.iter().enumerate().fold((0.0, 0.0), |(re, im), (n, v)| {
        let (s, c) = (w * n as f64).sin_cos();
        (re + f64::from(*v) * c, im - f64::from(*v) * s)
    });
    re.hypot(im)
}

fn db(gain: f64) -> f64 {
    20.0 * gain.log10()
}

fn impulse_response(s: &FlangerSettings) -> Vec<f32> {
    let mut input = vec![0.0; IR_LEN];
    input[0] = AMP;
    let out = run(&mut settled(s), &input);
    out.iter().map(|v| v / AMP).collect()
}

/// `x` as the flanger gives it back at Mix 0: D0 frames late.
fn delayed(x: &[f32]) -> Vec<f32> {
    let d0 = pre_delay_samples(SR);
    [vec![0.0; d0], x[..x.len() - d0].to_vec()].concat()
}

#[test]
fn the_dry_is_delayed_by_exactly_d0_and_mix_0_is_that_bit_for_bit() {
    for (rate, d0) in [(44_100.0, 88), (48_000.0, 96), (96_000.0, 192)] {
        assert_eq!(Flanger::new(rate).latency(), d0);
    }
    let input = noise(1, 4000, 0.9);
    // Tape on or off, the comb running or not: Mix 0 is the delayed input.
    for tape in [false, true] {
        let mut f = settled(&FlangerSettings {
            mix: 0.0,
            tape,
            ..FlangerSettings::default()
        });
        let out = run(&mut f, &input);
        assert!(delayed(&input)
            .iter()
            .zip(&out)
            .all(|(a, b)| a.to_bits() == b.to_bits()));
    }
}

#[test]
fn low_cut_off_is_the_plain_comb_bit_for_bit() {
    let g = -0.7;
    let mut f = settled(&FlangerSettings {
        feedback: g,
        ..base()
    });
    let input = noise(2, 3000, 0.9);
    let out = run(&mut f, &input);
    // The comb written out, at the delay the sweep reads for Manual 2 ms, on the delayed input.
    let d = 1.0f32.exp2() * SR * 0.001;
    let mut line = DelayLine::new(2000);
    let gain = level_gain(g, -1.0, 1.0);
    for (x, y) in delayed(&input).iter().zip(&out) {
        let read = line.read_lagrange3(d);
        line.write(x + sweep_clock::loop_clip(g * read, 0.0, 1.0));
        assert_eq!((gain * (x + (g - 1.0) * read)).to_bits(), y.to_bits());
    }
}

#[test]
fn switching_the_low_cut_on_and_off_makes_no_step_in_the_wet() {
    let input = sine(100.0, 48_000, 0.3);
    let with = |low_cut_hz| FlangerSettings {
        feedback: 0.0,
        low_cut_hz,
        ..base()
    };
    let mut f = settled(&with(None));
    let mut wet = run(&mut f, &input[..12_000]);
    f.set(&with(Some(400.0)));
    wet.extend(run(&mut f, &input[12_000..24_000]));
    f.set(&with(None));
    wet.extend(run(&mut f, &input[24_000..]));
    // The sine alone moves 0.004 a frame; its wet reaches 0.3.
    let dry = delayed(&input);
    let steps = wet.windows(2).zip(dry.windows(2));
    let jump = steps.map(|(w, i)| ((w[1] - i[1]) - (w[0] - i[0])).abs());
    assert!(jump.fold(0.0, f32::max) < 0.03);
    assert!(!f.sweep.cut_active());
}

#[test]
fn notches_sit_at_the_predicted_frequencies_and_run_deeper_than_minus_40_db() {
    for ms in [1.0, 2.0, 5.0] {
        let d = ms * SR / 1000.0;
        for g in [0.0, 0.5, -0.5] {
            let ir = impulse_response(&FlangerSettings {
                manual_ms: ms,
                feedback: g,
                ..base()
            });
            for n in 0..3 {
                let hz = if g >= 0.0 {
                    (2 * n + 1) as f32 * SR / (2.0 * d)
                } else {
                    n as f32 * SR / d
                };
                let depth = db(goertzel(&ir, hz));
                assert!(depth < -40.0, "{ms} ms, g {g}, {hz} Hz: {depth:.1} dB");
            }
        }
    }
}

#[test]
fn the_response_function_equals_the_measured_response() {
    // Manual in ms, Feedback, Low cut, and where the comb is stated: a 95 % peak gains
    // 2 / (1 - g) (32 dB) less the level gain's 13 dB; with the Low cut on at 100 Hz the notch at
    // ten times it is 20 dB deep.
    let rows = [
        (2.0, 0.5, None, None),
        (2.0, -0.5, None, None),
        (2.0, 0.95, Some(100.0), None),
        (2.0, -0.8, Some(400.0), None),
        (2.0, 0.95, None, Some((500.0, 19.03))),
        (0.5, 0.0, Some(100.0), Some((1000.0, -20.0))),
    ];
    for (ms, g, cut, stated) in rows {
        let ir = impulse_response(&FlangerSettings {
            manual_ms: ms,
            feedback: g,
            low_cut_hz: cut,
            ..base()
        });
        for hz in [150.0, 700.0, 1234.0, 3100.0, 7777.0, 14_900.0] {
            let measured = db(goertzel(&ir, hz));
            let formula = db(f64::from(response(
                ms * 48.0,
                g,
                cut,
                SR,
                hz,
                1.0,
                Style::Clean,
            )));
            assert!(
                (measured - formula).abs() < 0.5,
                "g {g} {hz} Hz: {measured:.2} {formula:.2}"
            );
        }
        if let Some((hz, level)) = stated {
            let measured = db(goertzel(&ir, hz));
            assert!((measured - level).abs() < 1.0, "{hz} Hz: {measured:.2} dB");
        }
    }
}

#[test]
fn half_a_sample_loses_the_high_frequencies_as_cubic_lagrange_does() {
    // 96.5 samples of delay: Lagrange's weights at 0.5 give -0.5 dB at 10 kHz, -2.5 dB at 15 kHz.
    let s = FlangerSettings {
        manual_ms: 96.5 / 48.0,
        feedback: 0.0,
        ..base()
    };
    for (hz, expected) in [(10_000.0, -0.5), (15_000.0, -2.5)] {
        let input = sine(hz, 96_000, 0.1);
        let out = run(&mut settled(&s), &input);
        let wet: Vec<f32> = out
            .iter()
            .zip(&delayed(&input))
            .map(|(o, i)| o - i)
            .collect();
        let loss = db(goertzel(&wet[48_000..], hz) / goertzel(&input[48_000..], hz));
        assert!((loss - expected).abs() < 0.5, "{hz} Hz: {loss:.2} dB");
    }
}

#[test]
fn a_loud_signal_on_a_peak_at_95_percent_stays_bounded_and_finite() {
    for g in [0.95, -0.95] {
        // D = 96: the peaks sit at n * 500 Hz for g > 0 and at 250 Hz + n * 500 Hz for g < 0.
        let peak = if g > 0.0 { 500.0 } else { 250.0 };
        for input in [noise(5, 480_000, 1.0), sine(peak, 480_000, 1.0)] {
            let mut f = settled(&FlangerSettings {
                feedback: g,
                ..base()
            });
            let out = run(&mut f, &input);
            let top = out.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            assert!(out.iter().all(|v| v.is_finite()) && top < 1.0 + 5.0 * (1.0 + g.abs()));
        }
    }
}

#[test]
fn a_non_finite_sample_in_does_not_circulate() {
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let mut input = noise(6, 48_000, 0.5);
        input[1000] = bad;
        let mut f = settled(&FlangerSettings {
            feedback: 0.95,
            low_cut_hz: Some(100.0),
            ..base()
        });
        let out = run(&mut f, &input);
        assert!(out[1001..].iter().all(|v| v.is_finite()), "{bad}");
    }
}

#[test]
fn feedback_crossing_zero_makes_no_step_in_the_wet() {
    let input = sine(100.0, 9600, 0.5);
    let mut f = settled(&FlangerSettings {
        feedback: 0.8,
        ..base()
    });
    let mut wet = run(&mut f, &input[..4803]);
    f.set(&FlangerSettings {
        feedback: -0.8,
        ..base()
    });
    wet.extend(run(&mut f, &input[4803..]));
    let dry = delayed(&input);
    let steps = wet.windows(2).zip(dry.windows(2));
    let jump = steps.map(|(w, i)| ((w[1] - i[1]) - (w[0] - i[0])).abs());
    assert!(jump.fold(0.0, f32::max) < 0.05);
}

/// Left and right outputs of `input` on both channels, cut into blocks of the `sizes` in turn,
/// with a second setting applied at frame 4003 (inside a cell).
fn render_cut(input: &[f32], sizes: &[usize]) -> Vec<f32> {
    let first = FlangerSettings {
        rate_hz: 3.0,
        feedback: 0.8,
        depth: 1.0,
        width: 1.0,
        env: 0.8,
        env_release_ms: 40.0,
        ..FlangerSettings::default()
    };
    let second = FlangerSettings {
        manual_ms: 7.0,
        depth: 0.2,
        feedback: -0.6,
        low_cut_hz: Some(400.0),
        width: 0.1,
        mix: 0.9,
        // Tape switches on inside a cell and crossfades across block cuts.
        tape: true,
        ..first
    };
    let mut f = Flanger::new(SR);
    let mut out = Vec::new();
    let per_frame = 2.5 / f64::from(SR);
    for (n, (part, s)) in input.chunks(4003).zip([first, second, second]).enumerate() {
        f.set(&s);
        let (mut l, mut r) = (part.to_vec(), part.to_vec());
        let mut cuts = sizes.iter().cycle();
        let mut at = 0;
        while at < part.len() {
            // The clock is set every 512 frames (always a cell start), a 2.5 Hz line that jumps
            // by 0.3 cycles; a call never crosses the next 512, but may span many cells.
            let frame = n * 4003 + at;
            if frame % 512 == 0 {
                assert_eq!(f.frames_to_next_cell(), CELL);
                f.set_clock(Some(Clock {
                    cycles: per_frame * frame as f64 + if frame >= 6144 { 0.3 } else { 0.0 },
                    cycles_per_frame: per_frame,
                }));
            }
            let to_clock = 512 - frame % 512;
            let end = (at + cuts.next().unwrap().min(&to_clock)).min(part.len());
            f.process_stereo(&mut l[at..end], &mut r[at..end]);
            at = end;
        }
        out.extend(l.iter().chain(&r));
    }
    out
}

#[test]
fn a_block_split_equals_one_block_bit_for_bit() {
    let input = noise(3, 12_000, 0.5);
    let whole = render_cut(&input, &[usize::MAX]);
    for sizes in [vec![1], vec![7, 1, 15, 16, 17], vec![33, 5, 250]] {
        let cut = render_cut(&input, &sizes);
        assert!(
            whole
                .iter()
                .zip(&cut)
                .all(|(a, b)| a.to_bits() == b.to_bits()),
            "{sizes:?}"
        );
    }
}

/// The largest change of the left delay from one frame to the next, in samples, over `cells`
/// cells where `each` runs at every cell start.
fn max_delay_step(f: &mut Flanger, cells: usize, mut each: impl FnMut(&mut Flanger, usize)) -> f32 {
    let (mut last, mut worst) = (None, 0.0f32);
    for cell in 0..cells {
        each(f, cell);
        for _ in 0..CELL {
            let d = f.left_delay_ms() * SR * 0.001;
            worst = worst.max(last.map_or(0.0, |l: f32| (d - l).abs()));
            last = Some(d);
            f.process_stereo(&mut [0.0], &mut [0.0]);
        }
    }
    worst
}

#[test]
fn a_clock_jump_is_chased_never_stepped() {
    let per_frame = 0.5 / f64::from(SR);
    let s = FlangerSettings {
        depth: 0.1,
        ..base()
    };
    let line = |jump: f64| {
        move |f: &mut Flanger, cell: usize| {
            let cycles = per_frame * (cell * CELL as usize) as f64;
            let cycles = if cell >= 300 { cycles + jump } else { cycles };
            f.set_clock(Some(Clock {
                cycles,
                cycles_per_frame: per_frame,
            }));
        }
    };
    let steady = max_delay_step(&mut settled(&s), 900, line(0.0));
    let jumped = max_delay_step(&mut settled(&s), 900, line(0.5));
    assert!(
        jumped < 1.3 * steady && jumped < 0.03,
        "{jumped} against {steady}"
    );
}

#[test]
fn manual_moves_the_delay_at_most_0_03_samples_per_sample() {
    let mut f = settled(&base());
    f.set(&FlangerSettings {
        manual_ms: 15.0,
        ..base()
    });
    let worst = max_delay_step(&mut f, 600, |_, _| {});
    assert!(worst > 0.02 && worst < 0.0315, "{worst}");
}

#[test]
fn width_0_gives_equal_channels_and_width_100_a_finite_mono_sum() {
    for width in [0.0, 1.0] {
        let mut f = settled(&FlangerSettings {
            width,
            ..FlangerSettings::default()
        });
        let (mut l, mut r) = (noise(8, 20_000, 0.5), noise(8, 20_000, 0.5));
        f.process_stereo(&mut l, &mut r);
        let same = l.iter().zip(&r).all(|(a, b)| a.to_bits() == b.to_bits());
        assert_eq!(same, width == 0.0);
        assert!(l.iter().zip(&r).all(|(a, b)| (a + b).is_finite()));
    }
}

#[test]
fn the_delay_never_leaves_0_1_to_20_ms_over_the_parameter_grid() {
    for manual_ms in [0.1, 0.5, 2.0, 10.0, 15.0] {
        for depth in [0.0, 0.5, 1.0] {
            for rate_hz in [0.5, 10.0] {
                let s = FlangerSettings {
                    manual_ms,
                    depth,
                    rate_hz,
                    width: 0.5,
                    ..base()
                };
                let mut f = settled(&s);
                for _ in 0..(1.2 * SR / rate_hz) as usize / CELL as usize {
                    f.process_stereo(&mut [0.0; CELL as usize], &mut [0.0; CELL as usize]);
                    for d in f.sweep.delays() {
                        let ms = d * 1000.0 / SR;
                        assert!(ms > MIN_MS * 0.999 && ms < MAX_MS * 1.001, "{s:?}: {ms}");
                    }
                }
            }
        }
    }
}

/// With no depth the sweep cannot show, so the state `advance` leaves (lines, mix ramp) is
/// compared bit for bit through the following output.
#[test]
fn advance_leaves_the_lines_and_the_mix_ramp_as_silence_would() {
    for (tape, n) in [false, true]
        .into_iter()
        .flat_map(|t| [10usize, 100, 1000, 5000, 100_000].map(|n| (t, n)))
    {
        let s = FlangerSettings {
            feedback: 0.0,
            mix: 0.7,
            tape,
            ..base()
        };
        let (mut a, mut b) = (Flanger::new(SR), Flanger::new(SR));
        for f in [&mut a, &mut b] {
            f.set(&s);
            run(f, &noise(13, 3000, 0.5));
            // A mix ramp and a Tape crossfade are still running when the silence starts.
            f.set(&FlangerSettings {
                mix: 0.2,
                tape: !tape,
                ..s
            });
        }
        run(&mut b, &vec![0.0; n]);
        a.advance(n as u64);
        let next = noise(15, 2000, 0.5);
        let (out_a, out_b) = (run(&mut a, &next), run(&mut b, &next));
        assert!(
            out_a
                .iter()
                .zip(&out_b)
                .all(|(x, y)| x.to_bits() == y.to_bits()),
            "tape {tape}, n = {n}"
        );
    }
}

/// Tape's null: the sweep parked at offset 0 and Feedback's sign -1 take the wet from the
/// dry; the other sign doubles it. Returns the output's level against the input's in dB.
fn tape_level_db(settings: &FlangerSettings, input: &[f32], hz: f32) -> f64 {
    let s = FlangerSettings {
        depth: 0.0,
        mix: 1.0,
        tape: true,
        ..*settings
    };
    let out = run(&mut settled(&s), input);
    db(goertzel(&out[4800..], hz) / goertzel(&input[4800..], hz))
}

#[test]
fn tape_nulls_the_dry_with_a_negative_sign_and_doubles_it_with_a_positive_one() {
    let sine_1k = sine(1000.0, 48_000, 0.5);
    let off = FlangerSettings {
        low_cut_hz: None,
        feedback: -0.5,
        ..base()
    };
    // Noise through the whole band: the output is exactly zero.
    let noise_in = noise(9, 48_000, 0.5);
    let doubled = tape_level_db(
        &FlangerSettings {
            feedback: 0.5,
            ..off
        },
        &sine_1k,
        1000.0,
    );
    let with_cut = tape_level_db(
        &FlangerSettings {
            low_cut_hz: Some(100.0),
            ..off
        },
        &sine_1k,
        1000.0,
    );
    // Tape's null ignores Feedback's amount: only its sign is in the wet.
    for feedback in [-0.5, -0.9] {
        let out = run(
            &mut settled(&FlangerSettings {
                tape: true,
                feedback,
                ..off
            }),
            &noise_in,
        );
        assert!(out[4800..].iter().all(|v| *v == 0.0), "feedback {feedback}");
    }
    assert!((doubled - 6.02).abs() < 0.5, "{doubled}");
    assert!((with_cut + 20.0).abs() < 3.0, "{with_cut}");
}

#[test]
fn the_swept_tape_null_is_deeper_than_minus_20_db_at_10_khz() {
    let s = FlangerSettings {
        rate_hz: 0.25,
        depth: 1.0,
        manual_ms: 2.0,
        feedback: -0.5,
        low_cut_hz: None,
        width: 0.0,
        mix: 1.0,
        tape: true,
        ..FlangerSettings::default()
    };
    let input = sine(10_000.0, 96_000, 0.5);
    let out = run(&mut settled(&s), &input);
    // 1 ms windows (the wet moves 0.09 samples across one): the wet crosses the dry at 1 s.
    let level = |w: &[f32]| (w.iter().map(|v| v * v).sum::<f32>() / w.len() as f32).sqrt() / 0.354;
    let min = out[4800..].chunks(48).map(level).fold(f32::MAX, f32::min);
    assert!(db(f64::from(min)) < -20.0, "{min}");
}

#[test]
fn the_tape_toggle_crossfades_without_a_step_and_line_b_keeps_running() {
    let input = sine(100.0, 48_000, 0.5);
    let with = |tape| FlangerSettings { tape, ..base() };
    let render = |toggles: &[(usize, bool)]| {
        let mut f = settled(&with(false));
        let mut out = Vec::new();
        let mut at = 0;
        for &(frame, tape) in toggles.iter().chain(&[(input.len(), false)]) {
            out.extend(run(&mut f, &input[at..frame]));
            f.set(&with(tape));
            at = frame;
        }
        out
    };
    let never = render(&[]);
    let switched = render(&[(12_000, true), (30_000, false)]);
    let step = |x: &[f32]| {
        x.windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f32::max)
    };
    let tape_only = run(&mut settled(&with(true)), &input);
    // The sine alone moves 0.013 a frame; a crossfade of two near-equal wets adds no step.
    let calm = step(&never).max(step(&tape_only));
    assert!(step(&switched) < 1.5 * calm, "{}", step(&switched));
    // Fully switched after 20 ms: the output is the Tape render, not the comb's.
    assert!(switched[13_000..30_000]
        .iter()
        .zip(&tape_only[13_000..30_000])
        .all(|(a, b)| a.to_bits() == b.to_bits()));
    // Back off, the comb (line B, fed all along) is where a never-switched run has it: the
    // same bits once the crossfade is out, nothing to replay.
    assert!(switched[31_000..]
        .iter()
        .zip(&never[31_000..])
        .all(|(a, b)| a.to_bits() == b.to_bits()));
}

#[test]
fn mix_at_100_is_the_deepest_notch() {
    // 96 samples: the first notch of a positive Feedback is at 250 Hz.
    let at_notch = |mix| response(96.0, 0.5, None, SR, 250.0, mix, Style::Clean);
    assert!((at_notch(0.0) - 1.0).abs() < 1e-6, "Mix 0 is dry");
    assert!(at_notch(0.0) > at_notch(0.5) && at_notch(0.5) > at_notch(1.0));
    assert!(at_notch(1.0) < 1e-3);
}

#[test]
fn tapes_response_has_no_loop_and_its_polarity_swaps_notch_and_peak() {
    // 96 samples: 250 Hz is where the wet arrives in antiphase.
    let tape = |negative| tape_response(96.0, negative, None, SR, 250.0, 1.0);
    assert!(tape(false) < 1e-3, "a positive wet notches there");
    assert!((tape(true) - 2.0).abs() < 1e-3, "a negative one doubles");
}

#[test]
fn the_compensation_matches_the_closed_form() {
    // A whole delay, so the mean over the circle is the mean over the samples of a period.
    const N: usize = 20_000;
    for (g, mix) in [
        (0.0, 1.0),
        (0.5, 1.0),
        (-0.5, 0.5),
        (0.95, 1.0),
        (-0.95, 0.7),
    ] {
        let s = if g < 0.0 { -1.0 } else { 1.0 };
        let sum: f64 = (0..N)
            .map(|i| {
                let hz = (i as f32 + 0.5) / N as f32 * SR / 2.0;
                f64::from(
                    response(96.0, g, None, SR, hz, mix, Style::Clean) / level_gain(g, s, mix),
                )
                .powi(2)
            })
            .sum();
        let closed = f64::from(mean_square(g, s, mix));
        assert!(
            (sum / N as f64 / closed - 1.0).abs() < 2e-3,
            "g {g} mix {mix}"
        );
    }
}

/// The level of seeded white noise through the flanger (Depth 0, no Low cut) over 2 s after 1 s,
/// in dB against the same settings at Feedback 0.
fn noise_level_against_feedback_0_db(sr: f32, s: &FlangerSettings) -> f64 {
    let input = noise(5, 3 * sr as usize, 0.05);
    let rms = |s: &FlangerSettings| {
        let (mut l, mut r) = (input.clone(), input.clone());
        let mut f = Flanger::new(sr);
        f.set(s);
        f.process_stereo(&mut l, &mut r);
        let tail = &l[sr as usize..];
        (tail.iter().map(|v| f64::from(v * v)).sum::<f64>() / tail.len() as f64).sqrt()
    };
    db(rms(s)
        / rms(&FlangerSettings {
            feedback: 0.0,
            ..*s
        }))
}

#[test]
fn white_noise_level_is_even_across_feedback() {
    let mut misses = Vec::new();
    for sr in [44_100.0, 48_000.0] {
        for manual_ms in [2.0, 2.01] {
            for mix in [0.5, 1.0] {
                for feedback in [0.95, -0.95, 0.45, -0.45] {
                    let s = FlangerSettings {
                        manual_ms,
                        feedback,
                        mix,
                        ..base()
                    };
                    let level = noise_level_against_feedback_0_db(sr, &s);
                    // The cubic interpolator takes loop gain from the top octave at a fraction
                    // of a sample (down to -3.2 dB at 95 %): there the level may fall under the
                    // formula, never over it.
                    let fraction = (manual_ms * sr / 1000.0).fract();
                    let under = feedback.abs() > 0.8 && (0.1..0.9).contains(&fraction);
                    if level > 1.5 || (level < -1.5 && !under) {
                        misses.push(format!(
                            "{sr} Hz {manual_ms} ms mix {mix} fb {feedback}: {level:.2} dB"
                        ));
                    }
                }
            }
        }
    }
    assert!(misses.is_empty(), "{misses:#?}");
}

#[test]
fn the_level_reaches_unity_with_mix_0() {
    // The exact dry at Mix 0 would arrive with a step if the gain still lagged Mix by a cell.
    let s = FlangerSettings {
        feedback: 0.95,
        ..base()
    };
    let mut f = settled(&s);
    run(&mut f, &[0.5; 1000]);
    f.set(&FlangerSettings { mix: 0.0, ..s });
    run(&mut f, &[0.5; 479]);
    let off = 1.0 - f.level.value();
    assert!(off < 0.01, "{off}");
}

/// The left delay in samples after each frame of a constant `level` at Env `env` (no sweep).
fn env_delays(env: f32, level: f32, frames: usize) -> Vec<f32> {
    let mut f = settled(&FlangerSettings { env, ..base() });
    (0..frames)
        .map(|_| {
            f.process_stereo(&mut [level], &mut [level]);
            f.left_delay_ms() * SR * 0.001
        })
        .collect()
}

#[test]
fn env_moves_the_notches_up_or_down_no_faster_than_env_slope_and_zero_is_bit_identical() {
    // Manual is 2 ms: a loud input at full Env moves it two octaves, shorter (higher notches)
    // for a positive Env.
    let (up, down) = (env_delays(1.0, 1.0, 6000), env_delays(-1.0, 1.0, 6000));
    for (delays, want_ms) in [(&up, 0.5), (&down, 8.0)] {
        let ms = delays.last().unwrap() * 1000.0 / SR;
        assert!((ms / want_ms - 1.0).abs() < 0.03, "{ms}");
    }
    for env in [1.0, -1.0] {
        let ms = env_delays(env, 0.0, 6000).pop().unwrap() * 1000.0 / SR;
        assert!((ms / 2.0 - 1.0).abs() < 0.03, "{env}: {ms}");
    }
    let worst = up
        .windows(2)
        .chain(down.windows(2))
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max);
    assert!(worst > 0.1 && worst < 0.1212, "{worst}");
    // Two octaves up from 2 ms (96 samples to 24) take about 12.5 ms.
    let arrival = up.iter().position(|d| *d < 24.5).unwrap() as f32 / SR;
    assert!((0.012..0.016).contains(&arrival), "{arrival}");
    let arrival = down.iter().position(|d| *d > 383.0).unwrap() as f32 / SR;
    assert!((0.048..0.062).contains(&arrival), "{arrival}");
    let (loud, quiet) = (env_delays(0.0, 1.0, 3000), env_delays(0.0, 0.0, 3000));
    assert!(loud
        .iter()
        .zip(&quiet)
        .all(|(a, b)| a.to_bits() == b.to_bits()));
}

/// Clean's bits (a sweeping comb, Feedback 90 %, Low cut, Env) as they were before the Style.
#[test]
fn clean_is_bit_identical_to_before_the_style() {
    let s = FlangerSettings {
        manual_ms: 3.0,
        depth: 0.8,
        rate_hz: 2.0,
        feedback: 0.9,
        low_cut_hz: Some(150.0),
        env: 0.6,
        ..FlangerSettings::default()
    };
    let (n, tone) = (noise(7, 1500, 0.4), sine(220.0, 1500, 0.3));
    let input: Vec<f32> = n.iter().zip(&tone).map(|(a, b)| a + b).collect();
    let hash = run(&mut settled(&s), &input)
        .iter()
        .fold(0xcbf2_9ce4_8422_2325u64, |h, v| {
            (h ^ u64::from(v.to_bits())).wrapping_mul(0x100_0000_01b3)
        });
    // Per system: the platform's C maths library rounds the last bit differently.
    let pinned = if cfg!(windows) {
        53_674_511_050_427_700
    } else {
        6_096_799_127_905_354_890
    };
    assert_eq!(hash, pinned);
}

#[test]
fn bucket_darkens_with_the_delay() {
    // Cutoff 9 kHz up to 11.4 ms, then 0.4 x 256 kHz over the delay; the audio agrees with
    // `response`, so the low-pass sits in the loop.
    for (ms, cutoff) in [(2.0, 9000.0), (15.0, 6826.7)] {
        assert!(
            (bucket_cutoff_hz(ms * 48.0, SR) - cutoff).abs() < 1.0,
            "{ms} ms"
        );
        let ir = impulse_response(&FlangerSettings {
            manual_ms: ms,
            feedback: 0.5,
            style: Style::Bucket,
            ..base()
        });
        for hz in [700.0, 3100.0, 7777.0, 14_900.0] {
            let formula = response(ms * 48.0, 0.5, None, SR, hz, 1.0, Style::Bucket);
            let off = db(goertzel(&ir, hz)) - db(f64::from(formula));
            assert!(off.abs() < 0.5, "{ms} ms {hz} Hz: {off:.2}");
        }
    }
}

#[test]
fn bucket_never_sweeps_below_1_ms() {
    // Manual under the floor and above it (the swing lands on the floor), full Depth, and a
    // loud input pushing Env shorter.
    for manual_ms in [0.1, 3.0] {
        let mut f = settled(&FlangerSettings {
            manual_ms,
            depth: 1.0,
            env: 1.0,
            rate_hz: 5.0,
            style: Style::Bucket,
            ..base()
        });
        for _ in 0..2000 {
            f.process_stereo(&mut [0.9; CELL as usize], &mut [0.9; CELL as usize]);
            let d = f.sweep.delays();
            assert!(
                d.into_iter().all(|d| d * 1000.0 / SR > 0.999),
                "{manual_ms} ms: {d:?}"
            );
        }
    }
}

/// The shortest and longest left delay in ms over two seconds of a Bucket sweep at Rate 0.5 Hz.
fn bucket_sweep_ms(manual_ms: f32, depth: f32) -> (f32, f32) {
    let mut f = settled(&FlangerSettings {
        manual_ms,
        depth,
        rate_hz: 0.5,
        style: Style::Bucket,
        ..base()
    });
    (0..6000).fold((f32::MAX, 0.0f32), |(lo, hi), _| {
        f.process_stereo(&mut [0.0; CELL as usize], &mut [0.0; CELL as usize]);
        let ms = f.sweep.delays()[0] * 1000.0 / SR;
        (lo.min(ms), hi.max(ms))
    })
}

#[test]
fn bucket_sweeps_up_from_its_floor_and_depth_still_reaches() {
    // Delay 0.5 ms (the first notch stood at 500 Hz) now sweeps from 1 ms up to 4 ms at Depth 100.
    let (lo, hi) = bucket_sweep_ms(0.5, 1.0);
    assert!(lo < 1.1 && hi > 3.5, "{lo} .. {hi} ms");
    // At 2 ms Depth 60 (k 2.8) and Depth 100 (k 4) reach different ends; the floor held both to k 2.
    let (_, hi_60) = bucket_sweep_ms(2.0, 0.6);
    let (_, hi_100) = bucket_sweep_ms(2.0, 1.0);
    assert!(hi_100 > hi_60 * 1.2, "{hi_60} against {hi_100} ms");
    // Env lengthening from Delay 0.1 ms starts from the floor, so a loud input moves it up.
    let mut f = settled(&FlangerSettings {
        manual_ms: 0.1,
        env: -1.0,
        style: Style::Bucket,
        ..base()
    });
    for _ in 0..2000 {
        f.process_stereo(&mut [0.9; CELL as usize], &mut [0.9; CELL as usize]);
    }
    let ms = f.sweep.delays()[0] * 1000.0 / SR;
    assert!(ms > 2.0, "Env at Delay 0.1 ms left the delay at {ms} ms");
}

#[test]
fn bucket_stays_within_3_db_of_clean_on_pink_noise() {
    // Paul Kellet's pink filter on seeded white noise, scaled to -12 dBFS RMS.
    let mut b = [0.0f32; 3];
    let pink: Vec<f32> = noise(9, 3 * SR as usize, 1.0)
        .into_iter()
        .map(|w| {
            b = [
                0.99765 * b[0] + w * 0.099046,
                0.963 * b[1] + w * 0.2965164,
                0.57 * b[2] + w * 1.0526913,
            ];
            b[0] + b[1] + b[2] + w * 0.1848
        })
        .collect();
    let rms = |x: &[f32]| (x.iter().map(|v| f64::from(v * v)).sum::<f64>() / x.len() as f64).sqrt();
    let scale = (0.251 / rms(&pink)) as f32;
    let input: Vec<f32> = pink.iter().map(|v| v * scale).collect();
    let level = |style| {
        let s = FlangerSettings {
            feedback: 0.95,
            style,
            ..FlangerSettings::default()
        };
        rms(&run(&mut settled(&s), &input)[SR as usize..])
    };
    let diff = db(level(Style::Bucket) / level(Style::Clean));
    assert!(diff.abs() < 3.0, "{diff:.2} dB");
}

#[test]
fn a_style_switch_does_not_click() {
    // A static comb under Bucket's floor: the switch moves its delay from 0.6 to 1 ms.
    let input = sine(300.0, 20_000, 0.3);
    let steps = |out: Vec<f32>| {
        out.windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f32::max)
    };
    for (from, to) in [(Style::Clean, Style::Bucket), (Style::Bucket, Style::Clean)] {
        let s = FlangerSettings {
            manual_ms: 0.6,
            depth: 0.0,
            feedback: 0.8,
            style: from,
            ..FlangerSettings::default()
        };
        let mut f = settled(&s);
        let before = steps(run(&mut f, &input[..10_000]));
        f.set(&FlangerSettings { style: to, ..s });
        let after = steps(run(&mut f, &input[10_000..]));
        assert!(
            after < 1.5 * before,
            "{from:?} to {to:?}: {before} then {after}"
        );
    }
}

#[test]
fn the_tooth_envelope_matches_a_brute_force_scan_of_one_tooth() {
    // (Feedback, Mix, Low cut, Style; None is Tape), at 960 samples (a 50 Hz tooth).
    let rows: [(f32, f32, Option<f32>, Option<Style>); 9] = [
        (0.5, 1.0, None, Some(Style::Clean)),
        (-0.5, 1.0, None, Some(Style::Clean)),
        (0.9, 0.5, None, Some(Style::Clean)),
        (-0.9, 0.5, Some(3000.0), Some(Style::Clean)),
        (0.9, 1.0, Some(3000.0), Some(Style::Clean)),
        (-0.9, 1.0, Some(3000.0), Some(Style::Bucket)),
        (0.5, 0.5, None, Some(Style::Bucket)),
        (0.3, 1.0, Some(3000.0), None),
        (-0.3, 0.5, None, None),
    ];
    let (delay, freq, count) = (960.0, 3000.0, 4000);
    let tooth = SR / delay;
    for (feedback, mix, low_cut, style) in rows {
        let at = |f| match style {
            Some(style) => response(delay, feedback, low_cut, SR, f, mix, style),
            None => tape_response(delay, feedback < 0.0, low_cut, SR, f, mix),
        };
        let (mut power, mut lowest, mut highest) = (0.0_f64, f64::MAX, 0.0_f64);
        for i in 0..count {
            let h = f64::from(at(freq - tooth / 2.0 + tooth * i as f32 / count as f32));
            power += h * h / count as f64;
            lowest = lowest.min(h);
            highest = highest.max(h);
        }
        let sign = if feedback < 0.0 { -1.0 } else { 1.0 };
        let pair = if style.is_some() {
            (feedback, sign)
        } else {
            (0.0, sign)
        };
        let style = style.unwrap_or(Style::Clean);
        let (m, lo, hi) = tooth_envelope(delay, pair, low_cut, SR, freq, mix, style);
        let mut pairs = vec![(power.sqrt(), m), (highest, hi)];
        // A notch's exact depth is not what a scan lands on: only the ones that are not deep.
        if f64::from(lo) > 0.05 * highest {
            pairs.push((lowest, lo));
        }
        for (brute, formula) in pairs {
            let diff = db(brute) - db(f64::from(formula));
            assert!(
                diff.abs() < 0.1,
                "{feedback} {mix} {low_cut:?} {style:?}: {diff:.3} dB"
            );
        }
    }
}
