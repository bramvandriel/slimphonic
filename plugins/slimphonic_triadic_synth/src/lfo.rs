//! The synth's one LFO type: a cursor running through a shape. The LFO ->
//! Voice (vibrato, filter, tremolo) is one global cursor; the LFO -> Osc is
//! built on the same type. Its shapes are the oscillators' own clean
//! functions (`chaos_osc::basic`, Chaos 0: at LFO rates analog character
//! cannot be heard), so no second waveform table exists; the two noise
//! shapes hash the cycle number with the oscillators' Noise hash.
//!
//! The LFO -> Osc ([`VoiceLfo`], one per voice): a cursor per voice on
//! Retrig (from note-on), or the shared Free cursor every voice reads;
//! phase-in from note-on and phase-out from release grow and shrink both
//! its rate and its depth. Each oscillator's row sends it to one
//! destination ([`OscTarget`]) at a bipolar depth. It is evaluated on a
//! grid of [`LFO_GRID`] frames counted from the voice's note-on, never per
//! host block, so any buffer size renders the same; between grid points
//! each row's applied value (a gain, a balance, a pitch ratio, a Chaos
//! offset) is interpolated linearly, so no `pow2` or trigonometry runs per
//! sample.

use chaos_osc::basic::{hash_bipolar, smooth_noise, waveform_sample, BasicWave};

use crate::dsp::pow2;
use crate::params::NUM_OSC;

/// Frames between the LFO -> Osc's evaluations (the analog drift's step).
pub(crate) const LFO_GRID: u32 = analog_character::DRIFT_STEP_FRAMES;
/// A Fine destination at depth 100 % swings this many cents each way.
const FINE_CENTS: f64 = 100.0;

/// What an LFO cursor plays. Sine, Triangle and Saw rise through 0 at
/// phase 0; Square is mid-step there (the oscillators' PolyBLEP), high
/// for the first half cycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LfoShape {
    Sine,
    Triangle,
    Saw,
    Square,
    /// One random value held through each cycle.
    SampleHold,
    /// Random values joined smoothly cycle to cycle (value noise).
    SmoothNoise,
}

impl LfoShape {
    /// In the Shape param's order.
    pub(crate) const ALL: [LfoShape; 6] = [
        LfoShape::Sine,
        LfoShape::Triangle,
        LfoShape::Saw,
        LfoShape::Square,
        LfoShape::SampleHold,
        LfoShape::SmoothNoise,
    ];

    pub(crate) fn from_value(value: f64) -> Self {
        Self::ALL[(value.round().max(0.0) as usize).min(Self::ALL.len() - 1)]
    }
}

/// A position on an LFO: the phase through the current cycle and how many
/// cycles have passed (the noise shapes' key).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct LfoCursor {
    phase: f64,
    cycle: u64,
}

impl LfoCursor {
    /// Moves on by `step` cycles (any size: a sleep's catch-up may cross
    /// many cycles at once).
    #[inline]
    pub(crate) fn advance(&mut self, step: f64) {
        self.phase += step;
        if self.phase >= 1.0 {
            let whole = self.phase.floor();
            self.phase -= whole;
            self.cycle = self.cycle.wrapping_add(whole as u64);
        }
    }

    /// This cursor moved by `d` cycles, either way.
    pub(crate) fn shifted(&self, d: f64) -> Self {
        let pos = self.phase + d;
        let whole = pos.floor();
        Self {
            phase: pos - whole,
            cycle: self.cycle.wrapping_add_signed(whole as i64),
        }
    }

    /// The value of `shape` here, in [-1, 1]. `dt` is the cursor's step
    /// per evaluation: the oscillators' PolyBLEP softens a Saw's or a
    /// Square's jump over one step, so a stepped LFO does not click.
    #[inline]
    pub(crate) fn value(&self, shape: LfoShape, dt: f64) -> f64 {
        let v = match shape {
            LfoShape::Sine => waveform_sample(BasicWave::Sine, self.phase, dt),
            LfoShape::Triangle => waveform_sample(BasicWave::Triangle, self.phase, dt),
            LfoShape::Saw => waveform_sample(BasicWave::Saw, self.phase, dt),
            LfoShape::Square => waveform_sample(BasicWave::Block, self.phase, dt),
            LfoShape::SampleHold => hash_bipolar(self.cycle),
            LfoShape::SmoothNoise => smooth_noise(self.cycle, self.phase),
        };
        v as f64
    }
}

