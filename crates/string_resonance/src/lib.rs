//! Sympathetic resonance for the Slim Piano: the 88 strings as cheap resonators that ring
//! when the instrument's own sound excites them and their dampers let them.
//!
//! Each string is a fundamental (a detuned pair from A1 up, so it beats and decays in two
//! stages) and an inharmonic second partial. A resonator driven by a tone at its own
//! frequency answers with unit gain; a damper only shortens the T60, so a damped string
//! answers by the ratio of the T60s. Strings are panned by key position.
//!
//! One bank per instance: build it once with [`Bank::new`], then feed it the mono sum of
//! what sounds and add its stereo output to the mix. Nothing in [`Bank::process`] allocates,
//! locks or makes a system call; state is `f32`. The host's FTZ/DAZ covers denormals, and a
//! string whose ring falls under -90 dBFS retires to exact zero on its own. With every
//! damper closed (or every ringing string retired and the input quiet) the bank does no
//! per-resonator work at all.
//!
//! Housekeeping (damper slew, retirement) runs on a fixed 32-frame grid counted across
//! calls, so two blocks split anywhere give the same output, bit for bit, as one.

mod bank;
pub mod tuning;

pub use tuning::{equal_temperament, KEYS, RESONATORS};

#[cfg(test)]
mod bench_tests;
#[cfg(test)]
mod listen_tests;
#[cfg(test)]
mod tests;

/// The 88-string resonance bank. Key index 0 is A0, 87 is C8.
pub struct Bank {
    strings: Box<bank::Strings>,
}

impl Bank {
    /// A bank at `sample_rate` (44.1 to 96 kHz) whose strings are tuned to `tuning`, the 88
    /// fundamentals in Hz (equal temperament plus the set's stretch). Every damper starts
    /// closed, so the bank starts asleep. This is the only allocation.
    pub fn new(sample_rate: f32, tuning: &[f32; KEYS]) -> Bank {
        Bank {
            strings: bank::Strings::new(sample_rate, tuning),
        }
    }

    /// `amount` 0 is a free string (pedal down, key held, or above the top damper), 1 a
    /// damped one; between is a half pedal, interpolating the T60 geometrically. The change
    /// is slewed over 30 ms. A string at 0.98 or more is closed: it is not fed.
    pub fn set_damped(&mut self, key_index: usize, amount: f32) {
        self.strings.set_damped(key_index, amount);
    }

    /// A string whose key has a sounding voice is not fed (its sample already holds it); a
    /// ring it already has is left to decay.
    pub fn set_skip(&mut self, key_index: usize, skip: bool) {
        self.strings.set_skip(key_index, skip);
    }

    /// Stereo spread by key position, 0 (every string centred, mono) to 1 (A0 hard left,
    /// C8 hard right), equal power.
    pub fn set_width(&mut self, width: f32) {
        self.strings.set_width(width);
    }

    /// Scales the undamped T60s, clamped to 0.5..1.5; the damped T60 stays 0.1 s.
    pub fn set_t60_scale(&mut self, scale: f32) {
        self.strings.set_t60_scale(scale);
    }

    /// Retunes the strings to `tuning` (the 88 fundamentals in Hz, as in `new`) without a
    /// click: a ringing string keeps its state and goes on at the new pitch. Allocation-free.
    pub fn set_tuning(&mut self, tuning: &[f32; KEYS]) {
        self.strings.set_tuning(tuning);
    }

    /// Feeds `input_mono` to the strings and ADDS their stereo output to `out_left` and
    /// `out_right` (the piano mixes the bank into its dry sum, so a bank that is asleep
    /// leaves the buffers untouched with no extra pass). The three slices should have one
    /// length; if they do not, the shortest is processed.
    pub fn process(&mut self, input_mono: &[f32], out_left: &mut [f32], out_right: &mut [f32]) {
        self.strings.process(input_mono, out_left, out_right);
    }

    /// True when no string is ringing: the bank costs nothing until a loud enough input
    /// arrives for a string that is free.
    pub fn is_asleep(&self) -> bool {
        self.strings.is_asleep()
    }

    /// Back to the start-up signal state: silent, asleep, dampers at their set targets.
    /// Settings (damping, skips, width, T60 scale) are kept.
    pub fn reset(&mut self) {
        self.strings.reset();
    }
}
