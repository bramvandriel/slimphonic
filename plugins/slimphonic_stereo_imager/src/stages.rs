//! The chain's building blocks: the two kinds of crossfade, the head stage and the
//! three-band side processing. Every decision here is taken per frame.

use biquad::{flush_denormal, OnePoleSmoother};
use crossover::{Lr4Allpass, Lr4Split3};
use delay_line::DelayLine;

/// The glide of every continuous control.
pub const GLIDE_MS: f32 = 10.0;

/// A linear 0..1 ramp towards 0 or 1 that lands exactly on its end.
#[derive(Clone, Copy)]
pub struct Fade {
    pos: f32,
    target: f32,
    step: f32,
}

impl Fade {
    pub fn new(on: bool, ms: f32, sample_rate: f32) -> Self {
        let target = on as u8 as f32;
        Self {
            pos: target,
            target,
            step: 1000.0 / (ms * sample_rate),
        }
    }

    pub fn set(&mut self, on: bool) {
        self.target = on as u8 as f32;
    }

    pub fn snap(&mut self) {
        self.pos = self.target;
    }

    pub fn settled(&self) -> bool {
        self.pos == self.target
    }

    #[inline]
    pub fn tick(&mut self) -> f32 {
        if self.pos < self.target {
            self.pos = (self.pos + self.step).min(self.target);
        } else if self.pos > self.target {
            self.pos = (self.pos - self.step).max(self.target);
        }
        self.pos
    }
}

/// A choice that crossfades from its old value to its new one (Solo). A new
/// value waits until the running fade has ended, so a value that moves every block never
/// restarts the fade from 0 (a restart steps the output).
#[derive(Clone, Copy)]
pub struct Switch<T> {
    from: T,
    to: T,
    pending: T,
    pos: f32,
    step: f32,
}

impl<T: Copy + PartialEq> Switch<T> {
    pub fn new(value: T, ms: f32, sample_rate: f32) -> Self {
        Self {
            from: value,
            to: value,
            pending: value,
            pos: 1.0,
            step: 1000.0 / (ms * sample_rate),
        }
    }

    pub fn set(&mut self, to: T) {
        self.pending = to;
    }

    pub fn snap(&mut self) {
        (self.from, self.to, self.pos) = (self.pending, self.pending, 1.0);
    }

    /// `(old, new, weight of new)`; the weight is exactly 1 once the fade has ended.
    #[inline]
    pub fn tick(&mut self) -> (T, T, f32) {
        if self.pos >= 1.0 && self.pending != self.to {
            (self.from, self.to, self.pos) = (self.to, self.pending, 0.0);
        }
        self.pos = (self.pos + self.step).min(1.0);
        (self.from, self.to, self.pos)
    }

    pub fn settled(&self) -> bool {
        self.pos >= 1.0
    }
}

/// The longest far-ear delay in seconds (Woodworth at hard pan is 0.656 ms), the line's size.
const MAX_HEAD_DELAY_SECS: f32 = 0.0007;
/// How far the far ear's delay may move per sample: caps the pitch wobble of a moving read.
const DELAY_STEP: f32 = 0.005;
/// Within this many samples of its target a delay has arrived (the tail would never end).
const DELAY_ARRIVED: f32 = 1e-4;

/// One input channel as one ear hears it: a delay read, and the shelf that is the near ear's
/// `N` or the far ear's `1 - N` (the pair always adds to the input).
struct Ear {
    /// `[b0, b1, a1]` of the section, gliding.
    coeffs: [OnePoleSmoother; 3],
    /// The delay in samples (0 for the near ear); rate-limited.
    delay: OnePoleSmoother,
    x1: f32,
    y1: f32,
}

/// The head model between Pan and Output: each input channel is sent to each output as that
/// ear would hear it, the far one later and duller (`stereo::head`). Built per output side,
/// so a Pan glide through the centre moves every coefficient and delay continuously. While
/// Shadow and Time (values and targets) are 0 it is skipped and holds nothing.
pub struct Head {
    lines: [DelayLine; 2],
    /// `[input channel][output side]`.
    ears: [[Ear; 2]; 2],
    shadow: OnePoleSmoother,
    sample_rate: f32,
    live: bool,
}

