use super::workers_text;

/// The line counts the workers the mixer can use, never the pool's spare one, and
/// flags a shortfall only when RealtimeKit refused one of those.
#[test]
fn the_workers_line_counts_only_the_usable_workers() {
    assert_eq!(
        workers_text(5, 5),
        ("5 of 5 workers real-time".to_string(), false)
    );
    assert_eq!(
        workers_text(3, 5),
        ("3 of 5 workers real-time".to_string(), true)
    );
    assert!(!workers_text(0, 0).1);
    assert!(workers_text(0, 0).0.starts_with("no workers"));
}
