//! Tests: what `state_load` accepts as the sample message and refuses as anything else.

use super::*;
use crate::handoff_tests::raw_pcm;
use crate::slices_tests::sampler;
use crate::state::SAMPLE_CHUNK_BYTES;
use clap_test_host::TestPlugin;
use std::time::{Duration, Instant};

/// The frames of the sample installed after one more block.
fn installed_frames(plugin: &TestPlugin) -> usize {
    plugin.on_main_thread();
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    plugin.process(None, &mut l, &mut r, &[]);
    // SAFETY: nothing processes this instance while a test reads it.
    unsafe { super::Plugin::audio_of(plugin.ptr()) }
        .render_asset()
        .frame_count()
}

/// A sample message that claims `frames` and carries `payload_bytes` of data.
fn message(frames: u32, payload_bytes: usize) -> Vec<u8> {
    let mut bytes = CLAP_SAMPLER_SAMPLE_MAGIC.to_le_bytes().to_vec();
    bytes.extend_from_slice(&frames.to_le_bytes());
    bytes.resize(8 + payload_bytes, 0);
    bytes
}

#[test]
fn a_blob_with_an_unknown_first_word_is_refused_and_changes_nothing() {
    let plugin = sampler();
    assert!(plugin.load(&raw_pcm(1_000, 0.5)));
    assert_eq!(installed_frames(&plugin), 1_000);
    // What the old raw form looked like: a frame count first.
    let mut old_form = 500u32.to_le_bytes().to_vec();
    old_form.resize(4 + 500 * 8, 0);
    assert!(!plugin.load(&old_form));
    assert!(!plugin.load(&[0xde, 0xad, 0xbe, 0xef, 1, 2, 3, 4]));
    assert_eq!(installed_frames(&plugin), 1_000);
}

#[test]
fn a_sample_message_that_claims_more_frames_than_it_holds_is_refused_without_reserving_them() {
    let plugin = sampler();
    // The claim is the maximum, the payload 100 bytes: refused at the first chunk, before
    // any reservation, so the thread allocates nothing for it.
    let blob = message(CLAP_SAMPLER_MAX_SAMPLE_FRAMES, 100);
    let allocs = alloc_counter::thread_alloc_count();
    let started = Instant::now();
    assert!(!plugin.load(&blob));
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_eq!(alloc_counter::thread_alloc_count(), allocs);
}

#[test]
fn a_frame_count_over_the_maximum_is_refused() {
    let plugin = sampler();
    let started = Instant::now();
    assert!(!plugin.load(&message(CLAP_SAMPLER_MAX_SAMPLE_FRAMES + 1, 100)));
    assert!(!plugin.load(&message(u32::MAX, 100)));
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[test]
fn a_truncated_sample_message_is_refused_and_the_old_sample_stays() {
    let plugin = sampler();
    assert!(plugin.load(&raw_pcm(1_000, 0.5)));
    assert_eq!(installed_frames(&plugin), 1_000);
    let mut cut = raw_pcm(3_000, 0.25);
    cut.truncate(cut.len() - 5);
    assert!(!plugin.load(&cut));
    // Cut inside the count, and inside the first chunk.
    assert!(!plugin.load(&cut[..6]));
    assert!(!plugin.load(&cut[..1_000]));
    assert_eq!(installed_frames(&plugin), 1_000);
}

#[test]
fn a_sample_message_at_the_maximum_boundary() {
    let plugin = sampler();
    // The most it may claim, with too little data: refused.
    assert!(!plugin.load(&message(CLAP_SAMPLER_MAX_SAMPLE_FRAMES, 4_096)));
    // A small valid one: accepted.
    assert!(plugin.load(&raw_pcm(2_000, 0.1)));
    assert_eq!(installed_frames(&plugin), 2_000);
}

#[test]
fn a_sample_longer_than_one_chunk_arrives_whole() {
    let plugin = sampler();
    let frames = 20_000;
    assert!(frames * 8 > SAMPLE_CHUNK_BYTES);
    assert!(plugin.load(&raw_pcm(frames as u32, 0.3)));
    assert_eq!(installed_frames(&plugin), frames);
}
