//! Physical-modelling DSP core for Slim Luthier (plan
//! `20260925.Luthier.md`): f64 FDTD stiff strings in physical units,
//! f32 waveguide strings for the Eco tier / second polarisation /
//! sympathetic strings, pluck/hammer/bow exciters, and the passive
//! bridge network they all couple through. Pure DSP — no CLAP, no UI.
//!
//! Real-time rules: everything is sized at construction (`Engine::new`,
//! `FdtdString::new`, ...); per-sample and per-block paths never
//! allocate or lock (test: `tests/no_alloc.rs`), and are deterministic
//! (seeded xorshift, no global state).

pub mod analysis;
pub mod bridge;
pub mod defaults;
pub mod energy;
pub mod engine;
pub mod exciters;
pub mod fdtd_string;
pub mod halfband;
pub mod playability;
pub mod resonator;
pub mod spread;
pub mod units;
pub mod waveguide_string;
mod xorshift;
