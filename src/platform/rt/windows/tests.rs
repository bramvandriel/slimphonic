use super::*;

#[test]
fn the_register_calls_answer_decides_the_outcome() {
    let normal = |reason: &str| RtOutcome::Normal {
        reason: reason.to_string(),
    };
    // (handle is null, last error, outcome); a success leaves a stale error behind.
    let cases = [
        (false, 0, RtOutcome::mmcss()),
        (false, 5, RtOutcome::mmcss()),
        (true, 1552, RtOutcome::mmcss()),
        (
            true,
            565,
            normal("all 32 MMCSS threads of this process are in use"),
        ),
        (true, 5, normal("MMCSS refused, error 5")),
    ];
    for (handle_is_null, last_error, expected) in cases {
        assert_eq!(
            outcome(registered(handle_is_null, last_error)),
            expected,
            "null handle: {handle_is_null}, error {last_error}"
        );
    }
}

#[test]
fn the_thread_table_finds_a_thread_until_it_is_removed_and_refuses_one_too_many() {
    let table = ThreadTable::new();
    let tids = 1..=MAX_THREADS as i32;
    for tid in tids.clone() {
        assert!(!table.contains(tid));
        assert!(table.insert(tid));
    }
    assert!(tids.clone().all(|tid| table.contains(tid)));
    assert!(!table.insert(1000));
    assert!(!table.contains(1000));
    table.remove(7);
    assert!(!table.contains(7));
    assert!(table.insert(1000));
    assert!(table.contains(1000));
}
