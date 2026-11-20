use super::frame_trace::*;
use crate::plugin_files::CopyCounts;
use std::time::{Duration, Instant};

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

#[test]
fn a_fast_frame_gives_no_line() {
    let t0 = Instant::now();
    let mut trace = FrameTrace::default();
    trace.start_at(t0);
    trace.mark_at("autosave", t0 + ms(150));
    assert_eq!(trace.finish_at(t0 + ms(199)), None);
}

#[test]
fn a_slow_frame_names_its_marks_in_order_and_skips_the_short_ones() {
    let t0 = Instant::now();
    let mut trace = FrameTrace::default();
    trace.start_at(t0);
    trace.mark_at("plugins", t0 + ms(3));
    trace.mark_at("autosave", t0 + ms(1798));
    trace.mark_at("draw", t0 + ms(1830));
    assert_eq!(
        trace.finish_at(t0 + ms(1840)).as_deref(),
        Some("slow frame 1840 ms: autosave 1795 ms, draw 32 ms")
    );
}

#[test]
fn a_lap_drops_the_time_before_it_from_the_next_mark() {
    let t0 = Instant::now();
    let mut trace = FrameTrace::default();
    trace.start_at(t0);
    trace.lap_at(t0 + ms(500));
    trace.mark_at("midi sync", t0 + ms(520));
    assert_eq!(
        trace.finish_at(t0 + ms(530)).as_deref(),
        Some("slow frame 530 ms: midi sync 20 ms")
    );
}

#[test]
fn marks_past_the_capacity_are_dropped_and_a_new_frame_starts_clean() {
    let t0 = Instant::now();
    let mut trace = FrameTrace::default();
    trace.start_at(t0);
    for i in 1..=(MAX_MARKS as u64 + 4) {
        trace.mark_at("pass", t0 + ms(10 * i));
    }
    let line = trace.finish_at(t0 + ms(900)).unwrap();
    assert_eq!(line.matches("pass").count(), MAX_MARKS);
    trace.start_at(t0 + ms(1000));
    assert_eq!(trace.finish_at(t0 + ms(1010)), None);
}

#[test]
fn the_line_formats_as_a_pure_function() {
    assert_eq!(
        slow_frame_line(ms(240), &[("a", ms(4)), ("b", ms(5)), ("c", ms(100))]),
        "slow frame 240 ms: b 5 ms, c 100 ms"
    );
    assert_eq!(slow_frame_line(ms(240), &[]), "slow frame 240 ms");
    let mb = 1024 * 1024;
    let written = CopyCounts {
        files: 12,
        bytes: 45 * mb,
        ..Default::default()
    };
    assert_eq!(
        slow_save_line("Manual", ms(2300), written),
        "slow save (Manual) 2300 ms: 12 files copied (45.0 MB), 0 checked (0.0 MB read)"
    );
    let nothing_written = CopyCounts {
        checked: 1262,
        read: 1268 * mb,
        ..Default::default()
    };
    assert_eq!(
        slow_save_line("Full", ms(3426), nothing_written),
        "slow save (Full) 3426 ms: 0 files copied (0.0 MB), 1262 checked (1268.0 MB read)"
    );
}
