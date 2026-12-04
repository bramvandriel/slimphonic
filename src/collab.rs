//! Collaboration: what the song in memory means, independent of who holds which piece.

// Unit B6a2 makes load, the engine publisher, the Mixer, Export, Freeze and Bake read `resolve`;
// until then nothing outside the tests calls it.
#[allow(dead_code)]
pub(crate) mod resolve;
#[cfg(test)]
mod resolve_tests;
