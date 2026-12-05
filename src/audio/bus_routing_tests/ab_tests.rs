//! The A/B switch (`ab_stage.rs`): what is heard live is the song or one Reference track, joined
//! by a 5 ms crossfade, and nothing a render, a stem or the Master readings see.

use super::clip_player_tests::{constant, input, schedule_at};
use super::reference_tests::{clip_track, reference_of, same_bits, BEAT};
use super::render_tests::{fake_engine, job, note, render, render_taps, song};
use super::sync_latency_tests::latency_slot;
use super::*;
use crate::audio::ab_stage::AbStage;
use test_tmp::TestDir;

const SONG: u64 = 1;
const REFERENCE: u64 = 2;
const OTHER_REFERENCE: u64 = 3;
/// The crossfade: 5 ms at 48 kHz.
const FADE: usize = 240;

fn level_track(id: u64, level: f32) -> Arc<TrackHandle> {
    clip_track(id, constant(2 * BEAT as usize, level))
}

fn reference(id: u64, level: f32) -> Arc<TrackHandle> {
    reference_of(level_track(id, level))
}

/// A playing harness over `tracks` whose Master chain delays by `latency` frames.
pub(super) fn playing(tracks: Vec<Arc<TrackHandle>>, latency: u32) -> MixHarness {
    let harness = MixHarness::new(tracks);
    if latency > 0 {
        harness
            .master_effects
            .edit(|chain| chain.push(latency_slot(latency)));
    }
    harness.song_end_beats.set(32.0);
    harness.playing.store(true, Ordering::Relaxed);
    harness
}

/// One 256-frame block per entry of `wants` (0: the song), each rendered with that listened
/// track set before it.
fn heard(harness: &MixHarness, wants: &[u64]) -> Vec<f32> {
    wants
        .iter()
        .flat_map(|want| {
            harness.ab_source.store(*want, Ordering::Relaxed);
            harness.render_block()
        })
        .collect()
}

fn left(samples: &[f32]) -> Vec<f32> {
    samples.iter().step_by(2).copied().collect()
}

fn repeat(want: u64, blocks: usize) -> Vec<u64> {
    vec![want; blocks]
}

fn max_step(samples: &[f32]) -> f32 {
    samples
        .windows(2)
        .fold(0.0f32, |most, pair| most.max((pair[1] - pair[0]).abs()))
}

#[test]
fn ab_off_leaves_the_master_block_bit_identical() {
    let song_alone = heard(&playing(vec![level_track(SONG, 0.25)], 0), &repeat(0, 24));
    assert!(song_alone.iter().any(|s| s.abs() > 0.1), "the song sounds");
    let with_reference = playing(vec![level_track(SONG, 0.25), reference(REFERENCE, 0.5)], 0);
    assert!(same_bits(
        &song_alone,
        &heard(&with_reference, &repeat(0, 24))
    ));

    // Switched on and back off: once the fade is over the song is as if nothing happened.
    let switched = playing(vec![level_track(SONG, 0.25), reference(REFERENCE, 0.5)], 0);
    let wants: Vec<u64> = [repeat(0, 2), repeat(REFERENCE, 6), repeat(0, 16)].concat();
    let out = heard(&switched, &wants);
    let from = 10 * 256 * 2;
    assert!(
        !same_bits(&song_alone[..from], &out[..from]),
        "it did switch"
    );
    assert!(same_bits(&song_alone[from..], &out[from..]));
}

#[test]
fn ab_on_plays_the_reference_and_none_of_the_song() {
    let listen = |song_level: f32| {
        let harness = playing(
            vec![level_track(SONG, song_level), reference(REFERENCE, 0.5)],
            0,
        );
        heard(&harness, &repeat(REFERENCE, 8))
    };
    let (quiet, loud) = (listen(0.25), listen(0.4));
    let settled = 2 * 256 * 2;
    assert!(
        same_bits(&quiet[settled..], &loud[settled..]),
        "no song in it"
    );
    assert!(
        quiet[settled..].iter().all(|s| (s - 0.5).abs() < 1e-6),
        "the reference's own level, {:?}",
        &quiet[settled..settled + 4]
    );
}