/// Where one oscillator's LFO -> Osc row goes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum OscTarget {
    #[default]
    None,
    /// Added to the oscillator's Chaos (Freedom), kept in 0..1; nothing on
    /// Noise, whose Freedom is its slope.
    Chaos,
    /// Scales its Level down from where it is (never above it).
    Level,
    /// Moves its balance left and right.
    Pan,
    /// Bends it by up to [`FINE_CENTS`].
    Fine,
    /// Scales its outgoing cross-mod Amount (Osc 1 and 2 only).
    ModAmount,
}

impl OscTarget {
    /// In the Target params' order.
    pub(crate) const ALL: [OscTarget; 6] = [
        OscTarget::None,
        OscTarget::Chaos,
        OscTarget::Level,
        OscTarget::Pan,
        OscTarget::Fine,
        OscTarget::ModAmount,
    ];

    pub(crate) fn from_value(value: f64) -> Self {
        Self::ALL[(value.round().max(0.0) as usize).min(Self::ALL.len() - 1)]
    }

    /// The row's applied value for a signed depth `d` (depth times the
    /// phase-in/out level, -1..1) and LFO value `v`: a gain for Level and
    /// Mod amount (1 at rest, down to 1 - |d|; a negative depth inverts
    /// the LFO), a balance offset for Pan, a pitch ratio for Fine, a Chaos
    /// offset for Chaos.
    fn applied(self, d: f64, v: f64) -> f64 {
        match self {
            OscTarget::None => 1.0,
            OscTarget::Level | OscTarget::ModAmount => 1.0 - d.abs() * (1.0 - d.signum() * v) * 0.5,
            OscTarget::Pan | OscTarget::Chaos => d * v,
            OscTarget::Fine => pow2(d * v * FINE_CENTS / 1200.0),
        }
    }

    /// Its applied value at rest.
    fn rest(self) -> f64 {
        match self {
            OscTarget::Pan | OscTarget::Chaos => 0.0,
            _ => 1.0,
        }
    }
}

/// The LFO -> Osc's settings for a block.
#[derive(Clone, Copy, Debug)]
pub(crate) struct OscLfoSettings {
    pub(crate) shape: LfoShape,
    /// Cycles per frame at full rate.
    pub(crate) step: f64,
    pub(crate) retrig: bool,
    /// How far the phase-in and phase-out levels move per grid step: a
    /// Phase In of 0 is at once (infinite), a Phase Out of 0 none (0, the
    /// LFO runs on through the release).
    pub(crate) fade_in_step: f64,
    pub(crate) fade_out_step: f64,
    pub(crate) target: [OscTarget; NUM_OSC],
    /// -1..1.
    pub(crate) depth: [f64; NUM_OSC],
    /// The shared Free cursor: where it was at its last rate change, and
    /// how many frames before this block's first that was. Reading it as
    /// base + frames × step (not by summing steps) gives the same position
    /// at any buffer size.
    pub(crate) free_base: LfoCursor,
    pub(crate) free_frames: f64,
}

impl OscLfoSettings {
    /// A row's target, None when its depth is 0.
    pub(crate) fn heard_target(&self, o: usize) -> OscTarget {
        if self.depth[o] == 0.0 {
            OscTarget::None
        } else {
            self.target[o]
        }
    }

    /// Some row does something.
    pub(crate) fn active(&self) -> bool {
        (0..NUM_OSC).any(|o| self.heard_target(o) != OscTarget::None)
    }
}

/// The LFO -> Osc's modulation of the three oscillators for one frame:
/// the identity where no row aims.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct OscMods {
    pub(crate) level: [f64; NUM_OSC],
    /// Left and right balance gains.
    pub(crate) balance: [(f64, f64); NUM_OSC],
    pub(crate) ratio: [f64; NUM_OSC],
    /// Scales the cross-mod route out of each oscillator (into o + 1).
    pub(crate) mod_amount: [f64; NUM_OSC],
}

