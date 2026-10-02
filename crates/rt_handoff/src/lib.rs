//! Wait-free handoff between the GUI (or another producer thread) and the
//! real-time audio thread, with no allocation or deallocation on the
//! audio side:
//! - [`Mailbox`] hands over owned values (a new sample, a new list) and
//!   hands the replaced ones back to be freed elsewhere;
//! - [`SpscRing`] streams `f32` samples one way.

mod mailbox;
mod spsc_ring;

pub use mailbox::Mailbox;
pub use spsc_ring::SpscRing;

#[cfg(test)]
#[global_allocator]
static ALLOCATOR: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;
