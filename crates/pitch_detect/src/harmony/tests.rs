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

fn analyse(mono: &[f32], rate: u32) -> Vec<Area> {
    super::analyse(mono, rate, &|| true).unwrap()
}

fn readings(mono: &[f32], rate: u32) -> Vec<Reading> {
    let areas = analyse(mono, rate);
    areas.into_iter().map(|area| area.reading).collect()
}

fn chord(root: u8, kind: Kind) -> Vec<Reading> {
    let bass = None;
    vec![Reading::Chord { root, kind, bass }]
}

fn noise(seed: u32, secs: f32) -> Vec<f32> {
    let mut s = seed;
    let mut next = || {
        s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (s >> 8) as f32 / (1u32 << 23) as f32 - 1.0
    };
    (0..(secs * SR as f32) as usize).map(|_| next()).collect()
}

/// Noise between 150 and 600 Hz.
fn low_noise(seed: u32, secs: f32) -> Vec<f32> {
    let [mut low, mut high] =
        [(FilterKind::LowPass, 600.0), (FilterKind::HighPass, 150.0)].map(|(kind, freq_hz)| {
            let params = FilterParams {
                kind,
                freq_hz,
                gain_db: 0.0,
                q: BUTTERWORTH_Q,
            };
            BiquadCascade::new(BiquadCoeffs::from_params(&params, SR as f32), 2)
        });
    let mono = noise(seed, secs);
    mono.iter().map(|x| high.process(low.process(*x))).collect()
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
    // The overtones of a C2 under a G2 twice as loud look like G power.
    let [c, g] = [36.0, 43.0].map(|note| strikes(saw, SR, &[(0.0, 0.5, &[note])]));
    let mono: Vec<f32> = c.iter().zip(g).map(|(c, g)| c + 2.0 * g).collect();
    assert_eq!(readings(&mono, SR), [Reading::Unclear]);
    // As loud as its fifth, the root keeps its name.
    let d_sharp = strikes(SOFT_PAD, SR, &[(0.0, 0.5, &[39.0, 46.0])]);
    assert_eq!(readings(&d_sharp, SR), chord(3, Power));
    let cases: [(Timbre, f32, &[f32]); 3] = [
        // In so short an FFT the lowest note leaks into the band an octave below, the period.
        (PLUCK, 0.15, &[36.0, 43.0]),
        // Only the G is in the chord's range.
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
    // An A2 6 dB louder than the whole C7 above it.
    let c7 = strikes(SOFT_PAD, SR, &[(0.0, 0.3, &[60.0, 64.0, 67.0, 70.0])]);
    let loud_a = strikes((&[4.0, 2.0, 1.0, 0.48], 0.0), SR, &[(0.0, 0.3, &[45.0])]);
    let mono: Vec<f32> = c7.iter().zip(loud_a).map(|(a, b)| a + b).collect();
    let (root, kind, bass) = (0, Dominant7, Some(9));
    assert_eq!(readings(&mono, SR), [Reading::Chord { root, kind, bass }]);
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
fn a_chord_does_not_read_as_the_note_at_whose_period_it_repeats() {
    let square: Vec<f32> = (1..=30).map(|h| (h % 2) as f32 / h as f32).collect();
    let formant: &[f32] = &[0.5, 0.3, 0.25, 0.4, 1.0, 1.0, 0.35, 0.15, 0.1];
    let bright: Vec<f32> = (1..)
        .zip(&square)
        .map(|(h, a)| if h > 12 { 4.0 * a } else { *a })
        .collect();
    let [square, bright, formant]: [Timbre; 3] = [&square, &bright, formant].map(|t| (t, 0.0));
    // The loud note, the others and their level against it.
    let cases: [(Timbre, f32, &[f32], f32, Reading); 4] = [
        (SOFT_PAD, 54.0, &[59.0, 66.0], 0.33, Reading::Unclear),
        // Partials 13, 15 and 17 stand apart: why only tones below partial 12 count.
        (bright, 36.0, &[], 0.0, Reading::Note(36)),
        // One note before it ringing on, 20 and 14 dB down, makes no chord of a note.
        (square, 48.0, &[51.0], 0.1, Reading::Note(48)),
        (formant, 48.0, &[53.0], 0.2, Reading::Unclear),
    ];
    for (timbre, loud, others, level, expected) in cases {
        let [a, b] = [&[loud], others].map(|n| strikes(timbre, SR, &[(0.0, 1.0, n)]));
        let mono: Vec<f32> = a.iter().zip(b).map(|(a, b)| a + level * b).collect();
        assert_eq!(readings(&mono, SR), [expected], "{loud} and {others:?}");
    }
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
    let counted = sounding_time(&[
        area(0.0, 1.0, am),
        area(1.0, 1.5, Reading::Note(45)),
        area(1.5, 2.0, Reading::Unclear),
    ]);
    let expected = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.5, 0.0, 0.0];
    assert_eq!(counted, (expected, 2));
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
    for (name, mono) in [
        ("noise", noise(12_345, 2.0)),
        ("clicks", clicks),
        ("nothing", vec![]),
        // One of the few in a hundred that, by chance, fit a dominant seventh.
        ("low noise", low_noise(7920, 0.2)),
    ] {
        assert_eq!(analyse(&mono, SR), [], "{name}");
    }
}

#[test]
fn an_analysis_told_to_stop_gives_nothing() {
    let mono = strikes(PLUCK, SR, &[(0.0, 1.0, &[57.0]), (1.0, 1.0, &[64.0])]);
    let asked = std::cell::Cell::new(0);
    let one_piece = || asked.replace(asked.get() + 1) == 0;
    assert_eq!(super::analyse(&mono, SR, &one_piece), None);
    assert_eq!(asked.get(), 2, "it stops at the first no");
}
