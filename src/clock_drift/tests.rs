use super::*;

const RATE: u32 = 48_000;

/// A deterministic jitter source: scheduling delays of 0 to `max_ns`.
pub(crate) struct Jitter {
    state: u64,
    max_ns: u64,
}

impl Jitter {
    pub(crate) fn new(seed: u64, max_ns: u64) -> Self {
        Self {
            state: seed.wrapping_mul(6364136223846793005).wrapping_add(1),
            max_ns,
        }
    }

    pub(crate) fn next_ns(&mut self) -> i64 {
        self.state = self
            .state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        if self.max_ns == 0 {
            return 0;
        }
        ((self.state >> 33) % self.max_ns) as i64
    }
}

/// When frame `frame` of a stream starting at `t0_ns` and running `ppm`
/// fast is heard or captured, exactly.
pub(crate) fn true_wall_ns(t0_ns: i64, frame: u64, rate: u32, ppm: f64) -> f64 {
    t0_ns as f64 + frame as f64 * 1e9 / (rate as f64 * (1.0 + ppm * 1e-6))
}

/// `seconds` of blocks of `block` frames into a fresh estimator; the last
/// fit.
fn run(ppm: f64, block: u64, seconds: f64, jitter: &mut Jitter) -> DriftFit {
    run_with(Reduce::Median, ppm, block, seconds, jitter)
}

fn run_with(reduce: Reduce, ppm: f64, block: u64, seconds: f64, jitter: &mut Jitter) -> DriftFit {
    let mut estimator = DriftEstimator::new(RATE, reduce);
    let mut last = None;
    let mut frame = 0;
    while (frame as f64) < seconds * RATE as f64 {
        let wall = true_wall_ns(1_000_000_000, frame, RATE, ppm) as i64 + jitter.next_ns();
        if let Some(fit) = estimator.observe(frame, wall) {
            last = Some(fit);
        }
        frame += block;
    }
    last.expect("a fit")
}

#[test]
fn a_steady_stream_measures_its_rate_exactly() {
    for ppm in [0.0, 100.0, -80.0, 400.0] {
        let fit = run(ppm, 480, 30.0, &mut Jitter::new(1, 0));
        assert!(fit.converged);
        assert!((fit.ppm() - ppm).abs() < 0.01, "{ppm}: {}", fit.ppm());
        // The line places frames where they really were.
        let frame = fit.ref_frame;
        let error = fit.wall_ns_at(frame as f64) - true_wall_ns(1_000_000_000, frame, RATE, ppm);
        assert!(error.abs() < 100.0, "{ppm}: {error} ns off");
    }
}

/// Late wakeups of up to 2 ms on every block: either reduction and the
/// two-minute fit still pin the rate within a ppm (the lower envelope,
/// for one-sided lateness, far closer), and a clock that doesn't drift
/// never reads as one that does.
#[test]
fn jitter_leaves_the_rate_within_a_ppm() {
    for (seed, ppm) in [(1, 0.0), (2, 100.0), (3, -80.0), (4, 0.0), (5, 0.0)] {
        let input = |reduce| run_with(reduce, ppm, 480, 150.0, &mut Jitter::new(seed, 2_000_000));
        let (median, envelope) = (input(Reduce::Median), input(Reduce::LowerEnvelope));
        assert!((median.ppm() - ppm).abs() < 1.0, "{ppm}: {}", median.ppm());
        assert!(
            (envelope.ppm() - ppm).abs() < 0.3,
            "{ppm}: {}",
            envelope.ppm()
        );
        let output = run(0.0, 256, 150.0, &mut Jitter::new(seed + 10, 2_000_000));
        for fit in [median, envelope] {
            let relative = relative_drift(&output, &fit).unwrap();
            assert_eq!(relative.is_significant(), ppm != 0.0, "{relative:?}");
        }
    }
}

/// A stalled capture thread catching up: a few late reads in a row, each
/// less late, then on time again. Not a new timeline.
#[test]
fn a_stall_that_catches_up_is_no_jump() {
    let mut estimator = DriftEstimator::new(RATE, Reduce::LowerEnvelope);
    let mut last = None;
    for block in 0..6000u64 {
        let frame = block * 480;
        // A 40 ms stall at block 3000: that read and the next few (the
        // server had them ready) all return late, by less each time.
        let late = match block {
            3000..=3006 => (3007 - block) as f64 * 6e6,
            _ => 0.0,
        };
        let wall = (true_wall_ns(0, frame, RATE, 20.0) + late) as i64;
        if let Some(fit) = estimator.observe(frame, wall) {
            last = Some(fit);
        }
    }
    let fit = last.unwrap();
    assert_eq!(fit.epoch, 0);
    assert!((fit.ppm() - 20.0).abs() < 0.01, "{}", fit.ppm());
}

