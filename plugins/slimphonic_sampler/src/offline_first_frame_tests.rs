//! Tests: an offline render (Export) plays a note on the band-limited copy from its first
//! frame, at any block size (`derive_link.rs`, `offline_derive_at_event`).

use super::*;
use crate::handoff_tests::SERIAL;
use crate::repeatability_tests::{go_offline, sampler};
use clap_test_host::{EventList, TestPlugin, TimedEvent};
use std::time::{Duration, Instant};

/// Renders `total` frames of `notes` (`(absolute frame, key)`), cut into blocks of `sizes`
/// (cycled); the interleaved output.
fn render_in_blocks(
    plugin: &TestPlugin,
    notes: &[(usize, i16)],
    total: usize,
    sizes: &[usize],
) -> Vec<f32> {
    let mut out = Vec::with_capacity(total * 2);
    let (mut start, mut turn) = (0usize, 0usize);
    while start < total {
        let size = sizes[turn % sizes.len()].min(total - start);
        turn += 1;
        let on: Vec<TimedEvent> = notes
            .iter()
            .filter(|(at, _)| (start..start + size).contains(at))
            .map(|&(at, key)| TimedEvent::On((at - start) as u32, key, 1.0))
            .collect();
        let (mut l, mut r) = (vec![0.0f32; size], vec![0.0f32; size]);
        plugin.process_events(None, &mut l, &mut r, &EventList::new(&on));
        out.extend(l.iter().zip(&r).flat_map(|(&a, &b)| [a, b]));
        start += size;
    }
    out
}

fn differing_frames(a: &[f32], b: &[f32]) -> usize {
    a.chunks(2).zip(b.chunks(2)).filter(|(x, y)| x != y).count()
}

/// An offline Sampler that has already built the copy for `key` and then been reset: a note
/// on it starts on the filtered copy by construction.
fn preinstalled(key: i16) -> TestPlugin {
    let plugin = sampler(8);
    go_offline(&plugin);
    render_in_blocks(&plugin, &[(0, key)], 512, &[256]);
    render_in_blocks(&plugin, &[], 256, &[256]);
    plugin.reset();
    plugin
}

#[test]
fn an_offline_note_above_the_root_starts_on_the_filtered_copy() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let reference = preinstalled(100);
    let plugin = sampler(8);
    go_offline(&plugin);
    let (a, b) = (
        render_in_blocks(&plugin, &[(0, 100)], 2048, &[256]),
        render_in_blocks(&reference, &[(0, 100)], 2048, &[256]),
    );
    assert!(a.iter().any(|&x| x != 0.0), "the note sounds");
    let first_block = differing_frames(&a[..512], &b[..512]);
    eprintln!("first block: {first_block} of 256 frames differ");
    assert_eq!(differing_frames(&a, &b), 0);
}

#[test]
fn the_offline_render_is_the_same_at_any_block_size() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    // Ends before key 120's voice does (about frame 6000): when a voice ends, the cutoff the
    // others need rises again and that request lands a block-size-dependent frame later.
    const TOTAL: usize = 5500;
    let notes = [(0, 100), (3000, 120)];
    let run = |sizes: &[usize]| {
        let plugin = sampler(8);
        go_offline(&plugin);
        render_in_blocks(&plugin, &notes, TOTAL, sizes)
    };
    let first = run(&[64]);
    for sizes in [&[256][..], &[1024], &[64, 256, 1024, 100, 333, 7]] {
        assert_eq!(
            differing_frames(&first, &run(sizes)),
            0,
            "blocks of {sizes:?}"
        );
    }
}

#[test]
fn a_second_higher_note_mid_block_also_starts_filtered() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let at = 1000;
    let notes = [(0, 100), (at, 120)];
    let reference = preinstalled(120);
    let plugin = sampler(8);
    go_offline(&plugin);
    let (a, b) = (
        render_in_blocks(&plugin, &notes, 4096, &[4096]),
        render_in_blocks(&reference, &notes, 4096, &[4096]),
    );
    // From the second note's frame both voices read the copy for key 120 in both renders.
    assert_eq!(differing_frames(&a[at * 2..], &b[at * 2..]), 0);
}

#[test]
fn a_worker_that_is_gone_still_renders_offline_without_a_stall() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = sampler(4);
    go_offline(&plugin);
    // SAFETY: the test thread is the only one processing this instance.
    unsafe { Plugin::audio_of(plugin.ptr()) }.offline_wait = Duration::from_millis(40);
    unsafe { Plugin::shared_of(plugin.ptr()) }.stop_worker();
    let started = Instant::now();
    let out = render_in_blocks(&plugin, &[(0, 100), (700, 110)], 2048, &[256]);
    assert!(started.elapsed() < Duration::from_secs(3), "no stall");
    assert!(out.iter().any(|&x| x != 0.0), "the note plays, raw");
}
