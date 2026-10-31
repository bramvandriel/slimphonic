//! Test-only: the page benchmark's statistics, table, JSON and script.

use super::bench::*;

fn sample(intervals: Vec<f64>) -> PageSample {
    PageSample {
        ttfb_ms: 120.0,
        dcl_ms: 900.0,
        load_ms: 1500.0,
        resources: 80,
        bytes: 2_000_000,
        settle_ticks: 100,
        settle_max_gap_ms: 40.0,
        intervals,
        scroller: "DIV#main".into(),
    }
}

#[test]
fn the_median_and_percentiles_follow_known_inputs() {
    assert_eq!(median(&[3.0, 1.0, 2.0]), 2.0);
    assert_eq!(median(&[4.0, 1.0, 2.0, 3.0]), 2.5);
    assert_eq!(median(&[]), 0.0);
    let hundred: Vec<f64> = (1..=100).map(f64::from).collect();
    assert_eq!(percentile(&hundred, 0.5), 50.0);
    assert_eq!(percentile(&hundred, 0.95), 95.0);
    assert_eq!(percentile(&hundred, 1.0), 100.0);
    assert_eq!(percentile(&[7.0], 0.95), 7.0);
    assert_eq!(percentile(&[], 0.95), 0.0);
}

#[test]
fn late_and_very_late_frames_are_counted_above_their_limits() {
    let v = [16.0, 26.0, 25.0, 51.0, 50.0, 200.0];
    assert_eq!(count_over(&v, LATE_MS), 4);
    assert_eq!(count_over(&v, VERY_LATE_MS), 2);
    let r = RunResult::measured("a", 0, &sample(v.to_vec()), Some(1024));
    assert_eq!((r.frames, r.late, r.very_late), (6, 4, 2));
    assert_eq!(r.max_ms, 200.0);
}

#[test]
fn a_page_whose_frames_never_tick_reports_zero_frames() {
    let r = RunResult::measured("a", 0, &sample(vec![]), None);
    assert_eq!((r.frames, r.p50_ms, r.max_ms, r.late), (0, 0.0, 0.0, 0));
}

#[test]
fn resident_memory_is_read_from_a_status_text() {
    let status = "Name:\tWebKitWebProces\nVmRSS:\t  123456 kB\nThreads:\t9\n";
    assert_eq!(parse_vm_rss_kb(status), Some(123_456));
    assert_eq!(parse_vm_rss_kb("Name:\tx\n"), None);
}

#[test]
fn the_summary_shows_the_median_per_site_and_names_a_failed_site() {
    let run = |site: &str, n: u32, load: f64| {
        let mut r = RunResult::measured(site, n, &sample(vec![16.0; 10]), Some(512 * 1024));
        r.load_ms = load;
        r
    };
    let results = vec![
        run("splice", 0, 1000.0),
        run("splice", 1, 3000.0),
        RunResult::failed("splice", 2, "timeout", None),
        RunResult::failed("bandlab", 0, "timeout", None),
    ];
    let table = summary_table(&results);
    let splice = table.lines().find(|l| l.starts_with("splice")).unwrap();
    assert!(splice.contains("2/3"), "{splice}");
    assert!(splice.contains("2000"), "{splice}");
    assert!(splice.trim_end().ends_with("512"), "{splice}");
    let bandlab = table.lines().find(|l| l.starts_with("bandlab")).unwrap();
    assert!(
        bandlab.contains("0/1") && bandlab.contains("failed: timeout"),
        "{bandlab}"
    );
}

#[test]
fn a_run_result_survives_its_json_line() {
    let ok = RunResult::measured("splice", 1, &sample(vec![16.0, 40.0]), Some(99));
    let line = serde_json::json!({ "bench": ok }).to_string();
    let back: RunResult = serde_json::from_value(
        serde_json::from_str::<serde_json::Value>(&line).unwrap()["bench"].clone(),
    )
    .unwrap();
    assert_eq!(back, ok);
    let failed = RunResult::failed("x", 0, "timeout", None);
    let back: RunResult = serde_json::from_str(&serde_json::to_string(&failed).unwrap()).unwrap();
    assert_eq!(back, failed);
}

#[test]
fn the_script_carries_the_settle_and_scroll_durations_and_the_handler() {
    let script = bench_script();
    assert!(script.contains(&format!("}}, {SETTLE_MS});")), "settle");
    assert!(script.contains(&format!("}}, {SCROLL_MS});")), "scroll");
    assert!(script.contains(&format!("{SCROLL_MS} / 2")));
    assert!(script.contains(HANDLER));
    assert!(script.contains("requestAnimationFrame"));
}

#[test]
fn a_page_sample_parses_from_the_script_message() {
    let text = r#"{"ttfb_ms":1.5,"dcl_ms":2,"load_ms":3,"resources":4,"bytes":5,
        "settle_ticks":6,"settle_max_gap_ms":7,"intervals":[16.7,17],"scroller":"HTML"}"#;
    let s: PageSample = serde_json::from_str(text).unwrap();
    assert_eq!((s.resources, s.intervals.len()), (4, 2));
}
