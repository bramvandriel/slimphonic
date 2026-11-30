//! The basic chain, one frame at a time: Polarity -> Swap -> Width -> Pan. Every skip and
//! fade decision is taken per frame, so the output never depends on where the host cuts blocks.

use biquad::OnePoleSmoother;
use stereo::{image_gains, mid_side};

/// A switch's crossfade between its two states (old and new mixed linearly).
const SWITCH_FADE_MS: f32 = 5.0;
/// The glide of Width and of the pan gains.
const GLIDE_MS: f32 = 10.0;

/// What the basic controls ask for, in the user's units made plain.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct BasicSettings {
    /// The side multiplier: Width / 100.
    pub width: f32,
    /// -1 (left) ..= 1 (right).
    pub pan: f32,
    pub swap: bool,
    pub polarity_l: bool,
    pub polarity_r: bool,
}

impl Default for BasicSettings {
    fn default() -> Self {
        Self {
            width: 1.0,
            pan: 0.0,
            swap: false,
            polarity_l: false,
            polarity_r: false,
        }
    }
}

/// A linear 0..1 ramp towards 0 or 1 that lands exactly on its end.
#[derive(Clone, Copy)]
struct Fade {
    pos: f32,
    target: f32,
    step: f32,
}

impl Fade {
    fn new(on: bool, sample_rate: f32) -> Self {
        let target = on as u8 as f32;
        Self {
            pos: target,
            target,
            step: 1000.0 / (SWITCH_FADE_MS * sample_rate),
        }
    }

    fn set(&mut self, on: bool) {
        self.target = on as u8 as f32;
    }

    fn snap(&mut self) {
        self.pos = self.target;
    }

    #[inline]
    fn tick(&mut self) -> f32 {
        if self.pos < self.target {
            self.pos = (self.pos + self.step).min(self.target);
        } else if self.pos > self.target {
            self.pos = (self.pos - self.step).max(self.target);
        }
        self.pos
    }
}

pub struct BasicChain {
    swap: Fade,
    polarity_l: Fade,
    polarity_r: Fade,
    width: OnePoleSmoother,
    /// The four output gains of the pan stage: left to left, left to right, right to left,
    /// right to right. The gains glide, not the knob (the constant-power law is steep at
    /// the edge).
    pan: [OnePoleSmoother; 4],
}

impl BasicChain {
    /// A chain standing at `settings`, nothing gliding.
    pub fn new(sample_rate: f32, settings: &BasicSettings) -> Self {
        let glide = |v: f32| OnePoleSmoother::new(v, GLIDE_MS, sample_rate);
        let (a, b, c, d) = image_gains(settings.pan, -1.0, 1.0);
        Self {
            swap: Fade::new(settings.swap, sample_rate),
            polarity_l: Fade::new(settings.polarity_l, sample_rate),
            polarity_r: Fade::new(settings.polarity_r, sample_rate),
            width: glide(settings.width),
            pan: [glide(a), glide(b), glide(c), glide(d)],
        }
    }

    /// Sets the targets; the stages glide or fade there from the next frame.
    pub fn set_targets(&mut self, settings: &BasicSettings) {
        self.swap.set(settings.swap);
        self.polarity_l.set(settings.polarity_l);
        self.polarity_r.set(settings.polarity_r);
        self.width.set_target(settings.width);
        let (a, b, c, d) = image_gains(settings.pan, -1.0, 1.0);
        for (smoother, gain) in self.pan.iter_mut().zip([a, b, c, d]) {
            smoother.set_target(gain);
        }
    }

    /// Everything stands at its target at once (reset, activation, a loaded state).
    pub fn snap(&mut self) {
        self.swap.snap();
        self.polarity_l.snap();
        self.polarity_r.snap();
        self.width.snap(self.width.target());
        for smoother in &mut self.pan {
            smoother.snap(smoother.target());
        }
    }

    #[inline]
    pub fn tick(&mut self, mut l: f32, mut r: f32) -> (f32, f32) {
        let (swap, pol_l, pol_r) = (
            self.swap.tick(),
            self.polarity_l.tick(),
            self.polarity_r.tick(),
        );
        if pol_l != 0.0 || pol_r != 0.0 {
            // Old gain +1, new gain -1, mixed linearly.
            l *= 1.0 - 2.0 * pol_l;
            r *= 1.0 - 2.0 * pol_r;
        }
        if swap != 0.0 {
            (l, r) = (l * (1.0 - swap) + r * swap, r * (1.0 - swap) + l * swap);
        }

        let (l, r) = mid_side::side_step(l, r, self.width.tick_arriving());

        let [ll, lr, rl, rr] = self.pan.each_mut().map(|g| g.tick_arriving());
        if (ll, lr, rl, rr) == (1.0, 0.0, 0.0, 1.0) {
            return (l, r);
        }
        (l * ll + r * rl, l * lr + r * rr)
    }
}
