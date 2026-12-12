use super::*;
use xorshift::XorShift64Star;

const SR: f32 = 48_000.0;
/// Every test signal is a sum of sines on a 50 Hz grid, so it repeats every 960 frames.
const PERIOD: usize = 960;
/// The measuring window: 50 periods, so every grid frequency is an exact DFT bin.
const WINDOW: usize = 48_000;

/// A signal of sines at every grid frequency `shape` gives an amplitude for, random phases
/// from a fixed seed, scaled to `rms_db` dBFS RMS.
fn signal(shape: impl Fn(f32) -> f32, rms_db: f32, frames: usize) -> Vec<f32> {
    let mut rng = XorShift64Star::new(7);
    let tones: Vec<(f64, f64, f64)> = (1..=400)
        .map(|k| (f64::from(k) * 50.0, rng.next_bipolar() * 3.0))
        .map(|(hz, phase)| (hz, f64::from(shape(hz as f32)), phase))
        .collect();
    let one: Vec<f64> = (0..PERIOD)
        .map(|n| {
            tones
                .iter()
                .map(|(hz, a, ph)| {
                    a * (std::f64::consts::TAU * hz * n as f64 / f64::from(SR) + ph).sin()
                })
                .sum()
        })
        .collect();
    let rms = (one.iter().map(|v| v * v).sum::<f64>() / PERIOD as f64).sqrt();
    let gain = 10f64.powf(f64::from(rms_db) / 20.0) / rms;
    (0..frames)
        .map(|n| (one[n % PERIOD] * gain) as f32)
        .collect()
}

fn band(lo: f32, hi: f32) -> impl Fn(f32) -> f32 {
    move |f| f32::from(u8::from(f >= lo && f <= hi))
}

/// Harmonics of 150 Hz up to 12 kHz falling `k^-slope`.
fn vowel(slope: f32) -> impl Fn(f32) -> f32 {
    move |f| {
        if f % 150.0 == 0.0 && f <= 12_000.0 {
            (f / 150.0).powf(-slope)
        } else {
            0.0
        }
    }
}

fn sum(a: &[f32], b: &[f32]) -> Vec<f32> {
    a.iter().zip(b).map(|(x, y)| x + y).collect()
}

/// The power of the last `WINDOW` frames between `lo` and `hi` Hz, in dB.
fn band_db(x: &[f32], lo: f32, hi: f32) -> f64 {
    let mut folded = [0.0_f64; PERIOD];
    for (n, v) in x[x.len() - WINDOW..].iter().enumerate() {
        folded[n % PERIOD] += f64::from(*v);
    }
    let power: f64 = ((lo / 50.0) as usize..=(hi / 50.0) as usize)
        .map(|k| {
            let (re, im) = folded
                .iter()
                .enumerate()
                .fold((0.0, 0.0), |(re, im), (n, v)| {
                    let (s, c) = (std::f64::consts::TAU * (k * n) as f64 / PERIOD as f64).sin_cos();
                    (re + v * c, im - v * s)
                });
            re * re + im * im
        })
        .sum();
    10.0 * power.log10()
}

/// The left output, and the deepest gain (dB) the run reached.
fn run_with_gain(settings: &Settings, input: &[f32]) -> (Vec<f32>, f32) {
    let mut d = DeEsser::new(SR);
    d.set(settings);
    let (mut l, mut r) = (input.to_vec(), input.to_vec());
    d.process_stereo(&mut l, &mut r);
    (l, d.deepest_gain_db())
}

fn run(settings: &Settings, input: &[f32]) -> Vec<f32> {
    run_with_gain(settings, input).0
}

/// The high band's level against the whole signal's at the defaults' split, dB.
fn rel_db(input: &[f32]) -> f32 {
    let mut xo = StereoLr4::new(Settings::default().frequency_hz, SR);
    let (mut s, mut w) = (0.0_f32, 0.0_f32);
    for x in &input[input.len() - WINDOW..] {
        let (lo, hi) = xo.l.split(*x);
        s += hi * hi;
        w += (lo + hi) * (lo + hi);
    }
    10.0 * (s / w).log10()
}