impl Head {
    /// Allocates the two lines. `positions` are the channels' places after Pan.
    pub fn new(sample_rate: f32, positions: [f32; 2], shadow: f32, time: f32) -> Self {
        let glide = |v: f32| OnePoleSmoother::new(v, GLIDE_MS, sample_rate);
        let ear = || Ear {
            coeffs: [glide(0.5), glide(0.0), glide(0.0)],
            delay: glide(0.0),
            x1: 0.0,
            y1: 0.0,
        };
        let size = (MAX_HEAD_DELAY_SECS * sample_rate).ceil() as usize + 4;
        let mut head = Self {
            lines: [DelayLine::new(size), DelayLine::new(size)],
            ears: [[ear(), ear()], [ear(), ear()]],
            shadow: glide(shadow),
            sample_rate,
            live: false,
        };
        head.set_targets(positions, shadow, time);
        head.snap();
        head
    }

    /// No sin or cos per sample: everything is worked out here, the glides run on in `tick`.
    pub fn set_targets(&mut self, positions: [f32; 2], shadow: f32, time: f32) {
        self.shadow.set_target(shadow);
        let mut moving = shadow != 0.0;
        for (channel, &p) in self.ears.iter_mut().zip(&positions) {
            let [b0, b1, a1] = stereo::head::shelf(p, self.sample_rate);
            let delay = time * stereo::head::time_difference(p) * self.sample_rate;
            // Right is the near ear for a source right of centre; at 0 the pair is equal.
            for (side, ear) in channel.iter_mut().enumerate() {
                let near = (side == 1) == (p > 0.0);
                let (coeffs, delay) = if near {
                    ([b0, b1, a1], 0.0)
                } else {
                    ([1.0 - b0, a1 - b1, a1], delay)
                };
                for (smoother, v) in ear.coeffs.iter_mut().zip(coeffs) {
                    smoother.set_target(v);
                    if !self.live {
                        smoother.snap(v);
                    }
                }
                ear.delay.set_target(delay);
                moving |= delay != 0.0;
            }
        }
        self.live |= moving;
    }

    pub fn snap(&mut self) {
        self.shadow.snap(self.shadow.target());
        let mut moving = self.shadow.target() != 0.0;
        for ear in self.ears.iter_mut().flatten() {
            for smoother in ear.coeffs.iter_mut().chain([&mut ear.delay]) {
                smoother.snap(smoother.target());
            }
            moving |= ear.delay.target() != 0.0;
        }
        self.live = moving;
        self.clear();
    }

    /// Lines and filters empty: the next engagement starts clean.
    fn clear(&mut self) {
        self.lines.iter_mut().for_each(DelayLine::reset);
        for ear in self.ears.iter_mut().flatten() {
            (ear.x1, ear.y1) = (0.0, 0.0);
        }
    }

    pub fn live(&self) -> bool {
        self.live
    }

    /// One frame: `input` is (left, right), `gains` the level law's `[l to l, l to r, r to l,
    /// r to r]`. With Shadow s a channel's near output is `(1 - s) g x + s S N(x)` and its far
    /// one `(1 - s) g x' + s S (x' - N(x'))`, `x'` the delayed input and `S` the two gains'
    /// sum: both add to `S x` while the delay is 0, so Shadow alone keeps the mono sum.
    #[inline]
    pub fn tick(&mut self, input: [f32; 2], gains: [f32; 4]) -> (f32, f32) {
        let s = self.shadow.tick_arriving();
        let mut out = [0.0f32; 2];
        for (c, (line, channel)) in self.lines.iter_mut().zip(&mut self.ears).enumerate() {
            line.write(input[c]);
            let sum = gains[2 * c] + gains[2 * c + 1];
            for (side, ear) in channel.iter_mut().enumerate() {
                let delay = ear.delay.tick_rate_limited(DELAY_STEP);
                if (delay - ear.delay.target()).abs() < DELAY_ARRIVED {
                    ear.delay.snap(ear.delay.target());
                }
                let v = line.read_lagrange3(1.0 + ear.delay.value());
                let [b0, b1, a1] = ear.coeffs.each_mut().map(|c| c.tick_arriving());
                let y = flush_denormal(b0 * v + b1 * ear.x1 - a1 * ear.y1);
                (ear.x1, ear.y1) = (v, y);
                out[side] += (1.0 - s) * gains[2 * c + side] * v + s * sum * y;
            }
        }
        if s == 0.0
            && self.shadow.target() == 0.0
            && self
                .ears
                .iter()
                .flatten()
                .all(|e| e.delay.value() == 0.0 && e.delay.target() == 0.0)
        {
            self.live = false;
            self.clear();
        }
        (out[0], out[1])
    }
}

