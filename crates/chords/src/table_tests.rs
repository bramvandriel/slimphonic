use crate::test_util::*;
use crate::*;
use Kind as K;

/// The kind's full voicing on `root` in close position, starting from its `bass_index`-th
/// tone, as MIDI notes.
fn voicing(kind: Kind, root: u8, bass_index: usize) -> Vec<u8> {
    let tones: Vec<u8> = (0..12)
        .filter(|i| kind.shape().tones & (1 << i) != 0)
        .collect();
    let n = tones.len();
    (0..n)
        .map(|k| {
            let i = tones[(bass_index + k) % n];
            let octave_up = if bass_index + k >= n { 12 } else { 0 };
            48 + root + i + octave_up
        })
        .collect()
}

/// Inversions the bass hands to another root: (kind, inversion, the reading's kind, its
/// root above the voiced kind's root). A jazz musician reads the bass: E-G-C-A is Am7/E,
/// not C6/E; a diminished seventh or an augmented triad is rooted on its bass.
const INVERSION_HOMONYMS: &[(Kind, usize, Kind, u8)] = &[
    (K::Augmented, 1, K::Augmented, 4),
    (K::Augmented, 2, K::Augmented, 8),
    (K::Sus2, 1, K::Quartal, 2),
    (K::Sus2, 2, K::Sus4, 7),
    (K::Sus4, 1, K::Sus2, 5),
    (K::Sus4, 2, K::Quartal, 7),
    (K::Sus2Sus4, 1, K::Quartal4, 2),
    (K::Sus2Sus4, 2, K::Dominant7Sus4, 7),
    (K::Sus2Sus4, 3, K::Dominant7Sus4, 7),
    (K::Sixth, 1, K::Minor7, 9),
    (K::Sixth, 2, K::Minor7, 9),
    (K::Sixth, 3, K::Minor7, 9),
    (K::MinorSixth, 1, K::HalfDiminished7, 9),
    (K::MinorSixth, 2, K::HalfDiminished7, 9),
    (K::MinorSixth, 3, K::HalfDiminished7, 9),
    (K::SixNine, 1, K::Dominant11, 2),
    (K::SixNine, 4, K::Minor11, 9),
    (K::MinorSixNine, 1, K::Dominant7Sus4, 2),
    (K::MinorSixNine, 4, K::Minor11, 9),
    (K::Add9, 1, K::Dominant11, 2),
    (K::MinorAdd9, 1, K::Dominant11, 2),
    (K::MinorAdd9, 2, K::Major13, 3),
    (K::Add11, 2, K::Major7Sus2, 5),
    (K::MinorAdd11, 1, K::SixNine, 3),
    (K::MinorAdd11, 2, K::Dominant7Sus2, 5),
    (K::Minor7, 1, K::Sixth, 3),
    (K::HalfDiminished7, 1, K::MinorSixth, 3),
    (K::Diminished7, 1, K::Diminished7, 3),
    (K::Diminished7, 2, K::Diminished7, 6),
    (K::Diminished7, 3, K::Diminished7, 9),
    (K::Dominant7Sus4, 1, K::Sus2Sus4, 5),
    (K::Dominant7Sus4, 2, K::Quartal4, 7),
    (K::Dominant7Sus2, 1, K::MinorAdd11, 7),
    (K::Dominant7Sus2, 2, K::MinorAdd11, 7),
    (K::Dominant7Sus2, 3, K::SixNine, 10),
    (K::Major7Sus4, 1, K::Dominant11, 7),
    (K::Major7Sus4, 2, K::Dominant11, 7),
    (K::Major7Sus2, 1, K::Add11, 7),
    (K::Major7Sus2, 2, K::Add11, 7),
    (K::Major7Sus2, 3, K::Add11, 7),
    (K::Major9, 1, K::Minor7, 4),
    (K::Major9, 2, K::Minor7, 4),
    (K::Minor9, 1, K::Major13, 3),
    (K::Minor9, 2, K::Major13, 3),
    (K::Major11, 1, K::Minor13, 2),
    (K::Major11, 3, K::Minor13, 2),
    (K::Dominant11, 1, K::SixNine, 10),
    (K::Dominant11, 3, K::SixNine, 10),
    (K::Dominant11, 4, K::Minor13, 7),
    (K::Dominant11, 5, K::SixNine, 10),
    (K::Minor11, 1, K::Major13, 3),
    (K::Minor11, 2, K::Major13, 3),
    (K::Minor11, 3, K::Dominant13Sus4, 5),
    (K::Major13, 1, K::Dominant13Sus4, 2),
    (K::Major13, 2, K::Minor11, 9),
    (K::Major13, 3, K::Minor11, 9),
    (K::Major13, 4, K::Minor11, 9),
    (K::Dominant13, 1, K::Dominant11, 2),
    (K::Dominant13, 4, K::Dominant11, 2),
    (K::Minor13, 1, K::Major13, 3),
    (K::Minor13, 2, K::Major13, 3),
    (K::Dominant13Sus4, 1, K::Minor11, 7),
    (K::Dominant13Sus4, 2, K::Minor11, 7),
    (K::Dominant13Sus4, 3, K::Minor11, 7),
    (K::Dominant13Sus4, 4, K::Major13, 10),
    (K::Dominant13Sus4, 5, K::Major13, 10),
    (K::Quartal, 1, K::Sus4, 5),
    (K::Quartal, 2, K::Sus2, 10),
    (K::Quartal4, 1, K::Dominant7Sus4, 5),
    (K::Quartal4, 2, K::Dominant7Sus4, 5),
    (K::Quartal4, 3, K::Sus2Sus4, 10),
];