#[test]
fn the_slope_waits_for_a_long_enough_window() {
    let fit = run(100.0, 480, 2.0, &mut Jitter::new(1, 0));
    assert!(!fit.converged, "two seconds don't measure a rate");
    assert!(relative_drift(&fit, &fit).is_none());
    // ...but the line already follows it, so its newest point is right.
    let error = fit.wall_ns_at(fit.ref_frame as f64)
        - true_wall_ns(1_000_000_000, fit.ref_frame, RATE, 100.0);
    assert!(error.abs() < 100.0, "{error} ns off");
}

/// A jump (an xrun: frames lost) starts a new line after a few blocks,
/// keeping the measured rate; a single wild block is ignored.
#[test]
fn a_jump_is_a_new_timeline_and_an_outlier_is_ignored() {
    let mut estimator = DriftEstimator::new(RATE, Reduce::Median);
    let ppm = 100.0;
    let mut fit = None;
    let mut feed = |estimator: &mut DriftEstimator, frame: u64, offset_ns: f64| {
        let wall = (true_wall_ns(0, frame, RATE, ppm) + offset_ns) as i64;
        if let Some(f) = estimator.observe(frame, wall) {
            fit = Some(f);
        }
        fit
    };
    let mut frame = 0;
    while frame < 20 * RATE as u64 {
        feed(&mut estimator, frame, 0.0);
        frame += 480;
    }
    // One block 30 ms late: dropped.
    feed(&mut estimator, frame, 30e6);
    frame += 480;
    let mut last = None;
    for _ in 0..200 {
        last = feed(&mut estimator, frame, 0.0);
        frame += 480;
    }
    let before = last.unwrap();
    assert_eq!(before.epoch, 0);
    assert!((before.ppm() - ppm).abs() < 0.01);
    // 50 ms of input lost: every later frame comes 50 ms later.
    for _ in 0..100 {
        last = feed(&mut estimator, frame, 50e6);
        frame += 480;
    }
    let after = last.unwrap();
    assert_eq!(after.epoch, 1, "a new timeline");
    assert!(after.converged, "the rate carries over");
    assert!((after.ppm() - ppm).abs() < 0.01);
    let error = after.wall_ns_at(frame as f64) - (true_wall_ns(0, frame, RATE, ppm) + 50e6);
    assert!(error.abs() < 1000.0, "{error} ns off on the new line");
}

#[test]
fn two_lines_map_an_output_frame_onto_the_input_frame_captured_with_it() {
    let output = run(0.0, 256, 30.0, &mut Jitter::new(1, 0));
    let input = run(50.0, 480, 30.0, &mut Jitter::new(1, 0));
    let relative = relative_drift(&output, &input).unwrap();
    assert!((relative.ppm - 50.0).abs() < 0.01);
    // Both started at the same instant: output frame n was heard when the
    // input had captured n * (1 + 50 ppm) frames.
    let n = 20 * RATE as u64;
    let expected = n as f64 * relative.ratio();
    assert!((input_frame_at(&output, &input, n) - expected).abs() < 0.01);
}

#[test]
fn the_cell_hands_over_the_fit() {
    let cell = DriftCell::default();
    assert_eq!(cell.read(), None);
    let fit = run(12.5, 480, 10.0, &mut Jitter::new(1, 0));
    cell.publish(&fit);
    assert_eq!(cell.read(), Some(fit));
}

/// The writer thread's per-block work allocates and frees nothing.
#[test]
fn observing_never_allocates() {
    let mut estimator = DriftEstimator::new(RATE, Reduce::Median);
    let cell = DriftCell::default();
    let mut jitter = Jitter::new(3, 1_000_000);
    let before = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    let mut frame = 0;
    while frame < 70 * RATE as u64 {
        let wall = true_wall_ns(0, frame, RATE, 30.0) as i64 + jitter.next_ns();
        if let Some(fit) = estimator.observe(frame, wall) {
            cell.publish(&fit);
        }
        frame += 128;
    }
    assert_eq!(
        (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count()
        ),
        before
    );
}

/// A capture device read like libpulse on PipeWire (`CaptureLatency`'s
/// doc): reads late by a quantum sawtooth the reported latency follows,
/// plus an error of the report alone, through a `DriftEstimator` and a
/// `CaptureLatency` as the capture thread runs them.
struct PulseLikeReads {
    estimator: DriftEstimator,
    latency: CaptureLatency,
    end: u64,
    /// Input lost so far: frame `end` was captured this much later.
    lost_ns: f64,
    /// The report's error at a number of seconds into the stream.
    report_error: fn(f64) -> f64,
}

const READ_BLOCK: u64 = 480;
const CAPTURE_LATENCY_NS: f64 = 4_000_000.0;
const CAPTURE_PPM: f64 = 50.0;

/// The report's error as measured live: about 15 s of settling 2.5 ms
/// low, then a ±1.5 ms sawtooth repeating every 27 s.
fn live_like_report_error(s: f64) -> f64 {
    if s < 15.0 {
        -2_500_000.0
    } else {
        1_500_000.0 * (2.0 * (s / 27.0).fract() - 1.0)
    }
}

