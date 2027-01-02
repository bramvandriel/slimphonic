use super::*;

const FS: f64 = 48_000.0;
const CYCLE_WAVES: [BasicWave; 4] = [
    BasicWave::Triangle,
    BasicWave::Block,
    BasicWave::Saw,
    BasicWave::SawBlock,
];
const ALL_WAVES: [BasicWave; 5] = [
    BasicWave::Sine,
    BasicWave::Triangle,
    BasicWave::Block,
    BasicWave::Saw,
    BasicWave::SawBlock,
];

/// `n` stereo samples of one analog copy at `hz`, Chaos `chaos`, its phase
/// advanced as the synth does (times the copy's rate).
fn render(wave: BasicWave, chaos: f64, hz: f64, n: usize, seed: u64) -> (Vec<f32>, Vec<f32>) {
    let (l, r, _) = render_phased(wave, chaos, hz, n, seed);
    (l, r)
}

/// [`render`] plus the phase each sample was played at.
fn render_phased(
    wave: BasicWave,
    chaos: f64,
    hz: f64,
    n: usize,
    seed: u64,
) -> (Vec<f32>, Vec<f32>, Vec<f64>) {
    let set = AnalogSettings::new(chaos, FS);
    let mut osc = AnalogOsc::start(seed);
    let mut temp_draws = Draws::new(seed ^ 1);
    let mut temp = Drift::start(&mut temp_draws);
    let dt = hz / FS;
    let mut phase = 0.0;
    let (mut l, mut r) = (Vec::with_capacity(n), Vec::with_capacity(n));
    let mut phases = Vec::with_capacity(n);
    for _ in 0..n {
        let t = AnalogOsc::temperature(&mut temp, &mut temp_draws, &set);
        let (a, b) = osc.sample(wave, phase, dt, &set, t);
        phases.push(phase);
        phase += dt * osc.rate();
        l.push(a);
        r.push(b);
    }
    (l, r, phases)
}

#[test]
fn chaos_zero_is_off_and_plays_the_clean_waveform_bit_for_bit() {
    for chaos in [0.0, -0.3, f64::NAN] {
        let set = AnalogSettings::new(chaos, FS);
        assert!(!set.is_on());
        for wave in ALL_WAVES {
            for i in 0..4000 {
                let phase = i as f64 * 0.003_7 - 2.0;
                assert_eq!(
                    set.nominal_sample(wave, phase, 0.004).to_bits(),
                    waveform_sample(wave, phase, 0.004).to_bits(),
                    "{wave:?} at {phase}"
                );
            }
        }
    }
}

/// A hair of Chaos sounds like none: the knob has no jump at 0.
#[test]
fn a_little_chaos_is_close_to_the_clean_waveform() {
    let dt = 220.0 / FS;
    for wave in ALL_WAVES {
        let set = AnalogSettings::new(1e-4, FS);
        let (mut diff, mut power) = (0.0, 0.0);
        for i in 0..4800 {
            let phase = i as f64 * dt;
            let clean = waveform_sample(wave, phase, dt) as f64;
            let analog = set.nominal_sample(wave, phase, dt) as f64;
            diff += (analog - clean) * (analog - clean);
            power += clean * clean;
        }
        let db = 10.0 * (diff / power).log10();
        assert!(db < -40.0, "{wave:?}: difference {db:.1} dB");
    }
}

/// Every waveform at every Chaos stays bounded, finite and free of DC, and
/// a seed plays the same twice.
#[test]
fn every_waveform_is_bounded_without_dc_and_repeatable() {
    for wave in ALL_WAVES {
        for chaos in [0.3, 0.8, 1.0] {
            for hz in [55.0, 440.0, 3520.0] {
                let n = FS as usize;
                let (l, r) = render(wave, chaos, hz, n, 42);
                assert_eq!((l.clone(), r.clone()), render(wave, chaos, hz, n, 42));
                for (ch, x) in [("L", &l), ("R", &r)] {
                    // 2.5: a low note at high Chaos sags past the clean peak, on the
                    // Saw-Block's own offset of -0.4.
                    let peak = x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
                    assert!(
                        peak.is_finite() && peak < 2.5,
                        "{wave:?} {chaos} {hz} {ch}: {peak}"
                    );
                    let mean = x.iter().map(|&v| v as f64).sum::<f64>() / n as f64;
                    let tol = if wave == BasicWave::SawBlock {
                        0.45
                    } else {
                        0.05
                    };
                    assert!(mean.abs() < tol, "{wave:?} {chaos} {hz} {ch}: DC {mean}");
                }
            }
        }
    }
}

