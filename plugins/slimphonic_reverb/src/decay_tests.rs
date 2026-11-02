//! How the tank decays: per band against the analytic target, per line against the others,
//! the absence of modal peaks in a small room, and the shortest decay at full damping.

use super::room_tests::{bare, impulse_response, instance_with, noise, run, RATE};
use super::*;

/// A radix-2 FFT power spectrum of `x` (length a power of two), bins `0..n/2`.
fn power_spectrum(x: &[f32]) -> Vec<f32> {
    let n = x.len();
    let (mut re, mut im): (Vec<f64>, Vec<f64>) =
        (x.iter().map(|&v| v as f64).collect(), vec![0.0; n]);
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let ang = -std::f64::consts::TAU / len as f64;
        for start in (0..n).step_by(len) {
            for k in 0..len / 2 {
                let (s, c) = (ang * k as f64).sin_cos();
                let (a, b) = (start + k, start + k + len / 2);
                let (tr, ti) = (re[b] * c - im[b] * s, re[b] * s + im[b] * c);
                (re[b], im[b]) = (re[a] - tr, im[a] - ti);
                (re[a], im[a]) = (re[a] + tr, im[a] + ti);
            }
        }
        len <<= 1;
    }
    (0..n / 2)
        .map(|k| (re[k] * re[k] + im[k] * im[k]) as f32)
        .collect()
}

/// The largest ratio, in dB, of any bin to the median of its third-octave band, over
/// 200 Hz..6 kHz, on the energy-normalised spectrum averaged over segments of the tail
/// (averaging keeps a noise-like tail's own bin scatter well under the resonances measured).
fn modal_peak_db(h: &[f32]) -> f32 {
    const SEG: usize = 2048;
    let mut avg = vec![0.0f32; SEG / 2];
    let mut count = 0;
    let mut start = (0.1 * RATE as f32) as usize;
    while start + SEG <= h.len() {
        let seg: Vec<f32> = (0..SEG)
            .map(|i| {
                let w = 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / SEG as f32).cos();
                h[start + i] * w
            })
            .collect();
        let p = power_spectrum(&seg);
        let total: f32 = p.iter().sum::<f32>().max(1e-30);
        for (a, v) in avg.iter_mut().zip(p) {
            *a += v / total;
        }
        count += 1;
        start += SEG / 2;
    }
    assert!(count >= 8, "only {count} segments");
    let bin_hz = RATE as f32 / SEG as f32;
    let mut worst = f32::MIN;
    let mut centre = 250.0f32;
    while centre < 6_000.0 {
        let (lo, hi) = (centre / 2f32.powf(1.0 / 6.0), centre * 2f32.powf(1.0 / 6.0));
        let mut band: Vec<f32> = (0..avg.len())
            .filter(|&k| (lo..hi).contains(&(k as f32 * bin_hz)))
            .map(|k| avg[k])
            .collect();
        band.sort_by(|a, b| a.total_cmp(b));
        let median = band[band.len() / 2].max(1e-30);
        worst = worst.max(10.0 * (band[band.len() - 1] / median).log10());
        centre *= 2f32.powf(1.0 / 3.0);
    }
    worst
}

#[test]
fn tail_has_no_modal_peak_6db_above_the_third_octave_median_at_size_0_3() {
    let h = impulse_response(&mut bare(0.3, 0.4, 65.0), 1.0);
    let peak = modal_peak_db(&h);
    eprintln!("modal peak {peak:.2} dB above the third-octave median");
    assert!(peak < 6.0, "modal peak {peak:.2} dB");
}

/// The seconds a sample sequence's energy takes to fall 60 dB, extrapolated from the
/// Schroeder backward integral between -5 and -25 dB.
fn rt60_of(h: &[f32]) -> f32 {
    let mut tail = 0.0f64;
    let mut curve: Vec<f64> = h
        .iter()
        .rev()
        .map(|&v| {
            tail += (v as f64) * (v as f64);
            tail
        })
        .collect();
    curve.reverse();
    let db = |i: usize| 10.0 * (curve[i] / curve[0]).log10();
    let at = |level: f64| {
        curve
            .iter()
            .position(|&c| 10.0 * (c / curve[0]).log10() < level)
    };
    let (a, b) = (at(-5.0).expect("no -5 dB"), at(-25.0).expect("no -25 dB"));
    let slope_db_per_s = (db(a) - db(b)) / ((b - a) as f64 / RATE);
    (60.0 / slope_db_per_s) as f32
}

