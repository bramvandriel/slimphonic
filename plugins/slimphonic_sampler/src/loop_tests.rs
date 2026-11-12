//! Tests: The loop crossfade bound.

use crate::regions::max_crossfade_len;

#[test]
fn max_crossfade_len_allows_almost_the_whole_loop_not_just_half() {
    // The old `loop_len / 2` cap silently discarded everything above
    // 50%; now up to (not including) the whole loop.
    assert_eq!(max_crossfade_len(8), 7);
    assert_eq!(max_crossfade_len(100), 99);
}

#[test]
fn max_crossfade_len_never_reaches_the_full_loop_length() {
    // Exactly `loop_len` is the one genuinely degenerate case (see
    // this function's own doc comment) — must never be reachable.
    for loop_len in [0usize, 1, 2, 8, 1000] {
        assert!(
            max_crossfade_len(loop_len) < loop_len.max(1),
            "loop_len={loop_len}"
        );
    }
}
