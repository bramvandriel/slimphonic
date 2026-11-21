use super::*;

/// 120 BPM: one tick is 1/48 s of song time.
const TICK_SECS: f64 = 60.0 / 120.0 / 24.0;

/// A small deterministic noise source (xorshift), uniform in -1..1.
struct Noise(u64);

impl Noise {
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 52) as f64 - 1.0
    }
}

/// The plant: our position advances at `1 + trim` song seconds per second, the clock at
/// `1 + mismatch`; each tick's arrival has `jitter_secs` of uniform noise on it.
struct Run {
    lock: PhaseLock,
    /// True phase error: clock minus ours, in seconds.
    error: f64,
    mismatch: f64,
    jitter_secs: f64,
    noise: Noise,
    time: f64,
    reanchors: Vec<f64>,
    /// (time, true error, trim) after each tick.
    trace: Vec<(f64, f64, f64)>,
}

impl Run {
    fn new(error: f64, mismatch: f64) -> Self {
        Self {
            lock: PhaseLock::default(),
            error,
            mismatch,
            jitter_secs: 0.001,
            noise: Noise(0x9E37_79B9_7F4A_7C15),
            time: 0.0,
            reanchors: Vec::new(),
            trace: Vec::new(),
        }
    }

    fn ticks(&mut self, secs: f64) {
        for _ in 0..(secs / TICK_SECS) as usize {
            // The arrival's jitter moves where our position is read, not the clock's.
            let measured = self.error - self.jitter_secs * self.noise.next();
            if self.lock.update(measured, TICK_SECS, REANCHOR_SECS) {
                self.reanchors.push(self.time);
                // The re-anchor puts us on the clock's position.
                self.error = 0.0;
            }
            self.error += TICK_SECS * (self.mismatch - self.lock.trim());
            self.time += TICK_SECS;
            self.trace.push((self.time, self.error, self.lock.trim()));
        }
    }

    fn after(&self, secs: f64) -> impl Iterator<Item = &(f64, f64, f64)> {
        self.trace.iter().filter(move |p| p.0 > secs)
    }
}

#[test]
fn a_clock_0_02_bpm_faster_is_followed_within_a_millisecond_with_a_calm_trim() {
    let mismatch = 0.02 / 120.0;
    let mut run = Run::new(0.0, mismatch);
    run.ticks(300.0);
    assert!(run.reanchors.is_empty());
    let worst = run.after(10.0).map(|p| p.1.abs()).fold(0.0, f64::max);
    assert!(worst < 0.001, "error after 10 s: {} ms", worst * 1e3);
    let settled: Vec<f64> = run.after(60.0).map(|p| p.2).collect();
    let (low, high) = settled
        .iter()
        .fold((f64::MAX, f64::MIN), |(l, h), &u| (l.min(u), h.max(u)));
    let mean = settled.iter().sum::<f64>() / settled.len() as f64;
    assert!((mean - mismatch).abs() < 2e-5, "trim {:.4} %", mean * 100.0);
    assert!(high - low < 1e-4, "wobble {:.4} %", (high - low) * 100.0);
}

#[test]
fn a_5_ms_error_with_equal_tempos_closes_in_a_few_seconds_without_overshoot() {
    let mut run = Run::new(0.005, 0.0);
    run.ticks(30.0);
    let open = run
        .trace
        .iter()
        .filter(|p| p.1.abs() > 0.001)
        .map(|p| p.0)
        .fold(0.0, f64::max);
    assert!((1.0..4.0).contains(&open), "within 1 ms at {open} s");
    let overshoot = -run.trace.iter().map(|p| p.1).fold(f64::MAX, f64::min);
    assert!(overshoot < 0.001, "overshoot {} ms", overshoot * 1e3);
    assert!(run.after(10.0).all(|p| p.1.abs() < 0.001));
}

#[test]
fn a_200_ms_error_asks_for_one_re_anchor_and_not_again_within_a_second() {
    let mut lock = PhaseLock::default();
    assert!(
        lock.update(0.2, TICK_SECS, REANCHOR_SECS),
        "a jump is re-anchored"
    );
    assert_eq!(lock.trim(), 0.0);
    // The anchor did not take: the error stays, and the lock sits still for a second.
    let mut asked_at = None;
    for i in 1..=200 {
        if lock.update(0.2, TICK_SECS, REANCHOR_SECS) {
            asked_at = Some(i as f64 * TICK_SECS);
            break;
        }
        assert_eq!(lock.trim(), 0.0, "no trim while it waits");
    }
    let asked_at = asked_at.expect("asks again once the wait is over");
    assert!((1.0..1.1).contains(&asked_at), "{asked_at}");
}

#[test]
fn the_trim_clamps_at_half_a_percent_and_recovers_without_a_long_tail() {
    let mut run = Run::new(0.0, 0.01);
    run.ticks(4.0);
    assert!(run.reanchors.is_empty());
    let trim = run.lock.trim();
    assert!((trim - MAX_TRIM).abs() < 1e-12, "{trim}");
    let drift = run.error;
    assert!(drift > 0.01, "the error grew while it was clamped: {drift}");
    // The mismatch goes away; the integral did not wind up behind the clamp.
    run.mismatch = 0.0;
    run.ticks(30.0);
    let overshoot = -run.trace.iter().map(|p| p.1).fold(f64::MAX, f64::min);
    assert!(overshoot < 0.005, "overshoot {} ms", overshoot * 1e3);
    assert!(run
        .after(15.0)
        .all(|p| p.1.abs() < 0.001 && p.2.abs() < 5e-4));
}

#[test]
fn a_reset_forgets_the_trim_and_the_smoothed_error() {
    let mut run = Run::new(0.004, 0.0);
    run.ticks(1.0);
    assert!(run.lock.trim() != 0.0);
    run.lock.reset();
    assert_eq!(run.lock.trim(), 0.0);
    // A fresh start takes the first error as it is, not averaged with the old one.
    run.lock.update(-0.002, TICK_SECS, REANCHOR_SECS);
    assert!(run.lock.trim() < 0.0);
}

#[test]
fn the_phase_wraps_into_minus_half_to_plus_half_a_beat() {
    for (beats, wrapped) in [
        (0.0, 0.0),
        (0.2, 0.2),
        (-0.2, -0.2),
        (0.5, 0.5),
        (-0.5, 0.5),
        (0.7, -0.3),
        (-0.7, 0.3),
        (8.0, 0.0),
        (-8.0, 0.0),
        (8.1, 0.1),
        (-15.9, 0.1),
        (16.5, 0.5),
    ] {
        let got = wrap_beat_phase(beats);
        assert!(
            (got - wrapped).abs() < 1e-9,
            "{beats} -> {got}, wanted {wrapped}"
        );
    }
}

#[test]
fn the_reanchor_limit_stays_within_a_quarter_of_a_beat() {
    assert_eq!(reanchor_limit_secs(0.5), REANCHOR_SECS);
    assert!((reanchor_limit_secs(0.1) - 0.025).abs() < 1e-12);
}

#[test]
fn a_phase_wraps_to_half_its_period_either_way() {
    for (beats, wrapped) in [(0.0, 0.0), (3.0, -1.0), (-3.0, 1.0), (2.0, 2.0), (9.5, 1.5)] {
        let got = wrap_phase(beats, 4.0);
        assert!(
            (got - wrapped).abs() < 1e-9,
            "{beats} -> {got}, wanted {wrapped}"
        );
    }
}
