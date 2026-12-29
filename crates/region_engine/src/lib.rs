//! Which regions of a sampled instrument a note or controller starts. SFZ and
//! SF2 build the same [`Region`]; a [`Bank`] indexes them off the audio thread
//! and a [`Chooser`] plays them, without allocating, freeing or locking.
//! Nothing here makes sound: what a start silences, the voices read from its
//! region. The rules are sfizz's (`Layer`, `Instrument`); doc comments name
//! the SFZ opcode behind a field.

mod bank;
mod chooser;
mod region;

pub use bank::{Bank, BankError, MAX_REGIONS, MAX_REGIONS_PER_KEY};
pub use chooser::{Chooser, Start, Starts, MAX_OWED_RELEASES};
pub use region::{
    ControllerRange, OffMode, Region, Sound, Switches, Trigger, BEND, CONTROLLERS, NO_LIMIT,
    PEDAL_DOWN, PRESSURE, SOSTENUTO,
};

#[cfg(test)]
#[global_allocator]
static ALLOCATOR: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

#[cfg(test)]
mod tests;
