//! The synth's one LFO type: a cursor running through a shape. The Filter
//! LFO (vibrato, filter, tremolo) is one global cursor; the LFO -> Osc is
//! built on the same type. Its shapes are the oscillators' own clean
//! functions (`chaos_osc::basic`, Chaos 0: at LFO rates analog character
//! cannot be heard), so no second waveform table exists; the two noise
//! shapes hash the cycle number with the oscillators' Noise hash.
//!
//! The LFO -> Osc ([`VoiceLfo`], one per voice): a cursor per voice on
//! Retrig (from note-on), or the shared Free cursor every voice reads;
//! phase-in from note-on and phase-out from release grow and shrink both
//! its rate and its depth. Each oscillator's row sends it to one
//! destination ([`OscTarget`]) at a signed depth: the wave read as 0..1
//! ([`unipolar`]) from its bottom ([`LfoShape::osc_row_start`]) moves the
//! target from its own setting, up for a positive depth and down for a
//! negative one. It is evaluated on a
//! grid of [`LFO_GRID`] frames counted from the voice's note-on, never per
//! host block, so any buffer size renders the same; between grid points
//! each row's applied value (an offset from the setting, or for Fine a
//! pitch ratio) is interpolated linearly, so no `pow2` or trigonometry runs per
//! sample (a Detune or Width row's unison voices are worked out at both
//! ends of the grid step and interpolated the same way).

use chaos_osc::basic::{hash_bipolar, smooth_noise, waveform_sample, BasicWave};
use clap_plugin_support::HostTransport;
use note_values::Length;

use crate::dsp::pow2;
use crate::params::{
    mod_amount, osc_freedom, osc_level, NUM_OSC, PARAM_SPECS, PARAM_UNISON_DETUNE,
    PARAM_UNISON_WIDTH, UNISON_OSC,
};

/// Frames between the LFO -> Osc's evaluations (the analog drift's step).
pub(crate) const LFO_GRID: u32 = analog_character::DRIFT_STEP_FRAMES;
/// A Fine destination at depth 100 % bends this many cents above the
/// pitch (below it at -100 %).
const FINE_CENTS: f64 = 100.0;
/// Jitter (see [`VoiceLfo`]): each row's rate off by up to this share,
/// its phase by up to half a cycle, at Jitter 0.5; above 0.75 the rate
/// also wobbles by up to [`JITTER_WOBBLE`] at [`JITTER_WOBBLE_HZ`].
const JITTER_RATE: f64 = 0.1;
const JITTER_WOBBLE: f64 = 0.15;
pub(crate) const JITTER_WOBBLE_HZ: f64 = 0.3;
/// Mixed into a note's seed for its LFO draws, so they are not the same
/// numbers its analog temperature draws.
pub(crate) const LFO_SEED_SALT: u64 = 0x004C_464F;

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

    /// How far into its cycle an LFO -> Osc row reads this shape at its
    /// phase 0, so that it starts at the wave's bottom ([`unipolar`] 0, the
    /// target at its setting) and rises: Sine and Triangle from their
    /// trough, Saw from the foot of its ramp, Square in its low half. The
    /// noise shapes have no start to move to.
    pub(crate) fn osc_row_start(self) -> f64 {
        match self {
            LfoShape::Sine | LfoShape::Triangle => 0.75,
            LfoShape::Saw | LfoShape::Square => 0.5,
            LfoShape::SampleHold | LfoShape::SmoothNoise => 0.0,
        }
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
        self.value_salted(shape, dt, 0)
    }

    /// [`Self::value`] with the noise shapes' values keyed by `salt` too,
    /// so a jittered row draws its own.
    #[inline]
    pub(crate) fn value_salted(&self, shape: LfoShape, dt: f64, salt: u64) -> f64 {
        let key = self.cycle.wrapping_add(salt);
        let v = match shape {
            LfoShape::Sine => waveform_sample(BasicWave::Sine, self.phase, dt),
            LfoShape::Triangle => waveform_sample(BasicWave::Triangle, self.phase, dt),
            LfoShape::Saw => waveform_sample(BasicWave::Saw, self.phase, dt),
            LfoShape::Square => waveform_sample(BasicWave::Block, self.phase, dt),
            LfoShape::SampleHold => hash_bipolar(key),
            LfoShape::SmoothNoise => smooth_noise(key, self.phase),
        };
        v as f64
    }
}

