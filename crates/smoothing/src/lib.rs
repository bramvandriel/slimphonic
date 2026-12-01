//! Parameter smoothing: the one-pole coefficient every smoother and follower derives
//! from a time, and [`OnePoleSmoother`], a parameter glide against zipper noise.

/// The per-sample decay of a one-pole filter whose time constant (the 63 % time) is
/// `time_constant_ms` milliseconds at `sample_rate` Hz: `exp(-1 / (tau * sr))`.
pub fn one_pole_coeff(time_constant_ms: f32, sample_rate: f32) -> f32 {
    (-1.0 / (time_constant_ms * 0.001 * sample_rate)).exp()
}

/// The per-sample step of a one-pole glide that covers 63 % of a jump in `time_secs`
/// seconds: `1 - exp(-1 / (time * sr))`, the form `value += coef * (target - value)` takes.
pub fn one_pole_gain_secs(time_secs: f64, sample_rate: f64) -> f64 {
    1.0 - (-1.0 / (time_secs * sample_rate)).exp()
}

/// A one-pole smoother gliding a parameter toward a target, so a fast
/// knob or automation move doesn't zipper.
#[derive(Clone, Copy)]
pub struct OnePoleSmoother {
    current: f32,
    target: f32,
    /// Set by [`Self::rearm`]: the next [`Self::follow`] jumps instead of gliding.
    rearmed: bool,
    /// Per-sample decay coefficient derived from the time constant —
    /// see [`OnePoleSmoother::new`].
    coeff: f32,
}

/// How close, relative to the target (at least 1, so a target of 0 arrives too), a
/// smoother counts as having reached it ([`OnePoleSmoother::tick_arriving`]).
pub const ARRIVED: f32 = 1e-4;

impl OnePoleSmoother {
    /// `time_constant_ms` is the 63% time constant; 5–20ms kills zipper
    /// noise without sluggishness.
    pub fn new(initial: f32, time_constant_ms: f32, sample_rate: f32) -> Self {
        let coeff = one_pole_coeff(time_constant_ms, sample_rate);
        Self {
            current: initial,
            target: initial,
            rearmed: false,
            coeff,
        }
    }

    pub fn set_target(&mut self, target: f32) {
        self.target = target;
    }

    pub fn target(&self) -> f32 {
        self.target
    }

    /// For activate and reset: the next [`Self::follow`] takes its target at once.
    pub fn rearm(&mut self) {
        self.rearmed = true;
    }

    /// [`Self::set_target`], except the first call after [`Self::rearm`] jumps, so a
    /// state loaded into a fresh instance starts at its value instead of gliding
    /// from the default.
    pub fn follow(&mut self, target: f32) {
        if self.rearmed {
            self.snap(target);
        } else {
            self.set_target(target);
        }
    }

    /// Jumps to a target of 0 once within `epsilon` of it, so a fade-out ends
    /// exactly there instead of chasing the exponential's tail.
    pub fn cut_below(&mut self, epsilon: f32) {
        if self.target == 0.0 && self.current < epsilon {
            self.snap(0.0);
        }
    }

    /// Advances one sample toward `target` and returns the new value.
    #[inline]
    pub fn tick(&mut self) -> f32 {
        self.current = self.target + (self.current - self.target) * self.coeff;
        self.current
    }

    /// [`Self::tick`], except within [`ARRIVED`] of the target it snaps there and returns
    /// it: the exponential stalls some hundred ulps short of its target, so a stage that
    /// skips its work at rest (a gain of exactly 1) would never see it arrive.
    #[inline]
    pub fn tick_arriving(&mut self) -> f32 {
        let value = self.tick();
        if (value - self.target).abs() <= ARRIVED * self.target.abs().max(1.0) {
            self.snap(self.target);
            return self.target;
        }
        value
    }

    /// [`Self::tick`] with the per-sample step capped at `max_step`.
    /// Exponential smoothing's step is proportional to the jump, so a
    /// target that jumps far (a tempo-synced delay snapping between
    /// divisions) moves a delay-line read position fast enough to
    /// pitch-shift audibly ("ticks and high pitched harmonics" while
    /// turning Sync). A bigger jump now just takes longer to settle.
    #[inline]
    pub fn tick_rate_limited(&mut self, max_step: f32) -> f32 {
        let step = (self.target - self.current) * (1.0 - self.coeff);
        self.current += step.clamp(-max_step, max_step);
        self.current
    }

    pub fn value(&self) -> f32 {
        self.current
    }

    /// Jumps straight to `value`, for initialization or a reset.
    pub fn snap(&mut self, value: f32) {
        self.current = value;
        self.target = value;
        self.rearmed = false;
    }
}

#[cfg(test)]
mod tests;
