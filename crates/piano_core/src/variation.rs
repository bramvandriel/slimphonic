//! The small difference between two strikes of one key: a pitch, a level and an onset draw,
//! seeded by the key and how often it has been struck since the last reset, so the same
//! project renders the same and sixteen repeats are not sixteen copies.

use xorshift::{seed, XorShift64Star};

/// The draws' reach: pitch in cents either way, level in dB either way, onset delay in ms
/// (inside the file's pre-roll, so the note is late, never early or before the file).
pub const CENTS: f64 = 1.5;
pub const LEVEL_DB: f64 = 0.3;
pub const ONSET_MS: f64 = 1.0;
/// Tags the seed, so these draws are not another module's.
const TAG: u64 = 0x5049_414e_4f56_4152;

/// What one strike draws, to apply to every voice of its note.
#[derive(Clone, Copy, Debug)]
pub struct Strike {
    /// Factor on the playback ratio.
    pub ratio: f64,
    /// Factor on the level.
    pub gain: f32,
    /// File frames the read starts before the onset (0 or more).
    pub back: f64,
}

impl Strike {
    /// No variation: every factor leaves the value as it is.
    pub const NONE: Strike = Strike {
        ratio: 1.0,
        gain: 1.0,
        back: 0.0,
    };
}

/// The strike counters and the switch.
pub struct Variation {
    on: bool,
    strikes: [u32; 128],
}

impl Default for Variation {
    fn default() -> Self {
        Self {
            on: true,
            strikes: [0; 128],
        }
    }
}

impl Variation {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_on(&mut self, on: bool) {
        self.on = on;
    }

    /// Back to the first strike of every key.
    pub fn reset(&mut self) {
        self.strikes = [0; 128];
    }

    /// The draw of the next strike of `key` for a set of `file_rate` and `pre_roll` frames.
    pub fn next(&mut self, key: u8, file_rate: u32, pre_roll: u32) -> Strike {
        let count = &mut self.strikes[usize::from(key) & 127];
        let n = *count;
        *count = count.wrapping_add(1);
        if !self.on {
            return Strike::NONE;
        }
        let mut rng = XorShift64Star::new(seed(&[TAG, u64::from(key), u64::from(n)]));
        let cents = CENTS * rng.next_bipolar();
        let db = LEVEL_DB * rng.next_bipolar();
        let late = 0.5 * (1.0 + rng.next_bipolar());
        Strike {
            ratio: (cents / 1200.0).exp2(),
            gain: decibel::db_to_gain_f64(db) as f32,
            back: (late * ONSET_MS * 1e-3 * f64::from(file_rate)).min(f64::from(pre_roll)),
        }
    }
}
