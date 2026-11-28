//! Tests: A block with thousands of note events; a burst of notes past the polyphony in Playback
//! mode.

use super::*;
use crate::handoff_tests::{shaped_pcm, SERIAL};
use crate::slice_play_tests::{hash, largest_step, noise_pcm, render, sampler};
use clap_test_host::TimedEvent::{Choke, Expression, Midi, Off, On, Param};
use clap_test_host::{EventList, TestPlugin, TimedEvent};

/// A block of thousands of note events is walked, not collected: `process` allocates and frees
/// nothing, and the output stays finite.
#[test]
fn a_block_with_thousands_of_events_allocates_nothing() {
    const BLOCK: usize = 256;
    const EVENTS: usize = 2_048;
    let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
    let events: Vec<TimedEvent> = (0..EVENTS)
        .map(|i| {
            let time = (i * BLOCK / EVENTS) as u32;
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

/// Thousands of events ahead of a note-on in one block leave it on its frame: nothing is moved
/// to the block's start, so the block is silent until the hit.
#[test]
fn thousands_of_events_in_a_block_stay_on_their_frames() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = sampler(&noise_pcm(48_000), &[]);
    let mut events: Vec<TimedEvent> = (0..2_000u32)
        .map(|i| match i % 2 {
            0 => Choke(1 + i / 20, 60),
            _ => Off(1 + i / 20, 60),
        })
        .collect();
    events.push(On(200, 60, 1.0));
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    plugin.process_events(None, &mut l, &mut r, &EventList::new(&events));
    assert!(l[..200].iter().chain(&r[..200]).all(|&s| s == 0.0));
    assert!(
        l[200..].iter().any(|s| s.abs() > 0.001),
        "sounds from its frame"
    );
}

/// Every note-on of a dense block has its note-off in the same block: no event is dropped, so
/// once the release has run out nothing sounds, and the block allocates nothing.
#[test]
fn ten_thousand_events_in_one_block_lose_none() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    const FRAMES: usize = 4096;
    let plugin = sampler(
        &noise_pcm(48_000),
        &[(PARAM_ENVELOPE_ACTIVE, 1.0), (PARAM_RELEASE, 5.0)],
    );
    let mut events = Vec::new();
    for i in 0..5_000u32 {
        let key = 36 + (i % 60) as i16;
        let frame = i * 3 / 10;
        events.push(On(frame, key, 0.7));
        events.push(Off(frame + 1, key));
    }
    events.sort_by_key(TimedEvent::frame);
    let list = EventList::new(&events);
    let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
    plugin.process_events(None, &mut l, &mut r, &EventList::new(&[]));
    let allocs = alloc_counter::thread_alloc_count();
    let frees = alloc_counter::thread_free_count();
    plugin.process_events(None, &mut l, &mut r, &list);
    assert_eq!(alloc_counter::thread_alloc_count(), allocs, "allocations");
    assert_eq!(alloc_counter::thread_free_count(), frees, "frees");
    // The notes sound to the end of the event span: a dropped note-on would leave it silent.
    let span_end = events.last().unwrap().frame() as usize;
    assert!(
        (span_end.saturating_sub(100)..span_end).any(|i| l[i].abs() > 0.001 || r[i].abs() > 0.001),
        "the dense block sounds in its last 100 frames"
    );
    let quiet = EventList::new(&[]);
    for _ in 0..12 {
        plugin.process_events(None, &mut l, &mut r, &quiet);
    }
    assert!(
        l.iter().chain(&r).all(|&s| s == 0.0),
        "a note-off was lost: a voice still sounds"
    );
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

/// Notes, expressions, a choke, a MIDI message the Sampler ignores, a Mode switch and parameter
/// changes (all at frame 0, as Slimphonic's host sends them) over several blocks, several events
/// on one frame, render to exactly this hash: the event walk moved no event to another frame or
/// order.
#[test]
fn a_dense_block_of_notes_and_parameter_changes_renders_as_pinned() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = sampler(
        &noise_pcm(24_000),
        &[(PARAM_POLYPHONY, 3.0), (PARAM_ENVELOPE_ACTIVE, 1.0)],
    );
    let (l, r) = render(&plugin, 40, |block| match block {
        0 => vec![
            Param(0, PARAM_RELEASE, 30.0),
            Param(0, PARAM_OUTPUT_GAIN, -3.0),
            On(0, 60, 0.9),
            On(0, 64, 0.5),
            On(17, 67, 0.8),
            Expression(30, 60, CLAP_NOTE_EXPRESSION_TUNING, 3.0),
            Midi(40, 0xE0, 0, 100),
            On(100, 72, 0.6),
            Off(150, 60),
            On(150, 60, 0.5),
            Off(200, 64),
        ],
        1 => vec![
            Param(0, PARAM_LOOP_MODE, 1.0),
            Param(0, PARAM_LOOP_START, 0.3),
            Param(0, PARAM_LOOP_END, 0.6),
            Param(0, PARAM_INTERP_QUALITY, 2.0),
            Off(0, 60),
            On(3, 48, 1.0),
            On(3, 55, 0.7),
            Choke(130, 67),
            Expression(131, 48, CLAP_NOTE_EXPRESSION_PAN, 0.2),
        ],
        6 => vec![Param(0, PARAM_MODE, 1.0), On(10, 60, 0.8)],
        9 => vec![
            Param(0, PARAM_MODE, 0.0),
            Param(0, PARAM_OUTPUT_GAIN, 0.0),
            On(0, 62, 1.0),
        ],
        12 => vec![Off(255, 62), Off(255, 72), Off(255, 48), Off(255, 55)],
        _ => vec![],
    });
    assert!(l.iter().any(|s| s.abs() > 0.01), "the render sounds");
    assert_eq!(hash(&l) ^ hash(&r).rotate_left(1), 0x4bc1_53c9_5a3c_95cf);
}