#[test]
fn every_kind_sits_at_its_own_index_in_the_table() {
    for (i, k) in Kind::ALL.iter().enumerate() {
        assert_eq!(*k as usize, i);
    }
}

#[test]
fn every_kind_keeps_its_root_and_drops_only_its_own_tones() {
    for k in Kind::ALL {
        let s = k.shape();
        assert_ne!(s.tones & 1, 0, "{k:?} has a root");
        assert_eq!((s.optional | s.omittable) & !s.tones, 0, "{k:?}");
        assert_eq!(
            (s.optional | s.omittable) & 1,
            0,
            "{k:?} never drops its root"
        );
        assert_eq!(s.optional & s.omittable, 0, "{k:?}");
        assert!(s.tones.count_ones() >= 2, "{k:?}");
    }
}

#[test]
fn every_kind_in_root_position_reads_as_itself_in_all_twelve_keys() {
    for kind in Kind::ALL {
        for root in 0..12 {
            let r = identify(&voicing(kind, root, 0), None, Options::default()).unwrap();
            assert!(!r.fallback, "{kind:?} on {root}");
            assert_eq!(
                (r.chord.kind, r.chord.root),
                (kind, root),
                "{kind:?} on {root}"
            );
            assert_eq!(r.chord.pitch_classes(), r.chord.pitch_classes());
            assert!(r.chord.alterations.is_empty() && r.chord.omissions == 0);
        }
    }
}

#[test]
fn every_inversion_of_every_kind_reads_as_itself_or_its_catalogued_homonym() {
    for kind in Kind::ALL {
        let n = kind.shape().tones.count_ones() as usize;
        for inversion in 0..n {
            let expected = INVERSION_HOMONYMS
                .iter()
                .find(|h| h.0 == kind && h.1 == inversion)
                .map_or((kind, 0), |h| (h.2, h.3));
            for root in 0..12 {
                let notes = voicing(kind, root, inversion);
                let r = identify(&notes, None, Options::default()).unwrap();
                assert!(!r.fallback, "{kind:?} inversion {inversion} on {root}");
                assert_eq!(
                    (r.chord.kind, (r.chord.root + 12 - root) % 12),
                    expected,
                    "{kind:?} inversion {inversion} on {root}"
                );
                assert_eq!(r.chord.bass, notes[0] % 12);
            }
        }
    }
}

#[test]
fn alterations_that_give_another_kinds_pitch_set_are_that_kind() {
    use Alteration::*;
    for (kind, alteration, becomes) in [
        (K::Major, SharpFive, K::Augmented),
        (K::Minor, FlatFive, K::Diminished),
        (K::Major7, SharpFive, K::AugmentedMajor7),
        (K::Minor7, FlatFive, K::HalfDiminished7),
    ] {
        for root in 0..12 {
            let altered = chord(root, kind, &[alteration], &[], root);
            let canonical = altered.canonical().unwrap();
            assert_eq!(canonical, chord(root, becomes, &[], &[], root), "{kind:?}");
            assert_eq!(canonical.pitch_classes(), altered.pitch_classes());
            assert!(!altered.is_canonical());
        }
    }
    // An alteration no kind lists stays an alteration.
    let c7_sharp5 = chord(0, K::Dominant7, &[SharpFive], &[], 0);
    assert!(c7_sharp5.is_canonical());
}

#[test]
fn every_chord_the_table_produces_has_one_representation() {
    let on_c = all_chords(0).count();
    assert!(on_c > 500, "{on_c} chords on C");
    for root in 0..12 {
        let mut seen = std::collections::HashMap::new();
        let mut count = 0;
        for c in all_chords(root) {
            count += 1;
            assert_eq!(c.root, root);
            assert_eq!(c.canonical(), Some(c));
            assert_ne!(c.pitch_classes() & (1 << c.bass), 0, "{c:?}");
            if let Some(other) = seen.insert((c.pitch_classes(), c.bass), c) {
                panic!("{c:?} and {other:?} are one pitch set over one bass");
            }
        }
        assert_eq!(count, on_c, "as many chords on {root} as on C");
    }
}

#[test]
fn every_kind_with_every_legal_alteration_and_omission_has_a_canonical_form_with_its_notes() {
    for kind in Kind::ALL {
        let s = kind.shape();
        for bits in 0..64 {
            let alterations = Alterations::from_bits(bits);
            if !alterations.is_subset_of(s.alterable) {
                continue;
            }
            let c = Chord {
                root: 2,
                kind,
                alterations,
                omissions: 0,
                bass: 2,
            };
            // A combination no reading produces (b5 beside #11) has no canonical form.
            if let Some(canonical) = c.canonical() {
                assert_eq!(canonical.pitch_classes(), c.pitch_classes(), "{c:?}");
                assert_eq!(canonical.canonical(), Some(canonical), "{c:?}");
            }
        }
    }
}
