use crate::*;

/// The notes of `set` with `bass` lowest, one octave each.
fn voiced(set: Mask, bass: u8) -> Vec<u8> {
    let mut notes = vec![36 + bass];
    notes.extend(
        (0..12)
            .filter(|pc| set & (1 << pc) != 0 && *pc != bass)
            .map(|pc| 48 + pc),
    );
    notes
}

fn check(set: Mask, bass: u8, key: Option<Key>, opts: Options) {
    let notes = voiced(set, bass);
    let r = identify(&notes, key, opts).expect("notes sound");
    assert_eq!(
        identify(&notes, key, opts),
        Some(r),
        "deterministic: {set:03x}"
    );
    let pcs = r.chord.pitch_classes();
    assert_eq!(pcs & !set, 0, "{set:03x} over {bass}: {r:?}");
    assert_eq!(r.chord.bass, bass);
    if r.fallback {
        assert_eq!(r.chord.root, bass);
        assert!(r.alternates.is_empty());
    } else {
        assert_eq!(pcs, set, "{set:03x} over {bass}: {r:?}");
        assert!(r.chord.is_canonical(), "{r:?}");
        assert!(r.why.unexplained == 0 && r.why.omissions <= 1);
        let mut last = r.why;
        for a in r.alternates.iter() {
            assert_eq!(a.chord.pitch_classes(), set);
            assert!(a.why > last, "alternates best first: {r:?}");
            assert_ne!(a.chord.root, r.chord.root);
            last = a.why;
        }
    }
}

#[test]
fn every_pitch_class_set_over_every_bass_reads_deterministically_and_within_the_set() {
    for set in 1..=ALL_PITCH_CLASSES {
        for bass in (0..12).filter(|b| set & (1 << b) != 0) {
            check(set, bass, None, Options::default());
            check(set, bass, Some(Key::major(2)), Options { rootless: true });
        }
    }
}

#[test]
fn only_a_single_pitch_class_or_an_unexplained_set_falls_back() {
    let mut fallbacks = 0;
    for set in 1..=ALL_PITCH_CLASSES {
        let bass = set.trailing_zeros() as u8;
        let r = identify(&voiced(set, bass), None, Options::default()).unwrap();
        if set.count_ones() == 1 {
            assert!(r.fallback);
        }
        if r.fallback {
            fallbacks += 1;
            assert!(set.count_ones() == 1 || r.why.unexplained > 0 || r.why.omissions > 1);
        }
    }
    // Most of the 4,095 sets are clusters no chord explains; every triad-sized chord is read.
    assert!(fallbacks < 4095);
    for kind in Kind::ALL {
        let r = identify(&voiced(kind.shape().tones, 0), None, Options::default()).unwrap();
        assert!(!r.fallback, "{kind:?}");
    }
}
