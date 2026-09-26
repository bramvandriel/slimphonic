//! The instrument's parameters and their fixed ids (plan 12, 19.9).
//!
//! Ids are laid out per object slot, so automation bound by id survives
//! adding and removing objects, and the blocks are reserved now even
//! though phase 1 exposes only the first excited string's knobs and
//! Output:
//!
//! | ids            | block                                          |
//! |----------------|------------------------------------------------|
//! | 0..=99         | global strip (Output, Root, Tempered/Just, ...) |
//! | 100..=199      | vibrato                                        |
//! | 200..=299      | cabinet                                        |
//! | 1000 + 100 s   | excited string slot s (0..3)                   |
//! | 2000 + 100 s   | sympathetic string slot s (0..6)               |
//! | 3000 + 100 s   | rattle slot s (0..8)                           |
//! | 4000 + 100 s   | mic slot s (0..2)                              |
//!
//! Inside an excited-string block the offsets follow plan 13's pane: 0-3
//! the String row, 4-5 the exciter knobs, 6 Dynamics, 7 Key follow, 8
//! Release, 9 Mechanics, 10.. the Workshop tier, 40.. the Key/Vel pairs.

/// One parameter, in the unit the knob shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParamSpec {
    pub id: u32,
    pub name: &'static str,
    pub min: f64,
    pub max: f64,
    pub default: f64,
    /// Shown after the value ("dB", "s", ...).
    pub unit: &'static str,
    /// Knob travel is logarithmic in the value.
    pub log: bool,
}

pub const OUTPUT: u32 = 0;
/// First excited string's block (slot 0).
pub const STRING_0: u32 = 1000;
pub const TUNING: u32 = STRING_0;
pub const DAMPING: u32 = STRING_0 + 1;
pub const BRIGHTNESS: u32 = STRING_0 + 2;
/// A knob position 0..1, not B itself: see [`stiffness_from_knob`].
pub const STIFFNESS: u32 = STRING_0 + 3;
pub const PROTRUSION: u32 = STRING_0 + 4;
pub const PICK_STIFFNESS: u32 = STRING_0 + 5;
pub const DYNAMICS: u32 = STRING_0 + 6;
/// Reserved: Key follow is fixed at 0 in phase 1.
pub const KEY_FOLLOW: u32 = STRING_0 + 7;
pub const RELEASE: u32 = STRING_0 + 8;
pub const MECHANICS: u32 = STRING_0 + 9;

/// Every exposed parameter, in display order. Defaults are the Init patch
/// (plan 18).
pub const PARAMS: &[ParamSpec] = &[
    ParamSpec {
        id: TUNING,
        name: "Tuning",
        min: -24.0,
        max: 24.0,
        default: 0.0,
        unit: "st",
        log: false,
    },
    ParamSpec {
        id: DAMPING,
        name: "Damping",
        min: 0.2,
        max: 30.0,
        default: 4.0,
        unit: "s",
        log: true,
    },
    ParamSpec {
        id: BRIGHTNESS,
        name: "Brightness",
        min: 0.0,
        max: 1.0,
        default: 0.6,
        unit: "",
        log: false,
    },
    ParamSpec {
        id: STIFFNESS,
        name: "Stiffness",
        min: 0.0,
        max: 1.0,
        default: STIFFNESS_DEFAULT_KNOB,
        unit: "",
        log: false,
    },
    ParamSpec {
        id: PROTRUSION,
        name: "Protrusion",
        min: 0.5,
        max: 6.0,
        default: 2.0,
        unit: "mm",
        log: false,
    },
    ParamSpec {
        id: PICK_STIFFNESS,
        name: "Pick stiffness",
        min: 200.0,
        max: 5_000.0,
        default: 1_500.0,
        unit: "N/m",
        log: true,
    },
    ParamSpec {
        id: DYNAMICS,
        name: "Dynamics",
        min: 0.0,
        max: 1.0,
        default: 0.6,
        unit: "",
        log: false,
    },
    ParamSpec {
        id: RELEASE,
        name: "Release",
        min: 0.0,
        max: 1.0,
        default: 0.5,
        unit: "",
        log: false,
    },
    ParamSpec {
        id: MECHANICS,
        name: "Mechanics",
        min: 0.0,
        max: 1.0,
        default: 0.25,
        unit: "",
        log: false,
    },
    ParamSpec {
        id: OUTPUT,
        name: "Output",
        min: -24.0,
        max: 12.0,
        default: 0.0,
        unit: "dB",
        log: false,
    },
];

