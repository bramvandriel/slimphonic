//! The master's overs in a render (`render.rs`, `OverScan`): counted at the meter point, before
//! the hard clip, with the path and chain latency trimmed, in file frames.

use super::*;

/// A track whose one impulse at `at_beat` is far above full scale at the meter point, `latency`
/// frames late through its plugin.
fn over_track(engine: &AudioEngine, at_beat: f32, latency: usize) -> Arc<TrackHandle> {
    let track = late_impulse_track(engine, at_beat, latency);
    track.set_output_gain(400.0);
    track
}

fn overs_of(engine: &mut AudioEngine, job: RenderJob) -> Overs {
    let (_, _, audio) = render_all(engine, job);
    audio.remove_files();
    audio.overs
}

#[test]
fn an_over_at_beat_5_behind_a_4096_frame_latency_plugin_is_reported_at_beat_5() {
    let (mut engine, _driver) = fake_engine();
    over_track(&engine, 5.0, 4096);
    let dir = TestDir::new("overs-4096");
    // The range starts at beat 4: file frame 0 is beat 4, so beat 5 is one beat in.
    let overs = overs_of(&mut engine, job(4.0, 8.0, TailMode::Cut, &dir));
    assert_eq!(overs.frames, 1);
    assert_eq!(overs.first_frame, Some(BEAT));
    assert_eq!(overs.worst_frame, Some(BEAT));
    assert!(overs.worst_peak > 1.0);
}

#[test]
fn an_over_in_the_first_block_is_on_file_frame_0() {
    let (mut engine, _driver) = fake_engine();
    over_track(&engine, 0.0, 0);
    let dir = TestDir::new("overs-first");
    let overs = overs_of(&mut engine, job(0.0, 1.0, TailMode::Cut, &dir));
    assert_eq!((overs.frames, overs.first_frame), (1, Some(0)));
}

#[test]
fn noise_inside_a_plugin_s_latency_frames_is_not_an_over() {
    let (mut engine, _driver) = fake_engine();
    let track = over_track(&engine, 1.0, 4096);
    // 3000 frames of start-up noise lie in the 4096 frames the render drops.
    track.set_instrument(Some(Box::new({
        let log = Arc::new(Mutex::new(Log::default()));
        let mut late = LateInstrument::new(HeldNoteInstrument::new(0.0, true, log), 4096);
        late.burst = 3000;
        late.burst_left = 3000;
        late
    })));
    track.instrument_latency.store(4096, Ordering::Relaxed);
    let dir = TestDir::new("overs-latency");
    let overs = overs_of(&mut engine, job(0.0, 3.0, TailMode::Cut, &dir));
    assert_eq!((overs.frames, overs.first_frame), (1, Some(BEAT)));
}

#[test]
fn an_over_run_counts_to_the_last_frame_of_a_cut_and_not_one_past_it() {
    let (mut engine, _driver) = fake_engine();
    // A note held across the range end, sounding above full scale all the way (decay 1).
    let (track, _) = add_track(&engine, vec![note(60, 0.0, 2.0)], 1.0, false);
    track.set_output_gain(400.0);
    let dir = TestDir::new("overs-cut");
    let overs = overs_of(&mut engine, job(0.0, 1.0, TailMode::Cut, &dir));
    // Frames 0..BEAT are the file; BEAT - 1 counts, BEAT does not.
    assert_eq!(overs.frames, BEAT);
    assert_eq!(overs.first_frame, Some(0));
}

#[test]
fn overs_in_a_4097_frame_block_keep_their_frames() {
    let (mut engine, _driver) = fake_engine();
    engine.buffer_size_frames = Some(4097);
    // Frames 4096 and 4097: the last of the first block and the first of the second.
    over_track(&engine, 4096.0 / BEAT as f32, 0);
    over_track(&engine, 4097.0 / BEAT as f32, 0);
    let dir = TestDir::new("overs-4097");
    let overs = overs_of(&mut engine, job(0.0, 1.0, TailMode::Cut, &dir));
    assert_eq!(overs.frames, 2);
    assert_eq!(overs.first_frame, Some(4096));
}

#[test]
fn no_overs_come_from_stem_passes_freeze_or_bake() {
    let (mut engine, _driver) = fake_engine();
    let loud = over_track(&engine, 1.0, 0);
    let dir = TestDir::new("overs-stems");
    // Stems alone: no master, nothing counted.
    let mut j = job(0.0, 3.0, TailMode::Cut, &dir);
    j.master = false;
    j.stems = vec![stem_of(&loud, 1, "Loud")];
    assert_eq!(overs_of(&mut engine, j), Overs::default());
    // The loud track as a through-master stem: its pass is not counted again.
    let mut j = job(0.0, 3.0, TailMode::Cut, &dir);
    j.stems = vec![stem_of(&loud, 1, "Loud")];
    j.stems_through_master = true;
    assert_eq!(overs_of(&mut engine, j).frames, 1);
    // A track render (the base of Freeze and Bake).
    let (_, audio) = render_taps(&mut engine, &[(&loud, TapPoint::Wet)], 3.0, &dir);
    assert_eq!(audio.overs, Overs::default());
    audio.remove_files();
}

#[test]
fn playback_fills_no_pre_clip_tap() {
    let (engine, driver) = fake_engine();
    add_track(&engine, vec![note(60, 0.0, 2.0)], 1.0, false)
        .0
        .set_output_gain(400.0);
    // Even a tap that exists stays empty while no render runs: the meter point copies nothing.
    engine
        .shared
        .render
        .install_taps_for_test(&[(render::PRE_CLIP_TAP, TapPoint::PreClip)], 4096);
    engine.set_playing(true);
    driver.pump_blocks(8, BLOCK);
    assert!(driver.output().iter().any(|&s| s != 0.0));
    assert!(engine.shared.render.pre_clip_samples().is_empty());
}

#[test]
fn an_over_after_a_skipped_pre_clip_append_is_still_on_its_true_frame() {
    let (mut engine, _driver) = fake_engine();
    over_track(&engine, 2.0, 0);
    // One block's append is lost, as a failed try_lock loses it: the tap is short for it.
    engine.shared.render.skip_pre_clip_append_for_test(3);
    let dir = TestDir::new("overs-skipped");
    let overs = overs_of(&mut engine, job(0.0, 3.0, TailMode::Cut, &dir));
    assert_eq!(overs.frames, 1);
    assert_eq!(overs.first_frame, Some(2 * BEAT));
}

#[test]
fn an_over_in_a_ring_out_tail_is_counted_and_placed() {
    let (mut engine, _driver) = fake_engine();
    // One over inside the range keeps the tail running; the louder one is the impulse of
    // beat 0.9 behind a plugin delay of a fifth of a beat that is not reported, so it comes
    // out at beat 1.1: past the range's end.
    over_track(&engine, 0.8, 0);
    let late = over_track(&engine, 0.9, BEAT as usize / 5);
    late.instrument_latency.store(0, Ordering::Relaxed);
    late.set_output_gain(800.0);
    let dir = TestDir::new("overs-tail");
    let overs = overs_of(&mut engine, job(0.0, 1.0, TailMode::RingOut, &dir));
    assert_eq!(overs.frames, 2);
    assert_eq!(overs.first_frame, Some(BEAT * 4 / 5));
    assert_eq!(overs.worst_frame, Some(BEAT * 11 / 10));
}
