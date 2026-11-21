//! Wait-free handoff between the GUI (or another producer thread) and the
//! real-time audio thread, with no allocation or deallocation on the
//! audio side:
//! - [`Mailbox`] hands over owned values (a new sample, a new list) and
//!   hands the replaced ones back to be freed elsewhere;
//! - [`SpscRing`] streams `f32` samples one way;
//! - [`BoundedMpsc`] queues `Copy` items from any number of threads, dropping
//!   (and counting) on a full queue instead of waiting;
//! - [`SpscQueue`] is the same for one producer and one consumer, with the
//!   capacity chosen at construction and held on the heap;
//! - [`SeqCell`] is one writer's latest `[u64; N]` snapshot, read whole by any thread.

mod bounded_mpsc;
mod mailbox;
mod seq_cell;
mod spsc_queue;
mod spsc_ring;

pub use bounded_mpsc::BoundedMpsc;
pub use mailbox::Mailbox;
pub use seq_cell::SeqCell;
pub use spsc_queue::SpscQueue;
pub use spsc_ring::SpscRing;

#[cfg(test)]
#[global_allocator]
static ALLOCATOR: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;
