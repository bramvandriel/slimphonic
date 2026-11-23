use super::*;

fn find(list: &[NoteValue], label: &str) -> NoteValue {
    *list.iter().find(|v| v.label == label).unwrap()
}

#[test]
fn one_bar_follows_the_meter() {
    let bar = find(LFO, "1 bar");
    assert_eq!(bar.quarters(3.0), 3.0);
    assert_eq!(bar.quarters(4.0), 4.0);
    assert_eq!(find(LFO, "4 bars").quarters(3.5), 14.0);
}

#[test]
fn dotted_and_triplet_lengths() {
    assert_eq!(find(LFO, "1/4").quarters(4.0), 1.0);
    assert_eq!(find(LFO, "1/4.").quarters(4.0), 1.5);
    assert_eq!(find(LFO, "1/4T").quarters(4.0), 2.0 / 3.0);
    assert_eq!(find(LFO, "1/2.").quarters(7.0), 3.0);
    assert_eq!(find(LFO, "1/16T").quarters(4.0), 1.0 / 6.0);
}

#[test]
fn the_lfo_list_keeps_its_saved_labels() {
    let expected = [
        "16 bars", "8 bars", "4 bars", "2 bars", "1 bar", "1/2.", "1/2", "1/2T", "1/4.", "1/4",
        "1/4T", "1/8.", "1/8", "1/8T", "1/16.", "1/16", "1/16T", "1/32", "1/32T",
    ];
    assert_eq!(LFO_LABELS, expected);
    let from_values: Vec<_> = LFO.iter().map(|v| v.label).collect();
    assert_eq!(from_values, expected);
}

#[test]
fn the_chorus_list_is_the_lfo_list_from_4_bars_to_a_sixteenth_triplet() {
    assert_eq!(CHORUS, &LFO[2..=16]);
    assert_eq!(CHORUS.first().unwrap().label, "4 bars");
    assert_eq!(CHORUS.last().unwrap().label, "1/16T");
    let from_values: Vec<_> = CHORUS.iter().map(|v| v.label).collect();
    assert_eq!(CHORUS_LABELS, from_values);
}