/// How far `out` is below `input` in the band, dB (positive is a cut).
fn cut_db(input: &[f32], out: &[f32], lo: f32, hi: f32) -> f64 {
    band_db(input, lo, hi) - band_db(out, lo, hi)
}

#[test]
fn an_s_is_turned_down_and_a_vowel_is_not() {
    let s = |lo, hi, db| signal(band(lo, hi), db, 96_000);
    let v = |slope, db| signal(vowel(slope), db, 96_000);
    let rows = [
        ("s", s(5000.0, 10_000.0, -20.0), 5000.0, 10_000.0),
        ("sh", s(2500.0, 6000.0, -20.0), 2500.0, 6000.0),
        ("male s", s(4500.0, 8500.0, -20.0), 4500.0, 8500.0),
        ("female s", s(7500.0, 11_000.0, -20.0), 7500.0, 11_000.0),
        (
            "s under a vowel",
            sum(&s(5000.0, 10_000.0, -30.0), &v(1.0, -20.0)),
            5000.0,
            10_000.0,
        ),
    ];
    for (name, input, lo, hi) in rows {
        let (out, gain) = run_with_gain(&Settings::default(), &input);
        let band = cut_db(&input, &out, lo, hi);
        println!(
            "{name}: rel {:.2} dB, gain {gain:.2} dB, band cut {band:.2} dB",
            rel_db(&input)
        );
        assert!(gain <= -3.0, "{name}: {gain:.2} dB");
    }
    for slope in [2.0, 1.0] {
        let input = v(slope, -20.0);
        let change = cut_db(&input, &run(&Settings::default(), &input), 50.0, 20_000.0);
        println!("vowel -{} dB/oct: change {change:.3} dB", 6 * slope as u32);
        assert!(change.abs() < 0.5, "slope {slope}: {change:.3} dB");
    }
}

#[test]
fn no_band_is_cut_deeper_than_the_range() {
    let input = signal(band(100.0, 20_000.0), -20.0, 96_000);
    for range_db in [8.0, 24.0] {
        let out = run(
            &Settings {
                range_db,
                // Far under the noise's level against its high band, so the cap is what holds.
                threshold_db: -40.0,
                ..Settings::default()
            },
            &input,
        );
        for (lo, hi) in [(9500.0, 10_500.0), (15_500.0, 16_500.0)] {
            let cut = cut_db(&input, &out, lo, hi);
            println!("range {range_db} at {lo}: {cut:.2} dB");
            assert!(cut <= f64::from(range_db) + 0.1, "{cut}");
            assert!(lo < 12_000.0 || cut >= f64::from(range_db) - 1.5, "{cut}");
        }
    }
}

#[test]
fn an_s_after_a_vowel_is_caught_within_5_ms() {
    let onset = 24_000;
    let vowel = signal(vowel(2.0), -14.0, 48_000);
    let s = signal(band(5000.0, 10_000.0), -20.0, 48_000);
    let input: Vec<f32> = (0..48_000)
        .map(|n| vowel[n] + if n >= onset { s[n] } else { 0.0 })
        .collect();
    let mut d = DeEsser::new(SR);
    d.set(&Settings::default());
    let mut caught = None;
    for (n, x) in input.iter().enumerate() {
        d.process_stereo(&mut [*x], &mut [*x]);
        if n >= onset && caught.is_none() && d.deepest_gain_db() <= -0.9 * 8.0 {
            caught = Some(n - onset);
        }
        assert!(
            n < 4800 || n >= onset || d.deepest_gain_db() > -0.5,
            "the vowel alone is cut at {n}"
        );
    }
    let ms = caught.expect("never caught") as f32 * 1000.0 / SR;
    println!("caught after {ms:.2} ms");
    assert!(ms < 5.0, "{ms} ms");
}