impl OscMods {
    pub(crate) const IDENTITY: OscMods = OscMods {
        level: [1.0; NUM_OSC],
        balance: [(1.0, 1.0); NUM_OSC],
        ratio: [1.0; NUM_OSC],
        mod_amount: [1.0; NUM_OSC],
    };
}

/// One voice's LFO -> Osc state (see the top of this file).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct VoiceLfo {
    /// Retrig: the voice's own cursor, one grid step ahead. Free: unused.
    cursor: LfoCursor,
    /// Free: how many cycles this voice trails the shared cursor (a
    /// phase-in or phase-out slows it).
    lag: f64,
    /// The phase-in/out level, 0..1.
    fade: f64,
    released: bool,
    /// Frames to the next grid point.
    countdown: u32,
    /// Each row's applied value at the last and the next grid point.
    from: [f64; NUM_OSC],
    to: [f64; NUM_OSC],
    /// Each row's target as `to` was evaluated.
    target: [OscTarget; NUM_OSC],
}

impl VoiceLfo {
    /// At note-on: every row at rest, the phase-in from 0.
    pub(crate) fn start() -> Self {
        Self::default()
    }

    /// The voice was released: the phase-out runs from here.
    pub(crate) fn release(&mut self) {
        self.released = true;
    }

    /// The Chaos offset row `o` applies this grid step (0 unless its
    /// target is Chaos): it steps per grid point, the analog settings and
    /// a generator's Freedom being made once per step.
    pub(crate) fn chaos_offset(&self, o: usize) -> f64 {
        if self.target[o] == OscTarget::Chaos {
            self.from[o]
        } else {
            0.0
        }
    }

    /// One frame on; `frame` is its place in the block (for the Free
    /// cursor). True when a grid point was just passed: the caller remakes
    /// what changes per grid step (a Chaos destination's settings).
    #[inline]
    pub(crate) fn step(&mut self, set: &OscLfoSettings, frame: usize) -> bool {
        let grid = self.countdown == 0;
        if grid {
            self.next_grid_point(set, frame);
        }
        self.countdown -= 1;
        grid
    }

    /// Moves `from` to `to` and evaluates the next grid point.
    fn next_grid_point(&mut self, set: &OscLfoSettings, frame: usize) {
        self.from = self.to;
        let fade = if self.released {
            (self.fade - set.fade_out_step).max(0.0)
        } else {
            (self.fade + set.fade_in_step).min(1.0)
        };
        let grid = LFO_GRID as f64;
        let cursor = if set.retrig {
            self.cursor.advance(set.step * fade * grid);
            self.cursor
        } else {
            self.lag += set.step * (1.0 - fade) * grid;
            set.free_base
                .shifted(set.step * (set.free_frames + frame as f64 + grid) - self.lag)
        };
        self.fade = fade;
        let v = cursor.value(set.shape, set.step * grid);
        for o in 0..NUM_OSC {
            let target = set.heard_target(o);
            if target != self.target[o] {
                // A new destination starts from its own rest value.
                self.from[o] = target.rest();
                self.target[o] = target;
            }
            self.to[o] = target.applied(set.depth[o] * fade, v);
        }
        self.countdown = LFO_GRID;
    }

    /// This frame's modulation (after [`Self::step`]).
    #[inline]
    pub(crate) fn mods(&self) -> OscMods {
        let t = 1.0 - self.countdown as f64 / LFO_GRID as f64;
        let mut m = OscMods::IDENTITY;
        for o in 0..NUM_OSC {
            let x = self.from[o] + (self.to[o] - self.from[o]) * t;
            match self.target[o] {
                OscTarget::Level => m.level[o] = x,
                OscTarget::Pan => m.balance[o] = ((1.0 - x).min(1.0), (1.0 + x).min(1.0)),
                OscTarget::Fine => m.ratio[o] = x,
                OscTarget::ModAmount => m.mod_amount[o] = x,
                OscTarget::None | OscTarget::Chaos => {}
            }
        }
        m
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A cursor stepped `n` times by `step`, its values of `shape`.
    fn run(shape: LfoShape, step: f64, n: usize) -> Vec<f64> {
        let mut c = LfoCursor::default();
        (0..n)
            .map(|_| {
                let v = c.value(shape, step);
                c.advance(step);
                v
            })
            .collect()
    }

    #[test]
    fn every_shape_stays_in_range() {
        for shape in LfoShape::ALL {
            for v in run(shape, 0.003, 10_000) {
                assert!((-1.0..=1.0).contains(&v), "{shape:?}: {v}");
            }
        }
    }

    #[test]
    fn sample_and_hold_holds_one_value_per_cycle_and_changes_between() {
        let step = 0.01;
        let v = run(LfoShape::SampleHold, step, 1000);
        for cycle in v.chunks(100) {
            assert!(cycle.iter().all(|&x| x == cycle[0]));
        }
        assert!(v
            .chunks(100)
            .zip(v.chunks(100).skip(1))
            .any(|(a, b)| a[0] != b[0]));
    }

    #[test]
    fn smooth_noise_is_continuous_across_cycle_edges() {
        let step = 0.001;
        let v = run(LfoShape::SmoothNoise, step, 20_000);
        let biggest = v
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f64::max);
        // A smoothstep's steepest slope is 1.5 per cycle times a jump of at
        // most 2: no step anywhere bigger than that over one `step`.
        assert!(biggest <= 3.0 * step + 1e-6, "jumped {biggest}");
    }

