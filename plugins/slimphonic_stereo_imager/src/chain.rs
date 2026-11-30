//! The whole chain, one frame at a time: Polarity -> Swap -> Delay L / R -> Stereoize ->
//! the side stage (Mid gain, one side multiplier, the bands) -> Pan / Dual pan -> Rotation ->
//! Output -> Solo. Every skip and fade decision is taken per frame, so the output never
//! depends on where the host cuts blocks.

use crate::stages::{Bands, Delay, Fade, Switch, GLIDE_MS};
use biquad::OnePoleSmoother;
use stereo::{image_gains, mid_side, rotate, Stereoize};

/// A switch's crossfade between its two states (old and new mixed linearly).
const SWITCH_FADE_MS: f32 = 5.0;

/// What the controls ask for, in plain units (gains linear, angles in radians).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Settings {
    /// The side multiplier: Width / 100.
    pub width: f32,
    /// -1 (left) ..= 1 (right).
    pub pan: f32,
    pub swap: bool,
    pub polarity_l: bool,
    pub polarity_r: bool,
    pub mid_gain: f32,
    pub side_gain: f32,
    /// 0 Off, 1 Mid, 2 Side, 3 Left, 4 Right.
    pub solo: u8,
    /// The two channels' positions, -1 ..= 1.
    pub positions: [f32; 2],
    pub rotation: f32,
    pub delay_ms: [f32; 2],
    pub band_widths: [f32; 3],
    pub splits_hz: [f32; 2],
    /// 0..=1.
    pub stereoize: f32,
    pub output: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            width: 1.0,
            pan: 0.0,
            swap: false,
            polarity_l: false,
            polarity_r: false,
            mid_gain: 1.0,
            side_gain: 1.0,
            solo: 0,
            positions: [-1.0, 1.0],
            rotation: 0.0,
            delay_ms: [0.0; 2],
            band_widths: [1.0; 3],
            splits_hz: [120.0, 3000.0],
            stereoize: 0.0,
            output: 1.0,
        }
    }
}

impl Settings {
    fn pan_gains(&self) -> [f32; 4] {
        let (a, b, c, d) = image_gains(self.pan, self.positions[0], self.positions[1]);
        [a, b, c, d]
    }
}

pub struct Chain {
    sample_rate: f32,
    swap: Fade,
    polarity: [Fade; 2],
    delays: [Delay; 2],
    stereoize: Stereoize,
    /// The square root of the amount: Stereoize's gain is 0.8 times it, and gliding the gain
    /// (not the amount) lands on 0 without a step.
    stereoize_gain: OnePoleSmoother,
    /// Stereoize holds state (its amount is or was away from 0).
    stereoize_live: bool,
    mid_gain: OnePoleSmoother,
    side_gain: OnePoleSmoother,
    width: OnePoleSmoother,
    bands: Bands,
    /// The four output gains of the pan stage: left to left, left to right, right to left,
    /// right to right. The gains glide, not the knob (the constant-power law is steep at
    /// the edge).
    pan: [OnePoleSmoother; 4],
    rotation: OnePoleSmoother,
    output: OnePoleSmoother,
    solo: Switch<u8>,
    /// The last targets are the defaults.
    defaults: bool,
    /// Every stage stands at its default and settled: a frame is the input, bar the delay
    /// lines' writes. Never true while a target is away from its default.
    idle: bool,
}

impl Chain {
    /// A chain standing at `s`, nothing gliding. Allocates (the delay lines, Stereoize).
    pub fn new(sample_rate: f32, s: &Settings) -> Self {
        let glide = |v: f32| OnePoleSmoother::new(v, GLIDE_MS, sample_rate);
        let fade = |on| Fade::new(on, SWITCH_FADE_MS, sample_rate);
        let mut chain = Self {
            sample_rate,
            swap: fade(s.swap),
            polarity: [fade(s.polarity_l), fade(s.polarity_r)],
            delays: s.delay_ms.map(|ms| Delay::new(sample_rate, ms)),
            stereoize: Stereoize::new(sample_rate),
            stereoize_gain: glide(s.stereoize.sqrt()),
            stereoize_live: s.stereoize != 0.0,
            mid_gain: glide(s.mid_gain),
            side_gain: glide(s.side_gain),
            width: glide(s.width),
            bands: Bands::new(sample_rate, s.band_widths, s.splits_hz),
            pan: s.pan_gains().map(glide),
            rotation: glide(s.rotation),
            output: glide(s.output),
            solo: Switch::new(s.solo, SWITCH_FADE_MS, sample_rate),
            defaults: false,
            idle: false,
        };
        chain.snap();
        chain
    }

    /// Sets the targets; the stages glide or fade there from the next frame.
    pub fn set_targets(&mut self, s: &Settings) {
        self.swap.set(s.swap);
        self.polarity[0].set(s.polarity_l);
        self.polarity[1].set(s.polarity_r);
        for (delay, ms) in self.delays.iter_mut().zip(s.delay_ms) {
            delay.set(ms, self.sample_rate);
        }
        self.stereoize_gain.set_target(s.stereoize.sqrt());
        self.mid_gain.set_target(s.mid_gain);
        self.side_gain.set_target(s.side_gain);
        self.width.set_target(s.width);
        self.bands.set_targets(s.band_widths, s.splits_hz);
        for (smoother, gain) in self.pan.iter_mut().zip(s.pan_gains()) {
            smoother.set_target(gain);
        }
        self.rotation.set_target(s.rotation);
        self.output.set_target(s.output);
        self.solo.set(s.solo);
        self.defaults = *s == Settings::default();
        self.idle &= self.defaults;
    }