/// An LFO value (-1..1) read as 0..1, how the LFO -> Osc moves a target:
/// a signed depth then pushes it to one side of its setting only, so the
/// sign means up or down rather than the wave turned over.
#[inline]
pub(crate) fn unipolar(v: f64) -> f64 {
    0.5 * (v + 1.0)
}

/// Where one oscillator's LFO -> Osc row goes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum OscTarget {
    #[default]
    None,
    /// Moves the oscillator's Chaos (Freedom); on Noise that slider is
    /// its slope.
    Chaos,
    /// Moves its Level.
    Level,
    /// Moves its balance from where its pan (or a unison stack's spread)
    /// puts it.
    Pan,
    /// Bends it by up to [`FINE_CENTS`].
    Fine,
    /// Moves its outgoing cross-mod Amount (Osc 1 and 2 only).
    ModAmount,
    /// Moves the Unison Detune (Osc 3 only).
    Detune,
    /// Moves the Unison Width (Osc 3 only).
    Width,
}

impl OscTarget {
    /// Osc 1's and Osc 2's Target entries, in their params' order.
    pub(crate) const MOD_ROW: [OscTarget; 6] = [
        OscTarget::None,
        OscTarget::Chaos,
        OscTarget::Level,
        OscTarget::Pan,
        OscTarget::Fine,
        OscTarget::ModAmount,
    ];
    /// Osc 3's: it sends no cross-mod, and holds the unison.
    pub(crate) const UNISON_ROW: [OscTarget; 7] = [
        OscTarget::None,
        OscTarget::Chaos,
        OscTarget::Level,
        OscTarget::Pan,
        OscTarget::Fine,
        OscTarget::Detune,
        OscTarget::Width,
    ];
    /// Every target, for tests that try each.
    #[cfg(test)]
    pub(crate) const ALL: [OscTarget; 8] = [
        OscTarget::None,
        OscTarget::Chaos,
        OscTarget::Level,
        OscTarget::Pan,
        OscTarget::Fine,
        OscTarget::ModAmount,
        OscTarget::Detune,
        OscTarget::Width,
    ];

    /// Oscillator `o`'s Target entries.
    pub(crate) fn row(o: usize) -> &'static [OscTarget] {
        if o == UNISON_OSC {
            &Self::UNISON_ROW
        } else {
            &Self::MOD_ROW
        }
    }

    /// Oscillator `o`'s Target param value as a target.
    pub(crate) fn from_value(value: f64, o: usize) -> Self {
        let row = Self::row(o);
        row[(value.round().max(0.0) as usize).min(row.len() - 1)]
    }

    /// The knob a target moves, as the row's `base` reads it on
    /// oscillator `o`: its range is the target's (see [`Self::reach`]).
    pub(crate) fn knob(self, o: usize) -> Option<usize> {
        match self {
            OscTarget::Chaos => Some(osc_freedom(o)),
            OscTarget::Level => Some(osc_level(o)),
            OscTarget::ModAmount => (o < UNISON_OSC).then(|| mod_amount(o)),
            OscTarget::Detune => Some(PARAM_UNISON_DETUNE),
            OscTarget::Width => Some(PARAM_UNISON_WIDTH),
            OscTarget::None | OscTarget::Pan | OscTarget::Fine => None,
        }
    }

    /// How far depth 100 % moves the target (`span`) and the range it is
    /// kept in. A knob's target spans the knob's whole range, so 100 %
    /// from the bottom reaches the top. Pan is the balance offset from the
    /// oscillator's own placement (0), one side fully at 100 %; Fine a
    /// bend in cents from the pitch, which its Fine knob already holds.
    fn reach(self) -> (f64, f64, f64) {
        if let Some(knob) = self.knob(0) {
            let spec = &PARAM_SPECS[knob];
            return (spec.max - spec.min, spec.min, spec.max);
        }
        match self {
            OscTarget::Pan => (1.0, -1.0, 1.0),
            OscTarget::Fine => (FINE_CENTS, -FINE_CENTS, FINE_CENTS),
            _ => (0.0, 0.0, 0.0),
        }
    }

    /// The row's applied value for a signed depth `d` (depth times the
    /// phase-in/out level, -1..1), the LFO at `u` (0..1, [`unipolar`]) and
    /// the target's own setting `base`: the target moves to `base + d · u
    /// · span`, kept in its range, so a positive depth only ever raises it
    /// and a negative one only lowers it. The value is that move as an
    /// offset from `base` (in the knob's units), and for Fine the pitch
    /// ratio it bends by, so it interpolates without a `pow2` per sample.
    fn applied(self, d: f64, u: f64, base: f64) -> f64 {
        if self == OscTarget::None {
            return self.rest();
        }
        let (span, lo, hi) = self.reach();
        let offset = (base + d * u * span).clamp(lo, hi) - base;
        if self == OscTarget::Fine {
            pow2(offset / 1200.0)
        } else {
            offset
        }
    }

    /// Its applied value at rest: no offset, or a pitch ratio of 1.
    fn rest(self) -> f64 {
        match self {
            OscTarget::Fine => 1.0,
            _ => 0.0,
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
    /// Each row's target's own setting (its knob's value; 0 for Pan and
    /// Fine), which the row moves from.
    pub(crate) base: [f64; NUM_OSC],
    /// Where in its cycle the LFO is read, in cycles (-0.5..0.5) from the
    /// shape's start ([`LfoShape::osc_row_start`]).
    pub(crate) phase: f64,
    /// Sync while the song plays: the song clock the LFO follows.
    pub(crate) sync: Option<SyncClock>,
    /// 0..1: how far each voice's rows run apart (see [`VoiceLfo`]).
    pub(crate) jitter: f64,
    /// The jitter wobble's clock step per grid point, in cycles.
    pub(crate) wobble_step: f64,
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

    /// Row `o` may raise `target` above its setting (a positive depth on
    /// it): a Level or Amount at 0 then still has to run.
    pub(crate) fn may_raise(&self, o: usize, target: OscTarget) -> bool {
        self.heard_target(o) == target && self.depth[o] > 0.0
    }
}

/// The song clock a synced LFO follows: the host's transport for the
/// block, the frames already rendered of it, the division.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SyncClock {
    pub(crate) transport: HostTransport,
    /// Frames of the host block rendered before this sub-block.
    pub(crate) offset: f64,
    pub(crate) beats_per_cycle: f64,
    pub(crate) sample_rate: f64,
}

