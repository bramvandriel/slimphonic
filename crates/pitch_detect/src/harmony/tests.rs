use super::Kind::*;
use super::*;

const SR: u32 = 48_000;

/// A plucked note's partials.
const PLUCK: [f32; 6] = [1.0, 0.7, 0.5, 0.35, 0.25, 0.15];

/// A sample of decaying notes struck together: each strike a start and a length in seconds and
/// its MIDI notes (fractions are cents).
fn strikes(partials: &[f32], strikes: &[(f32, f32, &[f32])]) -> Vec<f32> {
    let mut out = Vec::new();
    for &(at, secs, notes) in strikes {
        let from = (at * SR as f32) as usize;
        let len = (secs * SR as f32) as usize;
        out.resize(out.len().max(from + len), 0.0);
        for (i, x) in out[from..from + len].iter_mut().enumerate() {
            let t = i as f32 / SR as f32;
            let level = 0.1 * (-3.0 * t).exp() * (t / 0.005).min((secs - t) / 0.01).min(1.0);
            for note in notes {
                let turns = 440.0 * ((note - 69.0) / 12.0).exp2() * t;
                for (k, amp) in (1..).zip(partials) {
                    *x += level * amp * (std::f32::consts::TAU * (turns * k as f32).fract()).sin();
                }
            }
        }
    }
    out
}

fn readings(mono: &[f32]) -> Vec<Reading> {
    let areas = analyse(mono, SR);
    areas.into_iter().map(|area| area.reading).collect()
}

fn chord(root: u8, kind: Kind) -> Vec<Reading> {
    let bass = None;
    vec![Reading::Chord { root, kind, bass }]
}

fn noise() -> Vec<f32> {
    let mut s = 12_345u32;
    let mut next = || {
        s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (s >> 8) as f32 / (1u32 << 23) as f32 - 1.0
    };
    (0..2 * SR).map(|_| next()).collect()
}

#[test]
fn a_single_note_reads_as_that_note_from_c1_to_b6() {
    for note in [24u8, 40, 57, 72, 95] {
        let mono = strikes(&PLUCK, &[(0.0, 1.0, &[note as f32])]);
        assert_eq!(readings(&mono), [Reading::Note(note)], "{note}");
    }
}

#[test]
fn a_chord_reads_as_its_root_and_kind_and_an_unknown_one_as_nothing() {
    let cases: [(&[f32], Vec<Reading>); 13] = [
        (&[60.0, 64.0, 67.0], chord(0, Major)),
        (&[54.0, 58.0, 61.0], chord(6, Major)),
        (&[64.0, 67.0, 72.0], chord(0, Major)),
        // Its notes are the second to fifth partials of a C2 nobody plays.
        (&[48.0, 55.0, 60.0, 64.0], chord(0, Major)),
        (&[57.0, 60.0, 64.0], chord(9, Minor)),
        (&[63.0, 66.0, 70.0], chord(3, Minor)),
        (&[55.0, 62.0], chord(7, Power)),
        (&[60.0, 67.0, 72.0], chord(0, Power)),
        (&[55.0, 59.0, 62.0, 65.0], chord(7, Dominant7)),
        (&[52.0, 56.0, 59.0, 62.0], chord(4, Dominant7)),
        // C major 7 and F major 7 hold two triads each.
        (&[60.0, 64.0, 67.0, 71.0], vec![]),
        (&[53.0, 57.0, 60.0, 64.0], vec![]),
        (&[60.0, 65.0, 67.0], vec![]),
    ];
    for (notes, expected) in cases {
        let mono = strikes(&PLUCK, &[(0.0, 1.0, notes)]);
        assert_eq!(readings(&mono), expected, "{notes:?}");
    }
    // B diminished is G7 without its root.
    let diminished = strikes(&[1.0], &[(0.0, 1.0, &[59.0, 62.0, 65.0])]);
    assert_eq!(readings(&diminished), []);
}

#[test]
fn a_sample_off_pitch_reads_the_same_names() {
    // Am with its third 16 cents wide (a pure one), then a C5 as much sharper than the rest.
    for cents in [0.0, 30.0, -30.0, 40.0] {
        let at = |note: f32| note + cents / 100.0;
        let am: &[f32] = &[at(57.0), at(60.16), at(64.0)];
        let mono = strikes(&PLUCK, &[(0.0, 1.0, am), (1.0, 0.5, &[at(72.16)])]);
        let expected = [chord(9, Minor), vec![Reading::Note(72)]].concat();
        assert_eq!(readings(&mono), expected, "{cents} cents");
    }
}

#[test]
fn a_chord_change_cuts_a_repeat_does_not_and_silence_ends_a_note() {
    let (c, am): (&[f32], &[f32]) = (&[60.0, 64.0, 67.0], &[57.0, 60.0, 64.0]);
    let spans = |mono: &[f32]| -> Vec<(f32, f32)> {
        let secs = |frame: usize| frame as f32 / SR as f32;
        let areas = analyse(mono, SR);
        areas.iter().map(|a| (secs(a.from), secs(a.to))).collect()
    };
    let (a, e): (&[f32], &[f32]) = (&[57.0], &[64.0]);
    for (struck, expected) in [
        (
            [(0.0, 1.0, c), (1.0, 1.0, am)],
            vec![(0.0, 1.0), (1.0, 2.0)],
        ),
        ([(0.0, 1.0, c), (1.0, 1.0, c)], vec![(0.0, 2.0)]),
        ([(0.0, 0.3, a), (1.0, 0.5, e)], vec![(0.0, 0.3), (1.0, 1.5)]),
    ] {
        let found = spans(&strikes(&PLUCK, &struck));
        assert_eq!(found.len(), expected.len(), "{found:?}");
        for (found, expected) in found.iter().zip(expected) {
            let (from, to): (f32, f32) = (found.0 - expected.0, found.1 - expected.1);
            assert!(from.abs().max(to.abs()) < 0.05, "{found:?} {expected:?}");
        }
    }
}

#[test]
fn noise_and_clicks_give_no_areas() {
    let clicks: Vec<f32> = (0..2 * SR)
        .map(|i| if i % 12_000 == 0 { 1.0 } else { 0.0 })
        .collect();
    for (name, mono) in [("noise", noise()), ("clicks", clicks), ("nothing", vec![])] {
        assert_eq!(analyse(&mono, SR), [], "{name}");
    }
}
