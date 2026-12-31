//! Which regions of a sampled instrument a note or controller starts, and the
//! sounds they play. SFZ and SF2 build the same [`Region`]; a [`Bank`] indexes
//! them off the audio thread and a [`Chooser`] plays them; a voice reads its
//! stretch of a [`SoundData`] through a [`Playback`]. An [`Engine`] puts them
//! together: it takes events, silences what a start's region says it silences
//! and renders the voices. None of it allocates, frees or locks on the audio
//! thread. The rules are sfizz's (`Layer`, `Instrument`, `Voice`); doc
//! comments name the SFZ opcode behind a field.
//!
//! Known differences: an attack above 0 lasts 1 ms at least, a decay or release
//! 10 ms. Two notes on one key with ids of their own are one key: the first
//! note-off releases it (release samples, `first` and `legato`), though the
//! other note's voices sound on.

mod bank;
mod chooser;
mod engine;
mod filter;
mod lfo;
mod output;
mod part;
mod region;
mod routes;
mod sound;
mod voice;

pub use biquad::FilterKind;
pub use filter::Filter;
pub use lfo::{Lfo, Wave, MAX_LFOS};

pub use bank::{Bank, BankError, MAX_REGIONS, MAX_REGIONS_PER_KEY};
pub use chooser::{Chooser, Start, Starts, MAX_OWED_RELEASES};
pub use engine::{Engine, Event, MAX_VOICES};
pub use envelope::{AdsrParams, Fall};
pub use part::Part;
pub use region::{
    upper_edge, velocity_law, Amp, ControllerRange, Eg, OffMode, Pitch, Region, Sound, Stages,
    Switches, Trigger, BEND, CONTROLLERS, KEY_CC, NO_LIMIT, PEDAL_DOWN, POLY_PRESSURE, PRESSURE,
    SFZ_EG_DEPTH, SFZ_OFF_SHAPE, SOSTENUTO, VELOCITY_CC,
};
pub use routes::{builtin_curve, Curve, Route, Source, Target};
pub use sound::{Frames, LoopMode, Playback, Playhead, SoundData};

#[cfg(test)]
#[global_allocator]
static ALLOCATOR: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

#[cfg(test)]
mod bench;
#[cfg(test)]
mod engine_tests;
#[cfg(test)]
mod sound_tests;
#[cfg(test)]
mod tests;