#[test]
fn the_switch_is_a_5_ms_crossfade_with_no_step_above_its_slope() {
    let tracks = || {
        vec![
            level_track(SONG, 0.25),
            reference(REFERENCE, 0.5),
            reference(OTHER_REFERENCE, 0.8),
        ]
    };
    let wants: Vec<u64> = [
        repeat(0, 3),
        repeat(REFERENCE, 6),
        repeat(0, 6),
        repeat(REFERENCE, 4),
        repeat(OTHER_REFERENCE, 6),
        repeat(0, 4),
    ]
    .concat();
    let out = left(&heard(&playing(tracks(), 0), &wants));
    let song_level = out[2 * 256];
    // From the song's own start: the first two blocks are the clip starting up.
    let out = &out[2 * 256..];
    let widest = (0.8 - song_level).abs();
    let slope = widest / FADE as f32;
    let step = max_step(out);
    assert!(
        step <= slope + 1e-5,
        "a step of {step} above the slope {slope}"
    );
    // A crossfade, not a cut: the steepest part runs at the slope of the gap it crosses.
    assert!(step > 0.3 * slope, "steepest {step} against {slope}");
}

#[test]
fn export_stems_freeze_and_bake_are_bit_identical_with_three_references_playing_and_ab_on() {
    use crate::audio::TapPoint;
    let (mut engine, _driver) = fake_engine();
    let (song_track, _) = super::render_tests::add_track(&engine, song(), 0.999, false);
    let references: Vec<_> = (0..3u8)
        .map(|n| {
            let (track, _) =
                super::render_tests::add_track(&engine, vec![note(60 + n, 0.0, 4.0)], 1.0, false);
            reference_of(track)
        })
        .collect();
    engine.commit_routes();
    let mut run = |ab: Option<u64>, name: &str| {
        engine.set_ab_source(ab);
        let dir = TestDir::new(name);
        let master = render(&mut engine, job(0.5, 3.0, TailMode::Cut, &dir)).0;
        let (stems, _) = render_taps(
            &mut engine,
            &[
                (&song_track, TapPoint::Wet),
                (&song_track, TapPoint::Dry),
                (&references[1], TapPoint::Wet),
            ],
            3.0,
            &dir,
        );
        (master, stems)
    };
    let (master_off, stems_off) = run(None, "ab-off");
    let (master_on, stems_on) = run(Some(references[1].id()), "ab-on");
    assert!(master_off.iter().any(|s| s.abs() > 0.01), "the song sounds");
    assert!(stems_off.iter().all(|s| s.iter().any(|v| v.abs() > 0.01)));
    assert!(same_bits(&master_off, &master_on), "Export's master");
    for (off, on) in stems_off.iter().zip(&stems_on) {
        assert!(same_bits(off, on), "a stem or a Freeze / Bake render");
    }
    assert_eq!(
        engine.ab_source(),
        Some(references[1].id()),
        "the value stays"
    );
}

#[test]
fn the_meter_point_is_unchanged_by_ab() {
    let readings = |want: u64| {
        let harness = playing(vec![level_track(SONG, 0.25), reference(REFERENCE, 0.5)], 0);
        let mut seen = Vec::new();
        for _ in 0..16 {
            heard(&harness, &[want]);
            seen.push([
                harness.master_level_dbfs.get().to_bits(),
                harness.master_level_lufs.get().to_bits(),
                harness.master_level_dba.get().to_bits(),
            ]);
        }
        (seen, harness.master_level_l_dbfs.get())
    };
    let ((song_readings, song_vu), (ab_readings, ab_vu)) = (readings(0), readings(REFERENCE));
    assert_eq!(
        song_readings, ab_readings,
        "the chart, LUFS and pre-clip dB"
    );
    let want_vu = 20.0 * 0.5f32.log10();
    assert!(
        (ab_vu - want_vu).abs() < 0.01,
        "the VU follows what is heard: {ab_vu}"
    );
    assert!((song_vu - want_vu).abs() > 1.0, "and the song's did not");
}

/// A clip that is silent but for one click, `at` frames in.
pub(super) fn click_track(id: u64, at: usize, level: f32) -> Arc<TrackHandle> {
    let frames = 2 * BEAT as usize;
    let mut samples = vec![0.0; frames * 2];
    samples[at * 2] = level;
    samples[at * 2 + 1] = level;
    let buffer = Arc::new(AudioBuffer { samples, frames });
    let track = TrackHandle::new(id);
    track.set_input_gain(100.0);
    track.set_output_gain(100.0);
    track.set_routes_to_master(true);
    track.set_clip_schedule(schedule_at(
        120.0,
        false,
        &[(input(id, 0.0, 4.0, &buffer), buffer)],
    ));
    track
}