/// The Stiffness knob's (inharmonicity B at A4) default position and the
/// B it reads there, and the top of its range (plan 4.1: 0..0.02).
pub const STIFFNESS_DEFAULT_KNOB: f64 = 0.4;
pub const STIFFNESS_DEFAULT_B: f64 = 0.0005;
pub const STIFFNESS_MAX_B: f64 = 0.02;

/// B at A4 for a Stiffness knob position `t` (0..1). Log above zero, so
/// the realistic 1e-5..1e-3 range gets most of the travel (linear put it
/// in the first 5 %): exactly 0 at the bottom, 0.0005 at 40 %, 0.02 at
/// the top, ~4.3e-5 just above zero.
pub fn stiffness_from_knob(t: f64) -> f64 {
    if !t.is_finite() || t <= 0.0 {
        return 0.0;
    }
    let t = t.min(1.0);
    let span = (STIFFNESS_MAX_B / STIFFNESS_DEFAULT_B).ln() / (1.0 - STIFFNESS_DEFAULT_KNOB);
    STIFFNESS_DEFAULT_B * (span * (t - STIFFNESS_DEFAULT_KNOB)).exp()
}

/// The knob position that reads `b` (the inverse; 0 for b <= 0).
pub fn stiffness_to_knob(b: f64) -> f64 {
    if !b.is_finite() || b <= 0.0 {
        return 0.0;
    }
    let span = (STIFFNESS_MAX_B / STIFFNESS_DEFAULT_B).ln() / (1.0 - STIFFNESS_DEFAULT_KNOB);
    ((b / STIFFNESS_DEFAULT_B).ln() / span + STIFFNESS_DEFAULT_KNOB).clamp(0.0, 1.0)
}

/// Index of `id` in [`PARAMS`].
pub fn index_of(id: u32) -> Option<usize> {
    PARAMS.iter().position(|p| p.id == id)
}

pub fn spec(id: u32) -> Option<&'static ParamSpec> {
    PARAMS.iter().find(|p| p.id == id)
}

/// Values for every parameter, indexed like [`PARAMS`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParamValues(pub [f64; PARAMS.len()]);

impl Default for ParamValues {
    fn default() -> Self {
        Self(std::array::from_fn(|i| PARAMS[i].default))
    }
}

impl ParamValues {
    pub fn get(&self, id: u32) -> f64 {
        index_of(id).map_or(0.0, |i| self.0[i])
    }

    /// Sets `id`, clamped to its range; non-finite values are ignored.
    pub fn set(&mut self, id: u32, value: f64) {
        if let Some(i) = index_of(id) {
            if value.is_finite() {
                self.0[i] = value.clamp(PARAMS[i].min, PARAMS[i].max);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique_and_defaults_in_range() {
        for (i, p) in PARAMS.iter().enumerate() {
            assert!(p.min <= p.default && p.default <= p.max, "{}", p.name);
            assert!(PARAMS[i + 1..].iter().all(|q| q.id != p.id), "{}", p.name);
        }
        let mut v = ParamValues::default();
        v.set(DAMPING, 1e9);
        assert_eq!(v.get(DAMPING), 30.0);
        v.set(DAMPING, f64::NAN);
        assert_eq!(v.get(DAMPING), 30.0);
    }

    #[test]
    fn stiffness_map_puts_the_default_at_40_percent_and_round_trips() {
        assert_eq!(stiffness_from_knob(0.0), 0.0);
        assert!((stiffness_from_knob(0.4) - 0.0005).abs() < 1e-15);
        assert!((stiffness_from_knob(1.0) - 0.02).abs() < 1e-12);
        let low = stiffness_from_knob(1e-9);
        assert!((4e-5..5e-5).contains(&low), "{low}");
        for t in [0.05, 0.3, 0.4, 0.77, 1.0] {
            assert!((stiffness_to_knob(stiffness_from_knob(t)) - t).abs() < 1e-12);
        }
    }
}
