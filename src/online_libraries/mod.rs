//! Online libraries: sound services (Splice, BandLab, Freesound) shown as their real
//! websites in a window of their own, with the files their download buttons fetch landing
//! in a folder per service that the Samples tab lists. The design and its decisions:
//! `docs/design-notes.md`, "Online libraries", and `plans/20261029.OnlineLibraries.md`.
//!
//! This module holds the pure rules (no egui, no GTK): the per-site recipes, the file-name
//! rules for downloads and the protocol the app and its web child speak.

// The app side and the web child that call these arrive in later units of the plan.
#![allow(dead_code)]

pub(crate) mod child;
pub(crate) mod names;
pub(crate) mod protocol;
pub(crate) mod recipe;

#[cfg(test)]
mod names_tests;
#[cfg(test)]
mod protocol_tests;
#[cfg(test)]
mod recipe_tests;
