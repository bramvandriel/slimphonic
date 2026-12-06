use crate::audio::{dropout_reading, dropout_total, DropoutCounters, Reading};
use std::sync::atomic::Ordering;

/// A snapshot where counter `i` holds `1 << i`, so a sum names its members.
fn distinct_snapshot() -> crate::audio::DropoutSnapshot {
    let mut snapshot = DropoutCounters::default().snapshot();
    for (i, (_, n)) in snapshot.iter_mut().enumerate() {
        *n = 1 << i;
    }
    snapshot
}

#[test]
fn the_popup_heading_is_the_sum_of_the_four_readings() {
    let snapshot = distinct_snapshot();
    let readings: u64 = Reading::ALL
        .iter()
        .map(|r| dropout_reading(&snapshot, *r))
        .sum();
    assert_eq!(readings, dropout_total(&snapshot));
    assert!(readings > 0);
}

#[test]
fn a_stream_error_counts_in_the_heading_and_in_other_lost_audio() {
    let counters = DropoutCounters::default();
    counters.stream_errors.fetch_add(1, Ordering::Relaxed);
    let snapshot = counters.snapshot();
    assert_eq!(dropout_total(&snapshot), 1);
    assert_eq!(dropout_reading(&snapshot, Reading::OtherAudio), 1);
}
