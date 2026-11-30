//! The chain's building blocks: the two kinds of crossfade, the delay per channel and the
//! three-band side processing. Every decision here is taken per frame.

use biquad::OnePoleSmoother;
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

/// A choice that crossfades from its old value to its new one (Solo, a delay's tap). A new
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

/// One channel's delay: whole samples, so the highs stay; both a tap of 0 (the input
/// itself) and a change of tap (a 10 ms crossfade) cost no click and no pitch glide.
pub struct Delay {
    line: DelayLine,
    taps: Switch<usize>,
    max_tap: usize,
}

impl Delay {
    /// The line is the plugin's one allocation per channel: 20 ms at this rate.
    pub fn new(sample_rate: f32, ms: f32) -> Self {
        let max_tap = (0.02 * sample_rate).ceil() as usize;
        let tap = ((ms * sample_rate * 0.001).round() as usize).min(max_tap);
        Self {
            line: DelayLine::new(max_tap + 4),
            taps: Switch::new(tap, 10.0, sample_rate),
            max_tap,
        }
    }

    pub fn set(&mut self, ms: f32, sample_rate: f32) {
        self.taps
            .set(((ms * sample_rate * 0.001).round() as usize).min(self.max_tap));
    }

    pub fn snap(&mut self) {
        self.taps.snap();
        self.line.reset();
    }

    pub fn settled(&self) -> bool {
        self.taps.settled()
    }

    /// The line is written on every frame, so a tap that leaves 0 reads current audio.
    #[inline]
    pub fn write(&mut self, x: f32) {
        self.line.write(x);
    }

    #[inline]
    pub fn tick(&mut self, x: f32) -> f32 {
        let (from, to, w) = self.taps.tick();
        let read = |tap: usize| if tap == 0 { x } else { self.line.read_int(tap) };
        let y = if self.taps.settled() {
            read(to)
        } else {
            read(from) * (1.0 - w) + read(to) * w
        };
        self.write(x);
        y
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