#[test]
fn the_gate_keeps_noise_under_minus_60_alone_and_never_steps() {
    let mut rng = XorShift64Star::new(3);
    let quiet: Vec<f32> = (0..96_000)
        .map(|_| 10f32.powf(-64.0 / 20.0) * rng.next_bipolar() as f32)
        .collect();
    let out = run(&Settings::default(), &quiet);
    let cut = cut_db(&quiet, &out, 50.0, 20_000.0);
    assert!(cut.abs() < 0.1, "{cut} dB");
    // White noise swept from -80 to -40 dBFS peak through the gate's ramp.
    let sweep: Vec<f32> = (0..192_000)
        .map(|n| {
            10f32.powf((-80.0 + 40.0 * n as f32 / 192_000.0) / 20.0) * rng.next_bipolar() as f32
        })
        .collect();
    let mut d = DeEsser::new(SR);
    d.set(&Settings::default());
    let (mut last, mut biggest) = (0.0_f32, 0.0_f32);
    for x in &sweep {
        d.process_stereo(&mut [*x], &mut [*x]);
        biggest = biggest.max((d.deepest_gain_db() - last).abs());
        last = d.deepest_gain_db();
    }
    println!("largest step {biggest:.4} dB per frame");
    assert!(biggest < 0.05, "{biggest}");
}

#[test]
fn wide_turns_the_whole_signal_down() {
    let input = sum(
        &signal(band(300.0, 800.0), -30.0, 96_000),
        &signal(band(5000.0, 10_000.0), -20.0, 96_000),
    );
    let low_cut = |wide| {
        cut_db(
            &input,
            &run(
                &Settings {
                    wide,
                    ..Settings::default()
                },
                &input,
            ),
            300.0,
            800.0,
        )
    };
    assert!(low_cut(false).abs() < 0.5, "{}", low_cut(false));
    assert!(low_cut(true) > 3.0, "{}", low_cut(true));
}

#[test]
fn out_plus_removed_is_the_crossover_sum() {
    let input = signal(band(100.0, 20_000.0), -12.0, 20_000);
    let out = run(&Settings::default(), &input);
    let removed = run(
        &Settings {
            listen: true,
            ..Settings::default()
        },
        &input,
    );
    let mut xo = StereoLr4::new(Settings::default().frequency_hz, SR);
    for (n, x) in input.iter().enumerate() {
        let (lo, hi) = xo.l.split(*x);
        assert!((out[n] + removed[n] - (lo + hi)).abs() < 1e-6, "frame {n}");
    }
}

#[test]
fn any_block_cut_gives_the_same_bits() {
    let input = signal(band(100.0, 20_000.0), -12.0, 12_000);
    let steps = [
        (0, Settings::default()),
        (
            1000,
            Settings {
                frequency_hz: 3000.0,
                wide: true,
                ..Settings::default()
            },
        ),
        (
            5000,
            Settings {
                frequency_hz: 9000.0,
                listen: true,
                range_db: 20.0,
                ..Settings::default()
            },
        ),
    ];
    let render = |chunk: usize| {
        let mut d = DeEsser::new(SR);
        let mut out = input.clone();
        for (i, (start, settings)) in steps.iter().enumerate() {
            d.set(settings);
            let end = steps.get(i + 1).map_or(input.len(), |s| s.0);
            for c in out[*start..end].chunks_mut(chunk) {
                let mut right = c.to_vec();
                d.process_stereo(c, &mut right);
            }
        }
        out.iter().map(|v| v.to_bits()).collect::<Vec<_>>()
    };
    let whole = render(usize::MAX);
    assert!(whole.iter().all(|b| f32::from_bits(*b).is_finite()));
    for chunk in [1, 7, 32, 33, 500] {
        assert!(render(chunk) == whole, "chunk {chunk}");
    }
}
