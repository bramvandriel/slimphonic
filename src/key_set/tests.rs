use super::*;

#[test]
fn a_key_is_in_the_set_on_its_own_channel_only_until_it_is_removed() {
    let mut set = KeySet::default();
    assert!(!set.any());
    set.insert(3, 60);
    assert!(set.contains(3, 60));
    assert!(!set.contains(4, 60));
    assert!(!set.contains(3, 61));
    assert!(set.any());
    set.remove(3, 60);
    assert!(!set.contains(3, 60));
    assert!(!set.any());
}

#[test]
fn channel_and_key_wrap_to_four_and_seven_bits() {
    let mut set = KeySet::default();
    set.insert(0x13, 0xFF);
    assert!(set.contains(3, 127));
}

#[test]
fn clearing_a_channel_leaves_the_others_and_clear_empties_all() {
    let mut set = KeySet::default();
    set.insert(1, 10);
    set.insert(2, 10);
    set.clear_channel(1);
    assert!(!set.contains(1, 10));
    assert!(set.contains(2, 10));
    set.clear();
    assert!(!set.any());
}

#[test]
fn drain_visits_every_key_in_order_and_empties_the_set() {
    let mut set = KeySet::default();
    for (channel, key) in [(15, 0), (0, 127), (0, 5), (7, 64)] {
        set.insert(channel, key);
    }
    let mut seen = Vec::new();
    set.drain(|channel, key| seen.push((channel, key)));
    assert_eq!(seen, [(0, 5), (0, 127), (7, 64), (15, 0)]);
    assert!(!set.any());
}
