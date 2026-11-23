use crate::{GainComputer, MovingAverage, PeakHoldWindow};

#[global_allocator]
static ALLOCATOR: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

/// The largest window the Limiter offers: 10 ms at 192 kHz.
const CAPACITY: usize = 1920;
const WINDOWS: [usize; 5] = [1, 2, 7, 480, CAPACITY];

struct Rng(u64);

impl Rng {
    fn unit(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
    /// A gain in `-200..=0`, mostly shallow, sometimes deep.
    fn gain(&mut self) -> f64 {
        let u = self.unit();
        -(u * u * u * 200.0)
    }
}

/// The worst `level + gain - ceiling` measured over the sweep below is 0 dB (the f32 sum
/// rounds back onto the ceiling); the bound is a hair above it for other targets' rounding.
const INFINITE_RATIO_EXCESS_DB: f32 = 1e-6;

#[test]
fn an_infinite_ratio_never_leaves_a_level_above_the_ceiling() {
    let mut worst = f32::NEG_INFINITY;
    for knee in [0.0, 3.0, 12.0] {
        for ceiling in [-1.0, 0.0] {
            let computer = GainComputer::limiter(ceiling, knee);
            for i in 0..=14_400 {
                let level = -120.0 + i as f32 * 0.01;
                let g = computer.gain_db(level);
                worst = worst.max(level + g - ceiling);
                assert!(
                    level + g <= ceiling + INFINITE_RATIO_EXCESS_DB,
                    "knee {knee} level {level}"
                );
                assert!(g <= 0.0);
            }
        }
    }
    println!("[limiter curve] worst excess {worst:e} dB");
}

#[test]
fn below_the_knee_the_gain_is_exactly_zero() {
    for knee in [0.0, 3.0, 12.0] {
        let computer = GainComputer::limiter(-1.0, knee);
        for i in 0..1000 {
            let level = -1.0 - knee / 2.0 - i as f32 * 0.1;
            assert_eq!(computer.gain_db(level), 0.0, "{level}");
        }
    }
}

fn naive_min(history: &[f64], n: usize) -> f64 {
    history[history.len().saturating_sub(n)..]
        .iter()
        .copied()
        .fold(f64::INFINITY, f64::min)
}

#[test]
fn the_peak_hold_window_matches_a_naive_minimum() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for n in WINDOWS {
        let mut w = PeakHoldWindow::new(CAPACITY);
        w.set_len(n);
        let mut history = Vec::new();
        for _ in 0..100_000 {
            let v = rng.gain();
            history.push(v);
            assert_eq!(w.push(v), naive_min(&history, n), "N {n}");
        }
    }
}

#[test]
fn one_push_does_bounded_work() {
    for n in [1, 7, 480, CAPACITY] {
        let mut w = PeakHoldWindow::new(CAPACITY);
        w.set_len(n);
        // N values rising, then one very low one pops every queued entry.
        let mut worst = 0;
        for i in 0..n {
            w.push(-100.0 + i as f64 * 0.01);
            worst = worst.max(w.last_push_ops());
        }
        w.push(-150.0);
        worst = worst.max(w.last_push_ops());
        assert!(worst as usize <= n + 1, "N {n}: {worst}");
        if n > 1 {
            assert!(worst as usize >= n, "the worst push really was the worst");
        }
        let mut rng = Rng(7 + n as u64);
        for _ in 0..50_000 {
            w.push(rng.gain());
            assert!(w.last_push_ops() as usize <= n + 1);
        }
    }
}

#[test]
fn the_peak_hold_window_allocates_nothing_after_new() {
    let mut w = PeakHoldWindow::new(CAPACITY);
    let mut rng = Rng(3);
    let before = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    for n in [1, 480, CAPACITY] {
        w.set_len(n);
        for _ in 0..10_000 {
            w.push(rng.gain());
        }
        w.reset();
    }
    assert_eq!(alloc_counter::thread_alloc_count(), before.0);
    assert_eq!(alloc_counter::thread_free_count(), before.1);
}

