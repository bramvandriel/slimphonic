//! The Slim Piano's sound-set core: the manifest (the one definition of the `manifest.json`
//! the set builder writes and the plugin reads), the loaded set (decoded once, held as 16-bit,
//! loops cross-faded), the looped 16-bit source a voice plays through `resampling`, and the
//! engine that plays notes from a set (voices, the Touch level law, the key-to-root plan, the
//! timbre morph between velocity layers).

mod ageing;
pub mod balance;
mod damper;
mod engine;
mod ep_fx;
mod equal_power;
mod frame_queue;
mod grid;
mod keymap;
pub mod manifest;
mod morph;
mod noise;
mod resonance;
mod set;
mod source;
mod tally;
mod touch;
mod unison;
mod variation;
mod voice;
mod width;

pub use engine::{Caps, Engine};
pub use manifest::SetKind;
pub use set::{LoadError, SoundSet};

#[cfg(test)]
mod ageing_fit_tests;
#[cfg(test)]
mod ageing_tests;
#[cfg(test)]
mod alias_tests;
#[cfg(test)]
mod bench_tests;
#[cfg(test)]
mod comb_tests;
#[cfg(test)]
mod d2_listen_tests;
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
mod ep_fx_tests;
#[cfg(test)]
mod ep_listen_tests;
#[cfg(test)]
mod equal_power_tests;
#[cfg(test)]
mod expression_tests;

#[cfg(test)]
mod frame_queue_tests;
#[cfg(test)]
mod golden_tests;
#[cfg(test)]
mod keymap_tests;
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
mod tune_tests;
#[cfg(test)]
mod unison_tests;
#[cfg(test)]
mod variation_tests;
#[cfg(test)]
mod voice_tests;
#[cfg(test)]
mod width_tests;
#[cfg(test)]
mod wobble_tests;
