//! A Reference track's own loudness meter (`TrackHandle::level_meter`), the source of the
//! reference curves on Master's chart: who builds it, when the audio thread pushes it, and that
//! it costs nothing on any other track.

use super::reference_tests::{clip_track, reference_of, BEAT};
use super::*;

const SOUND: f32 = 0.25;
/// A second of blocks: the tone is on for a second, the meter's window is longer.
const BLOCKS: usize = 188;

fn tone() -> Arc<AudioBuffer> {
    super::clip_player_tests::constant(2 * BEAT as usize, SOUND)
}

/// A track playing `tone` into Master with the unity output stage a Reference has, so Master's
/// reading is the file's own level (the fader's centre pan law would take 3 dB).
fn song_at_file_level(id: u64) -> Arc<TrackHandle> {
    let track = clip_track(id, tone());
    track.set_outside_mix(true);
    track
}

/// `track` playing from frame 0 for `blocks` blocks.
fn play(tracks: Vec<Arc<TrackHandle>>, blocks: usize) -> MixHarness {
    let harness = MixHarness::new(tracks);
    harness.song_end_beats.set(32.0);
    harness.playing.store(true, Ordering::Relaxed);
    for _ in 0..blocks {
        harness.render_block();
    }
    harness
}

fn a_reference_with_a_meter(id: u64) -> Arc<TrackHandle> {
    let track = reference_of(clip_track(id, tone()));
    track.sync_level_meter(true, 48_000);
    track
}

#[test]
fn a_reference_playing_a_known_file_shows_the_lufs_master_shows_for_the_same_file_alone_within_0_1_lu(
) {
    let song = play(vec![song_at_file_level(1)], BLOCKS);
    let master = song.master_level_lufs.get();
    let reference = a_reference_with_a_meter(2);
    play(vec![reference.clone()], BLOCKS);
    assert!(
        master.is_finite() && master > -60.0,
        "the file sounds: {master}"
    );
    assert!(
        (reference.level_lufs() - master).abs() < 0.1,
        "reference {} against master {master}",
        reference.level_lufs()
    );
    assert!(reference.level_dba().is_finite());
}

#[test]
fn a_non_reference_track_has_no_meter_and_pushes_nothing_into_one() {
    let track = clip_track(1, tone());
    track.sync_level_meter(false, 48_000);
    assert!(track.level_meter.lock_ignore_poison().is_none());
    // Even a meter that is there is left alone: a plain track never reaches the push.
    *track.level_meter.lock_ignore_poison() = Some(crate::metering::LevelMeter::new(2, 48_000));
    play(vec![track.clone()], BLOCKS);
    assert_eq!(track.level_lufs(), f32::NEG_INFINITY);
    track.sync_level_meter(true, 48_000);
    assert_eq!(
        track
            .level_meter
            .lock_ignore_poison()
            .as_ref()
            .unwrap()
            .short_term_lufs(),
        crate::metering::LevelMeter::new(2, 48_000).short_term_lufs(),
        "nothing was pushed"
    );
}

#[test]
fn an_offline_render_does_not_feed_a_references_meter() {
    let track = a_reference_with_a_meter(1);
    let harness = MixHarness::new(vec![track.clone()]);
    harness.song_end_beats.set(32.0);
    harness.playing.store(true, Ordering::Relaxed);
    harness.render.enter_with_taps(&[], 64);
    for _ in 0..BLOCKS {
        harness.render_block();
    }
    assert_eq!(
        track.level_lufs(),
        f32::NEG_INFINITY,
        "the render was not listened to"
    );
}

#[test]
fn a_track_that_stops_being_a_reference_loses_its_meter() {
    let track = a_reference_with_a_meter(1);
    assert!(track.level_meter.lock_ignore_poison().is_some());
    play(vec![track.clone()], BLOCKS);
    assert!(track.level_lufs().is_finite());
    track.sync_level_meter(false, 48_000);
    assert!(track.level_meter.lock_ignore_poison().is_none());
    assert_eq!(
        track.level_lufs(),
        f32::NEG_INFINITY,
        "the stale reading goes"
    );
}

#[test]
fn the_meter_is_rebuilt_after_a_sample_rate_change_and_the_old_one_is_freed_on_the_gui() {
    // (A held tone, as the clips' schedules are in frames of 48 kHz.)
    let held_tone = |id| {
        let t = TrackHandle::new(id);
        t.set_instrument(Some(Box::new(ConstantInstrument)));
        t.set_input_gain(100.0);
        t.set_outside_mix(true);
        t.set_routes_to_master(true);
        t
    };
    let track = held_tone(1);
    track.sync_level_meter(true, 48_000);
    let kept = track
        .level_meter
        .lock_ignore_poison()
        .as_ref()
        .map(|m| m as *const _);
    track.sync_level_meter(true, 48_000);
    assert_eq!(
        track
            .level_meter
            .lock_ignore_poison()
            .as_ref()
            .map(|m| m as *const _),
        kept,
        "the same rate keeps the meter"
    );
    let frees = alloc_counter::thread_free_count();
    track.sync_level_meter(true, 44_100);
    assert!(
        alloc_counter::thread_free_count() > frees,
        "the old meter was freed by this (the GUI) thread"
    );
    // At 44.1 kHz the new meter reads what Master reads for the same file alone.
    let run = |tracks| {
        let harness = MixHarness::with_rate(tracks, 44_100);
        harness.song_end_beats.set(32.0);
        harness.playing.store(true, Ordering::Relaxed);
        for _ in 0..BLOCKS {
            harness.render_block();
        }
        harness
    };
    let alone = run(vec![held_tone(2)]);
    run(vec![track.clone()]);
    let (got, want) = (track.level_lufs(), alone.master_level_lufs.get());
    assert!((got - want).abs() < 0.1, "{got} against {want}");
}

#[test]
fn a_missed_try_lock_skips_the_push_and_nothing_else() {
    let held = a_reference_with_a_meter(1);
    let free = a_reference_with_a_meter(2);
    let guard = held.level_meter.lock_ignore_poison();
    let (a, b) = (
        play(vec![held.clone()], BLOCKS),
        play(vec![free.clone()], BLOCKS),
    );
    drop(guard);
    assert_eq!(held.level_lufs(), f32::NEG_INFINITY, "no push while held");
    assert!(free.level_lufs().is_finite());
    assert_eq!(
        held.level_l_dbfs().to_bits(),
        free.level_l_dbfs().to_bits(),
        "the peak meters ran regardless"
    );
    drop((a, b));
}

#[test]
fn the_reference_meter_allocates_nothing_on_the_audio_thread() {
    let reference = a_reference_with_a_meter(2);
    let harness = MixHarness::new(vec![clip_track(1, tone()), reference.clone()]);
    harness.song_end_beats.set(32.0);
    harness.playing.store(true, Ordering::Relaxed);
    let mut scratch = BlockScratch::new(256);
    for _ in 0..8 {
        harness.render_into(&mut scratch);
    }
    let before = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    for _ in 0..200 {
        harness.render_into(&mut scratch);
    }
    let after = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    assert_eq!(before, after);
    assert!(reference.level_lufs().is_finite(), "the meter ran");
}
