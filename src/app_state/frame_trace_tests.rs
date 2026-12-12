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

#[test]
fn a_fast_frame_builds_no_window_name_and_prints_nothing() {
    let t0 = Instant::now();
    let mut trace = FrameTrace::default();
    trace.start_at(t0);
    let mut built = 0;
    for took in [3, 40, 99] {
        trace.note_window(ms(took), || {
            built += 1;
            "never".to_string()
        });
    }
    assert_eq!(built, 0, "no name is built for a window under 100 ms");
    assert_eq!(trace.finish_at(t0 + ms(150)), None);
}

#[test]
fn a_slow_frame_names_the_slowest_window_over_100_ms() {
    let t0 = Instant::now();
    let mut trace = FrameTrace::default();
    trace.start_at(t0);
    trace.mark_at("top menu", t0 + ms(2));
    trace.mark_at("instrument windows", t0 + ms(1500));
    let mut built = Vec::new();
    for (took, name) in [(120, "Bass"), (900, "Drum Kit"), (400, "Pad")] {
        trace.note_window(ms(took), || {
            built.push(name);
            name.to_string()
        });
    }
    assert_eq!(
        built,
        ["Bass", "Drum Kit"],
        "a window slower than the best is named"
    );
    assert_eq!(
        trace.finish_at(t0 + ms(1510)).as_deref(),
        Some("slow frame 1510 ms: instrument windows 1498 ms; slowest window: Drum Kit 900 ms")
    );
    trace.start_at(t0 + ms(2000));
    assert_eq!(
        trace.finish_at(t0 + ms(2010)),
        None,
        "a new frame forgets it"
    );
}

#[test]
fn native_gui_time_is_named_when_it_is_listed_and_the_new_marks_fit() {
    let t0 = Instant::now();
    let mut trace = FrameTrace::default();
    trace.start_at(t0);
    let names = [
        "pre-draw",
        "top menu",
        "browser",
        "mixer",
        "effects pane",
        "tracks",
        "instrument windows",
        "piano roll windows",
        "automation editors",
        "bus window",
        "dialogs",
        "effect windows",
        "draw",
    ];
    for (i, name) in names.iter().enumerate() {
        trace.mark_at(name, t0 + ms(20 * (i as u64 + 1)));
    }
    trace.note_native_gui(ms(700));
    let line = trace.finish_at(t0 + ms(800)).unwrap();
    assert!(names.iter().all(|name| line.contains(name)), "{line}");
    assert!(
        line.ends_with(", native gui 700 ms (inside the windows)"),
        "{line}"
    );
    trace.note_native_gui(ms(4));
    assert!(!trace
        .finish_at(t0 + ms(800))
        .unwrap()
        .contains("native gui"));
}

#[test]
fn a_slow_job_line_names_the_job_and_stays_silent_when_quick() {
    assert_eq!(slow_job_line("kit import", ms(200), "/k/kit.sfz"), None);
    assert_eq!(
        slow_job_line("kit import", ms(1800), "/k/kit.sfz").as_deref(),
        Some("slow job kit import 1800 ms: /k/kit.sfz")
    );
}

#[test]
fn one_stream_error_is_a_line_with_its_message_and_a_burst_is_one_counted_line() {
    assert_eq!(
        stream_error_line(1, "A buffer underrun or overrun occurred."),
        "audio stream error: A buffer underrun or overrun occurred."
    );
    assert_eq!(
        stream_error_line(14, "underrun"),
        "audio stream errors: 14 in the last second (last: underrun)"
    );
}

#[test]
fn stream_errors_are_written_at_most_once_a_second_with_their_count() {
    let mut log = StreamErrorLog::default();
    let message = || Some("underrun".to_string());
    assert_eq!(log.due(5.0, 0, message), None, "nothing to say");
    assert_eq!(
        log.due(5.0, 1, message).as_deref(),
        Some("audio stream error: underrun")
    );
    assert_eq!(log.due(5.2, 20, message), None, "inside the second");
    assert_eq!(log.due(5.9, 79, message), None);
    assert_eq!(
        log.due(6.0, 79, message).as_deref(),
        Some("audio stream errors: 78 in the last second (last: underrun)")
    );
    assert_eq!(log.due(9.0, 79, message), None, "said once");
}

#[test]
fn the_frame_counter_writes_a_line_a_second_and_says_how_long_frames_were_silent() {
    let t0 = Instant::now();
    let mut counter = FrameCounter::default();
    let cases = [
        (0.0, None),
        (0.1, None),
        (0.5, None),
        (1.0, Some("[frames] 4 in the last second")),
        (
            8.3,
            Some("[frames] 1 in the last second (after 7 s without a frame)"),
        ),
    ];
    for (secs, want) in cases {
        let now = t0 + Duration::from_secs_f64(secs);
        assert_eq!(counter.frame(now).as_deref(), want, "the frame at {secs} s");
    }
}
