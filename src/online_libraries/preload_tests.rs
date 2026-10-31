use super::preload::*;

fn used(indices: &[usize]) -> UsedTabs {
    let mut u = UsedTabs::default();
    for &i in indices.iter().rev() {
        u.mark_used(i);
    }
    u
}

#[test]
fn splice_with_no_history_preloads_bandlab_and_freesound() {
    assert_eq!(preload_targets(0, 5, &UsedTabs::default()), vec![1, 2]);
}

#[test]
fn looperman_with_no_history_preloads_freesound_then_freepats() {
    assert_eq!(preload_targets(3, 5, &UsedTabs::default()), vec![2, 4]);
}

#[test]
fn freepats_with_no_history_preloads_looperman_and_freesound() {
    assert_eq!(preload_targets(4, 5, &UsedTabs::default()), vec![3, 2]);
}

#[test]
fn history_comes_first_most_recent_first() {
    assert_eq!(preload_targets(1, 5, &used(&[4, 0])), vec![4, 0]);
}

#[test]
fn one_used_tab_is_filled_up_with_the_nearest() {
    assert_eq!(preload_targets(2, 5, &used(&[4])), vec![4, 1]);
}

#[test]
fn the_visible_tab_is_left_out_of_the_history() {
    assert_eq!(preload_targets(1, 5, &used(&[1, 3, 0])), vec![3, 0]);
}

#[test]
fn a_single_tab_has_nothing_to_preload() {
    assert!(preload_targets(0, 1, &UsedTabs::default()).is_empty());
}

#[test]
fn two_tabs_preload_the_other_one() {
    assert_eq!(preload_targets(1, 2, &UsedTabs::default()), vec![0]);
}

#[test]
fn a_used_tab_that_is_no_longer_a_tab_is_ignored() {
    assert_eq!(preload_targets(0, 3, &used(&[7])), vec![1, 2]);
}

#[test]
fn mark_used_moves_an_existing_entry_to_the_front_without_duplicates() {
    let mut u = used(&[2, 0, 1]);
    u.mark_used(1);
    assert_eq!(u, used(&[1, 2, 0]));
    u.mark_used(1);
    assert_eq!(u, used(&[1, 2, 0]));
}

#[test]
fn a_tab_is_used_after_five_seconds_not_before() {
    let seen = Seen {
        index: 2,
        since: 10.0,
    };
    assert!(!seen.is_used(2, 14.9));
    assert!(seen.is_used(2, 15.0));
}

#[test]
fn another_tab_or_a_later_start_is_not_used() {
    let seen = Seen {
        index: 2,
        since: 10.0,
    };
    assert!(!seen.is_used(1, 20.0));
    let switched_back = Seen {
        index: 2,
        since: 14.0,
    };
    assert!(!switched_back.is_used(2, 15.0));
}
