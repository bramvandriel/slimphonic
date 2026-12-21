//! The Slim Wind Instruments' engine: plays a wind `piano_core::SoundSet` (two takes per root, a
//! steadied loop, a settling frame) one note per key, level and brightness pushed up from the
//! strike by breath, with a slow drift of pitch and level so a held note lives.

mod engine;
mod life;
mod transition;
mod voice;

pub use engine::{Engine, Play, MAX_BEND, MAX_NOTES, MAX_TUNE_CENTS};
pub use life::{DRIFT_CENTS, DRIFT_DB};
pub use transition::Family;

#[cfg(test)]
mod bench_tests;
#[cfg(test)]
mod engine_tests;
