//! The oscillators' waveform list, the one place that says which
//! waveforms exist, in what order, which oscillators reach them, and what
//! the Freedom control is for each. The Triadic Synth's Waveform params,
//! its sound and its panel (the scrollbar, its hover text, the display)
//! all read [`WAVEFORMS`]; nothing else lists waveforms.
//!
//! The order is Bram's, tamest first: the five basic waveforms, the chaos
//! generators, Noise last. Osc 1 and 2 reach the whole list, Osc 3 (the
//! unison oscillator) only the basic five: unison on a chaos generator or
//! on noise is no use. A Waveform param's value is its index here.

use crate::basic::BasicWave;
use crate::Kind;

/// What kind of waveform it is, which sets what Freedom does to it and
/// which oscillators reach it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    /// A cycle Freedom skews (`basic::Skew`); on every oscillator.
    Basic,
    /// A chaos generator: Freedom frees it from the note; Osc 1 and 2.
    Chaos,
    /// Noise: Freedom is its spectral slope (`basic::NoiseSlope`); Osc 1
    /// and 2.
    Noise,
}

impl Family {
    /// What the Freedom control is called on this family.
    pub const fn freedom_label(self) -> &'static str {
        match self {
            Family::Basic => "Skew",
            Family::Chaos => "Freedom",
            Family::Noise => "Slope",
        }
    }

    /// Whether every oscillator reaches it (Osc 3 included), or only the
    /// ones with chaos generators (Osc 1 and 2).
    pub const fn on_every_osc(self) -> bool {
        matches!(self, Family::Basic)
    }
}

/// What a Waveform value plays: a basic waveform (Noise among them, it is
/// played by the same code) or a chaos generator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OscWave {
    Basic(BasicWave),
    Chaos(Kind),
}

impl OscWave {
    pub const fn family(self) -> Family {
        match self {
            OscWave::Basic(BasicWave::Noise) => Family::Noise,
            OscWave::Basic(_) => Family::Basic,
            OscWave::Chaos(_) => Family::Chaos,
        }
    }

    /// Its place in [`WAVEFORMS`]: the Waveform value that plays it.
    pub const fn index(self) -> usize {
        let mut i = 0;
        while i < WAVEFORMS.len() {
            if same(WAVEFORMS[i].wave, self) {
                return i;
            }
            i += 1;
        }
        panic!("every waveform is in WAVEFORMS")
    }

    pub const fn name(self) -> &'static str {
        WAVEFORMS[self.index()].name
    }
}

/// `a == b` in a `const fn`.
const fn same(a: OscWave, b: OscWave) -> bool {
    match (a, b) {
        (OscWave::Basic(a), OscWave::Basic(b)) => a as u8 == b as u8,
        (OscWave::Chaos(a), OscWave::Chaos(b)) => a as u8 == b as u8,
        _ => false,
    }
}

/// One entry of the list.
#[derive(Clone, Copy, Debug)]
pub struct Waveform {
    pub wave: OscWave,
    pub name: &'static str,
}

impl Waveform {
    const fn basic(wave: BasicWave, name: &'static str) -> Self {
        Self {
            wave: OscWave::Basic(wave),
            name,
        }
    }

    const fn chaos(kind: Kind, name: &'static str) -> Self {
        Self {
            wave: OscWave::Chaos(kind),
            name,
        }
    }
}

/// Every waveform, in the Waveform params' order.
pub const WAVEFORMS: [Waveform; 11] = [
    Waveform::basic(BasicWave::Sine, "Sine"),
    Waveform::basic(BasicWave::Triangle, "Triangle"),
    Waveform::basic(BasicWave::Block, "Block"),
    Waveform::basic(BasicWave::Saw, "Saw"),
    Waveform::basic(BasicWave::SawBlock, "Saw-Block"),
    Waveform::chaos(Kind::Rossler, "Rössler"),
    Waveform::chaos(Kind::Duffing, "Duffing"),
    Waveform::chaos(Kind::Lorenz, "Lorenz"),
    Waveform::chaos(Kind::Henon, "Hénon"),
    Waveform::chaos(Kind::Logistic, "Logistic"),
    Waveform::basic(BasicWave::Noise, "Noise"),
];

/// What a fresh oscillator plays.
pub const DEFAULT_WAVE: OscWave = OscWave::Basic(BasicWave::Saw);

/// How many waveforms every oscillator reaches: the list's first ones
/// (checked below, so an index means the same on every oscillator).
const ON_EVERY_OSC: usize = {
    let mut n = 0;
    while n < WAVEFORMS.len() && WAVEFORMS[n].wave.family().on_every_osc() {
        n += 1;
    }
    let mut i = n;
    while i < WAVEFORMS.len() {
        assert!(
            !WAVEFORMS[i].wave.family().on_every_osc(),
            "the waveforms every oscillator has come first"
        );
        i += 1;
    }
    n
};