impl PulseLikeReads {
    fn new() -> Self {
        Self {
            estimator: DriftEstimator::new(RATE, Reduce::LowerEnvelope),
            latency: CaptureLatency::new(RATE),
            end: 0,
            lost_ns: 0.0,
            report_error: live_like_report_error,
        }
    }

    fn seconds(&self) -> f64 {
        self.end as f64 / RATE as f64
    }

    /// The next read, `extra_late_ns` later than the sawtooth puts it and
    /// its report off by `report_error_ns`: the estimate of frame 0's
    /// capture, and the truth in the same local form.
    fn read_with(&mut self, extra_late_ns: f64, report_error_ns: f64) -> (Option<i64>, f64) {
        self.end += READ_BLOCK;
        let capture = true_wall_ns(0, self.end, RATE, CAPTURE_PPM) + self.lost_ns;
        let late = ((self.end / READ_BLOCK) % 7) as f64 * 700_000.0 + extra_late_ns;
        let read_ns = (capture + CAPTURE_LATENCY_NS + late) as i64;
        let _ = self.estimator.observe(self.end, read_ns);
        let reported = (CAPTURE_LATENCY_NS + late + report_error_ns) as i64;
        let estimate = self.latency.observe(
            self.estimator.line_at(self.end),
            self.end,
            read_ns,
            reported,
            READ_BLOCK,
        );
        (estimate, capture - self.end as f64 * 1e9 / RATE as f64)
    }

    /// A read whose report is off by `report_error`.
    fn read(&mut self) -> (Option<i64>, f64) {
        self.read_with(0.0, (self.report_error)(self.seconds()))
    }

    /// Reads until `seconds` of input; the worst error from `from_s` on.
    fn read_until(&mut self, seconds: f64, from_s: f64) -> f64 {
        let mut worst: f64 = 0.0;
        while self.seconds() < seconds {
            let (estimate, truth) = self.read();
            if self.seconds() >= from_s {
                worst = worst.max((estimate.expect("an estimate") as f64 - truth).abs());
            }
        }
        worst
    }
}

/// The report's wander, as measured live, averages out: never further
/// off than the report itself while the stream settles, and within
/// 0.1 ms once the settling has left the two-minute window, where the
/// raw `read - reported` stays off by up to 1.5 ms.
#[test]
fn the_capture_latency_averages_out_a_wandering_report() {
    let mut reads = PulseLikeReads::new();
    assert_eq!(reads.read().0, None, "no line yet");
    let early = reads.read_until(120.0, 1.0);
    assert!(
        early < 2_600_000.0,
        "{early} ns off in the first two minutes"
    );
    reads.read_until(135.0, 135.0);
    let settled = reads.read_until(400.0, 135.0);
    assert!(settled < 100_000.0, "{settled} ns off once settled");
}

/// The stream's first 20 s leave the average as soon as 20 more are in.
#[test]
fn the_capture_latency_drops_the_settling_seconds() {
    let mut reads = PulseLikeReads::new();
    reads.report_error = |s| if s < 20.0 { 3_000_000.0 } else { 0.0 };
    let before = reads.read_until(39.9, 39.0);
    assert!(before > 1_000_000.0, "{before} ns off: still averaged in");
    let after = reads.read_until(60.0, 41.0);
    assert!(after < 20_000.0, "{after} ns off once dropped");
}

/// A timeline break (50 ms of input lost): the line stands until the
/// estimator confirms the jump, then no estimate until the new line's
/// first point, then the same average on the new line.
#[test]
fn the_capture_latency_carries_over_a_timeline_break() {
    let mut reads = PulseLikeReads::new();
    reads.read_until(150.0, 150.0);
    let before = reads.latency.mean_ns().unwrap();
    reads.lost_ns = 50e6;
    let (mut stale, mut none) = (0, 0);
    loop {
        let (estimate, truth) = reads.read();
        match estimate {
            None => none += 1,
            Some(e) if none == 0 => {
                stale += 1;
                assert!((e as f64 - truth + 50e6).abs() < 200_000.0, "the old line");
            }
            Some(e) => {
                assert!((e as f64 - truth).abs() < 100_000.0, "on the new line");
                break;
            }
        }
    }
    assert!(stale <= 8, "{stale} reads on the old line");
    assert!(none <= 40, "{none} reads without an estimate");
    let after = reads.latency.mean_ns().unwrap();
    assert!(
        (after - before).abs() < 20_000.0,
        "the average carried over"
    );
}

/// A late wakeup (a read 6 ms late, its report following) and a garbled
/// report (500 ms) are left out of the average.
#[test]
fn the_capture_latency_ignores_a_late_read_and_a_garbled_report() {
    let mut reads = PulseLikeReads::new();
    reads.read_until(130.0, 130.0);
    let mean = reads.latency.mean_ns().unwrap();
    let (late, _) = reads.read_with(6_000_000.0, 0.0);
    let (garbled, _) = reads.read_with(0.0, 500e6);
    assert!(late.is_some() && garbled.is_some(), "the line stands");
    assert_eq!(reads.latency.mean_ns().unwrap(), mean);
}
