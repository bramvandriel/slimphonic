//! The Slim Piano's sound-set core: the manifest (the one definition of the `manifest.json`
//! the set builder writes and the plugin reads), the loaded set (decoded once, held as 16-bit,
//! loops cross-faded) and the looped 16-bit source a voice plays through `resampling`.

pub mod manifest;
pub mod set;
pub mod source;

pub use set::{Audio, LoadError, SetRoot, SetSample, SoundSet};
pub use source::LoopedI16;

#[cfg(test)]
mod manifest_tests;
#[cfg(test)]
mod real_set_tests;
#[cfg(test)]
mod set_tests;
#[cfg(test)]
mod source_tests;
#[cfg(test)]
mod test_support;