/// The side's three bands, with the mid kept aligned through the same two all-passes.
/// Engages when a band width's target leaves 100 %, releases one second after all three are
/// back (counted in frames); both are a linear fade made here, on (mid, side).
pub struct Bands {
    split: Lr4Split3,
    mid_phase: [Lr4Allpass; 2],
    widths: [OnePoleSmoother; 3],
    current: [f32; 3],
    freqs: [OnePoleSmoother; 2],
    applied: [f32; 2],
    fade: Fade,
    /// The filters hold state (engaged or still fading out).
    running: bool,
    /// Engaged: some width's target is away from 100 %, or the hold has not run out.
    wanted: bool,
    away: bool,
    held: u32,
    hold_frames: u32,
}

impl Bands {
    pub fn new(sample_rate: f32, widths: [f32; 3], freqs: [f32; 2]) -> Self {
        let glide = |v: f32| OnePoleSmoother::new(v, GLIDE_MS, sample_rate);
        let away = widths != [1.0; 3];
        Self {
            split: Lr4Split3::new(freqs[0], freqs[1], sample_rate),
            mid_phase: freqs.map(|f| Lr4Allpass::new(f, sample_rate)),
            widths: widths.map(glide),
            current: widths,
            freqs: freqs.map(glide),
            applied: freqs,
            fade: Fade::new(away, 20.0, sample_rate),
            running: away,
            wanted: away,
            away,
            held: 0,
            hold_frames: sample_rate.round() as u32,
        }
    }

    pub fn set_targets(&mut self, widths: [f32; 3], freqs: [f32; 2]) {
        for (smoother, w) in self.widths.iter_mut().zip(widths) {
            smoother.set_target(w);
        }
        for (smoother, f) in self.freqs.iter_mut().zip(freqs) {
            smoother.set_target(f);
        }
        if widths != [1.0; 3] {
            (self.away, self.wanted) = (true, true);
        } else if self.away {
            (self.away, self.held) = (false, 0);
        }
    }

    pub fn snap(&mut self) {
        for smoother in self.widths.iter_mut().chain(&mut self.freqs) {
            smoother.snap(smoother.target());
        }
        self.applied = self.freqs.map(|f| f.target());
        self.split.reset();
        self.mid_phase.iter_mut().for_each(Lr4Allpass::reset);
        self.current = self.widths.each_ref().map(|w| w.target());
        self.retune();
        self.wanted = self.away;
        self.fade.set(self.wanted);
        self.fade.snap();
        (self.running, self.held) = (self.wanted, 0);
    }

    /// Whether the side stage must run for the bands this frame.
    pub fn active(&self) -> bool {
        self.running || self.wanted
    }

    /// The per-frame bookkeeping, whether or not the side stage runs: the width glides, the
    /// hold count and the release decision.
    #[inline]
    pub fn advance(&mut self) {
        self.current = self.widths.each_mut().map(|w| w.tick_arriving());
        if self.wanted && !self.away {
            if self.held >= self.hold_frames && self.widths.iter().all(|w| w.value() == 1.0) {
                self.wanted = false;
            }
            self.held = self.held.saturating_add(1);
        }
    }

    /// One frame of the bands (after [`Self::advance`]); `(mid, side)` in, the same out.
    #[inline]
    pub fn process(&mut self, mut mid: f32, mut side: f32) -> (f32, f32) {
        let widths = self.current;
        if !self.running {
            // Engage: start from the steady state of a constant at this sample, so the
            // cold filters do not thump.
            for f in &mut self.freqs {
                f.snap(f.target());
            }
            self.applied = self.freqs.map(|f| f.target());
            self.retune();
            self.split.prime(side);
            self.mid_phase[0].prime(mid);
            self.mid_phase[1].prime(mid);
            self.running = true;
        }
        self.fade.set(self.wanted);
        let freqs = self.freqs.each_mut().map(|f| f.tick_arriving());
        if freqs != self.applied {
            self.applied = freqs;
            self.retune();
        }
        let (low, mid_band, high) = self.split.split(side);
        let split_side = low * widths[0] + mid_band * widths[1] + high * widths[2];
        let first = self.mid_phase[0].tick(mid);
        let split_mid = self.mid_phase[1].tick(first);
        let f = self.fade.tick();
        mid += (split_mid - mid) * f;
        side += (split_side - side) * f;
        if f == 0.0 && !self.wanted {
            self.split.reset();
            self.mid_phase.iter_mut().for_each(Lr4Allpass::reset);
            self.running = false;
        }
        (mid, side)
    }

    fn retune(&mut self) {
        let [f1, f2] = self.applied;
        self.split.set_frequencies(f1, f2);
        self.mid_phase[0].set_frequency(f1);
        self.mid_phase[1].set_frequency(f2);
    }
}
