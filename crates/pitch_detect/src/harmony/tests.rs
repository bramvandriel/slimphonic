use super::Kind::*;
use super::*;

const SR: u32 = 48_000;
const RATES: [u32; 3] = [44_100, SR, 96_000];

/// A note's partials and how fast it decays (per second).
type Timbre<'a> = (&'a [f32], f32);
const PLUCK: Timbre = (&[1.0, 0.7, 0.5, 0.35, 0.25, 0.15], 3.0);
const SOFT_PAD: Timbre = (&[1.0, 0.5, 0.25, 0.12], 0.0);

/// A sample of notes struck together: each strike a start and a length in seconds and its MIDI
/// notes (fractions are cents).
fn strikes((partials, decay): Timbre, rate: u32, strikes: &[(f32, f32, &[f32])]) -> Vec<f32> {
    let mut out = Vec::new();
    for &(at, secs, notes) in strikes {
        let from = (at * rate as f32) as usize;
        let len = (secs * rate as f32) as usize;
        out.resize(out.len().max(from + len), 0.0);
        for (i, x) in out[from..from + len].iter_mut().enumerate() {
            let t = i as f32 / rate as f32;
            let level = 0.1 * (-decay * t).exp() * (t / 0.005).min((secs - t) / 0.01).min(1.0);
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

fn readings(mono: &[f32], rate: u32) -> Vec<Reading> {
    let areas = analyse(mono, rate);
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
    for rate in RATES {
        for note in [24u8, 40, 57, 72, 95] {
            let mono = strikes(PLUCK, rate, &[(0.0, 1.0, &[note as f32])]);
            assert_eq!(readings(&mono, rate), [Reading::Note(note)], "{rate}");
        }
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
    for rate in RATES {
        for (notes, expected) in &cases {
            let mono = strikes(PLUCK, rate, &[(0.0, 1.0, notes)]);
            assert_eq!(readings(&mono, rate), *expected, "{notes:?} {rate}");
        }
        // B diminished is G7 without its root.
        let diminished = strikes((&[1.0], 3.0), rate, &[(0.0, 1.0, &[59.0, 62.0, 65.0])]);
        assert_eq!(readings(&diminished, rate), [], "{rate}");
    }
    // A fifth 10 dB under its root is an overtone, not the second note of a power chord.
    let root = strikes((&[1.0], 0.0), SR, &[(0.0, 1.0, &[60.0])]);
    let fifth = strikes((&[0.32], 0.0), SR, &[(0.0, 1.0, &[67.0])]);
    let mono: Vec<f32> = root.iter().zip(fifth).map(|(a, b)| a + b).collect();
    assert_eq!(Spectra::new(SR).chord(&mono, 0.0), None);
    // In so short an FFT the lowest note leaks into the band an octave below, the chord's period.
    for low in [[36.0, 43.0], [40.0, 47.0]] {
        let mono = strikes(PLUCK, SR, &[(0.0, 0.15, &low)]);
        assert_eq!(readings(&mono, SR), [], "{low:?}");
    }
}

#[test]
fn a_sample_off_pitch_reads_the_same_names() {
    // Am with its third 16 cents wide (a pure one), then a C5 as much sharper than the rest.
    for cents in [0.0, 30.0, -30.0, 40.0] {
        let at = |note: f32| note + cents / 100.0;
        let am: &[f32] = &[at(57.0), at(60.16), at(64.0)];
        let mono = strikes(PLUCK, SR, &[(0.0, 1.0, am), (1.0, 0.5, &[at(72.16)])]);
        let expected = [chord(9, Minor), vec![Reading::Note(72)]].concat();
        assert_eq!(readings(&mono, SR), expected, "{cents} cents");
    }
}

#[test]
fn a_change_cuts_a_repeat_does_not_and_silence_ends_a_note() {
    let (c, am): (&[f32], &[f32]) = (&[60.0, 64.0, 67.0], &[57.0, 60.0, 64.0]);
    let (a, e): (&[f32], &[f32]) = (&[57.0], &[64.0]);
    let pluck = |struck: [(f32, f32, &[f32]); 2]| strikes(PLUCK, SR, &struck);
    // One chord swelling into the other around 1.7 s: no attack.
    let held = |notes| strikes(SOFT_PAD, SR, &[(0.0, 3.0, notes)]);
    let swell = held(c).into_iter().zip(held(am)).enumerate();
    let legato = swell.map(|(i, (c, am))| {
        let share = ((i as f32 / SR as f32 - 1.6) / 0.2).clamp(0.0, 1.0);
        c * (1.0 - share) + am * share
    });
    let piece = f64::from(PIECE_SECS);
    for (mono, expected, within) in [
        (
            pluck([(0.0, 1.0, c), (1.0, 1.0, am)]),
            vec![(0.0, 1.0), (1.0, 2.0)],
            0.05,
        ),
        (
            pluck([(0.0, 1.0, c), (1.0, 1.0, c)]),
            vec![(0.0, 2.0)],
            0.015,
        ),
        (
            pluck([(0.0, 0.3, a), (1.0, 0.5, e)]),
            vec![(0.0, 0.3), (1.0, 1.5)],
            0.05,
        ),
        (
            pluck([(0.0, 0.3, a), (1.0, 0.5, a)]),
            vec![(0.0, 0.3), (1.0, 1.5)],
            0.05,
        ),
        (held(c), vec![(0.0, 3.0)], 0.015),
        (legato.collect(), vec![(0.0, 1.7), (1.7, 3.0)], piece),
    ] {
        let found = analyse(&mono, SR);
        assert_eq!(found.len(), expected.len(), "{found:?}");
        for (found, expected) in found.iter().zip(expected) {
            let (from, to): (f64, f64) = (found.from - expected.0, found.to - expected.1);
            assert!(from.abs().max(to.abs()) < within, "{found:?} {expected:?}");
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
