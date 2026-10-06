//! Physical-modelling DSP core for Slim Luthier (plan
//! `20260925.Luthier.md`): f64 FDTD stiff strings in physical units,
//! f32 waveguide strings for the Eco tier / second polarisation /
//! sympathetic strings, pluck/hammer/bow exciters, the passive bridge
//! network they all couple through, and (`instrument`) the playable
//! instrument on top: voices, parameters, body, mics. Pure DSP — no CLAP,
//! no UI.
//!
//! Real-time rules: everything is sized at construction (`Engine::new`,
//! `FdtdString::new`, ...); per-sample and per-block paths never
//! allocate or lock (test: `tests/no_alloc.rs`), and are deterministic
//! (seeded xorshift, no global state).

pub mod analysis;
pub mod background;
pub mod body;
pub mod bridge;
pub mod canvas;
pub mod cost;
pub mod creak;
pub mod defaults;
pub mod energy;
pub mod engine;
pub mod exciters;
pub mod fdtd_string;
pub mod instrument;
pub mod mechanics;
pub mod mics;
pub mod modal_bank;
pub mod params;
pub mod playability;
pub mod rattle;
pub mod residual;
pub mod spread;
pub mod state;
pub mod sympathetic;
pub mod units;
pub mod waveguide_string;
mod xorshift;