/// The frame the click is heard at behind a Master plugin of `latency` frames, A/B on or off.
fn click_frame(latency: u32, ab: bool) -> (usize, f32) {
    let at = 20_000;
    let harness = playing(
        vec![
            click_track(SONG, at, 0.25),
            reference_of(click_track(REFERENCE, at, 0.5)),
        ],
        latency,
    );
    let out = left(&heard(
        &harness,
        &repeat(if ab { REFERENCE } else { 0 }, 130),
    ));
    let found = out
        .iter()
        .position(|s| s.abs() > 0.02)
        .expect("the click is heard");
    assert!(out[..found].iter().all(|s| s.abs() < 1e-6));
    (found, out[found])
}

#[test]
fn behind_a_4097_frame_master_plugin_a_click_lands_on_the_same_frame_on_both_sides() {
    let (song_at, song_level) = click_frame(4097, false);
    let (ref_at, ref_level) = click_frame(4097, true);
    assert_eq!(song_at, 20_000 + 4097);
    assert_eq!(song_at, ref_at);
    assert!(ref_level > 1.5 * song_level, "it is the reference's click");
}

#[test]
fn also_behind_a_512_frame_one() {
    let (song_at, song_level) = click_frame(512, false);
    let (ref_at, ref_level) = click_frame(512, true);
    assert_eq!(song_at, ref_at);
    assert!(ref_level > 1.5 * song_level, "it is the reference's click");
}

#[test]
fn a_deleted_or_unknown_listened_reference_falls_back_to_the_song_through_the_crossfade() {
    // Unknown: the song never leaves.
    let alone = heard(&playing(vec![level_track(SONG, 0.25)], 0), &repeat(0, 12));
    let unknown = playing(vec![level_track(SONG, 0.25), reference(REFERENCE, 0.5)], 0);
    assert!(same_bits(&alone, &heard(&unknown, &repeat(99, 12))));
    // A song track is no reference either.
    let not_a_reference = playing(vec![level_track(SONG, 0.25), level_track(7, 0.5)], 0);
    assert!(same_bits(
        &heard(
            &playing(vec![level_track(SONG, 0.25), level_track(7, 0.5)], 0),
            &repeat(0, 12)
        ),
        &heard(&not_a_reference, &repeat(7, 12))
    ));

    // Deleted while heard, behind a Master plugin so the line plays the reference's tail out.
    let latency = 4097;
    let kept = level_track(SONG, 0.25);
    let harness = playing(vec![kept.clone(), reference(REFERENCE, 0.5)], latency);
    let mut wants = repeat(REFERENCE, 60);
    wants.extend(repeat(REFERENCE, 40));
    let before = heard(&harness, &wants[..60]);
    harness.publish_tracks(vec![kept]);
    let after = heard(&harness, &wants[60..]);
    let song_alone = heard(
        &playing(vec![level_track(SONG, 0.25)], latency),
        &repeat(0, 100),
    );
    let tail = &after[after.len() - 8 * 256 * 2..];
    assert!(same_bits(
        tail,
        &song_alone[song_alone.len() - tail.len()..]
    ));
    let heard_reference = left(&before)[40 * 256];
    assert!((heard_reference - 0.5).abs() < 1e-6, "it was heard first");
    let step = max_step(&left(&after));
    assert!(
        step <= (0.5 - tail[0]).abs() / FADE as f32 + 1e-5,
        "a step of {step} while falling back"
    );
}

#[test]
fn a_solo_elsewhere_leaves_the_listened_reference_audible_and_its_tap_alive() {
    // A Solo on the track "other" mutes the song track; a reference is never muted by it.
    let song_track = level_track(SONG, 0.25);
    song_track.set_muted(true);
    let reference = reference(REFERENCE, 0.5);
    let harness = playing(vec![song_track, level_track(7, 0.3), reference.clone()], 0);
    let out = heard(&harness, &repeat(REFERENCE, 8));
    let tap = reference.sidechain_tap.contents();
    assert!(tap.iter().any(|s| s.abs() > 0.1), "its tap is alive");
    assert!(out[4 * 256 * 2..].iter().all(|s| (s - 0.5).abs() < 1e-6));
    let without = heard(&harness, &repeat(0, 6));
    let last = &without[without.len() - 512..];
    assert!(
        last.iter().all(|s| s.abs() > 0.05 && s.abs() < 0.3),
        "the soloed track alone, the reference not in the song"
    );
}

