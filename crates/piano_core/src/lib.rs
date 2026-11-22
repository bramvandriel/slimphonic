//! The Slim Piano's sound-set core: the manifest (the one definition of the `manifest.json`
//! the set builder writes and the plugin reads), the loaded set (decoded once, held as 16-bit,
//! loops cross-faded), the looped 16-bit source a voice plays through `resampling`, and the
//! engine that plays notes from a set (voices, the Touch level law, the key-to-root plan, the
//! timbre morph between velocity layers).

pub mod ageing;
pub mod brightness;
pub mod damper;
pub mod engine;
pub mod keymap;
pub mod levels;
pub mod manifest;
pub mod morph;
pub mod noise;
pub mod resonance;
pub mod set;
pub mod source;
pub mod touch;
pub mod unison;
pub mod variation;
pub mod voice;
pub mod width;

pub use engine::{Caps, Engine};
pub use set::{Audio, LoadError, SetRoot, SetSample, SoundSet};
pub use source::LoopedI16;

#[cfg(test)]
mod ageing_fit_tests;
#[cfg(test)]
mod ageing_tests;
#[cfg(test)]
mod alias_tests;
#[cfg(test)]
mod comb_tests;
#[cfg(test)]
mod damper_tests;
#[cfg(test)]
mod decay_listen_tests;
#[cfg(test)]
mod e6_listen_tests;
#[cfg(test)]
mod e7_listen_tests;
#[cfg(test)]
mod engine_tests;
#[cfg(test)]
mod listen_tests;
#[cfg(test)]
mod manifest_tests;
#[cfg(test)]
mod morph_listen_tests;
#[cfg(test)]
mod morph_tests;
#[cfg(test)]
mod noise_tests;
#[cfg(test)]
mod pitch_real_tests;
#[cfg(test)]
mod pitch_tests;
#[cfg(test)]
mod real_set_tests;
#[cfg(test)]
mod resonance_listen_tests;
#[cfg(test)]
mod resonance_tests;
#[cfg(test)]
mod s1_listen_tests;
#[cfg(test)]
mod s1_score_tests;
#[cfg(test)]
mod set_tests;
#[cfg(test)]
mod source_tests;
#[cfg(test)]
mod test_support;
#[cfg(test)]
mod touch_tests;
#[cfg(test)]
mod unison_tests;
#[cfg(test)]
mod variation_tests;
#[cfg(test)]
mod width_tests;
