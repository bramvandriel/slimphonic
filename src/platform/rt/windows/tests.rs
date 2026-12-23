use super::*;

#[test]
fn the_register_calls_answer_decides_the_outcome() {
    // (handle is null, last error, log line); a success leaves a stale error behind.
    let raised = "running at real-time priority (MMCSS Pro Audio)";
    let full = "staying at normal priority (all 32 MMCSS threads of this process are in use)";
    let refused = "staying at normal priority (MMCSS refused, error 5)";
    let cases = [
        (false, 5, raised),
        (true, 1552, raised),
        (true, 565, full),
        (true, 5, refused),
    ];
    for (handle_is_null, last_error, expected) in cases {
        let got = outcome(registered(handle_is_null, last_error));
        assert_eq!(got.describe(), expected);
        assert_eq!(got.is_realtime(), expected == raised);
    }
}

#[test]
fn another_thread_reads_what_the_callbacks_registration_gave() {
    // Never this thread's own id, which would ask MMCSS itself.
    let callback = current_thread_id() ^ 1;
    let unknown = current_thread_id() ^ 2;
    let ask = |tid| request_and_verify_unguarded(tid, "", 0, 0);

    CALLBACK.store(pack(callback, Ok(())), Ordering::Release);
    assert_eq!(already_realtime(callback), Some(outcome(Ok(()))));
    CALLBACK.store(pack(callback, Err(565)), Ordering::Release);
    assert_eq!(already_realtime(callback), None);
    assert_eq!(ask(callback), outcome(Err(565)));
    assert_eq!(already_realtime(unknown), None);
    assert!(ask(unknown).describe().contains("can only raise itself"));
}
