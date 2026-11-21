//! A sandboxed instrument against the same plugin in-process: the Triadic Synth's notes,
//! expressions, controllers and pitch bends land on their own frames one pipeline delay late,
//! bit for bit across a tempo ramp and loop wraps; a note-on whose note-off was lost in a stall
//! is silent after it; and the audio half allocates and waits on nothing with notes flowing. The
//! child is this test binary re-run (`tests::host_child_entry`).

use super::proxy::{Pipeline, SandboxedInstrument};
#[cfg(target_os = "linux")]
use super::proxy_tests::StoppedChild;
use super::proxy_tests::{bundled, transport_at, RAGGED, RATE};
use super::tests::prefs_with_sandbox_on;
use super::wire::CHANNELS;
use super::{hosting_for, instantiate_instrument, Hosting, Policy};
use crate::instrument::{Instrument, TransportInfo};
use crate::midi_clip::NoteExpressionKind;
use crate::plugin_source::{Instantiated, PluginSource};
use std::time::{Duration, Instant};

fn triadic() -> PluginSource {
    bundled(
        "slimphonic_triadic_synth",
        "triadic_synth.clap",
        crate::BUNDLED_TRIADIC_SYNTH_ID,
    )
}

fn in_process() -> Instantiated<Box<dyn Instrument>> {
    instantiate_instrument(
        &triadic(),
        "Synth",
        RATE,
        None,
        None,
        Hosting::InProcess,
        None,
    )
    .expect("the synth loads in-process")
}

/// The synth through the app's load path, sent out of process by the test policy.
fn sandboxed(delay: u32) -> Instantiated<Box<dyn Instrument>> {
    let source = triadic();
    let hosting = hosting_for(
        &source,
        &prefs_with_sandbox_on(&source),
        Policy::IncludeBundled,
    );
    assert_eq!(hosting, Hosting::Sandboxed);
    instantiate_instrument(&source, "Synth", RATE, None, None, hosting, Some(delay))
        .expect("the synth loads in a host child")
}

fn pipeline(instrument: &mut Box<dyn Instrument>) -> &mut Pipeline {
    &mut instrument
        .as_any_mut()
        .downcast_mut::<SandboxedInstrument>()
        .expect("a sandboxed instrument")
        .pipeline
}

/// `frames` frames of `instrument` (stereo) in calls of `calls`' sizes, round and round, at
/// `transport(at)`; `before` runs before each call with its first frame and length.
fn play(
    instrument: &mut Box<dyn Instrument>,
    frames: usize,
    calls: &[usize],
    transport: impl Fn(usize) -> TransportInfo,
    mut before: impl FnMut(&mut Box<dyn Instrument>, usize, usize),
) -> Vec<f32> {
    let mut out = vec![0.0; frames * CHANNELS];
    let mut at = 0;
    for &n in calls.iter().cycle() {
        if at >= frames {
            break;
        }
        let end = (at + n).min(frames);
        before(instrument, at, end - at);
        let transport = transport(at);
        let output = &mut out[at * CHANNELS..end * CHANNELS];
        crate::lock::as_audio_thread(|| {
            instrument.render(output, CHANNELS, RATE, 1.0, 1.0, &transport)
        });
        at = end;
    }
    out
}

/// A note every 3,001 frames (so the events land at ragged offsets in the calls), a tuning
/// expression, a live mod wheel and a pitch bend while it sounds, then its note-off: the calls
/// for the call `[at, at + frames)`, offsets from its start.
fn events_in(instrument: &mut dyn Instrument, at: usize, frames: usize) {
    for t in at..at + frames {
        let offset = (t - at) as u32;
        let key = 48 + (t / 3_001 % 24) as u8;
        match t % 3_001 {
            0 => instrument.note_on_at(key, 100, 0, offset, false),
            400 => instrument.note_expression_at(
                key,
                0,
                -1,
                NoteExpressionKind::Tuning,
                0.5,
                offset,
                false,
            ),
            900 => instrument.control_change_at(1, 90, 0, offset, true),
            1_500 => instrument.pitch_bend_at(10_000, 0, offset, false),
            2_000 => instrument.note_off_at(key, 64, 0, offset, false),
            _ => {}
        }
    }
}

