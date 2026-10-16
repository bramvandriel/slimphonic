//! How wild each generator sounds, measured: `cargo run --release --example
//! wildness`. At A3 (220 Hz) and freedom 0.5, over 4 s (the first 0.5 s
//! dropped), averaged over 4 seeds: the share of the energy on the note's
//! harmonics (within 5 % of f0 of each), the spectral flatness
//! (geometric over arithmetic mean power, 20 Hz..20 kHz: 0 a pure tone, 1
//! white noise) and the pitch's stability (autocorrelation at 8 periods).
//! Sorted tamest first, by the mean of the three ranks.

use chaos_osc::analysis::{cents, measure_period};
use chaos_osc::{AnyChaos, ChaosOsc, Kind};

const FS: f64 = 48_000.0;
const F0: f64 = 220.0;
const FREEDOM: f64 = 0.5;
const N: usize = 1 << 16;
/// A harmonic's band: ±5 % of f0 around it (white noise puts 10 % there).
const HARMONIC_HALF_WIDTH: f64 = 0.05;
/// Bins this far below the loudest count at this floor for the flatness,
/// so the steep top octaves of a smooth signal do not decide it.
const FLOOR: f64 = 1e-9;

struct Wildness {
    kind: Kind,
    harmonic_share: f64,
    flatness: f64,
    corr: f64,
    cents: f64,
}

fn measure(kind: Kind) -> Wildness {
    let twiddles = fft::precompute_twiddles(N);
    let window = fft::hann_window(N);
    let bin_hz = FS / N as f64;
    let (mut share, mut flat, mut corr, mut cents_sum) = (0.0, 0.0, 0.0, 0.0);
    let seeds = [1u64, 2, 3, 4];
    for seed in seeds {
        let mut osc = AnyChaos::new(kind, FS, seed, chaos_osc::prepare());
        osc.set_note(F0);
        osc.set_freedom(FREEDOM);
        let mono: Vec<f32> = (0..(4.0 * FS) as usize)
            .map(|_| {
                let (l, r) = osc.next();
                0.5 * (l + r)
            })
            .collect();
        let tail = &mono[24_000..];
        let p = fft::power_spectrum_with_twiddles(&tail[..N], &window, &twiddles);
        let (lo, hi) = ((20.0 / bin_hz) as usize, (20_000.0 / bin_hz) as usize);
        let band = &p[lo..hi];
        let total: f64 = band.iter().map(|&v| v as f64).sum();
        let on_harmonics: f64 = (lo..hi)
            .filter(|&b| {
                let h = b as f64 * bin_hz / F0;
                (h - h.round()).abs() < HARMONIC_HALF_WIDTH && h.round() >= 1.0
            })
            .map(|b| p[b] as f64)
            .sum();
        let floor = band.iter().fold(0.0f32, |m, &v| m.max(v)) as f64 * FLOOR;
        let log_mean = band
            .iter()
            .map(|&v| (v as f64).max(floor).ln())
            .sum::<f64>()
            / band.len() as f64;
        share += on_harmonics / total;
        flat += log_mean.exp()
            / (band.iter().map(|&v| (v as f64).max(floor)).sum::<f64>() / band.len() as f64);
        let (period, r) = measure_period(tail, FS / F0, 8);
        corr += r;
        cents_sum += cents(FS / period, F0).abs();
    }
    let n = seeds.len() as f64;
    Wildness {
        kind,
        harmonic_share: share / n,
        flatness: flat / n,
        corr: corr / n,
        cents: cents_sum / n,
    }
}

fn main() {
    chaos_osc::prepare();
    let all: Vec<Wildness> = Kind::ALL.iter().map(|&k| measure(k)).collect();
    // Wildness: the mean of each generator's rank on the three measures
    // (fewer harmonics, flatter, less periodic: wilder).
    let rank = |key: &dyn Fn(&Wildness) -> f64| -> Vec<f64> {
        all.iter()
            .map(|w| all.iter().filter(|o| key(o) < key(w)).count() as f64)
            .collect()
    };
    let r1 = rank(&|w| -w.harmonic_share);
    let r2 = rank(&|w| w.flatness);
    let r3 = rank(&|w| -w.corr);
    let mut order: Vec<usize> = (0..all.len()).collect();
    let score = |i: usize| (r1[i] + r2[i] + r3[i]) / 3.0;
    order.sort_by(|&a, &b| score(a).total_cmp(&score(b)));
    println!("A3, freedom {FREEDOM}, 4 seeds; tamest first (mean rank of the three)");
    println!(
        "{:<14} {:>15} {:>14} {:>14} {:>13} {:>10}",
        "", "on harmonics", "flatness dB", "autocorr 8T", "|pitch| cents", "mean rank"
    );
    for i in order {
        let w = &all[i];
        println!(
            "{:<14} {:>14.1}% {:>14.1} {:>14.2} {:>13.2} {:>10.2}",
            w.kind.name(),
            100.0 * w.harmonic_share,
            10.0 * w.flatness.log10(),
            w.corr,
            w.cents,
            score(i)
        );
    }
}