    #[test]
    fn a_long_step_crosses_cycles_like_many_short_ones() {
        let mut one = LfoCursor::default();
        one.advance(1234.25);
        let mut many = LfoCursor::default();
        for _ in 0..4937 {
            many.advance(0.25);
        }
        assert_eq!(one.cycle, many.cycle);
        assert!((one.phase - many.phase).abs() < 1e-9);
        let back = one.shifted(-1234.25);
        assert_eq!(back.cycle, 0);
        assert!(back.phase.abs() < 1e-9);
    }

    #[test]
    fn the_applied_values_rest_at_their_identity() {
        for target in OscTarget::ALL {
            assert_eq!(target.applied(0.0, 0.7), target.rest(), "{target:?}");
        }
        // Level never rises above its setting and reaches 1 - |d| at the
        // LFO's opposite peak; a negative depth inverts it.
        let level = OscTarget::Level;
        assert_eq!(level.applied(0.6, 1.0), 1.0);
        assert!((level.applied(0.6, -1.0) - 0.4).abs() < 1e-12);
        assert!((level.applied(-0.6, 1.0) - 0.4).abs() < 1e-12);
        assert!((OscTarget::Fine.applied(1.0, 1.0) - pow2(100.0 / 1200.0)).abs() < 1e-12);
    }

    fn settings(retrig: bool, target: OscTarget, depth: f64) -> OscLfoSettings {
        OscLfoSettings {
            shape: LfoShape::Sine,
            step: 3.0 / 48_000.0,
            retrig,
            fade_in_step: 1.0,
            fade_out_step: 1.0,
            target: [target; NUM_OSC],
            depth: [depth; NUM_OSC],
            free_base: LfoCursor::default(),
            free_frames: 0.0,
        }
    }

    /// Between grid points the applied value moves in a straight line, so
    /// a Level row never steps.
    #[test]
    fn a_row_moves_smoothly_between_grid_points() {
        let set = settings(true, OscTarget::Level, 1.0);
        let mut lfo = VoiceLfo::start();
        let mut last = 1.0;
        for f in 0..48_000 {
            lfo.step(&set, f % 256);
            let level = lfo.mods().level[0];
            assert!((0.0..=1.0).contains(&level));
            assert!((level - last).abs() < 0.01, "frame {f}: {last} -> {level}");
            last = level;
        }
    }

    /// A phase-in grows the depth from 0: early on the row barely moves.
    #[test]
    fn a_phase_in_grows_the_depth_from_zero() {
        let mut set = settings(true, OscTarget::Pan, 1.0);
        set.fade_in_step = 1.0 / 750.0; // about a second at 48 kHz
        let mut lfo = VoiceLfo::start();
        let mut early: f64 = 0.0;
        let mut late: f64 = 0.0;
        for f in 0..96_000 {
            lfo.step(&set, f % 256);
            let pan = lfo.mods().balance[0];
            let swing = (1.0 - pan.0.min(pan.1)).abs();
            if f < 4800 {
                early = early.max(swing);
            } else if f > 60_000 {
                late = late.max(swing);
            }
        }
        assert!(early < 0.15 && late > 0.9, "early {early}, late {late}");
    }
}