fn band_passed(h: &[f32], freq_hz: f32) -> Vec<f32> {
    let coeffs = biquad::BiquadCoeffs::from_params(
        &biquad::FilterParams {
            kind: biquad::FilterKind::BandPass,
            freq_hz,
            gain_db: 0.0,
            q: 4.3,
        },
        RATE as f32,
    );
    let (mut f1, mut f2) = (biquad::Biquad::new(coeffs), biquad::Biquad::new(coeffs));
    h.iter().map(|&v| f2.process(f1.process(v))).collect()
}

#[test]
fn every_band_decays_within_10pct_of_the_analytic_target() {
    const DECAY: f64 = 2.0;
    for (size, mod_depth) in [0.3f32, 1.0, 3.0]
        .into_iter()
        .flat_map(|s| [(s, 0.0), (s, 30.0)])
    {
        let mut inst = bare(size as f64, DECAY, 65.0);
        inst.set_value(PARAM_MOD_DEPTH, mod_depth);
        let h = impulse_response(&mut inst, 6.0);
        for freq in [500.0f32, 16_000.0] {
            let measured = rt60_of(&band_passed(&h, freq));
            let target = dsp::decay_time_at_freq(
                freq,
                DECAY as f32,
                0.4,
                0.15,
                dsp::tank_scale(size),
                RATE as f32,
            );
            eprintln!("size {size}, mod {mod_depth}, {freq} Hz: measured {measured:.3} s, target {target:.3} s");
            assert!(
                (measured / target - 1.0).abs() < 0.1,
                "size {size}, mod {mod_depth}, {freq} Hz: measured {measured:.3} s vs target {target:.3} s"
            );
        }
    }
}

#[test]
fn every_line_decays_alike() {
    for scale in [dsp::tank_scale(0.3), 1.0, 3.0] {
        let mut tank = dsp::Tank::new(RATE as f32);
        let rt60 = 2.0;
        let gains = tank.line_gains(scale, rt60);
        tank.update_damping(scale, rt60, 0.4, 0.15);
        let seconds = 8.0;
        let mut lines = vec![Vec::new(); dsp::NUM_CHANNELS];
        for i in 0..(seconds * RATE) as usize {
            let input = if i == 0 { 1.0 } else { 0.0 };
            let mut injection = [input; dsp::NUM_CHANNELS];
            injection[1] = -input;
            injection[2] *= 0.5;
            let out = tank.process(&injection, scale, &gains, 0.0, 0.0);
            for (line, o) in lines.iter_mut().zip(out) {
                line.push(o);
            }
        }
        let times: Vec<f32> = lines.iter().map(|l| rt60_of(l)).collect();
        let mean = times.iter().sum::<f32>() / times.len() as f32;
        eprintln!("scale {scale}: line decay times {times:?}");
        // A -5..-25 dB fit over a few hundred-ms-long lines is steppy (few echoes per window).
        for (i, t) in times.iter().enumerate() {
            assert!(
                (t / mean - 1.0).abs() < 0.15,
                "scale {scale}: line {i} decays in {t:.3} s, the mean is {mean:.3} s"
            );
        }
    }
}

#[test]
fn the_shortest_decay_at_size_3_with_full_damping_stays_finite() {
    let mut inst = instance_with(&[
        (PARAM_MIX, 100.0),
        (PARAM_SIZE, 3.0),
        (PARAM_DECAY_S, 0.2),
        (PARAM_HF_DAMPING, 100.0),
        (PARAM_LF_DAMPING, 100.0),
    ]);
    let mut seed = 9u32;
    let n = (10.0 * RATE) as usize;
    let x: Vec<f32> = (0..n)
        .map(|i| {
            if i < RATE as usize {
                0.5 * noise(&mut seed)
            } else {
                0.0
            }
        })
        .collect();
    let (l, r) = run(&mut inst, &x);
    assert!(l.iter().chain(&r).all(|v| v.is_finite() && v.abs() < 8.0));
    let last = l[n - RATE as usize..]
        .iter()
        .fold(0.0f32, |m, v| m.max(v.abs()));
    assert!(last < 1e-4, "still ringing at {last} in the last second");
}
