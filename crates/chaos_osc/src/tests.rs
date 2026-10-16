use super::*;
use crate::analysis::{cents, measure_period};
use crate::basic::{skewed_sample, waveform_sample};

const FS: f64 = 48_000.0;

fn render(kind: Kind, f0: f64, m: f64, seed: u64, secs: f64) -> Vec<(f32, f32)> {
    let mut osc = AnyChaos::new(kind, FS, seed, prepare());
    assert_eq!(osc.kind(), kind);
    osc.set_note(f0);
    osc.set_freedom(m);
    (0..(secs * FS) as usize).map(|_| osc.next()).collect()
}

#[test]
fn every_generator_is_finite_and_bounded() {
    for kind in Kind::ALL {
        for m in [0.0, 0.5, 1.0] {
            for f0 in [55.0, 440.0, 2000.0] {
                for (l, r) in render(kind, f0, m, 3, 0.5) {
                    assert!(l.is_finite() && r.is_finite(), "{kind:?}");
                    assert!(l.abs() <= 1.0 && r.abs() <= 1.0, "{kind:?} {l} {r}");
                }
            }
        }
    }
}

#[test]
fn every_generator_is_deterministic_per_seed() {
    for kind in Kind::ALL {
        let a = render(kind, 220.0, 0.5, 11, 0.2);
        let b = render(kind, 220.0, 0.5, 11, 0.2);
        let c = render(kind, 220.0, 0.5, 12, 0.2);
        assert_eq!(a, b, "{kind:?}");
        assert_ne!(a, c, "{kind:?}: another seed should start elsewhere");
    }
}

#[test]
fn every_generator_is_loud_enough() {
    for kind in Kind::ALL {
        for m in [0.0, 1.0] {
            let out = render(kind, 220.0, m, 5, 1.0);
            let rms = (out[24_000..]
                .iter()
                .map(|&(l, r)| (l * l + r * r) as f64 * 0.5)
                .sum::<f64>()
                / 24_000.0)
                .sqrt();
            assert!(rms > 0.1 && rms < 0.6, "{kind:?} m {m}: rms {rms}");
        }
    }
}

#[test]
fn every_generator_is_tuned_at_freedom_zero() {
    let mut report = String::new();
    let mut failed = false;
    for kind in Kind::ALL {
        for f0 in [110.0, 440.0] {
            let out = render(kind, f0, 0.0, 9, 4.0);
            let mono: Vec<f32> = out.iter().map(|&(l, r)| 0.5 * (l + r)).collect();
            let (period, r) = measure_period(&mono[FS as usize / 2..], FS / f0, 8);
            let c = cents(FS / period, f0);
            report += &format!("{kind:?} {f0} Hz: {c:+.2} cents, r {r:.2}\n");
            failed |= c.abs() > 5.0 || r < 0.3;
        }
    }
    println!("{report}");
    assert!(!failed, "{report}");
}

/// The (x, y) angle turns a little faster than the Poincaré return time
/// (≈ 6.07): the occasional small loop near the centre counts as a turn.
#[test]
fn rossler_orbit_time_matches_the_literature() {
    let c = &prepare().rossler;
    assert!((5.7..6.2).contains(&c.orbit_time), "{}", c.orbit_time);
}

#[test]
#[ignore]
fn diag_calibrations() {
    let cal = prepare();
    for (n, c) in [
        ("lorenz", &cal.lorenz),
        ("rossler", &cal.rossler),
        ("chua", &cal.chua),
    ] {
        println!(
            "{n}: T {:.3} omega {:.3} backward {:.3}",
            c.orbit_time, c.omega, c.backward
        );
    }
}

#[test]
fn skew_zero_is_the_plugin_waveform_bit_for_bit() {
    for w in 0..6 {
        for i in 0..5000 {
            let phase = i as f64 * 0.003_7 - 3.0;
            let dt = 0.004;
            assert_eq!(
                skewed_sample(w, phase, dt, 0.0).to_bits(),
                waveform_sample(w, phase, dt).to_bits()
            );
        }
    }
}

#[test]
fn skew_brings_the_sine_peak_early_with_a_long_tail() {
    let peak_at = |m: f64| {
        (0..1000)
            .map(|i| {
                (
                    i,
                    skewed_sample(basic::WAVE_SINE, i as f64 / 1000.0, 0.001, m),
                )
            })
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap()
            .0
    };
    assert_eq!(peak_at(0.0), 250);
    assert!(peak_at(0.5) < 150 && peak_at(1.0) < peak_at(0.5));
}

#[test]
fn a_skewed_block_keeps_no_dc() {
    for m in [0.3, 0.7, 1.0] {
        let n = 4800;
        let dc: f64 = (0..n)
            .map(|i| {
                skewed_sample(basic::WAVE_BLOCK, i as f64 / n as f64, 1.0 / n as f64, m) as f64
            })
            .sum::<f64>()
            / n as f64;
        assert!(dc.abs() < 0.01, "m {m}: dc {dc}");
    }
}

/// Calibration is `prepare`'s alone: making, starting and running every
/// kind afterwards never calibrates (on the audio thread, that was a
/// 15-22 ms block at the first Duffing note).
#[test]
fn only_prepare_calibrates() {
    use std::sync::atomic::Ordering;
    let cal = prepare();
    assert_eq!(CALIBRATIONS_RUN.load(Ordering::Relaxed), 7);
    for kind in Kind::ALL {
        let mut osc = AnyChaos::new(kind, FS, 4, cal);
        for _ in 0..1000 {
            osc.next();
        }
        let mut more = [AnyChaos::unstarted(kind, FS, cal); 3];
        reset_all(more.iter_mut().zip(5..));
        for o in &mut more {
            o.next();
        }
    }
    prepare();
    assert_eq!(CALIBRATIONS_RUN.load(Ordering::Relaxed), 7);
}

/// `reset_all` is `reset` one by one, bit for bit, also across more than
/// one batch of side-by-side Duffings and with other kinds between them.
#[test]
fn reset_all_matches_reset_one_by_one() {
    let cal = prepare();
    let kinds: Vec<Kind> = (0..23)
        .map(|i| {
            if i % 3 == 2 {
                Kind::ALL[i % 7]
            } else {
                Kind::Duffing
            }
        })
        .collect();
    let mut together: Vec<AnyChaos> = kinds
        .iter()
        .map(|&k| AnyChaos::unstarted(k, FS, cal))
        .collect();
    let seeds = 100u64..;
    reset_all(together.iter_mut().zip(seeds.clone()));
    for ((osc, &kind), seed) in together.iter_mut().zip(&kinds).zip(seeds) {
        let mut alone = AnyChaos::new(kind, FS, seed, cal);
        for f0 in [110.0, 880.0] {
            osc.set_note(f0);
            alone.set_note(f0);
            for _ in 0..2000 {
                let (a, b) = (osc.next(), alone.next());
                assert_eq!(
                    (a.0.to_bits(), a.1.to_bits()),
                    (b.0.to_bits(), b.1.to_bits()),
                    "{kind:?} seed {seed}"
                );
            }
        }
    }
}
