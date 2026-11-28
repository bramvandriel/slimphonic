//! The one place for "which notes are in this scale": membership, the pitch-class mask and
//! the steps of a scale across the octaves. A scale is a root pitch class and a set of
//! semitones above it; the app's `KeyboardScale::steps` is the one builder, so no other file
//! does scale maths (`source_audit` keeps it so).
//!
//! Conventions:
//! - A pitch is a MIDI note; only its pitch class and octave matter to the maths.
//! - Steps count in-scale notes. Step 0 is the root at pitch `root` (0..=11, the root's lowest
//!   octave), step 1 the next scale note up, and so on across octaves; a step below the root is
//!   negative. A scale of `len()` notes puts step `len()` an octave above step 0.
//! - An off-scale pitch sits between two steps: `step_of` gives the step BELOW it and a
//!   positive alteration in semitones.
//! - `pitch_of` and `shift` give `None` outside 0..=127.
//! - The interval list is read as a set: duplicates and order do not matter, each value is
//!   taken modulo 12, so a malformed list cannot panic. An empty list is an empty scale (no
//!   notes, `len() == 0`, every lookup `None` or step 0).

/// A scale: a root pitch class and the pitch classes above it, held as a 12-bit set.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Scale {
    root: u8,
    /// Bit `i` set: the note `i` semitones above the root belongs to the scale.
    degrees: u16,
}

impl Scale {
    /// `intervals` are the semitones above `root` (any pitch class, wrapped into 0..12).
    pub fn new(root: u8, intervals: &[i32]) -> Self {
        let degrees = intervals
            .iter()
            .fold(0u16, |set, &i| set | 1 << i.rem_euclid(12));
        Self {
            root: root % 12,
            degrees,
        }
    }

    /// How many notes the scale has per octave.
    pub fn len(&self) -> usize {
        self.degrees.count_ones() as usize
    }

    pub fn is_empty(&self) -> bool {
        self.degrees == 0
    }

    /// The semitones above the root of each scale note, ascending.
    pub fn degrees(&self) -> impl Iterator<Item = u8> + '_ {
        (0..12u8).filter(|&d| (self.degrees >> d) & 1 == 1)
    }

    /// Whether `pitch`'s pitch class belongs to the scale, in any octave.
    pub fn contains(&self, pitch: u8) -> bool {
        (self.degrees >> self.relative(pitch).1) & 1 == 1
    }

    /// The scale's pitch classes as a set, bit 0 = C.
    pub fn pitch_class_mask(&self) -> u16 {
        let up = u32::from(self.degrees) << self.root;
        ((up | up >> 12) & 0xFFF) as u16
    }

    /// `pitch`'s step and how many semitones it lies above that step's note: 0 for a scale note,
    /// above 0 for an off-scale one (which belongs to the step below it).
    pub fn step_of(&self, pitch: u8) -> (i32, i8) {
        let len = self.len() as i32;
        if len == 0 {
            return (0, 0);
        }
        let (mut octave, mut rel) = self.relative(pitch);
        let below = |rel: u32| self.degrees & ((2u32 << rel) - 1) as u16;
        let mut set = below(rel);
        if set == 0 {
            // Below the octave's first scale note: the previous octave's last one.
            octave -= 1;
            rel += 12;
            set = self.degrees;
        }
        let nearest = 15 - set.leading_zeros();
        (
            octave * len + set.count_ones() as i32 - 1,
            (rel - nearest) as i8,
        )
    }

    /// The pitch of `step`, `None` outside 0..=127 (or for an empty scale).
    pub fn pitch_of(&self, step: i32) -> Option<u8> {
        let len = self.len() as i32;
        if len == 0 {
            return None;
        }
        let degree = self.degrees().nth(step.rem_euclid(len) as usize)?;
        let pitch =
            step.div_euclid(len).checked_mul(12)? + i32::from(self.root) + i32::from(degree);
        u8::try_from(pitch).ok().filter(|&p| p <= 127)
    }

    /// `pitch` moved by `steps` scale steps. `None` for an off-scale `pitch` (it has no place
    /// on the steps to count from) and when the result leaves 0..=127.
    pub fn shift(&self, pitch: u8, steps: i32) -> Option<u8> {
        if !self.contains(pitch) {
            return None;
        }
        self.pitch_of(self.step_of(pitch).0.checked_add(steps)?)
    }

    /// `pitch`'s octave above the root's and its semitones above the root's note in it.
    fn relative(&self, pitch: u8) -> (i32, u32) {
        let rel = i32::from(pitch) - i32::from(self.root);
        (rel.div_euclid(12), rel.rem_euclid(12) as u32)
    }
}

#[cfg(test)]
mod tests;
