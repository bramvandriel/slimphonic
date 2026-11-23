/// Fixed-point scale of the running sum: 2^32 per dB.
const SCALE: f64 = 4_294_967_296.0;

/// The gain range the sum is sized for, in dB.
pub const MOVING_AVERAGE_MIN_DB: f64 = -200.0;

/// The mean of the last N dB gains (the Limiter's smoothing), kept as an `i64` sum of
/// values times 2^32, each rounded towards minus infinity. The sum is exact, so it
/// never drifts and is never re-summed; the mean is rounded down too, so it is never
/// above the true mean (the ceiling argument needs "at or below"). For values in
/// `[-200, 0]` the sum stays below `200 * 2^32 * N`, under 2^51 for `N <= 2621`.
/// Nothing allocates after [`MovingAverage::new`]. The window starts as N zeros.
pub struct MovingAverage {
    ring: Vec<i64>,
    pos: usize,
    window: usize,
    sum: i64,
}

impl MovingAverage {
    /// A window of up to `capacity` values, set to its full length.
    pub fn new(capacity: usize) -> Self {
        assert!(capacity > 0);
        Self {
            ring: vec![0; capacity],
            pos: 0,
            window: capacity,
            sum: 0,
        }
    }

    /// Latches the window to `n` values and zeroes it.
    pub fn set_len(&mut self, n: usize) {
        debug_assert!(
            (1..=self.ring.len()).contains(&n),
            "window {n} outside 1..={}",
            self.ring.len()
        );
        self.window = n.clamp(1, self.ring.len());
        self.reset();
    }

    pub fn reset(&mut self) {
        self.ring[..self.window].fill(0);
        self.pos = 0;
        self.sum = 0;
    }

    /// The exact running sum, in 2^-32 dB.
    pub fn fixed_sum(&self) -> i64 {
        self.sum
    }

    /// Adds a value (dB, `-200..=0`) and returns the mean of the last N.
    pub fn push(&mut self, value_db: f64) -> f64 {
        debug_assert!((MOVING_AVERAGE_MIN_DB..=0.0).contains(&value_db));
        let fixed = (value_db.clamp(MOVING_AVERAGE_MIN_DB, 0.0) * SCALE).floor() as i64;
        self.sum += fixed - self.ring[self.pos];
        self.ring[self.pos] = fixed;
        self.pos = (self.pos + 1) % self.window;
        self.sum.div_euclid(self.window as i64) as f64 / SCALE
    }
}