#[test]
fn the_ab_stage_allocates_nothing() {
    let harness = playing(
        vec![
            level_track(SONG, 0.25),
            reference(REFERENCE, 0.5),
            reference(OTHER_REFERENCE, 0.8),
        ],
        300,
    );
    let mut scratch = BlockScratch::new(256);
    let mut block = |want: u64| {
        harness.ab_source.store(want, Ordering::Relaxed);
        harness.render_into(&mut scratch);
    };
    (0..4).for_each(|_| block(0));
    // Every path: arming behind the latency, the fade in, a reference to another, a lost one.
    let wants: Vec<u64> = [
        repeat(REFERENCE, 8),
        repeat(OTHER_REFERENCE, 8),
        repeat(99, 2),
        repeat(REFERENCE, 6),
        repeat(0, 6),
    ]
    .concat();
    let counts = || {
        (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        )
    };
    let before = counts();
    wants.iter().for_each(|want| block(*want));
    assert_eq!(
        counts(),
        before,
        "(allocations, frees) over the switching run"
    );
}

#[test]
fn parallel_equals_serial_with_ab_on() {
    let render_with = |parallel: bool| {
        let mut tracks: Vec<_> = (1..=3)
            .map(|id| {
                let track = level_track(id, 0.1 * id as f32);
                track.set_pan(20.0 + 30.0 * id as f32);
                track
            })
            .collect();
        tracks.push(reference(REFERENCE, 0.5));
        tracks.push(reference(OTHER_REFERENCE, 0.7));
        let harness = playing(tracks, 512);
        if parallel {
            harness.enable_graph_for_test(
                Arc::new(crate::thread_pool::ThreadPool::with_workers(2)),
                2,
                Some(2),
            );
        }
        let wants: Vec<u64> = [
            repeat(0, 4),
            repeat(REFERENCE, 20),
            repeat(OTHER_REFERENCE, 20),
            repeat(0, 10),
        ]
        .concat();
        heard(&harness, &wants)
    };
    let serial = render_with(false);
    assert!(serial.iter().any(|s| s.abs() > 0.3));
    assert!(same_bits(&serial, &render_with(true)));
}

#[test]
fn the_metronome_and_the_preview_are_heard_on_top_of_the_reference() {
    let listen = |metronome: bool, preview: bool| {
        let harness = playing(vec![level_track(SONG, 0.25), reference(REFERENCE, 0.5)], 0);
        harness
            .metronome_enabled
            .store(metronome, Ordering::Relaxed);
        let mut out = heard(&harness, &repeat(REFERENCE, 8));
        if preview {
            harness.preview.set_gain_db(0.0);
            harness.preview.play(Arc::new(AudioBuffer {
                samples: vec![0.2; 8192 * 2],
                frames: 8192,
            }));
        }
        out.extend(heard(&harness, &repeat(REFERENCE, 100)));
        out
    };
    let plain = listen(false, false);
    // The beat at frame 24000 lies in the run after the eight settled blocks.
    assert!(!same_bits(&plain, &listen(true, false)), "the click");
    let with_preview = listen(false, true);
    let from = 8 * 256 * 2;
    assert!(
        with_preview[from..from + 512]
            .iter()
            .zip(&plain[from..from + 512])
            .all(|(heard, bare)| (heard - bare - 0.2).abs() < 1e-5),
        "the preview sits on the reference"
    );
}

fn mix_once(stage: &mut AbStage, want: u64, out: &mut [f32], latency: impl FnOnce() -> usize) {
    stage.mix(
        want,
        &[],
        1,
        latency,
        &DropoutCounters::default(),
        out,
        2,
        48_000,
    );
}

#[test]
fn ab_off_does_not_ask_master_for_its_latency() {
    let mut stage = AbStage::new();
    let mut out = vec![0.5f32; 512];
    let asked = std::cell::Cell::new(0);
    let latency = || {
        asked.set(asked.get() + 1);
        0
    };
    mix_once(&mut stage, 0, &mut out, latency);
    assert_eq!(asked.get(), 0, "off asks nothing");
    mix_once(&mut stage, REFERENCE, &mut out, latency);
    assert_eq!(asked.get(), 1, "on does ask");
}

