//! A `region_engine` instrument from files, for a plugin: a [`Loader`] on the main thread
//! reads an `.sfz` or `.sf2` preset and single sound files in the background, and an
//! [`AudioSide`] on the audio thread swaps the new engine in without a click, an allocation or
//! a free.

mod audio;
mod load;
mod worker;

pub use audio::AudioSide;
pub use load::{decode, is_sf2, Description, Progress, Request};
pub use worker::{Job, Loader, Swap};

#[cfg(test)]
#[global_allocator]
static ALLOCATOR: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

#[cfg(test)]
mod tests;
