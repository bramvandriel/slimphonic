//! Tests: what a note-off does to a voice for every Envelope switch and Loop Mode, for a note
//! shorter than a block (on and off at different frames, and on the same frame) and one longer.

use super::*;
use crate::handoff_tests::SERIAL;
use crate::slice_play_tests::{audio_of, level_pcm, sampler};
use clap_test_host::TimedEvent::{Off, On};
use clap_test_host::{EventList, TimedEvent};

const BLOCK: usize = 256;
const KEY: i16 = 60;
/// The sample is one second long; Until Release plays on to a quarter of it.
const SAMPLE_END: usize = 48_000;
const UNTIL_RELEASE_END: usize = 12_000;
/// The Envelope-off Release, and the default Release of the Envelope on (10 ms), in frames.
const OFF_RELEASE: usize = 240;
const ON_RELEASE: usize = 480;

#[derive(Clone, Copy, Debug)]
enum Ends {
    /// The voice is gone this many frames after the note-off at the latest.
    Within(usize),
    /// The voice plays until this frame (within a block), whatever the note-off.
    At(usize),
}

/// The block the voice count first reads 0 and how many `NOTE_END`s came, for events at
/// `(block, event)`.
fn run(
    envelope: bool,
    mode: u32,
    events: &[(usize, TimedEvent)],
) -> (Option<usize>, usize, Vec<usize>) {
    let play_end = if mode == 3 { 0.25 } else { 1.0 };
    let plugin = sampler(
        &level_pcm(),
        &[
            (PARAM_ENVELOPE_ACTIVE, f64::from(envelope)),
            (PARAM_LOOP_MODE, f64::from(mode)),
            (PARAM_LOOP_END, if mode == 3 { 0.1 } else { 1.0 }),
            (PARAM_PLAY_END, play_end),
        ],
    );
    assert_eq!(audio_of(&plugin).sample_rate, 48_000.0);
    let (mut ended, mut note_ends, mut counts) = (None, 0, Vec::new());
    for block in 0..(SAMPLE_END / BLOCK + 8) {
        let now: Vec<TimedEvent> = events
            .iter()
            .filter(|(b, _)| *b == block)
            .map(|(_, e)| *e)
            .collect();
        let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
        note_ends += plugin
            .note_ends(&mut l, &mut r, &EventList::new(&now))
            .len();
        let alive = audio_of(&plugin).voice_pool.active_voice_count();
        counts.push(alive);
        if alive == 0 && ended.is_none() && block > 0 {
            ended = Some(block);
        }
    }
    (ended, note_ends, counts)
}

fn expectation(envelope: bool, mode: u32) -> Ends {
    match (envelope, mode) {
        (true, _) | (false, 1 | 2) => Within(if envelope { ON_RELEASE } else { OFF_RELEASE }),
        (false, 0) => Ends::At(SAMPLE_END),
        (false, _) => Ends::At(UNTIL_RELEASE_END),
    }
}
use Ends::Within;

/// Every cell of the grid for the notes in `notes`, `(on, off)` as `(block, frame)`.
fn check_grid(notes: [((usize, u32), (usize, u32)); 1], what: &str) {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let [((on_b, on_f), (off_b, off_f))] = notes;
    let events = [(on_b, On(on_f, KEY, 1.0)), (off_b, Off(off_f, KEY))];
    let off_at = off_b * BLOCK + off_f as usize;
    for envelope in [true, false] {
        for mode in 0..4u32 {
            let cell = format!("{what}: envelope {envelope}, loop mode {mode}");
            let (ended, note_ends, counts) = run(envelope, mode, &events);
            assert_eq!(note_ends, 1, "{cell}: NOTE_END once");
            let ended = ended.unwrap_or_else(|| panic!("{cell}: the voice never ended"));
            match expectation(envelope, mode) {
                Within(frames) => {
                    assert!(
                        ended * BLOCK <= off_at + frames + BLOCK,
                        "{cell}: ended in block {ended}, off at frame {off_at}"
                    );
                }
                Ends::At(frame) => {
                    assert!(
                        ended * BLOCK + BLOCK >= frame && ended * BLOCK <= frame + 2 * BLOCK,
                        "{cell}: ended in block {ended}, expected near frame {frame}"
                    );
                    assert!(
                        counts[off_b + 4] > 0,
                        "{cell}: still sounding after the off"
                    );
                }
            }
        }
    }
}

#[test]
fn a_note_shorter_than_a_block_ends_as_its_envelope_and_loop_mode_say() {
    check_grid([((0, 10), (0, 100))], "short");
}

#[test]
fn a_note_on_and_off_on_the_same_frame_ends_as_its_envelope_and_loop_mode_say() {
    check_grid([((0, 10), (0, 10))], "same frame");
}

#[test]
fn a_note_longer_than_a_block_ends_as_its_envelope_and_loop_mode_say() {
    check_grid([((0, 10), (4, 17))], "long");
}