impl SyncClock {
    /// LFO cycles at `frame` of the sub-block: the song position (wrapped
    /// at the loop's end when `wrap`) over the division.
    fn cycles_at(&self, frame: f64, wrap: bool) -> f64 {
        let mut transport = self.transport;
        if !wrap {
            transport.loop_beats = None;
        }
        transport.cycles_at(
            self.offset + frame,
            self.sample_rate,
            120.0,
            Length::Quarters(self.beats_per_cycle),
        )
    }
}

/// The LFO -> Osc's modulation of the three oscillators for one frame:
/// the identity where no row aims.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct OscMods {
    /// Added to each oscillator's Level knob.
    pub(crate) level_offset: [f64; NUM_OSC],
    /// Left and right balance gains.
    pub(crate) balance: [(f64, f64); NUM_OSC],
    pub(crate) ratio: [f64; NUM_OSC],
    /// Added to the Amount knob of the cross-mod route out of each
    /// oscillator (into o + 1).
    pub(crate) mod_amount_offset: [f64; NUM_OSC],
}

impl OscMods {
    pub(crate) const IDENTITY: OscMods = OscMods {
        level_offset: [0.0; NUM_OSC],
        balance: [(1.0, 1.0); NUM_OSC],
        ratio: [1.0; NUM_OSC],
        mod_amount_offset: [0.0; NUM_OSC],
    };
}

