//! A measurement phrase for cost/audibility trade-offs (physics review
//! 2026-10-05): what a change saves on a busy passage, and how loud the
//! difference it makes is (A-weighted, `common::difference_dba`) against
//! the same phrase rendered by another build.
//!
//! `SLIMPHONIC_PHRASE_OUT=<prefix> cargo test --release --test phrase --
//! --ignored --nocapture` writes each phrase's output to
//! `<prefix>_<name>.f32` (raw little-endian f32); with
//! `SLIMPHONIC_PHRASE_REF=<prefix>` it also compares with the files a
//! reference build wrote there.

mod common;

use std::time::Instant;

use physmod_core::instrument::Instrument;
use physmod_core::params;

const FS: f64 = 48_000.0;

/// A phrase event: the sample it lands on and what it does.
type Event = (usize, Box<dyn Fn(&mut Instrument)>);

/// The phrase: the pedal down, an eight-note arpeggio up two octaves from
/// C3 (each key held 0.2 s, one every 0.25 s, at v80 to v120), a C major
/// chord (v110) at 2.5 s released at 3.5 s, the pedal up at 4 s, then a
/// last staccato chord at 5 s (held 0.15 s), rendered to 8 s. Busy with
/// released, undamped voices (what retirement prices) and with the
/// background strings ringing.
fn phrase(set: &[(u32, f64)]) -> (Vec<f32>, f64, f64) {
    let render = || {
        let mut inst = Instrument::new();
        inst.set_budget_ns_at_48k(1e9);
        inst.set_param_now(params::MECHANICS, 0.0);
        for &(id, v) in set {
            inst.set_param_now(id, v);
        }
        inst.activate(FS, 256);
        let arpeggio = [48u8, 52, 55, 60, 64, 67, 72, 76];
        let mut events: Vec<Event> = Vec::new();
        events.push((0, Box::new(|i: &mut Instrument| i.sustain_pedal(true, 0))));
        for (n, &k) in arpeggio.iter().enumerate() {
            let at = (n as f64 * 0.25 * FS) as usize;
            let v = (80.0 + 40.0 * n as f64 / 7.0) / 127.0;
            events.push((at, Box::new(move |i: &mut Instrument| i.note_on(k, v, 0))));
            events.push((
                at + (0.2 * FS) as usize,
                Box::new(move |i: &mut Instrument| i.note_off(k, 0)),
            ));
        }
        for (start, len, keys) in [
            (2.5, 1.0, &[48u8, 55, 60, 64][..]),
            (5.0, 0.15, &[50u8, 57, 62, 65][..]),
        ] {
            for &k in keys {
                events.push((
                    (start * FS) as usize,
                    Box::new(move |i: &mut Instrument| i.note_on(k, 110.0 / 127.0, 0)),
                ));
                events.push((
                    ((start + len) * FS) as usize,
                    Box::new(move |i: &mut Instrument| i.note_off(k, 0)),
                ));
            }
        }
        events.push((
            (4.0 * FS) as usize,
            Box::new(|i: &mut Instrument| i.sustain_pedal(false, 0)),
        ));
        events.sort_by_key(|e| e.0);
        let n = (8.0 * FS) as usize;
        let (mut out, mut voices) = (vec![0.0f32; n], 0usize);
        let mut r = vec![0.0f32; 256];
        let mut next = 0;
        let start = Instant::now();
        for (b, block) in out.chunks_mut(256).enumerate() {
            while next < events.len() && events[next].0 < (b + 1) * 256 {
                (events[next].1)(&mut inst);
                next += 1;
            }
            inst.process(block, &mut r);
            voices += inst.readouts().voices;
        }
        let ns = start.elapsed().as_nanos() as f64 / n as f64;
        (out, ns, voices as f64 / (n / 256) as f64)
    };
    // The fastest of three (the clock wanders).
    let mut best = render();
    for _ in 0..2 {
        let next = render();
        assert_eq!(next.0, best.0, "the phrase must be reproducible");
        if next.1 < best.1 {
            best = next;
        }
    }
    best
}

#[test]
#[ignore]
fn diag_review_phrase() {
    let out = std::env::var("SLIMPHONIC_PHRASE_OUT").ok();
    let reference = std::env::var("SLIMPHONIC_PHRASE_REF").ok();
    let cases: [(&str, &[(u32, f64)]); 3] = [
        ("eco", &[]),
        (
            "high_wide",
            &[(params::QUALITY, 1.0), (params::BG_RANGE, 2.0)],
        ),
        (
            "upright_high_wide",
            &[
                (params::QUALITY, 1.0),
                (params::BG_RANGE, 2.0),
                (params::SHAPE, 0.0),
                (params::EXCITER, 2.0),
            ],
        ),
    ];
    for (name, set) in cases {
        let (y, ns, voices) = phrase(set);
        let mut line =
            format!("{name:<18}: {ns:6.0} ns/sample, {voices:5.2} voices sounding on average");
        if let Some(prefix) = &out {
            let bytes: Vec<u8> = y.iter().flat_map(|v| v.to_le_bytes()).collect();
            std::fs::write(format!("{prefix}_{name}.f32"), bytes).unwrap();
        }
        if let Some(prefix) = &reference {
            if let Ok(bytes) = std::fs::read(format!("{prefix}_{name}.f32")) {
                let r: Vec<f32> = bytes
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|c| f32::from_le_bytes(*c))
                    .collect();
                let (all, worst) = common::difference_dba(&r, &y);
                line += &format!(
                    " | vs reference {all:+.1} dBA, worst frame {worst:+.1} at {:.2} s",
                    common::worst_difference_s(&r, &y)
                );
            }
        }
        println!("{line}");
    }
}
