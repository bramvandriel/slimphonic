//! Tests: A block with more note events than the scratch list holds; a burst of notes past
//! the polyphony in Playback mode.

use super::*;
use crate::handoff_tests::{shaped_pcm, SERIAL};
use crate::slice_play_tests::{largest_step, render, sampler};
use clap_test_host::TimedEvent::On;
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

/// Two voices ringing at Polyphony 2 in Playback mode, then two more notes on one frame: the two
/// heard voices fade out over the pool's steal fade where a cut would drop their whole level in
/// one step. The sample's silent head keeps the new voices quiet while the old ones fade.
#[test]
fn a_burst_past_the_polyphony_in_playback_mode_fades_the_stolen_voices() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    const HEAD: u32 = 1_000;
    const STOP: usize = 8 * 256;
    let pcm = shaped_pcm(48_000, |i| if i < HEAD { 0.0 } else { 0.5 });
    let plugin = sampler(
        &pcm,
        &[(PARAM_POLYPHONY, 2.0), (PARAM_ENVELOPE_ACTIVE, 0.0)],
    );
    let (l, _) = render(&plugin, 12, |block| match block {
        0 => vec![On(0, 60, 1.0), On(0, 60, 1.0)],
        8 => vec![On(0, 60, 1.0), On(0, 60, 1.0)],
        _ => vec![],
    });
    let cut = l[STOP - 1];
    assert!(cut > 0.5, "both voices ring: {cut}");
    let fade = (resampling::STEAL_FADE_SECS * 48_000.0).round() as usize;
    let step = largest_step(&l, STOP - 100..STOP + HEAD as usize - 100);
    assert!(
        step <= cut / fade as f32 * 1.01,
        "a step of {step}, a cut's {cut}"
    );
    assert!(
        l[STOP + fade..STOP + HEAD as usize - 100]
            .iter()
            .all(|&s| s == 0.0),
        "both stolen voices faded out"
    );
}