    /// An offline render never bounces a solo: it is off at once, not faded out.
    pub fn drop_solo(&mut self) {
        self.solo.set(0);
        self.solo.snap();
    }

    /// Everything stands at its target at once (reset, activation, a loaded state); filters
    /// and lines start clean.
    pub fn snap(&mut self) {
        self.swap.snap();
        self.polarity.iter_mut().for_each(Fade::snap);
        self.delays.iter_mut().for_each(Delay::snap);
        self.stereoize.reset();
        self.stereoize_live = self.stereoize_gain.target() != 0.0;
        self.idle = false;
        for smoother in [
            &mut self.stereoize_gain,
            &mut self.mid_gain,
            &mut self.side_gain,
            &mut self.width,
            &mut self.rotation,
            &mut self.output,
        ]
        .into_iter()
        .chain(&mut self.pan)
        {
            smoother.snap(smoother.target());
        }
        self.bands.snap();
        self.solo.snap();
    }

    #[inline]
    pub fn tick(&mut self, l: f32, r: f32) -> (f32, f32) {
        if self.idle {
            self.delays[0].write(l);
            self.delays[1].write(r);
            return (l, r);
        }
        let out = self.full_tick(l, r);
        self.idle = self.defaults && self.at_rest();
        out
    }

    /// Nothing is gliding, fading or holding state. Checked after a frame, so the decision is
    /// the same whichever way the host cuts blocks.
    fn at_rest(&self) -> bool {
        let rest = |s: &OnePoleSmoother| s.value() == s.target();
        [
            &self.stereoize_gain,
            &self.mid_gain,
            &self.side_gain,
            &self.width,
            &self.rotation,
            &self.output,
        ]
        .into_iter()
        .chain(&self.pan)
        .all(rest)
            && self.swap.settled()
            && self.polarity.iter().all(Fade::settled)
            && self.delays.iter().all(Delay::settled)
            && !self.stereoize_live
            && !self.bands.active()
            && self.solo.settled()
    }

    #[inline]
    fn full_tick(&mut self, mut l: f32, mut r: f32) -> (f32, f32) {
        let (swap, pol_l, pol_r) = (
            self.swap.tick(),
            self.polarity[0].tick(),
            self.polarity[1].tick(),
        );
        if pol_l != 0.0 || pol_r != 0.0 {
            // Old gain +1, new gain -1, mixed linearly.
            l *= 1.0 - 2.0 * pol_l;
            r *= 1.0 - 2.0 * pol_r;
        }
        if swap != 0.0 {
            (l, r) = (l * (1.0 - swap) + r * swap, r * (1.0 - swap) + l * swap);
        }
        l = self.delays[0].tick(l);
        r = self.delays[1].tick(r);

        (l, r) = self.side_stage(l, r);

        let [ll, lr, rl, rr] = self.pan.each_mut().map(|g| g.tick_arriving());
        if (ll, lr, rl, rr) != (1.0, 0.0, 0.0, 1.0) {
            (l, r) = (l * ll + r * rl, l * lr + r * rr);
        }
        let rotation = self.rotation.tick_arriving();
        if rotation != 0.0 {
            (l, r) = rotate(l, r, rotation);
        }
        let output = self.output.tick_arriving();
        if output != 1.0 {
            (l, r) = (l * output, r * output);
        }
        self.solo_stage(l, r)
    }

    #[inline]
    fn side_stage(&mut self, l: f32, r: f32) -> (f32, f32) {
        let gain = self.stereoize_gain.tick_arriving();
        let mid_gain = self.mid_gain.tick_arriving();
        let side_mult = self.side_gain.tick_arriving() * self.width.tick_arriving();
        self.bands.advance();
        let stereoize_idle = gain == 0.0 && self.stereoize_gain.target() == 0.0;
        if stereoize_idle && self.stereoize_live {
            self.stereoize.reset();
            self.stereoize_live = false;
        }
        if mid_gain == 1.0 && side_mult == 1.0 && stereoize_idle && !self.bands.active() {
            return (l, r);
        }
        let (mut mid, mut side) = mid_side::encode(l, r);
        if !stereoize_idle {
            self.stereoize_live = true;
            // At amount 1 the tick is 0.8 * the smeared mid; the glided gain scales it.
            side += self.stereoize.tick(mid, 1.0) * gain;
        }
        if self.bands.active() {
            (mid, side) = self.bands.process(mid, side);
        }
        mid_side::decode(mid * mid_gain, side * side_mult)
    }

    #[inline]
    fn solo_stage(&mut self, l: f32, r: f32) -> (f32, f32) {
        let (from, to, w) = self.solo.tick();
        if self.solo.settled() && to == 0 {
            return (l, r);
        }
        let pick = |mode: u8| match mode {
            1 => {
                let m = mid_side::encode(l, r).0;
                (m, m)
            }
            2 => {
                let s = mid_side::encode(l, r).1;
                (s, s)
            }
            3 => (l, l),
            4 => (r, r),
            _ => (l, r),
        };
        let b = pick(to);
        if self.solo.settled() {
            return b;
        }
        let a = pick(from);
        (a.0 * (1.0 - w) + b.0 * w, a.1 * (1.0 - w) + b.1 * w)
    }
}