#[test]
fn a_reset_peak_hold_window_forgets_its_values() {
    let mut w = PeakHoldWindow::new(8);
    w.set_len(4);
    w.push(-50.0);
    w.reset();
    assert_eq!(w.push(-1.0), -1.0);
}

/// The true mean of the last N values, the window starting as zeros.
fn true_mean(history: &[f64], n: usize) -> f64 {
    let tail = &history[history.len().saturating_sub(n)..];
    tail.iter().sum::<f64>() / n as f64
}

#[test]
fn the_mean_is_never_above_the_true_mean() {
    let mut rng = Rng(0xDEAD_BEEF_1234_5679);
    for n in WINDOWS {
        let mut avg = MovingAverage::new(CAPACITY);
        avg.set_len(n);
        let mut history = Vec::new();
        let mut worst = 0.0f64;
        for _ in 0..100_000 {
            let v = rng.gain();
            history.push(v);
            let mean = avg.push(v);
            let exact = true_mean(&history, n);
            // The reference float sum is good to ~1e-13; rounding to nearest would show.
            assert!(mean <= exact + 1e-11, "N {n}: {mean} above {exact}");
            worst = worst.max(exact - mean);
        }
        assert!(worst < 1e-6, "N {n}: {worst}");
    }
}

#[test]
fn a_million_pushes_do_not_drift() {
    let mut rng = Rng(11);
    let n = 480;
    let mut avg = MovingAverage::new(CAPACITY);
    avg.set_len(n);
    let mut fixed = Vec::new();
    for _ in 0..1_000_000 {
        let v = rng.gain();
        avg.push(v);
        fixed.push((v * 4_294_967_296.0).floor() as i64);
    }
    let resum: i64 = fixed[fixed.len() - n..].iter().sum();
    assert_eq!(avg.fixed_sum(), resum);
}

#[test]
fn the_sum_stays_below_two_to_the_51_at_the_largest_lookahead() {
    let mut avg = MovingAverage::new(CAPACITY);
    for _ in 0..2 * CAPACITY {
        avg.push(-200.0);
    }
    assert!(avg.fixed_sum().unsigned_abs() < 1 << 51);
    // 200 * 2^32 * 1920 = 1.65e15 against 2^51 = 2.25e15.
    assert_eq!(avg.fixed_sum(), -200 * (1i64 << 32) * CAPACITY as i64);
}

#[test]
fn the_moving_average_allocates_nothing_after_new() {
    let mut avg = MovingAverage::new(CAPACITY);
    let mut rng = Rng(5);
    let before = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    for n in [1, 480, CAPACITY] {
        avg.set_len(n);
        for _ in 0..10_000 {
            avg.push(rng.gain());
        }
        avg.reset();
    }
    assert_eq!(alloc_counter::thread_alloc_count(), before.0);
    assert_eq!(alloc_counter::thread_free_count(), before.1);
}

#[test]
fn the_ceiling_argument_holds_on_random_gains() {
    let mut rng = Rng(0x1234_5678_9ABC_DEF1);
    for n in [1, 3, 48, 480] {
        let mut hold = PeakHoldWindow::new(CAPACITY);
        hold.set_len(n);
        let mut avg = MovingAverage::new(CAPACITY);
        avg.set_len(n);
        let mut g = Vec::new();
        let mut released = 0.0f64;
        for k in 0..200_000 {
            // Mostly quiet, with bursts of required reduction.
            let v = if rng.unit() < 0.02 { rng.gain() } else { 0.0 };
            g.push(v);
            let m = hold.push(v);
            released = (released + 0.01).min(0.0);
            let r = m.min(released);
            released = r;
            let a = avg.push(r);
            if k + 1 >= n {
                assert!(
                    a <= g[k + 1 - n] + 1e-9,
                    "N {n} frame {k}: average {a} above the needed {}",
                    g[k + 1 - n]
                );
            }
        }
    }
}
