//! `#[ignore]`d: the S1 listening files, 16-bit mono, in `~/.cache/slimphonic/live/piano-listen/S1/`
//! (`<label>-<case>.wav`, the label being the set folder's name). Not part of CI.
//!
//! `SLIMPHONIC_PIANO_SET=<set>[:<set>] cargo test --release s1_listen -- --ignored --nocapture`

use crate::decay_listen_tests::{phrases, render_phrase, render_phrase_blend, write_mono16, Ev};
use crate::s1_score_tests::{candidates, treble_chord_events};
use std::path::PathBuf;

type Events = Vec<(f64, Ev)>;

fn out_dir() -> PathBuf {
    let dir = PathBuf::from(std::env::var_os("HOME").expect("HOME"))
        .join(".cache/slimphonic/live/piano-listen/S1");
    std::fs::create_dir_all(&dir).expect("create the listening folder");
    dir
}

/// Velocities 20, 22 ... 126 on `key`, a note every 0.4 s held 0.35 s.
fn ramp(key: u8) -> (f64, Vec<(f64, Ev)>) {
    let mut events = Vec::new();
    for (i, v) in (20..=126).step_by(2).enumerate() {
        let t = 0.4 * i as f64;
        events.push((t, Ev::On(key, f64::from(v))));
        events.push((t + 0.35, Ev::Off(key)));
    }
    (0.4 * 54.0 + 1.0, events)
}

/// A held chord (C3 E3 G3 E4), pedal up, let ring 6 s.
pub(crate) fn held_chord() -> Events {
    [48u8, 52, 55, 64]
        .into_iter()
        .flat_map(|k| [(0.0, Ev::On(k, 90.0)), (6.0, Ev::Off(k))])
        .collect()
}

/// A slow crescendo on one key: 24 notes, pedal down, velocity 20 to 127 on a curve.
fn crescendo() -> Events {
    let mut events = vec![(0.0, Ev::Pedal(1.0))];
    for i in 0..24 {
        let v = 20.0 + 107.0 * (f64::from(i) / 23.0).powf(1.5);
        events.push((0.6 * f64::from(i), Ev::On(60, v)));
        events.push((0.6 * f64::from(i) + 0.5, Ev::Off(60)));
    }
    events
}

#[test]
#[ignore]
fn s1_listen_phrases() {
    let dir = out_dir();
    for (label, set) in candidates() {
        let mut cases: Vec<(String, f64, Events)> = phrases()
            .into_iter()
            .filter(|(name, _, _)| *name != "half-pedal-and-repedal")
            .map(|(name, secs, events)| (name.to_string(), secs, events))
            .collect();
        cases.push(("held-chord".into(), 9.0, held_chord()));
        for (name, key) in [("c2", 36u8), ("c4", 60), ("c6", 84)] {
            let (secs, events) = ramp(key);
            cases.push((format!("ramp-{name}"), secs, events));
        }
        cases.push(("crescendo-c4".into(), 17.0, crescendo()));
        let mut repeats = Vec::new();
        for i in 0..16 {
            repeats.push((0.6 * f64::from(i), Ev::On(60, 80.0)));
            repeats.push((0.6 * f64::from(i) + 0.5, Ev::Off(60)));
        }
        cases.push(("repeats-v80-c4".into(), 10.5, repeats));
        for (case, secs, events) in cases {
            write_mono16(
                &dir.join(format!("{label}-{case}.wav")),
                &render_phrase(&set, secs, &events),
            );
        }
        println!("wrote the phrases of {label}");
    }
}

/// The staccato treble chords of every candidate (set the codec variants as candidates).
#[test]
#[ignore]
fn s1_listen_codec() {
    let dir = out_dir();
    for (label, set) in candidates() {
        let mut events = treble_chord_events();
        // The same chords again, so the ear gets six seconds to compare.
        events.extend(treble_chord_events().into_iter().map(|(t, e)| (t + 3.0, e)));
        write_mono16(
            &dir.join(format!("codec-{label}-treble-chords.wav")),
            &render_phrase(&set, 6.5, &events),
        );
    }
}

/// The first candidate's C4 ramp with `blend_secs` 0, 0.3 and infinity.
#[test]
#[ignore]
fn s1_listen_blend() {
    let dir = out_dir();
    let Some((_, set)) = candidates().into_iter().next() else {
        return;
    };
    let (secs, events) = ramp(60);
    for (name, blend) in [("0", 0.0), ("0.3", 0.3), ("inf", f64::INFINITY)] {
        write_mono16(
            &dir.join(format!("blend{name}-c4-ramp.wav")),
            &render_phrase_blend(&set, secs, &events, blend),
        );
    }
}

/// T4: the first candidate as `before-*`, the second as `after-*` (into `piano-listen/T4/`):
/// the five S1 cases that carry the soft end, plus a middle C held 2 s at each of the soft
/// velocities, where the sustained step between v31 and v33 sat.
#[test]
#[ignore]
fn t4_listen() {
    let dir = out_dir().with_file_name("T4");
    std::fs::create_dir_all(&dir).expect("create the T4 folder");
    let sets = candidates();
    assert_eq!(sets.len(), 2, "SLIMPHONIC_PIANO_SET=<before>:<after>");
    for ((_, set), label) in sets.iter().zip(["before", "after"]) {
        let mut cases: Vec<(String, f64, Events)> = vec![
            ("held-chord".into(), 9.0, held_chord()),
            ("crescendo-c4".into(), 17.0, crescendo()),
        ];
        for (name, key) in [("c2", 36u8), ("c4", 60), ("c6", 84)] {
            let (secs, events) = ramp(key);
            cases.push((format!("ramp-{name}"), secs, events));
        }
        // v24, v26 ... v40 on C4, each held 1.8 s, 2.2 s apart.
        let held: Events = (24..=40)
            .step_by(2)
            .enumerate()
            .flat_map(|(i, v)| {
                let t = 2.2 * i as f64;
                [(t, Ev::On(60, f64::from(v))), (t + 1.8, Ev::Off(60))]
            })
            .collect();
        cases.push(("held-soft-c4".into(), 2.2 * 9.0 + 1.0, held));
        for (case, secs, events) in cases {
            write_mono16(
                &dir.join(format!("{label}-{case}.wav")),
                &render_phrase(set, secs, &events),
            );
        }
    }
}