/// The list an oscillator reaches: the whole of it `with_chaos` (Osc 1
/// and 2), else the waveforms every oscillator has (Osc 3).
pub const fn waveforms(with_chaos: bool) -> &'static [Waveform] {
    let all: &'static [Waveform] = &WAVEFORMS;
    if with_chaos {
        all
    } else {
        all.split_at(ON_EVERY_OSC).0
    }
}

/// The names, in the list's order, for a widget that wants plain labels.
static NAMES: [&str; WAVEFORMS.len()] = {
    let mut names = [""; WAVEFORMS.len()];
    let mut i = 0;
    while i < WAVEFORMS.len() {
        names[i] = WAVEFORMS[i].name;
        i += 1;
    }
    names
};

/// [`waveforms`]' names.
pub fn names(with_chaos: bool) -> &'static [&'static str] {
    &NAMES[..waveforms(with_chaos).len()]
}

/// What Waveform `value` plays on an oscillator that reaches
/// `waveforms(with_chaos)`: the nearest index, held to the list (NaN
/// takes the first).
pub fn waveform_at(with_chaos: bool, value: f64) -> OscWave {
    let list = waveforms(with_chaos);
    let i = (value.round().max(0.0) as usize).min(list.len() - 1);
    list[i].wave
}

/// The chaos generators, in the list's order.
pub(crate) const CHAOS_KINDS: [Kind; chaos_count()] = {
    let mut kinds = [Kind::Rossler; chaos_count()];
    let (mut i, mut n) = (0, 0);
    while i < WAVEFORMS.len() {
        if let OscWave::Chaos(kind) = WAVEFORMS[i].wave {
            kinds[n] = kind;
            n += 1;
        }
        i += 1;
    }
    kinds
};

const fn chaos_count() -> usize {
    let (mut i, mut n) = (0, 0);
    while i < WAVEFORMS.len() {
        if let OscWave::Chaos(_) = WAVEFORMS[i].wave {
            n += 1;
        }
        i += 1;
    }
    n
}

/// Every basic waveform (Noise included), from the list.
#[cfg(test)]
pub(crate) fn basic_waves() -> impl Iterator<Item = BasicWave> {
    WAVEFORMS.iter().filter_map(|w| match w.wave {
        OscWave::Basic(b) => Some(b),
        OscWave::Chaos(_) => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_is_bram_s_order_and_osc_3_has_the_basic_five() {
        let names = names(true);
        assert_eq!(
            names,
            [
                "Sine",
                "Triangle",
                "Block",
                "Saw",
                "Saw-Block",
                "Rössler",
                "Duffing",
                "Lorenz",
                "Hénon",
                "Logistic",
                "Noise"
            ]
        );
        assert_eq!(super::names(false), &names[..5]);
        assert!(waveforms(false)
            .iter()
            .all(|w| w.wave.family() == Family::Basic));
        for (i, w) in WAVEFORMS.iter().enumerate() {
            assert_eq!(w.wave.index(), i);
            assert_eq!(w.wave.name(), w.name);
        }
        assert_eq!(DEFAULT_WAVE.name(), "Saw");
        assert_eq!(Kind::ALL, CHAOS_KINDS);
        assert_eq!(
            Kind::ALL,
            [
                Kind::Rossler,
                Kind::Duffing,
                Kind::Lorenz,
                Kind::Henon,
                Kind::Logistic
            ]
        );
    }

    #[test]
    fn a_value_picks_the_nearest_entry_held_to_the_oscillator_s_list() {
        use BasicWave::*;
        assert_eq!(waveform_at(true, 0.0), OscWave::Basic(Sine));
        assert_eq!(waveform_at(true, 2.6), OscWave::Basic(Saw));
        assert_eq!(waveform_at(true, 5.0), OscWave::Chaos(Kind::Rossler));
        assert_eq!(waveform_at(true, 10.0), OscWave::Basic(Noise));
        assert_eq!(waveform_at(true, 99.0), OscWave::Basic(Noise));
        assert_eq!(waveform_at(false, 7.0), OscWave::Basic(SawBlock));
        assert_eq!(waveform_at(false, -3.0), OscWave::Basic(Sine));
        assert_eq!(waveform_at(true, f64::NAN), OscWave::Basic(Sine));
    }

    #[test]
    fn freedom_is_named_by_family() {
        let label = |w: OscWave| w.family().freedom_label();
        assert_eq!(label(OscWave::Basic(BasicWave::Block)), "Skew");
        assert_eq!(label(OscWave::Chaos(Kind::Lorenz)), "Freedom");
        assert_eq!(label(OscWave::Basic(BasicWave::Noise)), "Slope");
    }
}
