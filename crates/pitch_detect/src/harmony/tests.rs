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
fn a_chord_reads_as_its_root_and_kind_and_an_unknown_one_as_unclear() {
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
        (&[60.0, 64.0, 67.0, 71.0], vec![Reading::Unclear]),
        (&[53.0, 57.0, 60.0, 64.0], vec![Reading::Unclear]),
        (&[60.0, 65.0, 67.0], vec![Reading::Unclear]),
    ];
    for rate in RATES {
        for (notes, expected) in &cases {
            let mono = strikes(PLUCK, rate, &[(0.0, 1.0, notes)]);
            assert_eq!(readings(&mono, rate), *expected, "{notes:?} {rate}");
        }
        // B diminished is G7 without its root.
        let diminished = strikes((&[1.0], 3.0), rate, &[(0.0, 1.0, &[59.0, 62.0, 65.0])]);
        assert_eq!(readings(&diminished, rate), [Reading::Unclear], "{rate}");
    }
    // A fifth 10 dB under its root is an overtone, not the second note of a power chord.
    let root = strikes((&[1.0], 0.0), SR, &[(0.0, 1.0, &[60.0])]);
    let fifth = strikes((&[0.32], 0.0), SR, &[(0.0, 1.0, &[67.0])]);
    let mono: Vec<f32> = root.iter().zip(fifth).map(|(a, b)| a + b).collect();
    let unclear = Some((Reading::Unclear, 0.0));
    assert_eq!(Spectra::new(SR).chord(&mono, 0.0), unclear);
    let saw: Vec<f32> = (1..=20).map(|h| 1.0 / h as f32).collect();
    let (saw, sine): (Timbre, Timbre) = ((&saw, 0.0), (&[1.0], 0.0));
    let cases: [(Timbre, f32, &[f32]); 5] = [
        // In so short an FFT the lowest note leaks into the band an octave below, the period.
        (PLUCK, 0.15, &[36.0, 43.0]),
        (PLUCK, 0.15, &[40.0, 47.0]),
        // Low fifths whose overtones, or leakage, from D3 up look like G power.
        (SOFT_PAD, 0.25, &[36.0, 43.0]),
        (sine, 0.25, &[48.0, 55.0]),
        // One note, too low to check: its overtones look like C7.
        (saw, 0.25, &[24.0]),
    ];
    for (timbre, secs, low) in cases {
        let mono = strikes(timbre, SR, &[(0.0, secs, low)]);
        assert_eq!(readings(&mono, SR), [Reading::Unclear], "{low:?}");
    }
}

#[test]
fn a_low_sine_does_not_shift_the_tuning_by_half_a_semitone() {
    for secs in [0.15, 1.0] {
        let mono = strikes((&[1.0], 0.0), SR, &[(0.0, secs, &[49.0])]);
        assert_eq!(readings(&mono, SR), [Reading::Note(49)], "{secs} s");
    }
}

#[test]
fn a_bass_under_a_chord_is_named_with_it_and_a_lone_low_note_stays_a_note() {
    let saw: Vec<f32> = (1..=12).map(|h| 1.0 / h as f32).collect();
    let hollow: Vec<f32> = (1..=12).map(|h| (h % 2) as f32 / h as f32).collect();
    let weak_fundamental: Timbre = (&[0.02, 1.0, 0.6, 0.5, 0.4, 0.2], 0.5);
    let (saw, hollow, sine): (Timbre, Timbre, Timbre) =
        ((&saw, 0.0), (&hollow, 0.0), (&[1.0], 0.0));
    let over = |bass| {
        let (root, kind) = (0, Major);
        [Reading::Chord { root, kind, bass }]
    };
    let c_major: &[f32] = &[60.0, 64.0, 67.0];
    for timbre in [SOFT_PAD, saw, PLUCK, weak_fundamental, sine, hollow] {
        let read = |notes: &[f32]| readings(&strikes(timbre, SR, &[(0.0, 1.0, notes)]), SR);
        assert_eq!(read(&[36.0]), [Reading::Note(36)], "{timbre:?}");
        for low_c in [36.0, 24.0] {
            let read = read(&[low_c, 60.0, 64.0, 67.0]);
            assert_eq!(read, over(Some(0)), "{low_c} {timbre:?}");
        }
        assert_eq!(read(c_major), over(None), "{timbre:?}");
    }
    let over_a = strikes(PLUCK, SR, &[(0.0, 1.0, &[45.0, 60.0, 64.0, 67.0])]);
    assert_eq!(readings(&over_a, SR), over(Some(9)));
    // Partials 4 to 6 of a sung or brassy note are a major chord too.
    let wide: &[f32] = &[0.5, 0.3, 0.3, 0.6, 1.0, 1.0, 0.7, 0.3, 0.15, 0.1];
    let narrow: &[f32] = &[0.5, 0.3, 0.25, 0.4, 1.0, 1.0, 0.35, 0.15, 0.1];
    for (formant, note) in [(wide, 36.0), (narrow, 36.0), (narrow, 48.0)] {
        let mono = strikes((formant, 0.0), SR, &[(0.0, 1.0, &[note])]);
        assert_eq!(readings(&mono, SR), [Reading::Unclear], "{note}");
    }
    // A bass that moves under one held chord is not that chord's bass.
    let moving: &[(f32, f32, &[f32])] = &[
        (0.0, 4.0, c_major),
        (0.0, 2.5, &[36.0]),
        (2.5, 1.5, &[45.0]),
    ];
    assert_eq!(readings(&strikes(SOFT_PAD, SR, moving), SR), over(None));
    // A kick is no bass note: 60 Hz falling to 30 over 80 ms.
    let mut kicked = strikes(PLUCK, SR, &[(0.0, 1.0, c_major)]);
    let len = 0.08 * SR as f32;
    for (i, x) in kicked.iter_mut().take(len as usize).enumerate() {
        let done = i as f32 / len;
        let turns = 0.08 * (60.0 * done - 15.0 * done * done);
        *x += 0.4 * (1.0 - done) * (std::f32::consts::TAU * turns).sin();
    }
    assert_eq!(readings(&kicked, SR), over(None));
}

#[test]
fn the_sounding_time_counts_every_tone_of_a_chord() {
    let area = |from: f64, to: f64, reading| Area {
        from,
        to,
        reading,
        certainty: 1.0,
    };
    let am = chord(9, Minor).remove(0);
    let secs = sounding_time(&[
        area(0.0, 1.0, am),
        area(1.0, 1.5, Reading::Note(45)),
        area(1.5, 2.0, Reading::Unclear),
    ]);
    let expected = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.5, 0.0, 0.0];
    assert_eq!(secs, expected);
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
