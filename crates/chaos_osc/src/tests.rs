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

/// Up to 1760 Hz, where the flows need several steps per sample and the
/// lag feedback carries more of the pitch.
#[test]
fn every_generator_is_tuned_at_freedom_zero() {
    let mut report = String::new();
    let mut failed = false;
    for kind in Kind::ALL {
        for f0 in [110.0, 440.0, 1760.0] {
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
    let orbit_time = std::f64::consts::TAU / c.omega.abs();
    assert!((5.7..6.2).contains(&orbit_time), "{orbit_time}");
}

#[test]
#[ignore]
fn diag_calibrations() {
    let cal = prepare();
    for (n, c) in [("lorenz", &cal.lorenz), ("rossler", &cal.rossler)] {
        let orbit_time = std::f64::consts::TAU / c.omega.abs();
        println!("{n}: T {orbit_time:.3} omega {:.3}", c.omega);
    }
}

#[test]
fn skew_zero_is_the_plugin_waveform_bit_for_bit() {
    for w in crate::waveform::basic_waves() {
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
                    skewed_sample(basic::BasicWave::Sine, i as f64 / 1000.0, 0.001, m),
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
                skewed_sample(
                    basic::BasicWave::Block,
                    i as f64 / n as f64,
                    1.0 / n as f64,
                    m,
                ) as f64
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
    assert_eq!(CALIBRATIONS_RUN.load(Ordering::Relaxed), 5);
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
    assert_eq!(CALIBRATIONS_RUN.load(Ordering::Relaxed), 5);
}

/// A note starts on the attractor, so it is tuned from its first cycles:
/// the pitch read over a note's first three cycles is as close to the note
/// as over three cycles half a second in, across 64 notes (seeds) at two
/// pitches. Three cycles' read wanders by itself (a chaotic orbit's shape
/// changes from cycle to cycle, which moves a one-period autocorrelation's
/// peak by 5-10 cents RMS), so the opening is held to the later windows'
/// spread, not a fixed figure: no bias, and an RMS within a quarter of
/// theirs (measured: Duffing 5.1 against 6.0 cents, Lorenz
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

/// How periodic `kind` is at freedom `m`: the autocorrelation at exactly
/// 128 note periods' lag (a wandering phase reads as less periodic), after
/// half a second, averaged over four seeds.
fn periodicity(kind: Kind, m: f64) -> f64 {
    let f0 = 240.0;
    let lag = (128.0 * FS / f0) as usize;
    (0..4)
        .map(|seed| {
            let out = render(kind, f0, m, seed, 3.0);
            let v: Vec<f64> = out[FS as usize / 2..]
                .iter()
                .map(|&(l, r)| 0.5 * (l + r) as f64)
                .collect();
            let n = v.len() - lag;
            let dot = |a: usize, b: usize| (0..n).map(|i| v[a + i] * v[b + i]).sum::<f64>();
            dot(0, lag) / (dot(0, 0) * dot(lag, lag)).sqrt()
        })
        .sum::<f64>()
        / 4.0
}

/// Freedom 1 really frees every generator: half a second on, its wave
/// lines up with itself 128 periods later clearly less than at 0 (the
/// flows' phase wanders, the maps replace every breakpoint every cycle,
/// Duffing turns chaotic). Measured: about 0.9 at 0 for all, at 1 about 0
/// for all but Duffing (0.67) and Rössler (0.66), whose free phase barely
/// diffuses: it is the most phase-coherent of the flows, and its plane is
/// also its raw output, so Freedom only frees its speed.
#[test]
fn freedom_one_frees_every_generator() {
    let mut report = String::new();
    let mut failed = false;
    for kind in Kind::ALL {
        let (tuned, free) = (periodicity(kind, 0.0), periodicity(kind, 1.0));
        report += &format!("{kind:?}: 128-period correlation {tuned:.2} at 0, {free:.2} at 1\n");
        failed |= free > tuned - 0.15;
    }
    println!("{report}");
    assert!(!failed, "{report}");
}

/// A non-finite Freedom is ignored: the generator plays on as if it had
/// never been sent, bit for bit, and never latches NaN; made with one, it
/// starts at 0.
#[test]
fn a_non_finite_freedom_is_ignored() {
    for kind in Kind::ALL {
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let first = |freedom: f64| {
                let mut osc = AnyChaos::new(kind, FS, freedom, 2, prepare());
                (0..480).map(|_| osc.next()).collect::<Vec<_>>()
            };
            assert_eq!(first(bad), first(0.0), "{kind:?} made at {bad}");
            let mut plain = AnyChaos::new(kind, FS, 0.4, 2, prepare());
            let mut sent = AnyChaos::new(kind, FS, 0.4, 2, prepare());
            plain.set_note(330.0);
            sent.set_note(330.0);
            for i in 0..9_600 {
                if i % 1000 == 500 {
                    sent.set_freedom(bad);
                }
                let (a, b) = (plain.next(), sent.next());
                assert_eq!(a, b, "{kind:?} {bad} at {i}");
                assert!(b.0.is_finite() && b.1.is_finite());
            }
        }
    }
}

/// The largest sample-to-sample step of `out`, either channel.
fn largest_step(out: &[(f32, f32)]) -> f32 {
    out.windows(2)
        .map(|w| (w[1].0 - w[0].0).abs().max((w[1].1 - w[0].1).abs()))
        .fold(0.0, f32::max)
}

/// An escape (the state thrown far off its attractor) reseeds from a
/// stored start and crossfades into it: no step across it larger than the
/// wave's own steps, and the generator plays on, finite and at level.
#[test]
fn an_escape_reseeds_without_a_click() {
    for kind in [Kind::Lorenz, Kind::Rossler, Kind::Duffing] {
        for m in [0.0, 1.0] {
            let mut osc = AnyChaos::new(kind, FS, m, 6, prepare());
            osc.set_note(220.0);
            let before: Vec<(f32, f32)> = (0..24_000).map(|_| osc.next()).collect();
            osc.throw_off_the_attractor();
            let after: Vec<(f32, f32)> = (0..24_000).map(|_| osc.next()).collect();
            let steady = largest_step(&before[4_800..]);
            let across = largest_step(&[&before[23_990..], &after[..200]].concat());
            assert!(
                across <= 1.5 * steady,
                "{kind:?} at {m}: {across} across the escape, {steady} steady"
            );
            assert!(after.iter().all(|(l, r)| l.is_finite() && r.is_finite()));
            let rms = (after[12_000..]
                .iter()
                .map(|&(l, r)| (l * l + r * r) as f64 * 0.5)
                .sum::<f64>()
                / 12_000.0)
                .sqrt();
            assert!(rms > 0.1, "{kind:?} at {m}: rms {rms} after the escape");
        }
    }
}

/// A flow keeps no more lag than its feedback could still work off,
/// 2π·(1 − m), and none when running free, so a jump from Freedom 1 (or
/// near it) back to 0 never makes up a cycle's worth at once.
#[test]
fn a_flow_keeps_no_lag_it_cannot_work_off() {
    for kind in [Kind::Lorenz, Kind::Rossler] {
        for f0 in [110.0, 1760.0] {
            for m in [0.5, 0.9, 0.99, 1.0] {
                let mut osc = AnyChaos::new(kind, FS, m, 1, prepare());
                osc.set_note(f0);
                let keep = std::f64::consts::TAU * (1.0 - m);
                for _ in 0..48_000 {
                    osc.next();
                    assert!(osc.lag().abs() <= keep, "{kind:?} {f0} Hz at {m}");
                }
            }
        }
    }
}

/// Each channel's K-weighted level (dB) and the mono sum's level against
/// the stereo energy (dB; 0 when L and R are uncorrelated, +3 when they
/// are one signal, -inf when they cancel), over four notes, seconds
/// 0.5..2.5 of each.
fn balance(kind: Kind, f0: f64, m: f64) -> (f64, f64, f64, [f64; 2]) {
    let k = loudness::KWeighting::new(FS);
    let (mut el, mut er, mut es) = (0.0, 0.0, 0.0);
    let (mut d2, mut x2) = ([0.0f64; 2], [0.0f64; 2]);
    for seed in 1..=4 {
        let out = render(kind, f0, m, seed, 2.5);
        let l: Vec<f32> = out.iter().map(|s| s.0).collect();
        let r: Vec<f32> = out.iter().map(|s| s.1).collect();
        let (kl, kr) = (k.filter(&l), k.filter(&r));
        for i in (FS * 0.5) as usize..out.len() {
            el += kl[i] * kl[i];
            er += kr[i] * kr[i];
            es += (kl[i] + kr[i]) * (kl[i] + kr[i]);
            for (c, x) in [&l, &r].into_iter().enumerate() {
                let d = (x[i] - x[i - 1]) as f64;
                d2[c] += d * d;
                x2[c] += x[i] as f64 * x[i] as f64;
            }
        }
    }
    let db = |e: f64| 10.0 * e.log10();
    // Each channel's RMS frequency, a brightness: fs/2π times the RMS
    // slope over the RMS level.
    let bright = [0, 1].map(|c| FS / std::f64::consts::TAU * (d2[c] / x2[c]).sqrt());
    (db(el), db(er), db(es) - db(el + er), bright)
}

/// Every generator sits in the middle: K-weighted L and R within 0.5 dB
/// at A2 and A4, tuned, halfway and free, and the mono sum within 3 dB of
/// the stereo energy. Duffing, whose ẋ was much brighter than its x (245
/// against 144 Hz at A2), has both channels equally bright too.
#[test]
fn every_generator_sits_in_the_middle() {
    let mut report = String::new();
    let mut failed = false;
    for kind in Kind::ALL {
        for f0 in [110.0, 440.0] {
            for m in [0.0, 0.5, 1.0] {
                let (l, r, mono, bright) = balance(kind, f0, m);
                let uneven = kind == Kind::Duffing && (bright[0] / bright[1] - 1.0).abs() > 0.03;
                let bad = (l - r).abs() > 0.5 || mono.abs() > 3.0 || uneven;
                failed |= bad;
                report += &format!(
                    "{:<9} {f0:>4} Hz m {m}: L-R {:+.2} dB, mono {:+.2} dB, \
                     brightness L {:.0} R {:.0} Hz{}\n",
                    kind.name(),
                    l - r,
                    mono,
                    bright[0],
                    bright[1],
                    if bad { "  <--" } else { "" }
                );
            }
        }
    }
    println!("{report}");
    assert!(!failed, "{report}");
}