/// One voice's LFO -> Osc state (see the top of this file).
///
/// Jitter: every row of every voice reads the LFO a little apart. Up to
/// 0.5 its rate is off by a random share (up to [`JITTER_RATE`] at 0.5)
/// and its phase by a random offset (up to half a cycle), both drawn per
/// note; from 0.5 to 1 the phase offsets move to an even spread over the
/// voices (by note-on count, 16 places) and the three rows (a third of a
/// cycle apart), as in Sugar Bytes' Aparillo; from 0.75 the rates also
/// wobble slowly. At 0 every row reads the voice's one cursor, and on Free
/// every voice reads the same value.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct VoiceLfo {
    /// Per row, its draws for Jitter: a rate share and a phase, -1..1.
    rate_draw: [f64; NUM_OSC],
    phase_draw: [f64; NUM_OSC],
    /// The voice's place in the even spread, 0..1.
    spread: f64,
    /// Per row, the cycles its rate offset has added up.
    drift: [f64; NUM_OSC],
    /// The rate wobble's clock, in its own cycles.
    wobble_clock: f64,
    /// Keys a jittered row's noise values.
    salt: u64,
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
    /// At note-on: every row at rest, the phase-in from 0; its Jitter
    /// drawn from the note's `seed`, its spread place from `note_count`
    /// (the note-ons since the last Stop).
    pub(crate) fn start(seed: u64, note_count: u64) -> Self {
        let mut draws = analog_character::Draws::new(seed);
        Self {
            rate_draw: std::array::from_fn(|_| draws.bipolar()),
            phase_draw: std::array::from_fn(|_| draws.bipolar()),
            spread: (note_count % 16) as f64 / 16.0,
            salt: seed,
            ..Self::default()
        }
    }

    /// Row `o`'s cursor: the voice's own (Jitter 0, or no Jitter on this
    /// grid step), or moved by its rate drift and phase offset.
    fn row_cursor(
        &mut self,
        cursor: &LfoCursor,
        set: &OscLfoSettings,
        o: usize,
        advanced: f64,
    ) -> LfoCursor {
        let j = set.jitter;
        if j <= 0.0 {
            return *cursor;
        }
        let random = (2.0 * j).min(1.0);
        let even = (2.0 * j - 1.0).max(0.0);
        let wobble_amount = (4.0 * j - 3.0).max(0.0) * JITTER_WOBBLE;
        let wobble = if wobble_amount > 0.0 {
            let key = self
                .salt
                .wrapping_add(o as u64 * 7919)
                .wrapping_add(self.wobble_clock as u64);
            wobble_amount * smooth_noise(key, self.wobble_clock.fract()) as f64
        } else {
            0.0
        };
        self.drift[o] += advanced * (random * JITTER_RATE * self.rate_draw[o] + wobble);
        let random_phase = 0.5 * random * self.phase_draw[o];
        let even_phase = self.spread + o as f64 / NUM_OSC as f64;
        let offset = random_phase + (even_phase - random_phase) * even;
        cursor.shifted(offset + self.drift[o])
    }

    /// A Mono or Legato retrigger: the cursor and phase-in from the start,
    /// the note's Jitter draws kept.
    pub(crate) fn restart(&mut self) {
        *self = Self {
            rate_draw: self.rate_draw,
            phase_draw: self.phase_draw,
            spread: self.spread,
            salt: self.salt,
            ..Self::default()
        };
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

    /// Osc 3's row on Detune or Width: the target and its offsets (in the
    /// knob's units) at the last and the next grid point.
    pub(crate) fn unison_offsets(&self) -> Option<(OscTarget, f64, f64)> {
        let o = UNISON_OSC;
        matches!(self.target[o], OscTarget::Detune | OscTarget::Width)
            .then(|| (self.target[o], self.from[o], self.to[o]))
    }

    /// How far this frame is between the last grid point and the next,
    /// 0..1 (after [`Self::step`]).
    #[inline]
    pub(crate) fn grid_t(&self) -> f64 {
        1.0 - self.countdown as f64 / LFO_GRID as f64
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
        let next = frame as f64 + grid;
        // How far the LFO moved for this voice this grid step (which a
        // jittered row's rate offset scales), and where it is now. Synced,
        // it follows the song clock and only the depth phases in.
        let (advanced, cursor) = match (&set.sync, set.retrig) {
            (Some(clock), true) => {
                let advanced = clock.cycles_at(next, false) - clock.cycles_at(frame as f64, false);
                self.cursor.advance(advanced);
                (advanced, self.cursor)
            }
            (Some(clock), false) => {
                let advanced = clock.cycles_at(next, false) - clock.cycles_at(frame as f64, false);
                (
                    advanced,
                    LfoCursor::default().shifted(clock.cycles_at(next, true)),
                )
            }
            (None, true) => {
                let advanced = set.step * fade * grid;
                self.cursor.advance(advanced);
                (advanced, self.cursor)
            }
            (None, false) => {
                self.lag += set.step * (1.0 - fade) * grid;
                let cursor = set
                    .free_base
                    .shifted(set.step * (set.free_frames + next) - self.lag);
                (set.step * fade * grid, cursor)
            }
        };
        self.fade = fade;
        // Read from the shape's start, so a row begins at its setting, and
        // the Phase knob that much earlier or later.
        let offset = set.shape.osc_row_start() + set.phase;
        let cursor = if offset != 0.0 {
            cursor.shifted(offset)
        } else {
            cursor
        };
        if set.jitter > 0.0 {
            self.wobble_clock += set.wobble_step;
        }
        let salt = if set.jitter > 0.0 { self.salt } else { 0 };
        for o in 0..NUM_OSC {
            let target = set.heard_target(o);
            if target != self.target[o] {
                // A new destination starts from its own rest value.
                self.from[o] = target.rest();
                self.target[o] = target;
            }
            if target == OscTarget::None {
                self.to[o] = target.rest();
                continue;
            }
            let row = self.row_cursor(&cursor, set, o, advanced);
            let u = unipolar(row.value_salted(set.shape, set.step * grid, salt));
            self.to[o] = target.applied(set.depth[o] * fade, u, set.base[o]);
        }
        self.countdown = LFO_GRID;
    }

    /// This frame's modulation (after [`Self::step`]).
    #[inline]
    pub(crate) fn mods(&self) -> OscMods {
        let t = self.grid_t();
        let mut m = OscMods::IDENTITY;
        for o in 0..NUM_OSC {
            let x = self.from[o] + (self.to[o] - self.from[o]) * t;
            match self.target[o] {
                OscTarget::Level => m.level_offset[o] = x,
                OscTarget::Pan => {
                    let (l, r) = stereo::balance(x as f32);
                    m.balance[o] = (f64::from(l), f64::from(r));
                }
                OscTarget::Fine => m.ratio[o] = x,
                OscTarget::ModAmount => m.mod_amount_offset[o] = x,
                // Chaos steps per grid point; Detune and Width move the
                // unison voices (`unison_offsets`).
                OscTarget::None | OscTarget::Chaos | OscTarget::Detune | OscTarget::Width => {}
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

    /// A row's `u` (0..1) of `shape` at `n` grid points `step` apart from
    /// phase 0, read from the shape's start as the rows read it.
    fn row_run(shape: LfoShape, step: f64, n: usize) -> Vec<f64> {
        let mut c = LfoCursor::default();
        (0..n)
            .map(|_| {
                let u = unipolar(c.shifted(shape.osc_row_start()).value(shape, step));
                c.advance(step);
                u
            })
            .collect()
    }

    #[test]
    fn every_shape_read_as_0_to_1_stays_in_range_and_the_saw_rises_from_0_to_1() {
        for shape in LfoShape::ALL {
            for u in row_run(shape, 0.003, 10_000) {
                assert!((0.0..=1.0).contains(&u), "{shape:?}: {u}");
            }
        }
        // The Saw rises from 0 at phase 0 to the top at the cycle's end and
        // drops there: one fall per cycle, a rise everywhere else.
        let u = row_run(LfoShape::Saw, 0.001, 1500);
        // Phase 0 is the drop itself, which PolyBLEP softens to its middle
        // over a step; the clean ramp starts at 0.
        assert!(LfoCursor::default().shifted(0.5).value(LfoShape::Saw, 0.0) == -1.0);
        assert!(u[1] < 0.01, "{}", u[1]);
        assert!(u[1..].windows(2).take(990).all(|w| w[1] > w[0]), "rises");
        // The drop is softened over a step or two: count where a fall begins.
        let falling: Vec<bool> = u[1..].windows(2).map(|w| w[1] < w[0]).collect();
        let falls = falling.windows(2).filter(|f| f[1] && !f[0]).count();
        assert_eq!(falls, 1, "one drop per cycle");
        let top = u.iter().cloned().fold(0.0, f64::max);
        assert!(top > 0.99, "{top}");
    }

    #[test]
    fn a_row_reads_every_periodic_shape_from_0_and_rising() {
        for shape in [
            LfoShape::Sine,
            LfoShape::Triangle,
            LfoShape::Saw,
            LfoShape::Square,
        ] {
            let start = LfoCursor::default().shifted(shape.osc_row_start());
            // The clean wave (no PolyBLEP) at phase 0 is its bottom.
            assert!(unipolar(start.value(shape, 0.0)).abs() < 1e-12, "{shape:?}");
            // A grid step on it has risen, or for the Square stays low.
            let u = row_run(shape, 0.001, 300);
            if shape == LfoShape::Square {
                assert!(u[2..].iter().all(|&x| x == 0.0), "{shape:?}");
            } else {
                assert!(u[2..].windows(2).all(|w| w[1] > w[0]), "{shape:?} rises");
            }
        }
    }

    #[test]
    fn a_row_s_square_is_low_for_the_first_half_and_high_for_the_second() {
        let u = row_run(LfoShape::Square, 0.001, 2000);
        for (i, &x) in u.iter().enumerate() {
            // PolyBLEP softens each edge over a step either side.
            let near_edge = [0, 500, 1000, 1500, 2000]
                .iter()
                .any(|&e: &usize| i.abs_diff(e) <= 1);
            if near_edge {
                continue;
            }
            let high = (i % 1000) >= 500;
            assert_eq!(x, if high { 1.0 } else { 0.0 }, "step {i}");
        }
    }

    #[test]
    fn the_noise_shapes_are_read_as_they_are() {
        assert_eq!(LfoShape::SampleHold.osc_row_start(), 0.0);
        assert_eq!(LfoShape::SmoothNoise.osc_row_start(), 0.0);
    }

    /// The Filter LFO reads the cursor itself, with no start moved: its
    /// sine rises through 0 at phase 0, bipolar around the setting.
    #[test]
    fn the_filter_lfo_s_sine_still_rises_through_0_at_phase_0() {
        let step = 0.001;
        for (k, v) in run(LfoShape::Sine, step, 1000).into_iter().enumerate() {
            let expected = (k as f64 * step * 2.0 * std::f64::consts::PI).sin();
            assert!((v - expected).abs() < 1e-6, "step {k}: {v} vs {expected}");
        }
    }

    /// Each target's setting tried: the bottom, the middle and the top of
    /// its range, and a little inside each end.
    fn bases(target: OscTarget) -> Vec<f64> {
        let (_, lo, hi) = target.reach();
        match target.knob(0) {
            Some(_) => [0.0, 0.1, 0.5, 0.9, 1.0]
                .map(|t| lo + (hi - lo) * t)
                .to_vec(),
            // Pan and Fine move from the oscillator's own placement.
            None => vec![0.0],
        }
    }

    /// Where `target` stands from `base` at depth `d` and LFO `u`, in the
    /// knob's units (Fine in cents).
    fn moved(target: OscTarget, d: f64, u: f64, base: f64) -> f64 {
        let applied = target.applied(d, u, base);
        if target == OscTarget::Fine {
            base + 1200.0 * applied.log2()
        } else {
            base + applied
        }
    }

    #[test]
    fn at_depth_0_every_target_rests_at_its_setting() {
        for target in OscTarget::ALL {
            for base in bases(target) {
                for u in [0.0, 0.3, 1.0] {
                    assert_eq!(target.applied(0.0, u, base), target.rest(), "{target:?}");
                }
            }
        }
    }

    #[test]
    fn a_positive_depth_only_raises_its_target_and_a_negative_one_only_lowers_it() {
        let us: Vec<f64> = (0..=20).map(|i| i as f64 / 20.0).collect();
        for target in &OscTarget::ALL[1..] {
            let target = *target;
            let (span, lo, hi) = target.reach();
            for base in bases(target) {
                for d in [0.3, 1.0] {
                    for &u in &us {
                        let up = moved(target, d, u, base);
                        let down = moved(target, -d, u, base);
                        assert!(up >= base - 1e-9, "{target:?} {base} {d} {u}: {up}");
                        assert!(down <= base + 1e-9, "{target:?} {base} -{d} {u}: {down}");
                        assert!((lo - 1e-9..=hi + 1e-9).contains(&up));
                        assert!((lo - 1e-9..=hi + 1e-9).contains(&down));
                    }
                }
                // At the wave's top 100 % reaches a whole span away, or
                // the end of the range.
                let top = moved(target, 1.0, 1.0, base);
                let bottom = moved(target, -1.0, 1.0, base);
                assert!(
                    (top - (base + span).min(hi)).abs() < 1e-9,
                    "{target:?} {base}: {top}"
                );
                assert!(
                    (bottom - (base - span).max(lo)).abs() < 1e-9,
                    "{target:?} {base}: {bottom}"
                );
                // At the wave's bottom it stands at its setting.
                assert!((moved(target, 1.0, 0.0, base) - base).abs() < 1e-9);
                assert!((moved(target, -1.0, 0.0, base) - base).abs() < 1e-9);
            }
        }
    }

    #[test]
    fn a_level_at_its_maximum_ignores_a_positive_depth() {
        let level = OscTarget::Level;
        let (_, _, max) = level.reach();
        for u in [0.0, 0.5, 1.0] {
            assert_eq!(level.applied(1.0, u, max), 0.0);
        }
        assert!(
            (level.applied(-1.0, 1.0, max) + max).abs() < 1e-12,
            "down to 0"
        );
    }

    #[test]
    fn the_reach_of_each_target_is_its_knob_s_range() {
        assert_eq!(OscTarget::Level.reach(), (1.0, 0.0, 1.0));
        assert_eq!(OscTarget::ModAmount.reach(), (1.0, 0.0, 1.0));
        assert_eq!(OscTarget::Chaos.reach(), (1.0, 0.0, 1.0));
        assert_eq!(
            OscTarget::Detune.reach(),
            (
                crate::params::MAX_DETUNE_CENTS,
                0.0,
                crate::params::MAX_DETUNE_CENTS
            )
        );
        assert_eq!(OscTarget::Width.reach(), (100.0, 0.0, 100.0));
        assert_eq!(OscTarget::Fine.reach(), (100.0, -100.0, 100.0));
        assert_eq!(OscTarget::Pan.reach(), (1.0, -1.0, 1.0));
        assert!((OscTarget::Fine.applied(1.0, 1.0, 0.0) - pow2(100.0 / 1200.0)).abs() < 1e-12);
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
            base: [0.0; NUM_OSC],
            phase: 0.0,
            sync: None,
            jitter: 0.0,
            wobble_step: 0.0,
            free_base: LfoCursor::default(),
            free_frames: 0.0,
        }
    }

    /// Between grid points the applied value moves in a straight line, so
    /// a Level row never steps.
    #[test]
    fn a_row_moves_smoothly_between_grid_points() {
        let set = settings(true, OscTarget::Level, 1.0);
        let mut lfo = VoiceLfo::start(1, 0);
        let mut last = 0.0;
        for f in 0..48_000 {
            lfo.step(&set, f % 256);
            let level = lfo.mods().level_offset[0];
            assert!((0.0..=1.0).contains(&level));
            assert!((level - last).abs() < 0.01, "frame {f}: {last} -> {level}");
            last = level;
        }
    }

    /// A Level row's offsets over `frames` from note-on (Retrig, from Level
    /// 1 at `depth` on `shape`, 3 Hz at 48 kHz: a cycle in 16 000 frames).
    fn level_row(shape: LfoShape, depth: f64, phase: f64, frames: usize) -> Vec<f64> {
        let mut set = settings(true, OscTarget::Level, depth);
        set.shape = shape;
        set.base = [1.0; NUM_OSC];
        set.phase = phase;
        let mut lfo = VoiceLfo::start(1, 0);
        (0..frames)
            .map(|f| {
                lfo.step(&set, f % 256);
                lfo.mods().level_offset[0]
            })
            .collect()
    }

    /// A negative depth on a saw falls from the setting: from note-on a
    /// Level row at 1 runs down from it for a whole cycle without a rise,
    /// jumps back to it at the cycle's end and falls again.
    #[test]
    fn a_negative_depth_on_a_saw_falls_from_the_setting() {
        let offsets = level_row(LfoShape::Saw, -1.0, 0.0, 32_000);
        assert!(offsets.iter().all(|&x| x <= 0.0), "never above the setting");
        // The note's first frame is 1/64 of the way to the first grid point.
        assert!(offsets[0] > -1e-4, "starts at the setting: {}", offsets[0]);
        let first = &offsets[..15_800];
        assert!(first.windows(2).all(|w| w[1] <= w[0] + 1e-12), "falls");
        assert!(first[LFO_GRID as usize] > -0.01 && first[15_799] < -0.95);
        // The only rises are the drops at each cycle's end.
        let cycle = 16_000;
        let grid = LFO_GRID as usize;
        for i in 1..offsets.len() {
            if offsets[i] > offsets[i - 1] + 1e-12 {
                let into = (i + 2 * grid) % cycle;
                assert!(into < 3 * grid, "rose at frame {i}");
            }
        }
        assert!(offsets[cycle + 2 * grid] > -0.05, "back at the setting");
    }

    /// With Retrig every periodic shape's Level row starts at the knob's
    /// level on the note's first frame and stays near it for a grid step
    /// (64 frames, over which a row read from the wave's middle reached
    /// half its swing).
    #[test]
    fn a_retriggered_level_row_starts_at_the_knob_s_level() {
        for shape in [
            LfoShape::Sine,
            LfoShape::Triangle,
            LfoShape::Saw,
            LfoShape::Square,
        ] {
            let offsets = level_row(shape, -1.0, 0.0, LFO_GRID as usize);
            assert!(offsets[0] > -1e-3, "{shape:?}: {}", offsets[0]);
            assert!(
                offsets.iter().all(|&x| x > -0.02),
                "{shape:?}: {:?}",
                offsets.last()
            );
        }
    }

    /// A positive Fine row starts at the unbent pitch: a ratio of 1 on the
    /// note's first frame, rising from there.
    #[test]
    fn a_retriggered_fine_row_starts_at_the_unbent_pitch() {
        let set = settings(true, OscTarget::Fine, 1.0);
        let mut lfo = VoiceLfo::start(1, 0);
        let ratios: Vec<f64> = (0..4000)
            .map(|f| {
                lfo.step(&set, f % 256);
                lfo.mods().ratio[0]
            })
            .collect();
        assert!((ratios[0] - 1.0).abs() < 1e-6, "{}", ratios[0]);
        assert!(ratios[LFO_GRID as usize] - 1.0 < 1e-4);
        assert!(ratios.windows(2).all(|w| w[1] >= w[0]), "rises");
        assert!(ratios[3999] > 1.01);
    }

    /// Phase +50 % starts a sine row at its far end: the first grid point
    /// already stands a whole depth from the setting.
    #[test]
    fn phase_plus_50_starts_a_sine_row_at_its_far_end() {
        let offsets = level_row(LfoShape::Sine, -1.0, 0.5, 2 * LFO_GRID as usize);
        let grid = LFO_GRID as usize;
        assert!(offsets[grid] < -0.99, "{}", offsets[grid]);
        let at_0 = level_row(LfoShape::Sine, -1.0, 0.0, 2 * grid);
        assert!(at_0[grid] > -0.01, "{}", at_0[grid]);
    }

    /// A phase-in grows the depth from 0: early on the row barely moves.
    #[test]
    fn a_phase_in_grows_the_depth_from_zero() {
        let mut set = settings(true, OscTarget::Pan, 1.0);
        set.fade_in_step = 1.0 / 750.0; // about a second at 48 kHz
        let mut lfo = VoiceLfo::start(1, 0);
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

    /// Two voices' Pan rows over a second on the Free cursor at `jitter`.
    fn two_voices(jitter: f64) -> (Vec<f64>, Vec<f64>) {
        let mut set = settings(false, OscTarget::Pan, 1.0);
        set.jitter = jitter;
        set.wobble_step = JITTER_WOBBLE_HZ * LFO_GRID as f64 / 48_000.0;
        let (mut a, mut b) = (VoiceLfo::start(11, 0), VoiceLfo::start(22, 8));
        let (mut va, mut vb) = (Vec::new(), Vec::new());
        for f in 0..48_000 {
            a.step(&set, f % 256);
            b.step(&set, f % 256);
            va.push(a.to[0]);
            vb.push(b.to[0]);
        }
        (va, vb)
    }

    /// Jitter 0 on Free: every voice reads the one cursor, the same value.
    #[test]
    fn without_jitter_every_voice_reads_the_same_free_value() {
        let (a, b) = two_voices(0.0);
        assert_eq!(a, b);
    }

    /// Some Jitter sets voices apart; at 1 two voices eight places apart in
    /// the even spread sit half a cycle apart: a sine reads opposite values.
    #[test]
    fn jitter_sets_voices_apart_and_spreads_them_evenly_at_one() {
        let (a, b) = two_voices(0.3);
        assert_ne!(a, b);
        let mut set = settings(false, OscTarget::Pan, 1.0);
        set.jitter = 1.0;
        let (mut x, mut y) = (VoiceLfo::start(5, 0), VoiceLfo::start(5, 8));
        for f in 0..LFO_GRID as usize + 1 {
            x.step(&set, f);
            y.step(&set, f);
        }
        // Rate jitter has had one grid step to act, so nearly opposite:
        // the two balance offsets add up to the depth.
        assert!(
            (x.to[0] + y.to[0] - 1.0).abs() < 0.05,
            "{} vs {}",
            x.to[0],
            y.to[0]
        );
    }
}
