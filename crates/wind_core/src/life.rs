//! The slow drift of a held note: pitch and level wander a little, so a long note is alive
//! and two strikes of one key are not copies. Smooth noise under 1 Hz, seeded by the key and
//! how often it was struck since the last reset (as `piano_core`'s variation), read from the
//! note's own frame count, never from a clock.

use piano_core::grid::GRID;
use xorshift::{seed, XorShift64Star};

/// The drift's reach, either way: pitch in cents, level in dB.
pub const DRIFT_CENTS: f64 = 3.0;
pub const DRIFT_DB: f64 = 0.3;
/// Seconds between two of the noise's random values; the path between them is a smoothstep.
const KNOT_SECS: f64 = 1.0;
/// Tags the seed, so these draws are not another module's.
const TAG: u64 = 0x5749_4e44_4c49_4645;

#[derive(Clone, Copy)]
pub(crate) struct Drift {
    seed: u64,
    knot: u64,
    /// Per lane (pitch, level), the random values at `knot` and the next.
    values: [[f64; 2]; 2],
}

impl Drift {
    pub(crate) fn new(key: u8, strikes: u32) -> Self {
        let mut d = Self {
            seed: seed(&[TAG, u64::from(key), u64::from(strikes)]),
            knot: 0,
            values: [[0.0; 2]; 2],
        };
        d.load(0);
        d
    }

    fn load(&mut self, knot: u64) {
        self.knot = knot;
        for (lane, pair) in self.values.iter_mut().enumerate() {
            for (j, v) in pair.iter_mut().enumerate() {
                let s = seed(&[self.seed, lane as u64, knot + j as u64]);
                *v = XorShift64Star::new(s).next_bipolar();
            }
        }
    }

    /// `(cents, dB)` of the drift `elapsed` frames into the note.
    pub(crate) fn at(&mut self, elapsed: u64, rate: f64) -> (f64, f64) {
        let t = elapsed as f64 / (KNOT_SECS * rate);
        let knot = t as u64;
        if knot != self.knot {
            self.load(knot);
        }
        let s = t - knot as f64;
        let s = s * s * (3.0 - 2.0 * s);
        let lane = |i: usize| self.values[i][0] + (self.values[i][1] - self.values[i][0]) * s;
        (DRIFT_CENTS * lane(0), DRIFT_DB * lane(1))
    }
}

/// An added player's entry in ms after the first, between these (by ear, the owner's to change).
const ENTRY_MS: (f64, f64) = (10.0, 30.0);

/// The entry of one added player, seeded by the key and its strike count as the drift is.
pub(crate) fn entry_ms(key: u8, strikes: u32) -> f64 {
    let mut rng = XorShift64Star::new(seed(&[TAG ^ 2, u64::from(key), u64::from(strikes)]));
    ENTRY_MS.0 + (ENTRY_MS.1 - ENTRY_MS.0) * (rng.next_bipolar() * 0.5 + 0.5)
}

/// The vibrato's wave enters between these seconds into a note (about 0.4 s in).
const ONSET_SECS: (f64, f64) = (0.25, 0.55);
/// How far a note's own rate and start phase stray from the knob's and zero.
const RATE_SPREAD: f64 = 0.05;

/// One note's vibrato wave: a sine at the Vibrato rate, its start phase and a few percent of
/// rate its own, seeded by the key and its strike count as the drift is. The phase is
/// accumulated per grid cell, so a rate change bends it without a jump.
#[derive(Clone, Copy)]
pub(crate) struct Vibrato {
    phase: f64,
    rate_scale: f64,
}

impl Vibrato {
    pub(crate) fn new(key: u8, strikes: u32) -> Self {
        let mut rng = XorShift64Star::new(seed(&[TAG ^ 1, u64::from(key), u64::from(strikes)]));
        Self {
            phase: rng.next_bipolar() * 0.5 + 0.5,
            rate_scale: 1.0 + RATE_SPREAD * rng.next_bipolar(),
        }
    }

    /// The wave, -1..1 and faded in by the onset, `elapsed` frames into the note, then one
    /// grid cell on.
    pub(crate) fn step(&mut self, elapsed: u64, hz: f64, rate: f64) -> f64 {
        let t = (elapsed as f64 / rate - ONSET_SECS.0) / (ONSET_SECS.1 - ONSET_SECS.0);
        let onset = t.clamp(0.0, 1.0);
        let wave = (std::f64::consts::TAU * self.phase).sin() * onset * onset * (3.0 - 2.0 * onset);
        self.phase = (self.phase + hz * self.rate_scale * GRID as f64 / rate).fract();
        wave
    }
}
