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

#[test]
fn an_atomic_set_holds_each_key_on_its_own_channel_and_raises_any_only_for_a_key_put_in() {
    let set = AtomicKeySet::new();
    assert!(!set.any());
    set.set(3, 60, false);
    assert!(!set.any());
    set.set(3, 60, true);
    assert!(set.contains(3, 60) && !set.contains(4, 60) && !set.contains(3, 61));
    assert!(set.any());
    set.set(3, 60, false);
    assert!(!set.contains(3, 60));
}

#[test]
fn an_atomic_sets_words_follow_the_slot_and_take_all_empties_it_in_order() {
    let set = AtomicKeySet::new();
    set.set(0, 5, true);
    set.set(1, 70, true);
    set.set(15, 127, true);
    assert_eq!(set.word(0), 1 << 5);
    assert_eq!(AtomicKeySet::slot(1, 70), 198);
    assert_eq!(set.word(198 / 64), 1 << (198 % 64));
    let mut taken = Vec::new();
    set.take_all(|word, keys| {
        if keys != 0 {
            taken.push((word, keys));
        }
    });
    assert_eq!(
        taken,
        [(0, 1 << 5), (3, 1 << 6), (31, 1 << 63)],
        "words ascending"
    );
    assert!(!set.any() && !set.contains(0, 5));
    set.take_all(|_, _| panic!("an empty set has nothing to take"));
}

#[test]
fn clearing_an_atomic_set_and_taking_a_word_leave_the_rest_as_asked() {
    let set = AtomicKeySet::new();
    set.set(0, 1, true);
    set.set(2, 1, true);
    assert_eq!(set.take_word(0), 1 << 1);
    assert!(set.contains(2, 1) && !set.contains(0, 1) && set.any());
    set.clear();
    assert!(!set.contains(2, 1) && !set.any());
}