fn bits(samples: &[f32]) -> Vec<u32> {
    samples.iter().map(|s| s.to_bits()).collect()
}

#[test]
fn a_sandboxed_instrument_starts_a_note_on_its_own_frame_one_pipeline_delay_late() {
    const DELAY: usize = 256;
    let mut loaded = sandboxed(DELAY as u32);
    let out = play(
        &mut loaded.plugin,
        4 * DELAY,
        &[DELAY],
        |_| TransportInfo::default(),
        |i, at, _| {
            pipeline(i).settle();
            if at == 0 {
                i.note_on_at(60, 127, 0, 100, false);
            }
        },
    );
    let starts = (DELAY + 100) * CHANNELS;
    assert!(out[..starts].iter().all(|&s| s == 0.0), "silent before it");
    assert!(
        out[starts..starts + DELAY * CHANNELS]
            .iter()
            .any(|s| s.abs() > 0.001),
        "sounds from it"
    );
}

/// The Triadic Synth's `mid_block_events_match_a_block_split_at_their_frames` through the
/// sandbox: a release and a pitch bend inside a call play exactly as the same call split at
/// their frames, each event at the start of its piece.
#[test]
fn mid_call_events_through_the_sandbox_match_a_call_split_at_their_frames() {
    const DELAY: usize = 256;
    let run = |calls: &[usize]| {
        let mut loaded = sandboxed(DELAY as u32);
        play(
            &mut loaded.plugin,
            8 * DELAY,
            calls,
            |_| TransportInfo::default(),
            |i, at, n| {
                pipeline(i).settle();
                if at == 0 {
                    i.note_on_at(57, 100, 0, 0, false);
                }
                let offset = |frame: usize| (at..at + n).contains(&frame).then(|| frame - at);
                if let Some(offset) = offset(DELAY + 70) {
                    i.note_off_at(57, 64, 0, offset as u32, false);
                }
                if let Some(offset) = offset(DELAY + 190) {
                    i.pitch_bend_at(12_000, 0, offset as u32, false);
                }
            },
        )
    };
    let whole = run(&[DELAY]);
    let split = run(&[DELAY, 70, 120, 66, DELAY, DELAY, DELAY, DELAY, DELAY, DELAY]);
    assert!(whole.iter().any(|s| s.abs() > 0.001), "the note sounds");
    assert_eq!(bits(&whole), bits(&split));
}

/// Notes on ragged offsets with expressions, a live controller and pitch bends, in calls of
/// 64, 256, 37, 256 and 200 frames across a tempo ramp, a seek and mid-call loop wraps: the
/// sandboxed synth plays the in-process output `D` frames late, bit for bit.
#[test]
fn a_sandboxed_triadic_synth_plays_the_in_process_output_one_pipeline_delay_late_bit_for_bit() {
    const DELAY: usize = 256;
    const FRAMES: usize = 120_000;
    let expected = play(
        &mut in_process().plugin,
        FRAMES,
        &RAGGED,
        transport_at,
        |i, at, n| events_in(i.as_mut(), at, n),
    );
    let mut loaded = sandboxed(DELAY as u32);
    let got = play(
        &mut loaded.plugin,
        FRAMES,
        &RAGGED,
        transport_at,
        |i, at, n| {
            // Waiting for the child before each call stands in for real time's slack.
            pipeline(i).settle();
            events_in(i.as_mut(), at, n);
        },
    );
    assert!(expected.iter().any(|s| s.abs() > 0.01), "the notes sound");
    assert!(got[..DELAY * CHANNELS].iter().all(|&s| s == 0.0), "void");
    assert_eq!(
        bits(&got[DELAY * CHANNELS..]),
        bits(&expected[..(FRAMES - DELAY) * CHANNELS])
    );
    let pipeline = pipeline(&mut loaded.plugin);
    assert_eq!((pipeline.late_frames(), pipeline.skipped_calls()), (0, 0));
}

