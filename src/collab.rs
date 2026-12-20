//! Collaboration: what the song in memory means, independent of who holds which piece.

pub(crate) mod folder_worker;
#[cfg(test)]
mod folder_worker_tests;
pub(crate) mod locks;
#[cfg(test)]
mod locks_tests;
pub(crate) mod piece_watch;
pub(crate) mod resolve;
#[cfg(test)]
mod resolve_tests;
#[cfg(test)]
mod rig_tests;