/// Chaos turns the mono sine into a stereo one, L and R about as loud.
#[test]
fn chaos_turns_the_sine_stereo_with_equal_channels() {
    let (l, r) = render(BasicWave::Sine, 0.8, 220.0, FS as usize, 3);
    let dot = |a: &[f32], b: &[f32]| {
        a.iter()
            .zip(b)
            .map(|(&x, &y)| x as f64 * y as f64)
            .sum::<f64>()
    };
    let (ll, rr, lr) = (dot(&l, &l), dot(&r, &r), dot(&l, &r));
    let correlation = lr / (ll * rr).sqrt();
    let balance_db = 10.0 * (ll / rr).log10();
    assert!(correlation < 0.9, "correlation {correlation}");
    assert!(balance_db.abs() < 1.5, "L/R {balance_db:.2} dB");
}

/// Every other waveform gets a little width too, far less than the sine.
#[test]
fn chaos_gives_every_waveform_a_little_width() {
    for wave in CYCLE_WAVES {
        let (l, r) = render(wave, 0.8, 220.0, FS as usize, 5);
        assert_ne!(l, r, "{wave:?}");
    }
}

/// Tilt: on a low note the block's tops sag (the start of a half cycle
/// sits above its end).
#[test]
fn a_low_block_sags() {
    let hz = 55.0;
    let (l, _) = render(BasicWave::Block, 0.8, hz, FS as usize, 9);
    let period = (FS / hz) as usize;
    let start = 20 * period;
    let early = l[start + period / 20] as f64;
    let late = l[start + period * 9 / 20] as f64;
    assert!(early - late > 0.05, "early {early}, late {late}");
}

/// The orbit's quick formulas stay within -80 dB of the exact ones (libm,
/// Kepler's equation iterated to the end), up to the largest eccentricity.
#[test]
fn the_orbit_is_within_80_db_of_kepler_solved_to_the_end() {
    for e in [0.0, 0.1, 0.2, 0.3, 0.4, 0.5] {
        for (angle, precession) in [(0.0, 0.0), (0.4, 1.9), (0.8, 3.7), (0.96, 6.2)] {
            let orbit = Orbit {
                angle,
                eccentricity: e,
                precession,
                moon_radius: 0.2,
                moon_phase: precession,
            };
            let worst = (0..10_000).fold(0.0f64, |worst, i| {
                let p = i as f64 / 10_000.0;
                let m = TAU * p - precession;
                let mut big_e = m + e * m.sin();
                for _ in 0..30 {
                    big_e -= (big_e - e * big_e.sin() - m) / (1.0 - e * big_e.cos());
                }
                let (x, y) = (big_e.cos() + 0.5 * e, (1.0 - e * e).sqrt() * big_e.sin());
                let (ps, pc) = precession.sin_cos();
                let (ms, mc) = (MOON_RATIO * TAU * p + precession).sin_cos();
                let (ox, oy) = (x * pc - y * ps + 0.2 * mc, x * ps + y * pc + 0.2 * ms);
                let (s, c) = angle.sin_cos();
                let (l, r) = orbit_sample(p, 1e-3, &orbit);
                worst
                    .max((l - (oy * c - ox * s)).abs())
                    .max((r - (oy * c + ox * s)).abs())
            });
            assert!(worst < 1e-4, "e {e}, angle {angle}: off by {worst:e}");
        }
    }
}

/// The share of a tone's power that lands off its harmonics: aliasing.
fn alias_db(x: &[f32], hz: f64) -> f64 {
    const N: usize = 1 << 16;
    let twiddles = fft::precompute_twiddles(N);
    let window = fft::hann_window(N);
    let p = fft::power_spectrum_with_twiddles(&x[x.len() - N..], &window, &twiddles);
    let bin_hz = FS / N as f64;
    let (mut on, mut off) = (0.0, 0.0);
    for (i, &v) in p.iter().enumerate().skip(4) {
        let f = i as f64 * bin_hz;
        let n = (f / hz).round();
        if n >= 1.0 && (f - n * hz).abs() < 4.0 * bin_hz {
            on += v as f64;
        } else {
            off += v as f64;
        }
    }
    10.0 * (off / on).log10()
}

/// Band-limiting kept: at a high note the analog shapes alias no more than
/// the clean ones (nominal shapes, so jitter does not smear the harmonics).
#[test]
fn the_analog_shapes_alias_no_more_than_the_clean_ones() {
    let hz = 1234.5;
    let dt = hz / FS;
    let n = 1 << 17;
    for wave in ALL_WAVES {
        let clean: Vec<f32> = (0..n)
            .map(|i| waveform_sample(wave, i as f64 * dt, dt))
            .collect();
        let set = AnalogSettings::new(1.0, FS);
        let analog: Vec<f32> = (0..n)
            .map(|i| set.nominal_sample(wave, i as f64 * dt, dt))
            .collect();
        let (c, a) = (alias_db(&clean, hz), alias_db(&analog, hz));
        assert!(
            a < c.max(-80.0) + 3.0,
            "{wave:?}: analog {a:.1} dB, clean {c:.1} dB"
        );
    }
}

