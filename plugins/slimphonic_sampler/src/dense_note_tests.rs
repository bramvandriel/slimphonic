//! Tests: A block with more note events than the scratch list holds.

use super::*;
use clap_test_host::{EventList, TestPlugin, TimedEvent};

/// More note events than a block has room for (`SEGMENTS_CAPACITY`) are
/// applied at the block's start, never pushed past the scratch list:
/// `process` allocates and frees nothing, and the output stays finite.
#[test]
fn a_block_with_more_events_than_capacity_allocates_nothing() {
    const BLOCK: usize = 256;
    let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
    let events: Vec<TimedEvent> = (0..SEGMENTS_CAPACITY * 4)
        .map(|i| {
            let time = (i * BLOCK / (SEGMENTS_CAPACITY * 4)) as u32;
            let key = 36 + (i % 40) as i16;
            match i % 3 {
                0 => TimedEvent::On(time, key, 0.8),
                1 => TimedEvent::Choke(time, key - 1),
                _ => TimedEvent::Off(time, key - 2),
            }
        })
        .collect();
    let list = EventList::new(&events);
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    for _ in 0..4 {
        plugin.process_events(None, &mut l, &mut r, &list);
    }
    let allocs = alloc_counter::thread_alloc_count();
    let frees = alloc_counter::thread_free_count();
    for _ in 0..8 {
        plugin.process_events(None, &mut l, &mut r, &list);
        assert!(l.iter().chain(&r).all(|s| s.is_finite()));
    }
    assert_eq!(alloc_counter::thread_alloc_count(), allocs, "allocations");
    assert_eq!(alloc_counter::thread_free_count(), frees, "frees");
}
