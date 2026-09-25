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
        max: 0.02,
        default: 0.0005,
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
}
