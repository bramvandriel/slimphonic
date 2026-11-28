use super::*;

/// The app's twelve scales, as `KeyboardScale::intervals` lists them.
const SCALES: [&[i32]; 12] = [
    &[0, 2, 4, 5, 7, 9, 11],
    &[0, 2, 3, 5, 7, 8, 10],
    &[0, 2, 4, 7, 9],
    &[0, 3, 5, 7, 10],
    &[0, 2, 4, 6, 7, 9, 11],
    &[0, 2, 3, 5, 7, 9, 10],
    &[0, 2, 4, 5, 7, 9, 10],
    &[0, 1, 3, 5, 7, 8, 10],
    &[0, 2, 3, 4, 7, 9],
    &[0, 2, 3, 5, 7, 8, 11],
    &[0, 2, 4, 6, 8, 10],
    &[0, 2, 3, 5, 7, 9, 11],
];

fn every_scale(mut check: impl FnMut(Scale, &[i32])) {
    for intervals in SCALES {
        for root in 0..12 {
            check(Scale::new(root, intervals), intervals);
        }
    }
}

#[test]
fn a_pitch_is_its_steps_note_plus_its_alteration() {
    every_scale(|scale, _| {
        for p in 0..=127u8 {
            let (step, alteration) = scale.step_of(p);
            assert!(alteration >= 0);
            // The step below an off-scale pitch can lie under pitch 0.
            match scale.pitch_of(step) {
                Some(base) => assert_eq!(base as i32 + alteration as i32, p as i32),
                None => assert!(step < 0, "{scale:?} pitch {p}"),
            }
        }
    });
}

#[test]
fn shifting_by_steps_and_back_returns_the_pitch() {
    every_scale(|scale, _| {
        for p in (0..=127u8).filter(|&p| scale.contains(p)) {
            for n in -20..=20 {
                if let Some(moved) = scale.shift(p, n) {
                    assert!(scale.contains(moved));
                    assert_eq!(scale.shift(moved, -n), Some(p), "{scale:?} {p} by {n}");
                }
            }
            assert_eq!(scale.shift(p, 0), Some(p));
        }
    });
}

#[test]
fn contains_the_mask_and_a_zero_alteration_agree() {
    every_scale(|scale, intervals| {
        let mask = scale.pitch_class_mask();
        for p in 0..=127u8 {
            let member = (mask >> (p % 12)) & 1 == 1;
            assert_eq!(scale.contains(p), member);
            assert_eq!(scale.step_of(p).1 == 0, member);
        }
        assert_eq!(mask.count_ones() as usize, scale.len());
        assert_eq!(scale.len(), intervals.len());
    });
}

#[test]
fn the_mask_puts_the_root_and_its_degrees_on_c_based_bits() {
    assert_eq!(
        Scale::new(0, SCALES[0]).pitch_class_mask(),
        0b1010_1011_0101
    );
    // D minor pentatonic: D F G A C.
    assert_eq!(
        Scale::new(2, SCALES[3]).pitch_class_mask(),
        1 << 2 | 1 << 5 | 1 << 7 | 1 << 9 | 1 << 0
    );
    // B major wraps past the top bit: B C# D# E F# G# A#.
    assert_eq!(
        Scale::new(11, SCALES[0]).pitch_class_mask(),
        1 << 11 | 1 << 1 | 1 << 3 | 1 << 4 | 1 << 6 | 1 << 8 | 1 << 10
    );
}

#[test]
fn step_zero_is_the_root_at_its_lowest_octave_and_steps_count_across_octaves() {
    let d_major = Scale::new(2, SCALES[0]);
    assert_eq!(d_major.pitch_of(0), Some(2));
    assert_eq!(d_major.pitch_of(7), Some(14));
    assert_eq!(d_major.pitch_of(-1), Some(1), "C# is the step below D");
    assert_eq!(d_major.step_of(14), (7, 0));
    assert_eq!(d_major.step_of(1), (-1, 0));
}

#[test]
fn a_pentatonic_scale_wraps_after_five_notes() {
    let a_minor_pent = Scale::new(9, SCALES[3]);
    let notes: Vec<u8> = (0..11).map(|s| a_minor_pent.pitch_of(s).unwrap()).collect();
    assert_eq!(notes, vec![9, 12, 14, 16, 19, 21, 24, 26, 28, 31, 33]);
    assert_eq!(a_minor_pent.shift(21, 5), Some(33));
    assert_eq!(a_minor_pent.shift(21, -5), Some(9));
}

#[test]
fn a_whole_tone_scale_wraps_after_six_notes() {
    let whole = Scale::new(0, SCALES[10]);
    assert_eq!(whole.len(), 6);
    assert_eq!(whole.pitch_of(6), Some(12));
    assert_eq!(whole.pitch_of(-1), None, "C-2 and below is not a pitch");
    assert_eq!(whole.shift(60, 6), Some(72));
    let off_by_one = Scale::new(1, SCALES[10]);
    assert_eq!(off_by_one.pitch_of(0), Some(1));
    assert_eq!(
        off_by_one.step_of(0),
        (-1, 1),
        "C is one above the step below the root"
    );
}

#[test]
fn an_off_scale_pitch_belongs_to_the_step_below_and_cannot_be_shifted() {
    let c_major = Scale::new(0, SCALES[0]);
    // C# is one above C (step 0); F# one above F (step 3).
    assert_eq!(c_major.step_of(61), (35, 1));
    assert_eq!(c_major.step_of(66), (38, 1));
    assert_eq!(c_major.shift(61, 1), None);
    assert!(!c_major.contains(61));
}

#[test]
fn the_edges_of_the_pitch_range_give_none_not_a_wrap() {
    let c_major = Scale::new(0, SCALES[0]);
    assert_eq!(c_major.shift(0, -1), None);
    assert_eq!(
        c_major.shift(127, 1),
        None,
        "G9 is the top pitch; its next scale note is A9"
    );
    assert_eq!(c_major.shift(127, 0), Some(127));
    assert_eq!(c_major.pitch_of(i32::MAX), None);
    assert_eq!(c_major.pitch_of(i32::MIN), None);
    assert_eq!(c_major.shift(60, i32::MAX), None);
    assert_eq!(c_major.step_of(0), (0, 0));
}

#[test]
fn a_malformed_interval_list_cannot_panic() {
    let empty = Scale::new(5, &[]);
    assert!(empty.is_empty());
    assert_eq!(empty.len(), 0);
    assert!(!empty.contains(60));
    assert_eq!(empty.pitch_class_mask(), 0);
    assert_eq!(empty.step_of(60), (0, 0));
    assert_eq!(empty.pitch_of(3), None);
    assert_eq!(empty.shift(60, 1), None);
    // Unsorted, repeated, above 11, negative and a root above 11: read as a set modulo 12.
    let odd = Scale::new(14, &[7, 0, 7, 19, -5, 40]);
    assert_eq!(odd.degrees().collect::<Vec<_>>(), vec![0, 4, 7]);
    for p in 0..=127 {
        let _ = (odd.step_of(p), odd.contains(p), odd.shift(p, 3));
    }
    // Without the root among its intervals the scale still counts from step 0 at the root.
    let no_root = Scale::new(0, &[4, 7]);
    assert_eq!(no_root.pitch_of(0), Some(4));
    assert_eq!(no_root.step_of(2), (-1, 7));
}
