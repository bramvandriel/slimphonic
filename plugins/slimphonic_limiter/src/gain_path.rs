//! One channel of the Limiter's ceiling-holding gain path (`docs`: plan 1.2): the audio
//! delay, the detector, the held minimum, the upward-only release and the average.
//!
//! Frame `n` of the path: the detector's reading for input `n - 8` gives a required gain
//! `g(n)`; the minimum over the last `N` of them is `m(n)`; the release makes
//! `r(n) = min(m(n), r(n-1) * exp(-1 / (release * fs)))` (a one-pole fall towards 0 dB,
//! never below `m`), snapped to 0 above -1e-6 dB; the mean of the last `N` of `r` is the
//! gain in dB, applied to the input `N - 1 + 8` frames old, i.e. the one whose `g` it
//! was held for. Every `m(k)` of that mean has a window containing that frame, so the
//! mean is at or below its required gain.

use dynamics_core::{GainComputer, MovingAverage, PeakHoldWindow, MIN_GAIN_DB};
use loudness::TruePeak;

/// Frames between a sample entering and its detector reading (`TruePeak`'s group delay,
/// kept with True Peak off too so the toggle never changes the latency).
pub const DETECTOR_DELAY: usize = TruePeak::GROUP_DELAY_FRAMES;

/// Releases below this many dB under 0 snap to 0, so the gain returns to exactly 1.
const SNAP_DB: f64 = -1e-6;

/// The ceiling's curve, with the linear level below which the gain is 0 without a `log10`.
#[derive(Clone, Copy)]
pub struct Curve {
    computer: GainComputer,
    /// A little under the knee's lower edge, so skipping the `log10` never changes a result.
    below_linear: f32,
}

impl Curve {
    pub fn new(ceiling_db: f32, knee_db: f32) -> Self {
        let edge_db = ceiling_db - knee_db.max(0.0) / 2.0;
        Self {
            computer: GainComputer::limiter(ceiling_db, knee_db),
            below_linear: decibel::db_to_gain(edge_db) * 0.999,
        }
    }

    /// The gain (dB) a frame at `level` (linear) needs, in `MIN_GAIN_DB..=0`; a non-finite
    /// level counts as the lowest gain, so it cannot poison the minimum and average.
    pub fn required_db(&self, level: f32) -> f64 {
        if level < self.below_linear {
            return 0.0;
        }
        let gain = self.computer.gain_db(decibel::gain_to_db(level)) as f64;
        if gain.is_nan() {
            MIN_GAIN_DB
        } else {
            gain.clamp(MIN_GAIN_DB, 0.0)
        }
    }
}

pub struct Channel {
    /// The sanitised input, `ring[pos]` the newest.
    ring: Vec<f32>,
    pos: usize,
    detector: TruePeak,
    hold: PeakHoldWindow,
    average: MovingAverage,
    released: f64,
    /// Frames of delay applied to the audio: `N - 1 + 8`.
    delay: usize,
}

impl Channel {
    /// Everything a lookahead of up to `max_n` frames needs, allocated here only.
    pub fn new(max_n: usize) -> Self {
        Self {
            ring: vec![0.0; max_n + DETECTOR_DELAY],
            pos: 0,
            detector: TruePeak::new(),
            hold: PeakHoldWindow::new(max_n),
            average: MovingAverage::new(max_n),
            released: 0.0,
            delay: DETECTOR_DELAY,
        }
    }

    /// Latches the lookahead to `n` frames and forgets everything.
    pub fn latch(&mut self, n: usize) {
        debug_assert!(
            n + DETECTOR_DELAY <= self.ring.len(),
            "lookahead past the delay line"
        );
        self.delay = n - 1 + DETECTOR_DELAY;
        self.hold.set_len(n);
        self.average.set_len(n);
        self.reset();
    }

    pub fn reset(&mut self) {
        self.ring.fill(0.0);
        self.pos = 0;
        self.detector.reset();
        self.hold.reset();
        self.average.reset();
        self.released = 0.0;
    }

    fn tap(&self, back: usize) -> f32 {
        let len = self.ring.len();
        self.ring[(self.pos + len - back) % len]
    }

    /// Takes one input sample (an inf or NaN counts as silence, so it cannot poison the
    /// gain) and returns this frame's required gain in dB, from the sample 8 frames ago.
    /// The detector always runs, so a True Peak switch never meets a stale history.
    pub fn required_db(&mut self, x: f32, true_peak: bool, curve: &Curve) -> f64 {
        let x = if x.is_finite() { x } else { 0.0 };
        self.pos = (self.pos + 1) % self.ring.len();
        self.ring[self.pos] = x;
        let peak = self.detector.push(x);
        let level = if true_peak {
            peak
        } else {
            self.tap(DETECTOR_DELAY).abs()
        };
        curve.required_db(level)
    }

    /// Holds, releases and averages the required gain `g` (already linked); returns the
    /// gain in dB to apply to [`Self::delayed`]. `release_coef` is the one-pole factor.
    pub fn smooth(&mut self, g: f64, release_coef: f64) -> f64 {
        let held = self.hold.push(g);
        let mut released = held.min(self.released * release_coef);
        if released > SNAP_DB {
            released = 0.0;
        }
        self.released = released;
        self.average.push(released)
    }

    /// The input the gain returned by `smooth` belongs to.
    pub fn delayed(&self) -> f32 {
        self.tap(self.delay)
    }
}
