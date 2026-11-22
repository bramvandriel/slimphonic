//! `#[ignore]`d: the D2 listening files, the real electric set through Drive alone and through
//! the Electric preset, written as `<D2_PREFIX>-<phrase>-<file>.wav` (16-bit stereo, one gain per
//! phrase from the dry peak, so the prefixes line up). Run it once on each Drive, with
//! `D2_PREFIX=old` and `D2_PREFIX=new`; not part of CI.
//!
//! `D2_PREFIX=new cargo test --release listen_d2 -- --ignored --nocapture`

use crate::decay_listen_tests::Ev;
use crate::e6_listen_tests::{rms_db, write_in};
use crate::ep_listen_tests::{funk, load, progression, render, Knobs, DRY, ELECTRIC_PRESET};

#[test]
#[ignore]
fn listen_d2() {
    let prefix = std::env::var("D2_PREFIX").expect("D2_PREFIX=old or new");
    let dir = std::path::PathBuf::from(std::env::var_os("HOME").expect("HOME"))
        .join(".cache/slimphonic/live/piano-listen/D2");
    std::fs::create_dir_all(&dir).expect("create the listening folder");
    let set = load();
    for (name, (secs, events)) in [("slow", progression()), ("funk", funk())] {
        let dry = render(&set, DRY, secs, &events);
        let peak =
            |(l, r): &(Vec<f32>, Vec<f32>)| l.iter().chain(r).fold(0.0f32, |m, s| m.max(s.abs()));
        let gain = 0.5 / peak(&dry);
        let dry_db = rms_db(&[dry.0.as_slice(), dry.1.as_slice()].concat());
        let files = [
            ("drive-0.35", Knobs { drive: 0.35, ..DRY }),
            ("drive-1", Knobs { drive: 1.0, ..DRY }),
            ("electric-preset", ELECTRIC_PRESET),
        ];
        for (file, knobs) in files {
            let (l, r) = render(&set, knobs, secs, &events);
            let scale = |x: &[f32]| x.iter().map(|s| s * gain).collect::<Vec<f32>>();
            write_in(
                &dir,
                &format!("{prefix}-{name}-{file}.wav"),
                &scale(&l),
                &scale(&r),
                false,
            );
            println!(
                "{prefix}-{name}-{file}: {:+.2} dB re the dry rms, peak {:.2} (dry {:.2}), x{gain:.2}",
                rms_db(&[l.as_slice(), r.as_slice()].concat()) - dry_db,
                peak(&(l.clone(), r.clone())),
                peak(&dry)
            );
        }
        if prefix == "old" {
            let scale = |x: &[f32]| x.iter().map(|s| s * gain).collect::<Vec<f32>>();
            write_in(
                &dir,
                &format!("{name}-dry.wav"),
                &scale(&dry.0),
                &scale(&dry.1),
                false,
            );
        }
    }
}

/// The v100 C3-E3-G3 chord of the real electric set at Drive 0.25, 0.5 and 1: the share of the
/// output that is not the dry chord's linear part (THD plus intermodulation, as a ratio of rms),
/// the level change and the peak. Printed for the decisions file.
#[test]
#[ignore]
fn measure_d2_chord() {
    let set = load();
    let events: Vec<_> = [48u8, 52, 55]
        .into_iter()
        .map(|k| (0.0, Ev::On(k, 100.0)))
        .collect();
    let (dl, dr) = render(&set, DRY, 2.0, &events);
    let dry: Vec<f32> = dl.iter().chain(&dr).copied().collect();
    let rms =
        |x: &[f32]| (x.iter().map(|&v| f64::from(v).powi(2)).sum::<f64>() / x.len() as f64).sqrt();
    println!(
        "dry: rms {:.4} peak {:.3}",
        rms(&dry),
        dry.iter().fold(0.0f32, |m, v| m.max(v.abs()))
    );
    for drive in [0.25, 0.5, 1.0] {
        let (l, r) = render(&set, Knobs { drive, ..DRY }, 2.0, &events);
        let out: Vec<f32> = l.iter().chain(&r).copied().collect();
        let g = out
            .iter()
            .zip(&dry)
            .map(|(&a, &b)| f64::from(a) * f64::from(b))
            .sum::<f64>()
            / dry.iter().map(|&b| f64::from(b).powi(2)).sum::<f64>();
        let resid: Vec<f32> = out
            .iter()
            .zip(&dry)
            .map(|(&a, &b)| a - (g as f32) * b)
            .collect();
        println!(
            "drive {drive}: distortion {:.1} % ({:.1} dB), level {:+.2} dB, peak {:.3}",
            100.0 * rms(&resid) / rms(&out),
            20.0 * (rms(&resid) / rms(&out)).log10(),
            20.0 * (rms(&out) / rms(&dry)).log10(),
            out.iter().fold(0.0f32, |m, v| m.max(v.abs()))
        );
    }
}