/// A hair of Chaos on a playing sine (a note's own orbit, its precession
/// at a random angle) is the clean sine: the precession turns the shape,
/// never the phase, so the knob leaving 0 does not jump.
#[test]
fn a_little_chaos_does_not_shift_a_playing_sine_s_phase() {
    for seed in [1, 2, 3, 4] {
        let (l, r) = render(BasicWave::Sine, 1e-4, 220.0, 4800, seed);
        let dt = 220.0 / FS;
        let (mut diff, mut power) = (0.0, 0.0);
        for (i, (&a, &b)) in l.iter().zip(&r).enumerate() {
            let clean = (TAU * i as f64 * dt).sin();
            let mid = 0.5 * (a as f64 + b as f64);
            diff += (mid - clean) * (mid - clean);
            power += clean * clean;
        }
        let db = 10.0 * (diff / power).log10();
        assert!(db < -40.0, "seed {seed}: {db:.1} dB from the clean sine");
    }
}

fn mean(x: &[f32]) -> f64 {
    x.iter().map(|&v| v as f64).sum::<f64>() / x.len() as f64
}

/// Whole cycles of the Saw-Block at 250 Hz (192 samples each), the first
/// `skip` cycles dropped.
const SB_HZ: f64 = 250.0;
const SB_CYCLE: usize = 192;

/// The tilt takes the AC part of the Saw-Block only: its own offset stays
/// where the clean wave has it, at every Chaos.
#[test]
fn the_analog_saw_block_keeps_the_clean_waves_mean() {
    for chaos in [0.01, 0.05, 0.5, 1.0] {
        let (l, r) = render(BasicWave::SawBlock, chaos, SB_HZ, 100 * SB_CYCLE, 7);
        for x in [&l, &r] {
            let m = mean(&x[20 * SB_CYCLE..]);
            assert!(
                (m - SAW_BLOCK_MEAN).abs() < 0.01,
                "chaos {chaos}: mean {m}, clean {SAW_BLOCK_MEAN}"
            );
        }
    }
    let n = 1000 * SB_CYCLE;
    let clean: Vec<f32> = (0..n)
        .map(|i| waveform_sample(BasicWave::SawBlock, i as f64 / SB_CYCLE as f64, 0.005))
        .collect();
    assert!((mean(&clean) - SAW_BLOCK_MEAN).abs() < 1e-3);
}

/// The RMS distance from the clean wave rises with the knob, and a little
/// Chaos is a little change (it was 0.365 at 0.05 against 0.47 at 0.5).
#[test]
fn the_saw_block_deforms_in_proportion_to_chaos() {
    let rms_diff = |chaos: f64| {
        let (l, _, phases) = render_phased(BasicWave::SawBlock, chaos, SB_HZ, 100 * SB_CYCLE, 7);
        let from = 20 * SB_CYCLE;
        let sum: f64 = (from..l.len())
            .map(|i| {
                let clean = waveform_sample(BasicWave::SawBlock, phases[i], SB_HZ / FS) as f64;
                (l[i] as f64 - clean).powi(2)
            })
            .sum();
        (sum / (l.len() - from) as f64).sqrt()
    };
    let levels: Vec<f64> = [0.01, 0.02, 0.05, 0.1, 0.2, 0.5, 1.0]
        .iter()
        .map(|&c| rms_diff(c))
        .collect();
    eprintln!("saw-block rms diff at .01 .02 .05 .1 .2 .5 1: {levels:.3?}");
    assert!(levels.windows(2).all(|w| w[0] < w[1]), "{levels:?}");
    assert!(levels[2] < 0.25 * levels[5], "{levels:?}");
}

/// A pitch past Nyquist (the synth's bends and steps can stack that high) never
/// panics a clamp whose bounds depend on the phase step, and stays finite.
#[test]
fn every_waveform_stays_finite_for_any_phase_step_up_to_twice_the_sample_rate() {
    for wave in ALL_WAVES {
        for chaos in [0.0, 0.3, 1.0] {
            for seed in 0..4 {
                // A NaN step only has to not panic.
                for hz in (1..=40).map(|s| FS * 0.05 * f64::from(s)).chain([f64::NAN]) {
                    let (l, r) = render(wave, chaos, hz, 64, seed);
                    assert!(
                        hz.is_nan() || l.iter().chain(&r).all(|x| x.is_finite()),
                        "{wave:?} {chaos} {hz}"
                    );
                }
            }
            let nominal = AnalogSettings::new(chaos, FS).nominal_sample(wave, 0.3, 1.9);
            assert!(nominal.is_finite(), "{wave:?} {chaos} nominal");
        }
    }
}

/// A note starts on the wave's own offset: no bump in its first 5 ms (two
/// whole cycles at 250 Hz, the first whole number of cycles past 5 ms).
#[test]
fn a_saw_block_note_starts_without_a_dc_step() {
    let (l, r) = render(BasicWave::SawBlock, 0.5, SB_HZ, 100 * SB_CYCLE, 7);
    let head = 2 * SB_CYCLE;
    for x in [&l, &r] {
        let steady = mean(&x[20 * SB_CYCLE..]);
        let first = mean(&x[..head]);
        assert!(
            (first - steady).abs() < 0.05,
            "head {first}, steady {steady}"
        );
    }
}
