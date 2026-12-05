//! A Slim Meter Bridge's `StereoPair` tap (`effects::TapLayout::StereoPair`): the main input and
//! the aligned second input of a Master slot, sample for sample, never fed by an offline render.

use super::reference_tests::{reference_of, same_bits};
use super::render_tests::{add_track, fake_engine, job, render, song};
use super::*;
use crate::effects::{Effect, EffectSlot, PairSlice, SpectrumTap, TapLayout};
use test_tmp::TestDir;

const SONG: u64 = 1;
const REFERENCE: u64 = 2;
const CLICK_AT: usize = 20_000;

/// Changes nothing: the Bridge's own audio is its main input.
struct PassThrough;
impl Effect for PassThrough {
    fn process(&mut self, _buffer: &mut [f32], _channels: usize, _sample_rate: u32) {}
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// A pass-through slot with a pair tap, comparing with track `second`.
fn bridge_slot(second: Option<u64>) -> (Arc<EffectSlot>, Arc<SpectrumTap>) {
    let tap = SpectrumTap::new(TapLayout::StereoPair);
    let slot = EffectSlot::new(
        "Bridge".to_string(),
        crate::plugin_source::PluginSource::Ladspa {
            path: std::path::PathBuf::new(),
            index: 0,
        },
        Vec::new(),
        Box::new(PassThrough),
        Some(tap.clone()),
    );
    if let Some(id) = second {
        slot.set_live(crate::effects::SlotInput::Sidechain, Some(id));
    }
    (slot, tap)
}

/// What the tap held, left channels only (the clicks are centred).
#[derive(Default)]
struct Heard {
    main: Vec<f32>,
    second: Vec<f32>,
}

fn drain(tap: &SpectrumTap, cursor: &mut u64, heard: &mut Heard) {
    let mut slice = PairSlice::default();
    tap.read_pair_since(*cursor, &mut slice);
    *cursor = slice.newest_stamp;
    heard.main.extend(&slice.main_left);
    heard.second.extend(&slice.second_left);
}

/// The same click on a song track and on a reference, behind a Master plugin of `latency`
/// frames, the Bridge after it.
fn click_heard_behind(latency: u32) -> Heard {
    let click = |id| super::ab_tests::click_track(id, CLICK_AT, 0.5);
    let (slot, tap) = bridge_slot(Some(REFERENCE));
    let harness =
        super::ab_tests::playing(vec![click(SONG), reference_of(click(REFERENCE))], latency);
    harness.master_effects.edit(|chain| chain.push(slot));
    let (mut heard, mut cursor) = (Heard::default(), 0);
    for _ in 0..130 {
        harness.render_block();
        drain(&tap, &mut cursor, &mut heard);
    }
    heard
}

fn click_frame(samples: &[f32]) -> (usize, f32) {
    let at = samples
        .iter()
        .position(|s| s.abs() > 0.01)
        .expect("the click is in the tap");
    (at, samples[at])
}

fn both_inputs_arrive_aligned(latency: u32) {
    let heard = click_heard_behind(latency);
    assert_eq!(heard.main.len(), heard.second.len());
    let (main_at, main_level) = click_frame(&heard.main);
    let (second_at, second_level) = click_frame(&heard.second);
    assert_eq!(main_at, CLICK_AT + latency as usize, "the song's click");
    assert_eq!(
        second_at, main_at,
        "the reference's click is on the same frame"
    );
    // Only the level differs: the song went through its fader and pan, the reference did not.
    let ratio = main_level / second_level;
    assert!(
        (0.5..2.0).contains(&ratio),
        "levels {main_level}, {second_level}"
    );
    for (i, (m, s)) in heard.main.iter().zip(&heard.second).enumerate() {
        if i != main_at {
            assert!(m.abs() < 1e-6 && s.abs() < 1e-6, "frame {i}: {m}, {s}");
        }
    }
}

#[test]
fn both_inputs_of_the_same_file_arrive_sample_aligned_behind_a_512_frame_master_plugin_placed_before_the_bridge(
) {
    both_inputs_arrive_aligned(512);
}

#[test]
fn both_inputs_of_the_same_file_arrive_sample_aligned_behind_a_4097_frame_one() {
    both_inputs_arrive_aligned(4097);
}

#[test]
fn a_bridge_with_no_pick_hears_silence_as_its_second_input() {
    let (slot, tap) = bridge_slot(None);
    let harness = super::ab_tests::playing(vec![super::ab_tests::click_track(SONG, 100, 0.5)], 0);
    harness.master_effects.edit(|chain| chain.push(slot));
    let (mut heard, mut cursor) = (Heard::default(), 0);
    for _ in 0..4 {
        harness.render_block();
        drain(&tap, &mut cursor, &mut heard);
    }
    assert!(heard.main.iter().any(|s| s.abs() > 0.01));
    assert!(heard.second.iter().all(|s| *s == 0.0));
}

#[test]
fn nothing_is_fed_to_the_pair_tap_during_an_export() {
    let (mut engine, _driver) = fake_engine();
    add_track(&engine, song(), 0.999, false);
    let (slot, tap) = bridge_slot(None);
    engine.master_effects.edit(|chain| chain.push(slot));
    let dir = TestDir::new("pair-tap-export");
    render(&mut engine, job(0.5, 3.0, TailMode::Cut, &dir));
    assert_eq!(tap.frames_pushed(), 0, "the export fed the tap");
    let mut slice = PairSlice::default();
    tap.read_pair_since(0, &mut slice);
    assert_eq!(slice.newest_stamp, 0);
}

#[test]
fn a_stopped_transport_feeds_no_pair_tap_and_playing_feeds_it() {
    let (slot, tap) = bridge_slot(None);
    let harness = super::ab_tests::playing(vec![super::ab_tests::click_track(SONG, 100, 0.5)], 0);
    harness.master_effects.edit(|chain| chain.push(slot));
    harness.playing.store(false, Ordering::Relaxed);
    for _ in 0..4 {
        harness.render_block();
    }
    assert_eq!(tap.frames_pushed(), 0, "a stopped transport fed the tap");
    harness.playing.store(true, Ordering::Relaxed);
    harness.render_block();
    assert!(tap.frames_pushed() > 0);
}

#[test]
fn an_idle_gui_reads_every_frame_of_100_ms_at_192_khz_from_a_pair_tap() {
    let tap = SpectrumTap::new(TapLayout::StereoPair);
    // 38 blocks of 512 frames: just over the 19,200 of 100 ms at 192 kHz.
    let block = vec![0.25_f32; 2 * 512];
    for _ in 0..38 {
        tap.push_post(&block, 2);
    }
    let mut slice = PairSlice::default();
    tap.read_pair_since(0, &mut slice);
    assert_eq!(slice.main_left.len(), 38 * 512);
}

#[test]
fn the_pair_tap_allocates_nothing_and_a_song_without_a_bridge_is_bit_identical() {
    let click = |id| super::ab_tests::click_track(id, 300, 0.5);
    let render_song = |with_bridge: bool| {
        let harness =
            super::ab_tests::playing(vec![click(SONG), reference_of(click(REFERENCE))], 0);
        let tap = with_bridge.then(|| {
            let (slot, tap) = bridge_slot(Some(REFERENCE));
            harness.master_effects.edit(|chain| chain.push(slot));
            tap
        });
        let mut scratch = BlockScratch::new(256);
        let mut out = Vec::with_capacity(32 * 512);
        let mut cursor = 0;
        let mut heard = Heard::default();
        for _ in 0..8 {
            harness.render_into(&mut scratch);
            out.extend_from_slice(&scratch.output);
            if let Some(tap) = &tap {
                drain(tap, &mut cursor, &mut heard);
            }
        }
        // Drained before the window: the ring never fills, as the GUI's pass keeps it.
        let before = (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        );
        for _ in 0..24 {
            harness.render_into(&mut scratch);
            out.extend_from_slice(&scratch.output);
        }
        let after = (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        );
        (out, before == after)
    };
    let (without, _) = render_song(false);
    let (with, steady) = render_song(true);
    assert!(
        steady,
        "the callback allocated or freed with a Bridge on Master"
    );
    assert!(without.iter().any(|s| s.abs() > 0.01));
    assert!(same_bits(&without, &with), "the Bridge changed the song");
}
