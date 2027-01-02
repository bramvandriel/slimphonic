//! Arpeggiator patterns: which of the held tones each step of an arpeggio plays.
//!
//! One pure function, [`step`], shared by the app's clip Arp (which plays a clip's written
//! chords) and an arpeggiator plugin (which plays held keys in real time): for a
//! [`Pattern`], a step number, the held pitches, the Range in octaves and one random
//! number it writes that step's tones into a fixed buffer. It allocates nothing and never
//! panics, so an audio thread may call it.
//!
//! Throughout, `L` is the held tones repeated over the Range's octaves, low to high: with
//! `n` tones and a Range of `r` octaves, `L` is `m = n x r` long, its `j`-th entry tone
//! `j mod n` at octave `j / n`. The two guitar patterns play a guitar's grip of the held
//! chord instead (`guitar.rs`).

mod guitar;
#[cfg(test)]
mod tests;

/// The most octaves a Range spans.
pub const MAX_RANGE: u8 = 3;
/// The most tones one step plays; a [`Pattern::Waltz`] chord step over more held tones
/// plays the lowest of them.
pub const MAX_STEP_TONES: usize = 16;

/// One tone a step plays: which held tone it stands for (0 the lowest), how many semitones
/// from it, and for how many steps it rings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Tone {
    pub index: usize,
    pub semitones: i16,
    pub rings: u8,
}

/// The order an arpeggio walks the held tones in. Each variant's comment is its definition.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Pattern {
    /// Up: `L` low to high, then again from the bottom.
    #[default]
    Up,
    /// Down: `L` high to low, then again from the top.
    Down,
    /// Up-Down: up then down, the top and the bottom played once per turn (a period of
    /// `2m - 2` steps); a single tone repeats.
    UpDown,
    /// Random: any entry of `L`, picked by the random number.
    Random,
    /// Alberti: the lowest tone, the top, then each inner tone alternating with the top:
    /// for three tones 1, 3, 2, 3; in general 1, n, 2, n, ..., n-1, n. The figure is played
    /// once in each octave of the Range in turn; a single tone repeats.
    Alberti,
    /// Broken: up two, back one over `L` (1, 3, 2, 4, 3, 5, ...), wrapping at the top.
    Broken,
    /// Extended: up then down, the top and the bottom played twice (a period of `2m`).
    Extended,
    /// Waltz: the lowest tone alone, then all the other tones together on the next two
    /// steps (a period of 3); played in each octave of the Range in turn. A single tone
    /// repeats.
    Waltz,
    /// Octave bass: the lowest tone alone, alternating with itself one octave up. A Range of
    /// 3 walks 0, +1, +2, +1 octaves; a Range of 1 or 2 alternates 0 and +1, so this is the
    /// one pattern that reaches an octave above the Range at a Range of 1.
    OctaveBass,
    /// Guitar picking: the held chord as a guitar grips it, one string a step over eight
    /// (bass, G, B, G, high E, G, B, G), each ringing until its string plays again.
    GuitarPicking,
    /// Guitar strum: every string of the grip on every step, low to high.
    GuitarStrum,
}

impl Pattern {
    pub const ALL: [Self; 11] = [
        Self::Up,
        Self::Down,
        Self::UpDown,
        Self::Random,
        Self::Alberti,
        Self::Broken,
        Self::Extended,
        Self::Waltz,
        Self::OctaveBass,
        Self::GuitarPicking,
        Self::GuitarStrum,
    ];

    /// Its name for a user.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Up => "Up",
            Self::Down => "Down",
            Self::UpDown => "Up-Down",
            Self::Random => "Random",
            Self::Alberti => "Alberti",
            Self::Broken => "Broken",
            Self::Extended => "Extended",
            Self::Waltz => "Waltz",
            Self::OctaveBass => "Octave bass",
            Self::GuitarPicking => "Guitar picking",
            Self::GuitarStrum => "Guitar strum",
        }
    }

    /// Its stable lowercase id, for saved files.
    pub fn id(self) -> &'static str {
        match self {
            Self::Up => "up",
            Self::Down => "down",
            Self::UpDown => "up_down",
            Self::Random => "random",
            Self::Alberti => "alberti",
            Self::Broken => "broken",
            Self::Extended => "extended",
            Self::Waltz => "waltz",
            Self::OctaveBass => "octave_bass",
            Self::GuitarPicking => "guitar_picking",
            Self::GuitarStrum => "guitar_strum",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.id() == id)
    }

    /// Whether the Range applies: a guitar's grip has its own.
    pub fn uses_range(self) -> bool {
        !matches!(self, Self::GuitarPicking | Self::GuitarStrum)
    }
}

/// Writes the tones step `step` (from 0) of `pattern` plays over the `held` pitches (low to
/// high) and a Range of `range` octaves (kept to 1..=[`MAX_RANGE`]) into `out`, and returns
/// how many. `random` is [`Pattern::Random`]'s pick, read by no other pattern. No held
/// tone: no tone.
pub fn step(
    pattern: Pattern,
    step: u32,
    held: &[u8],
    range: u8,
    random: u32,
    out: &mut [Tone; MAX_STEP_TONES],
) -> usize {
    if held.is_empty() {
        return 0;
    }
    let n = held.len();
    let range = usize::from(range.clamp(1, MAX_RANGE));
    let m = n * range;
    let s = step as usize;
    // Held tone `index`, `octave` octaves up, for one step.
    let tone = |index: usize, octave: u8| Tone {
        index,
        semitones: 12 * i16::from(octave),
        rings: 1,
    };
    // The `j`-th entry of `L`.
    let entry = |j: usize| tone(j % n, (j / n) as u8);
    let one = |out: &mut [Tone; MAX_STEP_TONES], tone: Tone| {
        out[0] = tone;
        1
    };
    match pattern {
        Pattern::Up => one(out, entry(s % m)),
        Pattern::Down => one(out, entry(m - 1 - s % m)),
        Pattern::UpDown => {
            if m == 1 {
                return one(out, entry(0));
            }
            let period = 2 * m - 2;
            let k = s % period;
            one(out, entry(if k < m { k } else { period - k }))
        }
        Pattern::Extended => {
            let k = s % (2 * m);
            one(out, entry(if k < m { k } else { 2 * m - 1 - k }))
        }
        Pattern::Random => one(out, entry(random as usize % m)),
        Pattern::Alberti => {
            // 1, n, 2, n, ..., n-1, n: 2(n - 1) steps, one for a single tone.
            let figure = (2 * (n - 1)).max(1);
            let octave = (s / figure % range) as u8;
            let k = s % figure;
            let index = if n == 1 || k.is_multiple_of(2) {
                k / 2
            } else {
                n - 1
            };
            one(out, tone(index, octave))
        }
        Pattern::Broken => one(out, entry((s / 2 + 2 * (s % 2)) % m)),
        Pattern::Waltz => {
            let octave = (s / 3 % range) as u8;
            if n == 1 || s.is_multiple_of(3) {
                return one(out, tone(0, octave));
            }
            let count = (n - 1).min(MAX_STEP_TONES);
            for (k, slot) in out.iter_mut().take(count).enumerate() {
                *slot = tone(k + 1, octave);
            }
            count
        }
        Pattern::OctaveBass => {
            // Up to the top octave and back: 0, 1 or 0, 1, 2, 1.
            let top = (range - 1).max(1);
            let k = s % (2 * top);
            let octave = if k <= top { k } else { 2 * top - k } as u8;
            one(out, tone(0, octave))
        }
        Pattern::GuitarPicking | Pattern::GuitarStrum => guitar::step(pattern, step, held, out),
    }
}
