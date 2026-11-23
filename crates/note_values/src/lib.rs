//! Tempo-synced note values: the lists a synced rate knob steps through, for
//! the app and the bundled plugins alike.
//!
//! A list is slowest first, so a clockwise knob is faster. An index is what a
//! project or a parameter stores: never reorder or insert into a list.

/// How long a note value lasts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Length {
    Quarters(f64),
    /// A multiple of the meter's bar.
    Bars(f64),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NoteValue {
    pub label: &'static str,
    pub length: Length,
}

impl NoteValue {
    /// The length in quarter notes; a bar is `quarters_per_bar` long (3 in 3/4, 3.5 in 7/8).
    pub fn quarters(&self, quarters_per_bar: f64) -> f64 {
        match self.length {
            Length::Quarters(q) => q,
            Length::Bars(bars) => bars * quarters_per_bar,
        }
    }
}

const fn bars(label: &'static str, n: f64) -> NoteValue {
    NoteValue {
        label,
        length: Length::Bars(n),
    }
}

const fn quarters(label: &'static str, q: f64) -> NoteValue {
    NoteValue {
        label,
        length: Length::Quarters(q),
    }
}

/// The automation LFO's divisions, "16 bars" to "1/32T".
pub const LFO: &[NoteValue] = &[
    bars("16 bars", 16.0),
    bars("8 bars", 8.0),
    bars("4 bars", 4.0),
    bars("2 bars", 2.0),
    bars("1 bar", 1.0),
    quarters("1/2.", 3.0),
    quarters("1/2", 2.0),
    quarters("1/2T", 4.0 / 3.0),
    quarters("1/4.", 1.5),
    quarters("1/4", 1.0),
    quarters("1/4T", 2.0 / 3.0),
    quarters("1/8.", 0.75),
    quarters("1/8", 0.5),
    quarters("1/8T", 1.0 / 3.0),
    quarters("1/16.", 0.375),
    quarters("1/16", 0.25),
    quarters("1/16T", 1.0 / 6.0),
    quarters("1/32", 0.125),
    quarters("1/32T", 1.0 / 12.0),
];

pub const LFO_LABELS: &[&str] = &[
    "16 bars", "8 bars", "4 bars", "2 bars", "1 bar", "1/2.", "1/2", "1/2T", "1/4.", "1/4", "1/4T",
    "1/8.", "1/8", "1/8T", "1/16.", "1/16", "1/16T", "1/32", "1/32T",
];

/// The chorus's rates: [`LFO`] from "4 bars" to "1/16T".
pub const CHORUS: &[NoteValue] = LFO.split_at(17).0.split_at(2).1;

pub const CHORUS_LABELS: &[&str] = LFO_LABELS.split_at(17).0.split_at(2).1;

#[cfg(test)]
mod tests;
