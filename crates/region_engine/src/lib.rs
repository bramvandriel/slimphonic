//! Which regions of a sampled instrument a note or controller starts, and the
//! sounds they play. SFZ and SF2 build the same [`Region`]; a [`Bank`] indexes
//! them off the audio thread and a [`Chooser`] plays them; a voice reads its
//! stretch of a [`SoundData`] through a [`Playback`]. None of it allocates,
//! frees or locks on the audio thread. What a start silences, the voices read
//! from its region. The rules are sfizz's (`Layer`, `Instrument`); doc
//! comments name the SFZ opcode behind a field.

mod bank;
mod chooser;
mod region;
mod sound;

pub use bank::{Bank, BankError, MAX_REGIONS, MAX_REGIONS_PER_KEY};
pub use chooser::{Chooser, Start, Starts, MAX_OWED_RELEASES};
pub use region::{
    ControllerRange, OffMode, Region, Sound, Switches, Trigger, BEND, CONTROLLERS, NO_LIMIT,
    PEDAL_DOWN, PRESSURE, SOSTENUTO,
};
pub use sound::{Frames, LoopMode, Playback, Playhead, SoundData};

#[cfg(test)]
#[global_allocator]
static ALLOCATOR: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

#[cfg(test)]
mod sound_tests;
#[cfg(test)]
mod tests;