#[test]
fn a_lost_reference_block_is_never_heard_as_a_hole_behind_master_latency() {
    let song_track = level_track(SONG, 0.25);
    let reference_track = reference(REFERENCE, 0.5);
    let harness = playing(vec![song_track.clone(), reference_track.clone()], 300);
    let warm = heard(&harness, &repeat(REFERENCE, 40));
    assert!((left(&warm)[39 * 256 + 255] - 0.5).abs() < 1e-6, "heard");
    harness.publish_tracks(vec![song_track.clone()]);
    let mut after = heard(&harness, &[REFERENCE]);
    harness.publish_tracks(vec![song_track, reference_track]);
    after.extend(heard(&harness, &repeat(REFERENCE, 24)));
    let lowest = left(&after)
        .into_iter()
        .fold(f32::MAX, |least, s| least.min(s));
    assert!(lowest > 0.17, "a hole of {lowest} was heard");
}

#[test]
fn a_block_wider_than_the_buffer_leaves_the_song_and_allocates_nothing() {
    let wide = crate::effects::MAX_BLOCK_FRAMES * 8 + 2;
    let mut stage = AbStage::new();
    let mut out = vec![0.5f32; wide];
    let before = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    mix_once(&mut stage, REFERENCE, &mut out, || 100);
    let after = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    assert_eq!(before, after, "(allocations, frees)");
    assert!(out.iter().all(|s| *s == 0.5), "the song plays untouched");
}

/// The frame a click is heard at with `track_latency` frames of plugin on the song track and
/// `reference_latency` on the reference, behind a 512-frame Master plugin.
fn click_frame_behind(track_latency: u32, reference_latency: u32, ab: bool) -> usize {
    let at = 20_000;
    let song = click_track(SONG, at, 0.25);
    let reference = reference_of(click_track(REFERENCE, at, 0.5));
    for (track, latency) in [(&song, track_latency), (&reference, reference_latency)] {
        if latency > 0 {
            track
                .effects
                .edit(|chain| chain.push(latency_slot(latency)));
        }
    }
    let harness = playing(vec![song, reference], 512);
    let out = left(&heard(
        &harness,
        &repeat(if ab { REFERENCE } else { 0 }, 130),
    ));
    out.iter()
        .position(|s| s.abs() > 0.02)
        .expect("the click is heard")
}

#[test]
fn a_click_lands_on_the_same_frame_with_latency_on_a_track_and_on_the_reference_itself() {
    for (track, reference) in [(700, 0), (0, 700), (700, 300)] {
        assert_eq!(
            click_frame_behind(track, reference, true),
            click_frame_behind(track, reference, false),
            "track {track}, reference {reference}"
        );
    }
}

#[test]
fn an_export_with_references_and_ab_on_equals_the_export_of_the_song_without_any_reference() {
    let export = |references: bool| {
        let (mut engine, _driver) = fake_engine();
        super::render_tests::add_track(&engine, song(), 0.999, false);
        if references {
            let listened: Vec<_> = (0..2u8)
                .map(|n| {
                    let (track, _) = super::render_tests::add_track(
                        &engine,
                        vec![note(60 + n, 0.0, 4.0)],
                        1.0,
                        false,
                    );
                    reference_of(track)
                })
                .collect();
            engine.set_ab_source(Some(listened[0].id()));
        }
        engine.commit_routes();
        let dir = TestDir::new("ab-export-without-references");
        render(&mut engine, job(0.5, 3.0, TailMode::Cut, &dir)).0
    };
    let without = export(false);
    assert!(without.iter().any(|s| s.abs() > 0.01), "the song sounds");
    assert!(same_bits(&without, &export(true)));
}

#[test]
fn after_an_export_started_while_a_reference_was_heard_live_play_resumes_on_the_song_and_fades_back_without_a_step(
) {
    let harness = playing(
        vec![level_track(SONG, 0.25), reference(REFERENCE, 0.5)],
        300,
    );
    heard(&harness, &repeat(REFERENCE, 40));
    harness.render.enter_with_taps(&[], 64);
    let during = heard(&harness, &repeat(REFERENCE, 3));
    harness.render.leave();
    let resumed = heard(&harness, &repeat(REFERENCE, 30));
    let window = [&during[during.len() - 2..], &resumed[..]].concat();
    // The song sits at 0.25 through the Master's centre pan law.
    let song = 0.25 * std::f32::consts::FRAC_1_SQRT_2;
    assert!((left(&resumed)[0] - song).abs() < 1e-4, "back on the song");
    let step = max_step(&left(&window));
    assert!(
        step <= (0.5 - song) / FADE as f32 + 1e-5,
        "a step of {step}"
    );
    assert!(
        (left(&resumed)[30 * 256 - 1] - 0.5).abs() < 1e-6,
        "faded back"
    );
}