/// A note whose note-off falls in calls the full rings refused while the child was stopped:
/// once the child runs again, the next job ends the note and resets the synth, so the first
/// frames it makes after the gap are silent.
#[cfg(target_os = "linux")]
#[test]
fn an_instruments_note_on_stalled_across_its_note_off_is_silent_one_block_after_the_child_recovers()
{
    const DELAY: usize = 256;
    let mut loaded = sandboxed(DELAY as u32);
    let call = |instrument: &mut Box<dyn Instrument>, off: bool| {
        let mut buffer = vec![0.0; DELAY * CHANNELS];
        crate::lock::as_audio_thread(|| {
            if off {
                instrument.note_off_at(60, 64, 0, 0, false);
            }
            let transport = TransportInfo::default();
            instrument.render(&mut buffer, CHANNELS, RATE, 1.0, 1.0, &transport);
        });
        buffer
    };
    let quiet = crate::plugin_sleep::is_quiet;
    loaded.plugin.note_on_at(60, 100, 0, 0, false);
    call(&mut loaded.plugin, false);
    pipeline(&mut loaded.plugin).settle();
    assert!(!quiet(&call(&mut loaded.plugin, false)), "the note sounds");

    let stopped = StoppedChild::of(&mut loaded);
    let mut calls = 0;
    while pipeline(&mut loaded.plugin).skipped_calls() == 0 {
        assert!(
            calls <= super::wire::RING_FRAMES / DELAY,
            "the rings never filled"
        );
        call(&mut loaded.plugin, false);
        calls += 1;
    }
    call(&mut loaded.plugin, true);
    call(&mut loaded.plugin, false);
    assert_eq!(
        pipeline(&mut loaded.plugin).skipped_calls(),
        3,
        "the note-off was lost"
    );
    drop(stopped);
    pipeline(&mut loaded.plugin).settle();

    // This call's job goes through; what it plays is the last refused call's frames (void).
    assert!(quiet(&call(&mut loaded.plugin, false)));
    for i in 0..8 {
        pipeline(&mut loaded.plugin).settle();
        assert!(
            quiet(&call(&mut loaded.plugin, false)),
            "block {i} after the gap"
        );
    }
}

/// 1,000 blocks with notes, a controller and a pitch bend in each, then 1,000 more with the
/// child gone: the audio half allocates, frees and waits on nothing, and a gone child is
/// silent.
#[test]
fn a_sandboxed_instrument_allocates_frees_and_waits_on_nothing_with_notes_flowing() {
    const FRAMES: usize = 256;
    let mut loaded = sandboxed(FRAMES as u32);
    let mut buffer = vec![0.0; FRAMES * CHANNELS];
    let mut block = 0u32;
    let mut call = |instrument: &mut Box<dyn Instrument>, buffer: &mut Vec<f32>| {
        buffer.fill(0.0);
        let key = 48 + (block % 24) as u8;
        block += 1;
        crate::lock::as_audio_thread(|| {
            instrument.note_on_at(key, 100, 0, 17, false);
            instrument.control_change_at(1, (block % 128) as u8, 0, 40, true);
            instrument.pitch_bend_at(8_192 + block as u16 % 1_000, 0, 90, false);
            instrument.note_off_at(key, 64, 0, 200, false);
            let transport = TransportInfo::default();
            instrument.render(buffer, CHANNELS, RATE, 1.0, 1.0, &transport);
            instrument.take_dropped_events();
        });
    };
    for _ in 0..8 {
        call(&mut loaded.plugin, &mut buffer);
    }
    let counts = || {
        (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        )
    };
    let before = counts();
    for _ in 0..1_000 {
        call(&mut loaded.plugin, &mut buffer);
    }
    assert_eq!(counts(), before, "with the child running");
    // Dropping the main-thread half kills and reaps the child (and frees, off the count).
    loaded.native_gui = None;
    let before = counts();
    let started = Instant::now();
    for _ in 0..1_000 {
        call(&mut loaded.plugin, &mut buffer);
    }
    assert!(started.elapsed() < Duration::from_secs(1), "a call waited");
    assert_eq!(counts(), before, "with the child gone");
    assert!(buffer.iter().all(|&s| s == 0.0), "a gone child is silent");
}
