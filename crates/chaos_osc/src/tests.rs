use super::*;
use crate::analysis::{cents, measure_period};
use crate::basic::{skewed_sample, waveform_sample};

const FS: f64 = 48_000.0;

fn render(kind: Kind, f0: f64, m: f64, seed: u64, secs: f64) -> Vec<(f32, f32)> {
    let mut osc = AnyChaos::new(kind, FS, m, seed, prepare());
    assert_eq!(osc.kind(), kind);
    osc.set_note(f0);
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

/// Calibration is `prepare`'s alone: making, starting, restarting and
/// running every kind afterwards never calibrates (on the audio thread,
/// that was a 15-22 ms block at the first Duffing note).
#[test]
fn only_prepare_calibrates() {
    use std::sync::atomic::Ordering;
    let cal = prepare();
    assert_eq!(CALIBRATIONS_RUN.load(Ordering::Relaxed), 7);
    for kind in Kind::ALL {
        for m in [0.0, 0.6, 1.0] {
            let mut osc = AnyChaos::new(kind, FS, m, 4, cal);
            for seed in 5..8 {
                for _ in 0..300 {
                    osc.next();
                }
                osc.reset(seed);
            }
        }
    }
    prepare();
    assert_eq!(CALIBRATIONS_RUN.load(Ordering::Relaxed), 7);
}

/// A note starts on the attractor, so it is tuned from its first cycles:
/// the pitch read over a note's first three cycles is as close to the note
/// as over three cycles half a second in, across 64 notes (seeds) at two
/// pitches. Three cycles' read wanders by itself (a chaotic orbit's shape
/// changes from cycle to cycle, which moves a one-period autocorrelation's
/// peak by 5-10 cents RMS), so the opening is held to the later windows'
/// spread, not a fixed figure: no bias, and an RMS within a quarter of
/// theirs (measured: Duffing 5.1 against 6.0 cents, Chua 9.0/9.3, Lorenz
/// 10.5/10.1, 512 notes at 110 Hz; the per-note settle this replaced read
/// 26.6 against 4.4 for Duffing). The long-run pitch is
/// `every_generator_is_tuned_at_freedom_zero`'s.
#[test]
fn every_generator_is_tuned_from_its_first_cycles() {
    let mut report = String::new();
    let mut failed = false;
    for kind in Kind::ALL {
        for f0 in [110.0, 440.0] {
            let window = (3.0 * FS / f0) as usize;
            let (mut opening, mut later) = (Vec::new(), Vec::new());
            for seed in 0..64 {
                let out = render(kind, f0, 0.0, seed, 0.5 + 3.0 / f0);
                let mono: Vec<f32> = out.iter().map(|&(l, r)| 0.5 * (l + r)).collect();
                for (reads, from) in [(&mut opening, 0), (&mut later, mono.len() - window)] {
                    let (period, _) = measure_period(&mono[from..from + window], FS / f0, 1);
                    reads.push(cents(FS / period, f0));
                }
            }
            let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
            let rms = |v: &[f64]| (v.iter().map(|c| c * c).sum::<f64>() / v.len() as f64).sqrt();
            let (bias, spread) = (mean(&opening), rms(&opening));
            let (later_bias, later_spread) = (mean(&later), rms(&later));
            report += &format!(
                "{kind:?} {f0} Hz: opening {bias:+.1} cents, RMS {spread:.1} \
                 (later {later_bias:+.1}, RMS {later_spread:.1})\n"
            );
            // A bias beyond three standard errors of the mean would be the
            // start's, not the read's.
            let standard_error = spread / (opening.len() as f64).sqrt();
            failed |= bias.abs() > later_bias.abs() + 3.0 * standard_error + 0.5;
            failed |= spread > 1.25 * later_spread + 1.0;
        }
    }
    println!("{report}");
    assert!(!failed, "{report}");
}

/// Seeds start notes at different stored points: 64 seeds give 64
/// different openings for every generator, and one seed always the same.
#[test]
fn seeds_start_notes_at_different_points() {
    for kind in Kind::ALL {
        for m in [0.0, 1.0] {
            // The first millisecond, both channels (a single sample can sit
            // on the soft clip's flat top for several seeds).
            let mut openings: Vec<Vec<(u32, u32)>> = (0..64)
                .map(|seed| {
                    let out = render(kind, 220.0, m, seed, 0.001);
                    out.iter()
                        .map(|(l, r)| (l.to_bits(), r.to_bits()))
                        .collect()
                })
                .collect();
            assert_eq!(
                render(kind, 220.0, m, 3, 0.01),
                render(kind, 220.0, m, 3, 0.01)
            );
            openings.sort();
            openings.dedup();
            assert_eq!(openings.len(), 64, "{kind:?} at freedom {m}");
        }
    }
}
