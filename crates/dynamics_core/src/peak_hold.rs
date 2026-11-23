/// The minimum of the last N values (the Limiter's held gain, in dB): a fixed
/// monotonic queue, so the whole window is never rescanned and nothing allocates
/// after [`PeakHoldWindow::new`].
///
/// Work of one [`PeakHoldWindow::push`]: at most one expiry pop, at most `N - 1`
/// back pops and one insert, so never more than `N + 1` queue operations (amortised
/// 2). `N` is latched through [`Self::set_len`], which resets.
pub struct PeakHoldWindow {
    /// Frame numbers of the queued values, oldest first, as a ring.
    indices: Vec<u64>,
    values: Vec<f64>,
    head: usize,
    len: usize,
    /// The frame number the next push gets.
    next: u64,
    window: usize,
    #[cfg(test)]
    last_ops: u32,
}

impl PeakHoldWindow {
    /// A window of up to `capacity` values, set to its full length.
    pub fn new(capacity: usize) -> Self {
        assert!(capacity > 0);
        Self {
            indices: vec![0; capacity],
            values: vec![0.0; capacity],
            head: 0,
            len: 0,
            next: 0,
            window: capacity,
            #[cfg(test)]
            last_ops: 0,
        }
    }

    /// Latches the window to `n` values and forgets everything pushed.
    pub fn set_len(&mut self, n: usize) {
        debug_assert!(
            (1..=self.indices.len()).contains(&n),
            "window {n} outside 1..={}",
            self.indices.len()
        );
        self.window = n.clamp(1, self.indices.len());
        self.reset();
    }

    pub fn reset(&mut self) {
        self.head = 0;
        self.len = 0;
        self.next = 0;
        #[cfg(test)]
        {
            self.last_ops = 0;
        }
    }

    /// Queue operations the last push did (the bound is `N + 1`).
    #[cfg(test)]
    pub fn last_push_ops(&self) -> u32 {
        self.last_ops
    }

    /// Adds a value and returns the minimum of the last N, this one included.
    pub fn push(&mut self, value: f64) -> f64 {
        let cap = self.indices.len();
        #[cfg(test)]
        let mut ops = 0;
        // Only the front can have expired: one frame leaves per push.
        if self.len > 0 && self.indices[self.head] + self.window as u64 <= self.next {
            self.head = (self.head + 1) % cap;
            self.len -= 1;
            #[cfg(test)]
            {
                ops += 1;
            }
        }
        // A value at or above the new one can never be the minimum again.
        while self.len > 0 {
            let back = (self.head + self.len - 1) % cap;
            if self.values[back] < value {
                break;
            }
            self.len -= 1;
            #[cfg(test)]
            {
                ops += 1;
            }
        }
        let slot = (self.head + self.len) % cap;
        self.indices[slot] = self.next;
        self.values[slot] = value;
        self.len += 1;
        self.next += 1;
        #[cfg(test)]
        {
            self.last_ops = ops + 1;
        }
        self.values[self.head]
    }
}
