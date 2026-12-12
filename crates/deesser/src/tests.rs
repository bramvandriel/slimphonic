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

/// The defaults with `change` applied.
fn with(change: impl FnOnce(&mut Settings)) -> Settings {
    let mut s = Settings::default();
    change(&mut s);
    s
}

/// The left output of a fresh de-esser given `settings`.
fn run(settings: &Settings, input: &[f32]) -> Vec<f32> {
    let mut d = DeEsser::new(SR);
    d.set(settings);
    let (mut l, mut r) = (input.to_vec(), input.to_vec());
    d.process_stereo(&mut l, &mut r);
    l
}

#[test]
fn each_signal_is_cut_in_its_own_band_by_the_amount_its_kind_asks_for() {
    let s = |lo, hi, db| signal(band(lo, hi), db, 96_000);
    let v = |slope| signal(vowel(slope), -20.0, 96_000);
    let add = |a: Vec<f32>, b: Vec<f32>| a.iter().zip(&b).map(|(x, y)| x + y).collect();
    let (d, wide) = (Settings::default(), with(|s| s.wide = true));
    let sh_freq = with(|s| s.frequency_hz = 3000.0);
    let s_vowel = add(s(5e3, 10e3, -30.0), v(1.0));
    let low_and_s = add(s(300.0, 800.0, -30.0), s(5e3, 10e3, -20.0));
    // An s measured over its own band, cut at most by the default Range.
    let s_row =
        |name, lo, hi, min, settings| (name, s(lo, hi, -20.0), settings, [lo, hi, min, 8.1]);
    // The noise measured 1 kHz wide from `lo`, far under its level against its high band
    // (Threshold -40): the Range cap is what holds.
    let noise = s(100.0, 20_000.0, -20.0);
    let cap_row = |name, range_db: f32, lo, min| {
        let cap = with(|s| (s.range_db, s.threshold_db) = (range_db, -40.0));
        (
            name,
            noise.clone(),
            cap,
            [lo, lo + 1e3, min, range_db + 0.1],
        )
    };
    // (name, input, settings, [band lo Hz, band hi Hz, min cut dB, max cut dB])
    let rows = [
        s_row("s", 5e3, 10e3, 4.0, d),
        s_row("male s", 4.5e3, 8.5e3, 3.0, d),
        s_row("female s", 7.5e3, 11e3, 6.0, d),
        ("s under a vowel", s_vowel, d, [5e3, 10e3, 4.0, 8.1]),
        // an sh sits below the default split: Frequency is how it is reached
        s_row("sh", 2.5e3, 6e3, 4.5, sh_freq),
        ("vowel -12 dB/oct", v(2.0), d, [50.0, 20e3, -0.5, 0.5]),
        ("vowel -6 dB/oct", v(1.0), d, [50.0, 20e3, -0.5, 0.5]),
        // no band is cut deeper than the range
        cap_row("range 8 at 10 kHz", 8.0, 9.5e3, 0.0),
        cap_row("range 8 at 16 kHz", 8.0, 15.5e3, 6.5),
        cap_row("range 24 at 10 kHz", 24.0, 9.5e3, 0.0),
        cap_row("range 24 at 16 kHz", 24.0, 15.5e3, 22.5),
        // Wide turns the whole signal down, Split leaves the low band alone
        ("wide", low_and_s.clone(), wide, [300.0, 800.0, 3.0, 24.0]),
        ("split", low_and_s, d, [300.0, 800.0, -0.5, 0.5]),
    ];
    for (name, input, settings, [lo, hi, min, max]) in rows {
        let out = run(&settings, &input);
        let cut = band_db(&input, lo, hi) - band_db(&out, lo, hi);
        assert!(
            (f64::from(min)..=f64::from(max)).contains(&cut),
            "{name}: cut {cut:.2} dB"
        );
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
        // an abrupt start is a click the high band rightly reads; it is released by 35 ms
        assert!(
            n < 4800 || n >= onset || d.deepest_gain_db() > -0.5,
            "the vowel alone is cut at {n}"
        );
    }
    let ms = caught.expect("never caught") as f32 * 1000.0 / SR;
    assert!(ms < 5.0, "{ms} ms");
}

#[test]
fn the_gate_keeps_noise_under_minus_60_alone_and_never_steps() {
    let mut rng = XorShift64Star::new(3);
    // Uniform noise at +-10^(-64/20) is -69 dBFS RMS: fully under the gate's ramp.
    let quiet: Vec<f32> = (0..96_000)
        .map(|_| 10f32.powf(-64.0 / 20.0) * rng.next_bipolar() as f32)
        .collect();
    let out = run(&Settings::default(), &quiet);
    let cut = band_db(&quiet, 50.0, 20_000.0) - band_db(&out, 50.0, 20_000.0);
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
    assert!(biggest < 0.05, "{biggest}");
}

#[test]
fn out_plus_removed_is_the_crossover_sum() {
    let input = signal(band(100.0, 20_000.0), -12.0, 20_000);
    let out = run(&Settings::default(), &input);
    let removed = run(&with(|s| s.listen = true), &input);
    let mut xo = StereoLr4::new(Settings::default().frequency_hz, SR);
    for (n, x) in input.iter().enumerate() {
        let (lo, hi) = xo.l.split(*x);
        assert!((out[n] + removed[n] - (lo + hi)).abs() < 1e-6, "frame {n}");
    }
}

#[test]
fn the_first_set_after_reset_does_not_glide() {
    let mut d = DeEsser::new(SR);
    d.set(&with(|s| s.threshold_db = -40.0));
    assert_eq!(d.threshold.tick(), -40.0);
    d.reset();
    d.set(&Settings::default());
    assert_eq!(d.threshold.tick(), -20.0);
}

#[test]
fn any_block_cut_gives_the_same_bits() {
    let input = signal(band(100.0, 20_000.0), -12.0, 12_000);
    let steps = [
        (0, Settings::default()),
        (1000, with(|s| (s.frequency_hz, s.wide) = (3000.0, true))),
        (
            5000,
            with(|s| (s.frequency_hz, s.listen, s.range_db) = (9000.0, true, 20.0)),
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
